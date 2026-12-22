//! Making an image (`generate_image`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use std::path::Path;

use anyhow::bail;
use serde_json::{json, Value};

use crate::{root_rel, under, Authority, Tool, ToolCtx, IMAGES_PER_TURN};

// **Modification is generation with the picture in the
// prompt.** These models have no edit endpoint: the existing
// image rides in the same message as the instruction. So one
// tool covers "draw me a cat" and "put him in this jacket",
// and splitting them would be two names for one request.
//
// **In the registry, so every provider has it.** Below the
// transport split, a routed agent reaches it through `Surface`
// and a spawned one over MCP -- both land in `Registry::call`.
// Built into an adapter it would exist for whoever that adapter
// serves and silently not exist for anybody else.
/// **Where a turn's pictures are written, and what it is told**: the
/// workspace, or the room's folder on a turn that may not write the
/// workspace (#1168) -- one its person didn't ask for, or one in a group
/// with a visitor.
fn where_pictures_go(ctx: &ToolCtx) -> (&Path, &'static str) {
    if ctx.writes_workspace() {
        (
            ctx.workspace.as_path(),
            "your workspace. Send them with send_file.",
        )
    } else {
        (
            ctx.room.as_path(),
            "this room's folder. Send them with send_file and `shared: true`.",
        )
    }
}

pub(crate) fn generate_image_tool() -> Tool {
    Tool {
        name: "generate_image",
        description: "Make or CHANGE an image with an image model, from a prompt and \
             optionally reference pictures. With no references it draws what you \
             describe. With references it works FROM them -- a photo of a person \
             plus a jacket to see them wearing it, a logo to make variants of, a \
             screenshot to redraw. Changing a picture and making one are the same \
             call here; there is no separate edit tool. Not for an icon: a group's \
             icon, or your own, is a colour and a pattern set with `change_icon`, \
             and a picture can't become one.\n\n\
             Reference pictures are paths you can already read: something a person \
             sent that you saved, or a file in your workspace. The result is \
             written to your workspace and the tool tells you the names -- it does \
             NOT put anything in the chat. Use `send_file` for that, which is a \
             second step and a deliberate one.\n\n\
             Each variant is a separate paid generation, so ask for what the \
             request actually needs. If the model declines, the result says so in \
             its own words: tell the person what it said and let them decide. Do \
             not reword the prompt to get around a refusal.",
        // Anyone. It writes into the agent's own workspace and puts
        // nothing in the chat -- `send_file` is the step that
        // discloses, and it has its own rule.
        authority: Authority::Anyone,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "What to make, or what to change about the reference pictures."},
                "images": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Reference pictures to work from, as paths you can read. Omit to draw from nothing."
                },
                "shared": {"type": "boolean", "description": "True if those paths are in THIS ROOM'S folder rather than your own workspace."},
                "share": {"type": "boolean", "description": "True if those paths are in your person's share folder."},
                "variants": {"type": "integer", "minimum": 1, "description": "How many to make, 1 to 4. Each one is a separate paid generation. Defaults to 1."}
            },
            "required": ["prompt"]
        }),
        handler: |ctx, args| {
            let prompt = args
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .ok_or_else(|| crate::refused("say what to make or what to change"))?;
            let Some(client) = ctx.images.as_ref() else {
                // **The harness's words first, when it has any**
                // (#504): "add OpenRouter" was said to a person
                // whose install already runs on it.
                if let Some(why) = &ctx.images_off {
                    bail!("{why}");
                }
                // **Configured-off is an answer, not a missing
                // tool.** It names the file to edit, because the
                // agent cannot do that itself and the person
                // reading its reply is the one who can.
                bail!(
                    "no image model is configured on this install, so I cannot \
                     make pictures. My person can add OpenRouter or OpenAI from \
                     chat -- I ask for its card with `add_provider` -- and either \
                     key makes pictures too. Or somebody with access to the box \
                     can add an `[images]` block to config.toml."
                );
            };

            let mut inputs = Vec::new();
            for (i, rel) in args
                .get("images")
                .and_then(Value::as_array)
                .map(|a| a.as_slice())
                .unwrap_or(&[])
                .iter()
                .filter_map(Value::as_str)
                .enumerate()
            {
                // The same boundary every file tool uses. Not a
                // second answer to "may this agent read that path".
                let (root, at) = root_rel(ctx, args, rel)?;
                let bytes = vilago_core::atomic::read_beneath(&root, &at).map_err(|e| {
                    crate::refused(format!("cannot read reference {} ({rel}): {e}", i + 1))
                })?;
                let mime = vilago_core::imagegen::detect_mime(&bytes)
                    .map_err(|e| crate::refused(format!("reference {} ({rel}): {e}", i + 1)))?;
                inputs.push(vilago_core::imagegen::InputImage { mime, bytes });
            }

            let variants = args.get("variants").and_then(Value::as_u64).unwrap_or(1) as u32;

            // **The turn's ceiling, claimed before spending.**
            // Reserved up front rather than counted afterwards: two
            // calls in one turn must not both see room for four.
            use std::sync::atomic::Ordering;
            let want = variants.max(1);
            let already = ctx.images_made.fetch_add(want, Ordering::Relaxed);
            if already + want > IMAGES_PER_TURN {
                ctx.images_made.fetch_sub(want, Ordering::Relaxed);
                return Err(crate::refused(format!(
                    "this turn has already asked for {already} image(s), and \
                     {IMAGES_PER_TURN} is the most it may pay for. Ask again in \
                     another turn if more are wanted."
                )));
            }

            let (made, err) = client.generate(prompt, &inputs, variants);

            // **Written before anything is said about them.** A
            // partial failure must still leave the good pictures on
            // disk, or the honest half of the answer is thrown away
            // to keep the result tidy.
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let mut written = Vec::new();
            let mut write_errs = Vec::new();
            let (root, place) = where_pictures_go(ctx);
            for (n, img) in made.images.iter().enumerate() {
                let name = format!(
                    "image-{stamp}-{}{}",
                    n + 1,
                    vilago_core::imagegen::ext_for(&img.mime)
                );
                // **A failed write must not discard the ones that
                // worked.** The first cut used `?` here, which
                // threw away `written` entirely and contradicted
                // the comment above it. Caught in review.
                match under(root, &name).and_then(|_| {
                    Ok(vilago_core::atomic::write_beneath(
                        root,
                        Path::new(&name),
                        &img.bytes,
                    )?)
                }) {
                    Ok(()) => written.push(name),
                    Err(e) => write_errs.push(format!("{name}: {e:#}")),
                }
            }

            // **Nothing made and nothing refused is a FAILURE, not
            // an answer.** The first cut returned `Ok` with the
            // words "No image was made", leaving a dead endpoint or
            // a bad key indistinguishable from a normal result
            // except by the model reading English. Caught in
            // review. A refusal IS an answer and stays `Ok`.
            if written.is_empty() && made.refusals.is_empty() {
                let mut why = err
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "the image model returned nothing".into());
                if !write_errs.is_empty() {
                    why.push_str(&format!("; could not write: {}", write_errs.join("; ")));
                }
                bail!("no image was made: {why}");
            }

            let mut out = String::new();
            if written.is_empty() {
                out.push_str("No image was written.");
            } else {
                out.push_str(&format!("Wrote {} to {place}", written.join(", ")));
            }
            for r in &made.refusals {
                // The model's own words, marked as the model's.
                out.push_str(&format!("\nThe image model declined: {r}"));
            }
            if let Some(e) = err {
                out.push_str(&format!("\nSome generations failed: {e:#}"));
            }
            if !write_errs.is_empty() {
                out.push_str(&format!(
                    "\nSome images could not be written: {}",
                    write_errs.join("; ")
                ));
            }
            if made.cost_usd > 0.0 {
                out.push_str(&format!(
                    "\n({} request(s), ${:.4})",
                    made.requests, made.cost_usd
                ));
            }
            Ok(out)
        },
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use super::where_pictures_go;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// **An icon is not a picture to make** (#2191): the tool says so in its
    /// first paragraph, and names the tool that sets one.
    #[test]
    fn the_description_sends_an_icon_to_change_icon() {
        let d = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "generate_image")
            .unwrap()
            .description;
        let first = d.split("\n\n").next().unwrap();
        assert!(
            first.ends_with(
                "Not for an icon: a group's icon, or your own, is a colour and a pattern set \
                 with `change_icon`, and a picture can't become one."
            ),
            "{first}"
        );
    }

    /// **A generation that produced nothing is an ERROR, not a cheerful
    /// sentence.** The first cut returned `Ok("No image was made.")`, so a
    /// dead endpoint and a normal result differed only in English the model
    /// had to parse. Caught in review.
    ///
    /// Port 1 on loopback refuses immediately, so this is fast and local.
    #[test]
    fn a_generation_that_produced_nothing_fails_the_call() {
        let mut c = ctx(Requester::Owner);
        c.images = Some(vilago_core::imagegen::Client::new(
            "http://127.0.0.1:1",
            "no-key",
            None,
        ));
        let out = Registry::standard().call(&c, "generate_image", &json!({"prompt": "a cat"}));
        match &out {
            Outcome::Failed { reason } => {
                assert!(reason.contains("no image was made"), "{reason}")
            }
            other => panic!("a dead endpoint must not read as success: {other:?}"),
        }
    }

    /// **The turn's ceiling holds across calls, not just within one.** Without
    /// it the only bound was per call, so TOOL_BUDGET of 50 times MAX_VARIANTS
    /// of 4 is 200 paid generations from one message. Caught in review.
    ///
    /// The counter is reserved before spending, so a failed generation still
    /// consumes -- that is the point: a caller cannot retry its way past the
    /// bound.
    #[test]
    fn one_turn_cannot_ask_for_more_images_than_its_ceiling() {
        let mut c = ctx(Requester::Owner);
        c.images = Some(vilago_core::imagegen::Client::new(
            "http://127.0.0.1:1",
            "no-key",
            None,
        ));
        let r = Registry::standard();
        // Exhaust the turn's ceiling in four-variant calls, whatever it is set
        // to -- so changing the constant does not silently stop testing it.
        for _ in 0..(IMAGES_PER_TURN / 4) {
            let _ = r.call(&c, "generate_image", &json!({"prompt": "x", "variants": 4}));
        }
        let out = r.call(&c, "generate_image", &json!({"prompt": "x"}));
        // Refused, not failed (#1217): the ceiling is a rule saying no.
        match &out {
            Outcome::Refused { reason } => assert!(
                reason.contains("the most it may pay for"),
                "the turn's ceiling must be the reason: {reason}"
            ),
            other => panic!("expected the turn ceiling to refuse: {other:?}"),
        }
    }

    /// **Pictures go to the room's folder on a turn its person didn't ask
    /// for** (#1168): the workspace is read-only to it. Its person's turn
    /// writes them in the workspace.
    #[test]
    fn a_turn_for_another_makes_its_pictures_in_the_room() {
        let yukis = ctx(Requester::Owner);
        let (at, told) = where_pictures_go(&yukis);
        assert_eq!(at, yukis.workspace.as_path());
        assert!(told.starts_with("your workspace"), "{told}");
        let bobs = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let (at, told) = where_pictures_go(&bobs);
        assert_eq!(at, bobs.room.as_path());
        assert!(told.contains("`shared: true`"), "{told}");
    }

    /// **Every provider gets this tool, and that is what the registry is
    /// for.** `Registry::call` is below the transport split, so a routed agent
    /// reaches it through `Surface` and a spawned one over MCP. If this tool
    /// had been built into an adapter it would exist for whoever that adapter
    /// serves and silently not exist for anybody else.
    #[test]
    fn making_pictures_is_a_registry_tool_so_no_provider_is_left_out() {
        let names = Registry::standard().names();
        assert!(
            names.contains(&"generate_image"),
            "it must be in the shared registry, not an adapter: {names:?}"
        );
    }

    /// **Unconfigured is an answer, not a missing tool.** A tool that vanished
    /// when `[images]` was absent would teach an agent it does not exist, and
    /// it would stop offering to make pictures at all. The refusal names the
    /// file, because the agent cannot edit it and the person reading its reply
    /// is the one who can.
    #[test]
    fn with_no_image_model_configured_the_tool_says_so_rather_than_disappearing() {
        let c = ctx(Requester::Owner);
        assert!(c.images.is_none(), "this fixture configures none");
        let out = Registry::standard().call(&c, "generate_image", &json!({"prompt": "a cat"}));
        match &out {
            Outcome::Failed { reason } => {
                assert!(
                    reason.contains("config.toml"),
                    "say where to fix it: {reason}"
                );
                assert!(reason.contains("[images]"), "name the section: {reason}");
            }
            other => panic!("expected a readable refusal, got {other:?}"),
        }
    }

    /// **The harness's words win when it has them** (#504): with
    /// `images_off` set, the refusal is that text, not the general one that
    /// tells a person to add OpenRouter.
    #[test]
    fn with_no_image_model_the_harnesss_reason_is_what_the_tool_says() {
        let mut c = ctx(Requester::Owner);
        c.images_off = Some("pictures are off here because of X".into());
        let out = Registry::standard().call(&c, "generate_image", &json!({"prompt": "a cat"}));
        match &out {
            Outcome::Failed { reason } => {
                assert!(
                    reason.contains("pictures are off here because of X"),
                    "{reason}"
                );
                assert!(!reason.contains("add OpenRouter"), "{reason}");
            }
            other => panic!("expected a readable refusal, got {other:?}"),
        }
    }

    /// An empty prompt is caught before anything is paid for, and says what to
    /// do rather than what went wrong.
    #[test]
    fn a_picture_with_nothing_asked_for_is_refused() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "generate_image", &json!({"prompt": "   "}));
        // Refused, not failed: it's the call's own argument (#1227's review).
        match &out {
            Outcome::Refused { reason } => {
                assert!(reason.contains("say what to make"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }

    /// **A reference outside the workspace is refused by the same boundary
    /// every file tool uses**, not by a second rule that could drift from it.
    #[test]
    fn a_reference_picture_outside_the_workspace_is_refused() {
        // A model configured, so the call reaches the boundary: without one it
        // stopped at "no image model is configured", which this used to pass on.
        let mut c = ctx(Requester::Owner);
        c.images = Some(vilago_core::imagegen::Client::new(
            "http://127.0.0.1:1",
            "no-key",
            None,
        ));
        let out = Registry::standard().call(
            &c,
            "generate_image",
            &json!({"prompt": "x", "images": ["../../etc/passwd"]}),
        );
        assert!(
            matches!(&out, Outcome::Refused { reason } if reason.contains("climbs out of your workspace")),
            "the file boundary must refuse it: {out:?}"
        );
    }
}
