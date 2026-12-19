use crate::config;
use crate::credentials::read_oauth_token;
use crate::efforts;
use crate::providers::provider_for;
use crate::state::State;
use crate::turn::under_base;
use crate::turn::AskedUnder;
use crate::turn_spawned::find_agent_bin;
use crate::turn_spawned::resolve_agent_bin;
use crate::turn_spawned::Cli;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;

impl AskedUnder {
    /// Seed a directory with the provider's own login, or `None` for ambient.
    ///
    /// **Through `Cli::seed_login`**, which is the same call a spawned turn
    /// makes (`Place::start`), so the listing cannot drift from what the turn does: the
    /// difference between Claude's `.credentials.json` and codex's `auth.json`
    /// is stated in one place.
    pub(crate) fn seed(
        cli: Cli,
        base: &Path,
        credentials: Option<PathBuf>,
    ) -> Result<Option<Self>> {
        let Some(from) = under_base(base, credentials) else {
            return Ok(None);
        };
        // **A directory of its own per listing** (#986 review): two people's
        // logins listed at once never share one. What a killed run left under
        // the name -- the PID repeats across restarts in the container -- is
        // removed, not asked around.
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = base.join(format!(
            "asking-{}-{}-{n}",
            cli.bin_name(),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("making {} to ask under", dir.display()))?;
        // What a refresh while asking goes back to (#986): codex's, when it
        // is a person's kept login (`credentials::after_codex_run` decides).
        let back = (cli == Cli::Codex).then(|| (base.to_path_buf(), from.clone()));
        let held = Self(dir, back);
        cli.seed_login(&held.0, Some(&from))?;
        Ok(Some(held))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for AskedUnder {
    fn drop(&mut self) {
        // A refresh while asking goes back first (#986), or it is lost with
        // the directory -- and the kept login's refresh token with it.
        if let Some((base, kept)) = &self.1 {
            crate::credentials::after_codex_run(base, kept, &self.0);
        }
        // A copied login is not left lying in the home. Best-effort: a failure
        // here must not turn a successful listing into an error.
        let _ = std::fs::remove_dir_all(&self.0);
        vilago_core::atomic::remove_outside_locks(&self.0);
    }
}

/// Ask one provider which models it serves and which effort levels they have
/// (#496: the models too, from the same ask).
///
/// **The one place that knows how to ask each kind**, so `vilago models`, the
/// boot top-up and anything added later cannot ask three different ways. Every
/// failure comes back as `Err` -- including resolving the binary and reading
/// the key, which callers must not be able to turn into an early return past
/// their own per-provider handling.
///
/// `base` is where the provider's relative paths resolve: the harness home for
/// the install's own providers, `h/<human>/` for a person's.
///
/// `home` is the install's: where models.dev is cached for an
/// OpenAI-compatible provider whose list says nothing about its models
/// (#539). Never `base`, which for a person's own provider is their
/// directory.
pub(crate) fn ask_a_provider(
    p: &config::Provider,
    base: &Path,
    home: &Path,
) -> Result<efforts::Answer> {
    match p {
        config::Provider::ClaudeCode {
            bin,
            credentials,
            oauth_token_file,
            ..
        } => {
            let bin = resolve_agent_bin(Cli::Claude, bin.clone())?;
            // The same rule as a turn: with a token, ask under the token and
            // seed no copy. A probe that refreshed a copied credential would
            // rotate the operator's token out from under every agent.
            let token = under_base(base, oauth_token_file.clone())
                .as_deref()
                .map(read_oauth_token)
                .transpose()?;
            let under = match token {
                Some(_) => None,
                None => AskedUnder::seed(Cli::Claude, base, credentials.clone())?,
            };
            efforts::ask_claude(&bin, under.as_ref().map(AskedUnder::path), token.as_ref())
        }
        config::Provider::Codex {
            bin, credentials, ..
        } => {
            let bin = resolve_agent_bin(Cli::Codex, bin.clone())?;
            let under = AskedUnder::seed(Cli::Codex, base, credentials.clone())?;
            efforts::ask_codex(&bin, under.as_ref().map(AskedUnder::path))
        }
        config::Provider::OpenaiCompatible { base_url, .. } => {
            let mut answer = efforts::ask_openai(base_url, p.api_key(base)?.as_deref())?;
            with_models_dev(&mut answer.models, base_url, home);
            Ok(answer)
        }
    }
}

/// **models.dev for the models a list says nothing about** (#539): an
/// OpenAI-compatible server other than OpenRouter, whose `/models` gives ids
/// and nothing else. Fetched only when some model is undescribed and the
/// address could be in the registry at all; cached at `<home>/models-dev.json`
/// for a day. A registry that cannot be read leaves the list as it was.
fn with_models_dev(models: &mut [efforts::Listed], base_url: &str, home: &Path) {
    if models.iter().all(|m| !m.says_nothing()) || !efforts::could_be_in_models_dev(base_url) {
        return;
    }
    let cache = home.join("models-dev.json");
    let max_age = std::time::Duration::from_secs(crate::catalogues::MAX_AGE_SECS);
    match vilago_core::Catalog::cached(&cache, max_age) {
        Ok((dev, _)) => efforts::fill_from_models_dev(models, base_url, &dev),
        Err(e) => eprintln!("vilago: models.dev could not be read for {base_url}: {e:#}"),
    }
}

/// Put one provider's answer into the cache on disk, **keeping everyone
/// else's**.
///
/// Re-read immediately before the write rather than held across the ask: the
/// ask takes roughly 40 seconds for Claude Code, and a copy loaded before it
/// would overwrite anything another writer recorded during it. The window is
/// now a read plus a write, and the loser of that race is a provider re-asked
/// at the next boot rather than one silently downgraded to unchecked.
pub(crate) fn record_ladder(home: &Path, name: &str, rungs: efforts::Rungs) -> Result<()> {
    efforts::Ladders::update(home, |now| {
        let mut ladders = now?.unwrap_or_default();
        ladders.put(name, rungs);
        Ok(ladders)
    })
    .map(|_| ())
}

/// **How long a provider that could not be asked is left alone.**
///
/// MEASURED 2026-09-21, in production, and it is the defect this constant
/// exists to fix. `top_up_ladders` guarded on `knows_anything_about`, which is
/// only true once a provider has ANSWERED -- so a provider that fails records
/// nothing and was asked again at every housekeeping tick, for ever:
///
/// ```text
/// 22:28:24 vilago: asking ollama which effort levels its models have
/// 22:28:24 vilago: ollama could not be asked ... no `data` array
/// 22:28:54 vilago: asking ollama which effort levels its models have
/// ...every 30 seconds, for fourteen minutes, until the harness was stopped
/// ```
///
/// For an OpenAI-compatible provider that is one cheap GET. **For a spawned
/// one it is a `claude` CLI forked every thirty seconds indefinitely**, which
/// is exactly the runaway the `knows_anything_about` condition was written to
/// prevent. That condition bounds the MODEL dimension -- a model the provider
/// does not serve is not re-asked -- and this one bounds the FAILURE
/// dimension, which it never covered.
///
/// An hour: long enough that a provider which is gone for good costs nothing,
/// short enough that a transient outage heals without anybody restarting. The
/// two faster paths stay open -- a restart clears this, because it is in
/// memory, and `vilago models` asks everything on demand.
pub(crate) const ASK_AGAIN_AFTER_SECS: u64 = 3600;

/// When each provider was last asked and failed, by home and provider.
///
/// **In memory, like `Asking` and `owed_work`.** It describes this process's
/// own attempts, and a restart is the operator saying "I have changed
/// something" -- the one moment an immediate retry is worth more than the
/// backoff.
///
/// **By home as well** (#683), as `Asking` is: provider names repeat in every
/// test install, so one test's failed ask held back another's for an hour.
#[allow(clippy::type_complexity)]
pub(crate) fn asked_and_failed(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), u64>> {
    &ladders(home).failed
}

/// **What the ladders keep per install** (#1661, step 5 in #1670): the
/// failed asks above and the asks in flight below, in the install's registry
/// where both were statics, each by the same key.
#[derive(Default)]
struct Ladders {
    failed: std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), u64>>,
    /// Providers with a listing in flight, so the 30-second housekeeping tick
    /// cannot start a second one.
    ///
    /// Without this, a provider that takes 40 seconds to answer -- or one that
    /// hangs -- would have a fresh CLI spawned for it at every tick, for ever,
    /// because the cache stays empty until the first one finishes.
    ///
    /// **By home as well as provider**: the tests run many installs in one
    /// process, and their providers share names. Keyed by provider alone, one
    /// install's ask made another's Agent Config card answer "being asked for its
    /// models already" with no list (#499).
    asking: vilago_core::held::Held<String>,
}

fn ladders(home: &Path) -> &'static Ladders {
    vilago_core::install::Install::of(home).get::<Ladders>()
}

/// Whether enough time has passed since this provider last failed to be worth
/// asking again. Never asked, or asked and answered, is always due.
pub(crate) fn due_for_another_ask(home: &Path, name: &str, now: u64) -> bool {
    match asked_and_failed(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(home.to_path_buf(), name.to_string()))
    {
        Some(&last) => now.saturating_sub(last) >= ASK_AGAIN_AFTER_SECS,
        None => true,
    }
}

pub(crate) fn that_ask_failed(home: &Path, name: &str, now: u64) {
    asked_and_failed(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((home.to_path_buf(), name.to_string()), now);
}

pub(crate) fn that_ask_worked(home: &Path, name: &str) {
    asked_and_failed(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(home.to_path_buf(), name.to_string()));
}

/// Held for the length of one ask; releases on drop, so a panic inside the ask
/// does not leave the provider permanently unaskable.
pub(crate) struct Asking {
    _held: vilago_core::held::Hold<String>,
}

impl Asking {
    pub(crate) fn claim(home: &Path, name: &str) -> Option<Self> {
        ladders(home)
            .asking
            .claim(format!("{}|{name}", home.display()))
            .map(|h| Self { _held: h })
    }
}

/// Every provider an instance actually runs on, once each.
///
/// **Resolved through `provider_for`, not read off `config.providers`.** What
/// an instance runs on can be a person's own provider block and can override
/// the provider's model, and neither is visible in the install's config. An
/// instance whose provider cannot be resolved is skipped: `run_inner` has
/// already refused to boot on that, and this is not the place to report it a
/// second time.
pub(crate) fn live_providers(
    home: &Path,
    cfg: &config::Config,
    st: &State,
) -> Vec<(
    String,
    config::Provider,
    PathBuf,
    Option<vilago_core::HumanId>,
)> {
    // **Once each by owner and name** (#496): a person's own provider can
    // share a name with the install's and point somewhere else, and its model
    // list is its own.
    let mut seen: std::collections::BTreeSet<String> = Default::default();
    let mut out = Vec::new();
    for inst in &st.registry.instances {
        let Ok(c) = provider_for(home, cfg, st, &inst.key()) else {
            continue;
        };
        if seen.insert(crate::catalogues::key(c.paid_by.as_ref(), &c.name)) {
            out.push((
                c.name.clone(),
                c.provider.clone(),
                c.base.clone(),
                c.paid_by.clone(),
            ));
        }
    }
    out
}

/// Ask, off the caller's thread, about every live provider the cache holds
/// nothing at all for.
///
/// **This is the ingress #85 is about.** Until it existed, `vilago models` was
/// the only thing that ever wrote the cache and a person had to type it, so a
/// fresh install ran with the effort check off and nothing said so. The
/// failure that hides behind it is invisible on exactly one runtime, MEASURED
/// 2026-09-19: `claude --effort bogus` warns on stderr and **exits 0**, and
/// `ClaudeCode::ask` reads stderr only on failure -- so an unusable level
/// there is an agent running at the provider's default, for ever, with nothing
/// reported.
///
/// **Detached, not awaited.** Asking Claude Code takes roughly 40 seconds and
/// a boot must not wait for it; a turn during the ask is unchecked, which is
/// exactly what it was before this ran at all. Nothing here can fail a boot.
///
/// **Once per provider, ever, when it works.** `knows_anything_about` is false
/// only until that provider has answered once, so one that answered is never
/// asked again by this.
///
/// **A provider that FAILS is a separate question**, and the first cut of this
/// got it wrong: a failure records nothing, so the condition above stayed false
/// and the provider was asked again at every tick. See `ASK_AGAIN_AFTER_SECS`
/// for what was measured and what bounds it now. A model that gains a rung later still needs
/// `vilago models`; a slow periodic re-ask is the optional third part of #85
/// and is not here, because 40 seconds of CLI is a poor trade for a rung that
/// moves once a year.
pub(crate) fn top_up_ladders(home: &Path, cfg: &config::Config, st: &State) {
    let ladders = match efforts::Ladders::load(home) {
        Ok(Some(l)) => l,
        Ok(None) => efforts::Ladders::default(),
        // **A corrupt cache is not re-asked into.** `record_ladder` would fail
        // on the same read anyway, and a background task quietly replacing a
        // file somebody has to look at would hide the corruption that
        // `Ladders::load` exists to make visible.
        Err(e) => {
            eprintln!("vilago: effort is unchecked and will stay so: {e:#}");
            return;
        }
    };
    // **And the model lists** (#496): a provider with no list in `models.json`
    // is asked too, once, from the same ask. A list older than a day is asked
    // again only when the Agent Config card wants it (`catalogue_for`), never
    // from here, for the reason above: a Claude Code ask is a CLI run.
    let listed = crate::catalogues::Catalogues::load(home)
        .ok()
        .flatten()
        .unwrap_or_default();
    let now = vilago_core::now();
    for (name, provider, base, owner) in live_providers(home, cfg, st) {
        let key = crate::catalogues::key(owner.as_ref(), &name);
        // Both by owner and name (#511).
        if ladders.knows_anything_about(&key) && listed.by_provider.contains_key(&key) {
            continue;
        }
        // **And a provider that already failed is left alone for a while.**
        // `knows_anything_about` is only true once a provider ANSWERS, so
        // without this a provider that cannot be asked is asked again at every
        // tick -- MEASURED in production, every 30 seconds for fourteen
        // minutes. See `ASK_AGAIN_AFTER_SECS`.
        if !due_for_another_ask(home, &key, now) {
            continue;
        }
        let Some(claim) = Asking::claim(home, &key) else {
            continue;
        };
        let home = home.to_path_buf();
        println!("vilago: asking {name} which models it serves and their effort levels");
        tokio::task::spawn_blocking(move || {
            let _claim = claim;
            match ask_a_provider(&provider, &base, &home) {
                // One provider failing must not be louder than it is: the
                // check was already off for it, and it is asked again once the
                // backoff is up, or at the next boot, or when somebody types
                // `vilago models`.
                Err(e) => {
                    that_ask_failed(&home, &key, now);
                    eprintln!(
                        "vilago: {name} could not be asked, so its effort levels stay \
                         unchecked for now -- {e:#}"
                    );
                }
                Ok(answer) => {
                    let n = answer.models.len();
                    if let Err(e) = crate::catalogues::record(&home, &key, answer.models, now) {
                        eprintln!("vilago: could not record {name}'s models: {e:#}");
                    }
                    match record_ladder(&home, &key, answer.rungs) {
                        Ok(()) => {
                            that_ask_worked(&home, &key);
                            println!("vilago: {name} answered about {n} models");
                        }
                        // **This counts as a failure too.** The provider
                        // answered but the cache was not written, so
                        // `knows_anything_about` is still false -- without the
                        // mark, a disk that cannot be written to produces the
                        // same 30-second loop, one step further along.
                        Err(e) => {
                            that_ask_failed(&home, &key, now);
                            eprintln!("vilago: could not record {name}'s answer: {e:#}");
                        }
                    }
                }
            }
        });
    }
}

/// `vilago models` / `vilago models refresh`.
///
/// **The only thing that asks the providers.** A turn reads the cache this
/// writes and never spawns anything, because two of the three sources are
/// process spawns and the Claude Code one starts a real session -- MEASURED at
/// roughly 40 seconds. Pulling this at install time and refreshing it when an
/// agent switches model is #85.
/// `vilago config <check>`.
///
/// **The point is that it does not start anything.** `Config::validate` has
/// existed since the beginning and the only way to run it was to restart the
/// service and read the journal -- and a config the harness will not parse
/// does not fail, it restart-loops, because the unit sets `Restart=always`
/// with `StartLimitIntervalSec=0`. That reads as `active (auto-restart)`
/// rather than as failed, and `systemctl is-active vilago` reports on the
/// SYSTEM manager and says `inactive` for a USER unit that is running fine.
/// MEASURED 2026-09-21: an edit that added a second provider cost an hour
/// between those two.
///
/// So this is the cheap half of #256: the same check the harness does at boot,
/// reachable before restarting it.
/// What a CLI provider would spawn, and what is wrong with it if anything.
///
/// Goes through `resolve_agent_bin` -- the function the TURN uses -- rather
/// than testing the path here. A check with its own copy of the rules can pass
/// a config the turn refuses, which is a worse answer than no check.
pub(crate) fn would_spawn(cli: Cli, bin: Option<&Path>) -> (String, Option<String>) {
    match find_agent_bin(cli, bin.map(Path::to_path_buf)) {
        Ok((p, how)) => (
            format!("{} at {} ({})", cli.bin_name(), p.display(), how.how()),
            None,
        ),
        Err(e) => (
            format!("{}, WHICH WILL NOT RUN", cli.bin_name()),
            Some(format!("{e:#}")),
        ),
    }
}

/// A pin that still resolves, while mise has a newer copy of the same tool.
///
/// **This is the case `config check` shipped without and was filed for.**
/// MEASURED 2026-09-24, hours after it shipped: the owner upgraded claude,
/// `latest` moved to 2.1.280, and both providers still pinned 2.1.278. The
/// pinned directory was still there, so the check passed and said nothing,
/// while every agent turn ran two versions behind the CLI its human was using.
///
/// **A notice, not a failure.** The config is valid and the harness will run:
/// `config check && restart` must not start failing over something that works.
/// The old version is a real choice somebody may have made on purpose, and the
/// harness has no way to tell that apart from a pin nobody revisited -- so it
/// reports, and the person decides.
pub(crate) fn pin_is_behind(cli: Cli, bin: Option<&Path>) -> Option<String> {
    // Only a pin can be stale. The other two sources resolve fresh every time,
    // which is the point of them.
    let pinned = bin?;
    let mise = mise::bin()?;
    let newest = mise::newest_installed(&mise, cli.bin_name())?;
    let newest_bin = mise::which_version(&mise, cli.bin_name(), &newest)?;
    // Compare the resolved paths, not the version strings: the pin may name a
    // path that has nothing to do with mise, and then there is nothing to
    // compare and nothing to say.
    let same = std::fs::canonicalize(pinned).ok()? == std::fs::canonicalize(&newest_bin).ok()?;
    if same {
        return None;
    }
    // A pin outside mise's tree is the operator's own build. Not stale, just
    // not mise's -- saying "mise has a newer one" about it would be noise.
    let under_mise = pinned.starts_with(mise_root(&newest_bin)?);
    under_mise.then(|| {
        format!(
            "mise has {} {newest} installed at {}, and this pin is a different one. \
             Dropping the `bin` line lets the harness follow upgrades.",
            cli.bin_name(),
            newest_bin.display()
        )
    })
}

/// The `installs/` directory a mise-resolved binary sits under.
///
/// Walks up from the binary rather than reading `MISE_DATA_DIR`, because the
/// env var says where mise WOULD put things and this says where it did.
pub(crate) fn mise_root(resolved: &Path) -> Option<&Path> {
    let mut d = resolved.parent()?;
    loop {
        if d.file_name().is_some_and(|n| n == "installs") {
            return Some(d);
        }
        d = d.parent()?;
    }
}

/// Asking a provider which effort levels its models have — the ingress in #85.
#[cfg(test)]
mod asking_a_provider_what_it_serves {
    use super::*;
    use crate::providers::Chosen;
    use crate::HOUSEKEEPING_SECS;

    fn scratch(what: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-ask-{what}"))
    }

    /// **Wait until no ask of `name` is running in `home`** (#683).
    /// `top_up_ladders` claims `ASKING` before it spawns an ask, and the ask
    /// drops the claim when it returns, after its last request was counted;
    /// so a count read after this is final. A fixed sleep passed whether or
    /// not a second ask had finished.
    async fn until_no_ask_of(home: &Path, name: &str) {
        let key = format!("{}|{name}", home.display());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while ladders(home).asking.holders(&key) > 0 {
            assert!(
                std::time::Instant::now() < until,
                "the ask of {name} never finished"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// **models.dev is not fetched when it could not help** (#539): for a
    /// local address, which it never lists, and for a list whose models are
    /// already described. Nothing is written to `home` in either case -- and
    /// the stand-ins every other test here uses are local, so none of them
    /// reaches the network through this.
    #[test]
    fn models_dev_is_not_fetched_for_a_local_address_or_a_described_list() {
        let home = scratch("no-models-dev");
        let mut plain = vec![efforts::Listed {
            id: "m".into(),
            ..Default::default()
        }];
        with_models_dev(&mut plain, "http://127.0.0.1:9/v1", &home);
        assert!(plain[0].says_nothing());
        let mut described = vec![efforts::Listed {
            id: "m".into(),
            context: Some(8_000),
            ..Default::default()
        }];
        with_models_dev(&mut described, "https://api.deepseek.com", &home);
        assert!(
            !home.join("models-dev.json").exists(),
            "neither case fetched the registry"
        );
    }

    /// **The bug this file shipped with, stated as a test.**
    ///
    /// MEASURED in production 2026-09-21: `top_up_ladders` guarded only on
    /// `knows_anything_about`, which is true once a provider ANSWERS. A
    /// provider that fails records nothing, so it was asked again at every
    /// housekeeping tick — `asking ollama…` / `could not be asked…` every
    /// thirty seconds for fourteen minutes. For a routed provider that is a
    /// cheap GET; for a spawned one it is a `claude` CLI forked twice a minute
    /// for ever.
    #[test]
    fn a_provider_that_failed_is_not_asked_again_on_the_next_tick() {
        let h = vilago_core::test_support::scratch("backoff-a");
        let p = "backoff-test-a";
        let now = 1_000_000u64;
        assert!(due_for_another_ask(&h, p, now), "never asked, so it is due");

        that_ask_failed(&h, p, now);

        // The housekeeping tick is 30s. Walk several of them.
        for tick in 1..=6u64 {
            assert!(
                !due_for_another_ask(&h, p, now + tick * HOUSEKEEPING_SECS),
                "asked again {}s after failing, which is the production bug",
                tick * HOUSEKEEPING_SECS
            );
        }
        that_ask_worked(&h, p);
    }

    /// It is a backoff and not a ban: an outage that heals is picked up
    /// without anybody restarting.
    #[test]
    fn a_failed_provider_is_asked_again_once_the_backoff_is_up() {
        let h = vilago_core::test_support::scratch("backoff-b");
        let p = "backoff-test-b";
        let now = 2_000_000u64;
        that_ask_failed(&h, p, now);
        assert!(!due_for_another_ask(&h, p, now + ASK_AGAIN_AFTER_SECS - 1));
        assert!(due_for_another_ask(&h, p, now + ASK_AGAIN_AFTER_SECS));
        that_ask_worked(&h, p);
    }

    /// **A provider that answers is due immediately again**, so a later
    /// failure is not silenced by an earlier one. `knows_anything_about` is
    /// what stops a WORKING provider being re-asked; this map must not also
    /// be holding it back.
    #[test]
    fn answering_clears_the_backoff() {
        let h = vilago_core::test_support::scratch("backoff-c");
        let p = "backoff-test-c";
        let now = 3_000_000u64;
        that_ask_failed(&h, p, now);
        assert!(!due_for_another_ask(&h, p, now + 1));
        that_ask_worked(&h, p);
        assert!(
            due_for_another_ask(&h, p, now + 1),
            "a success clears the mark"
        );
    }

    /// **One home's failed ask says nothing about another's** (#683): a
    /// provider of the same name in another home is still due.
    #[test]
    fn the_backoff_is_per_home() {
        let (h, other) = (
            vilago_core::test_support::scratch("backoff-home"),
            vilago_core::test_support::scratch("backoff-home-other"),
        );
        let now = 5_000_000u64;
        that_ask_failed(&h, "openrouter", now);
        assert!(!due_for_another_ask(&h, "openrouter", now + 30));
        assert!(
            due_for_another_ask(&other, "openrouter", now + 30),
            "another home's openrouter was held back"
        );
        that_ask_worked(&h, "openrouter");
    }

    /// One provider failing says nothing about another.
    #[test]
    fn the_backoff_is_per_provider() {
        let h = vilago_core::test_support::scratch("backoff-d");
        let (a, b) = ("backoff-test-d", "backoff-test-e");
        let now = 4_000_000u64;
        that_ask_failed(&h, a, now);
        assert!(!due_for_another_ask(&h, a, now + 30));
        assert!(due_for_another_ask(&h, b, now + 30));
        that_ask_worked(&h, a);
    }

    /// **Two listings of one provider must not run at once.** The top-up is
    /// called from the 30-second housekeeping tick and the cache stays empty
    /// until the listing finishes — which for Claude Code is roughly 40
    /// seconds. Without a claim, a provider that is slow or hung would have a
    /// fresh CLI spawned for it at every tick, for ever.
    #[test]
    fn a_provider_already_being_asked_is_not_asked_again() {
        let home = vilago_core::test_support::scratch("ladders-asking");
        let other = vilago_core::test_support::scratch("ladders-asking-other");
        let first = Asking::claim(&home, "openrouter").expect("nothing holds it yet");
        assert!(
            Asking::claim(&home, "openrouter").is_none(),
            "a second listing of the same provider was allowed to start"
        );
        // A different provider is a different question and is not blocked.
        assert!(Asking::claim(&home, "codex").is_some());
        // Nor is another install's provider of the same name.
        assert!(Asking::claim(&other, "openrouter").is_some());
        drop(first);
        assert!(
            Asking::claim(&home, "openrouter").is_some(),
            "the claim is released when the ask ends"
        );
    }

    /// **A provider that names its own login is asked under it**, because a
    /// catalogue can differ by account and a turn spawns the CLI with that
    /// login seeded. Asking ambiently reported a catalogue no turn would get.
    #[test]
    fn a_provider_with_its_own_login_is_asked_under_that_login() {
        let base = scratch("seed");
        let login = base.join("elsewhere.json");
        std::fs::write(&login, br#"{"marker":"the other account"}"#).unwrap();

        for (cli, lands_at) in [
            (Cli::Claude, ".credentials.json"),
            (Cli::Codex, "auth.json"),
        ] {
            let held = AskedUnder::seed(cli, &base, Some("elsewhere.json".into()))
                .unwrap()
                .expect("a provider that names credentials is asked under them");
            let copied = held.path().join(lands_at);
            assert_eq!(
                std::fs::read(&copied).unwrap(),
                br#"{"marker":"the other account"}"#,
                "{} did not get the provider's own login at {lands_at}",
                cli.bin_name()
            );
            // The path the CLI is pointed at is the one that was seeded.
            let dir = held.path().to_path_buf();
            drop(held);
            assert!(
                !dir.exists(),
                "a copied login was left behind after the listing"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// **A refresh while listing reaches a person's kept login** (#986):
    /// codex may refresh the copy it is asked under, which rotates the kept
    /// login's refresh token away -- so the copy goes back before the
    /// directory goes.
    #[test]
    fn a_refresh_while_listing_goes_back_to_a_persons_kept_login() {
        let base = scratch("copy-back");
        let kept = base.join("secrets").join("yuki-codex-yuki");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let login = |r: &str, at: &str| {
            crate::credentials::chatgpt_login_for_tests("acct-1", "acct-1", r, at)
        };
        std::fs::write(&kept, login("r1", "2026-10-01T00:00:00Z")).unwrap();
        let held = AskedUnder::seed(Cli::Codex, &base, Some("secrets/yuki-codex-yuki".into()))
            .unwrap()
            .expect("asked under the person's login");
        let later = login("r2", "2026-10-09T00:00:00Z");
        std::fs::write(held.path().join("auth.json"), &later).unwrap();
        drop(held);
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), later);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// **A listing leaves no lock behind it** (#1003's review). The lock for
    /// the login copied into the folder it is asked under is kept beside the
    /// folder, out of reach of what runs in it; the folder goes when the
    /// listing ends, and its lock goes with it rather than staying in the home
    /// for good, one more for every listing.
    #[test]
    fn a_listing_leaves_no_lock_behind() {
        let base = scratch("no-lock-left");
        let kept = base.join("secrets").join("yuki-codex-yuki");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(
            &kept,
            crate::credentials::chatgpt_login_for_tests(
                "acct-1",
                "acct-1",
                "r1",
                "2026-10-01T00:00:00Z",
            ),
        )
        .unwrap();
        let held = AskedUnder::seed(Cli::Codex, &base, Some("secrets/yuki-codex-yuki".into()))
            .unwrap()
            .expect("asked under the person's login");
        drop(held);
        let left: Vec<String> = std::fs::read_dir(&base)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".vilago-lock"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// **Each listing is asked under a directory of its own** (#986 review):
    /// two people's codex logins listed at once never share one, and one
    /// listing ending does not take the other's away.
    #[test]
    fn two_listings_at_once_each_have_their_own_directory() {
        let base = scratch("own-dirs");
        std::fs::create_dir_all(base.join("secrets")).unwrap();
        for p in ["yuki", "ann"] {
            std::fs::write(
                base.join("secrets").join(format!("{p}-codex-{p}")),
                crate::credentials::chatgpt_login_for_tests(
                    &format!("acct-{p}"),
                    &format!("acct-{p}"),
                    "r1",
                    "2026-10-01T00:00:00Z",
                ),
            )
            .unwrap();
        }
        let seed = |p: &str| {
            AskedUnder::seed(
                Cli::Codex,
                &base,
                Some(format!("secrets/{p}-codex-{p}").into()),
            )
            .unwrap()
            .unwrap()
        };
        let (yuki, ann) = (seed("yuki"), seed("ann"));
        assert_ne!(yuki.path(), ann.path());
        let read = |h: &AskedUnder| std::fs::read_to_string(h.path().join("auth.json")).unwrap();
        assert!(read(&yuki).contains("acct-yuki"), "{}", read(&yuki));
        assert!(read(&ann).contains("acct-ann"), "{}", read(&ann));
        drop(ann);
        assert!(
            yuki.path().join("auth.json").exists(),
            "Ann's listing took Yuki's away"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// **No `credentials` means the ambient environment, unchanged.** That is
    /// what it was before #85, and it is correct: with none, a turn's seeding
    /// copies the operator's own login, so the listing and the turn are
    /// already the same account. Making a directory here would be a copy of a
    /// credential for no gain, and would break `vilago models` on a box
    /// authenticated some other way.
    #[test]
    fn a_provider_with_no_credentials_of_its_own_is_asked_ambiently() {
        let base = scratch("ambient");
        assert!(AskedUnder::seed(Cli::Claude, &base, None)
            .unwrap()
            .is_none());
        assert!(AskedUnder::seed(Cli::Codex, &base, None).unwrap().is_none());
        assert!(
            std::fs::read_dir(&base).unwrap().next().is_none(),
            "nothing should have been made"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The listing resolves a provider's relative paths **the same way a turn
    /// does**, because both go through one function rather than two copies of
    /// "absolute wins, otherwise join".
    #[test]
    fn the_listing_and_the_turn_resolve_a_relative_credential_alike() {
        let chosen = Chosen {
            name: "theirs".into(),
            provider: config::Provider::ClaudeCode {
                model: None,
                bin: None,
                credentials: Some("credentials/claude".into()),
                oauth_token_file: None,
            },
            paid_by: Some(vilago_core::HumanId("yuki".into())),
            base: PathBuf::from("/vilago/h/yuki"),
        };
        for p in ["credentials/claude", "/etc/elsewhere/claude"] {
            assert_eq!(
                chosen.under_base(Some(p.into())),
                under_base(&chosen.base, Some(p.into())),
            );
        }
        assert_eq!(
            chosen.under_base(Some("credentials/claude".into())),
            Some(PathBuf::from("/vilago/h/yuki/credentials/claude")),
        );
    }

    /// **One entry per provider, however many agents run on it.** A provider
    /// answers with its whole catalogue, so asking once per instance would pay
    /// 40 seconds per agent for the same answer.
    #[test]
    fn a_provider_several_agents_share_is_listed_once() {
        let home = scratch("live");
        std::fs::write(
            home.join("config.toml"),
            "[providers.only]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");

        let live = live_providers(&home, &cfg, &st);
        assert_eq!(live.len(), 1, "two agents on one provider, one listing");
        assert_eq!(live[0].0, "only");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **Two people's providers of one name are two listings** (#496): Sam's
    /// own `only` points somewhere else from the install's, and each is asked
    /// for its own models.
    #[test]
    fn one_name_owned_by_two_people_is_listed_twice() {
        let home = scratch("live-owners");
        let block = |port: u16| {
            format!(
                "[providers.only]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://127.0.0.1:{port}/v1\"\nmodel = \"m\"\n"
            )
        };
        std::fs::write(home.join("config.toml"), block(1)).unwrap();
        std::fs::create_dir_all(config::Config::person_dir(&home, "sam")).unwrap();
        std::fs::write(config::Config::person_path(&home, "sam"), block(2)).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        let sam = st.registry.add_human("sam", "Sam", "sam@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&sam, "s1", 2, "s1@x");

        let live = live_providers(&home, &cfg, &st);
        let owners: Vec<Option<String>> = live.iter().map(|l| l.3.clone().map(|h| h.0)).collect();
        assert_eq!(live.len(), 2, "{owners:?}");
        assert!(
            owners.contains(&None) && owners.contains(&Some("sam".into())),
            "{owners:?}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **At boot, a live provider with no model list is asked for one, even
    /// when its effort levels are known** (#496), and one with both is asked
    /// nothing. Before, a provider whose ladders were cached was never asked
    /// again, so its models were never listed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_provider_with_no_model_list_is_asked_for_one_at_boot() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        // **Only this test's requests are counted** (#671). A test that
        // dials a port it bound and dropped -- a closed port -- can reach
        // this listener if the port number is handed out again; in a full
        // run the count was 3. This test's requests carry a path no other
        // test's do.
        let mine = format!("/only-boot-list-{}/", std::process::id());
        let path = mine.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                if String::from_utf8_lossy(&buf[..n]).contains(&path) {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                let body =
                    r#"{"data":[{"id":"m","reasoning":{"supported_efforts":["low"]}},{"id":"n"}]}"#;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let home = scratch("boot-list");
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[providers.boot-list]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}{mine}v1\"\nmodel = \"m\"\n"
            ),
        )
        .unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        // Its ladder is already known, which alone used to mean "never ask".
        record_ladder(
            &home,
            "boot-list",
            [("m".to_string(), vec!["low".to_string()])].into(),
        )
        .unwrap();

        top_up_ladders(&home, &cfg, &st);
        let listed = |home: &Path| {
            crate::catalogues::Catalogues::load(home)
                .unwrap()
                .and_then(|c| c.by_provider.get("boot-list").cloned())
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while listed(&home).is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let ids: Vec<String> = listed(&home)
            .expect("the list was recorded")
            .models
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            ids,
            ["m", "n"],
            "every model, not only the one with a ladder"
        );
        until_no_ask_of(&home, "boot-list").await;
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        // Both known now: the next boot asks nothing.
        top_up_ladders(&home, &cfg, &st);
        until_no_ask_of(&home, "boot-list").await;
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "asked again with both known"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **At boot, a person's own provider is asked about under its owner**
    /// (#511): the install's `own-boot` is known, list and levels; Sam's own
    /// `own-boot` has a list but no levels, so it is asked, and its levels
    /// land under `sam/own-boot` without touching the install's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_own_provider_is_asked_and_recorded_under_its_owner() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // Only this test's requests are counted, as in the test above (#671).
        let mine = format!("/only-boot-owner-{}/", std::process::id());
        let sams = format!(
            "http://{}{}",
            l.local_addr().unwrap(),
            mine.trim_end_matches('/')
        );
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                if String::from_utf8_lossy(&buf[..n]).contains(&mine) {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                let body = r#"{"data":[{"id":"m","reasoning":{"supported_efforts":["max"]}}]}"#;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let home = scratch("boot-owner");
        let block = |base: &str| {
            format!(
                "[providers.own-boot]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/v1\"\nmodel = \"m\"\n"
            )
        };
        std::fs::write(home.join("config.toml"), block("http://127.0.0.1:9")).unwrap();
        std::fs::create_dir_all(config::Config::person_dir(&home, "sam")).unwrap();
        std::fs::write(config::Config::person_path(&home, "sam"), block(&sams)).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        let sam = st.registry.add_human("sam", "Sam", "sam@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&sam, "s1", 2, "s1@x");
        let listed = |id: &str| {
            vec![efforts::Listed {
                id: id.into(),
                name: None,
                ..Default::default()
            }]
        };
        record_ladder(
            &home,
            "own-boot",
            [("m".to_string(), vec!["low".to_string()])].into(),
        )
        .unwrap();
        crate::catalogues::record(&home, "own-boot", listed("m"), 1).unwrap();
        crate::catalogues::record(&home, "sam/own-boot", listed("m"), 1).unwrap();

        top_up_ladders(&home, &cfg, &st);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let sams_levels = || {
            efforts::Ladders::load(&home)
                .unwrap()
                .unwrap_or_default()
                .rungs("sam/own-boot", "m")
                .map(<[String]>::to_vec)
        };
        while sams_levels().is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(sams_levels(), Some(vec!["max".to_string()]));
        until_no_ask_of(&home, "sam/own-boot").await;
        assert_eq!(asked.load(Ordering::SeqCst), 1, "Sam's asked once");
        let install = efforts::Ladders::load(&home).unwrap().unwrap();
        assert_eq!(
            install.rungs("own-boot", "m"),
            Some(&["low".to_string()][..]),
            "the install's levels are untouched"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
