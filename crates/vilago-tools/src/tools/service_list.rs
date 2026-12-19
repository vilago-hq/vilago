//! **`sign_service_list`** (#2074 PR 3;
//! `docs/designs/2026-11-28-signing-the-service-list.md`, section 2): a
//! service list in the agent's own folder, signed with the install's key on
//! its operator's yes. Only the operator's own agent, in its one-to-one
//! with them, on their own turn; never an envoy.
//!
//! The tool reads the file, through the same resolver as `send_for_review`
//! and with no link on the way, and hands its bytes to the harness
//! ([`crate::SignListRun`]), which checks it, asks on a card, and signs.

use crate::{refused, Authority, ListToSign, Tool, ToolCtx};
use anyhow::{Context as _, Result};
use serde_json::{json, Value};

pub(crate) fn sign_service_list_tool() -> Tool {
    Tool {
        name: "sign_service_list",
        description: "Sign vilago's service list with this install's signing key, after your \
             person says yes: only in your one-to-one with them, only if they run this \
             install, and only a newer list that's no looser than the live one. Give the \
             list's file (`v1.json`, as `vilago catalog export` writes it), in your workspace \
             or, with `shared`, this room's folder. The harness checks it -- a list this \
             build reads, at exactly the next serial, no looser than any list it knows -- \
             and asks your person on a card with what it changes; on their yes it writes \
             the signature beside the file, as `<file>.sshsig` (an OpenSSH signature). You \
             never see the key.",
        authority: Authority::OperatorOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The list's file, relative to the same root you wrote it to."},
                "shared": {"type": "boolean", "description": "True if the file is in THIS ROOM'S folder, false or omitted if it is in your own workspace."},
                "share": {"type": "boolean", "description": "True if the file is in your person's share folder."}
            },
            "required": ["path"]
        }),
        handler: handle,
    }
}

fn handle(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let person = ctx.person_name(&ctx.instance.human);
    // **Only here** (the plan's section 2): its operator's own one-to-one
    // with this agent, which `OperatorOnly` alone doesn't say, and never an
    // envoy's.
    if ctx.envoy() {
        return Err(refused(
            "An envoy doesn't sign the service list. Nothing was signed.",
        ));
    }
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Err(refused(format!(
            "The service list is signed in my one-to-one with {person}, where they say yes: ask \
             me there. Nothing was signed."
        )));
    }
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if rel.is_empty() {
        return Err(refused("Give `path`: the list's file. Nothing was signed."));
    }
    let (root, at) = crate::root_rel(ctx, args, rel)?;
    // Opened with no link on the way (#574), and at most a list's worth.
    let mut file = vilago_core::atomic::open_regular_beneath(&root, &at).map_err(|e| {
        refused(format!(
            "There is no {rel} to sign ({e}). Write it first, and check `shared` names the \
             place you wrote it. Nothing was signed."
        ))
    })?;
    let max = vilago_core::ponto::published::LIST_MAX;
    if file.metadata()?.len() as usize > max {
        return Err(refused(format!(
            "{rel} is more than a service list may be ({max} bytes). Nothing was signed."
        )));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut file, max as u64 + 1),
        &mut bytes,
    )
    .with_context(|| format!("reading {rel}"))?;
    if bytes.len() > max {
        return Err(refused(format!(
            "{rel} is more than a service list may be ({max} bytes). Nothing was signed."
        )));
    }
    let name = at
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.to_string());
    let Some(run) = ctx.sign_list.clone() else {
        return Ok("The list can't be signed from here: there is no harness to ask.".to_string());
    };
    run(
        ctx,
        &ListToSign {
            root,
            rel: at,
            name,
            bytes,
        },
    )
}
