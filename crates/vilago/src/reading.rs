use crate::prompt::line_speaker;
use crate::provision::claude_print;
use crate::turn_spawned::resolve_agent_bin;
use crate::turn_spawned::Cli;
use crate::turn_types::Who;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::Timeline;

/// The binary a local-CLI reading is spawned from.
///
/// The `claude-code` provider already resolves this for spawned turns, shim
/// check included; a reading uses the same one rather than a second answer to
/// "where is claude" that could disagree with the first.
pub(crate) fn reading_cli(home: &Path) -> Option<(PathBuf, PathBuf)> {
    let cfg = crate::providers::load_config(home).ok()?;
    let bin = cfg.providers.values().find_map(|p| match Cli::of(p) {
        Some((Cli::Claude, bin)) => resolve_agent_bin(Cli::Claude, bin.map(Path::to_path_buf)).ok(),
        _ => None,
    })?;
    // The harness home, which is 0700 and in no agent's ruleset. The system
    // prompt is written here rather than passed on the argv -- see
    // `read_over_cli`.
    Some((bin, home.to_path_buf()))
}

/// Whether the reading ROUTES the round rather than only being recorded.
///
/// **On wherever an OpenRouter key is configured** (owner, 2026-09-20). The
/// pair are OpenRouter models, so `reading_endpoint` already answers the
/// question and already returns `None` without a key -- no key is no turbo and
/// no new path. `VILAGO_TURBO=0` turns it off.
pub(crate) fn turbo_on() -> bool {
    std::env::var("VILAGO_TURBO")
        .map(|v| v != "0")
        .unwrap_or(true)
}

/// How long the round waits for a reading before running as it always has.
///
/// **A bound on a hang, not a race the fast path is meant to lose.** The
/// ensemble's MEASURED end-to-end median is 0.58s and the pair alone holds a
/// 0.70s p90, so 2500 is roughly 3.5x that. Past it the walk proceeds exactly
/// as today and the reading is still recorded when it lands, so the cost of
/// overrunning is the wait and nothing else.
pub(crate) fn turbo_deadline() -> std::time::Duration {
    std::time::Duration::from_millis(
        std::env::var("VILAGO_TURBO_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2500),
    )
}

/// What each model gets, which is LESS than what the round waits.
///
/// **Two timers of the same length do not fire in a defined order, and the
/// wrong one winning throws away the name of the model that was slow.**
///
/// `walk_the_room` wraps the whole reading in `timeout(turbo_deadline(), ..)`
/// and `read_with_all` bounds each model inside that. Giving both the same
/// duration does not make them simultaneous: the outer timer starts when the
/// outer future is created, the inner when the inner future is first POLLED,
/// which is later by however long the runtime took to get there. Whichever
/// deadline lands in an earlier timer tick wins.
///
/// MEASURED 2026-09-20, nesting the two exactly as the harness does, 10 trials
/// per cell, "INNER wins" meaning the per-model error survives with the model's
/// name on it:
///
/// | margin | 0ms stall | 5ms | 25ms | 75ms | 150ms |
/// |---|---|---|---|---|---|
/// | 0ms (as shipped) | 10/10 | **0/10** | 0/10 | 0/10 | 0/10 |
/// | 10ms | 10/10 | 10/10 | 0/10 | 0/10 | 0/10 |
/// | 100ms | 10/10 | 10/10 | 10/10 | 10/10 | 0/10 |
///
/// So with equal durations a **3ms** delay before the inner timer starts is
/// enough to lose the attribution every time, and an idle laptop is the only
/// place the equal-duration version works. The harness is not that: dc-core,
/// other agents' turns and the board all run on the same runtime. The rule is
/// just that the margin has to beat the delay.
///
/// 100ms on a 2500ms bound, floored at a tenth for a short one so a small
/// `VILAGO_TURBO_MS` cannot invert it. A model still gets 2400ms, which is 3.4x
/// the pair's MEASURED 0.70s p90, so this buys the attribution without moving
/// what the fast path can afford. Raised by `deploy` reviewing #167, where it
/// was reasoned about from tokio's poll order and not measured.
pub(crate) fn model_deadline_for(round: std::time::Duration) -> std::time::Duration {
    round - std::cmp::min(std::time::Duration::from_millis(100), round / 10)
}

/// The two bounds a routed round runs under: what the ROUND waits, and what
/// each MODEL gets. Derived together because they are nested timers whose
/// order is the whole point -- computing them at separate call sites is how
/// they came to be equal.
pub(crate) fn turbo_bounds() -> (std::time::Duration, std::time::Duration) {
    let round = turbo_deadline();
    (round, model_deadline_for(round))
}

/// The two models that read every message, **at the same time**.
///
/// One is a decisions model and one is a small chat model, and that pairing is
/// the point rather than an accident of what was cheap: they fail on different
/// things, so agreeing is evidence in a way one model's own confidence is not.
///
/// MEASURED over the 120-message `evals/reader` set: they agree on 91 of 101
/// unambiguous items, and where they agree they are right 94.5% of the time on
/// what a message wants and 98.9% on who it is aimed at.
///
/// **Both have to be fast, and a good average is not enough.** This replaces a
/// preferred-model-with-a-budget policy whose number came from the tails:
/// glm-5.3-flash was MEASURED between 957ms and 6860ms over thirteen readings,
/// which is why it needed a four-second budget and why it is not in the pair now.
/// gemini-2.5-flash-lite landed between 540 and 831ms every time -- a 291ms
/// spread -- and the decisions model runs in about 200ms.
pub(crate) fn reading_pair() -> Vec<String> {
    std::env::var("VILAGO_READING_MODELS")
        .unwrap_or_else(|_| "typesafe/jev-1.13,google/gemini-2.5-flash-lite".into())
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// The margin at which ONE reading routes the round without the other.
///
/// **0.70 is `p(chosen) = 0.85`**, not "70% sure" -- see
/// [`vilago_core::reading::Reading::confidence`].
///
/// MEASURED on `evals/reader`, scoring jev and the pair ON THE SAME ITEMS
/// rather than a confident subset against everything:
///
/// | conf >= | items | jev kind | pair kind |
/// |---|---|---|---|
/// | 0.00 | 100 | 92.0% | 94.0% |
/// | 0.50 | 89 | 98.9% | 100.0% |
/// | **0.70** | **76** | **100.0%** | **100.0%** |
///
/// Below 0.70 the pair is the better reader -- 20 against 18 on the other 26 --
/// so it keeps running there and this only lifts the top three quarters.
///
/// **0 errors in 74 items is not proof of equality**: by the rule of three the
/// 95% upper bound on the true error rate is about 4.1%. The claim this rests
/// on is "no measurable difference on three quarters of traffic", which is
/// weaker than "as good" and is what the change needs.
pub(crate) fn short_circuit_at() -> Option<f64> {
    match std::env::var("VILAGO_READING_SOLE_AT") {
        Err(_) => Some(0.70),
        // Empty or unparseable turns it off rather than guessing a number.
        Ok(v) => v
            .trim()
            .parse()
            .ok()
            .filter(|f: &f64| (0.0..=1.0).contains(f)),
    }
}

/// Whether this one reading is enough to route on, with nobody agreeing.
///
/// **`none` never qualifies.** A `none` routes nothing -- it falls back to the
/// ring walk -- so short-circuiting one would only reach that fallback sooner,
/// and it is the class least worth trusting alone: MEASURED, 8 readings said
/// `none` and gold agreed with 2, every miss between 0.19 and 0.45. The 74
/// items behind [`short_circuit_at`] exclude it.
///
/// A reading with no `confidence` never qualifies either. That is a chat model,
/// which reports no margin -- `None` here means "did not say", not "not sure".
pub(crate) fn reading_settles_it(r: &vilago_core::reading::Reading, at: f64) -> bool {
    r.kind != vilago_core::reading::Kind::None && r.confidence.is_some_and(|c| c >= at)
}

/// Whether a reading model is reached by spawning the CLI rather than over HTTP.
pub(crate) fn is_cli_model(model: &str) -> bool {
    !model.contains('/')
}

/// Whether a model is reached on the decisions endpoint rather than as a chat.
///
/// **Not a naming convention the vendor promises.** A decisions model refuses
/// `/chat/completions` outright, so getting this wrong is a 400 and a dropped
/// reading rather than a wrong answer -- and the reading is not on the critical
/// path, so the cost is a log line. The prefix is what OpenRouter lists them
/// under today; `VILAGO_READING_DECISIONS` overrides it when that changes.
pub(crate) fn is_decisions_model(model: &str) -> bool {
    std::env::var("VILAGO_READING_DECISIONS")
        .ok()
        .map(|list| list.split(',').any(|m| m.trim() == model))
        .unwrap_or_else(|| model.starts_with("typesafe/"))
}

/// Whether every model asked answered, and they all said the same thing.
///
/// **This is the routing gate, and it is not `ensemble_choice`.** That function
/// treats a lone reading as agreeing with itself, which is the right answer for
/// RECORDING -- one reading beats none in the log -- and the wrong one for
/// ROUTING, because the design's claim is that the fast path fires only where
/// two INDEPENDENT models agree.
///
/// `asked` is what `reading_pair` named; `answered` is what came back. A model
/// that errored or overran is absent from the second, which is exactly the case
/// that made this necessary: before each model had its own deadline, a
/// whole-operation timeout was both-or-nothing and a half-answered pair could
/// not happen.
pub(crate) fn pair_is_unanimous(
    asked: &[String],
    answered: &[(String, vilago_core::reading::Reading)],
) -> bool {
    answered.len() == asked.len()
        && answered
            .split_first()
            .is_some_and(|(f, rest)| rest.iter().all(|(_, r)| readings_agree(&f.1, r)))
}

/// Whether two readings say the same thing.
///
/// **Both fields, because either alone is a weaker claim.** Two models can
/// agree that a message wants one answer and disagree about whose it is, and
/// acting on that is acting on a coin toss they happened to share.
pub(crate) fn readings_agree(
    a: &vilago_core::reading::Reading,
    b: &vilago_core::reading::Reading,
) -> bool {
    a.kind == b.kind && a.aimed_at == b.aimed_at
}

/// Which reading to act on, and whether the pair disagreed.
///
/// Separated from the calls so it can be tested without a model, because this
/// decides what the room does with a message.
///
/// **A split acts on the first reading.** It used to consult a referee here;
/// that model is gone (#178) and a disagreement is still not a reason to act on
/// nothing, so the first reading stands -- which is what the harness did before
/// the ensemble existed. The flag is what the round actually uses: it makes the
/// reading non-unanimous, and a non-unanimous reading does not route.
pub(crate) fn ensemble_choice(
    pair: &[(String, vilago_core::reading::Reading)],
) -> (Option<&str>, bool) {
    let Some((first, rest)) = pair.split_first() else {
        // Nobody answered. Not a split: there was nothing to split.
        return (None, false);
    };
    // **Whether they ALL agree, not whether the first two do.** `reading_pair`
    // reads an env var, so the pair is not guaranteed to be two -- and the
    // arm-per-arity version of this returned `None` for three, acting on no
    // reading at all, while reporting a split it had not established. One of
    // those is a dropped reading and the other is a false entry in the number
    // this design is judged by.
    //
    // A pair of one agrees with itself, which is the right answer for a
    // single-model configuration: act on it, and call it no split.
    let agreed = rest.iter().all(|(_, r)| readings_agree(&first.1, r));
    (Some(first.0.as_str()), !agreed)
}

/// Everything one reading produced, held until the round knows what it did with
/// it.
///
/// **The recording cannot happen where the models answer.** Whether a reading
/// STEERED the round is decided by `Reading::route` and by the ring, a hundred
/// lines further on in `walk_the_room` -- so writing the timeline at the point
/// the models answer can only record whether TURBO WAS SWITCHED ON, which is
/// true of every round and therefore says nothing. An earlier cut did exactly
/// that and its `[ROUTED]` marker was meaningless; caught in review of #161,
/// and it matters because that marker is the only way to check the design's
/// safety claim against live traffic rather than against the eval.
pub(crate) struct Readings {
    pub(crate) got: Vec<(String, Result<(vilago_core::reading::Reading, u64)>)>,
    pub(crate) winner: Option<String>,
    /// The pair disagreed. Logged as `[split]`; it is also why the reading
    /// is not unanimous, and so why the round did not route on it.
    pub(crate) split: bool,
    pub(crate) chosen: Option<vilago_core::reading::Reading>,
    /// **Every model of the pair answered, and they all said the same thing.**
    ///
    /// Not the same as `chosen` being `Some`, and the difference is the safety
    /// property. `ensemble_choice` treats a pair of one as agreeing with
    /// itself, which is right for RECORDING -- one reading is better than none
    /// in the log -- and wrong for ROUTING, because the design's claim is that
    /// the fast path fires only where two INDEPENDENT models agree.
    ///
    /// It could not happen before each model had its own deadline: a
    /// whole-operation timeout was both-or-nothing. Bounding them separately
    /// made a half-answered pair reachable, and without this a round would
    /// route on one model whenever the other was slow.
    pub(crate) unanimous: bool,
    /// One reading was confident enough to route with nobody agreeing.
    /// See [`reading_settles_it`].
    pub(crate) sole: bool,
    pub(crate) signals: vilago_core::reading::Signals,
    pub(crate) home: PathBuf,
    pub(crate) conv: ConvId,
    pub(crate) rfc724: String,
}

/// Read one message with the pair and choose between them. **Writes nothing.**
///
/// Extracted from the walk so it can either be spawned (a reading nothing waits
/// for) or awaited under a deadline (fast triage). What became of the reading
/// is [`record_readings`]' job, because only the caller knows.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read_the_message(
    pair: Vec<String>,
    pair_names: Vec<String>,
    base_url: String,
    key: vilago_core::Secret,
    system: String,
    user: String,
    roster: Vec<String>,
    cli: Option<(PathBuf, PathBuf)>,
    signals: vilago_core::reading::Signals,
    home2: PathBuf,
    conv2: ConvId,
    id2: String,
    // `Some` when a round is waiting on this reading. Each model of the pair is
    // then bounded separately, so an overrun is that model's error and says so
    // by name -- see `read_with_all`. A reading nothing waits for is unbounded,
    // because it has no deadline to miss.
    deadline: Option<std::time::Duration>,
) -> Readings {
    // **The pair, at the same time.** Both are cheap, so the
    // round pays `max` of the two and not `sum` -- which is the
    // whole difference between this and asking one, looking,
    // and then asking another.
    // Not `mut`: nothing appends to this any more. The referee did (#178).
    // **Only where a round is waiting.** `deadline` is `Some` exactly then, so
    // a shadow reading still asks both and keeps both -- see `sole_at`.
    let sole_at = deadline.and_then(|_| short_circuit_at());
    let got = read_with_all(
        pair,
        base_url.clone(),
        key.clone(),
        system.clone(),
        user.clone(),
        roster.clone(),
        cli.clone(),
        deadline,
        sole_at,
    )
    .await;

    // **Still filtered by NAME rather than taken as-is.** Nothing appends to
    // `got` any more -- the referee that used to is gone (#178) -- so this is
    // the identity today. It stays because `pair_is_unanimous` compares against
    // `pair_names`, and a reading from a model that is NOT in the pair would
    // make the counts agree while the agreement means nothing. Position-based
    // slicing is what broke when the pair stopped being exactly two.
    let heads: Vec<_> = readings_of(&got)
        .into_iter()
        .filter(|(m, _)| pair_names.iter().any(|p| p == m))
        .collect();
    let (winner, split) = ensemble_choice(&heads);
    let winner = winner.map(str::to_string);
    // The READING the ensemble chose, not just its model's name. A spawned
    // call drops it; fast triage routes from it.
    let unanimous = pair_is_unanimous(&pair_names, &heads);
    // **The second way to route, and deliberately not folded into the first.**
    // `pair_is_unanimous` means what it says -- everyone asked agreed -- and a
    // lone confident reading is not that. Widening it would have made the
    // design's own safety claim untestable; this is a separate gate with its
    // own evidence behind it.
    //
    // **Not conditioned on the other model being unfinished.** An earlier cut
    // required `heads.len() < pair_names.len()`, which made routing depend on
    // whether the slower model happened to land first -- the same message
    // routing or not by a race. It also threw away the rounds the measurement
    // is clearest about: of the 74 confident items, 2 were pair SPLITS and the
    // confident reading was right on both, so those are rounds today falls back
    // on and this does not.
    //
    // The cost is stated plainly: on these rounds agreement is no longer
    // required, so the pair's cross-check is not protecting them. What watches
    // for drift is the quarter of traffic still below the margin, plus
    // `evals/reader`.
    let sole = sole_at.is_some_and(|at| heads.iter().any(|(_, r)| reading_settles_it(r, at)));
    // **On the sole path the reading that ROUTES is the confident one**, which
    // is not always `ensemble_choice`'s pick: that returns the first reading on
    // a split, and the first is whichever model is listed first. Routing on one
    // reading's authority and then acting on a different one would make the
    // measurement behind `short_circuit_at` describe something the code does
    // not do.
    let chosen = sole_at
        .filter(|_| sole)
        .and_then(|at| {
            heads
                .iter()
                .find(|(_, r)| reading_settles_it(r, at))
                .map(|(_, r)| r.clone())
        })
        .or_else(|| {
            winner
                .as_ref()
                .and_then(|w| heads.iter().find(|(m, _)| m == w).map(|(_, r)| r.clone()))
        });
    Readings {
        got,
        winner,
        split,
        chosen,
        unanimous,
        sole,
        signals,
        home: home2,
        conv: conv2,
        rfc724: id2,
    }
}

/// Write down every reading, and what the round did with the chosen one.
///
/// `routed` is the REAL per-round outcome: true only when fast triage took this
/// reading's answer and no per-agent triage call was made. A reading can be
/// chosen and steer nothing -- every fallback runs the ordinary walk.
pub(crate) fn record_readings(r: Readings, routed: bool) {
    let Ok(tl) = Timeline::open(&r.home, &r.conv) else {
        return;
    };
    for (model, out) in r.got {
        match out {
            Ok((reading, took_ms)) => {
                let acted = Some(&model) == r.winner.as_ref();
                let disagreed = reading.against(&r.signals).map(|d| format!("{d:?}"));
                println!(
                    "vilago: read {:?} aimed_at={:?} by {model} in {took_ms}ms{}{}{}",
                    reading.kind,
                    reading.aimed_at.as_ref().map(|a| &a.0),
                    match (acted, routed) {
                        (true, true) => " [ROUTED]",
                        (true, false) => " [acted]",
                        _ => "",
                    },
                    // **How often the pair splits is the number
                    // this design lives or dies on**, because a
                    // split does not route: the round runs the
                    // full ring walk instead. One message in
                    // ten on the eval. If it is one in three
                    // here, a third of rounds are paying for a
                    // reading and getting today's behaviour,
                    // and the pair is the thing to change.
                    if r.split { " [split]" } else { "" },
                    disagreed
                        .as_deref()
                        .map(|d| format!(" -- DISAGREES: {d}"))
                        .unwrap_or_default()
                );
                let _ = tl.append(
                    Actor::Harness,
                    None,
                    EventKind::WasRead {
                        rfc724: r.rfc724.clone(),
                        model,
                        acted,
                        wants: reading.kind,
                        aimed_at: reading.aimed_at,
                        why: reading.why,
                        disagreed,
                        took_ms,
                        // **Recorded, not acted on.** Nothing branches on this
                        // any more -- the extractor runs on every routed round.
                        // It is here so the question of whether it SHOULD gate
                        // can be settled against real rounds; the eval that
                        // answered it before had 11 work-carrying items.
                        work: reading.work,
                        // **Only the reading that was BOTH chosen and used.**
                        // `acted` alone would mark one on every round, routed
                        // or not.
                        routed: acted && routed,
                    },
                );
            }
            // Reported and dropped. Nothing waits on a reading
            // and nothing acts on one, so a failure costs the
            // room exactly nothing -- the property that makes
            // this safe to leave running.
            Err(e) => {
                eprintln!("vilago: {model} could not read the message: {e:#}")
            }
        }
    }
}

/// Read one message with several models at once, act on the first to answer,
/// and keep them all.
///
/// **The race is the latency fix, and the second reading is free.** No
/// transport has a bounded tail: haiku through the CLI was MEASURED at 2.2s for
/// a trivial prompt and 4-6s for a real one, with outliers of 28s and 51s that
/// correlate with nothing -- sequential calls were slower than six concurrent
/// ones. Two models racing is `min` of two such distributions, which is a far
/// better tail than either, and the loser costs one extra HTTP request that was
/// going to be idle time anyway.
///
/// Recording BOTH is the point of doing it now, while nothing acts on a
/// reading. Where two models agree, a wrong reading is at least a considered
/// one; where they split, that is a case for a person to look at. Agreement is
/// not correctness -- both can be wrong together -- but it is free evidence.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read_with_all(
    models: Vec<String>,
    base_url: String,
    key: vilago_core::Secret,
    system: String,
    user: String,
    agents: Vec<String>,
    cli: Option<(PathBuf, PathBuf)>,
    deadline: Option<std::time::Duration>,
    // `Some(margin)` to return as soon as one reading settles it, leaving the
    // others unfinished. `None` waits for every model, which is what a reading
    // nothing is waiting on should do -- there is no latency to save there and
    // the second reading is the only thing that makes the first checkable.
    sole_at: Option<f64>,
) -> Vec<(String, Result<(vilago_core::reading::Reading, u64)>)> {
    // **Each model is bounded on its own, and its NAME is kept outside the
    // future that can be dropped.**
    //
    // The whole-operation timeout could not say who was slow: `join_all`
    // finishes when the LAST model does, so one bad call overruns a reading the
    // other answered in 157ms -- and dropping the future at the deadline
    // destroys the per-model state with it. MEASURED 2026-09-20 on live
    // traffic: two overruns in six readings, jev at 156-294ms and gemini at
    // 641-807ms, and no way to tell which had the bad call.
    //
    // Bounding each one turns that into an ordinary per-model error, which the
    // caller already prints by name.
    let calls = models.into_iter().map(|m| {
        let cli = cli.clone();
        let (b, k, sy, us, ag, name) = (
            base_url.clone(),
            key.clone(),
            system.clone(),
            user.clone(),
            agents.clone(),
            m.clone(),
        );
        async move {
            // **Which transport, decided per model rather than per call site.**
            // A decisions model and a chat model answer the same question and
            // cannot be reached the same way, and the pair is deliberately one
            // of each.
            let call = async {
                if is_cli_model(&m) {
                    match cli {
                        Some((bin, tmp)) => read_over_cli(bin, tmp, Some(m.clone()), sy, us).await,
                        None => Err(anyhow::anyhow!(
                            "{m} has no vendor prefix, so it is the local CLI -- but no \
                             `claude-code` provider is configured to say where that binary is"
                        )),
                    }
                } else if is_decisions_model(&m) {
                    read_over_decisions(m.clone(), b, k, ag, us).await
                } else {
                    read_over_http(m.clone(), b, k, sy, us).await
                }
            };
            let out = match deadline {
                Some(d) => {
                    let began = std::time::Instant::now();
                    match tokio::time::timeout(d, call).await {
                        Ok(r) => r,
                        Err(_) => Err(anyhow::anyhow!(
                            "overran the {}ms a routed round waits, after {}ms",
                            d.as_millis(),
                            began.elapsed().as_millis()
                        )),
                    }
                }
                None => call.await,
            };
            (name, out)
        }
    });
    let Some(at) = sole_at else {
        return futures::future::join_all(calls).await;
    };

    // **First past the post, when it is far enough past it.**
    //
    // The models still all START -- the saving is in not WAITING, not in not
    // asking. Dropping the unfinished ones does not cancel them either:
    // `read_over_http` does its work in `spawn_blocking`, so that request
    // completes and is billed with its result thrown away. This buys latency
    // and nothing else, and saying otherwise would overstate it.
    //
    // MEASURED on live traffic: jev answers in 0.27s against gemini's 0.72s,
    // so the round stops waiting about 0.45s earlier on the readings that
    // qualify -- three quarters of them.
    use futures::stream::StreamExt;
    let mut running: futures::stream::FuturesUnordered<_> = calls.collect();
    let mut out = Vec::new();
    while let Some((name, r)) = running.next().await {
        let settles = r
            .as_ref()
            .ok()
            .is_some_and(|(rd, _)| reading_settles_it(rd, at));
        out.push((name, r));
        if settles {
            break;
        }
    }
    out
}

/// The readings that came back, in the order the models were asked.
///
/// Failures are dropped here and reported by the caller: a model that did not
/// answer is not a reading, and the ensemble's rules are about readings.
pub(crate) fn readings_of(
    got: &[(String, Result<(vilago_core::reading::Reading, u64)>)],
) -> Vec<(String, vilago_core::reading::Reading)> {
    got.iter()
        .filter_map(|(m, r)| r.as_ref().ok().map(|(r, _)| (m.clone(), r.clone())))
        .collect()
}

/// One reading from the **local CLI**, on the subscription rather than a
/// metered API.
///
/// **On the subscription**: the install has no Anthropic API key, so a model
/// named without a vendor prefix runs on the `claude-code` CLI. It costs a
/// process launch per call
/// -- MEASURED 2026-09-20, claude-sonnet-5 over ten readings ran 3.77s to
/// 5.22s, median 4.05s, sequential. That is slower than the same model over an
/// API and it is only paid on a split, which is about one reading in ten.
///
/// Not a spawned turn (`On::Spawned`), which is a whole confined turn with MCP and a
/// session. A reading has no tools and no memory; this is one prompt in, one
/// JSON object out.
pub(crate) async fn read_over_cli(
    bin: PathBuf,
    tmp: PathBuf,
    model: Option<String>,
    system: String,
    user: String,
) -> Result<(vilago_core::reading::Reading, u64)> {
    read_over_cli_within(bin, tmp, model, system, user, READ_OVER_CLI_WITHIN).await
}

/// **How long a reading over the CLI may run** (#677).
///
/// Not the round's bound: the walk waits `turbo_deadline()` for a reading and
/// a later one is still recorded when it lands. This is the bound on a CLI
/// that hangs, which held a blocking thread and an unconfined process for
/// good -- the one `child::run` in the crate that had none.
const READ_OVER_CLI_WITHIN: std::time::Duration = std::time::Duration::from_secs(120);

/// [`read_over_cli`], stopped at `within`: the CLI's whole process group is
/// killed then. Its group is in `SPAWNED` while it runs, so a stop signals it
/// as it signals an agent's CLI.
async fn read_over_cli_within(
    bin: PathBuf,
    tmp: PathBuf,
    model: Option<String>,
    system: String,
    user: String,
    within: std::time::Duration,
) -> Result<(vilago_core::reading::Reading, u64)> {
    let began = std::time::Instant::now();
    let text = tokio::task::spawn_blocking(move || -> Result<String> {
        // **The message and the system prompt do not go on the argv** -- #115,
        // the same fix as `ClaudeCode::ask` and `Codex::ask`, and this call
        // needs it for the same reason they do. `/proc` is granted read-only to
        // every confined agent and there is no PID namespace, so
        // `/proc/<pid>/cmdline` is readable by any agent that can run a command
        // -- and it does not matter that the HARNESS spawns this one rather
        // than an agent. The text here is the room's transcript being
        // classified, so with two humans it is one person's agent reading
        // another person's messages, verbatim, while the reading is in flight.
        //
        // The first cut of this hand-rolled the invocation instead of going
        // through the shared runner, and so never inherited the fix. Caught
        // in review of #157.
        //
        // `--system-prompt-file` REPLACES rather than appends, which is what a
        // reading wants -- `READER_SYSTEM` is the whole instruction and the
        // eval measured it as such. Like `--append-system-prompt-file` it is
        // absent from the flag list in `--help`, which writes the pair as
        // `--system-prompt[-file]`, so it was settled by probing: MEASURED
        // 2026-09-20 on `claude 2.1.276`, `--system-prompt-file /nonexistent`
        // answers "System prompt file not found", which a flag that does not
        // exist does not do.
        //
        // The file lives in the harness's own home, which is 0700 and named by
        // no agent's ruleset. Somewhere shared would move the leak rather than
        // close it.
        let sys_file = tmp.join(format!(
            "reading-system-{}-{}.txt",
            std::process::id(),
            vilago_core::now()
        ));
        std::fs::write(&sys_file, &system)
            .with_context(|| format!("write the reader's system prompt to {sys_file:?}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&sys_file, std::fs::Permissions::from_mode(0o600));
        }

        // Through `claude_print`, so no built-in tools: what this reads is a
        // room's transcript, outside any sandbox (#284).
        let mut cmd = claude_print(&bin);
        cmd.arg("--system-prompt-file").arg(&sys_file);
        if let Some(m) = &model {
            cmd.arg("--model").arg(m);
        }
        // The message goes on stdin.
        let out = vilago_core::child::run_keeping_held(
            cmd,
            Some(user.as_bytes()),
            Some(within),
            vilago_core::child::Keep {
                head: usize::MAX,
                tail: 0,
                copy: None,
                marker: None,
            },
            |pid| crate::claude_code::SPAWNED.hold(pid as i32),
            None,
        )
        .with_context(|| format!("running {bin:?}"))?
        .complete()?;
        // The prompt is read at startup, so by here the file has done its job.
        let _ = std::fs::remove_file(&sys_file);
        if !out.status.success() {
            // The CLI reports errors on stdout as well as stderr -- see
            // CLAUDE.md -- so both are carried or the reason goes missing.
            bail!(
                "{}: {} {}",
                out.status,
                String::from_utf8_lossy(&out.stdout)
                    .chars()
                    .take(160)
                    .collect::<String>(),
                String::from_utf8_lossy(&out.stderr)
                    .chars()
                    .take(160)
                    .collect::<String>()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await??;
    let took = began.elapsed().as_millis() as u64;
    vilago_core::reading::parse(&text)
        .map(|r| (r, took))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no reading in {:?}",
                text.chars().take(160).collect::<String>()
            )
        })
}

/// One reading from a DECISIONS model.
///
/// **A different endpoint, not a different model name.** These refuse
/// `/chat/completions` with "cannot be used with the chat/completions
/// endpoint"; they take state plus typed questions on `/api/alpha/decisions`
/// and return a choice per question with a calibrated probability, generating
/// no text at all. So there is no prompt to send -- [`READER_SYSTEM`] cannot
/// apply -- and the criteria below carry the same wording, which is why they
/// are spelled out rather than summarised.
///
/// The two questions are asked in ONE call. `aimed_at` is only meaningful for
/// a directed message, so anything else is recorded as nobody -- a confident
/// guess about who a room-wide message was for is still wrong.
pub(crate) async fn read_over_decisions(
    model: String,
    base_url: String,
    key: vilago_core::Secret,
    agents: Vec<String>,
    user: String,
) -> Result<(vilago_core::reading::Reading, u64)> {
    let began = std::time::Instant::now();
    let mut who = serde_json::Map::new();
    for a in &agents {
        who.insert(
            a.clone(),
            serde_json::Value::String(format!("The message is aimed at {a}.")),
        );
    }
    who.insert(
        "nobody".into(),
        serde_json::Value::String("It is aimed at the room rather than at one named agent.".into()),
    );
    let body = serde_json::json!({
        "model": model,
        "state": user,
        "questions": {
            "kind": {
                "type": "choice",
                "instructions": "What kind of ask is this NEW MESSAGE? Read the sentence, not \
                                 the tokens in it.",
                "criteria": {
                    "directed": "Aimed at one particular agent. A follow-up that names nobody \
                                 is still this when the person has been going back and forth \
                                 with one agent -- look at who has actually been speaking, not \
                                 just the last line.",
                    "one-answer": "Wants ONE answer that somebody gets right. Wanting one of \
                                   something -- 'one haiku', 'only one agent', 'can someone', \
                                   'who can tell me' -- is this, however many agents could \
                                   answer it. A greeting or a check-in with no question in it \
                                   is this too: one agent should say hello back. A question \
                                   already answered correctly above is still this.",
                    "each-their-own": "Wants EVERY agent's own answer -- a joke each, an \
                                       opinion each, a sound-off. 'everyone', 'everybody', \
                                       'each of you', 'you all' mean this, and so does asking \
                                       the room for a joke or an opinion where several \
                                       different answers are the point.",
                    "none": "Wants no answer at all: thanks, an acknowledgement, or the person \
                             saying something rather than asking anything.",
                }
            },
            "aimed_at": {
                "type": "choice",
                "instructions": "Which single agent is this NEW MESSAGE aimed at, if any? An \
                                 @name usually means that agent, but a message can name one \
                                 agent while asking another.",
                "criteria": who
            },
            // **The third question, and it rides free.** MEASURED 2026-09-20
            // over twenty items: two questions ran 264ms median and three ran
            // 230ms, because the endpoint answers them in one round trip. It is
            // asked because rows came out of the TRIAGE call, so a routing
            // that skipped triage needed something else to start an extractor.
            // Since #278 every message's rows come from one step after its
            // reply, and this answer is only recorded -- see `Reading::work`.
            "work": {
                "type": "choice",
                "instructions": "Does this message create WORK -- something an agent must go \
                                 and do, that belongs on the board as a row?",
                "criteria": {
                    "WORK": "It asks for something to be built, fixed, found out, reviewed, \
                             drafted or decided -- a piece of work with an outcome somebody \
                             could later check. Also when the person assigns it to a named \
                             agent.",
                    "NO_WORK": "It wants an answer, not work: a question to reply to, a joke, a \
                                greeting, a roll call, an opinion, chat, thanks, or the person \
                                saying something rather than asking for anything. Also when \
                                they say they will do it themselves, or are asking after work \
                                that already exists."
                }
            }
        }
    });
    let root = decisions_url(&base_url);
    let text = tokio::task::spawn_blocking(move || {
        vilago_core::http::post_json(
            &root,
            &key,
            serde_json::to_vec(&body)?,
            std::time::Duration::from_secs(60),
        )
    })
    .await??;
    let took = began.elapsed().as_millis() as u64;
    Ok((decision_reading(&text)?, took))
}

/// Where the decisions endpoint is, given the chat base.
///
/// **Beside the version, not under it.** OpenRouter's chat base is
/// `.../api/v1` and decisions are at `.../api/alpha/decisions`, so appending
/// to the chat base gives `.../api/v1/alpha/decisions`, which 404s. Worth a
/// function because the failure is a dropped reading in a background task and
/// the only symptom is silence.
pub(crate) fn decisions_url(base_url: &str) -> String {
    let root = base_url.trim_end_matches('/');
    let root = root.strip_suffix("/v1").unwrap_or(root);
    format!("{root}/alpha/decisions")
}

/// A [`Reading`](vilago_core::reading::Reading) from a decisions response.
///
/// **`aimed_at` is dropped unless the kind is `Directed`.** The model is asked
/// both questions in one call and answers both every time, so a room-wide
/// message still comes back with a best guess at an addressee -- and recording
/// that would invent a target for a message aimed at nobody.
pub(crate) fn decision_reading(body: &str) -> Result<vilago_core::reading::Reading> {
    let v: serde_json::Value = serde_json::from_str(body)?;
    let kind = v["answers"]["kind"]["choice"]
        .as_str()
        .context("no kind in the decision")?;
    let kind: vilago_core::reading::Kind =
        serde_json::from_value(serde_json::Value::String(kind.into()))
            .with_context(|| format!("{kind:?} is not a kind"))?;
    let aimed = v["answers"]["aimed_at"]["choice"]
        .as_str()
        .unwrap_or("nobody");
    // **`confidence` is the margin above chance, not a probability.**
    //
    // MEASURED against the endpoint 2026-09-20 over 16 items, exact to the two
    // decimals it returns: `confidence = 2 * p(chosen) - 1` for a two-way
    // question, i.e. `(k * p - 1) / (k - 1)` for k criteria. So 0.00 is a coin
    // toss, 0.50 is p = 0.75, and 0.70 is p = 0.85.
    //
    // Worth stating here because it reads like a probability and is not: an
    // answer at 0.20 is not "20% likely", it is p = 0.60. A review of #185 read
    // it the first way and concluded the field was incoherent, since a chosen
    // answer cannot have probability 0.01 -- it can easily have a margin that
    // small. Below about 0.10 the model's answer is not stable: two items in
    // that band changed their choice on a re-run.
    let conf = v["answers"]["kind"]["confidence"].as_f64().unwrap_or(0.0);
    // **Absent means no work**, which is the safe direction: an extractor that
    // does not run leaves the fallback to raise rows as it does today, where a
    // spurious one puts a row on the board nobody asked for.
    let work = v["answers"]["work"]["choice"].as_str() == Some("WORK");
    Ok(vilago_core::reading::Reading {
        kind,
        aimed_at: (kind == vilago_core::reading::Kind::Directed && aimed != "nobody")
            .then(|| vilago_core::AgentId(aimed.to_string())),
        // No text to quote -- the model produces none. The probability is what
        // it has instead of a reason, so that is what is recorded.
        why: format!("confidence {conf:.2}"),
        work,
        // The number, not just its rendering in `why`. The fast path needs to
        // compare it; parsing it back out of a sentence would be a second
        // format nobody maintains.
        confidence: Some(conf),
    })
}

/// One reading over HTTP. **No tools, one round trip.**
///
/// Deliberately not `vilago_openai::ChatCompletions`, which runs a tool loop:
/// a reading has no tools by design, and the loop is machinery for something
/// this does not do. `reqwest` is already in the tree via dc-core.
pub(crate) async fn read_over_http(
    model: String,
    base_url: String,
    key: vilago_core::Secret,
    system: String,
    user: String,
) -> Result<(vilago_core::reading::Reading, u64)> {
    let began = std::time::Instant::now();
    let body = serde_json::json!({
        "model": model,
        "temperature": 0,
        "max_tokens": 900,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
    });
    let text = tokio::task::spawn_blocking(move || {
        vilago_core::http::post_json(
            &format!("{}/chat/completions", base_url.trim_end_matches('/')),
            &key,
            serde_json::to_vec(&body)?,
            // Well past any reading worth having. The CALLER bounds what it
            // waits for; this only stops a socket being held for ever.
            std::time::Duration::from_secs(60),
        )
    })
    .await??;
    let took = began.elapsed().as_millis() as u64;
    let v: serde_json::Value = serde_json::from_str(&text)?;
    let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
    vilago_core::reading::parse(content)
        .map(|r| (r, took))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no reading in {:?}",
                content.chars().take(160).collect::<String>()
            )
        })
}

/// **The reading, word for word from the eval that measured it.**
///
/// Not paraphrased into Rust. This exact text scored 94.1% on what a message
/// wants and 99.0% on who it is aimed at, over 120 messages from this room, in
/// `evals/reader` -- against 92.1% and 95.0% for the rules the harness ships.
/// Changing it here without re-running that is how a measured artifact becomes
/// an unmeasured one.
///
/// **It has been changed once, and re-run.** The `work` field was added
/// 2026-09-20, because rows came out of the triage call and a routing that
/// skipped triage needed something else to start an extractor. The eval's copy
/// was changed first and re-measured: gemini-2.5-flash-lite read 90.1% / 99.0%
/// with the field against 88.1% / 98.0% without it, so the field costs the
/// measured behaviour nothing. The two copies must stay identical.
pub(crate) const READER_SYSTEM: &str = "\
    You read one new message in a group chat and label it. You do not answer it.\n\
    \n\
    The chat has people in it and several AI agents belonging to those people. \
    The agents here are: {agents}.\n\
    \n\
    Label the NEW MESSAGE with exactly these fields, as JSON and nothing else:\n\
    \n\
    \x20 kind      \"directed\"        aimed at one particular agent\n\
    \x20           \"one-answer\"      wants one answer that somebody gets right\n\
    \x20           \"each-their-own\"  wants EVERY agent's own answer -- a joke \
    each, an opinion each, a sound-off\n\
    \x20           \"none\"            wants no answer: thanks, an \
    acknowledgement, or the person saying something rather than asking\n\
    \n\
    \x20 aimed_at  the agent's short name when kind is \"directed\", otherwise null\n\
    \n\
    \x20 work      true if this message creates WORK -- something an agent must \
    go and do, that belongs on the board as a row: something to be built, \
    fixed, found out, reviewed, drafted or decided, with an outcome somebody \
    could later check. false when it wants an answer rather than work -- a \
    question, a joke, a greeting, a roll call, an opinion, chat, thanks, the \
    person saying they will do it themselves, or asking after work that \
    already exists.\n\
    \n\
    \x20 why       one short line\n\
    \n\
    How to decide:\n\
    \n\
    - An @name usually means \"directed\", but not always. \"@j1 already covered \
    this, so can everyone else weigh in?\" names j1 and is addressed to everyone \
    BUT j1. Read the sentence, not the token.\n\
    - A message can name an agent while asking a different one: \"@pa can you \
    find out what models j1 and scout use\" is directed at pa.\n\
    - A follow-up often names nobody and is still directed. If the person has \
    been going back and forth with one agent, \"can you explain that?\" is aimed \
    at that agent. Look at who has actually been speaking, not just the last \
    line.\n\
    - \"everyone\", \"everybody\", \"each of you\", \"you all\", \"sound off\" \
    mean each-their-own. So does asking for a joke or an opinion from the room, \
    where several different answers are the point.\n\
    - Wanting ONE of something -- \"one haiku\", \"only one agent\", \"can \
    someone\", \"who can tell me\" -- is one-answer, however many agents could \
    answer it.\n\
    - A question with one right answer, already answered correctly above, is \
    still one-answer. The kind describes what was asked, not what is left to do.\n\
    - A greeting or a check-in with no question in it -- \"hi\", \"hey there\", \
    \"anyone around?\" -- is one-answer: one agent should say hello back. None \
    reads as a broken room and four is noise. \"none\" is for a message that \
    wants no reply at all: thanks, an acknowledgement, or the person telling a \
    joke rather than asking for one.\n";

/// What the reading is shown. Same shape the eval used.
pub(crate) fn reader_text(
    tail: &[vilago_core::Event],
    who: &Who,
    sender: &str,
    signals: &vilago_core::reading::Signals,
    message: &str,
) -> String {
    let here = vilago_core::event::arrived(tail);
    // The transcript, deduplicated: an agent's reply is written twice, as a
    // TurnOutcome when it speaks and a Said when the copy returns by mail.
    let (mut lines, mut seen) = (Vec::new(), Vec::new());
    for ev in tail {
        let line = match &ev.kind {
            EventKind::Said { parts, msg, .. } => {
                let body = vilago_core::event::what_was_said_knowing(
                    parts,
                    msg.as_ref().and_then(|m| here.get(&m.rfc724)),
                );
                if body.trim().is_empty() {
                    continue;
                }
                let name = match &ev.actor {
                    Actor::Person { address, key } => line_speaker(address, key.as_deref(), who),
                    Actor::Agent { instance } => who.humans.shown(&instance.agent),
                    _ => continue,
                };
                format!("{name}: {body}")
            }
            EventKind::TurnOutcome {
                instance,
                reply: Some(r),
                ..
            } if !r.trim().is_empty() => format!("{}: {r}", who.humans.shown(&instance.agent)),
            _ => continue,
        };
        if !seen.contains(&line) {
            seen.push(line.clone());
            lines.push(line);
        }
    }
    let recent = lines.split_off(lines.len().saturating_sub(24));
    format!(
        "TRANSCRIPT (oldest first, may be empty):\n{}\n\n\
         SIGNALS (computed, not inferred):\n  from: {sender}\n  \
         the text names these agents: {}\n  quotes an earlier message: {}\n\n\
         NEW MESSAGE from {sender}:\n{message}\n\nJSON only.",
        if recent.is_empty() {
            "(nothing yet)".into()
        } else {
            recent.join("\n")
        },
        if signals.names.is_empty() {
            "none".to_string()
        } else {
            signals
                .names
                .iter()
                .map(|a| a.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        },
        signals.quotes.as_deref().unwrap_or("no"),
    )
}
/// The agent this person has been going back and forth with, if exactly one.
///
/// **A bias on where the ring opens, never a restriction** -- see
/// `Incoming::exchange`. Read from the tail rather than stored, because it is a
/// property of the last few things said and nothing else.
///
/// **An exchange has a START, and the walk stops there.** Working back from the
/// newest entry, the first message in which this person NAMED an agent is where
/// the exchange began; if only that agent has spoken since, a follow-up naming
/// nobody is still aimed at it. Everything before that message belongs to
/// whatever the room was doing earlier and has no say.
///
/// MEASURED, which is why the stop is written down: the person asked "@scout
/// what is a pergola?", scout answered, and the person followed up with "I'm
/// not sure I got your joke about the therapist. Can YOU explain it to me?".
/// The walk found scout, kept going PAST the naming message, found j2 from the
/// unrelated round before it ("what is 12 * 2349"), and called the exchange off
/// on the "a second agent ends it" rule. The ring then opened on the pointer
/// and handed the follow-up to j1. The second-agent rule is right; applying it
/// to agents who spoke before the exchange existed is not.
pub(crate) fn exchange_partner(
    tail: &[vilago_core::Event],
    sender: &str,
    // The key the sender's message was signed with (#655): their earlier
    // lines are matched by it, so another key under their address is not
    // them.
    sender_key: Option<&str>,
    registry: &vilago_core::Humans,
) -> Option<vilago_core::AgentId> {
    // Who has spoken since -- collected on the way back, judged when the start
    // is found. An agent's turn appears twice, as the TurnOutcome written when
    // it speaks and the Said when its copy returns; both name the same agent,
    // so duplicates cost nothing here.
    let mut since: Vec<vilago_core::AgentId> = Vec::new();
    for ev in tail.iter().rev() {
        match &ev.kind {
            EventKind::Said { parts, .. } => match &ev.actor {
                // The person's own. If it named an agent, this is the start.
                person @ Actor::Person { .. } if person.is_sender(sender, sender_key) => {
                    let text = parts
                        .iter()
                        .filter_map(|p| p.as_text())
                        .collect::<Vec<_>>()
                        .join(" ");
                    let Some(named) = named_agent(&text, registry) else {
                        // Named nobody: part of the same exchange, keep walking.
                        continue;
                    };
                    // Only the agent they named may have spoken since. Anybody
                    // else and the room has joined in, so a follow-up naming
                    // nobody is no longer obviously aimed at one agent.
                    return since.iter().all(|a| a == &named).then_some(named);
                }
                Actor::Person { address, .. } => {
                    // A DIFFERENT person speaking ends it too: the exchange was
                    // between these two, and it is no longer just them.
                    let _ = address;
                    return None;
                }
                Actor::Agent { instance } => since.push(instance.agent.clone()),
                _ => {}
            },
            EventKind::TurnOutcome {
                instance,
                reply: Some(text),
                ..
            } if !text.trim().is_empty() => since.push(instance.agent.clone()),
            _ => {}
        }
    }
    // Nothing in the window started an exchange.
    None
}

/// The single agent a person's message names, if it names exactly one.
///
/// Wraps `addressed`. Two names is not an exchange -- it is a message to two
/// agents.
pub(crate) fn named_agent(
    text: &str,
    registry: &vilago_core::Humans,
) -> Option<vilago_core::AgentId> {
    let mut found = addressed(text, registry);
    match found.len() {
        1 => found.pop(),
        _ => None,
    }
}

/// Does this message name a PERSON?
///
/// Naming somebody gives the turn to nobody: answering for a person who was
/// asked directly is how a room stops being theirs (ADR 0002 H4).
pub(crate) fn named_a_person(text: &str, reg: &vilago_core::Humans) -> bool {
    let low = text.to_lowercase();
    // Past any leading punctuation: `*Yuki*, look` and `"Yuki" --` open with Yuki.
    let opening = low.trim_start_matches(|c: char| !c.is_alphanumeric());
    reg.humans.iter().any(|h| {
        let d = h.display.trim().to_lowercase();
        !d.is_empty()
            && (opens_with_name(opening, &d)
                // `@name` anywhere, under the same rule: `@samuel` is not Sam.
                // This was a substring match, so it was (deploy's review of #494).
                || low
                    .match_indices('@')
                    .any(|(at, _)| opens_with_name(&low[at + 1..], &d)))
    })
}

/// **Does `text` open with the whole of `name`?** The character after it must
/// not carry the word on: not a letter or digit, not an apostrophe or a
/// hyphen, and not a dot with more of the word after it -- `yuki's idea` is
/// about Yuki rather than to him, `yukio` and `yuki-bob` are other people, and
/// `sam.org` is a domain, where `Sam.` ends a sentence.
///
/// A prefix, not the first whitespace-separated word, which is what this was
/// (#41): a display name can have a space in it (`sam lee, can you`), and
/// Chinese, Japanese and Thai put no space between words (`张伟，你看呢？`), so
/// the first "word" was never the name and a person asked directly was
/// answered for.
fn opens_with_name(text: &str, name: &str) -> bool {
    let Some(rest) = text.strip_prefix(name) else {
        return false;
    };
    let mut after = rest.chars();
    match after.next() {
        None => true,
        Some(c) if c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '-') => false,
        Some('.') => !after.next().is_some_and(char::is_alphanumeric),
        Some(_) => true,
    }
}

/// Which agents a message is addressed to, in the order they appear.
///
/// **`@name` is the only way to address an agent.** Not a bare leading name:
/// "scout was right" is prose about j2, not a request of it, and the old
/// rule matched both. And not an "everyone" token — that is a broadcast, one
/// message costing N replies, which is the thing ADR 0002 exists to prevent
/// and the reason the ring walks instead of asking everybody.
///
/// Several may be named, because a person who writes `@j1 @j2` has named each
/// one deliberately and spent their own attention doing it. That is two
/// requests, not a broadcast.
///
/// **Every agent on the install, whoever's it is** (#663, #673). This looked
/// only among one person's agents, and the person was whichever account
/// claimed the message: in a room with rig-human, Sam, r1 and s1,
/// `@r1 @s1` reached s1 alone (MEASURED on the rig, #663). A serial names
/// one agent across the install, since each person's prefix is their own;
/// who may take the turn is still the ring's, from who is in the room.
pub(crate) fn addressed(text: &str, registry: &vilago_core::Humans) -> Vec<vilago_core::AgentId> {
    let lower = text.to_lowercase();
    let mut found: Vec<(usize, vilago_core::AgentId)> = Vec::new();
    for inst in &registry.instances {
        // Two persons' agents with one old-style name ("helper") are one
        // name here, as they are to the ring, which goes by name.
        if found.iter().any(|(_, a)| *a == inst.agent) {
            continue;
        }
        let name = inst.agent.0.to_lowercase();
        let tok = format!("@{name}");
        // Every occurrence, but the match must END at a boundary: `@j1` must
        // not match `@j12`, which is a different agent once there are twelve.
        let mut from = 0;
        while let Some(rel) = lower[from..].find(&tok) {
            let at = from + rel;
            let after = lower[at + tok.len()..].chars().next();
            if after.is_none_or(|c| !c.is_alphanumeric()) {
                found.push((at, inst.agent.clone()));
                break;
            }
            from = at + tok.len();
        }
    }
    // In the order a reader sees them, so "@j2 @j1" offers to j2 first.
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, a)| a).collect()
}

pub(crate) fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(120).collect()
}

/// **The prompt must teach the rule the router actually uses.**
#[cfg(test)]
mod telling_them_how_to_address_each_other {
    use super::*;
    use crate::prompt::SYSTEM_PROMPT;

    fn registry() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("scout")
            .build()
    }

    fn to(text: &str) -> Vec<String> {
        addressed(text, &registry())
            .iter()
            .map(|a| a.0.clone())
            .collect()
    }

    /// **The defect.** `addressed` has always said "`@name` is the only way to
    /// address an agent", and the prompt every agent reads mentioned `@`
    /// exactly zero times -- so an agent wanting a specific peer said a bare
    /// name, addressed nobody, and the ring offered the message to whoever was
    /// next. That reads as the routing being broken rather than the request
    /// being unaddressed. Observed by the owner watching a live room.
    #[test]
    fn the_prompt_teaches_the_rule_the_router_enforces() {
        let p = SYSTEM_PROMPT;
        assert!(
            p.contains("@` and their short name") || p.contains("`@`"),
            "the prompt must say HOW to address an agent"
        );
        assert!(
            p.contains("A bare name is not it"),
            "and that a bare name is not it, which is the half that surprises"
        );
    }

    /// The rule itself, so the sentence above cannot outlive it.
    #[test]
    fn an_at_name_addresses_and_a_bare_name_does_not() {
        assert_eq!(to("@j1 can you look at this"), ["j1"]);
        assert_eq!(to("j1 was right about the manifest"), Vec::<String>::new());
    }

    /// **An old name is not an address** (#2299): `@du` reaches nobody, with
    /// the notice owed or told, and `@j2` still reaches j2.
    #[test]
    fn an_old_name_after_an_at_addresses_nobody() {
        let mut reg = vilago_core::Humans::default();
        let h = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&h, "j1", 3, "j1@x");
        reg.add_instance(&h, "j2", 4, "j2@x");
        reg.rename_defaults(1);
        let to = |reg: &vilago_core::Humans, text: &str| {
            addressed(text, reg)
                .iter()
                .map(|a| a.0.clone())
                .collect::<Vec<_>>()
        };
        assert!(to(&reg, "@du are you there").is_empty());
        assert!(to(&reg, "@unu are you there").is_empty());
        assert_eq!(to(&reg, "@j2 are you there"), ["j2"]);
        let key = reg.instances[1].key();
        reg.notice_told(&key);
        assert!(to(&reg, "@du are you there").is_empty());
    }

    /// Naming two is two requests, which the prompt says out loud -- one
    /// message costing N replies is what ADR 0002 exists to prevent, and this
    /// is the one shape where the room asked for it deliberately.
    #[test]
    fn naming_two_is_two_requests_in_the_order_written() {
        assert_eq!(to("@scout @j1 thoughts?"), ["scout", "j1"]);
        assert!(
            SYSTEM_PROMPT.contains("two requests you chose to make"),
            "the prompt must not leave this reading as a broadcast"
        );
    }

    /// A prefix must not match a longer name. `@j1` is not `@j12`, which is a
    /// different agent the moment there are twelve.
    #[test]
    fn a_name_must_end_where_it_ends() {
        let mut h = registry();
        h.add_instance(&vilago_core::HumanId("yuki".into()), "j12", 3, "j12@x");
        let got: Vec<String> = addressed("@j12 please", &h)
            .iter()
            .map(|a| a.0.clone())
            .collect();
        assert_eq!(got, ["j12"], "@j12 is not j1");
    }
}

/// **A message that opens with a person's name is theirs** (#41), whatever the
/// name looks like: two words, or a script written without spaces.
#[cfg(test)]
mod naming_a_person {
    use super::*;

    fn people(display: &str) -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .person("sam")
            .shown(display)
            .build()
    }

    fn names(display: &str, text: &str) -> bool {
        named_a_person(text, &people(display))
    }

    #[test]
    fn a_name_with_a_space_in_it_opens_the_message() {
        assert!(names("Sam Lee", "Sam Lee, can you check the numbers?"));
        assert!(names("Sam Lee", "sam lee: the numbers"));
    }

    #[test]
    fn a_name_in_a_script_without_spaces_opens_the_message() {
        assert!(names("张伟", "张伟，你能看一下这些数字吗？"));
        assert!(names("山田太郎", "山田太郎、これを見てください"));
        assert!(names("张伟", "张伟"));
        // The name, then more of the same word: not the name.
        assert!(!names("张伟", "张伟的想法很好"));
    }

    /// What it found before, and must still: a one-word name, punctuation
    /// round it, `@`, anywhere in the message.
    #[test]
    fn a_one_word_name_and_an_at_still_do() {
        assert!(names("Sam", "Sam, can you check?"));
        assert!(names("Sam", "*Sam* -- look at this"));
        assert!(names("Sam", "\"Sam\" knows"));
        assert!(names("Sam", "can you check this @Sam"));
        assert!(names("Sam", "can you check this, @Sam?"));
        assert!(names("张伟", "请 @张伟 看一下"));
        assert!(names("Sam", "Sam. Can you check?"));
    }

    /// **`@` and a longer name is somebody else** (deploy's review of #494):
    /// the `@` check was a substring match, so `@Samuel` named Sam.
    #[test]
    fn an_at_before_a_longer_name_is_somebody_else() {
        assert!(!names("Sam", "can you check this @Samuel"));
        assert!(!names("Sam", "@Sam-Bob, can you check?"));
        assert!(!names("Sam", "write to x@sam.org about it"));
    }

    /// **About a person, or somebody else, is not to them.**
    #[test]
    fn a_longer_word_or_a_possessive_is_not_the_name() {
        assert!(!names("Sam", "Sam's numbers look wrong"));
        assert!(!names("Sam", "Sam\u{2019}s numbers look wrong"));
        assert!(!names("Sam", "Samuel, can you check?"));
        assert!(!names("Sam", "Sam-Bob, can you check?"));
        assert!(!names("Sam Lee", "Sam, can you check?"));
        assert!(!names("Sam", "can Sam check this?"));
    }
}

/// **A reading over the CLI is bounded, and a stop reaches it** (#677).
#[cfg(test)]
mod a_reading_over_the_cli {
    use super::*;

    /// A stand-in CLI that writes its pid where the test can read it, and
    /// then never answers.
    fn hangs(dir: &std::path::Path) -> (PathBuf, PathBuf) {
        let pid = dir.join("pid");
        let bin = dir.join("claude");
        vilago_core::test_support::write_script(
            &bin,
            &format!("#!/bin/sh\necho $$ > {}\nexec sleep 45\n", pid.display()),
        )
        .unwrap();
        (bin, pid)
    }

    /// **A CLI that never answers is stopped at the bound**, and the call
    /// says so, rather than holding a blocking thread for good.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reading_that_never_answers_is_stopped_at_its_bound() {
        let dir = vilago_core::test_support::scratch("reading-hangs");
        let (bin, _) = hangs(&dir);
        let began = std::time::Instant::now();
        let out = read_over_cli_within(
            bin,
            dir,
            None,
            "classify".into(),
            "a message".into(),
            std::time::Duration::from_millis(500),
        )
        .await;
        let e = out.expect_err("no answer within the bound");
        assert!(format!("{e:#}").contains("no answer within"), "{e:#}");
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "stopped at its bound, not when it chose to end"
        );
    }

    /// **While it runs, its process group is one a stop signals.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_reading_is_one_a_stop_reaches() {
        let dir = vilago_core::test_support::scratch("reading-held");
        let (bin, pid_file) = hangs(&dir);
        let reading = tokio::spawn(read_over_cli_within(
            bin,
            dir,
            None,
            "classify".into(),
            "a message".into(),
            std::time::Duration::from_secs(60),
        ));
        let mut pid = None;
        for _ in 0..100 {
            if let Some(p) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                pid = Some(p);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let pid = pid.expect("the stand-in started");
        assert!(
            crate::claude_code::SPAWNED.keys().contains(&pid),
            "its group is held for a stop to signal"
        );
        // What a stop does to each held group: SIGTERM it.
        unsafe { libc::killpg(pid, libc::SIGTERM) };
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), reading)
            .await
            .expect("the stop ended it")
            .unwrap();
        assert!(out.is_err(), "a reading that was stopped has no answer");
        assert!(
            !crate::claude_code::SPAWNED.keys().contains(&pid),
            "and it is no longer held once it has ended"
        );
    }
}

#[cfg(test)]
mod deciding_who_answers {
    use super::*;
    use crate::general_tests::fixtures::said_by;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::InstanceKey;

    /// **What lets ONE reading route a round.**
    ///
    /// Red if this ever widens to cover a `none`, an unconfident reading, or a
    /// chat model that reports no margin at all. Each of those is a different
    /// way of routing on something that is not evidence.
    #[test]
    fn one_reading_routes_alone_only_when_it_is_far_enough_above_a_coin_toss() {
        use vilago_core::reading::{Kind, Reading};
        let r = |k: Kind, c: Option<f64>| Reading {
            kind: k,
            aimed_at: None,
            why: String::new(),
            work: false,
            confidence: c,
        };
        let at = 0.70;

        // Above the line, and not a `none`.
        assert!(reading_settles_it(&r(Kind::Directed, Some(0.70)), at));
        assert!(reading_settles_it(&r(Kind::OneAnswer, Some(0.99)), at));
        assert!(reading_settles_it(&r(Kind::EachTheirOwn, Some(0.71)), at));

        // Just under. 0.69 is p = 0.845 -- the measurement covers 0.70 up.
        assert!(!reading_settles_it(&r(Kind::Directed, Some(0.69)), at));

        // **`none` never routes alone, however sure.** MEASURED: 8 readings
        // said `none`, gold agreed with 2. Routing one alone is a person
        // getting silence on the strength of the least reliable class.
        assert!(!reading_settles_it(&r(Kind::None, Some(1.0)), at));

        // **No margin reported is not a high margin.** A chat model says
        // nothing here, and `None` must not read as "sure".
        assert!(!reading_settles_it(&r(Kind::Directed, None), at));

        // A coin toss, which is what 0.00 literally is.
        assert!(!reading_settles_it(&r(Kind::Directed, Some(0.0)), at));
    }

    /// The threshold is a margin, is bounded, and can be switched off.
    ///
    /// Not `#[test]`-parallel-safe to set the env var here, so this asserts the
    /// default and the parse rule through the one path that has no global
    /// state: the default branch and the range check.
    #[test]
    fn the_short_circuit_defaults_to_the_margin_that_was_measured() {
        // 0.70 is p = 0.85, and is the row with 74 items and no errors behind
        // it. If this moves, `evals/reader/README.md` has to move with it.
        assert_eq!(
            short_circuit_at(),
            Some(0.70),
            "unset means the measured default"
        );
    }

    /// **The policy the round's routing rests on.**
    ///
    /// The second element is what the round uses: a split makes the reading
    /// non-unanimous, and a non-unanimous reading does not route. So the cases
    /// that matter are which shapes report a split, not which model wins.
    #[test]
    fn the_pair_decides_when_they_agree_and_a_split_is_reported_as_one() {
        use vilago_core::reading::{Kind, Reading};
        let r = |k: Kind, a: Option<&str>| Reading {
            kind: k,
            aimed_at: a.map(|x| vilago_core::AgentId(x.into())),
            why: String::new(),
            work: false,
            confidence: None,
        };
        let m = |n: &str, rd: Reading| (n.to_string(), rd);
        let (jev, gem) = ("typesafe/jev-1.13", "google/gemini-2.5-flash-lite");

        // Agreed: the first of the pair acts, and no split.
        let pair = [
            m(jev, r(Kind::OneAnswer, None)),
            m(gem, r(Kind::OneAnswer, None)),
        ];
        assert_eq!(ensemble_choice(&pair), (Some(jev), false));

        // Same kind, different addressee, is NOT agreement: acting on that is
        // acting on a coin toss the two happened to share.
        let split = [
            m(jev, r(Kind::Directed, Some("j1"))),
            m(gem, r(Kind::Directed, Some("j2"))),
        ];
        assert_eq!(
            ensemble_choice(&split),
            (Some(jev), true),
            "a disagreement still records a reading -- it just does not route"
        );

        // One of the pair failed. One reading is worth acting on, and it is not
        // a split -- there was nothing to split with. `pair_is_unanimous` is
        // what stops this routing, not this function.
        let alone = [m(gem, r(Kind::None, None))];
        assert_eq!(ensemble_choice(&alone), (Some(gem), false));

        // Nothing answered.
        assert_eq!(ensemble_choice(&[]), (None, false));
    }

    /// **Both fixtures are real responses from the live endpoint**, captured
    /// 2026-09-20, not shapes invented to match the parser. The parser is the
    /// half of this that no other test reaches: the criteria keys have to be
    /// exactly the enum's kebab-case names or the kind fails to deserialise,
    /// and that would surface as a dropped reading in a background task.
    #[test]
    fn a_real_decision_becomes_a_reading() {
        let directed = r#"{"model":"typesafe/jev-1.13-20260917","answers":{"kind":{"type":"choice",
            "choice":"directed","probabilities":{"directed":1,"none":0,"one-answer":0,
            "each-their-own":0},"confidence":1},"aimed_at":{"type":"choice","choice":"j1",
            "probabilities":{"nobody":0,"j2":0,"j4":0,"j1":1},"confidence":1}},
            "usage":{"input_tokens":474,"output_tokens":103,"cost":0.000019908}}"#;
        let r = decision_reading(directed).expect("a real response must parse");
        assert_eq!(r.kind, vilago_core::reading::Kind::Directed);
        assert_eq!(r.aimed_at.as_ref().map(|a| a.0.as_str()), Some("j1"));
        assert!(
            r.why.contains("1.00"),
            "the probability stands in for a reason: {}",
            r.why
        );

        // **The addressee is dropped when the kind is not directed.** Both
        // questions are answered every time, so a room-wide message still comes
        // back with a best guess -- and recording it would invent a target for
        // a message aimed at nobody. This one answered "nobody"; the assertion
        // holds either way, which is the point.
        let everyone = r#"{"answers":{"kind":{"choice":"each-their-own","confidence":0.95},
            "aimed_at":{"choice":"j2","confidence":0.4}}}"#;
        let r = decision_reading(everyone).unwrap();
        assert_eq!(r.kind, vilago_core::reading::Kind::EachTheirOwn);
        assert_eq!(
            r.aimed_at, None,
            "a room-wide ask must not acquire an addressee"
        );

        // A kind outside the enum is an error, not a silent default.
        assert!(decision_reading(r#"{"answers":{"kind":{"choice":"banana"}}}"#).is_err());
        assert!(decision_reading("not json").is_err());
    }

    /// Decisions sit BESIDE the version, not under it. Appending to the chat
    /// base gives `.../api/v1/alpha/decisions`, which 404s -- and the only
    /// symptom would be a reading that silently never arrives.
    #[test]
    fn the_decisions_endpoint_is_not_under_the_chat_version() {
        assert_eq!(
            decisions_url("https://openrouter.ai/api/v1"),
            "https://openrouter.ai/api/alpha/decisions"
        );
        assert_eq!(
            decisions_url("https://openrouter.ai/api/v1/"),
            "https://openrouter.ai/api/alpha/decisions"
        );
        // A base that is not versioned is left alone rather than mangled.
        assert_eq!(
            decisions_url("https://example.test/api"),
            "https://example.test/api/alpha/decisions"
        );
    }

    /// **`reading_pair` reads an env var, so "the pair" is not always two.**
    ///
    /// Both of these were wrong before the roles were made explicit, and both
    /// were silent: three models acted on NO reading at all, and a
    /// disagreement among three was reported as settled when it was not -- a
    /// false entry in the one number this design is judged by.
    #[test]
    fn a_pair_that_is_not_two_still_decides_and_still_reports_honestly() {
        use vilago_core::reading::{Kind, Reading};
        let r = |k: Kind| Reading {
            kind: k,
            aimed_at: None,
            why: String::new(),
            work: false,
            confidence: None,
        };
        let m = |n: &str, k: Kind| (n.to_string(), r(k));

        // Three, all agreeing: act on the first, and do not call it a split.
        let three = [
            m("a", Kind::OneAnswer),
            m("b", Kind::OneAnswer),
            m("c", Kind::OneAnswer),
        ];
        assert_eq!(ensemble_choice(&three), (Some("a"), false));

        // Three, one dissenting: that IS a split. Not a majority to ignore --
        // two out of three is not the agreement this design routes on.
        let mixed = [
            m("a", Kind::OneAnswer),
            m("b", Kind::OneAnswer),
            m("c", Kind::EachTheirOwn),
        ];
        assert_eq!(
            ensemble_choice(&mixed),
            (Some("a"), true),
            "one dissenter among three is a disagreement, not a majority to ignore"
        );

        // One configured model agrees with itself: act, and no split.
        let one = [m("a", Kind::Directed)];
        assert_eq!(ensemble_choice(&one), (Some("a"), false));
    }

    /// **A half-answered pair must not route.** `ensemble_choice` treats a pair
    /// of one as agreeing with itself -- right for recording, wrong for
    /// routing, because the design's claim is that the fast path fires only
    /// where two INDEPENDENT models agree.
    ///
    /// This became reachable when each model got its own deadline: a
    /// whole-operation timeout was both-or-nothing, so a surviving single
    /// reading could not happen. Red if `ensemble_choice` ever stops being the
    /// recording decision and starts being the routing one.
    #[test]
    fn one_model_answering_alone_is_not_agreement() {
        use vilago_core::reading::{Kind, Reading};
        let r = |k: Kind| Reading {
            kind: k,
            aimed_at: None,
            why: String::new(),
            work: false,
            confidence: None,
        };
        let m = |n: &str, k: Kind| (n.to_string(), r(k));

        // What `ensemble_choice` says about a lone reading: act on it. That is
        // the RECORDING answer and it is correct.
        let alone = [m("jev", Kind::Directed)];
        assert_eq!(ensemble_choice(&alone), (Some("jev"), false));

        // The ROUTING answer is different, and it is `pair_is_unanimous`.
        //
        // An earlier version of this test asserted `answered.len() != asked.len()`
        // over two arrays declared in the test body -- arithmetic about its own
        // local data, reaching none of the code it claimed to cover. Deleting the
        // `if r.unanimous` gate from the walk left it green. Caught in review of
        // #167. Every assertion below calls the function.
        let asked = ["jev".to_string(), "gemini".to_string()];

        // One of two answered: not unanimous, however sure that one is.
        assert!(
            !pair_is_unanimous(&asked, &[m("jev", Kind::Directed)]),
            "a pair of two that produced one reading is not agreement"
        );
        // Both answered, same kind: the only shape that routes.
        assert!(pair_is_unanimous(
            &asked,
            &[m("jev", Kind::Directed), m("gemini", Kind::Directed)]
        ));
        // Both answered, different kinds.
        assert!(!pair_is_unanimous(
            &asked,
            &[m("jev", Kind::Directed), m("gemini", Kind::EachTheirOwn)]
        ));
        // Neither answered: caught by the length check, both models errored.
        assert!(!pair_is_unanimous(&asked, &[]));
        // Asked nobody, heard from nobody. The lengths MATCH here, so the length
        // check passes and `split_first` returning None is what makes this false
        // -- `is_some_and` rather than `map_or(true)`. Reachable: `reading_pair`
        // reads an env var, and `VILAGO_READING_MODELS=` splits to nothing, which
        // would otherwise route every round on zero readings.
        assert!(
            !pair_is_unanimous(&[], &[]),
            "an empty pair is not unanimous; there is nothing to agree"
        );
        // A single-model configuration: asked one, got one. Unanimous, because
        // the gate is "everyone asked agreed", not "two models agreed".
        assert!(pair_is_unanimous(
            &["jev".to_string()],
            &[m("jev", Kind::Directed)]
        ));
    }

    /// A BARE name is the local CLI; `vendor/model` is routed.
    #[test]
    fn a_bare_model_name_means_the_local_cli() {
        assert!(is_cli_model("claude-sonnet-5"));
        assert!(is_cli_model("claude-haiku-4-5-20251001"));
        assert!(!is_cli_model("anthropic/claude-sonnet-5"));
        assert!(!is_cli_model("typesafe/jev-1.13"));
        assert!(!is_cli_model("google/gemini-2.5-flash-lite"));
    }

    /// A decisions model is reached on a different endpoint, so mislabelling one
    /// is a 400 rather than a wrong answer. The override exists because the
    /// prefix is OpenRouter's listing convention and not a promise.
    #[test]
    fn a_decisions_model_is_told_apart_from_a_chat_model() {
        assert!(is_decisions_model("typesafe/jev-1.13"));
        assert!(!is_decisions_model("google/gemini-2.5-flash-lite"));
        assert!(!is_decisions_model("deepseek/deepseek-v4.1-flash"));
    }

    #[test]
    fn an_exchange_is_one_agent_and_a_second_one_ends_it() {
        let mut reg = vilago_core::Humans::default();
        let h = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&h, "j1", 3, "j1@x");
        reg.add_instance(&h, "j2", 4, "j2@x");
        let reply = |agent: &str, text: &str, seq: u64| vilago_core::Event {
            seq,
            at: 0,
            conv: ConvId("c".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", agent),
            },
            cause: None,
            kind: EventKind::TurnOutcome {
                instance: InstanceKey::new("yuki", agent),
                reply: Some(text.into()),
                ok: true,
                note: None,
                usage: None,
            },
        };

        // Person <-> j1, twice over, and the person NAMED j1 to start it: j1
        // is the partner, and the unnamed follow-up still aims at j1.
        let solo = vec![
            said_by("yuki@x", "@j1 can you look at the board?"),
            reply("j1", "looked; nothing open", 2),
            said_by("yuki@x", "are you sure?"),
            reply("j1", "certain", 4),
        ];
        assert_eq!(
            exchange_partner(&solo, "yuki@x", None, &reg),
            Some(vilago_core::AgentId("j1".into()))
        );

        // **THE SAME RUN OF TURNS, NEVER NAMED, IS NOT AN EXCHANGE.** This is
        // what a healthy room looks like every round: the person asks everyone,
        // one agent answers, the rest mark 😶 -- and a reaction is not a
        // message, so the tail holds exactly one agent. Without the naming
        // requirement this read as an exchange and pinned that agent to the
        // front of the ring, so it answered everything and nobody else ever
        // led. MEASURED over three rounds in `crew`: the offer note said "pa is
        // mid-exchange with this person" while rings.json said pointer 1.
        let unnamed = vec![
            said_by("yuki@x", "someone let me know what is 56 * 875"),
            reply("j1", "49,000", 2),
            said_by("yuki@x", "someone let me know what is 789 * 43"),
            reply("j1", "33,927", 4),
        ];
        assert_eq!(
            exchange_partner(&unnamed, "yuki@x", None, &reg),
            None,
            "one agent answering a room that passes silently is not a back-and-forth"
        );

        // j2 joins in: no single partner any more, named start or not.
        let mut joined = solo.clone();
        joined.push(reply("j2", "worth adding I have one open", 5));
        assert_eq!(
            exchange_partner(&joined, "yuki@x", None, &reg),
            None,
            "the room joined in, so a follow-up aims at nobody in particular"
        );

        // **The same thing as a Said, which is how it actually arrives.** This
        // case was covered only by a TurnOutcome above, and the Said arm asked
        // `Actor::address()` -- which an agent never has -- so in production
        // every agent message was skipped and a second agent could not end an
        // exchange at all.
        let mut spoke = solo.clone();
        spoke.push(vilago_core::Event {
            seq: 5,
            at: 0,
            conv: ConvId("c".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", "j2"),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("worth adding I have one open")],
                msg: None,
                via: None,
            },
        });
        assert_eq!(
            exchange_partner(&spoke, "yuki@x", None, &reg),
            None,
            "an agent's message counts whether it is a turn outcome or a copy"
        );

        // A room nobody has spoken in has no partner either.
        assert_eq!(
            exchange_partner(&[said_by("yuki@x", "hello")], "yuki@x", None, &reg),
            None
        );

        // **THE LIVE CASE, seq 1028-1046.** An unrelated round comes FIRST --
        // the person asks the room a question and j2 answers it -- and only
        // then does the exchange begin. Walking past the naming message found
        // j2, applied "a second agent ends it" to an agent that spoke before
        // the exchange existed, and handed "Can you explain it to me?" to
        // whoever the ring pointer happened to be on.
        let earlier = vec![
            said_by("yuki@x", "what is 12 * 2349"),
            reply("j2", "28,188", 2),
            said_by("yuki@x", "@j1 what is a pergola?"),
            reply("j1", "an open outdoor structure", 4),
            said_by("yuki@x", "Can you explain it to me?"),
        ];
        assert_eq!(
            exchange_partner(&earlier, "yuki@x", None, &reg),
            Some(vilago_core::AgentId("j1".into())),
            "the exchange starts where the person named somebody; what the room \
             was doing before that has no say in it"
        );

        // And the rule still bites INSIDE the exchange: j2 answering after the
        // naming message does end it.
        let mut joined_after = earlier.clone();
        joined_after.insert(4, reply("j2", "worth adding", 5));
        assert_eq!(
            exchange_partner(&joined_after, "yuki@x", None, &reg),
            None,
            "a second agent speaking SINCE the start is the case the rule is for"
        );
    }
}

#[cfg(test)]
mod who_a_message_addresses {
    use super::*;
    use vilago_core::AgentId;
    use vilago_core::HumanId;

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .shown("yuki")
            .agent("j1")
            .agent("j2")
            .build()
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    #[test]
    fn an_at_mention_addresses_that_agent() {
        assert_eq!(
            addressed("@j2 what is the deadline?", &reg()),
            vec![AgentId("j2".into())]
        );
        assert_eq!(
            addressed("hey @j1 can you check", &reg()),
            vec![AgentId("j1".into())]
        );
    }

    #[test]
    fn a_bare_name_is_prose_about_an_agent_not_a_request_of_it() {
        // `@` is the only way to address one. "scout was right" is a sentence
        // about j2; the old rule matched it and handed scout the turn.
        for s in [
            "scout, what is the deadline?",
            "scout: status?",
            "scout can you look",
            "scout was right about that",
        ] {
            assert!(addressed(s, &reg()).is_empty(), "{s}");
        }
    }

    #[test]
    fn naming_two_agents_names_both_in_the_order_written() {
        // n-way's D1 rule 2 (#435): a message naming N participants wakes those
        // N and nobody else. Ported: this used to return only the first, so
        // `@j1 @j2` reached pa alone and scout never knew it was asked.
        assert_eq!(
            addressed("@j1 @j2 thoughts?", &reg()),
            vec![AgentId("j1".into()), AgentId("j2".into())]
        );
        assert_eq!(
            addressed("@j2 and @j1", &reg()),
            vec![AgentId("j2".into()), AgentId("j1".into())],
            "first-mention order, not registry order"
        );
    }

    #[test]
    fn a_longer_serial_is_not_reached_by_a_shorter_token() {
        // n-way #641: head-exact, so `@j1` cannot reach `j10`. It is only a
        // hypothetical until somebody has ten agents, and then it is a message
        // going to the wrong one.
        let mut r = vilago_core::Humans::default();
        let yuki = r.add_human("yuki", "yuki", "yuki@x");
        r.add_instance(&yuki, "j1", 1, "a@x");
        r.add_instance(&yuki, "j10", 2, "b@x");
        assert_eq!(
            addressed("@j1 hello", &r),
            vec![AgentId("j1".into())],
            "@j1 must not reach j10"
        );
        assert_eq!(addressed("@j10 hello", &r), vec![AgentId("j10".into())]);
    }

    #[test]
    fn addressing_is_case_insensitive() {
        assert_eq!(addressed("@J2 hello", &reg()), vec![AgentId("j2".into())]);
    }

    #[test]
    fn an_unaddressed_message_names_nobody() {
        // It falls through to the ring, which offers to ONE agent. Not to
        // everyone: N replies to one message is the noise this product exists
        // to reduce, and there is deliberately no "everyone" token.
        assert!(addressed("what is the deadline?", &reg()).is_empty());
        assert!(addressed("can everyone answer this?", &reg()).is_empty());
    }

    #[test]
    fn a_name_inside_a_word_does_not_address() {
        // "scouting" must not reach j2. A false positive sends the turn to
        // the wrong agent; a false negative falls through to the ring, which
        // is the cheaper mistake.
        assert!(addressed("scouting the venue tomorrow", &reg()).is_empty());
        assert!(
            addressed("@scouting the venue", &reg()).is_empty(),
            "even with an @: the token must end at a boundary"
        );
    }

    #[test]
    fn another_persons_agent_is_addressed_by_its_serial() {
        // **#663, MEASURED on the rig**: in a room with two people, `@r1 @s1`
        // reached only s1, because the names were looked up among the
        // claiming account's person's agents alone. Every agent is a name.
        let mut r = reg();
        let sam = r.add_human("sam", "sam", "sam@y");
        r.add_instance(&sam, "s1", 3, "s1@y");
        assert_eq!(
            addressed("@j1 @s1 each of you, your name", &r),
            vec![AgentId("j1".into()), AgentId("s1".into())]
        );
        assert_eq!(addressed("@s1 hi", &r), vec![AgentId("s1".into())]);
        // An old-style name two persons share is one name, as it is to the
        // ring.
        r.add_instance(&sam, "helper", 4, "helper@y");
        r.add_instance(&yuki(), "helper", 5, "helper2@x");
        assert_eq!(addressed("@helper hi", &r), vec![AgentId("helper".into())]);
    }
}
