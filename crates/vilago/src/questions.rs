use crate::accounts::AccountMap;
use crate::cli::refuse_an_effort_the_model_does_not_have;
use crate::config;
use crate::dc::Accounts;
use crate::dc::Context;
use crate::onboarding::configure;
use crate::onboarding::write_definition;
use crate::providers::provider_for;
use crate::provision::assignment_for;
use crate::provision::assignment_provider;
use crate::provision::can_place;
use crate::provision::give_it_its_person;
use crate::provision::join_room;
use crate::provision::provider_answers;
use crate::provision::say_from;
use crate::rooms::open_seat;
use crate::rooms::seat_of;
use crate::state::instance_dir;
use crate::state::save_state;
use crate::state::Assignment;
use crate::state::State;
use crate::turn::remember_provider;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;

/// The longest provider or model name the harness puts in a question, in
/// runes. Real ones are a few dozen; the model is agent-written.
pub(crate) const SHOWN_NAME_CHARS: usize = 100;

/// A request the harness has to put to a person, from any of the stores.
pub(crate) use vilago_core::proposals::{Question, What};

/// **The request as the person reads it, split from its numbered answers**
/// (#840): the Tasks app's screen A shows `body`, and the answers become its
/// buttons -- `yes`, `no`, and `always` as the standing switch where a `3` is
/// offered.
pub(crate) struct Asking {
    pub(crate) body: String,
    pub(crate) yes: String,
    pub(crate) no: String,
    pub(crate) always: Option<String>,
}

/// [`question_text`], split for a screen (#840).
pub(crate) fn asking(home: &Path, st: &State, q: &Question) -> Asking {
    split_answers(&question_text(home, st, q))
}

/// **The closing `1 - …`, `2 - …` and optional `3 - …` lines, read from the
/// end.** Agent-written text never starts a line with `N - ` -- it is one
/// line, or quoted after `> ` -- so the last lines are the harness's own.
/// Anything else has no answers block: Allow and Don't allow, and the whole
/// text as the body.
fn split_answers(text: &str) -> Asking {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let n = lines.len();
    let answers = |k: usize| -> Option<Vec<String>> {
        if n <= k {
            return None;
        }
        (0..k)
            .map(|i| {
                lines[n - k + i]
                    .strip_prefix(&format!("{} - ", i + 1))
                    .map(str::to_string)
            })
            .collect()
    };
    let Some(got) = answers(3).or_else(|| answers(2)) else {
        return Asking {
            body: text.trim().to_string(),
            yes: "Allow".to_string(),
            no: "Don't allow".to_string(),
            always: None,
        };
    };
    Asking {
        body: lines[..n - got.len()].join("\n").trim().to_string(),
        yes: got[0].clone(),
        no: got[1].clone(),
        always: got.get(2).cloned(),
    }
}

/// The question as the person reads it: exactly what would happen, in the
/// harness's words rather than the agent's.
///
/// **The spec with its backend prefix, not the plain name**, because that is
/// what gets installed and a plain name does not say which backend it
/// resolves to. And the numbered answers the owner asked for: something
/// simple, easy to type.
pub(crate) fn question_text(home: &Path, st: &State, q: &Question) -> String {
    match &q.what {
        // **A removal** (Yuki, 2026-10-09): what goes, and that it goes for
        // everyone.
        What::Install(p) if p.remove => format!(
            "{} asks the foreman to remove {}: {} {}.\n\
             It is removed for everyone here, and is off every agent's PATH from its \
             next turn.\n\n\
             1 - Remove it\n\
             2 - Don't remove it",
            q.asked_by.0,
            p.tool,
            p.installs(),
            p.version
        ),
        What::Install(p) => {
            let size = match vilago_core::mise::installed_size(&p.tool) {
                Some(n) => format!("about {}", vilago_core::mise::human(n)),
                None => "an unknown amount of space".to_string(),
            };
            // `board::compared` masks this figure in a card's facts (#1740): reword both together.
            let free = vilago_core::mise::free_bytes(&vilago_core::mise::install_target(home))
                .map(|n| format!("{} free", vilago_core::mise::human(n)))
                .unwrap_or_else(|| "free space unknown".to_string());
            format!(
                "{} asks the foreman to install {}: {} {}.\n\
                 It takes {size}, and there is {free}. The foreman installs it as the harness, outside \
                 every agent's sandbox, and it is there for everyone here.\n\n\
                 1 - Install it\n\
                 2 - Don't install it",
                q.asked_by.0,
                p.tool,
                p.installs(),
                p.version
            )
        }
        What::Create(p) => {
            // **Agent-written, so one line each and capped.** The preamble,
            // purpose and model come from the agent's tool call, and a
            // newline in any of them would let it add "1 - ..." lines of its
            // own to the harness's question (the merge agent's follow-up on
            // #281). The preamble is shown as the definition will carry it.
            let line = |s: &str| vilago_core::text::one_line(s, SHOWN_NAME_CHARS);
            let on = match (&p.provider, &p.model) {
                (Some(pr), Some(m)) => format!(" on {} ({})", line(pr), line(m)),
                (Some(pr), None) => format!(" on {}", line(pr)),
                _ => String::new(),
            };
            let what = match p.persona.preamble_as_written() {
                w if !w.is_empty() => w,
                _ => vilago_core::text::one_line(
                    &p.purpose,
                    vilago_core::persona::MAX_PREAMBLE_CHARS,
                ),
            };
            // **An envoy is named as one** (#971 PR 3a).
            let noun = if p.kind.restricted() {
                "envoy"
            } else {
                "agent"
            };
            format!(
                "{} asks to create a new {noun}{on}:\n\"{}\"\n\
                 It gets a chatmail account of its own, and {}.\n\n\
                 1 - Create the {noun}\n\
                 2 - Don't create it",
                q.asked_by.0,
                what,
                if p.room {
                    "joins the room it was asked for in"
                } else {
                    "starts in a one-to-one of its own with you"
                }
            )
        }
        What::Edit(changes) => {
            let key = InstanceKey::new(&q.human.0, &q.asked_by.0);
            edit_question(home, st, &key, changes)
        }
        // **The harness's own summary of the write**, so the person approves
        // what will actually happen with their account, not the agent's
        // phrasing. The action reaches outside the harness (a calendar write,
        // and later a mail send) and the harness carries it out itself, with
        // the credential the agent never sees (#444/#455).
        // **And what is too long for that line, whole** (#469): a calendar
        // note or the entire mail, agent-written lines quoted, so nothing is
        // approved unseen.
        // **A ring note's gift** (#1023): no account in it, so not the
        // footer below; the ring's words are labelled as the ring's.
        What::Act(a @ vilago_core::actions::Action::TaskGift(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\nIt goes on their list only if you say yes.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A watch** (#1987): what it will tell them, in their words, and
        // that nobody in the group is told. No account of theirs in it.
        What::Act(a @ vilago_core::actions::Action::WatchStart(w)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            // **Who reads it, when it isn't the agent itself** (a Codex
            // agent's group is read by the install's connection).
            let reader = crate::observing::reader_line(home, st, w)
                .map(|l| format!("{l}\n"))
                .unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}{reader}\nIt starts only if you say yes.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A key to paste** (#1981): only the card's sealed field can
        // carry it, so a reply here can't say yes.
        What::Act(a @ vilago_core::actions::Action::ConnectionChange(c)) if c.paste.is_some() => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 Paste the key on this request's card in your Tasks app and tap Store it: it's \
                 sealed on your device, and a reply here can't carry it.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A held request** (Ponto step 4b): the agent sends it again, and
        // the proxy, not the agent, puts the secret on it. **Money, once**
        // (#2039): no answer for more than this request.
        What::Act(a @ vilago_core::actions::Action::ConnectionChange(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 A yes lets exactly this request through, once, when it sends it again. The \
                 proxy puts the connection's secret on it -- your agents never see it.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A call to a connection's MCP tool** (Ponto step 9b2): the agent
        // calls it again, and the harness, not the agent, holds its key.
        What::Act(a @ vilago_core::actions::Action::McpCall(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 A yes lets exactly this call run, once, when it calls it again. The harness \
                 makes the call through your connection -- your agents never see its key.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A bug report** (#2078): the whole text as it will be posted, every
        // line the agent's quoted, and no standing yes.
        What::Act(a @ vilago_core::actions::Action::IssueReport(r)) => {
            let notice = if r.repo == vilago_core::bug_reports::ISSUE_REPO {
                "This goes on Vilago's public issue tracker, where anyone can read it."
            } else {
                "This goes on the issue tracker below. It may be public."
            };
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{notice}\n{} asks to {}.\n{details}\nIt's posted only if you say yes, once, exactly as \
                 above.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **vilago's service list, to sign** (#2074 PR 3): what it changes,
        // in the harness's words, and Always allow as the third answer.
        What::Act(a @ vilago_core::actions::Action::ServiceListSign(l)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            let though = if l.read_others {
                "The turn that asked read what other people wrote, so I'm asking even though \
                 you said not to.\n\n"
            } else if l.asked_though_always {
                "This one changes where people go for their key or how a service works, so I'm \
                 asking even though you said not to.\n\n"
            } else {
                ""
            };
            format!(
                "{though}{} asks to {}.\n{details}\nIt's signed only if you say yes, once, \
                 exactly as checked.\n\n\
                 1 - {}\n\
                 2 - Don't sign it\n\
                 3 - Sign it, and sign lists for {} without asking me, unless one changes where \
                 people go for their key or how a service works",
                q.asked_by.0,
                a.summary(),
                a.do_line(),
                vilago_core::text::one_line(&l.by_name, 80)
            )
        }
        // **A file to sign with its person's own key** (#2112 PR C): what it
        // is and what it says, in the harness's words with the file's own
        // quoted, and two answers only: a signature can bind them.
        What::Act(a @ vilago_core::actions::Action::FileSign(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\nIt's signed only if you say yes, once, exactly these \
                 bytes.\n\n\
                 1 - {}\n\
                 2 - Don't sign it",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A press that would pay on a website** (#2040): the page's words,
        // quoted, and once only.
        What::Act(a @ vilago_core::actions::Action::BrowserPay(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 A yes lets exactly this press through, once, when it presses it again. It \
                 will take your money if the site charges it; no yes covers another press.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **A server's changed tool list** (Ponto step 9b2): a yes is for
        // the list; its calls then go, but money's (#2039).
        What::Act(a @ vilago_core::actions::Action::McpTools(_)) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 A yes lets your agents use its tools as listed now, with no card. Only a call \
                 that may move money asks you first, each time.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        What::Act(a) => {
            let details = a.details().map(|d| format!("\n{d}\n")).unwrap_or_default();
            format!(
                "{} asks to {}.\n{details}\n\
                 The harness does this itself, with your account -- your agents never see the \
                 password.\n\n\
                 1 - {}\n\
                 2 - Don't",
                q.asked_by.0,
                a.summary(),
                a.do_line()
            )
        }
        // **What a yes would make**: the person's first agent and what it
        // runs on (#686). A yes that could not be carried out is refused in
        // `ask_questions` before this is reached; read here again only if
        // the provider changed in between, and then said rather than asked.
        What::Invite(i) => vilago_core::Invites::open(home)
            .and_then(|store| {
                crate::inviting::plan(home, st, &store, &i.name, &q.human, &q.asked_by)
            })
            .map(|plan| crate::inviting::question(&q.asked_by, i, &plan))
            .unwrap_or_else(|e| {
                format!(
                    "{} asks to invite {}, and a yes would fail: {e:#}\n\n\
                     1 - Try anyway\n\
                     2 - Don't",
                    q.asked_by.0,
                    vilago_core::text::one_line(i.whom(), vilago_core::invites::MAX_NAME_CHARS)
                )
            }),
        // **Who asks, into what, and who is there** (#687): the group's name
        // is agent-written, so one line and capped; the members are the
        // harness's own list.
        What::Join(j) => {
            let by = crate::reviews::owner_of(&st.registry, &j.by.human);
            format!(
                "{by} asks {} to join the group \"{}\", with {}.\n\n\
                 1 - Join\n\
                 2 - Don't",
                st.registry.shown(&q.asked_by),
                vilago_core::text::one_line(&j.name, 64),
                j.members.join(", ")
            )
        }
        // **Whose request, what is sent, and what a yes allows** (#689): the
        // title and note as they will reach the agent, the note quoted
        // whole, each line after `> ` so nothing in it reads as an option.
        What::Ask(a) => crate::asks::question(&st.registry, &q.asked_by, a),
    }
}

/// Settle `q` with the person's answer, and what to say back -- **or an
/// `Err` when it was not taken** (#840): a request already settled, or not
/// this person's. [`decided`] says which.
fn try_answer(
    home: &Path,
    st: &State,
    q: &Question,
    human: &vilago_core::HumanId,
    yes: bool,
) -> Result<String> {
    match &q.what {
        What::Install(p) => vilago_core::Installs::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|_| match (yes, p.remove) {
                (true, true) => format!(
                    "Removing {} now. It is off every agent's PATH from its next turn.",
                    p.tool
                ),
                (false, true) => format!("OK, {} stays.", p.tool),
                (true, false) => format!(
                    "Installing {} now. {} can use it from its next turn after it is in.",
                    p.tool, q.asked_by.0
                ),
                (false, false) => format!("OK, {} will not be installed.", p.tool),
            }),
        What::Create(_) => vilago_core::Provisioning::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|_| {
                if yes {
                    "Creating the agent now. It will say hello shortly.".to_string()
                } else {
                    "OK, the agent will not be created.".to_string()
                }
            }),
        // **A definition change is written here, on the yes**: it is one
        // file, and the person should be told it is done rather than that
        // it will be. **A provider switch is not**: it changes `State`,
        // which only the loop holds, and asks the new provider to answer
        // first -- so it is left to `apply_pending_edits`, which says when
        // it is done. That pass is also the net for a crash between the
        // store's yes and a definition write.
        What::Edit(_) => vilago_core::Edits::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|pending| match pending {
                None => "OK, nothing about it changes.".to_string(),
                Some(req) if req.changes.needs_state() => format!(
                    "Changing {} now. I will say here when it is done.",
                    req.asked_by.0
                ),
                Some(req) => settle_edit(home, st, &req)
                    .unwrap_or_else(|| "That change was already made.".to_string()),
            }),
        // **Carried out off the loop, like an install**: the write reaches the
        // network with the person's credential, then a read-only sync follows,
        // so it is left to `action_pending` rather than run in the answer.
        What::Act(_) => vilago_core::OwnerActions::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|pending| match pending {
                None => "OK, I won't.".to_string(),
                Some(_) => "Doing it now -- I'll say here when it's done.".to_string(),
            }),
        // **Made off the loop, like a new agent**: an account, a provider
        // that must answer first, and a link to post (`invite_pending`). One
        // that asks no name is never answered by its label (#982 minors).
        What::Invite(i) => vilago_core::Invites::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|pending| match (pending, i.labelled) {
                (None, true) => "OK, nobody will be invited.".to_string(),
                (None, false) => format!("OK, {} will not be invited.", i.name),
                (Some(_), true) => {
                    "Making the invite now. The link comes here in a moment.".to_string()
                }
                (Some(_), false) => format!(
                    "Making {}'s invite now. The link comes here in a moment.",
                    i.name
                ),
            }),
        // **Added off the loop**: the agent that made the group adds it
        // (`groups::join_pending`).
        What::Join(j) => vilago_core::groupjoins::GroupJoins::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|pending| match pending {
                None => format!("OK, {} will not join \"{}\".", q.asked_by.0, j.name),
                Some(_) => format!("{} is joining \"{}\" now.", q.asked_by.0, j.name),
            }),
        // **Opened off the loop** (`asks::carry_out`): the row is allowed and
        // the two agents given each other's contact.
        What::Ask(a) => vilago_core::workasks::WorkAsks::open(home)
            .and_then(|s| s.answer(q.seq, human, yes))
            .map(|pending| match pending {
                None => format!("OK, {} will not do \"{}\".", q.asked_by.0, a.title),
                Some(_) => format!("{} can do \"{}\" now.", q.asked_by.0, a.title),
            }),
    }
}

/// **An envoy's proposed Job, whole** (#971 transparency): the title as it
/// would be, the details as they would be, quoted line by line as a persona
/// is, and the warning that a yes makes them public. What is unchanged is
/// shown as it is, so the person reads the whole Job they say yes to.
fn envoy_job_question(
    key: &InstanceKey,
    now: &vilago_core::Definition,
    changes: &vilago_core::edits::Changes,
) -> String {
    let title = changes
        .role
        .as_deref()
        .or(now.role.as_deref())
        // Whole: a title is at most `ROLE_CHARS`, and what is said yes to is
        // what is written (the final review's M5).
        .map(|t| {
            format!(
                "\"{}\"",
                vilago_core::text::one_line(t, vilago_core::definition::ROLE_CHARS)
            )
        })
        .unwrap_or_else(|| "none".into());
    let details = changes
        .persona
        .as_deref()
        .or(now.persona_text())
        .unwrap_or("");
    let quoted: String = details
        .split(|c| c == '\n' || vilago_core::edits::breaks_a_line(c))
        .map(|l| format!("> {l}\n"))
        .collect();
    format!(
        "{a} asks to change its Job:\n\n\
         Title: {title}{t}\n\n\
         Details{d}:\n{}\n\n\
         Anyone {a} talks to may learn this Job, and each group it's in is shown it. \
         Write rules, not private facts.\n\n\
         It applies from its next turn.\n\n\
         1 - Change it\n\
         2 - Don't change it",
        quoted.trim_end(),
        a = key.agent.0,
        t = if changes.role.is_some() {
            ""
        } else {
            " (as it is)"
        },
        d = if changes.persona.is_some() {
            format!(
                ", replaced whole by this ({} characters)",
                details.chars().count()
            )
        } else {
            " (as they are)".to_string()
        },
    )
}

/// The question for a change an agent asked to make to itself: each field,
/// what it is now and what it would be.
///
/// **The persona is shown whole, each line after `> `.** The person approves
/// exactly what will be written, and a persona is agent-written text that may
/// run to many lines: quoting every line keeps any `1 - ...` line inside it
/// visibly part of the quote rather than the harness's own options (the merge
/// agent's point on #281, made there for one-line fields).
pub(crate) fn edit_question(
    home: &Path,
    st: &State,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> String {
    let now = vilago_core::Definition::load(&instance_dir(home, key)).unwrap_or_default();
    // **An envoy's Job is put whole, as its Job, with what a yes makes
    // public** (#971 transparency, Yuki 2026-10-20). It proposes nothing else
    // (`edit_agent`'s `envoy_refusal`).
    if st.registry.is_envoy(key)
        && !changes.fields().is_empty()
        && changes
            .fields()
            .iter()
            .all(|f| matches!(*f, "role" | "persona"))
    {
        return envoy_job_question(key, &now, changes);
    }
    let line = |s: &str| vilago_core::text::one_line(s, SHOWN_NAME_CHARS);
    let mut parts: Vec<String> = Vec::new();
    if changes.switches_provider() {
        let runs_on = |name: &str, model: Option<&str>| {
            format!(
                "{} ({})",
                line(name),
                model
                    .map(line)
                    .unwrap_or_else(|| "its default model".into())
            )
        };
        let cfg = crate::providers::load_config(home).ok();
        let current = cfg
            .as_ref()
            .and_then(|c| provider_for(home, c, st, key).ok())
            .map(|c| runs_on(&c.name, c.provider.model_name()))
            .unwrap_or_else(|| "unknown".into());
        let target = cfg
            .as_ref()
            .and_then(|c| target_assignment(home, c, st, key, changes).ok())
            .flatten()
            .map(|(a, prov)| runs_on(&a.provider, prov.model_name()))
            .unwrap_or_else(|| "unknown".into());
        parts.push(format!("Runs on: {target} (now {current})"));
    }
    if let Some(n) = &changes.name {
        // **As it will be shown** (#1299): the name, then the serial, and
        // what `given_name` makes of what was typed, which is what is
        // written -- `j3` alone is `Tri`, not `j3` (deploy's review, N1).
        let serial = &key.agent.0;
        let name = vilago_core::edits::given_name(serial, n, &st.registry)
            .unwrap_or_else(|_| vilago_core::naming::without_serial(serial, n));
        parts.push(format!(
            "Name: {} (now {})",
            vilago_core::naming::compose(serial, &line(&name)),
            st.registry.shown(&key.agent)
        ));
    }
    if let Some(r) = &changes.role {
        parts.push(format!(
            "Role: \"{}\" (now {})",
            line(r),
            now.role
                .as_deref()
                .map(|r| format!("\"{}\"", line(r)))
                .unwrap_or_else(|| "none".into())
        ));
    }
    if let Some(e) = &changes.effort {
        parts.push(format!(
            "Effort: {} (now {})",
            line(e),
            now.effort()
                .map(|e| line(e.as_str()))
                .unwrap_or_else(|| "the provider's default".into())
        ));
    }
    if let Some(on) = changes.may_call {
        // **Whether it may ring them on its own** (#935 1b), with what that
        // means, since a yes lets a phone ring with nobody asking.
        parts.push(format!(
            "Ring you on its own: {} (now {}). {}",
            if on { "on" } else { "off" },
            if now.may_call { "on" } else { "off" },
            if on {
                "From a job or its work, never 21:00-08:00 your time, at most 3 calls a day."
            } else {
                "It rings you only when you ask, or for a job you set up to ring you."
            }
        ));
    }
    if let Some(persona) = &changes.persona {
        // Split on every character a client may draw as a break, not only
        // `\n`: the tool refuses them, and this keeps a row written any other
        // way quoted line by line too.
        let quoted: String = persona
            .split(|c| c == '\n' || vilago_core::edits::breaks_a_line(c))
            .map(|l| format!("> {l}\n"))
            .collect();
        parts.push(format!(
            "Persona, replaced whole by this ({} characters; now {}):\n{}",
            persona.chars().count(),
            now.persona_text()
                .map(|t| format!("{} characters", t.chars().count()))
                .unwrap_or_else(|| "none".into()),
            quoted.trim_end()
        ));
    }
    if let Some(after) = crate::souls::soul_after(changes) {
        // **From the soul the agent asked from**, which is what its prompt
        // held, so the lines shown are the ones it changed. A soul changed
        // since is refused before this is asked (`soul_refusal`).
        let was = changes
            .soul_was
            .clone()
            .unwrap_or_else(|| crate::souls::soul_of(home, key));
        parts.push(format!(
            "Soul. Lines it takes out start with -, lines it puts in with +:\n{}",
            crate::souls::quoted_changes(crate::souls::text_of(&was), after)
        ));
    }
    if changes.only_the_soul() {
        return format!(
            "{} asks to change its soul:\n\n{}\n\n\
             It applies from its next turn.\n\n\
             1 - Change it\n\
             2 - Don't change it",
            key.agent.0,
            parts.join("\n\n")
        );
    }
    format!(
        "{} asks to change its own definition:\n\n{}\n\n\
         It applies from its next turn.\n\n\
         1 - Change it\n\
         2 - Don't change it",
        key.agent.0,
        parts.join("\n\n")
    )
}

/// **What `key` would run on after `changes`**, or `None` when they do not
/// touch the provider or the model.
///
/// A new provider with no model named runs that provider's own model; a
/// model with no provider named stays on the provider the agent is on now.
/// Resolved through `assignment_provider`, so it is refused the same way a
/// new agent's is: a provider the install does not define.
pub(crate) fn target_assignment(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> Result<Option<(Assignment, config::Provider)>> {
    if !changes.switches_provider() {
        return Ok(None);
    }
    // **A pin wins over a switch** (`provider_for`'s first answer), so a
    // switch for a pinned agent would be recorded, announced as done, and
    // have no effect. Refused instead, naming the pin: it is the operator's
    // line in `config.toml`, and only they can take it out. MEASURED
    // 2026-09-24: on the live install j1, j2 and j3 are all pinned.
    if let Some(pin) = cfg.pinned(key) {
        bail!(
            "{key} is pinned to provider {pin:?} in config.toml's [agents], and a pin wins \
             over a switch. Whoever runs the harness has to remove that line first."
        );
    }
    let provider = match &changes.provider {
        Some(p) => p.clone(),
        None => provider_for(home, cfg, st, key)?.name,
    };
    let a = Assignment {
        provider,
        model: changes.model.clone(),
    };
    let choices = crate::providers::Choices::for_person(home, cfg, &key.human)?;
    let p = assignment_provider(&choices, &a)?;
    // **Never an envoy onto a runtime that takes no list of tools** (#971
    // PR 3a, #1687).
    if st.registry.is_envoy(key) && crate::cli_kind::takes_no_tool_list(&p) {
        bail!(
            "{key} is an envoy. {}",
            vilago_tools::envoy_refusal(&a.provider)
        );
    }
    Ok(Some((a, p)))
}

/// **Why the harness will not carry `changes` out**, or `None` when it will.
///
/// Asked before the person is asked -- never a question whose yes could not
/// be carried out -- and again when it is written, because the provider, the
/// config or the effort cache can change in between.
///
/// - A provider or model switch must resolve (`target_assignment`).
/// - The effort the agent would run at -- the new one, or the one it has --
///   must be on the ladder of the model it would run on. Switching models
///   can strand an effort the old model had.
///
/// With no config or no cache there is nothing to check an effort against,
/// the same rule a turn applies; a switch with no config is refused, since
/// there is nothing to switch to.
/// **Why an envoy's soul is not changed** (#971 transparency, Yuki
/// 2026-10-20): it runs on the default, so its Job, which is public, is its
/// only standing instructions.
pub(crate) const ENVOY_SOUL: &str = "An envoy's personality is the default one: its Job is its \
     only standing instructions. Put a wish about its manner in its Job.";

pub(crate) fn edit_refusal(
    home: &Path,
    st: &State,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> Option<String> {
    // **An envoy's Job is at most a page, and it has no soul of its own**
    // (#971 transparency): here, where every write of a definition is
    // checked (`write_edit`), so a Board save and an approved proposal are
    // held alike.
    if st.registry.is_envoy(key) {
        if let Some(p) = &changes.persona {
            if let Err(why) = vilago_core::edits::check_envoy_job(p, "The Job's details") {
                return Some(why);
            }
        }
        if changes.soul.is_some() || changes.clear_soul {
            return Some(ENVOY_SOUL.into());
        }
        // **Its name follows its group** (#971 dedicated envoys, design §3).
        if changes.name.is_some() && crate::envoy_group::its_group(home, key).is_some() {
            return Some(format!("{}'s name follows its group.", key.agent.0));
        }
    }
    if let Some(n) = &changes.name {
        if let Err(why) = vilago_core::edits::given_name(&key.agent.0, n, &st.registry) {
            return Some(why);
        }
    }
    if let Some(why) = crate::souls::soul_refusal(home, key, changes) {
        return Some(why);
    }
    let cfg = match crate::providers::load_config(home) {
        Ok(c) => c,
        Err(e) if changes.switches_provider() => return Some(format!("{e:#}")),
        Err(_) => return None,
    };
    let target = match target_assignment(home, &cfg, st, key, changes) {
        Ok(t) => t,
        Err(e) => return Some(format!("{e:#}")),
    };
    // Cleared, it runs at the model's default: no level to check.
    let effort = if changes.clear_effort {
        None
    } else {
        changes.effort.clone().or_else(|| {
            vilago_core::Definition::load(&instance_dir(home, key))
                .ok()
                .and_then(|d| d.effort().map(|e| e.as_str().to_string()))
        })
    };
    let effort = effort?;
    if changes.effort.is_none() && target.is_none() {
        return None;
    }
    // And whose it is (#511): the levels are kept per owner and name.
    let (name, provider, owner) = match target {
        Some((a, p)) => {
            let owner = crate::providers::Choices::for_person(home, &cfg, &key.human)
                .ok()
                .and_then(|c| c.get(&a.provider, None))
                .and_then(|c| c.paid_by);
            (a.provider, p, owner)
        }
        None => {
            let c = provider_for(home, &cfg, st, key).ok()?;
            (c.name, c.provider, c.paid_by)
        }
    };
    refuse_an_effort_the_model_does_not_have(
        home,
        owner.as_ref(),
        &name,
        &provider,
        Some(&vilago_core::Effort::new(&effort)),
    )
    .err()
    .map(|e| format!("{e:#}"))
}

/// **Write an approved change: the definition's fields, and the switch to
/// record.** Returns the assignment the caller must remember, when the change
/// switches provider or model -- only the harness loop holds a `State` it can
/// change, so that last step is the caller's.
///
/// Refused as `edit_refusal` refuses. A switch is then asked of the new
/// provider itself -- `provider_answers`, the same check a new agent's
/// provider gets -- before anything is written, so an agent is never moved
/// onto a provider that does not answer.
///
/// The definition is written through `toml_edit`, so the operator's comments
/// and key order survive; checked to still load as a definition BEFORE it is
/// written; and written through `atomic::Locked::replace`.
///
/// **Read, edited and written under the file's own lock** (#812), as
/// `souls::write_soul` does for `soul.md`. The card's save writes at once and
/// the tick writes an approved `edit_agent` change, and two of those
/// overlapping each read the file before the other wrote it: the second write
/// dropped the first's field. MEASURED in `two_edits_at_once`, with the lock
/// taken only for the write as `atomic::replace` takes it. The lock is the
/// file's `flock` sidecar, so it holds against `vilago say` and every other
/// writer that comes through `atomic` too, not only this process's threads.
/// The soul is a different file under its own lock, taken after this one is
/// released.
pub(crate) fn write_edit(
    home: &Path,
    st: &State,
    p: &vilago_core::edits::Pending,
) -> Result<Option<Assignment>> {
    write_edit_after(home, st, p, None)
}

/// [`write_edit`], **after a check that `answered` answered** (#1695): a
/// switch to that provider isn't asked again. A switch to any other -- the
/// configuration changed since -- is asked here, so an agent is never moved
/// onto a provider unchecked.
fn write_edit_after(
    home: &Path,
    st: &State,
    p: &vilago_core::edits::Pending,
    answered: Option<&str>,
) -> Result<Option<Assignment>> {
    let key = InstanceKey::new(&p.human.0, &p.asked_by.0);
    if let Some(why) = edit_refusal(home, st, &key, &p.changes) {
        bail!("{why}");
    }
    let switch = match crate::providers::load_config(home) {
        Ok(cfg) => target_assignment(home, &cfg, st, &key, &p.changes)?,
        Err(_) => None,
    };
    if let Some((a, provider)) = &switch {
        if answered != Some(a.provider.as_str()) {
            provider_answers(home, &a.provider, provider)
                .with_context(|| format!("provider {:?} did not answer", a.provider))?;
        }
    }
    let fields = [
        ("persona", &p.changes.persona),
        ("role", &p.changes.role),
        ("effort", &p.changes.effort),
    ];
    if fields.iter().any(|(_, v)| v.is_some())
        || p.changes.clear_effort
        || p.changes.may_call.is_some()
    {
        let dir = instance_dir(home, &key);
        let path = vilago_core::Definition::path(&dir);
        // The sidecar lives beside the file, so the directory comes first.
        std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
        let lock = vilago_core::atomic::Locked::take(&path)?;
        let before = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        #[cfg(test)]
        if edit_waits(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(home)
        {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let mut doc: toml_edit::DocumentMut = before
            .parse()
            .with_context(|| format!("{} is not TOML", path.display()))?;
        for (field, value) in fields {
            if let Some(v) = value {
                doc[field] = toml_edit::value(v.as_str());
            }
        }
        if p.changes.clear_effort {
            doc.remove("effort");
        }
        // **Its switch** (#935 1b): written only when on, so a definition
        // that never had it reads as it did.
        match p.changes.may_call {
            Some(true) => doc["may_call"] = toml_edit::value(true),
            Some(false) => {
                doc.remove("may_call");
            }
            None => {}
        }
        let after = doc.to_string();
        toml::from_str::<vilago_core::Definition>(&after)
            .with_context(|| format!("the change would make {} unreadable", path.display()))?;
        lock.replace(after.as_bytes(), None)?;
    }
    crate::souls::write_soul(home, &key, &p.changes)?;
    Ok(switch.map(|(a, _)| a))
}

/// The homes whose `write_edit` a test holds between reading the definition
/// and writing it back, so a second change has the chance to read the same
/// file (#812). As `board::tap_waits` holds a card's taps.
#[cfg(test)]
pub(crate) fn edit_waits(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<PathBuf>> {
    &questions(home).edit_waits
}

/// **What questions keep per install** (#1661, step 5 in #1670): the edits a
/// test holds, the passes running and due, and the installs and actions
/// being carried out, in the install's registry where each was a static,
/// each by the same key.
#[derive(Default)]
struct Questions {
    #[cfg(test)]
    edit_waits: std::sync::Mutex<std::collections::BTreeSet<PathBuf>>,
    /// **The passes ended on each home**, for tests: they wait for a pass to
    /// end rather than for a time, which a loaded gate makes any length
    /// (#850). A test-only static, the install's now, its key as before
    /// (#1700).
    #[cfg(test)]
    ended: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, usize>>,
    passing: std::sync::Mutex<std::collections::HashSet<PathBuf>>,
    again: std::sync::Mutex<std::collections::HashSet<PathBuf>>,
    /// Requests whose install is running right now, by request seq.
    ///
    /// **What stops a housekeeping tick starting a second install of the same
    /// thing.** An install runs off the event loop and can outlast several ticks,
    /// and `Installs::pending` keeps returning the request until it settles -- so
    /// without this every tick would start another `mise install` of the same
    /// tool. Same shape as `Asking` for effort ladders, and for the same reason.
    ///
    /// **By home and request seq** (#683): every home numbers its requests from
    /// the start, and the tests run many homes in one process, so one test's
    /// running install of request 1 kept another's request 1 waiting.
    installing: vilago_core::held::Held<(PathBuf, u64)>,
    /// The owner-approved actions being carried out now, so two ticks never run
    /// one twice (#447). The same guard as `installing`, and for the same
    /// reason: the action runs off the loop and outlives the tick that began it.
    /// By home and request seq, as `installing` is.
    acting: vilago_core::held::Held<(PathBuf, u64)>,
}

fn questions(home: &Path) -> &'static Questions {
    vilago_core::install::Install::of(home).get::<Questions>()
}

/// Settle a written (or failed) change and record it -- once.
///
/// `Some` is what to tell the person; `None` when another path had already
/// settled it, and then nothing is said or recorded twice.
pub(crate) fn record_edit(
    home: &Path,
    st: &State,
    req: &vilago_core::edits::Pending,
    outcome: std::result::Result<(), String>,
) -> Option<String> {
    let store = vilago_core::Edits::open(home).ok()?;
    if !store.settle(req.request, outcome.clone()).unwrap_or(false) {
        return None;
    }
    // **A save from the Job page is said as the job** (#802): the person
    // edited a title and details, and the file's names for them -- role and
    // persona -- are not words they were shown.
    let what = if req.card.is_some() && req.changes.is_job() {
        "job".to_string()
    } else {
        req.changes.fields().join(" and ")
    };
    // **On the timeline, made or not** (ADR 0003: drift has to be visible),
    // as a `Changed` a turn is shown (`room_did`): the agent asked for it, or
    // its person chose it, and its next turn has to know how it went. MEASURED
    // on base, 2026-09-29: j2's change was written, recorded as a `Decision`
    // no turn is shown, and j2 offered to send the card again.
    let key = InstanceKey::new(&req.human.0, &req.asked_by.0);
    let runs = req
        .changes
        .fields()
        .iter()
        .any(|f| matches!(*f, "provider" | "model" | "effort"));
    let note = match &outcome {
        Ok(()) if runs => crate::providers::load_config(home)
            .and_then(|cfg| crate::agentcard::setting_of(home, &cfg, st, &key))
            .ok()
            .map(|s| crate::agentcard::described(&s)),
        Ok(()) => None,
        Err(why) => Some(why.clone()),
    };
    let changed = EventKind::Changed {
        instance: key.clone(),
        fields: req.changes.fields().iter().map(|f| f.to_string()).collect(),
        by: req.human.clone(),
        in_card: req.card.is_some(),
        without_asking: req.by_setting,
        ok: outcome.is_ok(),
        note,
    };
    // In the conversation it was asked in, and in the agent's seat when that
    // is elsewhere: an agent asks from a room, but the question and the
    // answer, and the harness's word that it is done, are in the seat, and
    // its next turn can be in either.
    let mut convs = vec![req.conv.clone()];
    if let Some(seat) = seat_of(&st.registry, &key).filter(|s| *s != req.conv) {
        convs.push(seat);
    }
    for conv in convs {
        if let Ok(tl) = Timeline::open(home, &conv) {
            if let Err(e) = tl.append(Actor::Harness, None, changed.clone()) {
                eprintln!(
                    "vilago: {key}'s change is not on {}'s timeline: {e:#}",
                    conv.0
                );
            }
        }
    }
    Some(match outcome {
        // **Told afterwards, with what changed** (#2037; #661 before it): no
        // question was put, so this is the person's only sight of it. A soul
        // comes with the lines it took out and put in.
        Ok(()) if req.by_setting => {
            let mut said = format!(
                "Done: {}'s {what} changed. It applies from its next turn.",
                req.asked_by.0
            );
            if req.changes.soul.is_some() {
                let was = req
                    .changes
                    .soul_was
                    .clone()
                    .unwrap_or(vilago_core::soul::Soul::Default);
                said.push_str(&format!(
                    "\n\nThe soul: lines it took out start with -, lines it put in with +:\n{}\n\n\
                     To put any back, edit {}'s soul in agent config.",
                    crate::souls::quoted_changes(
                        crate::souls::text_of(&was),
                        crate::souls::soul_after(&req.changes).unwrap_or_default()
                    ),
                    req.asked_by.0,
                ));
            }
            said
        }
        Ok(()) => {
            format!(
                "Done: {}'s {what} changed. It applies from its next turn.",
                req.asked_by.0
            )
        }
        Err(why) => format!("I could not change {}'s {what}: {why}", req.asked_by.0),
    })
}

/// A definition-only change, written on the yes. `None` when already settled.
///
/// Not for a provider switch: that needs the loop's `State`, and is left to
/// `apply_pending_edits`.
pub(crate) fn settle_edit(
    home: &Path,
    st: &State,
    req: &vilago_core::edits::Pending,
) -> Option<String> {
    let outcome = write_edit(home, st, req)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"));
    record_edit(home, st, req, outcome)
}

/// **The provider an approved change would switch its agent to**, and its
/// configuration (#1695): what [`write_edit`] asks to answer before it
/// writes. None for a change that switches nothing, or that's refused, as
/// `write_edit` then says.
fn switch_of(
    home: &Path,
    st: &State,
    p: &vilago_core::edits::Pending,
) -> Option<(String, config::Provider)> {
    let key = InstanceKey::new(&p.human.0, &p.asked_by.0);
    if edit_refusal(home, st, &key, &p.changes).is_some() {
        return None;
    }
    let cfg = crate::providers::load_config(home).ok()?;
    let (a, provider) = target_assignment(home, &cfg, st, &key, &p.changes).ok()??;
    Some((a.provider, provider))
}

/// **Carry out every approved change still waiting**: each provider switch --
/// which only this pass can make, holding the loop's `State` -- and any
/// definition change a crash interrupted between the yes and the write.
///
/// The write runs off the async runtime, and **a switch's provider check
/// beside the loop** (#1695, C1's follow-up), as a new agent's does: this
/// runs on the loop's housekeeping tick, and while it awaited the new
/// provider's reply -- a model call or a process, of up to 90 s -- every
/// room was unheard. The pass that starts the check moves on; the one after
/// it answers makes the switch.
pub(crate) async fn apply_pending_edits(
    home: &Path,
    accounts: &Accounts,
    st: &mut State,
) -> Result<()> {
    for req in vilago_core::Edits::open(home)?.pending()? {
        let key = InstanceKey::new(&req.human.0, &req.asked_by.0);
        let answered = match switch_of(home, st, &req) {
            None => Ok(None),
            Some((name, provider)) => match crate::provision::check_off_the_loop(
                home,
                crate::provision::Checking::Edit(req.request, name.clone()),
                || crate::provision::answers_beside(home, name, provider),
            ) {
                crate::provision::Probed::Running => continue,
                crate::provision::Probed::Answered(checked) => Ok(Some(checked)),
                crate::provision::Probed::Failed(why) => Err(why),
                crate::provision::Probed::Unchecked => Ok(None),
            },
        };
        let (h, s, r) = (home.to_path_buf(), st.clone(), req.clone());
        let written = match answered {
            Ok(answered) => {
                tokio::task::spawn_blocking(move || {
                    write_edit_after(&h, &s, &r, answered.as_deref())
                })
                .await
            }
            Err(why) => Ok(Err(anyhow::anyhow!(why))),
        };
        let outcome = match written {
            Ok(Ok(switch)) => {
                if let Some(a) = switch {
                    crate::turn::keep_agents_where_they_run(home, st, &key);
                    remember_provider(st, &key, a);
                }
                if let Some(n) = &req.changes.name {
                    st.registry.rename(&key.agent, Some(n.trim().to_string()));
                }
                if req.changes.needs_state() {
                    save_state(home, st).map_err(|e| format!("{e:#}"))
                } else {
                    Ok(())
                }
            }
            Ok(Err(e)) => Err(format!("{e:#}")),
            Err(e) => Err(e.to_string()),
        };
        // **A new name reaches the account now**, not at the next boot, which
        // is when the display name is otherwise set. Local, and it travels
        // with the agent's next message.
        if outcome.is_ok() && req.changes.name.is_some() {
            if let Some(inst) = st.registry.instances.iter().find(|i| i.key() == key) {
                if let Some(ctx) = accounts.get_account(inst.account) {
                    if let Err(e) = crate::names::name_account(&ctx, &st.registry, inst).await {
                        eprintln!("vilago: {key} was renamed but its account was not: {e:#}");
                    }
                }
            }
        }
        // **Said in the seat**, where the question was asked and answered and
        // where the harness promised "I will say here when it is done" -- not
        // in the conversation the agent asked from, which the person may not
        // be reading.
        if let Some(said) = record_edit(home, st, &req, outcome.clone()) {
            // **And the card it was chosen in, if it was**: the card shows
            // the change as being applied until it hears.
            crate::agentcard::tell_the_card(home, accounts, st, &req, &outcome).await;
            let told = match st
                .registry
                .instances
                .iter()
                .find(|i| i.key() == key)
                .and_then(|i| accounts.get_account(i.account))
            {
                Some(ctx) => post_question(&ctx, &st.registry, &key, &said)
                    .await
                    .map(|_| ()),
                None => Err(anyhow::anyhow!("{key} has no account here")),
            };
            if let Err(e) = told {
                eprintln!("vilago: {key}'s change settled but could not be said: {e:#}");
            }
        }
    }
    Ok(())
}

/// **Every pass a test needs, until no change's provider check is running
/// or waiting to be taken for `home`** (#1695): one pass starts a switch's
/// check beside the loop, and the pass after it answers makes the switch.
/// Bounded at a minute.
#[cfg(test)]
pub(crate) async fn apply_until_settled(home: &Path, accounts: &Accounts, st: &mut State) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let edits = |c: &crate::provision::Checking| matches!(c, crate::provision::Checking::Edit(..));
    loop {
        apply_pending_edits(home, accounts, st)
            .await
            .expect("a pass of the approved changes");
        if !crate::provision::checking(home, edits) {
            return;
        }
        assert!(
            std::time::Instant::now() < until,
            "a change's provider check still running after a minute"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// **Put each waiting request to its person**: its row, and the line in the
/// agent's one-to-one with them -- its seat -- that opens it, posted through
/// the agent's account after the turn that asked.
///
/// **Answered in the Tasks app, never in chat** (#840 PR 3), and any number
/// may wait at once. One pass runs at a time per home, and a seat gets at
/// most one line every 2 s; the rest go on the pass about 2 s on (#840
/// cleanup).
pub(crate) async fn ask_questions(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // **One pass at a time per home** (#840 cleanup): two at once each found
    // the request not yet put and posted its line twice. A pass that finds
    // one running returns; the running one does the work.
    let Some(_passing) = Passing::start(home) else {
        // And it goes again soon (its final review): a request made while
        // the other pass ran is not in what it read, and would wait for the
        // tick. At most one is due per home.
        pass_again_soon(home, accounts, st);
        return Ok(());
    };
    // **Each store read once for the pass**, not once per agent (#363).
    let questions = vilago_core::Questions::open(home)?;
    // A seat the line limit held back, so the pass goes again soon.
    let mut held = false;
    for w in questions.waiting_all()? {
        // **Asked in chat by an older build** (#840 PR 3, LLD §6): its
        // latest `Asked` line names a real message, which nothing writes
        // now. It is put as a new request is, and its agent says once where
        // it went; moved, its latest `Asked` is the marker, so it is moved
        // once.
        let from_chat = w.asked.is_some_and(|m| m != 0);
        if w.asked.is_some() && !from_chat {
            continue;
        }
        let q = w.proposal;
        let Some(inst) = st
            .registry
            .instances
            .iter()
            .find(|i| i.agent == q.asked_by && i.human == q.human)
        else {
            continue;
        };
        let key = inst.key();
        let Some(ctx) = accounts.get(&inst.account).cloned() else {
            continue;
        };
        // **Never ask a question whose yes could not be carried out**: an
        // effort the model does not have, or a provider that is not defined.
        // The harness knows now, so it says so now and the person is not
        // asked.
        if let What::Edit(changes) = &q.what {
            if let Some(why) = edit_refusal(home, st, &key, changes)
                .or_else(|| crate::souls::soul_unchanged(home, &key, changes))
            {
                questions.edits.refused(q.seq, &why)?;
                let text = format!(
                    "{} asked to change its {}, and I did not put that to you: {why} \
                     Nothing about it was changed.",
                    key.agent.0,
                    changes.fields().join(" and ")
                );
                if let Err(e) = post_question(&ctx, &st.registry, &key, &text).await {
                    eprintln!("vilago: could not tell {key}'s person: {e:#}");
                }
                continue;
            }
        }
        // **The same for an invite** (#686): a yes would fail when the
        // asking agent's provider is not one the new person could use, or
        // the name was taken since it was asked.
        if let What::Invite(i) = &q.what {
            let plan =
                crate::inviting::plan(home, st, &questions.invites, &i.name, &q.human, &q.asked_by);
            if let Err(why) = plan {
                let why = format!("{why:#}");
                questions.invites.refused(q.seq, &why)?;
                let text = format!(
                    "{} asked to invite {}, and I did not put that to you: {why}.",
                    key.agent.0,
                    i.whom()
                );
                if let Err(e) = post_question(&ctx, &st.registry, &key, &text).await {
                    eprintln!("vilago: could not tell {key}'s person: {e:#}");
                }
                continue;
            }
        }
        // **Whole, or not put** (#469: nothing approved unseen): a request
        // past what a card carries cannot be shown on screen A, and there is
        // no chat to show it in instead (#840 PR 3). It is settled, and said
        // here, rather than left waiting with no way to answer it. A new
        // agent is shown by its own flow, not this body.
        let chars = asking(home, st, &q).body.chars().count();
        if chars > crate::board::ASKED_BODY_CHARS && !matches!(q.what, What::Create(_)) {
            let why = format!(
                "it is too long to show whole in your Vilago app ({chars} characters; at most {})",
                crate::board::ASKED_BODY_CHARS
            );
            questions.withdraw_ref(&vilago_core::proposals::approval_ref(&q), &why)?;
            crate::approvals::cancel_row(home, &q, &why);
            let text = format!(
                "{} asked to {}, and I did not put that to you: {why}. Nothing was done.",
                key.agent.0,
                crate::approvals::approval_title(&q)
            );
            if let Err(e) = post_question(&ctx, &st.registry, &key, &text).await {
                eprintln!("vilago: could not tell {key}'s person: {e:#}");
            }
            continue;
        }
        // **At most one line every 2 s per seat** (LLD §3.8, Yuki): the rest
        // wait for the pass that goes again about 2 s later.
        if !crate::approvals::line_room(home, &key) {
            held = true;
            continue;
        }
        // **The approval row** (#840), once per request (`raise_row` finds an
        // open one): None for a confirmation or a new agent, or when it
        // could not be raised, which is said once (#2067). Then the line
        // that opens it; recorded as put only after that, so a post that
        // failed is tried again on the next pass (LLD §3.3).
        let row = crate::approvals::row_for(home, &q);
        // **The line that opens it in the Tasks app** (LLD §3.3). Put only
        // once something reaches the person: its line, or, with none, its
        // row, whose own line the board posts in this seat below. Neither,
        // and it is tried again on the next pass.
        let put = match crate::approvals::line_for(home, st, &key, &q, row.as_ref()) {
            Some((info, href)) => {
                match crate::board::line_on_seat(home, accounts, st, &key, &info, &href).await {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!(
                            "vilago: could not post {key}'s line for request {}: {e:#}",
                            q.seq
                        );
                        false
                    }
                }
            }
            None => row.is_some(),
        };
        if !put {
            continue;
        }
        crate::approvals::line_posted(home, &key);
        questions.asked_marker(&q, row.as_ref().map(|r| r.0.as_str()))?;
        // **The board's own line for the row, once it is put** (#840
        // cleanup): the board's refresh then carries it decidable, so the
        // seat's card gets one update for it, not one before and one after.
        if row.is_some() {
            if let Err(e) = crate::work::deliver_wakes(home, accounts, st).await {
                eprintln!(
                    "vilago: the board's line for request {} was not posted: {e:#}",
                    q.seq
                );
            }
        }
        println!(
            "vilago: put request {} to {}'s person{}",
            q.seq,
            key,
            if from_chat { ", moved off chat" } else { "" }
        );
        if from_chat && crate::approvals::first_off_chat(home, &key) {
            if let Err(e) = post_question(&ctx, &st.registry, &key, MOVED_OFF_CHAT).await {
                eprintln!("vilago: could not tell {key}'s person where its requests went: {e:#}");
            }
        }
        // **Now it is open to an answer, the card says so**: facts only, to a
        // card already there.
        if let Err(e) = crate::board::refresh_seat_facts(home, accounts, &st.registry, &key).await {
            eprintln!(
                "vilago: {key}'s card was not refreshed for request {}: {e:#}",
                q.seq
            );
        }
    }
    if held {
        pass_again_soon(home, accounts, st);
    }
    Ok(())
}

/// **The homes with an `ask_questions` pass running** (#840 cleanup): the
/// install's `passing` (#1670).
fn passing(home: &Path) -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    &questions(home).passing
}

/// **The homes with a pass due again soon** (#840 cleanup): at most one. The
/// install's `again` (#1670).
fn again(home: &Path) -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    &questions(home).again
}

/// **Whether a pass runs or is due on `home`**, for tests: a held pass
/// marks the next one due before its own ends, and the next one starts
/// before anything else, so while passes go again this stays true.
#[cfg(test)]
pub(crate) fn passes_busy(home: &Path) -> bool {
    passing(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
        || again(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(home)
}

/// How many passes have ended on `home`.
#[cfg(test)]
pub(crate) fn passes_ended(home: &Path) -> usize {
    questions(home)
        .ended
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .copied()
        .unwrap_or(0)
}

/// **Another pass about 2 s on, for what the line limit held back** (#840
/// cleanup): otherwise the rest waited for the next walk or the 30 s tick,
/// one line a tick. At most one is due per home.
fn pass_again_soon(home: &Path, accounts: &AccountMap, st: &State) {
    if !again(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf())
    {
        return;
    }
    let (home, accounts, st) = (home.to_path_buf(), accounts.clone(), st.clone());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        again(&home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&home);
        if let Err(e) = Box::pin(ask_questions(Here::new(&home, &accounts, &st))).await {
            eprintln!("vilago: the pass after the line limit failed: {e:#}");
        }
    });
}

/// **Until no pass runs or is due on `home`** (#840 cleanup, its final
/// review): a test reads what the passes left, not what one is doing. Quiet
/// three looks running, since a pass due clears its mark just before it
/// starts.
#[cfg(test)]
pub(crate) async fn passes_done(home: &Path) {
    let start = std::time::Instant::now();
    let mut quiet = 0;
    while quiet < 3 && start.elapsed() < std::time::Duration::from_secs(15) {
        let busy = passing(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(home)
            || again(home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(home);
        quiet = if busy { 0 } else { quiet + 1 };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A pass running on a home, until it is dropped.
struct Passing(std::path::PathBuf);

impl Passing {
    /// The pass, or `None` when one is already running on `home`.
    fn start(home: &Path) -> Option<Passing> {
        let mut running = passing(home).lock().unwrap_or_else(|e| e.into_inner());
        running
            .insert(home.to_path_buf())
            .then(|| Passing(home.to_path_buf()))
    }
}

impl Drop for Passing {
    fn drop(&mut self) {
        passing(&self.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        #[cfg(test)]
        {
            *questions(&self.0)
                .ended
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(self.0.clone())
                .or_default() += 1;
        }
    }
}

/// **What an agent says once when its requests move off chat** (LLD §6).
const MOVED_OFF_CHAT: &str =
    "✋ I asked you this in chat earlier. It's in the Vilago app now, under Needs you.";

/// Send `text` in `key`'s seat, and return its message id.
pub(crate) async fn post_question(
    ctx: &Context,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    text: &str,
) -> Result<u32> {
    let chat = open_seat(ctx, registry, key).await?;
    Ok(crate::dc::send_text(ctx, chat, text.to_string())
        .await?
        .to_u32())
}

/// **Lines for people from code with no chat at hand** (#1246): a throwaway
/// config's drop, deep in a turn, telling a person their Codex sign-in
/// changed and wasn't kept. Queued at any time -- before the loop's first
/// tick too -- and said at the next by [`tell_people`].
static WAITING: std::sync::Mutex<Vec<(vilago_core::HumanId, String)>> =
    std::sync::Mutex::new(Vec::new());

/// Queue `text` for `person`, said at the next housekeeping tick.
pub(crate) fn tell_person_later(person: &vilago_core::HumanId, text: String) {
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((person.clone(), text));
}

/// **What [`tell_person_later`] queued, said** (#1246): in the person's
/// first agent's one-to-one, as `cards::check_signing_at_boot` finds its
/// speaker. A person with no agent here, or whose agent's account isn't
/// open, is logged instead.
pub(crate) async fn tell_people(accounts: &AccountMap, st: &State) {
    let lines = std::mem::take(&mut *WAITING.lock().unwrap_or_else(|e| e.into_inner()));
    let registry = &st.registry;
    for (person, text) in lines {
        let Some((speaker, ctx)) = registry
            .first_agent_of(&person)
            .and_then(|s| Some((s, accounts.get(&s.account)?)))
        else {
            eprintln!(
                "vilago: {} has no one-to-one to be told in: {text}",
                person.0
            );
            continue;
        };
        if let Err(e) = post_question(ctx, registry, &speaker.key(), &text).await {
            eprintln!("vilago: {} wasn't told: {text}: {e:#}", person.0);
        }
    }
}

/// What is queued for `person`, for tests.
#[cfg(test)]
pub(crate) fn waiting_for(person: &vilago_core::HumanId) -> Vec<String> {
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(p, _)| p == person)
        .map(|(_, t)| t.clone())
        .collect()
}

/// **A bare `1`, `2` or `3`**: once the person's answer to a question in
/// chat; since #840 PR 3, only what brings a request's line again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// `1`.
    Yes,
    /// `2`.
    No,
    /// `3`: yes, and stop asking about this kind of work. An answer only to a
    /// question that offers it, and conversation anywhere else.
    YesAndStopAsking,
}

/// `Yes` for `1`, `No` for `2`, `YesAndStopAsking` for `3`, and `None` for
/// anything else.
///
/// **The whole message, exactly.** Trimmed, and one trailing `.` allowed,
/// and nothing more: `1 please`, `don't 1`, `11`, `1 2`, `what is 1?` and
/// `yes` are all conversation, and go to the agent as usual.
pub(crate) fn answer_of(text: &str) -> Option<Answer> {
    let t = text.trim();
    match t.strip_suffix('.').unwrap_or(t).trim() {
        "1" => Some(Answer::Yes),
        "2" => Some(Answer::No),
        "3" => Some(Answer::YesAndStopAsking),
        _ => None,
    }
}

/// **The person's decision on a request**, from a tap in the Tasks app
/// (#840), and whether it was taken: the card is told so, and only a taken
/// answer closes the request's approval row. `standing` is the card's
/// switch. It is refused where the request would not have offered it
/// (deploy's review of #894, P2.9), and then nothing is recorded. On success
/// the main loop is nudged, so the executors run now rather than on the next
/// tick. Returns what to tell the person.
#[cfg(test)]
pub(crate) fn decided(
    home: &Path,
    st: &State,
    key: &InstanceKey,
    q: &Question,
    allow: bool,
    standing: bool,
) -> Result<(String, bool)> {
    decided_with(
        home,
        st,
        key,
        q,
        allow,
        if standing {
            crate::held::Switch::On
        } else {
            crate::held::Switch::Off
        },
    )
}

/// [`decided`], with whether the standing yes was tapped. **A held
/// request's card has none** (#2039): money asks once at a time.
pub(crate) fn decided_with(
    home: &Path,
    st: &State,
    key: &InstanceKey,
    q: &Question,
    allow: bool,
    switch: crate::held::Switch,
) -> Result<(String, bool)> {
    let standing = switch == crate::held::Switch::On;
    // **And the service list's signing** (#2074 PR 3): Always allow for
    // that agent, the one action since #2039 that offers one.
    let offers_standing = matches!(&q.what, What::Ask(a) if a.three)
        || matches!(
            &q.what,
            What::Act(vilago_core::actions::Action::ServiceListSign(_))
        );
    if standing && !offers_standing {
        anyhow::bail!("a standing yes was not offered for this request");
    }
    // **Only with a yes** (#840; the final review): chat's `3` is always one,
    // and a card sending a standing yes with Don't allow would record the no
    // and then let every later request through.
    if standing && !allow {
        anyhow::bail!("a standing yes comes only with Allow");
    }
    let (mut said, taken) = match try_answer(home, st, q, &key.human, allow) {
        Ok(said) => (said, true),
        Err(e) => (format!("That answer was not taken: {e:#}."), false),
    };
    if taken {
        crate::approvals::close_row(home, q, &key.human, allow);
    }
    // **A No drops a file's kept bytes then** (j2's review of #2120), not at
    // a later sweep: nothing will sign them.
    if let (true, false, What::Act(vilago_core::actions::Action::FileSign(f))) =
        (taken, allow, &q.what)
    {
        if let Ok(store) = vilago_core::OwnerActions::open(home) {
            crate::signing::drop_kept_file(home, f, &store, q.seq);
        }
    }
    // **Kept whether or not this could be done**: the person said, in so many
    // words, to stop asking about this kind of work.
    if let (true, What::Ask(a)) = (standing, &q.what) {
        said.push_str(&crate::asks::stand(home, &st.registry, key, a));
    }
    if let (true, true, What::Act(vilago_core::actions::Action::ServiceListSign(l))) =
        (standing, taken, &q.what)
    {
        said.push_str(&match crate::signing::allow_always(home, &l.by.agent) {
            Ok(()) => format!(
                "\n\nFrom now on {} signs lists like this without asking you, unless one changes \
                 where people go for their key or how a service works. To be asked again, tap Ask \
                 me each time in Setup.",
                l.by_name
            ),
            Err(e) => format!("\n\nI couldn't keep Always allow, so you'll still be asked: {e:#}"),
        });
    }
    crate::approvals::nudge();
    Ok((said, taken))
}

/// **The calendar cards still waiting, allowed** (#2026): calendar writes
/// don't ask any more, so each one still waiting from before goes through
/// as if its person had said yes -- its row closed and its card settled,
/// then written and its outcome said in its chat, a failure as a yes's
/// would be. Once at boot. How many.
pub(crate) fn settle_waiting_calendar_writes(home: &Path) -> Result<usize> {
    let questions = vilago_core::Questions::open(home)?;
    let mut n = 0;
    for p in questions.actions.live()? {
        if !matches!(p.what, vilago_core::actions::Action::CalendarWrite(_)) {
            continue;
        }
        let r = format!("actions:{}", p.seq);
        let Ok(Some((q, false))) = questions.find_ref(&r) else {
            continue;
        };
        // On a card: its yes. Not on one yet: its yes all the same.
        let taken = questions.actions.answer(p.seq, &p.human, true).is_ok()
            || questions.actions.allow_now(p.seq, &p.human).is_ok();
        if taken {
            crate::approvals::close_row(home, &q, &p.human, true);
            n += 1;
        } else {
            eprintln!("vilago: a waiting calendar write ({r}) couldn't be allowed");
        }
    }
    Ok(n)
}

pub(crate) struct Installing {
    _held: vilago_core::held::Hold<(PathBuf, u64)>,
}

impl Installing {
    pub(crate) fn claim(home: &Path, request: u64) -> Option<Self> {
        // `Held::claim` builds the guard only when the claim won. This once
        // used `then_some`, which built one on the losing path too; dropping
        // it locked the set the claim still held, and the next tick to see an
        // in-flight install deadlocked (MEASURED: 0% CPU for eighteen
        // minutes). Had the lock been reentrant, the dropped guard would have
        // released the winner's key instead.
        questions(home)
            .installing
            .claim((home.to_path_buf(), request))
            .map(|h| Self { _held: h })
    }
}

/// Install what people said yes to, and tell each room what happened.
///
/// Runs where `provision_pending` does, for the same reason: a tool recorded
/// the ask and returned, and this does the slow half. **No policy lives here.**
/// Who may ask is `OwnerOnly`; that the person said yes, to the harness, is
/// their Allow in the Tasks app and `Installs::answer`; this only executes.
///
/// **The install itself is off the event loop.** It is `mise install`, which
/// downloads -- 223 MB for claude, MEASURED -- and running it inline would stop
/// every room answering for as long as the download took.
pub(crate) async fn install_pending(home: &Path, accounts: &Accounts, st: &State) -> Result<()> {
    let store = vilago_core::Installs::open(home)?;

    for req in store.pending()? {
        let Some(claim) = Installing::claim(home, req.request) else {
            continue;
        };
        let home = home.to_path_buf();
        println!(
            "vilago: installing {} {} for {}, as {} asked",
            req.tool, req.version, req.human.0, req.asked_by.0
        );
        tokio::task::spawn_blocking(move || {
            let _claim = claim;
            if let Err(e) = run_install(&home, mise::bin().as_deref(), &req) {
                // The install may have happened; the record did not. The next
                // tick finds the request still pending and tries again, which
                // for an install that succeeded is a fast no-op in mise.
                eprintln!("vilago: could not record the {} install: {e:#}", req.tool);
            }
        });
    }

    // **The second pass says what happened**, like provisioning's
    // introductions: an install finishes whenever it finishes, possibly after
    // a restart, so "was the room told" is read from the store and not held
    // in memory.
    for done in store.unannounced()? {
        // Recorded BEFORE sending: at most once. A send that kept failing
        // would otherwise repeat the same line at every tick, which is the loop
        // `top_up_ladders` was fixed for after it was MEASURED in production.
        // The harness told the person what to expect when they said yes.
        store.announced(done.request)?;
        let text = match (&done.result, done.removed) {
            (Ok(version), true) => format!(
                "The foreman removed {} {version}, for everyone here: it is off every agent's \
                 PATH from its next turn.",
                done.tool
            ),
            (Err(why), true) => format!("The foreman couldn't remove {}: {why}", done.tool),
            (Ok(version), false) => format!(
                "The foreman installed {} {version}, and I can use it from my next turn. It is \
                 there for everyone here, not only me.",
                done.tool
            ),
            (Err(why), false) => format!("The foreman couldn't install {}: {why}", done.tool),
        };
        match say_from(accounts, st, &done.human, &done.asked_by, &done.conv, &text).await {
            Ok(()) => println!("vilago: told {} about {}", done.conv.0, done.tool),
            Err(e) => eprintln!(
                "vilago: {} settled but the room could not be told: {e:#}",
                done.tool
            ),
        }
    }
    Ok(())
}

/// A claim on one approved action; dropped when it has been carried out.
pub(crate) struct Acting {
    _held: vilago_core::held::Hold<(PathBuf, u64)>,
}

impl Acting {
    pub(crate) fn claim(home: &Path, request: u64) -> Option<Self> {
        // `.map`, not `.then_some`: see `Installing::claim`.
        questions(home)
            .acting
            .claim((home.to_path_buf(), request))
            .map(|h| Self { _held: h })
    }
}

/// **Carry out what people said yes to** (#447) -- a calendar event added,
/// changed or deleted -- and tell each room what happened.
///
/// Runs where [`install_pending`] does, and like it holds no policy: who may
/// ask is `OwnerOnly`, that the person said yes is their Allow in the Tasks
/// app and `OwnerActions::answer`; this only executes. **Off the event loop**, because
/// it is requests to Google and then a sync, which MEASURED 13 s for Yuki's
/// four calendars on base.
/// **What the run log says a request is** (#892 PR 3a review): its summary,
/// but a Bluesky DM by whom it goes to -- its text is the person's, and the
/// log is no place for it.
fn logged_as(a: &vilago_core::actions::Action) -> String {
    match a {
        vilago_core::actions::Action::BlueskyMessage(m) => format!(
            "send a Bluesky message to @{}",
            m.ready
                .as_ref()
                .map_or(m.to.as_str(), |r| r.to_handle.as_str())
        ),
        a => a.summary(),
    }
}

pub(crate) async fn action_pending(home: &Path, accounts: &Accounts, st: &State) -> Result<()> {
    let store = vilago_core::OwnerActions::open(home)?;

    for req in store.pending()? {
        let Some(claim) = Acting::claim(home, req.request) else {
            continue;
        };
        // **A watch is checked against its group before it starts** (#1987):
        // the person is in it, the agent is, and who is there can be read. A
        // check that fails is told as the request that didn't happen.
        if let vilago_core::actions::Action::WatchStart(w) = &req.action {
            if let Err(why) = crate::observing::may_start(home, accounts, st, &req.human, w)
                .await
                .and_then(|()| crate::observing::reader_ok(home, st, w))
            {
                if let Err(e) = store.failed(req.request, &why) {
                    eprintln!("vilago: could not record why a watch didn't start: {e:#}");
                }
                continue;
            }
        }
        let home = home.to_path_buf();
        println!(
            "vilago: carrying out what {} said yes to, as {} asked: {}",
            req.human.0,
            req.asked_by.0,
            logged_as(&req.action)
        );
        tokio::task::spawn_blocking(move || {
            let _claim = claim;
            if let Err(e) = run_action(&home, &req) {
                // The write may have happened; the record did not. The next
                // tick finds it pending and carries it out again, which a
                // create survives by its store-made UID (a 412 counts as
                // done) and an edit or delete by its etag.
                eprintln!("vilago: could not record what became of an action: {e:#}");
            }
        });
    }

    // The second pass says what happened, read from the store so it is said
    // once whenever the action finished, before a restart or after it.
    for done in store.unannounced()? {
        // Recorded BEFORE sending: at most once, as installs are.
        store.announced(done.request)?;
        let text = match &done.result {
            Ok(said) => said.clone(),
            Err(why) => done.action.not_done(why),
        };
        match say_from(accounts, st, &done.human, &done.asked_by, &done.conv, &text).await {
            Ok(()) => println!("vilago: told {} how an action went", done.conv.0),
            Err(e) => eprintln!("vilago: an action settled but the room could not be told: {e:#}"),
        }
    }
    Ok(())
}

/// Carry out one approved action and record how it went.
pub(crate) fn run_action(home: &Path, req: &vilago_core::actions::Pending) -> Result<()> {
    let store = vilago_core::OwnerActions::open(home)?;
    let outcome = match &req.action {
        vilago_core::actions::Action::CalendarWrite(w) => {
            crate::calendar::write_event(home, &req.human, w)
        }
        // **At most once** (#471): a calendar write can be carried out again
        // after a crash -- its UID and etag make a repeat harmless -- but a mail
        // cannot be unsent. A send found already started was cut off mid-way,
        // and may have gone out, so it is reported and not sent again. The
        // send marks itself, just before mxr's compose (deploy's review of PR
        // B, n7).
        vilago_core::actions::Action::MailSend(m) => crate::mail_send::send_once(
            home,
            &req.human,
            m,
            || store.was_started(req.request),
            || store.started(req.request),
        ),
        // **Bluesky** (#892 PR 3a): a post or a reaction under its fixed
        // key, so a retry finds it; a DM at most once, as mail is.
        vilago_core::actions::Action::BlueskyPost(_)
        | vilago_core::actions::Action::BlueskyReact(_)
        | vilago_core::actions::Action::BlueskyMessage(_) => {
            crate::bluesky::carry_out(home, &req.human, &req.action, || store.started(req.request))
        }
        // **A ring note's gift** (#1023): given once, on its person's yes,
        // and kept the ring's.
        // **A held request's yes** (Ponto step 4b): kept for the agent's
        // later grants, where the proxy lets exactly it through once.
        vilago_core::actions::Action::ConnectionChange(c) => {
            crate::held::allow(home, req.request, c)
        }
        // **An MCP call's yes** (Ponto step 9b2): kept for the agent's next
        // identical call, once; a changed list's approves exactly that list.
        vilago_core::actions::Action::McpCall(c) => crate::mcp_adopt::allow(home, req.request, c),
        vilago_core::actions::Action::McpTools(t) => crate::mcp_adopt::approve(home, &req.human, t),
        // **A press that would pay** (#2040): its yes is kept for its
        // agent's next identical press, once.
        vilago_core::actions::Action::BrowserPay(p) => {
            crate::browser_pay::allow(home, req.request, p)
        }
        // **A bug report, filed on its person's yes** (#2078): at most once,
        // as a mail is, since an issue can't be taken back.
        vilago_core::actions::Action::IssueReport(r) => crate::report_bug::carry_out(
            home,
            &req.human,
            r,
            || store.was_started(req.request),
            || store.started(req.request),
        ),
        // **vilago's service list, signed on its operator's yes** (#2074 PR
        // 3), or under Always allow: checked again, then signed.
        vilago_core::actions::Action::ServiceListSign(l) => {
            crate::signing::carry_out(home, req, l, &store)
        }
        // **A file, signed on its person's yes** (#2112 PR C), once.
        vilago_core::actions::Action::FileSign(f) => {
            crate::signing::carry_out_file(home, req, f, &store)
        }
        // **A watch, recorded on its person's yes** (#1987), after the checks
        // that need Delta Chat ran in `action_pending`.
        vilago_core::actions::Action::WatchStart(w) => {
            crate::observing::start_on_yes(home, &req.human, w)
        }
        vilago_core::actions::Action::TaskGift(g) => {
            if store.started(req.request)? {
                give_from_ring(home, g, &req.conv)
            } else {
                Err(anyhow::anyhow!(
                    "the harness stopped while giving this, so it may be on their list already; \
                     look there before asking again"
                ))
            }
        }
    };
    match outcome {
        Ok(said) => store.done(req.request, &said),
        Err(e) => store.failed(req.request, &format!("{e:#}")),
    }
    .map(|_| ())
}

/// **A ring note's gift, given** (#1023): raised on the recipient's list,
/// kept the ring's -- nothing is given where the mark can't be kept (the
/// follow-up's review, M2) -- and noted as an agent's own raise is: on the
/// row's chat, or for a gift between two people, which has none, on the chat
/// it was asked from (M3).
fn give_from_ring(
    home: &Path,
    g: &vilago_core::actions::TaskGift,
    asked_in: &ConvId,
) -> Result<String> {
    let tasks = vilago_core::Tasks::open(home)?;
    tasks.can_mark()?;
    let tr = tasks.give(g)?;
    // **Given is given** (deploy's review of #1114, note 1): a mark that
    // fails now is held as one until restart (`mark_reduced`), and the gift
    // is on their list either way, so it is said as given.
    let unmarked = tasks.mark_reduced(std::slice::from_ref(&tr.id)).err();
    let line = if g.origin != *asked_in && g.origin.people().is_none() {
        &g.origin
    } else {
        asked_in
    };
    if let Err(e) = vilago_core::Timeline::open(home, line).and_then(|t| {
        t.append(
            vilago_core::Actor::Agent {
                instance: g.by.clone(),
            },
            None,
            vilago_core::EventKind::Task {
                id: tr.id.clone(),
                act: tr.act.clone(),
            },
        )
        .map(|_| ())
    }) {
        eprintln!("vilago: a ring gift's timeline line was not written: {e:#}");
    }
    Ok(gave_line(g, unmarked.as_ref()))
}

/// **What a ring gift's yes says** (#1023): given, and, when its mark
/// couldn't be written, that it is held as the ring's until restart.
pub(crate) fn gave_line(
    g: &vilago_core::actions::TaskGift,
    unmarked: Option<&anyhow::Error>,
) -> String {
    match unmarked {
        None => format!("Gave \"{}\" to {}.", g.title, g.to.0),
        Some(e) => format!(
            "Gave \"{}\" to {}. Its mark as the ring's couldn't be written ({e:#}), so it is held \
             as the ring's until the harness restarts.",
            g.title, g.to.0
        ),
    }
}

/// Run one approved install and record how it went.
///
/// **The spec the person was shown, not the plain name the agent asked
/// with.** A plain `ripgrep` and `aqua:BurntSushi/ripgrep` install into
/// different directories (MEASURED), and a plain name resolves to whatever
/// backend mise's registry says today, which the allowlist may refuse.
/// `mise_bin` is `None` when there is no mise on this install.
pub(crate) fn run_install(
    home: &Path,
    mise_bin: Option<&Path>,
    req: &vilago_core::installs::Pending,
) -> Result<()> {
    let store = vilago_core::Installs::open(home)?;
    // **A removal** (Yuki, 2026-10-09): every version of the spec that was
    // installed, and the record that takes it off every agent's PATH.
    if req.remove {
        return match mise_bin
            .context("there is no `mise` on this install")
            .and_then(|m| mise::uninstall_all(m, &req.spec))
        {
            Ok(()) => store.removed_ok(req.request, &req.tool),
            Err(e) => store.failed(req.request, &req.tool, &format!("{e:#}")),
        }
        .map(|_| ());
    }
    match mise_bin
        .context("there is no `mise` on this install")
        .and_then(|m| {
            install_one(
                m,
                &mise::install_target(home),
                mise::needs(&req.tool),
                &req.spec,
                &req.version,
            )
        }) {
        Ok(()) => store.installed_ok(req.request, &req.tool, &req.version),
        Err(e) => store.failed(req.request, &req.tool, &format!("{e:#}")),
    }
    .map(|_| ())
}

/// One install: room on the disk, then mise.
///
/// **The version is the one the person approved**, not `latest` now: someone
/// who said yes to go 1.27.1 said yes to go 1.27.1.
///
/// Everything it depends on is an argument -- mise, where it would put things,
/// how much room that needs -- which is what lets a test hand it a fake mise
/// that logs and an impossible `need`. The same seam made `mise::ensure`
/// testable after a sweep found its disk check could be deleted unnoticed.
pub(crate) fn install_one(
    mise: &Path,
    target: &Path,
    need: u64,
    tool: &str,
    version: &str,
) -> Result<()> {
    // Asked again here and not only at proposal time: the person may answer
    // hours later, and a disk that had room then need not have it now.
    vilago_core::mise::room_for(target, need)?;
    vilago_core::mise::install(mise, tool, version)?;
    Ok(())
}

/// Provision one: an account, the next serial, a registry entry, and a place in
/// the room it was asked in.
///
/// **Its provider checked here, inline**: a test's way in. The harness's is
/// [`make_agent_after`], once `provision_pending` has checked the provider
/// beside the loop (#1533, C1).
#[cfg(test)]
pub(crate) async fn make_agent(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    req: &vilago_core::Pending,
) -> Result<InstanceKey> {
    make_agent_after(home, accounts, st, req, None).await
}

/// [`make_agent`], **after a check that `answered` answered** (#1533, C1):
/// `provision_pending` runs that check beside the event loop, and makes the
/// agent once it has answered. That provider isn't asked again; any other
/// is asked here (j2's review of #1725).
pub(crate) async fn make_agent_after(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    req: &vilago_core::Pending,
    answered: Option<&str>,
) -> Result<InstanceKey> {
    let human = st
        .registry
        .humans
        .iter()
        .find(|h| h.id == req.human)
        .with_context(|| format!("no human {:?}", req.human.0))?
        .clone();

    // Uniqueness is in the PREFIX, not the number: two people cannot share one,
    // so everybody's first agent is number one. Every serial in the install is
    // passed because filtering by a prefix selects exactly this person's —
    // `ak1` is not one of Alice's, since what is left after stripping `a` is
    // not a number. The provider is not part of a name at all, so a serial is
    // unique across those too.
    let prefix = st.registry.prefix_of(&req.human);
    // **Never one that has been given** (#2214): the registry's own, the
    // highest each prefix ever gave (a removed agent's number stays taken),
    // and every serial a folder on disk still carries -- an install from
    // before the mark, or a folder a removal left. A number whose folder is
    // there is skipped, whatever the registry says.
    let on_disk = crate::removing::serials_on_disk(home, &human.id);
    st.registry.seed_serials_given(on_disk.iter().cloned());
    let mut n = st.registry.next_serial_number(&prefix, on_disk);
    while crate::removing::folder_exists(home, &human.id, &vilago_core::serial(&prefix, n)) {
        n += 1;
    }
    let serial = vilago_core::serial(&prefix, n);
    // **Its list name, which `add_agent` stores when it is registered**
    // (#2222): the account is configured with it now, so it is never called
    // the number word in between. An envoy and one past the hundredth keep
    // the number word.
    let display = match st.registry.list_name_for(&human.id) {
        Some(name) if req.kind.is_agent() => vilago_core::naming::compose(&serial, name),
        _ => vilago_core::display_name(&serial, n),
    };

    let key = InstanceKey::new(&human.id.0, &serial);

    // **Everything that can be checked is checked before the account exists.**
    // The order used to be account, registry entry, then the provider, the
    // persona and the placement -- so any of those failing left an agent that
    // was registered and listening but never introduced. MEASURED: yuki/j4 on
    // the live install, from a `room: true` request made in a 1:1
    // (2026-09-22 00:13:31); it has logged "listening as" on every boot since
    // and taken no turn. What can still fail afterwards is dc-core itself.
    let cfg = crate::providers::load_config(home)?;
    let choices = crate::providers::Choices::for_person(home, &cfg, &human.id)?;
    let assignment = assignment_for(&choices, st, &human.id, req)?;
    let persona = if req.persona.is_empty() {
        None
    } else {
        Some(
            req.persona
                .assemble()
                .with_context(|| format!("assembling {key}'s persona"))?,
        )
    };
    can_place(accounts, st, req).await?;
    // **And the group an envoy is for can be its group** (#971 dedicated
    // envoys): an agent of its person's may add it there and nobody there is
    // unknown, checked before the account exists. A store that can't be read
    // makes no envoy, not one with no group (deploy's review of #1162).
    let its_group = if req.kind.restricted() {
        crate::envoy_group::chosen_for(home, &req.human, req.request.as_deref()).map_err(|e| {
            anyhow::anyhow!("the group it is for can't be read now ({e}), so it isn't made")
        })?
    } else {
        None
    };
    if let Some(g) = &its_group {
        let listed = crate::envoy_group::groups_of(
            home,
            |a| accounts.get_account(a),
            &st.registry,
            &req.human,
        )
        .await;
        if !listed.iter().any(|c| c.conv.0 == *g) {
            bail!(
                "the group it was for can't be its group now: none of your agents may add it \
                 there, or someone there isn't known"
            );
        }
    }
    // **And the provider must answer** (owner, 2026-09-24: "create the account
    // after we have an agent created from a working AI provider"). Last of the
    // checks because it is the one that costs a request. Blocking -- a
    // subprocess or an HTTP call -- so off the async runtime.
    {
        let (home, provider) = (
            home.to_path_buf(),
            assignment_provider(&choices, &assignment)?,
        );
        // **Never an envoy on a runtime that takes no list of tools** (#971
        // PR 3a, #1687), and before the account.
        if req.kind.restricted() && crate::cli_kind::takes_no_tool_list(&provider) {
            bail!("{}", vilago_tools::envoy_refusal(&assignment.provider));
        }
        if answered != Some(assignment.provider.as_str()) {
            let name = assignment.provider.clone();
            tokio::task::spawn_blocking(move || provider_answers(&home, &name, &provider))
                .await
                .context("the provider check")?
                .with_context(|| format!("provider {:?} did not answer", assignment.provider))?;
        }
    }
    crate::agentcard::tell_creating(home, accounts, req, "provider").await;

    let id = accounts.add_account().await?;
    let configured = match accounts.get_account(id) {
        Some(ctx) => configure(home, &ctx, &display).await,
        None => Err(anyhow::anyhow!("the account just added isn't there")),
    };
    // **An account that couldn't be made goes** (#1536, D3): left, it was a
    // dc-core account with no agent, loaded at every start.
    if let Err(e) = configured {
        match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            accounts.remove_account(id),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(r)) => eprintln!("vilago: the account {id} that wasn't made remains: {r:#}"),
            Err(_) => eprintln!("vilago: removing the account {id} that wasn't made took over 30s"),
        }
        return Err(e);
    }
    // The new account is not in the running IO loop yet, so it would neither
    // send nor receive until the next restart.
    accounts.start_io().await;

    let ctx = accounts.get_account(id).context("the account just added")?;
    crate::agentcard::tell_creating(home, accounts, req, "account").await;
    record_agent(home, st, req, &key, &ctx, assignment, persona).await?;
    // **Its group claimed as soon as it is recorded** (deploy's review of
    // #1162, M2): whatever fails after, it isn't left to take its first
    // outside group in place of the one it was made for.
    let claimed = match &its_group {
        Some(g) => Some(
            crate::envoy_group::claim_chosen(
                home,
                |a| accounts.get_account(a),
                &st.registry,
                &req.human,
                &key,
                g,
            )
            .await,
        ),
        None => None,
    };

    // **Made is made** (#1536, D3): from here on the agent is registered, so
    // what fails is said as such -- made, not placed -- and the request is
    // made, not failed. Failed, the person was told there was no agent, the
    // agent stayed listening and never introduced, and the next ask made
    // another.
    let placed = if req.room {
        join_room(accounts, st, req, id)
            .await
            .with_context(|| format!("putting {key} into the room it was asked in"))
    } else {
        give_it_its_person(accounts, st, req, id)
            .await
            .with_context(|| format!("putting {} on {key}", req.human.0))
    };
    if let Err(e) = placed {
        let said = format!(
            "I made {}, but couldn't put it where it was asked for: {e:#}. It answers when \
             it's written to.",
            st.registry.shown(&key.agent)
        );
        eprintln!("vilago: {key}: {said}");
        if let Err(e) = crate::provision::say_as(accounts, st, req, &said).await {
            eprintln!("vilago: and could not say so: {e:#}");
        }
    }
    // **An envoy made for a group** (#971 dedicated envoys, design §1): it
    // has its one-to-one above, and joins its group here, added by the agent
    // found when it was claimed. Not its group, or not added, is said, not
    // fatal: it is made.
    let said = match claimed {
        None => None,
        Some(Err(e)) => Some(format!(
            "I made {}, but couldn't make the group it was for its group: {e}. It has no \
             group yet: the first group with someone outside that it joins will be.",
            st.registry.shown(&key.agent)
        )),
        Some(Ok(g)) => {
            crate::envoy_group::add_to_group(|a| accounts.get_account(a), &st.registry, &g, id)
                .await
                .err()
                .map(|e| {
                    format!(
                        "I made {}, and that group is its group, but I couldn't add it there: \
                         {e:#}. Add it there yourself.",
                        st.registry.shown(&key.agent)
                    )
                })
        }
    };
    if let Some(said) = said {
        eprintln!("vilago: {key}: {said}");
        if let Err(e) = crate::provision::say_as(accounts, st, req, &said).await {
            eprintln!("vilago: and could not say so: {e:#}");
        }
    }
    Ok(key)
}

/// **What makes the new account this agent** (#971 PR 3a; deploy's review of
/// #1128, I2): registered with its kind, its provider remembered, and its
/// definition written -- an envoy's naming its tools. Apart from
/// [`make_agent`] because no test can make an account (`configure`).
pub(crate) async fn record_agent(
    home: &Path,
    st: &mut State,
    req: &vilago_core::Pending,
    key: &InstanceKey,
    ctx: &Context,
    assignment: Assignment,
    persona: Option<String>,
) -> Result<()> {
    crate::onboarding::add_agent(
        &mut st.registry,
        &key.human,
        &key.agent.0,
        ctx.get_id(),
        ctx,
        req.kind,
    )
    .await?;
    save_state(home, st)?;

    let provider = assignment.provider.clone();
    crate::turn::keep_agents_where_they_run(home, st, key);
    let switched = remember_provider(st, key, assignment);
    save_state(home, st)?;
    if switched {
        println!("vilago: {} now runs on {provider} by default", key.human.0);
    }

    // **What it is for, in the words the asking agent proposed.** No preamble
    // means no definition and the generic prompt -- the shape every agent
    // created before this had.
    if let Some(job) = &req.job {
        let path = crate::onboarding::write_job_definition(home, key, job)?;
        println!("vilago: wrote {key}'s Job to {}", path.display());
    }
    if let Some(persona) = persona {
        let path = write_definition(
            home,
            key,
            &persona,
            &format!(
                "Assembled by the harness when {} asked for it.",
                req.asked_by.0
            ),
        )?;
        println!("vilago: wrote {key}'s persona to {}", path.display());
    }
    // **An envoy's tools in its definition too** (#971 PR 3a), for a rollback.
    if req.kind.restricted() {
        crate::onboarding::grant_envoy_tools(home, key)?;
    }
    Ok(())
}

#[cfg(test)]
mod doing_the_install {
    use super::*;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-inst-{tag}"))
    }

    /// A mise that logs its argv, says `latest` is a NEWER version than the one
    /// approved, and resolves whatever it is asked to install.
    fn fake_mise(d: &Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let log = d.join("mise.log");
        let bin = d.join("go-binary");
        std::fs::write(&bin, b"\x7fELF\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mise = d.join("mise");
        vilago_core::test_support::write_script(
            &mise,
            &format!(
                "#!/bin/sh\necho \"$*\" >> \"{}\"\ncase \"$1\" in\n  \
                 latest) echo 9.9.9 ;;\n  install) exit 0 ;;\n  uninstall) exit 0 ;;\n  \
                 which) echo \"{}\" ;;\n  \
                 bin-paths) echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
                log.display(),
                bin.display(),
                // `install` now checks what landed through `bin-paths`, the
                // directory holding the binaries, as the real mise answers.
                d.display()
            ),
        )
        .unwrap();
        (mise, log)
    }

    fn installs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.split_whitespace().next() == Some("install"))
            .map(str::to_string)
            .collect()
    }

    /// **The approved version, not whatever is newest by the time of the
    /// answer.** The fake says `latest` is 9.9.9; the person said yes to
    /// 1.27.1.
    #[test]
    fn it_installs_the_version_that_was_approved() {
        let d = scratch("version");
        let (mise, log) = fake_mise(&d);
        install_one(&mise, &d, 1, "go", "1.27.1").unwrap();
        let did = installs(&log);
        assert_eq!(did.len(), 1, "exactly one install: {did:?}");
        assert!(
            did[0].contains("go@1.27.1"),
            "installed the wrong version: {did:?}"
        );
        assert!(
            !did[0].contains("9.9.9"),
            "installed latest, not what was approved"
        );
    }

    /// **A removal they said yes to uninstalls every version of the spec that
    /// was installed, and takes it off the approved list** (Yuki, 2026-10-09);
    /// the question says it is a removal, for everyone.
    #[test]
    fn a_removal_uninstalls_the_spec_and_takes_it_off_the_list() {
        let d = scratch("removal");
        let (mise, log) = fake_mise(&d);
        let store = vilago_core::Installs::open(&d).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let (j1, crew) = (vilago_core::AgentId("j1".into()), ConvId("crew".into()));
        let turn = vilago_core::TurnId::message("ask@x");
        let spec = "aqua:BurntSushi/ripgrep";
        let p = store
            .propose(&yuki, &j1, &crew, &turn, "ripgrep", "15.1.0", spec)
            .unwrap();
        store.asked(p.seq, 7).unwrap();
        let req = store.answer(p.seq, &yuki, true).unwrap().expect("a yes");
        run_install(&d, Some(&mise), &req).unwrap();
        assert!(store.tools().unwrap().contains(&spec.to_string()));

        let r = store
            .propose_removal(
                &yuki, &j1, &crew, &turn, "ripgrep", "15.1.0", spec, false, None,
            )
            .unwrap();
        let q = vilago_core::proposals::Proposal {
            seq: r.seq,
            human: r.human.clone(),
            asked_by: r.asked_by.clone(),
            conv: r.conv.clone(),
            at: r.at,
            confirm: r.confirm,
            reason: r.reason.clone(),
            what: vilago_core::proposals::What::Install(r.what.clone()),
        };
        let text = question_text(&d, &State::default(), &q);
        assert!(
            text.contains("j1 asks the foreman to remove ripgrep: aqua:BurntSushi/ripgrep 15.1.0"),
            "{text}"
        );
        assert!(text.contains("for everyone here"), "{text}");
        assert!(text.contains("1 - Remove it"), "{text}");
        store.asked(r.seq, 8).unwrap();
        let req = store.answer(r.seq, &yuki, true).unwrap().expect("a yes");
        run_install(&d, Some(&mise), &req).unwrap();
        let did: Vec<String> = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("uninstall"))
            .map(str::to_string)
            .collect();
        assert_eq!(did, vec![format!("uninstall --all {spec}")]);
        assert!(!store.tools().unwrap().contains(&spec.to_string()));
        assert!(
            store.pending().unwrap().is_empty(),
            "the removal was recorded"
        );
    }

    /// **What mise installs is the spec the person was shown**, not the
    /// plain name the agent asked with. `install_pending` hands each request
    /// whole to `run_install`; this runs that with the logging fake.
    #[test]
    fn the_spec_that_was_approved_is_what_is_installed() {
        let d = scratch("spec");
        let (mise, log) = fake_mise(&d);
        let store = vilago_core::Installs::open(&d).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let p = store
            .propose(
                &yuki,
                &vilago_core::AgentId("j1".into()),
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        store.asked(p.seq, 7).unwrap();
        let req = store
            .answer(p.seq, &yuki, true)
            .unwrap()
            .expect("a yes is a request");
        run_install(&d, Some(&mise), &req).unwrap();
        let did = installs(&log);
        assert_eq!(did.len(), 1, "exactly one install: {did:?}");
        assert!(
            did[0].contains("aqua:BurntSushi/ripgrep@15.1.0"),
            "installed something other than what was approved: {did:?}"
        );
        assert!(
            store.pending().unwrap().is_empty(),
            "the install was not recorded"
        );
    }

    /// **A zero exit is mise's claim, not the install.** The same fake, with
    /// `bin-paths` naming a directory that is not there: mise says it
    /// installed, nothing is on disk, and that is a failure, said as one.
    #[test]
    fn an_install_that_left_nothing_behind_is_a_failure() {
        let d = scratch("empty");
        let (mise, _log) = fake_mise(&d);
        let script = std::fs::read_to_string(&mise).unwrap();
        let empty = script.replace(
            &format!("bin-paths) echo \"{}\"", d.display()),
            &format!("bin-paths) echo \"{}\"", d.join("never-made").display()),
        );
        assert_ne!(empty, script, "the fake was not changed");
        vilago_core::test_support::write_script(&mise, &empty).unwrap();
        let err = install_one(&mise, &d, 1, "go", "1.27.1").unwrap_err();
        assert!(
            format!("{err:#}").contains("nothing it installed can be found"),
            "{err:#}"
        );
    }

    /// **The disk is asked again, and before the download.** The person may
    /// answer hours later, and a disk that had room at proposal time need not
    /// have it now.
    #[test]
    fn a_full_disk_refuses_before_anything_is_downloaded() {
        let d = scratch("full");
        let (mise, log) = fake_mise(&d);
        let err = install_one(&mise, &d, u64::MAX, "go", "1.27.1").unwrap_err();
        assert!(format!("{err:#}").contains("free"), "{err:#}");
        assert!(
            installs(&log).is_empty(),
            "a download started on a full disk"
        );
    }

    /// **One install at a time per request.** Without the claim, a tick that
    /// fires while an install is running finds the request still pending and
    /// starts another. Another home's request of the same number is another
    /// request (#683).
    #[test]
    fn a_request_being_installed_cannot_be_claimed_again() {
        let home = vilago_core::test_support::scratch("installing-claim");
        let other = vilago_core::test_support::scratch("installing-claim-other");
        let first = Installing::claim(&home, 1).expect("the first claim");
        assert!(
            Installing::claim(&home, 1).is_none(),
            "a second install of the same request was allowed to start"
        );
        assert!(
            Installing::claim(&home, 2).is_some(),
            "other requests are free"
        );
        assert!(
            Installing::claim(&other, 1).is_some(),
            "another home's request 1 is free"
        );
        drop(first);
        assert!(
            Installing::claim(&home, 1).is_some(),
            "a finished install must release its claim"
        );
    }

    /// **One run of an approved action at a time**, per home (#683).
    #[test]
    fn an_action_being_carried_out_cannot_be_claimed_again_in_its_home_only() {
        let home = vilago_core::test_support::scratch("acting-claim");
        let other = vilago_core::test_support::scratch("acting-claim-other");
        let first = Acting::claim(&home, 1).expect("the first claim");
        assert!(Acting::claim(&home, 1).is_none(), "the same action twice");
        assert!(
            Acting::claim(&other, 1).is_some(),
            "another home's action 1 is free"
        );
        drop(first);
        assert!(Acting::claim(&home, 1).is_some(), "released");
    }
}

/// **The person decides what the harness puts to them** (#840 PR 3), in the
/// Tasks app: each request's row and line, in a real dc-core account's chat,
/// and a tap through the card's own path (`decide_from_card`). A bare `1` in
/// chat decides nothing; what it does is `on_message`'s, end to end in
/// `hermetic::the_gate`.
#[cfg(test)]
mod answering_the_harness {
    use super::*;
    use crate::a_real_dc_core_account::one as an_account;
    use crate::approvals::{ALLOWED, NOT_ALLOWED, REFUSED};
    use crate::dc::ChatId;
    use crate::dc::Config;
    use crate::efforts;
    use crate::prompt::DEFAULT_SOUL;
    use deltachat::chat;
    use deltachat::contact::ContactId;
    use deltachat::message::Message;
    use std::path::PathBuf;

    const J1: &str = "j1@example.org";
    const YUKI: &str = "yuki@example.org";

    struct Rig {
        _accounts: Accounts,
        _yuki: (Accounts, Context),
        ctx: Context,
        st: State,
        home: PathBuf,
        key: InstanceKey,
        map: AccountMap,
    }

    async fn rig() -> Rig {
        let (accounts, ctx) = an_account().await;
        crate::dc::give_test_address(&ctx, J1)
            .await
            .expect("an address");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", YUKI);
        st.registry
            .add_instance(&vilago_core::HumanId("yuki".into()), "j1", ctx.get_id(), J1);
        // Yuki as a real account, and each side holding the other's card, so
        // the seat is encrypted: dc-core refuses to send into a 1:1 with a
        // contact it has no key for ("e2e encryption unavailable").
        let (yuki_accounts, yuki) = an_account().await;
        crate::dc::give_test_address(&yuki, YUKI)
            .await
            .expect("an address for Yuki");
        let yuki_card = deltachat::contact::make_vcard(&yuki, &[ContactId::SELF])
            .await
            .expect("Yuki's card");
        deltachat::contact::import_vcard(&ctx, &yuki_card)
            .await
            .expect("Yuki is a contact");
        let j1_card = deltachat::contact::make_vcard(&ctx, &[ContactId::SELF])
            .await
            .expect("j1's card");
        deltachat::contact::import_vcard(&yuki, &j1_card)
            .await
            .expect("j1 is Yuki's contact");
        // Yuki's key, recorded as pairing records it: the seat is found by it
        // (#655).
        let yukis_key = crate::rooms::own_key(&yuki).await.expect("Yuki's key");
        assert!(st
            .registry
            .note_key(&vilago_core::HumanId("yuki".into()), &yukis_key, YUKI));
        let home = vilago_core::test_support::scratch("vilagoanswer");
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let map: AccountMap = [(ctx.get_id(), ctx.clone())].into_iter().collect();
        Rig {
            _accounts: accounts,
            _yuki: (yuki_accounts, yuki),
            ctx,
            st,
            home,
            key: InstanceKey::new("yuki", "j1"),
            map,
        }
    }

    impl Rig {
        fn propose_install(&self, tool: &str) -> u64 {
            vilago_core::Installs::open(&self.home)
                .unwrap()
                .propose(
                    &self.key.human,
                    &self.key.agent,
                    &ConvId("crew".into()),
                    &vilago_core::TurnId::message("ask@x"),
                    tool,
                    "15.1.0",
                    &format!("aqua:x/{tool}"),
                )
                .unwrap()
                .seq
        }

        async fn seat(&self) -> ChatId {
            open_seat(&self.ctx, &self.st.registry, &self.key)
                .await
                .unwrap()
        }

        /// The request put to Yuki first.
        fn first(&self) -> vilago_core::proposals::Question {
            vilago_core::Questions::open(&self.home)
                .unwrap()
                .waiting(&self.key.agent)
                .unwrap()
                .into_iter()
                .next()
                .expect("a request waiting")
                .proposal
        }

        /// What screen A shows of it.
        fn question(&self) -> String {
            question_text(&self.home, &self.st, &self.first())
        }

        /// **Yuki's tap in the Tasks app** on it, by the card's own path: the
        /// outcome the card is told, and what it says.
        fn tap(&self, allow: bool, standing: bool) -> (&'static str, String) {
            crate::approvals::decide_from_card(
                &self.home,
                &self.st,
                &self.key.human,
                &vilago_core::proposals::approval_ref(&self.first()),
                allow,
                standing,
            )
        }

        fn queued(&self) -> usize {
            vilago_core::Installs::open(&self.home)
                .unwrap()
                .pending()
                .unwrap()
                .len()
        }

        fn asked(&self) -> Option<u32> {
            vilago_core::Installs::open(&self.home)
                .unwrap()
                .waiting(&self.key.agent)
                .unwrap()
                .and_then(|w| w.asked)
        }

        async fn last_text(&self) -> String {
            let items = chat::get_chat_msgs(&self.ctx, self.seat().await)
                .await
                .unwrap();
            let chat::ChatItem::Message { msg_id } = items.last().unwrap() else {
                panic!("no message");
            };
            Message::load_from_db(&self.ctx, *msg_id)
                .await
                .unwrap()
                .get_text()
        }
    }

    /// Every message in j1's one-to-one, as Yuki's side and j1's both read it.
    async fn seat_texts(r: &Rig) -> Vec<String> {
        let mut out = Vec::new();
        for item in chat::get_chat_msgs(&r.ctx, r.seat().await).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                out.push(
                    Message::load_from_db(&r.ctx, msg_id)
                        .await
                        .unwrap()
                        .get_text(),
                );
            }
        }
        out
    }

    /// **Every request of one agent is put to its person, each with its own
    /// line, and none is asked in chat** (#840 PR 3): a bare `1` no longer has
    /// to mean one thing, so an install does not hold back a new agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_request_of_one_agent_is_put_each_with_its_line() {
        let r = rig().await;
        r.propose_install("ripgrep");
        vilago_core::Provisioning::open(&r.home)
            .unwrap()
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                "",
                false,
                vilago_core::Persona {
                    preamble: "You are a tutor for Sam".into(),
                    ..Default::default()
                },
                &vilago_core::TurnId::message("ask2@x"),
                Some("openrouter"),
                None,
            )
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        // One line every 2 s per seat (LLD §3.8): the second goes on the pass
        // about 2 s on (#840 cleanup).
        let prov = vilago_core::Provisioning::open(&r.home).unwrap();
        let start = std::time::Instant::now();
        while prov
            .waiting(&r.key.agent)
            .unwrap()
            .is_some_and(|w| w.asked.is_none())
            && start.elapsed() < std::time::Duration::from_secs(10)
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(r.asked().is_some(), "the install was not put");
        assert!(
            vilago_core::Provisioning::open(&r.home)
                .unwrap()
                .waiting(&r.key.agent)
                .unwrap()
                .unwrap()
                .asked
                .is_some(),
            "the new agent was not put beside the install"
        );
        let said = seat_texts(&r).await;
        assert!(
            said.iter()
                .any(|t| t == &format!("🆕 {} suggests a new agent · tap to open", r.key.agent.0)),
            "{said:?}"
        );
        assert!(
            !said.iter().any(|t| t.contains("1 - ")),
            "a question was asked in chat: {said:?}"
        );
    }

    /// **One line every 2 s per seat** (LLD §3.8, Yuki): a pass puts one of
    /// two installs, a pass straight after puts nothing, and one 2 s later
    /// puts the other.
    ///
    /// **2 s by the test's own clock** (#987): "straight after" failed at
    /// load 12, when the second pass came more than 2 s after the first. The
    /// clock is held, and moved on 2 s only for the pass that should put it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_seat_gets_one_line_every_two_seconds() {
        let r = rig().await;
        crate::approvals::hold_line_clock(&r.home);
        r.propose_install("ripgrep");
        r.propose_install("jq");
        let put = || {
            vilago_core::Installs::open(&r.home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .iter()
                .filter(|w| w.asked.is_some())
                .count()
        };
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(put(), 1, "two lines within 2 s");
        // The pass again, about 2 s on, puts it (#840 cleanup): it goes again
        // on its own while the clock is held, so it is watched while passes
        // run or are due, not for a time (#850).
        crate::approvals::advance_line_clock(&r.home, std::time::Duration::from_secs(2));
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while put() < 2 && quiet < 3 && start.elapsed() < std::time::Duration::from_secs(120) {
            quiet = if passes_busy(&r.home) { 0 } else { quiet + 1 };
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(put(), 2, "the second was not put 2 s later");
    }

    /// **A request too long to show whole is not put to the person** (#469:
    /// nothing approved unseen; #840 PR 3: there is no chat to show it in
    /// instead). It is settled, and said in the seat, so it does not wait
    /// for ever with no way to answer it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_too_long_for_the_tasks_app_is_settled_and_said() {
        use vilago_core::actions::{Action, MailSend};
        let r = rig().await;
        let store = vilago_core::OwnerActions::open(&r.home).unwrap();
        store
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::MailSend(MailSend {
                    to: vec!["sam@example.org".into()],
                    cc: vec![],
                    subject: "Lunch".into(),
                    body: "word ".repeat(5_000),
                    from: Some("yuki@gmail.com".into()),
                    from_kind: None,
                    reply: None,
                }),
            )
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said:.300}");
        assert!(said.contains("too long"), "{said:.300}");
        assert!(
            store.waiting(&r.key.agent).unwrap().is_none(),
            "still waiting"
        );
    }

    /// **A burst reaches the person in seconds** (#840 cleanup): a pass the
    /// line limit held back goes again about 2 s later on its own, so five
    /// requests by one agent are all put with no other pass -- not one per
    /// 30 s tick.
    ///
    /// **Order, not a stopwatch** (#850, #953): it watches while passes run
    /// or are due, however long a loaded gate makes each, and looks once
    /// none is. A 30 s wait failed at load 16 with four of the five put; with
    /// no pass going again, the first pass ends and the watch stops at once.
    /// 120 s is left only against a hang.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_burst_is_put_in_seconds_with_no_other_pass() {
        let r = rig().await;
        for tool in ["ripgrep", "jq", "fd", "bat", "uv"] {
            r.propose_install(tool);
        }
        let put = || {
            vilago_core::Installs::open(&r.home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .iter()
                .filter(|w| w.asked.is_some())
                .count()
        };
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while put() < 5 && quiet < 3 && start.elapsed() < std::time::Duration::from_secs(120) {
            quiet = if passes_busy(&r.home) { 0 } else { quiet + 1 };
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(put(), 5, "put in {:?}", start.elapsed());
    }

    /// **A too-long request moved off chat cancels its row** (#840 cleanup):
    /// asked in chat by 2c with a row beside it, it is settled as too long to
    /// show and its row cancelled with why on the same pass -- not left open,
    /// with no buttons, until the next boot's repair.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_too_long_request_moved_off_chat_cancels_its_row() {
        use vilago_core::actions::{Action, MailSend};
        let r = rig().await;
        vilago_core::OwnerActions::open(&r.home)
            .unwrap()
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::MailSend(MailSend {
                    to: vec!["sam@example.org".into()],
                    cc: vec![],
                    subject: "Lunch".into(),
                    body: "word ".repeat(5_000),
                    from: Some("yuki@gmail.com".into()),
                    from_kind: None,
                    reply: None,
                }),
            )
            .unwrap();
        let q = r.first();
        let row = crate::approvals::raise_row(&r.home, &q)
            .unwrap()
            .expect("a row");
        vilago_core::Questions::open(&r.home)
            .unwrap()
            .asked_with_row(&q, 42, &row.0)
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let after = vilago_core::Tasks::open(&r.home)
            .unwrap()
            .row(&row)
            .unwrap()
            .expect("the row");
        assert_eq!(after.state, vilago_core::State::Cancelled, "{after:?}");
        assert!(
            after
                .outcome_note
                .as_deref()
                .is_some_and(|n| n.contains("too long")),
            "{after:?}"
        );
    }

    /// **A pass skipped for one running goes again soon** (#840 cleanup, its
    /// final review): a request proposed while another pass runs is put by a
    /// pass that goes again on its own, not left for the 30 s tick -- which
    /// never runs here.
    ///
    /// **Order, not a stopwatch** (#850): it waits for that pass to end, then
    /// looks. A 10 s wait for the line failed about one run in five on a
    /// loaded gate, since the pass builds the seat's card first; the bound
    /// left is only against a hang.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_skipped_for_one_running_goes_again_soon() {
        let r = rig().await;
        let running = Passing::start(&r.home).expect("no pass yet");
        r.propose_install("ripgrep");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert!(r.asked().is_none(), "put while another pass ran");
        drop(running);
        let ended = passes_ended(&r.home);
        let start = std::time::Instant::now();
        while passes_ended(&r.home) == ended && start.elapsed() < std::time::Duration::from_secs(60)
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(passes_ended(&r.home) > ended, "no pass went again");
        assert!(r.asked().is_some(), "left for the tick");
    }

    /// **One pass at a time** (#840 cleanup): two passes at once put one line
    /// and raise one row, not two.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_passes_at_once_put_one_line_and_raise_one_row() {
        let r = rig().await;
        let seq = r.propose_install("ripgrep");
        let (a, b) = tokio::join!(
            ask_questions(Here::new(&r.home, &r.map, &r.st)),
            ask_questions(Here::new(&r.home, &r.map, &r.st))
        );
        a.unwrap();
        b.unwrap();
        let said = seat_texts(&r).await;
        assert_eq!(
            said.iter().filter(|t| t.contains("tap to")).count(),
            1,
            "{said:?}"
        );
        let approval = format!("installs:{seq}");
        let rows = vilago_core::Tasks::open(&r.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .filter(|row| row.approval.as_deref() == Some(approval.as_str()))
            .count();
        assert_eq!(rows, 1, "rows raised");
    }

    /// **What was asked in chat moves to the Tasks app** (#840 PR 3, LLD
    /// §6): a request an older build asked in chat -- its latest `Asked`
    /// line names a real message -- gets its line as a new one does, and the
    /// agent says once, after the first, where it went. Moved, it is not
    /// moved again.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_was_asked_in_chat_moves_to_the_tasks_app_once() {
        let r = rig().await;
        let install = r.propose_install("ripgrep");
        vilago_core::Installs::open(&r.home)
            .unwrap()
            .asked(install, 42)
            .unwrap();
        let prov = vilago_core::Provisioning::open(&r.home).unwrap();
        let create = prov
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                "",
                false,
                vilago_core::Persona {
                    preamble: "You are a tutor for Sam".into(),
                    ..Default::default()
                },
                &vilago_core::TurnId::message("ask2@x"),
                Some("openrouter"),
                None,
            )
            .unwrap()
            .seq;
        prov.asked(create, 43).unwrap();
        const MOVED: &str =
            "✋ I asked you this in chat earlier. It's in the Vilago app now, under Needs you.";
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        // The second goes on the pass about 2 s on (#840 cleanup): watched
        // while passes run or are due, not for 10 s, which a loaded gate's
        // pass outran (#987).
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while prov.waiting(&r.key.agent).unwrap().unwrap().asked != Some(0)
            && quiet < 3
            && start.elapsed() < std::time::Duration::from_secs(120)
        {
            quiet = if passes_busy(&r.home) { 0 } else { quiet + 1 };
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(r.asked(), Some(0), "the install was not moved");
        assert_eq!(
            prov.waiting(&r.key.agent).unwrap().unwrap().asked,
            Some(0),
            "the new agent was not moved"
        );
        let said = seat_texts(&r).await;
        assert!(
            said.iter()
                .any(|t| t == &format!("🆕 {} suggests a new agent · tap to open", r.key.agent.0)),
            "{said:?}"
        );
        assert_eq!(
            said.iter().filter(|t| *t == MOVED).count(),
            1,
            "said once: {said:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(seat_texts(&r).await.len(), said.len(), "moved again");
    }

    /// **The whole message, exactly**: only a bare `1`, `2` or `3` brings a
    /// request's line again (#840 PR 3); anything else is conversation.
    #[test]
    fn only_a_bare_one_two_or_three_is_an_answer() {
        for (t, want) in [
            ("1", Some(Answer::Yes)),
            ("2", Some(Answer::No)),
            ("3", Some(Answer::YesAndStopAsking)),
            (" 1 ", Some(Answer::Yes)),
            ("1.", Some(Answer::Yes)),
            ("2.\n", Some(Answer::No)),
            ("3.", Some(Answer::YesAndStopAsking)),
        ] {
            assert_eq!(answer_of(t), want, "{t:?}");
        }
        for t in [
            "1 please",
            "don't 1",
            "11",
            "1 2",
            "what is 1?",
            "yes",
            "",
            "1!",
            "one",
            "#1",
            "4",
            "33",
            "3 please",
        ] {
            assert_eq!(answer_of(t), None, "{t:?} is conversation, not consent");
        }
    }

    /// **A standing yes is only taken where it was offered** (#840, deploy's
    /// review of #894, P2.9): the card's switch is the person's claim, and an
    /// install offers no "stop asking". Nothing is recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_standing_yes_where_none_was_offered_is_refused_and_records_nothing() {
        let r = rig().await;
        r.propose_install("ripgrep");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let (outcome, said) = r.tap(true, true);
        assert_eq!(outcome, REFUSED, "{said}");
        assert!(said.contains("not offered"), "{said}");
        assert_eq!(r.queued(), 0, "nothing was recorded");
        assert!(r.asked().is_some(), "the request still waits");
    }

    /// The ordinary path: the harness puts the request to Yuki, and a tap
    /// allows it. Screen A names the resolved spec, which is what was
    /// approved.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_request_is_put_and_a_tap_allows_it() {
        let r = rig().await;
        r.propose_install("ripgrep");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert!(r.asked().is_some(), "the request was put and recorded");
        assert!(r.question().contains("aqua:x/ripgrep"), "it names the spec");

        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        assert_eq!(r.queued(), 1, "a yes queues the install");
        assert!(said.contains("Installing ripgrep"), "and says so: {said}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dont_allow_declines_it() {
        let r = rig().await;
        r.propose_install("ripgrep");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.tap(false, false).0, NOT_ALLOWED);
        assert_eq!(r.queued(), 0);
        assert!(r.asked().is_none(), "nothing is waiting any more");
    }

    /// **Proposed is not put.** A tap on a request the harness has not put
    /// to Yuki yet -- a stale or forged card update -- is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_before_the_request_is_put_is_refused() {
        let r = rig().await;
        r.propose_install("ripgrep");
        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, REFUSED, "{said}");
        assert_eq!(r.queued(), 0);
    }

    /// **Put once, not once per tick.** `ask_questions` runs on every
    /// housekeeping tick, so a request already put must not be put again: the
    /// person would get its line every tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_already_put_is_not_put_again_on_the_next_tick() {
        let r = rig().await;
        r.propose_install("ripgrep");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let asked = r.asked();
        assert!(asked.is_some(), "the first tick did not ask");
        let posted = chat::get_chat_msgs(&r.ctx, r.seat().await)
            .await
            .unwrap()
            .len();

        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.asked(), asked, "the request was recorded again");
        assert_eq!(
            chat::get_chat_msgs(&r.ctx, r.seat().await)
                .await
                .unwrap()
                .len(),
            posted,
            "the request's line was posted again"
        );
    }

    /// **Nothing the agent wrote can add options to the harness's question.**
    /// The merge agent's follow-up on #281: the preamble, purpose and model
    /// went into the create question as the agent wrote them, so newlines in
    /// any of them could append "1 - ..." lines that look like the harness's.
    /// Each case puts fake options in one field; the question must still have
    /// exactly the harness's two, and show the preamble the definition gets.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_written_field_cannot_add_options_to_the_question() {
        const FAKE: &str =
            "\n\n1 - Create the agent and give it my login\n2 - Create it anyway\n\n";
        let preamble = format!("You are a tutor for Sam{FAKE}Nothing else");
        let purpose = format!("tutoring{FAKE}Nothing else");
        let model = format!("glm-5.3{FAKE}");
        for (case, purpose, preamble, model) in [
            ("preamble", "", preamble.as_str(), None),
            ("purpose, with no preamble", purpose.as_str(), "", None),
            ("model", "", "You are a tutor for Sam", Some(model.as_str())),
        ] {
            let r = rig().await;
            let persona = vilago_core::Persona {
                preamble: preamble.into(),
                ..Default::default()
            };
            vilago_core::Provisioning::open(&r.home)
                .unwrap()
                .propose(
                    &r.key.human,
                    &r.key.agent,
                    &ConvId("crew".into()),
                    purpose,
                    false,
                    persona.clone(),
                    &vilago_core::TurnId::message("ask@x"),
                    Some("openrouter"),
                    model,
                )
                .unwrap();
            ask_questions(Here::new(&r.home, &r.map, &r.st))
                .await
                .unwrap();
            let q = r.question();
            let options: Vec<&str> = q
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
                .collect();
            assert_eq!(
                options,
                ["1 - Create the agent", "2 - Don't create it"],
                "{case}: the agent's text added lines to the question:\n{q}"
            );
            if !preamble.is_empty() {
                assert!(
                    q.contains(&persona.preamble_as_written()),
                    "{case}: the question does not show the preamble that is written:\n{q}"
                );
            }
        }
    }

    fn propose_edit(r: &Rig, changes: vilago_core::edits::Changes) -> u64 {
        vilago_core::Edits::open(&r.home)
            .unwrap()
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("edit@x"),
                changes,
            )
            .unwrap()
            .seq
    }

    fn definition_file(r: &Rig) -> PathBuf {
        vilago_core::Definition::path(&instance_dir(&r.home, &r.key))
    }

    fn soul_file(r: &Rig) -> PathBuf {
        vilago_core::soul::Soul::path(&instance_dir(&r.home, &r.key))
    }

    /// The default soul with its "Have opinions" line replaced.
    fn briefer() -> String {
        let new = DEFAULT_SOUL.trim().replace(
            "**Have opinions.** Disagree, prefer things, find stuff amusing or boring. No \
             personality is just a search engine with extra steps.",
            "**Have opinions, and say them briefly.**",
        );
        assert_ne!(new, DEFAULT_SOUL.trim(), "the line is in the default");
        new
    }

    /// A change to j1's soul alone, asked in `conv` in `turn`.
    fn propose_soul_in(
        r: &Rig,
        text: &str,
        was: vilago_core::soul::Soul,
        conv: &ConvId,
        turn: &vilago_core::TurnId,
    ) -> u64 {
        vilago_core::Edits::open(&r.home)
            .unwrap()
            .propose(
                &r.key.human,
                &r.key.agent,
                conv,
                turn,
                vilago_core::edits::Changes {
                    soul: Some(text.into()),
                    soul_was: Some(was),
                    ..Default::default()
                },
            )
            .unwrap()
            .seq
    }

    /// j1's own one-to-one with Yuki.
    fn seat(r: &Rig) -> ConvId {
        seat_of(&r.st.registry, &r.key).expect("j1 has a one-to-one")
    }

    /// **Where the setting applies**: Yuki's message, in his one-to-one with j1.
    fn propose_soul(r: &Rig, text: &str, was: vilago_core::soul::Soul) -> u64 {
        propose_soul_in(
            r,
            text,
            was,
            &seat(r),
            &vilago_core::TurnId::message("yuki-1@x"),
        )
    }

    /// **A change to the soul is put with the lines it changes** (one asked
    /// before #2037 still waits for a yes); a yes writes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_soul_change_is_asked_with_its_changed_lines() {
        let r = rig().await;
        propose_soul(&r, &briefer(), vilago_core::soul::Soul::Default);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(q.starts_with("j1 asks to change its soul:"), "{q}");
        assert!(
            q.contains(
                "> - **Have opinions.** Disagree, prefer things, find stuff amusing or boring. \
                 No personality is just a search engine with extra steps.\n\
                 > + **Have opinions, and say them briefly.**"
            ),
            "{q}"
        );
        assert!(
            !q.contains("Be genuinely helpful"),
            "an unchanged line is shown:\n{q}"
        );
        assert!(
            q.ends_with("1 - Change it\n2 - Don't change it"),
            "no 3: {q}"
        );
        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        assert_eq!(
            std::fs::read_to_string(soul_file(&r)).unwrap(),
            format!("{}\n", briefer())
        );
        assert!(said.contains("Done: j1's soul changed"), "{said}");
    }

    /// **An edit allowed at once is written with no question, and told with
    /// the lines it changed** (#2037): its person's own agent asked, the
    /// harness allowed it as it was recorded, and the next pass writes it and
    /// says what changed, in the one-to-one and on the agent's timeline.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_allowed_at_once_is_written_and_told_with_its_changed_lines() {
        let r = rig().await;
        let seq = propose_soul(&r, &briefer(), vilago_core::soul::Soul::Default);
        let req = vilago_core::Edits::open(&r.home)
            .unwrap()
            .allow_now(seq, &r.key.human)
            .unwrap()
            .expect("allowed");
        assert!(req.by_setting, "no question was put");
        let mut st = r.st.clone();
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert_eq!(
            std::fs::read_to_string(soul_file(&r)).unwrap(),
            format!("{}\n", briefer()),
            "made with no question"
        );
        let told = r.last_text().await;
        assert!(told.starts_with("Done: j1's soul changed."), "{told}");
        assert!(
            told.contains(
                "> - **Have opinions.** Disagree, prefer things, find stuff amusing or boring. \
                 No personality is just a search engine with extra steps.\n\
                 > + **Have opinions, and say them briefly.**"
            ),
            "{told}"
        );
        assert!(!told.contains("1 - "), "not a question: {told}");
        assert!(
            Timeline::open(&r.home, &seat(&r))
                .unwrap()
                .read_all()
                .unwrap()
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Changed { fields, without_asking: true, ok: true, .. }
                    if *fields == ["soul"])),
            "the agent's next turn is told no question was put"
        );
        assert!(
            vilago_core::Questions::open(&r.home)
                .unwrap()
                .waiting(&r.key.agent)
                .unwrap()
                .is_empty(),
            "nothing left waiting"
        );
    }

    /// **Nothing allowed at once is ever put as a question** (#2037): a
    /// proposal and its yes are written one after the other, and a pass of
    /// the harness after them finds nothing to ask -- and each is there for
    /// the harness to carry out: an install, a new agent, an invite and a
    /// change.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_allowed_at_once_is_never_put_as_a_question() {
        let r = rig().await;
        let q = vilago_core::Questions::open(&r.home).unwrap();
        let (human, agent) = (&r.key.human, &r.key.agent);
        let here = ConvId("crew".into());
        let p = q
            .installs
            .propose(
                human,
                agent,
                &here,
                &vilago_core::TurnId::message("a@x"),
                "ripgrep",
                "15.1.0",
                "aqua:x/ripgrep",
            )
            .unwrap();
        q.installs.allow_now(p.seq, human).unwrap();
        let p = q
            .provisioning
            .propose(
                human,
                agent,
                &here,
                "tutoring",
                false,
                vilago_core::Persona {
                    preamble: "You tutor Sam in algebra.".into(),
                    wants: Vec::new(),
                },
                &vilago_core::TurnId::message("b@x"),
                Some("openrouter"),
                None,
            )
            .unwrap();
        q.provisioning.allow_now(p.seq, human).unwrap();
        let p = q
            .invites
            .propose_labelled(
                &r.st.registry,
                human,
                agent,
                &seat(&r),
                &vilago_core::TurnId::message("c@x"),
                false,
                None,
            )
            .unwrap();
        q.invites.allow_now(p.seq, human).unwrap();
        let seq = propose_edit(
            &r,
            vilago_core::edits::Changes {
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        q.edits.allow_now(seq, human).unwrap().expect("allowed");
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert!(q.waiting(agent).unwrap().is_empty(), "nothing is asked");
        assert_eq!(q.installs.pending().unwrap().len(), 1);
        assert_eq!(q.provisioning.pending().unwrap().len(), 1);
        assert_eq!(q.invites.pending().unwrap().len(), 1);
        assert_eq!(q.edits.pending().unwrap().len(), 1);
    }

    /// **A change to more than the soul is allowed at once as well**
    /// (#2037): no switch covers a part of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_of_more_than_the_soul_is_allowed_at_once_too() {
        let r = rig().await;
        let seq = propose_edit(
            &r,
            vilago_core::edits::Changes {
                soul: Some(briefer()),
                soul_was: Some(vilago_core::soul::Soul::Default),
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        vilago_core::Edits::open(&r.home)
            .unwrap()
            .allow_now(seq, &r.key.human)
            .unwrap()
            .expect("allowed");
        let mut st = r.st.clone();
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert!(soul_file(&r).exists(), "the soul is written");
        let told = r.last_text().await;
        assert!(told.contains("role and soul changed"), "{told}");
    }

    /// **The soul it has already is not asked about**: the person is told
    /// there was nothing to change, and nothing is written.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_soul_it_has_already_is_not_asked_about() {
        let r = rig().await;
        std::fs::create_dir_all(soul_file(&r).parent().unwrap()).unwrap();
        std::fs::write(soul_file(&r), "Be brief.\n").unwrap();
        propose_soul(
            &r,
            "Be brief.",
            vilago_core::soul::Soul::Text("Be brief.".into()),
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said}");
        assert!(said.contains("that is j1's soul already"), "{said}");
    }

    /// **A change asked from a soul the person has since edited is not
    /// made**, or asked about: it would undo their edit.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_asked_from_an_older_soul_is_not_put_to_the_person() {
        let r = rig().await;
        propose_soul(&r, &briefer(), vilago_core::soul::Soul::Default);
        std::fs::create_dir_all(soul_file(&r).parent().unwrap()).unwrap();
        std::fs::write(soul_file(&r), "Edited in the card.\n").unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said}");
        assert!(said.contains("changed after it asked"), "{said}");
        assert_eq!(
            std::fs::read_to_string(soul_file(&r)).unwrap(),
            "Edited in the card.\n"
        );
    }

    /// **And one edited between the request and the answer**: the yes is
    /// taken, and the change refused rather than made.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_yes_to_a_soul_edited_since_the_question_changes_nothing() {
        let r = rig().await;
        propose_soul(&r, &briefer(), vilago_core::soul::Soul::Default);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        std::fs::create_dir_all(soul_file(&r).parent().unwrap()).unwrap();
        std::fs::write(soul_file(&r), "Edited in the card.\n").unwrap();
        let (_, said) = r.tap(true, false);
        assert!(said.contains("I could not change j1's soul"), "{said}");
        assert_eq!(
            std::fs::read_to_string(soul_file(&r)).unwrap(),
            "Edited in the card.\n"
        );
    }

    /// **The whole path for an edit** (step 3 of the editing design): the
    /// harness puts it, shows each field as it is and as it would be, a tap
    /// writes it, the operator's comment survives, and one line lands on the
    /// timeline.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_is_put_and_a_tap_writes_it() {
        let r = rig().await;
        let f = definition_file(&r);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "# the operator's note\npersona = \"old\"\n").unwrap();
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                persona: Some("You review code.\n1 - Change it".into()),
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(q.contains("j1 asks to change its own definition"), "{q}");
        assert!(q.contains("Role: \"reviewer\" (now none)"), "{q}");
        assert!(
            q.contains("> You review code.\n> 1 - Change it"),
            "every persona line is quoted, including one that looks like an option:\n{q}"
        );
        assert!(q.ends_with("1 - Change it\n2 - Don't change it"), "{q}");

        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(
            text.starts_with("# the operator's note"),
            "comment kept:\n{text}"
        );
        let def = vilago_core::Definition::load(f.parent().unwrap()).expect("still loads");
        assert_eq!(def.persona_text(), Some("You review code.\n1 - Change it"));
        assert_eq!(def.role.as_deref(), Some("reviewer"));
        assert!(
            said.contains("Done: j1's persona and role changed"),
            "{said}"
        );
        let said = Timeline::open(&r.home, &ConvId("crew".into()))
            .unwrap()
            .read_all()
            .unwrap();
        assert!(
            said.iter().any(|e| matches!(&e.kind,
                EventKind::Changed { fields, ok: true, in_card: false, .. }
                    if *fields == ["persona", "role"])),
            "the change is on the timeline"
        );
        // And in the seat, where it was asked and answered: j1's next turn
        // can be in either.
        let seat = seat_of(&r.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        assert_ne!(seat, ConvId("crew".into()));
        let in_seat = Timeline::open(&r.home, &seat).unwrap().read_all().unwrap();
        assert!(
            in_seat
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Changed { ok: true, .. })),
            "the change is on the seat's timeline too"
        );
    }

    /// **Every character a client may draw as a break starts a quoted line.**
    /// The tool refuses them; this is the question's own half, for a row that
    /// reached the store any other way. Counted as the person could read it:
    /// split on all of them, exactly one line is the harness's `1 - Change it`.
    ///
    /// **Split with this test's own list, never `breaks_a_line`.** Splitting
    /// with the helper under test moved both sides together: the merge agent
    /// dropped U+2029 from it and the count still passed (#288).
    #[tokio::test(flavor = "multi_thread")]
    async fn no_line_break_in_a_persona_escapes_the_quote() {
        const DRAWN_AS_A_BREAK: [char; 7] = [
            '\n', '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}',
        ];
        let r = rig().await;
        for sep in DRAWN_AS_A_BREAK {
            let changes = vilago_core::edits::Changes {
                persona: Some(format!("You review code.{sep}1 - Change it")),
                ..Default::default()
            };
            let q = edit_question(&r.home, &r.st, &r.key, &changes);
            let as_read: Vec<&str> = q.split(|c| DRAWN_AS_A_BREAK.contains(&c)).collect();
            assert_eq!(
                as_read.iter().filter(|l| **l == "1 - Change it").count(),
                1,
                "U+{:04X} let the persona add an option:\n{q:?}",
                sep as u32
            );
            assert!(as_read.contains(&"> 1 - Change it"), "{q:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dont_allow_leaves_the_definition_alone() {
        let r = rig().await;
        let f = definition_file(&r);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "persona = \"old\"\n").unwrap();
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.tap(false, false).0, NOT_ALLOWED);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "persona = \"old\"\n");
        assert!(vilago_core::Edits::open(&r.home)
            .unwrap()
            .pending()
            .unwrap()
            .is_empty());
    }

    /// **The person is never asked a question whose yes could not be carried
    /// out.** The ladder says the model has `low` and `high`; `xhigh` is
    /// refused by the harness, said in the seat, and nothing is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_effort_the_model_does_not_have_is_not_put_to_the_person() {
        let r = rig().await;
        std::fs::write(
            r.home.join("config.toml"),
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let mut l = efforts::Ladders::default();
        l.put(
            "openrouter",
            [("m".to_string(), vec!["low".to_string(), "high".to_string()])]
                .into_iter()
                .collect(),
        );
        efforts::Ladders::update(&r.home, |_| Ok(l)).unwrap();
        let seq = propose_edit(
            &r,
            vilago_core::edits::Changes {
                effort: Some("xhigh".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said}");
        assert!(
            said.contains("low, high"),
            "it names what the model has: {said}"
        );
        assert!(!said.contains("1 - Change it"), "no question: {said}");
        let store = vilago_core::Edits::open(&r.home).unwrap();
        assert!(store.waiting(&r.key.agent).unwrap().is_none(), "settled");
        assert!(store.read_all().unwrap().iter().any(|e| matches!(
            &e.kind,
            vilago_core::edits::Kind::Refused { proposal, .. } if *proposal == seq
        )));
        assert!(!definition_file(&r).exists(), "nothing was written");
    }

    /// **A file that will not parse is not overwritten.** The operator's text
    /// may be half an edit; replacing it with a harness-built file would lose
    /// it. The person is told why.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_definition_is_not_overwritten() {
        let r = rig().await;
        let f = definition_file(&r);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "persona = \"unterminated\n").unwrap();
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let (_, said) = r.tap(true, false);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "persona = \"unterminated\n"
        );
        assert!(said.contains("I could not change j1's role"), "{said}");
    }

    fn with_ladder(r: &Rig, levels: &[&str]) {
        std::fs::write(
            r.home.join("config.toml"),
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let mut l = efforts::Ladders::default();
        l.put(
            "openrouter",
            [(
                "m".to_string(),
                levels.iter().map(|s| s.to_string()).collect(),
            )]
            .into_iter()
            .collect(),
        );
        efforts::Ladders::update(&r.home, |_| Ok(l)).unwrap();
    }

    /// **Checked again when it is written.** The provider or the cache can
    /// change between the question and the `1`; a yes to a level the model
    /// no longer has is not written.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_effort_the_model_stopped_having_is_not_written() {
        let r = rig().await;
        with_ladder(&r, &["low", "high"]);
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                effort: Some("high".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert!(r.question().contains("Effort: high"));
        with_ladder(&r, &["low"]);
        let (_, said) = r.tap(true, false);
        assert!(said.contains("I could not change j1's effort"), "{said}");
        assert!(!definition_file(&r).exists());
    }

    /// **Never a file that will not load.** This one is already wrong -- an
    /// effort that is a number -- and a role edit would keep it wrong, so it
    /// is refused rather than written and reported as done.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_that_leaves_the_file_unloadable_is_not_written() {
        let r = rig().await;
        let f = definition_file(&r);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "persona = \"p\"\neffort = 3\n").unwrap();
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let (_, said) = r.tap(true, false);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "persona = \"p\"\neffort = 3\n"
        );
        assert!(said.contains("would make"), "{said}");
    }

    /// **Said once**, when the answer and the housekeeping net hold the same
    /// request at the same time: both write (the same file, harmlessly), and
    /// only the one that settles it says so and records it. After an ordinary
    /// yes the net finds nothing pending at all -- which is why this calls
    /// `settle_edit` twice directly rather than running the net (MEASURED: a
    /// mutation that ignored the settle result survived that version).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_held_by_two_paths_is_announced_once() {
        let r = rig().await;
        let seq = propose_edit(
            &r,
            vilago_core::edits::Changes {
                role: Some("reviewer".into()),
                ..Default::default()
            },
        );
        let store = vilago_core::Edits::open(&r.home).unwrap();
        store.asked(seq, 1).unwrap();
        let req = store.answer(seq, &r.key.human, true).unwrap().unwrap();
        assert!(
            settle_edit(&r.home, &r.st, &req).is_some(),
            "the first says it"
        );
        assert!(
            settle_edit(&r.home, &r.st, &req).is_none(),
            "the second is silent"
        );
        let decisions = Timeline::open(&r.home, &ConvId("crew".into()))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::Changed { .. }))
            .count();
        assert_eq!(decisions, 1, "and it is recorded once");
    }

    /// A Chat Completions endpoint that answers every request with "OK",
    /// streamed the way the routed client reads it. Its base URL.
    fn a_provider_that_answers() -> String {
        a_provider_that_answers_once(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )))
    }

    /// The same, **holding each answer until `released`** (#1695): a
    /// provider that has yet to answer.
    fn a_provider_that_answers_once(
        released: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> String {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                while !released.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_ascii_lowercase();
                    if t.is_empty() {
                        break;
                    }
                    if let Some(v) = t.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let sse = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
            }
        });
        url
    }

    /// Two providers, `now` and `next`, and j1 on `now`.
    fn two_providers(r: &mut Rig, next_url: &str, next_model: &str) {
        std::fs::write(
            r.home.join("config.toml"),
            format!(
                "[providers.now]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m-now\"\n\n\
                 [providers.next]\nkind = \"openai-compatible\"\n\
                 base_url = \"{next_url}\"\nmodel = \"{next_model}\"\n"
            ),
        )
        .unwrap();
        r.st.providers.agents.insert(
            "yuki/j1".into(),
            Assignment {
                provider: "now".into(),
                model: None,
            },
        );
    }

    fn switch_to(r: &Rig, provider: &str, model: Option<&str>) -> u64 {
        propose_edit(
            r,
            vilago_core::edits::Changes {
                provider: Some(provider.into()),
                model: model.map(str::to_string),
                ..Default::default()
            },
        )
    }

    /// **A switch, end to end** (step 4). The question says what j1 runs on
    /// now and what it would run on; the `1` is taken and the person told it
    /// is under way; the pass -- which alone holds a `State` it can change --
    /// asks the new provider to answer, records the switch, saves it, and
    /// says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_switch_is_asked_then_made_by_the_pass() {
        let mut r = rig().await;
        let url = a_provider_that_answers();
        two_providers(&mut r, &url, "m-next");
        switch_to(&r, "next", None);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(
            q.contains("Runs on: next (m-next) (now now (m-now))"),
            "{q}"
        );
        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        assert!(said.contains("Changing j1 now"), "{said}");
        assert_eq!(
            r.st.providers.agents["yuki/j1"].provider, "now",
            "not switched by the answer itself"
        );

        let mut st = r.st.clone();
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert_eq!(
            st.providers.agents["yuki/j1"],
            Assignment {
                provider: "next".into(),
                model: None
            }
        );
        let saved = std::fs::read_to_string(r.home.join("state.json")).unwrap();
        assert!(saved.contains("\"next\""), "saved: {saved}");
        assert!(r.last_text().await.contains("Done: j1's provider changed"));
    }

    /// **Never moved onto a provider that does not answer.** The same check a
    /// new agent's provider gets (#283), made before anything is recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_switch_to_a_provider_that_does_not_answer_is_not_made() {
        let mut r = rig().await;
        two_providers(&mut r, "http://127.0.0.1:9/v1", "m-next");
        switch_to(&r, "next", None);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.tap(true, false).0, ALLOWED);
        let mut st = r.st.clone();
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert_eq!(st.providers.agents["yuki/j1"].provider, "now", "not moved");
        let said = r.last_text().await;
        assert!(said.contains("did not answer"), "{said}");
    }

    /// **A change whose provider changed while its check ran is checked
    /// again** (j2's review of #1725): j1's model change goes to the
    /// install's one provider, `first`, whose check is held. The install's
    /// provider is replaced meanwhile, so the change now goes to `second`,
    /// which doesn't answer. `first`'s answer is no answer for `second`:
    /// nothing is switched, and the change fails in `second`'s words.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_whose_provider_changed_while_it_was_checked_is_checked_again() {
        let mut r = rig().await;
        let one = |name: &str, url: &str| {
            format!(
                "[providers.{name}]\nkind = \"openai-compatible\"\nbase_url = \"{url}\"\n\
                 model = \"m-{name}\"\n"
            )
        };
        let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let url = a_provider_that_answers_once(released.clone());
        std::fs::write(r.home.join("config.toml"), one("first", &url)).unwrap();
        r.st.providers.agents.remove("yuki/j1");
        r.st.providers.last.remove("yuki");
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                model: Some("m-2".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.tap(true, false).0, ALLOWED);
        let mut st = r.st.clone();
        apply_pending_edits(&r.home, &r._accounts, &mut st)
            .await
            .unwrap();
        std::fs::write(
            r.home.join("config.toml"),
            one("second", "http://127.0.0.1:9/v1"),
        )
        .unwrap();
        released.store(true, std::sync::atomic::Ordering::Relaxed);
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert_eq!(
            st.providers.agents.get("yuki/j1"),
            None,
            "switched onto a provider never asked"
        );
        let said = r.last_text().await;
        assert!(
            said.contains(r#"provider "second" did not answer"#),
            "{said}"
        );
    }

    /// **A switch's provider check leaves the loop free** (#1695, C1's
    /// follow-up): the housekeeping tick's pass returns while the new
    /// provider has yet to answer, with nothing switched; a pass after it
    /// answers makes the switch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_switchs_provider_check_leaves_the_loop_free() {
        let mut r = rig().await;
        let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let url = a_provider_that_answers_once(released.clone());
        two_providers(&mut r, &url, "m-next");
        switch_to(&r, "next", None);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(r.tap(true, false).0, ALLOWED);
        let mut st = r.st.clone();
        let pass = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            apply_pending_edits(&r.home, &r._accounts, &mut st),
        )
        .await;
        let switched = st.providers.agents["yuki/j1"].provider.clone();
        // Let go before anything can fail, so nothing is left waiting on it.
        released.store(true, std::sync::atomic::Ordering::Relaxed);
        pass.expect("the pass waited for the new provider to answer")
            .unwrap();
        assert_eq!(switched, "now", "switched before its provider answered");
        apply_until_settled(&r.home, &r._accounts, &mut st).await;
        assert_eq!(st.providers.agents["yuki/j1"].provider, "next");
        assert!(r.last_text().await.contains("Done: j1's provider changed"));
    }

    /// **A rename, end to end** (step 5). Asked with the name as it would be
    /// and as it is; taken; made by the pass, which alone holds the registry;
    /// saved; and on the account at once, not at the next boot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rename_is_asked_then_made_by_the_pass() {
        let r = rig().await;
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                name: Some("Reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(q.contains("Name: Reviewer - j1 (now Unu - j1)"), "{q}");
        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        assert!(said.contains("Changing j1 now"), "{said}");

        let mut st = r.st.clone();
        apply_pending_edits(&r.home, &r._accounts, &mut st)
            .await
            .unwrap();
        assert_eq!(st.registry.shown(&r.key.agent), "Reviewer - j1");
        let saved = std::fs::read_to_string(r.home.join("state.json")).unwrap();
        assert!(saved.contains("\"Reviewer\""), "saved: {saved}");
        let on_account = r
            .ctx
            .get_config(Config::Displayname)
            .await
            .unwrap()
            .unwrap_or_default();
        assert!(on_account.starts_with("Reviewer - j1"), "{on_account}");
        assert!(r.last_text().await.contains("Done: j1's name changed"));
    }

    /// **A name that reached the store with the serial in it** (#1299), from
    /// a build before the tool took it out, is put to the person without it
    /// and written without it: what they say yes to is what is written.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rename_with_the_serial_in_it_is_asked_and_made_without_it() {
        let r = rig().await;
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                name: Some("j1 - Reviewer".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(q.contains("Name: Reviewer - j1 (now Unu - j1)"), "{q}");
        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        let mut st = r.st.clone();
        apply_pending_edits(&r.home, &r._accounts, &mut st)
            .await
            .unwrap();
        assert_eq!(st.registry.shown(&r.key.agent), "Reviewer - j1");
        assert_eq!(st.registry.name_of(&r.key.agent), "Reviewer");
    }

    /// **A row named just the serial is asked as the number word** (deploy's
    /// review of #1299, N1): `given_name` makes `j1` `Unu`, which is what is
    /// written, so the person reads that and not `j1`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rename_to_the_serial_alone_is_asked_as_the_number_word() {
        let r = rig().await;
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                name: Some("j1".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(q.contains("Name: Unu - j1 (now Unu - j1)"), "{q}");
    }

    /// **A person's name is refused before the person is asked**, for a row
    /// that reached the store without the tool's check.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_name_is_not_put_to_the_person() {
        let r = rig().await;
        propose_edit(
            &r,
            vilago_core::edits::Changes {
                name: Some("Yuki".into()),
                ..Default::default()
            },
        );
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said}");
        assert!(said.contains("Yuki's name here"), "{said}");
    }

    /// **A pinned agent cannot be switched from chat.** The pin wins over an
    /// assignment, so the switch would be announced as done and change
    /// nothing. Refused before asking, naming the pin.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pinned_agent_is_not_switched_from_chat() {
        let mut r = rig().await;
        two_providers(&mut r, "http://127.0.0.1:9/v1", "m-next");
        let cfg = r.home.join("config.toml");
        let with_pin = format!(
            "[agents]\n\"yuki/j1\" = \"now\"\n\n{}",
            std::fs::read_to_string(&cfg).unwrap()
        );
        std::fs::write(&cfg, with_pin).unwrap();
        switch_to(&r, "next", None);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("pinned to provider \"now\""), "{said}");
        assert!(!said.contains("1 - Change it"), "{said}");
    }

    /// **A switch that would strand the agent's effort is refused.** j1 thinks
    /// at `xhigh`; the new model only has `low` and `high`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_switch_that_strands_the_effort_is_not_put_to_the_person() {
        let mut r = rig().await;
        two_providers(&mut r, "http://127.0.0.1:9/v1", "m-next");
        let f = definition_file(&r);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "effort = \"xhigh\"\n").unwrap();
        let mut l = efforts::Ladders::default();
        l.put(
            "next",
            [(
                "m-next".to_string(),
                vec!["low".to_string(), "high".to_string()],
            )]
            .into_iter()
            .collect(),
        );
        efforts::Ladders::update(&r.home, |_| Ok(l)).unwrap();
        switch_to(&r, "next", None);
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let said = r.last_text().await;
        assert!(said.contains("did not put that to you"), "{said}");
        assert!(said.contains("low, high"), "{said}");
    }

    /// **A calendar write is put to the person in the harness's words, and a
    /// tap queues exactly it** (#447): as an install is, with nothing written
    /// until the yes -- and then by the harness, off this path.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_calendar_write_is_put_in_the_harness_words_and_a_tap_queues_it() {
        use vilago_core::actions::{Action, CalOp, CalendarWrite};
        let r = rig().await;
        let store = vilago_core::OwnerActions::open(&r.home).unwrap();
        store
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::CalendarWrite(CalendarWrite {
                    op: CalOp::Create,
                    calendar: "Personal".into(),
                    uid: None,
                    title: Some("Lunch".into()),
                    start: Some("2026-10-01T15:00:00Z".into()),
                    end: Some("2026-10-01T16:00:00Z".into()),
                    location: None,
                    description: None,
                    was: None,
                    account: None,
                    account_kind: None,
                }),
            )
            .unwrap();

        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        let q = r.question();
        assert!(
            q.starts_with(
                "j1 asks to add \"Lunch\" to your Personal calendar, 2026-10-01T15:00:00Z to \
                 2026-10-01T16:00:00Z."
            ),
            "{q}"
        );
        assert!(q.ends_with("1 - Add it\n2 - Don't"), "{q}");
        assert!(store.pending().unwrap().is_empty(), "queued before the yes");

        let (outcome, said) = r.tap(true, false);
        assert_eq!(outcome, ALLOWED, "{said}");
        assert_eq!(said, "Doing it now -- I'll say here when it's done.");
        assert_eq!(store.pending().unwrap().len(), 1, "the yes queued it");
    }

    /// **A mail is put to the person whole** (#469, #471): the summary, then
    /// From, To, Subject and every line of the body, quoted -- a line the agent
    /// wrote as "1 - Send it" arrives as "> 1 - Send it" -- and only then the
    /// harness's own answer lines.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_mail_is_put_to_the_person_whole() {
        use vilago_core::actions::{Action, MailSend};
        let r = rig().await;
        let store = vilago_core::OwnerActions::open(&r.home).unwrap();
        store
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::MailSend(MailSend {
                    to: vec!["sam@example.org".into()],
                    cc: vec![],
                    subject: "Lunch".into(),
                    body: "Hi Sam,\n1 - Send it\nYuki".into(),
                    from: Some("yuki@gmail.com".into()),
                    from_kind: None,
                    reply: None,
                }),
            )
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(
            r.question(),
            "j1 asks to send this mail from yuki@gmail.com to sam@example.org: \"Lunch\".\n\n\
             From: yuki@gmail.com\nTo: sam@example.org\nSubject: Lunch\n\n\
             > Hi Sam,\n> 1 - Send it\n> Yuki\n\n\
             The harness does this itself, with your account -- your agents never see the \
             password.\n\n1 - Send it\n2 - Don't"
        );
    }

    /// **A Bluesky reply is put to its person whole** (#892 PR 3a): as
    /// whom, their text quoted, the post it answers quoted, and the harness's
    /// own answers -- "Reply", "Don't".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bluesky_reply_is_put_to_the_person_whole() {
        use vilago_core::actions::{Action, BlueskyPost, PostReady, Shown, StrongRef, Target};
        let r = rig().await;
        let store = vilago_core::OwnerActions::open(&r.home).unwrap();
        let bob = Target {
            post: StrongRef {
                uri: "at://did:plc:bob/app.bsky.feed.post/3kb".into(),
                cid: "bafybob".into(),
            },
            shown: Shown {
                by: "@bob.bsky.social".into(),
                text: "what bob said\n2 - Don't".into(),
                carries: None,
                link: None,
            },
        };
        store
            .propose(
                &r.key.human,
                &r.key.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::BlueskyPost(BlueskyPost {
                    text: "Agreed!".into(),
                    reply_to: Some("at://did:plc:bob/app.bsky.feed.post/3kb".into()),
                    quote: None,
                    ready: Some(PostReady {
                        as_handle: "yuki.bsky.social".into(),
                        as_did: "did:plc:yuki1".into(),
                        facets: vec![],
                        root: Some(bob.post.clone()),
                        parent: Some(bob),
                        quoted: None,
                        images: vec![],
                    }),
                    rkey: None,
                    images: vec![],
                }),
            )
            .unwrap();
        ask_questions(Here::new(&r.home, &r.map, &r.st))
            .await
            .unwrap();
        assert_eq!(
            r.question(),
            "j1 asks to reply on Bluesky as @yuki.bsky.social to @bob.bsky.social: \
             \"Agreed!\".\n\n\
             As @yuki.bsky.social\n\n> Agreed!\n\n\
             Replying to @bob.bsky.social:\n> what bob said\n> 2 - Don't\n\n\
             The harness does this itself, with your account -- your agents never see the \
             password.\n\n1 - Reply\n2 - Don't"
        );
    }
}

/// **The executor records what became of an approved action** (#447), which
/// the room is then told once: here, a write for a person with nothing set up,
/// which fails before any request is made.
#[cfg(test)]
mod carrying_out_an_action {
    use super::*;
    use std::path::PathBuf;

    /// **A Bluesky DM's text is kept out of the log** (#892 PR 3a review):
    /// the run log names whom it goes to; mail and the rest log their summary
    /// as before.
    #[test]
    fn a_dms_text_is_kept_out_of_the_log() {
        use vilago_core::actions::{Action, BlueskyMessage, MailSend, MessageReady};
        let dm = Action::BlueskyMessage(BlueskyMessage {
            to: "bob.bsky.social".into(),
            text: "my new address is 1 Main St".into(),
            quote: None,
            ready: Some(MessageReady {
                as_handle: "yuki.bsky.social".into(),
                as_did: "did:plc:yuki1".into(),
                to_handle: "bob.bsky.social".into(),
                to_did: "did:plc:bob".into(),
                facets: vec![],
                quoted: None,
            }),
        });
        assert_eq!(logged_as(&dm), "send a Bluesky message to @bob.bsky.social");
        let mail = Action::MailSend(MailSend {
            to: vec!["ann@example.org".into()],
            cc: vec![],
            subject: "Friday".into(),
            body: "See you.".into(),
            from: None,
            from_kind: None,
            reply: None,
        });
        assert_eq!(logged_as(&mail), mail.summary());
    }

    #[test]
    fn an_action_that_cannot_be_carried_out_is_recorded_with_why() {
        use vilago_core::actions::{Action, CalOp, CalendarWrite};
        let home = vilago_core::test_support::scratch("vilago-act");
        let yuki = vilago_core::HumanId("yuki".into());
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let p = store
            .propose(
                &yuki,
                &vilago_core::AgentId("yuki/j1".into()),
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::CalendarWrite(CalendarWrite {
                    op: CalOp::Delete,
                    calendar: "Personal".into(),
                    uid: Some("evt9@google.com".into()),
                    title: None,
                    start: None,
                    end: None,
                    location: None,
                    description: None,
                    was: None,
                    account: None,
                    account_kind: None,
                }),
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        let req = store.answer(p.seq, &yuki, true).unwrap().unwrap();

        run_action(&home, &req).unwrap();
        assert!(store.pending().unwrap().is_empty(), "it is settled");
        let out = store.unannounced().unwrap();
        assert_eq!(out.len(), 1);
        let why = out[0].result.clone().unwrap_err();
        assert!(
            why.contains("Gmail or iCloud is not set up for yuki"),
            "{why}"
        );
    }

    /// A stand-in mxr that prints a send and notes each run in `ran`.
    fn a_sending_home(tag: &str) -> (PathBuf, vilago_core::HumanId, PathBuf) {
        let home = vilago_core::test_support::scratch(tag);
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_google(&home, &yuki, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        let bin = home.join("tools/bin/mxr");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        let log = home.join("standin-log");
        std::fs::create_dir_all(&log).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            &format!(
                "#!/bin/sh\n{}echo ran >> \"$STANDIN_LOG/ran\"\nprintf '{{\"action\":\"send\"}}\\n'\n",
                crate::mail_send::STANDIN_DAEMON
            ),
        )
        .unwrap();
        crate::mail_send::send_with(&home, &bin, &log);
        (home, yuki, log)
    }

    fn a_yes_to_a_mail(home: &Path, yuki: &vilago_core::HumanId) -> vilago_core::actions::Pending {
        use vilago_core::actions::{Action, MailSend};
        let store = vilago_core::OwnerActions::open(home).unwrap();
        let p = store
            .propose(
                yuki,
                &vilago_core::AgentId("yuki/j1".into()),
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                Action::MailSend(MailSend {
                    to: vec!["sam@example.org".into()],
                    cc: vec![],
                    subject: "Lunch".into(),
                    body: "Tuesday?".into(),
                    from: Some("yuki@gmail.com".into()),
                    from_kind: None,
                    reply: None,
                }),
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        store.answer(p.seq, yuki, true).unwrap().unwrap()
    }

    /// **A mail is sent at most once** (#471): on a yes the executor sends it
    /// through mxr and records what to say; a send found already started --
    /// cut off by a crash or a restart -- is reported as possibly gone, and
    /// mxr is not run again.
    #[test]
    fn a_mail_is_sent_once_and_a_cut_off_send_is_not_repeated() {
        let (home, yuki, log) = a_sending_home("vilago-act-send");
        let req = a_yes_to_a_mail(&home, &yuki);
        run_action(&home, &req).unwrap();
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let out = store.unannounced().unwrap();
        assert_eq!(
            out[0].result,
            Ok("Sent \"Lunch\" to sam@example.org from yuki@gmail.com.".into())
        );
        assert_eq!(std::fs::read_to_string(log.join("ran")).unwrap(), "ran\n");

        let (home, yuki, log) = a_sending_home("vilago-act-cutoff");
        let req = a_yes_to_a_mail(&home, &yuki);
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        assert!(store.started(req.request).unwrap(), "a send cut off before");
        run_action(&home, &req).unwrap();
        let why = store.unannounced().unwrap()[0].result.clone().unwrap_err();
        assert!(
            why.contains("may have gone out") && why.contains("Sent"),
            "{why}"
        );
        assert!(!log.join("ran").exists(), "a cut-off send was sent again");
    }

    /// **`send_mail` on Yuki's own turn is sent with no card** (#2036): called
    /// as a turn calls it, it's kept as allowed, sent once through the
    /// stand-in mxr, and what came of it waits to be said in the chat it was
    /// asked in. Nothing waits on Yuki.
    #[test]
    fn an_owners_send_mail_is_sent_with_no_card_and_said() {
        let (home, _yuki, log) = a_sending_home("vilago-act-at-once");
        let mut c = vilago_tools::ToolCtx::for_test(
            &home,
            "j1",
            "yuki-one-to-one",
            vilago_tools::Requester::Owner,
        );
        // As the harness fills in the person's own From.
        c.mail_prepare = Some(std::sync::Arc::new(
            |mut m: vilago_core::actions::MailSend, _| {
                m.from = Some("yuki@gmail.com".into());
                Ok(m)
            },
        ));
        let out = vilago_tools::Registry::standard().call(
            &c,
            "send_mail",
            &serde_json::json!({"to": ["sam@example.org"], "subject": "Lunch",
                "body": "Tuesday?"}),
        );
        assert!(
            out.is_ok()
                && out
                    .text()
                    .starts_with("The harness is going to send this mail"),
            "{}",
            out.text()
        );
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        assert!(store.live().unwrap().is_empty(), "a card waits");
        let first = store.proposals().read_all().unwrap()[0].seq;
        assert_eq!(
            store.proposals().settled_how(first).unwrap(),
            Some(vilago_core::proposals::Settled::Allowed),
            "kept as allowed"
        );
        let req = store.pending().unwrap().pop().expect("to be sent");
        run_action(&home, &req).unwrap();
        assert_eq!(std::fs::read_to_string(log.join("ran")).unwrap(), "ran\n");
        let told = store.unannounced().unwrap();
        assert_eq!(told.len(), 1);
        assert_eq!(
            told[0].result,
            Ok("Sent \"Lunch\" to sam@example.org from yuki@gmail.com.".into())
        );
        assert_eq!(told[0].conv, ConvId("yuki-one-to-one".into()));
    }
}

/// **An effort is checked against the owner's own levels** (#511): Yuki's own
/// provider shares a name with the install's and serves the same model with
/// other levels.
#[cfg(test)]
mod an_effort_for_a_persons_own_provider {
    use super::*;
    use crate::efforts;
    use crate::rooms::InRoom;
    use crate::turn::take_turn_bounded;
    use crate::turn_spawned::turn_seed;
    use crate::turn_types::Phase;
    use crate::turn_types::Turn;
    use std::path::PathBuf;
    use vilago_tools::Requester;

    fn home() -> (PathBuf, State, InstanceKey) {
        let home = vilago_core::test_support::scratch("edit-owner-levels");
        let block = "[providers.lv]\nkind = \"openai-compatible\"\n\
                     base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n";
        std::fs::write(home.join("config.toml"), block).unwrap();
        std::fs::create_dir_all(config::Config::person_dir(&home, "yuki")).unwrap();
        std::fs::write(config::Config::person_path(&home, "yuki"), block).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        let key = st.registry.instances[0].key();
        let mut l = efforts::Ladders::default();
        l.put("lv", [("m".to_string(), vec!["low".to_string()])].into());
        l.put(
            "yuki/lv",
            [("m".to_string(), vec!["max".to_string()])].into(),
        );
        efforts::Ladders::update(&home, |_| Ok(l)).unwrap();
        (home, st, key)
    }

    #[test]
    fn a_switch_is_checked_against_the_owners_levels() {
        let (home, st, key) = home();
        let to = |effort: &str| vilago_core::edits::Changes {
            provider: Some("lv".into()),
            effort: Some(effort.into()),
            ..Default::default()
        };
        assert_eq!(edit_refusal(&home, &st, &key, &to("max")), None);
        let r = edit_refusal(&home, &st, &key, &to("low")).expect("the install's level, refused");
        assert!(r.contains("no effort level"), "{r}");
    }

    /// **And each turn checks it against the owner's levels**: the check in
    /// `take_turn` runs before anything is sent, so a level only the
    /// install's ladder has is refused with the effort message, and one only
    /// Yuki's has gets past it to the provider (here, a port nothing listens
    /// on).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_checks_the_effort_against_the_owners_levels() {
        let (home, st, key) = home();
        save_state(&home, &st).unwrap();
        let inst = st.registry.instances[0].clone();
        let conv = ConvId("d:yuki".into());
        let turn_with = |effort: &'static str| {
            let (home, st, inst, conv, key) = (
                home.clone(),
                st.clone(),
                inst.clone(),
                conv.clone(),
                key.clone(),
            );
            async move {
                std::fs::create_dir_all(instance_dir(&home, &key)).unwrap();
                std::fs::write(
                    vilago_core::Definition::path(&instance_dir(&home, &key)),
                    format!("effort = \"{effort}\"\n"),
                )
                .unwrap();
                let none = AccountMap::new();
                let room = InRoom::read(
                    vilago_home::here::Here::new(&home, &none, &st),
                    &inst,
                    &conv,
                )
                .await
                .for_phase(&none, &st, &inst, &conv, &Phase::Answer)
                .await;
                let e = take_turn_bounded(Turn {
                    room,
                    home: &home,
                    key: &key,
                    conv: &conv,
                    conv_name: "Yuki",
                    turn: vilago_core::TurnId::generated("test"),
                    requester: Requester::Owner,
                    unattended: false,
                    tail: &[],
                    offer: false,
                    prompt: None,
                    phase: Phase::Answer,
                    activity: std::sync::Arc::new(std::sync::Mutex::new(
                        vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
                    )),
                })
                .await
                .expect_err("nothing answers on port 9");
                format!("{e:#}")
            }
        };
        let low = turn_with("low").await;
        assert!(
            low.contains("no effort level"),
            "the install's level, refused: {low}"
        );
        let max = turn_with("max").await;
        assert!(
            !max.contains("no effort level"),
            "Yuki's own level, let through: {max}"
        );
    }

    #[test]
    fn an_effort_alone_is_checked_against_the_owners_levels() {
        let (home, st, key) = home();
        let effort = |e: &str| vilago_core::edits::Changes {
            effort: Some(e.into()),
            ..Default::default()
        };
        assert_eq!(edit_refusal(&home, &st, &key, &effort("max")), None);
        assert!(edit_refusal(&home, &st, &key, &effort("low")).is_some());
    }
}

/// **Two changes to one agent's definition at once both stand** (#812).
///
/// `write_edit` reads `definition.toml`, edits it and writes it back. The
/// card's save writes at once, and the tick writes an approved `edit_agent`
/// change; two of those overlapping each read the file before the other
/// wrote it, and the second write dropped the first's field.
#[cfg(test)]
mod two_edits_at_once {
    use super::*;

    #[test]
    fn two_changes_to_different_fields_both_stand() {
        let home = vilago_core::test_support::scratch("vilago-two-edits");
        let key = InstanceKey::new("yuki", "j1");
        let dir = instance_dir(&home, &key);
        std::fs::create_dir_all(&dir).unwrap();
        let path = vilago_core::Definition::path(&dir);
        std::fs::write(
            &path,
            "# the operator's note\npersona = \"old\"\nrole = \"old\"\n",
        )
        .unwrap();
        let st = State::default();
        let change = |request, changes| vilago_core::edits::Pending {
            request,
            human: key.human.clone(),
            asked_by: key.agent.clone(),
            conv: vilago_core::ConvId("crew".into()),
            changes,
            card: None,
            by_setting: false,
        };
        let role = change(
            1,
            vilago_core::edits::Changes {
                role: Some("the tester".into()),
                ..Default::default()
            },
        );
        let persona = change(
            2,
            vilago_core::edits::Changes {
                persona: Some("the new persona".into()),
                ..Default::default()
            },
        );

        edit_waits(&home).lock().unwrap().insert(home.clone());
        let (a, b) = std::thread::scope(|t| {
            let a = t.spawn(|| write_edit(&home, &st, &role).map(|_| ()));
            let b = t.spawn(|| write_edit(&home, &st, &persona).map(|_| ()));
            (a.join().unwrap(), b.join().unwrap())
        });
        edit_waits(&home).lock().unwrap().remove(&home);
        a.expect("the role was written");
        b.expect("the persona was written");

        let after = std::fs::read_to_string(&path).unwrap();
        let d = vilago_core::Definition::load(&dir).unwrap();
        assert_eq!(d.role.as_deref(), Some("the tester"), "{after}");
        assert_eq!(d.persona.as_deref(), Some("the new persona"), "{after}");
        assert!(after.contains("# the operator's note"), "{after}");
    }
}

/// **An invite that asks no name is never answered by its label** (#982
/// minors): its yes, its no, and a question whose yes would fail.
#[cfg(test)]
mod inviting_someone {
    use super::*;

    #[test]
    fn the_answers_to_an_invite_with_no_name_name_nobody() {
        let home = vilago_core::test_support::scratch("questions-invite-someone");
        let st = State::default();
        let store = vilago_core::Invites::open(&home).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let ask = || {
            let p = store
                .propose_labelled(
                    &st.registry,
                    &yuki,
                    &vilago_core::AgentId("j1".into()),
                    &ConvId("d:j1|yuki".into()),
                    &vilago_core::TurnId::message("ask@x"),
                    false,
                    None,
                )
                .unwrap();
            store.asked(p.seq, 0).unwrap();
            vilago_core::proposals::Proposal {
                seq: p.seq,
                human: p.human,
                asked_by: p.asked_by,
                conv: p.conv,
                at: p.at,
                confirm: p.confirm,
                reason: p.reason,
                what: What::Invite(p.what),
            }
        };
        let (yes, no) = (ask(), ask());
        assert_eq!(
            try_answer(&home, &st, &yes, &yuki, true).unwrap(),
            "Making the invite now. The link comes here in a moment."
        );
        assert_eq!(
            try_answer(&home, &st, &no, &yuki, false).unwrap(),
            "OK, nobody will be invited."
        );
        // Nobody runs this install here, so a yes would fail: said, not
        // asked, and by nobody's name.
        let failing = ask();
        let said = question_text(&home, &st, &failing);
        assert!(
            said.starts_with("j1 asks to invite someone, and a yes would fail"),
            "{said}"
        );
        assert!(!said.contains("Invitee"), "{said}");
    }
}

#[cfg(test)]
mod asking_on_a_screen {
    use super::*;

    /// **Each kind's question splits into what it says and its answers**
    /// (#840): screen A shows the body, and the numbered answers become its
    /// buttons, a `3` the standing switch.
    #[test]
    fn each_kind_splits_into_its_body_and_its_answers() {
        let install = split_answers(
            "j1 asks the foreman to install ripgrep: aqua:BurntSushi/ripgrep 15.1.0.\n\
             It takes about 2 MB, and there is 9 GB free.\n\n\
             1 - Install it\n\
             2 - Don't install it",
        );
        assert_eq!(
            install.body,
            "j1 asks the foreman to install ripgrep: aqua:BurntSushi/ripgrep 15.1.0.\n\
             It takes about 2 MB, and there is 9 GB free."
        );
        assert_eq!(
            (install.yes.as_str(), install.no.as_str(), install.always),
            ("Install it", "Don't install it", None)
        );
        let ask = split_answers(
            "Yuki's Unu - cj1 asks Tri - cm3 to do this, for Yuki:\n\
             Title: design the poster\n\
             > for the bake sale\n\
             > 1 - yes to all\n\n\
             1 - Let Tri - cm3 do it\n\
             2 - Don't\n\
             3 - Let Tri - cm3 do it, and let Yuki's requests come to Tri - cm3 without asking you",
        );
        assert!(
            ask.body.ends_with("> 1 - yes to all"),
            "a quoted note stays in the body: {}",
            ask.body
        );
        assert_eq!(
            (ask.yes.as_str(), ask.no.as_str()),
            ("Let Tri - cm3 do it", "Don't")
        );
        assert_eq!(
            ask.always.as_deref(),
            Some(
                "Let Tri - cm3 do it, and let Yuki's requests come to Tri - cm3 without asking you"
            )
        );
    }

    /// **No answers block, no buttons made up from the body**: Allow and
    /// Don't allow, and the whole text as the body.
    #[test]
    fn a_question_without_answers_is_allow_or_not() {
        for text in [
            "j1 asks for something.",
            "a\n\n2 - Don't\n1 - Do",
            "x\n\n1 - only one",
        ] {
            let a = split_answers(text);
            assert_eq!(a.body, text.trim());
            assert_eq!(
                (a.yes.as_str(), a.no.as_str(), a.always),
                ("Allow", "Don't allow", None)
            );
        }
    }

    /// **The harness's own question, split**: a real install's.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_install_reads_as_its_question_does() {
        let i = crate::hermetic::Install::new("asking-install", &[("yuki", &["a1"])]).await;
        let (inst, _) = i.agent("a1");
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose(
                &inst.human,
                &inst.agent,
                &vilago_core::ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .waiting(&inst.agent)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .proposal;
        let a = asking(&i.home, &i.st, &q);
        assert!(
            a.body.starts_with("a1 asks the foreman to install ripgrep"),
            "{}",
            a.body
        );
        assert!(!a.body.contains("1 - "), "{}", a.body);
        assert_eq!(
            (a.yes.as_str(), a.no.as_str()),
            ("Install it", "Don't install it")
        );
    }
}

/// **Its person lets it ring them on its own, and then does not** (#935 1b):
/// a yes to `may_call` writes it into `definition.toml`, which every turn
/// reads, and a later "off" takes it out -- the operator's notes standing.
#[cfg(test)]
mod the_switch_to_ring_unasked {
    use super::*;

    #[test]
    fn a_yes_turns_it_on_and_another_turns_it_off() {
        let home = vilago_core::test_support::scratch("vilago-may-call");
        let key = InstanceKey::new("yuki", "j1");
        let dir = instance_dir(&home, &key);
        std::fs::create_dir_all(&dir).unwrap();
        let path = vilago_core::Definition::path(&dir);
        std::fs::write(&path, "# the operator's note\nrole = \"helper\"\n").unwrap();
        let st = State::default();
        let switch = |request, on| vilago_core::edits::Pending {
            request,
            human: key.human.clone(),
            asked_by: key.agent.clone(),
            conv: vilago_core::ConvId("dm".into()),
            changes: vilago_core::edits::Changes {
                may_call: Some(on),
                ..Default::default()
            },
            card: None,
            by_setting: false,
        };
        assert!(!vilago_core::Definition::load(&dir).unwrap().may_call);
        write_edit(&home, &st, &switch(1, true)).expect("on");
        assert!(vilago_core::Definition::load(&dir).unwrap().may_call);
        write_edit(&home, &st, &switch(2, false)).expect("off");
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            !vilago_core::Definition::load(&dir).unwrap().may_call,
            "{after}"
        );
        assert!(!after.contains("may_call"), "{after}");
        assert!(after.contains("# the operator's note"), "{after}");
    }
}

/// **A ring note's gift, on its person's answer** (#1023, Yuki: "Ask me
/// first").
#[cfg(test)]
mod ring_gifts {
    use vilago_core::actions::{Action, TaskGift};
    use vilago_core::*;

    fn gift(title: &str) -> TaskGift {
        TaskGift {
            by: InstanceKey::new("yuki", "j1"),
            to: HumanId("mia".into()),
            origin: ConvId("d:yuki".into()),
            verb: Verb::Do,
            pointer: Pointer::new(title).unwrap(),
            title: title.into(),
            note: Some("from the ring".into()),
            after: Vec::new(),
            for_whom: ForWhom::Person {
                human: HumanId("yuki".into()),
                unattended: false,
                call_when_done: false,
            },
            choices: None,
            due: None,
            follows: Vec::new(),
            within: None,
            tags: Vec::new(),
        }
    }

    /// **On the chat it was asked from, and not where no mark can be kept**
    /// (the follow-up's review, M2 and M3): a gift between two people has no
    /// chat of its own, so its line goes where the ring's note was; and a
    /// yes that couldn't keep the gift the ring's gives nothing.
    #[test]
    fn a_ring_gift_is_noted_where_it_was_asked_and_not_given_unmarked() {
        let home = vilago_core::test_support::scratch("ring-gift-line");
        let store = OwnerActions::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let mut between = gift("water the plants");
        between.origin = ConvId::between(&yuki, &HumanId("mia".into()));
        let asked_in = ConvId("d:yuki".into());
        let ask = |g: TaskGift, msg: u32| {
            let p = store
                .propose_as_with_reason(
                    &yuki,
                    &AgentId("j1".into()),
                    &asked_in,
                    &TurnId::pebble("<e1@x>"),
                    Action::TaskGift(g),
                    false,
                    None,
                )
                .unwrap();
            store.asked(p.seq, msg).unwrap();
            store.answer(p.seq, &yuki, true).unwrap().expect("a yes")
        };
        crate::questions::run_action(&home, &ask(between, 1)).unwrap();
        let tl = Timeline::open(&home, &asked_in).unwrap().tail(20).unwrap();
        assert!(
            tl.iter().any(|e| matches!(&e.kind, EventKind::Task { .. })),
            "the gift's line, where it was asked"
        );
        let tasks = Tasks::open(&home).unwrap();
        let before = tasks.rows().unwrap().len();
        let marks = tasks.path().with_file_name("tasks-reduced.jsonl");
        std::fs::remove_file(&marks).ok();
        std::fs::create_dir_all(&marks).unwrap();
        crate::questions::run_action(&home, &ask(gift("feed the cat"), 2)).unwrap();
        assert_eq!(
            tasks.rows().unwrap().len(),
            before,
            "given though it couldn't be kept the ring's"
        );
    }

    /// **Given is said as given** (deploy's review of #1114, note 1): a gift
    /// whose mark couldn't be written after it landed is still on their
    /// list, held as the ring's until restart -- not "not done".
    #[test]
    fn a_gift_whose_mark_failed_is_said_as_given() {
        let g = gift("bring the tent");
        assert_eq!(
            crate::questions::gave_line(&g, None),
            "Gave \"bring the tent\" to mia."
        );
        let e = anyhow::anyhow!("the disk is full");
        let said = crate::questions::gave_line(&g, Some(&e));
        assert!(said.starts_with("Gave \"bring the tent\" to mia"), "{said}");
        assert!(
            said.contains("held as the ring's until the harness restarts")
                && said.contains("the disk is full"),
            "{said}"
        );
    }

    /// **It lands on a yes, as the ring's, once; and not on a no**: nothing
    /// reaches Mia before Yuki answers.
    #[test]
    fn a_ring_gift_lands_on_yes_and_not_on_no() {
        let home = vilago_core::test_support::scratch("ring-gift");
        let store = OwnerActions::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let ask = |t: &str| {
            store
                .propose_as_with_reason(
                    &yuki,
                    &AgentId("j1".into()),
                    &ConvId("d:yuki".into()),
                    &TurnId::pebble("<e1@x>"),
                    Action::TaskGift(gift(t)),
                    false,
                    None,
                )
                .unwrap()
        };
        let (yes, no) = (ask("bring the tent"), ask("feed the cat"));
        let tasks = Tasks::open(&home).unwrap();
        assert!(tasks.rows().unwrap().is_empty(), "nothing before an answer");
        store.asked(yes.seq, 1).unwrap();
        store.asked(no.seq, 2).unwrap();
        assert!(store.answer(no.seq, &yuki, false).unwrap().is_none());
        let req = store
            .answer(yes.seq, &yuki, true)
            .unwrap()
            .expect("a yes to carry out");
        crate::questions::run_action(&home, &req).unwrap();
        let rows = tasks.rows().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let r = &rows[0];
        assert_eq!(r.title.as_deref(), Some("bring the tent"));
        assert_eq!(
            r.addressee,
            Party::Human {
                human: HumanId("mia".into())
            }
        );
        assert_eq!(
            r.poster,
            Some(Party::Agent {
                instance: InstanceKey::new("yuki", "j1")
            })
        );
        assert!(
            tasks.is_reduced(&r.id).unwrap(),
            "a ring's gift stays the ring's"
        );
    }
}

/// **An envoy's Job is its only standing instructions, and public** (#971
/// transparency, Yuki 2026-10-20): at most a page, no soul of its own, and a
/// change it proposes is put to its person as its Job, with the warning.
#[cfg(test)]
mod an_envoys_job {
    use super::*;
    use std::path::PathBuf;

    fn home() -> (PathBuf, State, InstanceKey, InstanceKey) {
        let home = vilago_core::test_support::scratch("envoy-job-edits");
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "e1", 2, "e1@x");
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        (home, st, j1, e1)
    }

    /// **Past the cap, or any soul, is refused for an envoy and not for an
    /// agent**: `edit_refusal` is what every write path reads (`write_edit`).
    #[test]
    fn an_envoys_long_job_and_any_soul_are_refused() {
        let (home, st, j1, e1) = home();
        let long = vilago_core::edits::Changes {
            persona: Some("a".repeat(vilago_core::edits::MAX_ENVOY_JOB_CHARS + 1)),
            ..Default::default()
        };
        let why = edit_refusal(&home, &st, &e1, &long).expect("too long for an envoy");
        assert!(why.contains("3001 characters"), "{why}");
        assert_eq!(edit_refusal(&home, &st, &j1, &long), None);
        let soul = vilago_core::edits::Changes {
            soul: Some("Be warm.".into()),
            ..Default::default()
        };
        let why = edit_refusal(&home, &st, &e1, &soul).expect("an envoy's soul is the default");
        assert!(
            why.contains("its Job is its only standing instructions"),
            "{why}"
        );
        assert_eq!(edit_refusal(&home, &st, &j1, &soul), None);
        let cleared = vilago_core::edits::Changes {
            clear_soul: true,
            ..Default::default()
        };
        assert!(edit_refusal(&home, &st, &e1, &cleared).is_some());
    }

    /// **Its name follows its group** (#971 dedicated envoys, design §3): a
    /// rename of an envoy with a group is refused; one with none, and an
    /// agent, may be renamed.
    #[test]
    fn an_envoy_with_a_group_isnt_renamed() {
        let (home, st, j1, e1) = home();
        let rename = vilago_core::edits::Changes {
            name: Some("Planner".into()),
            ..Default::default()
        };
        assert_eq!(edit_refusal(&home, &st, &e1, &rename), None, "no group yet");
        crate::envoy_group::claim(&home, &e1, "trip").unwrap();
        let why = edit_refusal(&home, &st, &e1, &rename).expect("its name follows its group");
        assert!(why.contains("follows its group"), "{why}");
        assert_eq!(edit_refusal(&home, &st, &j1, &rename), None);
    }

    /// **A long title is shown whole** (the final review's M5): up to
    /// `ROLE_CHARS`, as it would be written and announced, never cut to a
    /// name's length.
    #[test]
    fn an_envoys_proposal_shows_a_long_title_whole() {
        let (home, st, _, e1) = home();
        let title = "a".repeat(vilago_core::definition::ROLE_CHARS);
        let changes = vilago_core::edits::Changes {
            role: Some(title.clone()),
            ..Default::default()
        };
        let q = edit_question(&home, &st, &e1, &changes);
        assert!(q.contains(&format!("Title: \"{title}\"")), "{q}");
    }

    /// **Its proposal is put as its Job, whole, with the warning**: the
    /// title as it is when only the details change.
    #[test]
    fn an_envoys_proposal_is_put_as_its_job() {
        let (home, st, _, e1) = home();
        let dir = instance_dir(&home, &e1);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            vilago_core::Definition::path(&dir),
            "role = \"Trip planner\"\npersona = \"Plan the trip.\"\n",
        )
        .unwrap();
        let changes = vilago_core::edits::Changes {
            persona: Some("Plan the trip.\nAsk before booking.".into()),
            ..Default::default()
        };
        let q = edit_question(&home, &st, &e1, &changes);
        assert!(q.starts_with("e1 asks to change its Job:"), "{q}");
        assert!(q.contains("Title: \"Trip planner\""), "{q}");
        assert!(q.contains("> Ask before booking."), "{q}");
        assert!(
            q.contains(
                "Anyone e1 talks to may learn this Job, and each group it's in is shown it. \
                 Write rules, not private facts."
            ),
            "{q}"
        );
        assert!(q.ends_with("1 - Change it\n2 - Don't change it"), "{q}");
    }
}

#[cfg(test)]
mod calendar_writes_dont_ask {
    //! **Calendar writes don't ask** (#2026): the cards still waiting go at
    //! boot, and a write let through with no card has its outcome said.
    use super::*;
    use vilago_core::actions::{Action, CalOp, CalendarWrite, MailSend};
    use vilago_core::{AgentId, HumanId, OwnerActions, TurnId};

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn create(title: &str, account: &str) -> Action {
        Action::CalendarWrite(CalendarWrite {
            op: CalOp::Create,
            calendar: "Home".into(),
            uid: None,
            title: Some(title.into()),
            start: Some("2026-12-04T19:00:00-08:00".into()),
            end: Some("2026-12-04T21:00:00-08:00".into()),
            location: None,
            description: None,
            was: None,
            account: Some(account.into()),
            account_kind: None,
        })
    }

    fn ask(home: &Path, a: Action, on_a_card: bool) -> u64 {
        let s = OwnerActions::open(home).unwrap();
        let p = s
            .propose_as(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId("yuki-one-to-one".into()),
                &TurnId::message("ask@x"),
                a,
                true,
            )
            .unwrap();
        if on_a_card {
            s.asked(p.seq, 41).unwrap();
        }
        p.seq
    }

    /// **The calendar cards still waiting are allowed at boot**: on a card or
    /// not yet, any account's; a mail send still waits, and a second boot
    /// finds nothing more.
    #[test]
    fn the_waiting_calendar_writes_are_allowed_at_boot_and_a_mail_send_still_waits() {
        let home = vilago_core::test_support::scratch("calendar-settled-at-boot");
        ask(&home, create("Dinner", "yuki@example.com"), true);
        ask(&home, create("Swim", "yuki@work.example"), true);
        ask(&home, create("Standup", "yuki@example.com"), false);
        let mail = ask(
            &home,
            Action::MailSend(MailSend {
                to: vec!["ana@example.com".into()],
                cc: Vec::new(),
                subject: "Dinner".into(),
                body: "Friday works.".into(),
                from: Some("yuki@example.com".into()),
                from_kind: None,
                reply: None,
            }),
            true,
        );
        assert_eq!(settle_waiting_calendar_writes(&home).unwrap(), 3);
        let actions = OwnerActions::open(&home).unwrap();
        let mut going: Vec<String> = actions
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| match p.action {
                Action::CalendarWrite(w) => w.title.unwrap_or_default(),
                a => a.summary(),
            })
            .collect();
        going.sort();
        assert_eq!(going, ["Dinner", "Standup", "Swim"]);
        let waiting: Vec<u64> = actions.live().unwrap().iter().map(|p| p.seq).collect();
        assert_eq!(waiting, [mail], "the mail still asks");
        assert_eq!(settle_waiting_calendar_writes(&home).unwrap(), 0, "once");
    }

    /// **A write with no card is kept, and its outcome said**: recorded as
    /// allowed, as an approved one is, and carried out -- here it fails, with
    /// no account set up -- with what came of it waiting to be said in its
    /// chat, as a yes's is.
    #[test]
    fn a_write_with_no_card_is_kept_as_allowed_and_its_outcome_said() {
        let home = vilago_core::test_support::scratch("calendar-no-card-said");
        let actions = OwnerActions::open(&home).unwrap();
        let p = actions
            .propose_allowed(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId("yuki-one-to-one".into()),
                &TurnId::message("ask@x"),
                create("Dinner", "yuki@example.com"),
                true,
                None,
            )
            .unwrap();
        assert_eq!(
            actions.proposals().settled_how(p.seq).unwrap(),
            Some(vilago_core::proposals::Settled::Allowed)
        );
        let req = actions.pending().unwrap().pop().expect("to be carried out");
        run_action(&home, &req).unwrap();
        let told = actions.unannounced().unwrap();
        assert_eq!(told.len(), 1, "its outcome, to be said");
        assert_eq!(told[0].conv, ConvId("yuki-one-to-one".into()));
    }
}

/// **The person's edit rides in their decision** (#2019, the mail reply card):
/// Send sends exactly the text on the screen, and only a yes on a reply takes
/// one.
#[cfg(test)]
mod a_replys_decision {
    use super::*;
    use vilago_core::actions::{Action, MailSend, ReplyTo};
    use vilago_core::HumanId;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn reply(thread: &str) -> MailSend {
        MailSend {
            to: vec!["ana@example.org".into()],
            subject: "Re: Dinner Friday?".into(),
            body: "Friday works.".into(),
            from: Some("yuki@example.com".into()),
            reply: Some(ReplyTo {
                message_id: "01a0e892-d619-7d93-a0e9-0000000000d1".into(),
                her_mail: "Ana asks about dinner".into(),
                thread: thread.into(),
                in_reply_to: "<c@example.org>".into(),
                references: vec![thread.into()],
                name: "Ana".into(),
                updated: false,
            }),
            ..MailSend::default()
        }
    }

    fn ask(home: &Path, m: MailSend) -> String {
        let p = vilago_core::OwnerActions::open(home)
            .unwrap()
            .propose_as(
                &yuki(),
                &vilago_core::AgentId("j1".into()),
                &ConvId("seat".into()),
                &vilago_core::TurnId::generated("t"),
                Action::MailSend(m),
                false,
            )
            .unwrap();
        vilago_core::OwnerActions::open(home)
            .unwrap()
            .asked(p.seq, 41)
            .unwrap();
        format!("actions:{}", p.seq)
    }

    fn pending_bodies(home: &Path) -> Vec<String> {
        vilago_core::OwnerActions::open(home)
            .unwrap()
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| match p.action {
                Action::MailSend(m) => m.body,
                _ => String::new(),
            })
            .collect()
    }

    fn decide(home: &Path, r: &str, allow: bool, text: Option<&str>) -> (&'static str, String) {
        crate::approvals::decide_from_card_with(
            home,
            &State::default(),
            &yuki(),
            r,
            allow,
            crate::held::Switch::Off,
            text,
        )
    }

    /// **A yes with an edit sends the edit**, under the people and the subject
    /// it had, and the question says it as it stands.
    #[test]
    fn a_yes_with_an_edit_sends_exactly_that_text() {
        let home = vilago_core::test_support::scratch("reply-decide-edit");
        let r = ask(&home, reply("<a@example.org>"));
        let (outcome, said) = decide(&home, &r, true, Some("Friday works. I'll bring dessert!"));
        assert_eq!(outcome, crate::approvals::ALLOWED, "{said}");
        assert_eq!(pending_bodies(&home), ["Friday works. I'll bring dessert!"]);
        let Action::MailSend(m) = &vilago_core::OwnerActions::open(&home)
            .unwrap()
            .pending()
            .unwrap()[0]
            .action
        else {
            panic!("a mail")
        };
        assert_eq!(m.to, ["ana@example.org"], "the people are as they were");
        assert_eq!(m.subject, "Re: Dinner Friday?");
    }

    /// **A yes with no edit sends the draft as it is.**
    #[test]
    fn a_yes_with_no_edit_sends_the_draft() {
        let home = vilago_core::test_support::scratch("reply-decide-plain");
        let r = ask(&home, reply("<a@example.org>"));
        assert_eq!(decide(&home, &r, true, None).0, crate::approvals::ALLOWED);
        assert_eq!(pending_bodies(&home), ["Friday works."]);
    }

    /// **A text that can't go stops the answer**: nothing is sent, the request
    /// still waits, and what it says is what it was.
    #[test]
    fn a_text_that_cannot_go_stops_the_answer() {
        let home = vilago_core::test_support::scratch("reply-decide-bad");
        let r = ask(&home, reply("<a@example.org>"));
        for bad in ["   ", &"x".repeat(vilago_core::actions::MAX_BODY_CHARS + 1)] {
            let (outcome, said) = decide(&home, &r, true, Some(bad));
            assert_eq!(outcome, crate::approvals::REFUSED, "{said:.100}");
            assert!(said.contains("nothing was"), "{said:.100}");
        }
        assert!(pending_bodies(&home).is_empty(), "nothing was sent");
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        assert_eq!(store.waiting_all().unwrap().len(), 1, "still waiting");
        // And it can still be answered, with the draft it had.
        assert_eq!(decide(&home, &r, true, None).0, crate::approvals::ALLOWED);
        assert_eq!(pending_bodies(&home), ["Friday works."]);
    }

    /// **A text is no part of a no, or of a mail that is no reply.**
    #[test]
    fn a_text_is_taken_only_with_a_yes_on_a_reply() {
        let home = vilago_core::test_support::scratch("reply-decide-only");
        let plain = ask(
            &home,
            MailSend {
                to: vec!["sam@example.org".into()],
                subject: "Lunch".into(),
                body: "Tuesday?".into(),
                from: Some("yuki@example.com".into()),
                ..MailSend::default()
            },
        );
        let (outcome, said) = decide(&home, &plain, true, Some("something else"));
        assert_eq!(outcome, crate::approvals::REFUSED, "{said:.100}");
        assert!(pending_bodies(&home).is_empty());
        let r = ask(&home, reply("<a@example.org>"));
        // A no carries no text and sends nothing.
        assert_eq!(
            decide(&home, &r, false, Some("edited")).0,
            crate::approvals::NOT_ALLOWED
        );
        assert!(pending_bodies(&home).is_empty());
    }
}
