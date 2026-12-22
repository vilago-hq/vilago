/// Fixtures the tests of more than one module build on.
#[cfg(test)]
pub(crate) mod fixtures {
    use crate::state::save_state;
    use crate::state::State;
    use crate::turn_types::Who;
    use vilago_core::display_for;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::InstanceKey;
    use vilago_tools::Requester;

    /// A turn for yuki/j1 built through `tool_wiring` on whatever `config.toml`
    /// the home holds, as `take_turn` builds it: the config parsed once and
    /// handed in.
    pub(crate) fn a_turn_on_the_homes_config(home: &std::path::Path) -> vilago_tools::ToolCtx {
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(home, &st).unwrap();
        let cfg = crate::providers::load_config(home).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home,
            cfg: Some(&cfg),
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        make()
    }

    pub(crate) fn spoken_at(seq: u64, who: &str, text: &str) -> vilago_core::Event {
        said_at(
            seq,
            seq,
            Actor::Person {
                address: who.into(),
                key: None,
            },
            text,
        )
    }

    pub(crate) fn typed_at(seq: u64, who: &str, text: &str) -> vilago_core::Event {
        let mut e = spoken_at(seq, who, text);
        e.kind = EventKind::Said {
            parts: vec![vilago_core::Part::text(text)],
            msg: Some(vilago_core::event::MsgRef {
                rfc724: format!("<m{seq}@x>"),
                seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 2),
                local_id: seq as u32,
            }),
            via: None,
        };
        e
    }

    pub(crate) fn outcome_by(seq: u64, agent: &str, reply: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at: seq,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", agent),
            },
            cause: None,
            kind: EventKind::TurnOutcome {
                instance: InstanceKey::new("yuki", agent),
                reply: Some(reply.into()),
                ok: true,
                note: None,
                usage: None,
            },
        }
    }

    pub(crate) fn mail_copy_of(seq: u64, agent: &str, reply: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at: seq,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", agent),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text(reply)],
                msg: Some(vilago_core::event::MsgRef {
                    rfc724: format!("<m{seq}@x>"),
                    seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 2),
                    local_id: seq as u32,
                }),
                via: None,
            },
        }
    }

    pub(crate) fn a_row(id: &str, what: &str, state: vilago_core::State) -> vilago_core::Row {
        vilago_core::Row {
            approval: None,
            notes: Vec::new(),
            title: None,
            id: vilago_core::TaskId(id.into()),
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer(what.into()),
            state,
            for_whom: None,
            poster: None,
            addressee: vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            },
            ask_note: None,
            outcome_note: None,
            produced: Vec::new(),
            last_moved: 1,
            moved_at: 1,
            conv: ConvId("room".into()),
            origin: ConvId("room".into()),
            opens: None,
            choices: None,
            dropped: false,
            kind: vilago_core::RowKind::Agent,
            created_at: 0,
            due: None,
            later: None,
            person_notes: None,
            repeat: None,
            repeats: None,
            offers: Vec::new(),
            ended_by: None,
            ended_at: 0,
            handed_by: None,
            handed_at: 0,
            handed_seq: 0,
            stopped: None,
            waiting: None,
            answered: None,
            mark: None,
            paused: None,
            held: None,
            after: Vec::new(),
            parent: None,
            titled_by: None,
            raised_from: None,
            links: Vec::new(),
            produced_in: Default::default(),
            outputs: Vec::new(),
            tags: Vec::new(),
        }
    }

    pub(crate) fn said_at(seq: u64, at: u64, actor: Actor, text: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at,
            conv: ConvId("room".into()),
            actor,
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text(text)],
                msg: None,
                via: None,
            },
        }
    }

    /// A scratch directory, named the way the rest of this module's tests name
    /// theirs: no `tempfile` dependency for four assertions.
    pub(crate) fn call_scratch(what: &str) -> std::path::PathBuf {
        vilago_core::test_support::scratch(&format!("vilagocall-{what}"))
    }

    pub(crate) fn who_fixture() -> Who {
        Who {
            row_names: Default::default(),
            humans: vilago_core::Humans::default(),
            // No definition, so no effort -- which is what `who_for` produces
            // for the four agents that are live with no file at all.
            effort: None,
            // **Built the way `who_for` builds it, not written out by hand.**
            // A fixture holding values production never produces is a test of
            // nothing: before #72 this said `name: "j2"`, which no running
            // agent ever has, and it hid `ours` being permanently false. #72
            // corrected that field to the literal `"j2 - Du"` and left the rest
            // hand-written. Running the same functions here is what makes a
            // change to `display_for` show up in these tests rather than
            // silently making them disagree with the running harness -- which
            // is how `display_for` came to strip one letter and nothing caught
            // it.
            name: display_for("j2"),
            key: InstanceKey::new("yuki", "j2"),
            human: "Yuki".into(),
            peers: vec![display_for("j1")],
            persona: None,
            // No `soul.md`, so the default, as `who_for` gives it.
            soul: vilago_core::soul::Soul::Default,
            known: [
                ("q7mk2wd9t@example.org".to_string(), "Yuki".to_string()),
                ("n4vb8zc3r@example.org".to_string(), display_for("j2")),
            ]
            .into_iter()
            .collect(),
            human_addr: Some("q7mk2wd9t@example.org".into()),
            human_before: Vec::new(),
            chat: None,
        }
    }

    pub(crate) fn said_by(addr: &str, text: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq: 1,
            at: 0,
            conv: ConvId("room".into()),
            actor: Actor::Person {
                address: addr.into(),
                key: None,
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text(text)],
                msg: None,
                via: None,
            },
        }
    }

    pub(crate) fn an_instance(human: &str, agent: &str) -> vilago_core::Instance {
        let mut r = vilago_core::Humans::default();
        r.add_human(human, human, &format!("{human}@x"));
        r.add_instance(
            &vilago_core::HumanId(human.into()),
            agent,
            2,
            &format!("{human}-{agent}@x"),
        );
        r.instances[0].clone()
    }
}

/// The tests that read the crate's source text.
#[cfg(test)]
mod tests {
    /// **No idea drafts a word the harness answers itself** (#967, LLD §16):
    /// an idea whose text were one would never reach the agent. Each word is
    /// caught here first, so the check can fail.
    #[test]
    fn no_idea_is_a_harness_keyword() {
        let harness_answers = |t: &str| {
            crate::agentcard::is_the_ask(t)
                || crate::agentcard::is_new_agent(t)
                || crate::reauth::is_the_ask(t)
                || crate::claudelogin::is_the_ask(t)
                || crate::codexlogin::is_the_ask(t)
                || crate::keycard::provider_asked(t).is_some()
                || crate::keycard::connection_asked(t).is_some()
        };
        for k in [
            "agent config",
            "new agent",
            "renew login",
            "add provider claude",
            "add provider codex",
            "add provider",
            "set up gmail",
        ] {
            assert!(
                harness_answers(k),
                "{k:?} is not caught: this test is blind to it"
            );
        }
        let ideas = vilago_board::ideas();
        assert!(!ideas.is_empty(), "the page's ideas did not parse");
        for i in ideas {
            assert!(
                !harness_answers(&i.text),
                "{} drafts a harness keyword: {}",
                i.id,
                i.text
            );
        }
    }

    use crate::reading::model_deadline_for;
    use crate::reading::turbo_bounds;
    use crate::reading::turbo_deadline;

    // --- the note's input (ADR 0008 §3) ---

    /// **One function of the room walk, to its end** (#1691): what a source
    /// pin about the walk reads. One moved or renamed fails the pin rather
    /// than blinding it.
    fn walk_phase(src: &str, head: &str) -> String {
        let f = src
            .split_once(head)
            .unwrap_or_else(|| panic!("{head} moved or was renamed; this test is now blind"))
            .1;
        f[..f.find("\n}\n").unwrap_or(f.len())].to_string()
    }

    /// **The room walk, whole** (#1691): `walk_the_room` and each phase it
    /// walks through.
    fn the_walk(src: &str) -> String {
        [
            "async fn walk_the_room(",
            "async fn plan_the_walk(",
            "async fn one_candidates_turns(",
            "async fn the_chorus(",
            "async fn close_the_walk(",
        ]
        .iter()
        .map(|h| walk_phase(src, h))
        .collect()
    }

    /// **The extractor runs on every routed round, and `work` does not gate it.**
    ///
    /// It used to. The gate scored 10/11 found-work as SHIPPED -- a bare
    /// `choice == "WORK"` -- while the code comment above it and the LLD both
    /// claimed 11/11 at a 0.70 confidence threshold that no code implemented.
    /// The LLD listed a test for this ("`work: true` starts `Phase::Rows` and
    /// `work: false` starts nothing") and it was never written, which is how a
    /// documented rule and its absence coexisted for a release. So: a test.
    ///
    /// Scoped to the walk's functions, not the whole file, because a file-wide
    /// `include_str!` search includes this test and is satisfied by its own
    /// assertion text -- which happened for real on #177.
    #[test]
    fn the_extractor_is_not_gated_on_the_readings_work_answer() {
        let src = crate::source();
        // **The whole walk** (#1691): `walk_the_room` and every phase it
        // walks through, so the reading's answer can gate nothing in any.
        let walk = the_walk(src);

        // The guard this is about is really there, so the absence below is an
        // absence from somewhere rather than from nowhere. A visitor's round
        // raises them as theirs (#971 PR 4b) and an envoy's round in their
        // group none (PR 4a, I2), and neither reads the reading.
        assert!(
            walk_phase(src, "async fn one_candidates_turns(").contains(
                "if (asked_by.is_some() || !for_envoys) && round.raises_rows(answered) {"
            ),
            "the extractor's start condition moved; re-derive this test"
        );
        assert!(
            !walk.contains("r.work"),
            "the extractor is gated on the reading's work answer again: a wrong \
             NO_WORK starts nothing and says nothing, and nothing recovers it"
        );
        // And the rule it calls is given nothing but whether the turn was taken.
        let rows = src
            .split_once("fn raises_rows(&mut self, answered: bool) -> bool {")
            .expect("Round::raises_rows moved or changed shape; this test is now blind")
            .1;
        let rows = &rows[..rows.find("\n    }\n").unwrap_or(rows.len())];
        assert!(
            !rows.contains("work") && !rows.contains("reading"),
            "raising the rows reads the reading: {rows}"
        );

        // Asked and RECORDED, though. Dropping the question would make the
        // gate unarguable from live traffic, which is the whole reason it is
        // still asked.
        let rec = src
            .split_once("fn record_readings(")
            .expect("record_readings moved or was renamed; this test is now blind")
            .1;
        let rec = &rec[..rec.find("\nfn ").unwrap_or(rec.len())];
        assert!(
            rec.contains("work: reading.work,"),
            "the reading's work answer is no longer recorded, so whether it \
             SHOULD gate can only be re-argued from the eval's eleven items"
        );
    }

    /// **Nothing a person wrote may reach the argv.** #115, and this call
    /// regressed it: the first cut of `read_over_cli` hand-rolled the process
    /// invocation rather than going through `output_with_stdin`, so it never
    /// inherited the fix that `ClaudeCode::ask` and `Codex::ask` share.
    ///
    /// `/proc` is granted read-only to every confined agent and there is no PID
    /// namespace, so `/proc/<pid>/cmdline` is readable by any agent that can
    /// run a command -- and it does not matter that the HARNESS spawns the
    /// reading. The text is the room's transcript, so with two humans it is one
    /// person's agent reading another person's messages verbatim.
    ///
    /// This reads the source rather than running anything, because what is
    /// being asserted is that a particular shape is ABSENT. A behavioural test
    /// would have to observe a leak that is not there.
    #[test]
    fn a_reading_puts_no_prompt_on_the_argv() {
        let src = crate::source();
        // The body that runs the CLI; `read_over_cli` only passes its bound.
        let body = src
            .split_once("async fn read_over_cli_within(")
            .expect("read_over_cli_within exists")
            .1;
        let body = &body[..body.find("\n}\n").expect("its end")];
        for bad in [
            ".arg(&user)",
            ".arg(&system)",
            ".arg(user)",
            ".arg(system)",
            "--system-prompt\")",
        ] {
            assert!(
                !body.contains(bad),
                "read_over_cli puts {bad} on the argv, where /proc exposes it"
            );
        }
        assert!(
            body.contains("child::run_keeping_held(") && body.contains("Some(user.as_bytes())"),
            "the message must go through the shared runner, on stdin"
        );
        assert!(
            body.contains("--system-prompt-file"),
            "the system prompt must be a file, not an argument"
        );
    }

    /// **The supersession judge puts nothing it judges on the argv** (#1296,
    /// step 2), as `a_reading_puts_no_prompt_on_the_argv` pins the reading's:
    /// the texts are people's words, and `/proc/<pid>/cmdline` is readable by
    /// any agent that can run a command. Every use of `prompt` in the code is
    /// its declaration or its stdin, so it can't reach the argv in an
    /// `.args([..])` either; the behaviour is pinned by `judge`'s own tests.
    #[test]
    fn the_judge_puts_no_prompt_on_the_argv() {
        let src = crate::source();
        let body = src
            .split_once("fn run_judge_cli(")
            .expect("the judge's claude run exists")
            .1;
        let body = &body[..body.find("\n}\n").expect("its end")];
        for bad in ["--system-prompt\")", ".arg(SYSTEM)"] {
            assert!(
                !body.contains(bad),
                "the judge puts {bad} on the argv, where /proc exposes it"
            );
        }
        // `prompt` as a word: not `--system-prompt-file`, not `crate::prompt::`.
        let part = |c: char| c.is_alphanumeric() || "_-".contains(c);
        let uses: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .filter(|l| {
                l.match_indices("prompt").any(|(at, w)| {
                    let (before, after) = (&l[..at], &l[at + w.len()..]);
                    !before.ends_with(part)
                        && !before.ends_with("::")
                        && !after.starts_with(part)
                        && !after.starts_with("::")
                })
            })
            .collect();
        assert_eq!(
            uses,
            ["prompt: &str,", "Some(prompt.as_bytes()),"],
            "the prompt is used other than on stdin"
        );
        assert!(
            body.contains("child::run_keeping_held("),
            "the prompt must go through the shared runner, on stdin"
        );
        // Its argv is `judge_cli`'s, which the nightly tool update runs too
        // (deploy's review of #1312, N6).
        assert!(
            body.contains("judge_cli("),
            "the judge's run isn't built by judge_cli"
        );
        let cli = src
            .split_once("fn judge_cli(")
            .expect("the judge's argv is built in one place")
            .1;
        let cli = &cli[..cli.find("\n}\n").expect("its end")];
        let code: Vec<&str> = cli
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .collect();
        let code = code.join("\n").replace("--system-prompt-file", "");
        for bad in ["--system-prompt\")", ".arg(SYSTEM)", "prompt"] {
            assert!(
                !code.contains(bad),
                "the judge's argv holds {bad}, where /proc exposes it"
            );
        }
        assert!(
            cli.contains("--system-prompt-file") && cli.contains("env_clear()"),
            "the system prompt is a file, and the environment is cleared"
        );
    }

    /// **Only a fresh arrival is said to be fresh** (#1296, step 3), so
    /// only it is judged by the supersession watcher: `queue_for_the_room`,
    /// what the event loop calls for `IncomingMsg`, and the watcher's own
    /// check. A held message's turn, a handed-back message and a retry go
    /// through `queue_resumed` and `queue_again`, which say what they are.
    /// And `queue_with`'s look for a sign-in code replied in chat (#1989),
    /// which takes only a fresh arrival too.
    /// And only the event loop queues through `queue_for_the_room`
    /// (deploy's review of #1317, N7): a handed-back message or a retry that
    /// went through it again would be said to be fresh.
    #[test]
    fn only_a_fresh_arrival_is_said_to_be_fresh() {
        assert_eq!(
            production_calls(&["Provenance::Fresh"]),
            expected(&[
                ("vilago", "queue_for_the_room", "Provenance::Fresh", 1),
                ("vilago", "before_the_push", "Provenance::Fresh", 1),
                ("vilago", "queue_with", "Provenance::Fresh", 1),
            ])
        );
        assert_eq!(
            production_calls(&["queue_for_the_room("]),
            expected(&[("vilago", "on_event", "queue_for_the_room(", 1)])
        );
    }

    /// **Boot sweeps what an interrupted judge left** (deploy's review of
    /// #1312, N1): `check_configuration` calls the sweep, and so does
    /// `supersede-check`, whose test sees a folder go.
    #[test]
    fn boot_sweeps_what_an_interrupted_judge_left() {
        let src = crate::source();
        let body = src
            .split_once("fn check_configuration(")
            .expect("boot's configuration check exists")
            .1;
        let body = &body[..body.find("\n}\n").expect("its end")];
        assert!(
            body.contains("crate::judge::remove_what_gone_runs_left(home);"),
            "boot doesn't remove what an interrupted judge left"
        );
    }

    /// **One round of model calls, and nothing appended after it.**
    ///
    /// The referee used to run here on a split, inside the caller's
    /// `tokio::time::timeout`. Giving it no deadline of its own did not exempt
    /// it from that one, so a MEASURED 3.77-9.01s tiebreak could drop the whole
    /// future and destroy the pair's two SUCCESSFUL readings. It was gated to
    /// non-turbo in #167 and removed in #178, having never produced a reading
    /// in the journal's whole history.
    ///
    /// What is worth keeping is the shape: a SECOND call inside this future is
    /// how a bounded reading becomes unbounded, whatever the second call is
    /// for. This asserts there is one.
    ///
    /// On the source, because the alternative is a live split against two real
    /// models -- and scoped to the function, because a whole-file search
    /// includes this test and would be satisfied by its own assertion text.
    #[test]
    fn the_reading_makes_one_round_of_calls_and_appends_nothing_after_it() {
        let src = crate::source();
        let body = src
            .split_once("async fn read_the_message(")
            .expect("read_the_message moved or was renamed; this test is now blind")
            .1;
        let body = &body[..body.find("\nasync fn ").unwrap_or(body.len())];

        assert_eq!(
            body.matches("read_with_all(").count(),
            1,
            "a second model call inside the future the round waits on: it can \
             outrun the deadline and take the first call's readings with it"
        );
        assert!(
            !body.contains("got.append"),
            "something appends to the readings after the bounded call"
        );
        assert!(
            !body.contains("reading_referee"),
            "the referee is back on this path"
        );
    }

    /// The slow model's NAME survives the deadline.
    ///
    /// `read_with_all` bounds each model so an overrun says who overran.
    /// That only reaches the log if the per-model timer fires BEFORE the
    /// round's, and the two are nested, not parallel: equal durations put the
    /// outer one first, because its timer starts earlier by however long the
    /// runtime took to poll the inner future.
    ///
    /// The stall here is what makes this a test rather than a restatement --
    /// with no stall the equal-duration version passes too, which is why the
    /// defect shipped. 5ms is well inside what a runtime also running dc-core
    /// and other turns does between two polls.
    ///
    /// **On tokio's paused clock** (#325), which moves time forward only when
    /// nothing can run, straight to the next deadline -- so each timer fires
    /// at its own instant and the stall is exactly 5ms. On the real clock the
    /// order depended on when the thread got the CPU. MEASURED with the test
    /// and 16 busy loops pinned to one CPU: the equal-duration case came back
    /// "per-model" in 3 of 20 runs (0 of 20 unloaded). Both deadlines had
    /// passed before the task was polled, and `Timeout` polls its inner future
    /// before its own timer, so the inner one won.
    #[tokio::test(start_paused = true)]
    async fn an_overrun_keeps_the_name_of_the_model_that_caused_it() {
        use std::time::Duration;

        async fn who_fired(round: Duration, per_model: Duration, stall: u64) -> &'static str {
            let inner = async move {
                tokio::time::sleep(Duration::from_millis(stall)).await;
                match tokio::time::timeout(per_model, std::future::pending::<()>()).await {
                    Ok(()) => unreachable!("pending never resolves"),
                    // `read_with_all` builds its named error here.
                    Err(_) => "per-model",
                }
            };
            match tokio::time::timeout(round, inner).await {
                Ok(w) => w,
                Err(_) => "whole reading",
            }
        }

        let round = Duration::from_millis(250);

        // What ships: the per-model bound is under the round's.
        assert_eq!(
            who_fired(round, model_deadline_for(round), 5).await,
            "per-model",
            "the round's timer fired first, so the overrun cannot name a model"
        );

        // What the margin is FOR. Red without it, and this is the assertion
        // that distinguishes the fix from the bug.
        assert_eq!(
            who_fired(round, round, 5).await,
            "whole reading",
            "equal durations are supposed to lose the attribution; if this \
             passes, the margin is no longer what makes the case above work"
        );

        // The margin is real, and a short round cannot invert it.
        assert!(model_deadline_for(round) < round);
        assert_eq!(
            model_deadline_for(Duration::from_millis(2500)),
            Duration::from_millis(2400)
        );
        assert!(model_deadline_for(Duration::from_millis(10)) < Duration::from_millis(10));

        // **And the walk has to actually pass it.** Everything above holds
        // with the call site still handing `read_with_all` the round's own
        // bound -- checked by putting that back, and the assertions above
        // stayed green. Same gap as the referee gate, so the same source
        // check: the durations are decided in one place and spent in another,
        // and only the text between them ties the two together.
        // The pair the walk actually spends. Asserted against the same env
        // read rather than a literal, so this says "derived this way" and not
        // "happens to be 2500 today".
        let (round_waits, each_model_gets) = turbo_bounds();
        assert_eq!(round_waits, turbo_deadline());
        assert_eq!(each_model_gets, model_deadline_for(turbo_deadline()));
        assert!(
            each_model_gets < round_waits,
            "the two nested timers are the same length again"
        );

        // **And the walk has to spend those two numbers, not recompute one.**
        //
        // Scoped to `walk_the_room`, because an earlier version of this check
        // searched the whole file -- which includes this test, whose own
        // assertion text matched it. It passed with the call site put back to
        // the buggy version. A source check that can match itself checks
        // nothing.
        let src = crate::source();
        // **The plan, where the reading runs** (#1691).
        let walk = walk_phase(src, "async fn plan_the_walk(");
        assert!(
            walk.contains("turbo.then_some(each_model_gets)"),
            "the walk is not giving each model its own shorter bound, so an \
             overrun cannot name the model that caused it"
        );
        assert!(
            walk.contains("timeout(round_waits, reading)"),
            "the round is waiting on something other than `round_waits`, so \
             the margin is no longer measured against what actually fires"
        );
    }

    /// **A claim is forgotten when its walk ends, not when the reply lands.**
    /// `Claimed` is RAII for the reason `InFlight` is: the walk leaves from
    /// several places. A claim that outlived its turn would be handed back on
    /// the next SIGTERM long after the reply went out, re-admitting a message
    /// that was already answered -- the duplicate this whole mechanism exists
    /// to prevent.
    /// **Boot's steps, as `boot` runs them** (#1696): `boot::STEPS`, once
    /// it's checked that `boot`'s body calls each of them once, in that
    /// order, and that `run_inner` boots before its loop reads the first
    /// event. What must come before what is then asked of the list.
    fn boot_steps() -> &'static [&'static str] {
        let src = include_str!("boot.rs");
        let body = src
            .split_once("pub(crate) async fn boot(")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(b, _)| b)
            .expect("boot moved; these tests are now blind");
        let mut at = 0;
        for step in crate::boot::STEPS {
            let call = format!("{step}(");
            assert_eq!(body.matches(&call).count(), 1, "boot calls {step} once");
            let here = body.find(&call).unwrap();
            assert!(here > at, "boot runs {step} out of STEPS' order");
            at = here;
        }
        let serve = include_str!("serve.rs");
        let run = serve.find("async fn run_inner(").expect("run_inner");
        let booted = serve[run..]
            .find("crate::boot::boot(home, announce_pending).await?;")
            .expect("run_inner boots");
        let event_loop = serve[run..].find("\n    loop {\n").expect("the event loop");
        assert!(
            booted < event_loop,
            "booted after the loop began reading events"
        );
        crate::boot::STEPS
    }

    /// **Which of boot's steps makes `call`**: its place in [`boot_steps`],
    /// the one step whose body has it.
    fn boot_step_making(call: &str) -> usize {
        let src = include_str!("boot.rs");
        let made: Vec<usize> = boot_steps()
            .iter()
            .enumerate()
            .filter(|(_, step)| {
                src.split_once(&format!("fn {step}("))
                    .and_then(|(_, rest)| rest.split_once("\n}\n"))
                    .map(|(b, _)| b)
                    .unwrap_or_else(|| panic!("{step} is no function of boot.rs"))
                    .contains(call)
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(made.len(), 1, "one of boot's steps makes {call}: {made:?}");
        made[0]
    }

    /// **Boot queues what the last process handed back, before the event
    /// loop** (#422). The one call the hermetic tier cannot run -- it does not
    /// run `serve`'s startup -- so its place is pinned: in one of boot's
    /// steps, which all run before the loop that reads the first event
    /// (deploy, reviewing #426; #1696).
    #[test]
    fn boot_queues_what_was_handed_back_before_reading_events() {
        boot_step_making("queue_what_was_handed_back(home, accts, st, queues, lanes).await;");
    }

    /// **Boot clears an update's hold before it recovers any work, and
    /// queues what the hold kept before the event loop** (#1637), as it
    /// queues what the last process handed back. Pinned in the text, as that
    /// is: the hermetic tier doesn't run `serve`'s startup.
    #[test]
    fn boot_clears_an_updates_hold_and_queues_what_it_kept() {
        let cleared = boot_step_making("crate::updating::clear_at_boot(home);");
        let recovered =
            boot_step_making("recover_dropped_work(vilago_home::here::Here::new(home, accts, st))");
        assert!(cleared < recovered, "work recovered under a stale hold");
        // Before the loop, as every step of boot is.
        boot_step_making("crate::walk::queue_what_was_held(home, accts, st, queues, lanes).await;");
    }

    /// **Only the accounts store reads or writes the old single-account
    /// files** (#985 spec §3, the review's I1): they are a copy of main kept
    /// for an older build, so a reader of them acts on main whatever account
    /// was named. The store's own functions name them, and nothing else: a
    /// new reader fails here until it goes through `connections`.
    #[test]
    fn only_the_accounts_store_touches_the_old_account_files() {
        assert_eq!(
            production_calls(&[
                "GOOGLE_ACCOUNT_FILE",
                "GOOGLE_APP_PASSWORD_FILE",
                "BLUESKY_ACCOUNT_FILE",
                "BLUESKY_APP_PASSWORD_FILE",
                "BLUESKY_SESSION_FILE",
            ]),
            expected(&[
                // Their definitions.
                ("vilago-integrations", "", "GOOGLE_ACCOUNT_FILE", 1),
                ("vilago-integrations", "", "GOOGLE_APP_PASSWORD_FILE", 1),
                ("vilago-integrations", "", "BLUESKY_ACCOUNT_FILE", 1),
                ("vilago-integrations", "", "BLUESKY_APP_PASSWORD_FILE", 1),
                ("vilago-integrations", "", "BLUESKY_SESSION_FILE", 1),
                // Which pair a service's is.
                ("vilago-integrations", "old_pair", "GOOGLE_ACCOUNT_FILE", 1),
                (
                    "vilago-integrations",
                    "old_pair",
                    "GOOGLE_APP_PASSWORD_FILE",
                    1
                ),
                ("vilago-integrations", "old_pair", "BLUESKY_ACCOUNT_FILE", 1),
                (
                    "vilago-integrations",
                    "old_pair",
                    "BLUESKY_APP_PASSWORD_FILE",
                    1
                ),
                // The mirror drops the old session; reconcile moves it in.
                (
                    "vilago-integrations",
                    "mirror_locked",
                    "BLUESKY_SESSION_FILE",
                    1
                ),
                (
                    "vilago-integrations",
                    "take_old_session",
                    "BLUESKY_SESSION_FILE",
                    1
                ),
            ])
        );
    }

    /// **Only the accounts store reads or writes `mail-main`** (#1017 §1-2):
    /// it names the kind holding the main mail account, and only the store
    /// knows when that kind has none left. Every other reader asks
    /// `connections::mail_main`.
    #[test]
    fn only_the_accounts_store_touches_mail_main() {
        assert_eq!(
            production_calls(&["MAIL_MAIN"]),
            expected(&[
                ("vilago-integrations", "", "MAIL_MAIN", 1),
                ("vilago-integrations", "mail_kind", "MAIL_MAIN", 1),
                ("vilago-integrations", "write_mail_kind", "MAIL_MAIN", 1),
                ("vilago-integrations", "drop_mail_kind", "MAIL_MAIN", 1),
            ])
        );
    }

    /// **Boot carries today's accounts over before anything reads them**
    /// (#985, spec §4): in a step of boot before the one that may carry a
    /// request out (`settle_the_past_once`), and so before the event loop.
    #[test]
    fn boot_carries_accounts_over_before_anything_reads_them() {
        let call = boot_step_making("crate::keycard::carry_accounts_over(home)");
        let settle = boot_step_making("crate::approvals::settle_the_past_once(");
        assert!(call < settle, "carried over too late");
    }

    /// **The tick tries again what this run handed back** (#697). The
    /// hermetic tier cannot run `serve`'s loop, so the call's place is pinned
    /// in the text: the housekeeping branch runs the tick's jobs (#1696),
    /// `tick::housekeeping` calls each of `tick::JOBS` once and in order, and
    /// one of them queues the retries, with the current time.
    #[test]
    fn the_tick_queues_the_retries() {
        let src = include_str!("serve.rs");
        let run = src.find("async fn run_inner(").expect("run_inner");
        let tick = run
            + src[run..]
                .find("_ = housekeeping.tick() => {")
                .expect("the tick");
        let next = tick
            + src[tick..]
                .find("_ = scheduler.tick() => {")
                .expect("the next branch");
        assert!(
            src[tick..next].contains("crate::tick::housekeeping("),
            "the housekeeping branch no longer runs the tick's jobs"
        );
        let jobs = include_str!("tick.rs");
        let body = |head: &str| -> String {
            jobs.split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}\n"))
                .map(|(b, _)| b.to_string())
                .unwrap_or_else(|| panic!("{head} moved; this test is now blind"))
        };
        let tick_body = body("pub(crate) async fn housekeeping(");
        let mut at = 0;
        for job in crate::tick::JOBS {
            let call = format!("{job}(");
            assert_eq!(
                tick_body.matches(&call).count(),
                1,
                "the tick runs {job} once"
            );
            let here = tick_body.find(&call).unwrap();
            assert!(here > at, "the tick runs {job} out of JOBS' order");
            at = here;
        }
        let queuing: Vec<&&str> = crate::tick::JOBS
            .iter()
            .filter(|job| {
                body(&format!("fn {job}(")).contains(
                    "let now = std::time::Instant::now();\n    \
                     queue_the_retries(home, accts, st, queues, lanes, now).await;",
                )
            })
            .collect();
        assert_eq!(
            queuing.len(),
            1,
            "the housekeeping tick no longer queues the retries that are due"
        );
    }

    /// **The order against the sandbox.** `hand_token_on_fd` must run after
    /// `confine`, whose closure uses the landlock ruleset by descriptor
    /// number. Read as text because running it cannot show it: swapped, the
    /// two collide only when the ruleset is descriptor 3, which depends on
    /// what else the process has open. That a turn with a token copies no
    /// login is run for real in `fake_cli::a_spawned_turn`.
    #[test]
    fn the_token_is_handed_over_after_the_sandbox_and_instead_of_the_copy() {
        let src = crate::source();
        let body = |head: &str, until: &str| -> String {
            let b = src
                .split_once(head)
                .unwrap_or_else(|| panic!("{head} moved or was renamed; this test is now blind"))
                .1;
            b[..b.find(until).unwrap_or(b.len())].to_string()
        };

        let command = body(
            "    fn command(\n        &self,\n        config_var: &str,",
            "\n    }\n",
        );
        let confine = command
            .find("self.sandbox.confine(&mut cmd)")
            .expect("SpawnedCli::command no longer confines");
        let hand = command
            .find("hand_token_on_fd(&mut cmd")
            .expect("SpawnedCli::command no longer hands the token over");
        assert!(
            confine < hand,
            "the token is handed over BEFORE confine: its dup2 onto descriptor 3 \
             can replace the landlock ruleset before it is applied"
        );
    }

    /// **The call site: the typed error decides, and the link goes to the seat.**
    ///
    /// `after_a_refused_login` is pure and tested above; these are the joins
    /// around it that a mutation could break with that test still green.
    #[test]
    fn a_turn_whose_login_was_refused_starts_a_renewal_in_the_seat() {
        let src = crate::source();
        let body = |head: &str| {
            let b = src
                .split_once(head)
                .unwrap_or_else(|| panic!("{head} moved or was renamed; this test is now blind"))
                .1;
            b[..b.find("\n}\n").unwrap_or(b.len())].to_string()
        };
        let broke = body("async fn say_the_turn_broke(b: &Broke<'_>, e: &anyhow::Error)");
        assert!(
            broke.contains("if e.downcast_ref::<LoginRefused>().is_some() {\n        match whose_login(b) {\n            Some(RefusedBy::ClaudeLogin) | None => refused_login(b, plain).await,"),
            "a refused Claude login no longer starts a renewal"
        );
        assert!(
            broke.contains("Some(other) => (Some(other.notice(&b.key.agent.0)), None),"),
            "a refused key or codex login is no longer told what to replace (#587)"
        );
        assert!(
            broke.contains("crate::dc::send_text(&ctx, seat, text)"),
            "the renewal link is no longer sent to the seat"
        );
        let refused = body("async fn refused_login(");
        assert!(refused.contains("open_seat(&own, &b.st.registry, b.key)"));
        assert!(refused.contains("begin_renewal(b.home, b.st, b.key)"));
        assert!(
            refused.contains("(room, to_seat.map(|t| (own, seat, t)))"),
            "what goes to the seat is addressed to anything other than the seat"
        );
    }

    /// **A stopped work turn says a provider's refusal in its words** (#957):
    /// its note comes from `refusals::stopped_because`, not the raw error.
    #[test]
    fn a_work_turns_note_is_the_refusals_words() {
        // Compared without whitespace, so rustfmt's layout does not matter.
        // The needle is split so this test's own text cannot match it.
        let flat: String = crate::source()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let needle = concat!(
            "Err(e)=>(None,false,Some(crate::",
            "refusals::stopped_because(&e,"
        );
        assert!(
            flat.contains(needle),
            "the work turn's failure note no longer reads the refusal"
        );
    }

    /// **Both seeders have to ask, and say.** Every rule above can hold while a
    /// caller passes `true` for a file and never reads it -- the call-site gap
    /// #257's first sweep missed. Scoped per function, since the two are far
    /// apart and a slice that ran long would find the other's call.
    #[test]
    fn both_seeders_ask_whether_the_files_hold_anything() {
        let src = crate::source();
        for (f, copy) in [
            ("fn seed_credentials(", ".credentials.json"),
            ("fn seed_codex_auth(", "auth.json"),
        ] {
            let body = src
                .split_once(f)
                .unwrap_or_else(|| panic!("{f} moved or was renamed; this test is now blind"))
                .1;
            // To the function's own end, its closing `}` in the first
            // column: both are in `credentials.rs` (#1688), and a slice to the
            // next `\nfn ` would run into whatever comes after.
            let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
            let flat: String = body.chars().filter(|c| !c.is_whitespace()).collect();
            // The agent's copy is read as one of its files (#1003): its
            // config folder is its own, and a FIFO there was waited on.
            assert!(
                flat.contains(&format!(
                    "let(src_usable,dst_usable)=(holds_a_credential(&src),holds_a_credential_in(cfg,\"{copy}\")"
                )),
                "{f} does not read both files, the agent's as its own"
            );
            assert!(
                flat.contains("src_usable,dst_usable)"),
                "{f} does not pass what it read to should_reseed"
            );
            assert!(
                flat.contains("empty_credential_note(&dst,copying,src_usable,dst_usable)"),
                "{f} no longer reports an empty file"
            );
        }
    }

    /// **No production module imports with a glob** (#679). `use super::*`,
    /// and the root's `use board::*` that every such module reached through,
    /// put all of a parent's items in scope: a diff showed no new dependency,
    /// and a helper could not be found from the file's imports. A module names
    /// what it uses. A re-export (`pub use x::*`) is a crate's public surface,
    /// not an import, and test modules, whose imports are indented, may glob.
    #[test]
    fn no_production_module_imports_with_a_glob() {
        let sources = vilago_core::test_support::production_sources();
        assert!(
            sources
                .iter()
                .any(|(p, _)| p.ends_with("vilago/src/main.rs")),
            "the walk read main.rs"
        );
        let globs: Vec<String> = sources
            .iter()
            .flat_map(|(p, t)| {
                t.lines()
                    .enumerate()
                    .filter(|(_, l)| l.starts_with("use ") && l.trim_end().ends_with("::*;"))
                    .map(move |(i, l)| format!("{}:{}: {l}", p.display(), i + 1))
            })
            .collect();
        assert!(globs.is_empty(), "{globs:#?}");
    }

    /// **How many times each of `calls` is made in each production function
    /// of the workspace**, keyed by crate and function
    /// (`vilago_core::test_support::production_calls`). A function moved to
    /// another file of its crate leaves these lists as they are; a new caller
    /// or a renamed one changes them. They were keyed by file, so each of
    /// #685's moves meant editing them (#683).
    fn production_calls(
        calls: &[&'static str],
    ) -> std::collections::BTreeMap<(String, String, &'static str), usize> {
        let mut found = std::collections::BTreeMap::new();
        for s in vilago_core::test_support::production_calls(calls) {
            *found.entry((s.krate, s.function, s.call)).or_insert(0) += 1;
        }
        found
    }

    /// `(crate, function, call, how many times)` as [`production_calls`] keys
    /// them.
    fn expected(
        rows: &[(&str, &str, &'static str, usize)],
    ) -> std::collections::BTreeMap<(String, String, &'static str), usize> {
        rows.iter()
            .map(|(k, f, c, n)| ((k.to_string(), f.to_string(), *c), *n))
            .collect()
    }

    /// **The harness's bottom layer names nothing above it** (#1641, #1575
    /// step 7.3): `state`, `config`, `accounts`, `dc` and `once`, which move to
    /// a crate of their own, reach no other module of this crate in their
    /// production code. The send gate is registered at boot, `owner_of` is
    /// core's, and the providers check is `providers::load_config`'s. A path
    /// up from one of them fails here, naming it.
    #[test]
    fn the_bottom_layer_names_nothing_above_it() {
        const LAYER: [&str; 5] = ["state", "config", "accounts", "dc", "once"];
        let sources = vilago_core::test_support::production_sources();
        let mut up = Vec::new();
        for m in LAYER {
            let (path, code) = sources
                .iter()
                .find(|(p, _)| p.ends_with(format!("vilago-home/src/{m}.rs")))
                .unwrap_or_else(|| panic!("{m}.rs was not read: this test is blind to it"));
            for (i, line) in code.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                for (at, _) in line.match_indices("crate::") {
                    if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let name: String = line[at + "crate::".len()..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !LAYER.contains(&name.as_str()) {
                        up.push(format!("{}:{}: crate::{name}", path.display(), i + 1));
                    }
                }
            }
        }
        assert!(up.is_empty(), "the bottom layer reaches up: {up:#?}");
    }

    /// **Every caller reads `config.toml` through one function** (#837,
    /// #1641): `Config::load` parses and validates, and
    /// `providers::load_config` is its one caller. It refused an install where
    /// nobody had a provider until #2123 made that a first run with no AI; a
    /// check it gains is still every reader's. A new production caller of
    /// `Config::load` fails here, rather than quietly skipping it.
    #[test]
    fn every_caller_reads_the_config_with_the_providers_check() {
        assert_eq!(
            production_calls(&["Config::load("]),
            expected(&[("vilago", "load_config", "Config::load(", 1)])
        );
    }

    /// **Every person's own choice keeps their other agents where they run**
    /// (#2123; j2's review of #2129): making an agent and switching one
    /// record its siblings first (`keep_agents_where_they_run`), so the first
    /// `last` a person sets doesn't take an agent with nothing recorded along.
    /// `on_handshake` records an invited person's first agent, which has none.
    #[test]
    fn every_choice_a_person_makes_keeps_their_other_agents_where_they_run() {
        assert_eq!(
            production_calls(&["remember_provider("]),
            expected(&[
                ("vilago", "apply_pending_edits", "remember_provider(", 1),
                ("vilago", "on_handshake", "remember_provider(", 1),
                ("vilago", "record_agent", "remember_provider(", 1),
            ])
        );
        assert_eq!(
            production_calls(&["keep_agents_where_they_run("]),
            expected(&[
                (
                    "vilago",
                    "apply_pending_edits",
                    "keep_agents_where_they_run(",
                    1
                ),
                ("vilago", "record_agent", "keep_agents_where_they_run(", 1),
            ])
        );
    }

    /// **`state.json` has one writer at a time** (#678). Inside the process
    /// it is the event loop, which holds the state and writes its copy whole;
    /// a command writes it only while holding dc-core's lock on `accounts`,
    /// which `vilago run` holds for as long as it is up. Every production
    /// writer is listed with which of the two it is. A new one fails here
    /// until it is added on purpose -- `vilago room` was a command that took
    /// neither, and a room it wrote was lost at the harness's next write.
    /// **Only the device's own script makes a zone report** (#864). A report
    /// is trusted from a person's one-to-one with their own agent, and dc-core
    /// stores no sender for a status update -- MEASURED in dc-core at 322dd11:
    /// `msgs_status_updates` holds the instance, the item and a `uid`, and a
    /// local send gets a fresh uid as a received one does -- so the agent's own
    /// account is inside the trust boundary. It holds because nothing on that
    /// account makes one: an agent cannot reach its account (its database is in
    /// the harness's home, which no turn is granted), and the harness's own
    /// code never builds a `{type: "zone"}`. That second half is this: the one
    /// such payload in production code is `vilago_core::xdc::ZONE_REPORT`, which
    /// runs on the person's device. A new one fails here.
    #[test]
    fn only_the_devices_script_makes_a_zone_report() {
        assert_eq!(
            production_calls(&["\"type\": \"zone\"", "type: \"zone\""]),
            expected(&[("vilago-core", "", "type: \"zone\"", 1)])
        );
    }

    #[test]
    fn every_writer_of_the_state_is_the_loop_or_holds_the_accounts() {
        assert_eq!(
            production_calls(&["save_state(", "write_state(", "write_bytes("]),
            expected(&[
                // An invite answered (the loop): the person registered.
                // Making and ending one write only `onboarding.json` (#678).
                ("vilago", "on_handshake", "save_state(", 1),
                // The loop: a person's address that moved.
                ("vilago", "follow_the_sender", "save_state(", 1),
                // The loop's pairing; and, holding `accounts`, `admit_dev`,
                // `bind-key` and `pitch`. `vilago room` and `group` write
                // only `devrig.json` (#678).
                ("vilago", "register_owner", "save_state(", 1),
                ("vilago", "admit_dev", "save_state(", 1),
                ("vilago", "bind_key", "save_state(", 1),
                ("vilago", "pitch", "save_state(", 1),
                // The loop: an edit applied, an agent made (`record_agent`,
                // which only `make_agent` calls; split for a test, #1128).
                ("vilago", "apply_pending_edits", "save_state(", 1),
                // The loop's tick: an envoy's name following its group (#971).
                ("vilago", "names_follow", "save_state(", 1),
                // The loop's tick: a pause or resume a person asked for
                // (`paused::carry_out`), and the last step of a removal
                // (`removing::run`), both on the loop's own copy (#2214).
                ("vilago", "carry_out", "save_state(", 1),
                ("vilago", "run", "save_state(", 1),
                // The loop, making a visitor the founder asked for (#971 §2.3).
                ("vilago", "make_visitor", "save_state(", 1),
                // The loop: a visit ending, on the tick and at boot
                // (`visits_follow`) and as its group changes (`on_event`;
                // #971 §2.4).
                ("vilago", "end_visits", "save_state(", 1),
                ("vilago", "record_agent", "save_state(", 2),
                // Boot: agents' keys, people's keys, and when people joined,
                // filled once from the invites (#966).
                ("vilago", "learn_the_agents_keys", "save_state(", 1),
                ("vilago", "learn_the_peoples_keys", "save_state(", 1),
                ("vilago", "fill_when_people_joined", "save_state(", 1),
                // Boot, once: the agents still called by their number given
                // a list name (the marker is saved with them), and each
                // rename's notice cleared once it is sent (#2222).
                ("vilago", "rename_the_default_names", "save_state(", 1),
                ("vilago", "tell_of_the_renames", "save_state(", 1),
                // `vilago setup`, holding `accounts`.
                ("vilago", "provision_one", "save_state(", 1),
                // `load_state`'s one write, of what it moved: the onboarding
                // and dev-rig fields out of a `state.json` written before
                // #678, and the serial out of agents' names saved with it
                // before #1299. By whichever process loads it first, which is
                // the loop's boot unless a command ran before it -- a
                // read-only one too. Once moved there is nothing to move, and
                // it writes nothing again. **Unpublished** (#1697): the same
                // registry it returns, so no reader's copy changes.
                ("vilago-home", "load_state", "write_state(", 1),
                // `save_state`'s own write, then published where a loop is
                // (#1697): every save above is the loop's copy or a command's.
                // Its bytes are the ones the live visitors are read from.
                ("vilago-home", "save_state", "write_bytes(", 1),
                // And `write_state`, `load_state`'s: the bytes of a state.
                ("vilago-home", "write_state", "write_bytes(", 1),
            ])
        );
    }

    /// **An agent's grant is read in one place** (#971 PR 3c): `grant_of`,
    /// which gives an envoy its kind's tools whatever its definition says
    /// (deploy's review of #1128, M2). A new reader of a definition's grant
    /// fails here until it goes through `grant_of`.
    ///
    /// **Every crate of the harness's** (#1641): `grant_of` is
    /// `vilago-home`'s now, and a reader in any of them fails.
    #[test]
    fn an_agents_grant_is_read_only_through_grant_of() {
        const HARNESS: [&str; 4] = [
            "vilago",
            "vilago-home",
            "vilago-integrations",
            "vilago-sshagent",
        ];
        let in_the_harness: std::collections::BTreeMap<_, _> =
            production_calls(&["load_with_grant("])
                .into_iter()
                .filter(|((krate, _, _), _)| HARNESS.contains(&krate.as_str()))
                .collect();
        assert_eq!(
            in_the_harness,
            expected(&[("vilago-home", "grant_of", "load_with_grant(", 1)])
        );
    }

    /// **A turn's session is named in one place** (#971 PR 3c):
    /// `session_key_for`, which marks an envoy's. A turn that named it with
    /// `session_key` would look up an envoy's from before its chat's config.
    #[test]
    fn a_turns_session_is_named_only_through_session_key_for() {
        let in_vilago: std::collections::BTreeMap<_, _> = production_calls(&["session_key("])
            .into_iter()
            .filter(|((krate, _, _), _)| krate == "vilago")
            .collect();
        assert_eq!(
            in_vilago,
            expected(&[("vilago", "session_key_for", "session_key(", 1)])
        );
    }

    /// **A person's view is read in the tools only where an envoy is
    /// checked** (#971, option A). `ctx.view()` keeps a direct chat's rows
    /// from an envoy anywhere else, and these read its person's view, which
    /// doesn't: `note` and `offer_task` check the row against the chat, and
    /// `person_tasks` runs only in its person's one-to-one with it. A new one
    /// fails here until it is checked and listed.
    #[test]
    fn a_persons_view_in_the_tools_is_read_only_where_an_envoy_is_checked() {
        let in_tools: std::collections::BTreeMap<_, _> = production_calls(&["Viewer::Person"])
            .into_iter()
            .filter(|((krate, _, _), _)| krate == "vilago-tools")
            .collect();
        assert_eq!(
            in_tools,
            expected(&[
                ("vilago-tools", "note", "Viewer::Person", 1),
                // Its body, in an inner fn since #1227 (row-scoped codes).
                ("vilago-tools", "offer_on_its_row", "Viewer::Person", 1),
                ("vilago-tools", "person_tasks", "Viewer::Person", 1),
            ])
        );
    }

    /// **Only an envoy's Job goes out past the send gate** (#971
    /// transparency): `dc::send_text_ungated` is `envoy_job::show_if_due`'s,
    /// which `floor::may_speak` calls after its silence check. A new caller
    /// fails here until it is listed on purpose.
    #[test]
    fn only_an_envoys_job_is_sent_past_the_gate() {
        assert_eq!(
            production_calls(&["send_text_ungated("]),
            expected(&[("vilago", "show_if_due", "send_text_ungated(", 1)])
        );
    }

    /// **What a turn asked for is carried out in one place** (#680):
    /// `drains::carry_out_what_turns_asked`, which every place a turn can end
    /// calls, and boot and the tick. The list was written out by hand at six
    /// places, each with a different subset, and leaving one out still
    /// compiled. A new caller of one queue on its own fails here until it is
    /// listed on purpose.
    #[test]
    fn only_the_drain_carries_out_what_turns_asked() {
        let queues = [
            "deliver_files(",
            "ask_questions(",
            "send_key_cards(",
            // The Claude logins `add_provider` asked for (#794), answered
            // with a line that opens Setup since #807.
            "start_claude_logins(",
            "send_agent_cards(",
            "make_groups(",
            "carry_out_icon_requests(",
            // The asks' answers (#689). Qualified: `carry_out(` alone also
            // matches badge.rs's own private `carry_out`, which makes one icon
            // change.
            "asks::carry_out(",
            // The calls a turn asked for (#935), last, after its reply.
            "calls::place_calls(",
        ];
        let mut want: Vec<(&str, &str, &'static str, usize)> = queues
            .iter()
            .map(|q| ("vilago", "carry_out_what_turns_asked", *q, 1))
            .collect();
        // **And the pass the line limit held back, again ~2 s on** (#840
        // cleanup): the same queue, run sooner than the next drain, not a
        // second list of what to carry out.
        want.push(("vilago", "pass_again_soon", "ask_questions(", 1));
        // **A row that ended rings now, not at the next drain** (#935 piece
        // 3): its line is posted by the wake pass, and the call it asked for
        // beside the line goes out with it.
        want.push(("vilago", "tell_whose_row_ended", "calls::place_calls(", 1));
        // A provider asked for by name ("add provider", "add provider
        // claude") is answered at once, with no turn (#687, #794), by a line
        // that opens Setup (#805, #807): no queue is read for it any more.
        assert_eq!(production_calls(&queues), expected(&want));
        // **A result opened from a card goes now** (#1022 PR 8): no turn
        // asked for it, and the person is looking at the chat. Only the
        // entries the open made, each claimed before it is sent as the drain
        // claims it (#878); a turn's wait for its end.
        assert_eq!(
            production_calls(&["deliver_these("]),
            expected(&[("vilago", "on_card_tap", "deliver_these(", 1)])
        );
    }

    /// **Every detached task that runs turns in a room records a panic in
    /// that room** (#680): a message's walk, a scheduled job's walk, a work
    /// turn, a review turn, and a held call. The panic hook says every panic
    /// on stderr; this is what puts one where the room's own record shows it.
    #[test]
    fn every_task_that_runs_turns_in_a_room_records_its_panic_there() {
        assert_eq!(
            production_calls(&["recording_a_panic("]),
            expected(&[
                // A held call: one the person rang, and one the agent placed
                // (#935), from ringing to hanging up.
                ("vilago", "take_or_decline_call", "recording_a_panic(", 1),
                ("vilago", "ring", "recording_a_panic(", 1),
                // A review turn.
                ("vilago", "spawn_review_turn", "recording_a_panic(", 1),
                // A scheduled job's walk, and a message's -- or a held
                // message's, resumed when its file lands (#832).
                ("vilago", "fire_due", "recording_a_panic(", 1),
                ("vilago", "queue_with", "recording_a_panic(", 1),
                // A job a provider's hold kept, run at the reset (#957 PR 2):
                // the same as a fired one.
                ("vilago", "fire_held", "recording_a_panic(", 1),
                // A quiet job woken by mail (#1933, step 4): the same again.
                ("vilago", "wake_for", "recording_a_panic(", 1),
                // A work turn.
                // **A row the dispatcher started** (#1649; #2256 PR 2).
                ("vilago", "run_a_row", "recording_a_panic(", 1),
                // A round's checks (#884 PR 2), each in the round's room.
                ("vilago", "run_round", "recording_a_panic(", 1),
                // A next step (#884 PR 2).
                ("vilago", "queue_next_step", "recording_a_panic(", 1),
                // A Pebble ring note's walk, and a held one's at the reset
                // (#1023).
                ("vilago", "walk_later", "recording_a_panic(", 1),
            ])
        );
    }

    /// **Every place a turn can end carries out what it asked for** (#680),
    /// and so do boot and the tick. Removing one of these leaves that path's
    /// queues for some unrelated walk or the tick, which is what the work turn
    /// and the scheduled walk did.
    #[test]
    fn every_place_a_turn_ends_carries_out_what_it_asked() {
        assert_eq!(
            production_calls(&["carry_out_what_turns_asked(", "after_a_walk("]),
            expected(&[
                ("vilago", "after_a_walk", "carry_out_what_turns_asked(", 1),
                // The end of a call, either side's (#935: what holding a
                // connected call does, shared by both).
                ("vilago", "on_the_line", "carry_out_what_turns_asked(", 1),
                // Boot and the housekeeping tick.
                (
                    "vilago",
                    "settle_what_a_run_left_half_done",
                    "carry_out_what_turns_asked(",
                    1
                ),
                (
                    "vilago",
                    "carry_out_what_turns_left",
                    "carry_out_what_turns_asked(",
                    1
                ),
                // The end of a message's walk and of a scheduled job's.
                ("vilago", "queue_with", "after_a_walk(", 1),
                ("vilago", "fire_due", "after_a_walk(", 1),
                // A job a provider's hold kept, run at the reset (#957 PR 2):
                // the same as a fired one.
                ("vilago", "fire_held", "after_a_walk(", 1),
                // A quiet job woken by mail (#1933, step 4).
                ("vilago", "wake_for", "after_a_walk(", 1),
                // The end of a work turn.
                ("vilago", "work_turn_once", "carry_out_what_turns_asked(", 1),
                // The end of a next step (#884 PR 2).
                ("vilago", "next_step_turn", "carry_out_what_turns_asked(", 1),
                // The end of a Pebble ring note's walk (#1023).
                ("vilago", "walk_later", "after_a_walk(", 1),
            ])
        );
    }

    /// **Who reads an address as a person, outside the key** (#655).
    ///
    /// `Humans::person_by_recorded_address` and `Humans::current_name` turn an
    /// address into a person. They are safe only for an address the harness
    /// itself recorded -- a one-to-one's conversation id, a memory's audience,
    /// a line written before lines carried a key -- and never for a live
    /// sender or member, which are resolved by the key that signed the
    /// message. Every production caller in the workspace is listed here, with
    /// the recorded address it reads. A new one fails until it is added on
    /// purpose.
    #[test]
    fn only_these_read_a_recorded_address_as_a_person() {
        assert_eq!(
            production_calls(&[".person_by_recorded_address(", ".current_name("]),
            expected(&[
                // A memory's audience.
                (
                    "vilago-core",
                    "people_at",
                    ".person_by_recorded_address(",
                    1
                ),
                // A one-to-one's id.
                (
                    "vilago-core",
                    "current_name",
                    ".person_by_recorded_address(",
                    1
                ),
                (
                    "vilago-core",
                    "is_own_one_to_one",
                    ".person_by_recorded_address(",
                    1
                ),
                // A one-to-one's id, twice each (#688).
                ("vilago-core", "board_in", ".current_name(", 2),
                // The same, in the raw reader tests keep (#1022).
                ("vilago-core", "board_in_raw", ".current_name(", 2),
                // A row's origin and moves against a room's card, by the name
                // each goes by now: the read gate's room view (#1022), which
                // is what `rows_on_card` did for a group's card before it;
                // and an envoy's group row against its `member_of` (#971
                // dedicated envoys; deploy's review of #1160, I3).
                ("vilago-core", "sees", ".current_name(", 4),
                ("vilago-core", "view", ".current_name(", 2),
                ("vilago-core", "may_see", ".current_name(", 2),
                ("vilago-core", "all_may_see", ".current_name(", 2),
                // A one-to-one's id: a row's origin against the chat an envoy
                // reads or acts in (#971, option A).
                ("vilago-core", "envoy_sees", ".current_name(", 2),
                ("vilago-core", "envoy_acts_on", ".current_name(", 2),
                // A handed item's origin against the envoy's seat (#971).
                ("vilago-core", "envoy_works_at", ".current_name(", 2),
                // A one-to-one's id: a row's origin against this chat, in
                // `ToolCtx::requester_may_see` (#688).
                ("vilago-tools", "requester_may_see", ".current_name(", 2),
                // A move to an envoy must stay in this very room.
                ("vilago-tools", "move_task", ".current_name(", 2),
                // A one-to-one's id: a row's origin against this chat, to
                // record an act in the row's own room, in
                // `ToolCtx::note_on_timeline` (#1025).
                ("vilago-tools", "note_on_timeline", ".current_name(", 2),
                // A one-to-one's id: a job's chat against where this turn's
                // jobs are, and against the agent's seat, by the name each
                // goes by now (#1372; deploy's review of #1476, N1).
                ("vilago-tools", "in_reach", ".current_name(", 1),
                ("vilago-tools", "list_schedules_tool", ".current_name(", 1),
                // A line from before lines kept a key, in `search_room`.
                ("vilago-tools", "named", ".person_by_recorded_address(", 1),
                // A one-to-one's id, named for the board.
                ("vilago", "rooms_for", ".person_by_recorded_address(", 2),
                // A contact's own address, read only to say its key is NOT
                // that person's (#2112 PR D, j2's review of #2122, 3): it
                // names nobody, and the key is resolved by its fingerprint.
                ("vilago", "named_after", ".person_by_recorded_address(", 1),
                ("vilago", "rooms_for", ".current_name(", 2),
                ("vilago", "card_conv", ".current_name(", 1),
                // A one-to-one's id, found as a chat.
                ("vilago", "reach_conv", ".person_by_recorded_address(", 1),
                // A one-to-one's id, twice.
                ("vilago", "seat_announces", ".current_name(", 2),
                // A one-to-one's id: the chats a wake pass put lines in, a
                // room's and a seat's, and the one a result is said in, by
                // the name each goes by now (#1495). Each pass in its own
                // function (#1699).
                ("vilago", "refresh_room_boards", ".current_name(", 1),
                ("vilago", "refresh_concerned_seats", ".current_name(", 1),
                ("vilago", "tell_whose_row_ended", ".current_name(", 1),
                // A one-to-one's id, twice each: a result's room against a
                // person's seats, and against a group card's own chat, by the
                // name each goes by now (#1022 PR 8).
                ("vilago", "seat_path_view", ".current_name(", 2),
                ("vilago", "room_path_view", ".current_name(", 2),
                // A one-to-one's id, twice: whether a row is this seat
                // card's chat's (#1022 PR 3).
                // A child's origin against its agent's seat and its
                // siblings' origins (#1140's review, I-1).
                ("vilago", "item_of", ".current_name(", 3),
                // A child's origin against the card's chat, for a note
                // from a person's own chat (#1140's review, I-2): a card
                // tap and the move picker (#1699, #2253).
                ("vilago", "note_in_group", ".current_name(", 2),
            ])
        );
    }

    /// **Who finds a contact by its address** (#655, D4). dc-core's
    /// `lookup_id_by_addr` returns whichever contact carrying the address has
    /// the newest Date header, which another key carrying a person's address
    /// can be. A person is found by their key (`rooms::person_contact`); these
    /// are the only callers left, none of them for a person. A new one fails
    /// here until it is added on purpose.
    #[test]
    fn only_these_find_a_contact_by_its_address() {
        assert_eq!(
            production_calls(&["lookup_id_by_addr("]),
            expected(&[
                // The simulated person's own client, finding an agent: `vilago
                // say`, through `new_room`.
                ("vilago", "new_room", "lookup_id_by_addr(", 1),
            ])
        );
    }

    /// **Who reads an address as one of this install's agents** (#655, D7).
    /// `Humans::instance_by_recorded_address` is safe only for an address the
    /// harness itself recorded, as `only_these_read_a_recorded_address_as_a_person`
    /// says of people; a live sender or member is one of our agents only by
    /// the key its account signs with (`Humans::instance_by_key`). A new caller
    /// fails here until it is added on purpose.
    #[test]
    fn only_these_read_a_recorded_address_as_an_agent() {
        assert_eq!(
            production_calls(&[".instance_by_recorded_address("]),
            expected(&[
                // A memory's audience.
                (
                    "vilago-core",
                    "people_at",
                    ".instance_by_recorded_address(",
                    1
                ),
                // A line from before lines kept a key, in `search_room`.
                ("vilago-tools", "named", ".instance_by_recorded_address(", 1),
                // A one-to-one's id, named for the board.
                ("vilago", "rooms_for", ".instance_by_recorded_address(", 1),
                // A scheduled job's one-to-one id, its agent named for the
                // Scheduled Jobs tab (#965): either side of the pair.
                ("vilago", "jobs_facts", ".instance_by_recorded_address(", 2),
                // A one-to-one's id, found as a chat, which then finds the
                // agent's contact by its key.
                ("vilago", "reach_conv", ".instance_by_recorded_address(", 1),
            ])
        );
    }

    /// **Who names a one-to-one** (#655, D3). From a sender or a chat's
    /// contact, only through `rooms::direct_conv`, which names it only from a
    /// key the install knows: message receipt, calls, app updates and the
    /// conversation list. Every other `ConvId::direct` builds the id from the
    /// registry's own addresses. A new caller of either fails here until it
    /// is added on purpose.
    #[test]
    fn only_these_name_a_one_to_one() {
        assert_eq!(
            production_calls(&["direct_conv(", "ConvId::direct("]),
            expected(&[
                // From the registry (#688).
                ("vilago-core", "current_name", "ConvId::direct(", 1),
                ("vilago-core", "seat_of", "ConvId::direct(", 1),
                // From the registry.
                ("vilago", "conv_of", "ConvId::direct(", 1),
                ("vilago", "first_turn_in_dm", "ConvId::direct(", 1),
                ("vilago", "welcome_owner", "ConvId::direct(", 1),
                // From a sender or a chat's contact, by key.
                ("vilago", "take_or_decline_call", "direct_conv(", 1),
                ("vilago", "record_app_updates", "direct_conv(", 1),
                // A device time zone report, trusted only from the person's own 1:1 (#825).
                ("vilago", "record_zone_reports", "direct_conv(", 1),
                ("vilago", "on_message", "direct_conv(", 1),
                // A walk's panic, recorded in its own one-to-one (#1535,
                // B22), from the sender, as `on_message` names it.
                ("vilago", "walk_conv", "direct_conv(", 1),
                // The supersession watcher's hook (#1296, step 3), from the
                // sender's key, before the lane, as `on_message` names it.
                ("vilago", "before_the_push", "direct_conv(", 1),
                // A sign-in code replied in chat (#1989), from the sender's
                // key, before the lane, to record that a code came.
                ("vilago", "took_from_chat", "direct_conv(", 1),
                // A late 1:1 arrival, noted under the chat's own name (#832).
                ("vilago", "note_it_arrived", "direct_conv(", 1),
                ("vilago", "all_conversations", "direct_conv(", 1),
                // `direct_conv` itself.
                ("vilago", "direct_conv", "ConvId::direct(", 1),
            ])
        );
    }
}

/// **Lines are named and matched by the key they were signed with** (#655,
/// D6): every reader of the room's record names a line from another key
/// under Yuki's address by that address, marked, and never as Yuki; and a
/// sender's earlier lines are theirs by key.
#[cfg(test)]
mod lines_by_key {
    use crate::claude_code::history_for;
    use crate::cli::said_line;
    use crate::prompt::line_speaker;
    use crate::prompt::room_did;
    use crate::prompt::system_prompt;
    use crate::prompt::who_for;
    use crate::reading::exchange_partner;
    use crate::reading::reader_text;
    use crate::turn_types::Who;
    use crate::*;
    use vilago_core::event::{Actor, EventKind};

    const YUKIS: &str = "A0A0A0";
    const OTHER: &str = "C0C0C0";
    const J1S: &str = "D1D1D1";

    /// Yuki with his key and his agent j1 with its own, read the way a turn
    /// reads them.
    fn who() -> (Who, vilago_core::Instance) {
        let home = vilago_core::test_support::scratch("lines-by-key");
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.note_key(&yuki, YUKIS, "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        reg.set_instance_key(&vilago_core::InstanceKey::new("yuki", "j1"), J1S);
        let inst = reg.instances[0].clone();
        (
            who_for(&home, &inst, &reg, &Default::default(), None, None),
            inst,
        )
    }

    fn line(seq: u64, key: Option<&str>, address: &str, text: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at: seq,
            conv: ConvId("room".into()),
            actor: Actor::Person {
                address: address.into(),
                key: key.map(String::from),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text(text)],
                msg: None,
                via: None,
            },
        }
    }

    #[test]
    fn a_line_is_named_by_the_key_it_was_signed_with() {
        let (who, _) = who();
        assert_eq!(line_speaker("yuki@x", Some(YUKIS), &who), "Yuki");
        assert_eq!(
            line_speaker("yuki@x", Some(OTHER), &who),
            "yuki@x (not a known key)"
        );
        assert_eq!(
            line_speaker("yuki@x", None, &who),
            "Yuki",
            "a line from before lines kept a key, by its address"
        );
        let j1 = line_speaker("j1@x", Some(J1S), &who);
        assert!(
            j1.ends_with(" - j1") && !j1.contains("not a known key"),
            "an agent, by its own key (D7), its name and then its serial (#1299): {j1}"
        );
        assert_eq!(
            line_speaker("j1@x", Some(OTHER), &who),
            "j1@x (not a known key)",
            "another key under j1's address"
        );
    }

    /// The turn text, the reader, and a spawned turn's history: each names
    /// another key's line by its address, marked.
    #[test]
    fn every_reader_names_another_keys_line_by_its_address() {
        let (who, _) = who();
        let theirs = line(1, Some(OTHER), "yuki@x", "it is me, really");
        let marked = "yuki@x (not a known key)";

        let (name, _) = said_line(&who, &Default::default(), &theirs).expect("a line");
        assert_eq!(name, marked, "the turn text");

        let read = reader_text(
            std::slice::from_ref(&theirs),
            &who,
            "yuki@x",
            &Default::default(),
            "it is me, really",
        );
        assert!(read.contains(marked), "the reader: {read}");
        assert!(!read.contains("Yuki:"), "the reader: {read}");

        let history = history_for(&who, std::slice::from_ref(&theirs));
        assert!(
            history.iter().any(|x| x.speaker == marked),
            "a spawned turn's history: {history:?}"
        );
    }

    /// **A row raised by another key under Yuki's address is shown as that
    /// address, marked**, in what the room did.
    #[test]
    fn a_board_move_by_another_key_is_named_by_its_address() {
        let (who, _) = who();
        let raised = |key: &str| vilago_core::Event {
            kind: EventKind::Task {
                id: vilago_core::TaskId("t1".into()),
                act: vilago_core::TaskAct::Created {
                    follows: Vec::new(),
                    within: None,
                    approval: None,
                    title: None,
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer("notes.md".into()),
                    to: vilago_core::Party::Agent {
                        instance: InstanceKey::new("yuki", "j1"),
                    },
                    note: None,
                    after: Vec::new(),
                    for_whom: None,
                    asked: false,
                    opens: None,
                    choices: None,
                    due: None,
                    notes: None,
                    repeat: None,
                    repeats: None,
                    parent: None,
                    titled_by: None,
                    raised_from: None,
                    from_their_words: false,
                    tags: Vec::new(),
                },
            },
            ..line(1, Some(key), "yuki@x", "")
        };
        let theirs = room_did(&who, &[raised(OTHER)]).join("\n");
        assert!(theirs.contains("yuki@x (not a known key)"), "{theirs}");
        let his = room_did(&who, &[raised(YUKIS)]).join("\n");
        assert!(his.contains("Yuki"), "{his}");
        assert!(!his.contains("not a known key"), "{his}");
    }

    /// **A caller's lines on a call are theirs by key**: another key under the
    /// same address is not on this call.
    #[test]
    fn a_callers_lines_are_matched_by_their_key() {
        let j1 = InstanceKey::new("yuki", "j1");
        let evs = [
            line(1, Some(YUKIS), "yuki@x", "the real one"),
            line(2, Some(OTHER), "yuki@x", "the other key"),
        ];
        let t = crate::calls::transcript_with_times(
            &evs,
            &j1,
            "yuki@x",
            Some(YUKIS),
            "Yuki",
            vilago_core::Wall::Machine,
        );
        assert!(t.contains("the real one"), "{t}");
        assert!(!t.contains("the other key"), "{t}");
    }

    /// **An exchange is with a key, not an address**: another key under Yuki's
    /// address speaking is somebody else joining, which ends the exchange.
    #[test]
    fn another_key_under_the_address_ends_the_exchange() {
        let (who, _) = who();
        let tail = [
            line(1, Some(YUKIS), "yuki@x", "@j1 can you look"),
            line(2, Some(OTHER), "yuki@x", "and also this"),
        ];
        assert_eq!(
            exchange_partner(&tail, "yuki@x", Some(YUKIS), &who.humans),
            None
        );
        assert_eq!(
            exchange_partner(&tail[..1], "yuki@x", Some(YUKIS), &who.humans),
            Some(vilago_core::AgentId("j1".into())),
            "Yuki alone named j1"
        );
    }

    /// **The system prompt says the person is known by their key**, and what a
    /// marked line is, beside the addresses it names as theirs.
    #[test]
    fn the_system_prompt_says_a_person_is_known_by_their_key() {
        let (who, _) = who();
        let p = system_prompt(&who);
        assert!(p.contains("The harness knows Yuki by their key"), "{p}");
        assert!(
            p.contains("\"(not a known key)\" was signed by somebody else"),
            "{p}"
        );
        assert!(
            p.contains("resolved from the key the message was signed with"),
            "{p}"
        );
    }
}

/// **Tests run with production's stack** (`.cargo/config.toml`): cargo hands
/// test processes `RUST_MIN_STACK`, sized to the runtime's workers. Without
/// this pin the setting could stop applying and nothing would say so until a
/// deep walk overflowed again.
#[test]
fn tests_run_with_the_stack_production_workers_have() {
    assert_eq!(
        std::env::var("RUST_MIN_STACK")
            .ok()
            .and_then(|v| v.parse::<usize>().ok()),
        Some(crate::WORKER_STACK)
    );
}
