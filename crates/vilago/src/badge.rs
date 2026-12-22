//! **An agent's avatar** (#633): a disc in its model's colour, a pattern that
//! tells agents of one colour apart, and a ring that fills with its effort.
//! See `docs/designs/2026-09-30-agent-icons.md`.
//!
//! Ported from n-way's `internal/badge` (`badge.go` and the OKLCH half of
//! `colour.go`, at 689e780), which draws it with nothing but arithmetic on
//! each pixel's position: every pattern is one test on (x, y), so there is no
//! path filling and nothing to take a rendering dependency for. Edges are
//! smoothed by averaging 3×3 samples per pixel. The tests pin the port to
//! values printed by n-way's own Go code, not to a reading of it.
//!
//! There is no letter on it. n-way measured that "79% of the curated pool
//! failed legibility at badge size", and three of its four tier colours look
//! alike to a deuteranope -- which is why the pattern is not decoration.

use crate::config;
use crate::dc::Accounts;
use crate::dc::ChatId;
use crate::dc::Config;
use crate::dc::Context;
use crate::once::say_once;
use crate::rooms::reach_conv;
use crate::state::instance_dir;
use crate::state::State;
use crate::turn_spawned::write_in_agent_dir;
use anyhow::Context as _;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_home::here::Here;
// The colours and patterns live in `vilago_core::badge` (#643). Re-exported
// here so `crate::badge::Rgb` and the rest keep working; #636 builds on them.
#[allow(unused_imports)]
pub(crate) use vilago_core::badge::{
    assign, chosen_pair, colour_for, effort_ring, group_look, least_used, space, tier_of, Family,
    GroupColour, Neutral, Pair, Pattern, Rgb, Source, Warm, HEATHER, OCHRE, SAGE, STONE,
    TERRACOTTA,
};

/// The image's edge, in pixels. It must stay at or under dc-core's
/// `BALANCED_AVATAR_SIZE` (512): past it, or past 60,000 bytes, dc-core
/// re-encodes the avatar and drops its transparency (n-way's
/// `recode_test.go`). The tests check both.
pub(crate) const SIZE: u32 = 256;
const _: () = assert!(SIZE <= 256, "dc-core's Worse avatar limit is 256 px");

/// Samples per pixel along each axis.
const SS: u32 = 3;

/// The disc's radius, the ring's centre radius, and the ring's width. The ring
/// is always drawn, empty at effort 0, so every agent's avatar has one
/// outline (n-way #630).
const DISC_R: f64 = 104.0;
const RING_R: f64 = 118.0;
const RING_W: f64 = 17.0;

/// Everything the image depends on. The same spec gives the same bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spec {
    pub(crate) pair: Pair,
    pub(crate) pattern: Pattern,
    /// 0 to 5: the ring is filled for `effort/5` of a turn.
    pub(crate) effort: u8,
}

/// Whether (x, y), in 0..256 with the badge's centre at 128, is drawn in the
/// partner colour. n-way's `inPattern`.
fn in_pattern(f: Family, n: u8, x: f64, y: f64) -> bool {
    let size = f64::from(SIZE);
    let half = size / 2.0;
    let n = f64::from(n.max(2));
    // From 12 o'clock, clockwise, in 0..2π.
    let angle = || {
        let a = (y - half).atan2(x - half) + std::f64::consts::FRAC_PI_2;
        if a < 0.0 {
            a + std::f64::consts::TAU
        } else {
            a
        }
    };
    let odd = |v: f64| (v.floor() as i64).rem_euclid(2) == 1;
    match f {
        Family::Checker => {
            let s = size / n;
            ((x / s).floor() as i64 + (y / s).floor() as i64).rem_euclid(2) == 1
        }
        Family::Dots => {
            let s = size / n;
            let (cx, cy) = (((x / s).floor() + 0.5) * s, ((y / s).floor() + 0.5) * s);
            (x - cx).hypot(y - cy) < s * 0.32
        }
        Family::VStripes => odd(x / (size / n)),
        Family::HStripes => odd(y / (size / n)),
        Family::Diagonal => {
            // Rotated 45° about the centre, then vertical stripes.
            let k = std::f64::consts::FRAC_1_SQRT_2;
            let u = (x - half) * k - (y - half) * k + half;
            odd((u + size) / (size * std::f64::consts::SQRT_2 / n))
        }
        Family::Pie => odd(angle() / std::f64::consts::TAU * n),
        Family::Rings => odd((x - half).hypot(y - half) / (half / n)),
        Family::Spokes => (angle() / std::f64::consts::TAU * n).fract() < 0.30,
    }
}

/// **The badge as a PNG.** n-way's `Render`: the disc, its edge, the
/// pattern, and the ring, each pixel the mean of 3×3 samples.
///
/// **The samples are summed with premultiplied alpha** and the colour is
/// divided by alpha when the pixel is written. n-way's Go `color.RGBA` is
/// premultiplied and `image::Rgba` is not, so summing straight colours would
/// darken the ring's 28% track and every smoothed edge.
pub(crate) fn render(spec: &Spec) -> Vec<u8> {
    encode_png(&disc(spec))
}

pub(crate) fn disc(spec: &Spec) -> image::RgbaImage {
    let Spec {
        pair,
        pattern,
        effort,
    } = *spec;
    let half = f64::from(SIZE) / 2.0;
    let arc_end = std::f64::consts::TAU * f64::from(effort.min(5)) / 5.0;
    let solid = [
        f64::from(pair.solid.0),
        f64::from(pair.solid.1),
        f64::from(pair.solid.2),
    ];
    let partner = [
        f64::from(pair.partner.0),
        f64::from(pair.partner.1),
        f64::from(pair.partner.2),
    ];
    const INK: [f64; 3] = [11.0, 15.0, 23.0];
    let mut img = image::RgbaImage::new(SIZE, SIZE);
    let n = f64::from(SS * SS);
    for py in 0..SIZE {
        for px in 0..SIZE {
            // Premultiplied red, green, blue, and alpha, in 0..255.
            let mut acc = [0.0f64; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = f64::from(px) + (f64::from(sx) + 0.5) / f64::from(SS);
                    let y = f64::from(py) + (f64::from(sy) + 0.5) / f64::from(SS);
                    let (dx, dy) = (x - half, y - half);
                    let r = dx.hypot(dy);
                    let (rgb, alpha) = if r <= DISC_R {
                        let mut c = if in_pattern(pattern.family, pattern.count, x, y) {
                            partner
                        } else {
                            solid
                        };
                        // The edge, drawn as ink over the fill.
                        if r > DISC_R - 1.5 {
                            for (ch, ink) in c.iter_mut().zip(INK) {
                                *ch = *ch * 0.88 + ink * 0.12;
                            }
                        }
                        (c, 1.0)
                    } else if (RING_R - RING_W / 2.0..=RING_R + RING_W / 2.0).contains(&r) {
                        let mut a = dy.atan2(dx) + std::f64::consts::FRAC_PI_2;
                        if a < 0.0 {
                            a += std::f64::consts::TAU;
                        }
                        // The filled arc, and the rest of the ring at 28%.
                        (solid, if a <= arc_end { 1.0 } else { 0.28 })
                    } else {
                        continue;
                    };
                    for (sum, ch) in acc.iter_mut().zip(rgb) {
                        *sum += ch * alpha;
                    }
                    acc[3] += 255.0 * alpha;
                }
            }
            let a = acc[3] / n;
            let pixel = if a < 0.5 {
                image::Rgba([0, 0, 0, 0])
            } else {
                let straight = |v: f64| ((v / n) * 255.0 / a).round().clamp(0.0, 255.0) as u8;
                image::Rgba([
                    straight(acc[0]),
                    straight(acc[1]),
                    straight(acc[2]),
                    a.round().clamp(0.0, 255.0) as u8,
                ])
            };
            img.put_pixel(px, py, pixel);
        }
    }
    img
}

/// **A group's icon as a PNG** (#643): n-way's `RenderGroup`. The same
/// patterns in the same 3×3-sampled 256 px image, drawn in a regular hexagon
/// with flat sides left and right -- six half-plane tests, edge normals at
/// `k·60°`, apothem `128·cos 30°`, so its corners touch the radius-128
/// circle -- transparent outside it. No edge line and no ring: a group is the container, and
/// sits behind the agents in it. Delta Chat desktop crops avatars to a
/// circle; the hexagon keeps 83% of it (n-way group.go:9-13).
pub(crate) fn render_group(pair: Pair, pattern: Pattern) -> Vec<u8> {
    let half = f64::from(SIZE) / 2.0;
    let apothem = half * (std::f64::consts::PI / 6.0).cos();
    let normals: Vec<(f64, f64)> = (0..6)
        .map(|k| {
            let a = std::f64::consts::PI * f64::from(k) / 3.0;
            (a.cos(), a.sin())
        })
        .collect();
    let rgb = |c: Rgb| [f64::from(c.0), f64::from(c.1), f64::from(c.2)];
    let (solid, partner) = (rgb(pair.solid), rgb(pair.partner));
    let mut img = image::RgbaImage::new(SIZE, SIZE);
    let n = f64::from(SS * SS);
    for py in 0..SIZE {
        for px in 0..SIZE {
            // Every colour here is opaque, so the sums are already
            // premultiplied and the division below undoes only the coverage.
            let mut acc = [0.0f64; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = f64::from(px) + (f64::from(sx) + 0.5) / f64::from(SS);
                    let y = f64::from(py) + (f64::from(sy) + 0.5) / f64::from(SS);
                    let (dx, dy) = (x - half, y - half);
                    // Only the hexagon: its corners touch the radius-128 circle,
                    // so n-way's test against that circle never changes a
                    // pixel here (it matters only for its opaque ground, off).
                    if normals.iter().any(|(nx, ny)| dx * nx + dy * ny > apothem) {
                        continue;
                    }
                    let c = if in_pattern(pattern.family, pattern.count, x, y) {
                        partner
                    } else {
                        solid
                    };
                    for (sum, ch) in acc.iter_mut().zip(c) {
                        *sum += ch;
                    }
                    acc[3] += 255.0;
                }
            }
            let a = acc[3] / n;
            let pixel = if a < 0.5 {
                image::Rgba([0, 0, 0, 0])
            } else {
                let straight = |v: f64| ((v / n) * 255.0 / a).round().clamp(0.0, 255.0) as u8;
                image::Rgba([
                    straight(acc[0]),
                    straight(acc[1]),
                    straight(acc[2]),
                    a.round().clamp(0.0, 255.0) as u8,
                ])
            };
            img.put_pixel(px, py, pixel);
        }
    }
    encode_png(&img)
}

/// The image as a PNG, at `Best` compression: it must stay under dc-core's
/// avatar limits, past which it is re-encoded without its transparency.
fn encode_png(img: &image::RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new_with_quality(
            &mut out,
            image::codecs::png::CompressionType::Best,
            image::codecs::png::FilterType::Adaptive,
        ),
        img.as_raw(),
        SIZE,
        SIZE,
        image::ExtendedColorType::Rgba8,
    )
    .expect("a PNG of a fixed size into memory");
    out
}

// ---- A group's icon (#643; painted by #644 and #645) ----

/// Where a group's colour came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Picked {
    /// The least-used hue when it was painted.
    Auto,
    /// What someone asked for.
    Chosen,
}

/// **What a group's icon was last painted from**, by grpid, in
/// `<home>/group-icons.json`. The colour is always kept, so a repaint keeps
/// it -- by name, one of the 14, since #1868; a record from before holds a
/// hue or a grey, read as the nearest of the 14 -- and the pattern only when
/// someone chose one, `group_look`'s otherwise. `png` is the SHA-256 of the
/// image set: n-way's rule for telling a person's own image from ours,
/// which the one repaint in the 14 uses (`repaint_groups_once`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupIcon {
    pub(crate) colour: GroupColour,
    pub(crate) source: Picked,
    #[serde(default)]
    pub(crate) pattern: Option<Pattern>,
    pub(crate) png: String,
}

pub(crate) fn group_icons(
    home: &Path,
) -> vilago_core::json::Store<std::collections::BTreeMap<String, GroupIcon>> {
    vilago_core::json::Store::new(home.join("group-icons.json"))
}

/// **The colour a group gets when nobody chose one**: the least-used of the
/// 14 among the other groups' records (#1868), starting at the one its grpid
/// prefers. An old record's hue counts as its nearest of the 14, an old grey
/// as Stone. n-way's rule: its hash alone put 9 of 12 rooms on two hues.
pub(crate) fn auto_colour(
    all: &std::collections::BTreeMap<String, GroupIcon>,
    grpid: &str,
) -> GroupColour {
    let mut counts = [0usize; 14];
    for (_, r) in all.iter().filter(|(id, _)| id.as_str() != grpid) {
        counts[r.colour.warm().index()] += 1;
    }
    GroupColour::Palette(Warm::ALL[least_used(counts, group_look(grpid).0)])
}

/// The colour to paint a group in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaintColour {
    /// What its record has; the automatic one if it has none.
    Keep,
    /// The least-used hue now.
    Auto,
    Chosen(GroupColour),
}

/// **Paint a group's icon, from `ctx`'s account**, which must be in the
/// group. Returns whether dc-core was asked to set it.
///
/// On a group nothing has been said in yet, dc-core sends nothing: the image
/// goes with the first message (`chat.rs:1803-1810`, 322dd11). On one in use
/// it sends every member a "group image changed" message -- whatever the
/// image, since it compares nothing -- so an image identical to the one there
/// is not set (n-way `groupicons.go:322-327`).
pub(crate) async fn paint_group(
    home: &Path,
    ctx: &Context,
    chat: ChatId,
    grpid: &str,
    colour: PaintColour,
    pattern: Option<Pattern>,
) -> Result<bool> {
    let all = group_icons(home).load();
    let had = all.get(grpid);
    let (colour, source) = match (colour, had) {
        (PaintColour::Chosen(c), _) => (c, Picked::Chosen),
        (PaintColour::Keep, Some(r)) => (r.colour, r.source),
        (PaintColour::Keep | PaintColour::Auto, _) => (auto_colour(&all, grpid), Picked::Auto),
    };
    // By name from now on (#1868): an old record's hue or grey is kept as
    // the colour it's drawn in.
    let colour = GroupColour::Palette(colour.warm());
    let chosen = pattern.or_else(|| had.and_then(|r| r.pattern));
    let shown = chosen.unwrap_or_else(|| group_look(grpid).1);
    let png = tokio::task::spawn_blocking(move || render_group(colour.pair(), shown))
        .await
        .context("drawing the group's icon")?;
    let there = crate::dc::chat(ctx, chat)
        .await?
        .get_profile_image(ctx)
        .await?;
    let same = there
        .and_then(|p| std::fs::read(p).ok())
        .is_some_and(|b| b == png);
    if !same {
        let dir = home.join("groups").join(ConvId(grpid.into()).slug());
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = write_in_agent_dir(&dir, "icon.png", &png)?;
        crate::dc::set_chat_image(ctx, chat, &path.to_string_lossy())
            .await
            .context("setting the group's image")?;
    }
    let png_hash = {
        use sha2::Digest as _;
        sha2::Sha256::digest(&png)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    group_icons(home).update(|all| {
        all.insert(
            grpid.to_string(),
            GroupIcon {
                colour,
                source,
                pattern: chosen,
                png: png_hash,
            },
        );
    })?;
    Ok(!same)
}

// ---- The groups' one repaint in the 14 warm colours (#1868) ----

/// **Which groups the one repaint in the 14 has handled**, by grpid, in
/// `<home>/group-icons-warm.json`: repainted, already in the 14, or left
/// alone as a person's own image. The install's state, not memory, so a
/// restart never repaints a group again; a group no account of ours could
/// reach is not in it, and is tried at the next sweep.
fn repainted(home: &Path) -> vilago_core::json::Store<std::collections::BTreeSet<String>> {
    vilago_core::json::Store::new(home.join("group-icons-warm.json"))
}

/// **Every group's icon, repainted once in the 14 warm colours** (#1868;
/// Yuki, 22 Nov 2026: "existing groups and agents should all get their icons
/// updated"). At the first board sweep, ten minutes after boot -- the
/// accounts have fetched by then, so a picture someone set during the deploy
/// is seen as theirs (j2's review) -- over `group-icons.json`: each group
/// whose image is still ours -- the chat's image is the one recorded (`png`) -- is painted
/// again, keeping its pattern and its colour, read as the nearest of the 14
/// (`GroupColour::warm`). One whose image someone set by hand is left alone.
/// Each repaint puts one "group image changed" line in the group, once.
/// Agents need no pass of their own: `reconcile` redraws an avatar whose
/// colours changed. Returns how many it repainted; a failure is said and
/// never fails boot.
pub(crate) async fn repaint_groups_once(at: Here<'_>) -> usize {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let done = repainted(home).load();
    let all = group_icons(home).load();
    let mut painted = 0;
    for (grpid, rec) in all.iter().filter(|(g, _)| !done.contains(*g)) {
        match repaint_one(home, st, accounts, grpid, rec).await {
            Ok(Some(set)) => {
                painted += usize::from(set);
                if let Err(e) = repainted(home).update(|d| {
                    d.insert(grpid.clone());
                }) {
                    say_once(
                        home,
                        format!("vilago: group {grpid}'s repaint was not recorded: {e:#}"),
                    );
                }
            }
            Ok(None) => {}
            Err(e) => say_once(
                home,
                format!("vilago: group {grpid} was not repainted: {e:#}"),
            ),
        }
    }
    painted
}

/// One group's repaint, from the first account of ours still in it:
/// `Some(true)` repainted, `Some(false)` left as it is (already in the 14,
/// or a person's own image), `None` when no account of ours is in it.
async fn repaint_one(
    home: &Path,
    st: &State,
    accounts: &vilago_home::accounts::AccountMap,
    grpid: &str,
    rec: &GroupIcon,
) -> Result<Option<bool>> {
    for inst in &st.registry.instances {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        let Some(chat) = crate::rooms::find_by_grpid(ctx, grpid).await? else {
            continue;
        };
        if !crate::dc::is_in_chat(ctx, chat, crate::dc::ContactId::SELF).await? {
            continue;
        }
        // **Still ours**: the image there is the one we set. n-way's rule,
        // what the record's `png` is kept for.
        let there = crate::dc::chat(ctx, chat)
            .await?
            .get_profile_image(ctx)
            .await?;
        let ours = there
            .and_then(|p| std::fs::read(p).ok())
            .is_some_and(|b| sha256_hex(&b) == rec.png);
        if !ours {
            println!("vilago: group {grpid} keeps the image someone set in it");
            return Ok(Some(false));
        }
        let set = paint_group(home, ctx, chat, grpid, PaintColour::Keep, None).await?;
        if set {
            println!(
                "vilago: group {grpid} is repainted in {}",
                rec.colour.warm().name()
            );
        }
        return Ok(Some(set));
    }
    Ok(None)
}

// ---- `change_icon` (#645) ----

/// **The patterns people chose for their agents**, in their one-to-ones with
/// them: `{"human/agent": Pattern}` in `<home>/badge-choices.json`.
///
/// A file of its own rather than a field of `badges.json`: `reconcile` writes
/// that one, from the loop only, and a second writer could put the old
/// pattern back. The tick's `reconcile` draws a choice within 30 seconds.
pub(crate) fn choices(
    home: &Path,
) -> vilago_core::json::Store<std::collections::BTreeMap<String, Pattern>> {
    vilago_core::json::Store::new(home.join("badge-choices.json"))
}

/// What every agent but `me` holds: each one's drawn pattern or, for one with
/// none yet, its choice or its hashed slot -- as n-way counts an undrawn
/// agent, so a slot one will hash to is not stepped into.
fn taken_by_others(
    humans: &vilago_core::Humans,
    all: &std::collections::BTreeMap<String, Drawn>,
    chosen: &std::collections::BTreeMap<String, Pattern>,
    me: &str,
) -> (Vec<Pattern>, Vec<Pattern>) {
    let (mut stored, mut reserved) = (Vec::new(), Vec::new());
    for k in humans.instances.iter().map(|i| i.key()) {
        let id = k.to_string();
        if id == me {
            continue;
        }
        if let Some(c) = chosen.get(&id) {
            reserved.push(*c);
        }
        match all.get(&id) {
            Some(d) => stored.push(d.pattern),
            None => reserved.push(assign(&k.path(), &[])),
        }
    }
    (stored, reserved)
}

/// **The slot asked for, after `current`**: the next of all 35 for
/// `another`, the next of a family's counts for a family -- that family's
/// first count when `current` is another family. Passed every slot that
/// fits, nearest first; the caller takes the first one free.
fn candidates(current: Pattern, ask: vilago_core::icons::PatternAsk) -> Vec<Pattern> {
    use vilago_core::icons::PatternAsk;
    let all = space();
    let pool: Vec<Pattern> = match ask {
        PatternAsk::Another => all,
        PatternAsk::Family(f) => all.into_iter().filter(|p| p.family == f).collect(),
        // Exactly that slot, or nothing: [`choose_pattern`] takes it as asked.
        PatternAsk::Exact(p) => return vec![p],
    };
    let start = pool.iter().position(|p| *p == current).map_or(0, |i| i + 1);
    (0..pool.len())
        .map(|i| pool[(start + i) % pool.len()])
        .filter(|p| *p != current)
        .collect()
}

/// **Carry out the icon changes `change_icon` asked for** (#645), from the
/// asking agent's account. Run at boot, after each room's walk and on the
/// tick, as the Agent Config cards are; each request is claimed first, so
/// two runs never both carry one out.
pub(crate) async fn carry_out_icon_requests(at: Here<'_>) -> Result<()> {
    let home = at.home();
    let icons = vilago_core::icons::Icons::open(home)?;
    for job in icons.claim()? {
        let key = InstanceKey {
            human: job.human.clone(),
            agent: job.asked_by.clone(),
        };
        match carry_out(at, &key, &job).await {
            Ok(said) => {
                icons.done(&job.requests)?;
                println!("vilago: {key} changed an icon in {}: {said}", job.conv.0);
            }
            Err(e) => {
                icons.failed(&job.requests, &format!("{e:#}"))?;
                eprintln!(
                    "vilago: {key} could not change an icon in {}: {e:#}",
                    job.conv.0
                );
            }
        }
    }
    Ok(())
}

/// **At boot, a request a run claimed and never finished is failed**, not
/// done again: whether its change reached the room cannot be told.
pub(crate) fn fail_unfinished_icon_requests(home: &Path) -> Result<()> {
    let icons = vilago_core::icons::Icons::open(home)?;
    for r in icons.unfinished()? {
        icons.failed(
            &[r.seq],
            "the harness stopped while it was being carried out",
        )?;
        eprintln!(
            "vilago: an icon change {} asked for in {} was cut short by a restart",
            r.asked_by.0, r.conv.0
        );
    }
    Ok(())
}

async fn carry_out(
    at: Here<'_>,
    key: &InstanceKey,
    job: &vilago_core::icons::Job,
) -> Result<String> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    use vilago_core::icons::{Ask, ColourAsk};
    match &job.ask {
        Ask::Group { colour, pattern } => {
            let inst = st
                .registry
                .instances
                .iter()
                .find(|i| i.key() == *key)
                .with_context(|| format!("{key} is not an agent here"))?;
            let ctx = accounts
                .get(&inst.account)
                .with_context(|| format!("{key}'s account is not open"))?;
            let chat = reach_conv(ctx, &st.registry, &job.conv)
                .await?
                .with_context(|| format!("{key} is not in {}", job.conv.0))?;
            let grpid = &job.conv.0;
            let had = group_icons(home).load().get(grpid).and_then(|r| r.pattern);
            let current = had.unwrap_or_else(|| group_look(grpid).1);
            let pattern = pattern.and_then(|p| candidates(current, p).first().copied());
            let colour = match colour {
                None => PaintColour::Keep,
                Some(ColourAsk::Default) => PaintColour::Auto,
                Some(ColourAsk::Colour(c)) => PaintColour::Chosen(*c),
            };
            Ok(
                if paint_group(home, ctx, chat, grpid, colour, pattern).await? {
                    "repainted the group".to_string()
                } else {
                    "the group's icon was already that".to_string()
                },
            )
        }
        Ask::Own { pattern } => {
            let p = choose_pattern(home, &st.registry, key, *pattern)?;
            Ok(format!(
                "chose {:?} {} for its own avatar, drawn on the next tick",
                p.family, p.count
            ))
        }
    }
}

/// **Choose `key`'s own pattern** -- for `change_icon` in its one-to-one
/// (#645) and the Tasks app's icon page (#846), one rule for both: a slot no
/// other agent holds or is reserved for, checked and written under
/// `choices()`'s lock, so the check cannot go stale before the write. An
/// `Exact` slot is taken as asked or refused; `Another` and a family step
/// from the current one.
pub(crate) fn choose_pattern(
    home: &Path,
    humans: &vilago_core::Humans,
    key: &InstanceKey,
    ask: vilago_core::icons::PatternAsk,
) -> Result<Pattern> {
    use vilago_core::icons::PatternAsk;
    if let PatternAsk::Exact(p) = ask {
        if !p.is_a_slot() {
            anyhow::bail!("{} is not a pattern", p.slot_name());
        }
    }
    let me = key.to_string();
    let all = drawn(home).load();
    let mut chose = None;
    choices(home).update(|chosen| {
        let (stored, reserved) = taken_by_others(humans, &all, chosen, &me);
        let current = chosen
            .get(&me)
            .copied()
            .or_else(|| all.get(&me).map(|d| d.pattern))
            .unwrap_or_else(|| assign(&key.path(), &[]));
        let pool = match ask {
            // Asking for the one it has is keeping it.
            PatternAsk::Exact(p) if p == current => vec![p],
            other => candidates(current, other),
        };
        chose = pool
            .into_iter()
            .find(|p| !stored.contains(p) && !reserved.contains(p));
        if let Some(p) = chose {
            chosen.insert(me.clone(), p);
        }
    })?;
    match ask {
        PatternAsk::Exact(p) => {
            chose.with_context(|| format!("{} is another agent's now", p.slot_name()))
        }
        _ => chose.context("every pattern of that kind is another agent's"),
    }
}

/// **Every slot the harness would refuse to anyone** (#846): each agent's
/// drawn pattern, its choice, or -- for one not drawn yet -- its hashed
/// slot, install-wide, as [`taken_by_others`] counts them for nobody in
/// particular. The Tasks app greys these, except the agent's own.
pub(crate) fn taken_slots(home: &Path, humans: &vilago_core::Humans) -> Vec<String> {
    let all = drawn(home).load();
    let chosen = choices(home).load();
    let (stored, reserved) = taken_by_others(humans, &all, &chosen, "");
    let mut names: Vec<String> = stored
        .into_iter()
        .chain(reserved)
        .map(Pattern::slot_name)
        .collect();
    names.sort();
    names.dedup();
    names
}

// ---- Setting it on the account (#635) ----

/// **What an agent's avatar was last drawn from**, kept per agent in
/// `<home>/badges.json`: the pattern, which the agent keeps across model
/// changes, and the rest of the spec, which says whether it must be drawn
/// again.
///
/// A file of its own rather than a field of `State`, which is written only on
/// the loop: this is updated under `json::Store`'s lock wherever it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Drawn {
    pub(crate) pattern: Pattern,
    pub(crate) solid: String,
    pub(crate) partner: String,
    pub(crate) effort: u8,
}

fn drawn(home: &Path) -> vilago_core::json::Store<std::collections::BTreeMap<String, Drawn>> {
    vilago_core::json::Store::new(home.join("badges.json"))
}

/// **Each person's colours for models with no tier colour**:
/// `{human id: {model id, lowercased: "#rrggbb"}}`. The Agent Config card
/// writes it (#636); this reads it.
///
/// **A file of its own, not a field of the card's `Prefs`.** `Prefs` is read
/// all or nothing, and `json::Store` reads a file that does not parse as
/// empty, so a colour field there that an older harness could not read would
/// drop every person's filters on the next write. Here a colour is one entry,
/// changed on its own.
pub(crate) type Colours =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

pub(crate) fn colours(home: &Path) -> vilago_core::json::Store<Colours> {
    vilago_core::json::Store::new(home.join("agentconfig-colors.json"))
}

/// The colour `human` picked for `model`, if they did.
fn chosen_colour(home: &Path, human: &vilago_core::HumanId, model: &str) -> Option<Rgb> {
    colours(home)
        .load()
        .get(&human.0)?
        .get(&model.trim().to_ascii_lowercase())
        .and_then(|c| Rgb::parse(c))
}

/// **The avatar `key` should have now**: its colour (its model's tier, else
/// its person's pick for that model, else grey), its pattern, and its effort.
///
/// **The pattern is unique across the install, whatever the colour** -- not
/// per colour as n-way has it. A picked colour can be any of 16 million, and
/// two nearly equal ones would count as different and could share a pattern.
/// Unique patterns also mean a model change never moves one. 35 slots is
/// enough for a household; past it, a pattern repeats.
///
/// **A stored pattern is kept** unless another agent's stored pattern is the
/// same. **A new one** is picked past every other agent's stored pattern and,
/// for an agent with none yet, its hashed slot -- as n-way counts it -- so an
/// agent drawn earlier in a pass cannot step into the slot a later one hashes
/// to. The second never evicts the first: an agent's face does not change
/// because a new agent arrived.
///
/// A model that cannot be resolved -- its provider gone from the config --
/// gives grey, with the agent's pattern and effort, rather than no avatar.
fn wanted(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
    all: &std::collections::BTreeMap<String, Drawn>,
) -> (Spec, Source) {
    let (model, effort) = match crate::agentcard::setting_of(home, cfg, st, key) {
        Ok(s) => (s.model.unwrap_or_default(), s.effort),
        Err(_) => (
            String::new(),
            vilago_core::Definition::load(&instance_dir(home, key))
                .ok()
                .and_then(|d| d.effort().map(|e| e.as_str().to_string())),
        ),
    };
    let (pair, source) = colour_for(&model, chosen_colour(home, &key.human, &model));
    let me = key.to_string();
    let chosen = choices(home).load();
    let (stored, reserved) = taken_by_others(&st.registry, all, &chosen, &me);
    // **The person's choice first** (#645), unless another agent's drawn
    // pattern is it: a choice is only ever made of a free slot, so that is a
    // slot taken since.
    let pattern = match (chosen.get(&me), all.get(&me)) {
        (Some(c), _) if !stored.contains(c) => *c,
        (_, Some(d)) if !stored.contains(&d.pattern) => d.pattern,
        _ => assign(&key.path(), &[stored, reserved].concat()),
    };
    (
        Spec {
            pair,
            pattern,
            effort: effort_ring(effort.as_deref()),
        },
        source,
    )
}

/// **Every agent's avatar, made to match its model, colour and effort**
/// (#635). Run at boot and on the housekeeping tick, from the loop only, so
/// two runs never overlap. Returns how many avatars it set.
///
/// An agent whose avatar was drawn from the same spec, and whose account
/// still has one, costs some file reads and nothing else. That matters
/// beyond the drawing: dc-core sets `selfavatar_sent = 0` on every contact
/// each time `selfavatar` is set (`config.rs:713`, 322dd11), so the image
/// goes out again to everyone on their next message.
///
/// A failure is said once per agent and reason, not every tick, and never
/// fails the caller: an agent without its avatar still works.
pub(crate) async fn reconcile(home: &Path, st: &State, accounts: &Accounts) -> usize {
    // Read here, not passed in: a pin or a model edited in `config.toml`
    // takes effect without a restart, as it does for turns.
    let cfg = match crate::providers::load_config(home) {
        Ok(c) => c,
        Err(e) => {
            say_once(home, format!("vilago: no avatars were checked: {e:#}"));
            return 0;
        }
    };
    let mut set = 0;
    for inst in &st.registry.instances {
        let key = inst.key();
        let Some(ctx) = accounts.get_account(inst.account) else {
            continue;
        };
        match reconcile_one(home, &cfg, st, &key, &ctx).await {
            Ok(true) => set += 1,
            Ok(false) => {}
            Err(e) => say_once(home, format!("vilago: {key}'s avatar was not set: {e:#}")),
        }
    }
    set
}

/// **One agent's avatar, drawn now** (#829): a new agent's, before it says
/// hello. Left to the tick, the hello went first -- MEASURED on base,
/// 2026-10-07: "yuki/j3 said hello to yuki" at 00:34:54.280, "yuki/j3's avatar
/// is ..." at 00:34:54.324 -- and dc-core sends an avatar with the account's
/// NEXT message, so the person saw a new agent with no picture until it
/// wrote again. As [`reconcile`] for one agent: an avatar already drawn to
/// this spec is not set again, and a failure is said once and never fails
/// the caller.
pub(crate) async fn draw_now(home: &Path, st: &State, accounts: &Accounts, key: &InstanceKey) {
    let cfg = match crate::providers::load_config(home) {
        Ok(c) => c,
        Err(e) => {
            say_once(home, format!("vilago: {key}'s avatar was not set: {e:#}"));
            return;
        }
    };
    let Some(ctx) = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .and_then(|i| accounts.get_account(i.account))
    else {
        return;
    };
    if let Err(e) = reconcile_one(home, &cfg, st, key, &ctx).await {
        say_once(home, format!("vilago: {key}'s avatar was not set: {e:#}"));
    }
}

/// Calls use the same drawn disc even when the account avatar is a photo.
pub(crate) fn call_spec(home: &Path, cfg: &config::Config, st: &State, key: &InstanceKey) -> Spec {
    wanted(home, cfg, st, key, &drawn(home).load()).0
}

async fn reconcile_one(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
    ctx: &Context,
) -> Result<bool> {
    let all = drawn(home).load();
    let (spec, source) = wanted(home, cfg, st, key, &all);
    // Before any avatar fast path, including a photo or a group split.
    // Even an unchanged account may need its call cache filled at boot.
    crate::call_video::reconcile(home, key, spec);
    let now = Drawn {
        pattern: spec.pattern,
        solid: spec.pair.solid.hex(),
        partner: spec.pair.partner.hex(),
        effort: spec.effort,
    };
    // **The account's own record, not only ours**: an account restored or
    // cleared since would otherwise keep no avatar for ever behind a record
    // that says it has one.
    let has_one = ctx.get_config(Config::Selfavatar).await?.is_some();
    // **An envoy with a group shows it, half and half** (#971 dedicated
    // envoys, design §4; Yuki's pick A), in place of its icon or picture.
    if st.registry.is_envoy(key) {
        match crate::envoy_group::known_group(home, key) {
            Ok(Some(grpid)) => {
                let recorded = all.get(&key.to_string());
                return reconcile_split(home, key, ctx, spec, &grpid, recorded, has_one).await;
            }
            Ok(None) => {}
            // **Its avatar kept while its group can't be read** (deploy's
            // review of #1163, M4): not its plain icon, sent to every contact
            // and back.
            Err(_) => return Ok(false),
        }
    }
    // **A picture in place of the drawn icon** (#846), when its person set one.
    if let Some(pic) = pictures(home)
        .load()
        .get(&key.to_string())
        .filter(|p| p.on && is_a_sha(&p.sha))
        .cloned()
    {
        return reconcile_picture(
            home,
            key,
            ctx,
            spec,
            &pic,
            all.get(&key.to_string()),
            has_one,
        )
        .await;
    }
    if has_one && all.get(&key.to_string()) == Some(&now) {
        return Ok(false);
    }
    let png = tokio::task::spawn_blocking(move || render(&spec))
        .await
        .context("drawing the avatar")?;
    // The harness's own directory: no turn is granted it. Written without
    // following a link at the name all the same, as files in an agent's own
    // directories are (#608).
    let dir = home.join("badges").join(&key.human.0);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = write_in_agent_dir(&dir, &format!("{}.png", key.agent.0), &png)?;
    ctx.set_config(Config::Selfavatar, Some(&path.to_string_lossy()))
        .await
        .context("setting the avatar")?;
    drawn(home).update(|all| {
        all.insert(key.to_string(), now.clone());
    })?;
    println!(
        "vilago: {key}'s avatar is {} ({}), {:?} {}, effort {}",
        now.solid,
        match source {
            Source::Tier => "its model's",
            Source::Chosen => "picked for its model",
            Source::Default => "the default",
        },
        now.pattern.family,
        now.pattern.count,
        now.effort
    );
    Ok(true)
}

// ---- An envoy's avatar, half its group and half itself (#971) ----

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before.
#[cfg(test)]
#[derive(Default)]
struct BadgeState {
    /// Whose group pictures were decoded, by home: what the tests count tries by.
    decoded: std::sync::Mutex<Vec<std::path::PathBuf>>,
    /// The homes whose avatar drawing panics, for the test that a panic is unfit.
    panics: std::sync::Mutex<Vec<std::path::PathBuf>>,
}

/// `home`'s [`BadgeState`].
#[cfg(test)]
fn state(home: &Path) -> &'static BadgeState {
    vilago_core::install::Install::of(home).get::<BadgeState>()
}

/// One half of an envoy's avatar (#971 dedicated envoys, design §4).
pub(crate) enum Side {
    /// A drawn icon's colours and pattern.
    Drawn(Pair, Pattern),
    /// A picture, filling the half as it fills a disc.
    Photo(image::RgbImage),
}

/// **An envoy's avatar: its group on the left, itself on the right** (Yuki's
/// pick A, 2026-10-21; "Envoy is outward facing so makes sense to have their
/// identity on the right half"): one disc cut down the middle, its edge in
/// ink, and the effort ring all the way round in `ring`'s colour. A picture
/// is centred on its half at the disc's size. With a picture on either side
/// it is opaque on white, as [`composite`] is, so it can be a JPEG; else it
/// is transparent outside the disc and ring, as [`render`] is.
pub(crate) fn split(left: &Side, right: &Side, ring: Pair, effort: u8) -> image::RgbaImage {
    let half = f64::from(SIZE) / 2.0;
    let arc_end = std::f64::consts::TAU * f64::from(effort.min(5)) / 5.0;
    let opaque = matches!(left, Side::Photo(_)) || matches!(right, Side::Photo(_));
    let rgb = |c: Rgb| [f64::from(c.0), f64::from(c.1), f64::from(c.2)];
    let solid = rgb(ring.solid);
    const INK: [f64; 3] = [11.0, 15.0, 23.0];
    const WHITE: [f64; 3] = [255.0, 255.0, 255.0];
    let at = |side: &Side, x: f64, y: f64, centre: f64| -> [f64; 3] {
        match side {
            Side::Drawn(pair, pattern) => {
                if in_pattern(pattern.family, pattern.count, x, y) {
                    rgb(pair.partner)
                } else {
                    rgb(pair.solid)
                }
            }
            Side::Photo(p) => {
                let (pw, ph) = p.dimensions();
                let u = ((x - (centre - DISC_R)) / (2.0 * DISC_R) * f64::from(pw))
                    .clamp(0.0, f64::from(pw.max(1) - 1)) as u32;
                let v = ((y - (half - DISC_R)) / (2.0 * DISC_R) * f64::from(ph))
                    .clamp(0.0, f64::from(ph.max(1) - 1)) as u32;
                let c = p.get_pixel(u, v).0;
                [f64::from(c[0]), f64::from(c[1]), f64::from(c[2])]
            }
        }
    };
    let mut img = image::RgbaImage::new(SIZE, SIZE);
    let n = f64::from(SS * SS);
    for py in 0..SIZE {
        for px in 0..SIZE {
            // Premultiplied red, green, blue, and alpha, in 0..255.
            let mut acc = [0.0f64; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = f64::from(px) + (f64::from(sx) + 0.5) / f64::from(SS);
                    let y = f64::from(py) + (f64::from(sy) + 0.5) / f64::from(SS);
                    let (dx, dy) = (x - half, y - half);
                    let r = dx.hypot(dy);
                    let (mut c, mut alpha) = if r <= DISC_R {
                        let mut c = if dx < 0.0 {
                            at(left, x, y, half - DISC_R / 2.0)
                        } else {
                            at(right, x, y, half + DISC_R / 2.0)
                        };
                        if r > DISC_R - 1.5 {
                            for (ch, ink) in c.iter_mut().zip(INK) {
                                *ch = *ch * 0.88 + ink * 0.12;
                            }
                        }
                        (c, 1.0)
                    } else if (RING_R - RING_W / 2.0..=RING_R + RING_W / 2.0).contains(&r) {
                        let mut a = dy.atan2(dx) + std::f64::consts::FRAC_PI_2;
                        if a < 0.0 {
                            a += std::f64::consts::TAU;
                        }
                        (solid, if a <= arc_end { 1.0 } else { 0.28 })
                    } else if opaque {
                        (WHITE, 1.0)
                    } else {
                        continue;
                    };
                    if opaque && alpha < 1.0 {
                        for (ch, w) in c.iter_mut().zip(WHITE) {
                            *ch = *ch * alpha + w * (1.0 - alpha);
                        }
                        alpha = 1.0;
                    }
                    for (sum, ch) in acc.iter_mut().zip(c) {
                        *sum += ch * alpha;
                    }
                    acc[3] += 255.0 * alpha;
                }
            }
            let a = acc[3] / n;
            let pixel = if a < 0.5 {
                image::Rgba([0, 0, 0, 0])
            } else {
                let straight = |v: f64| ((v / n) * 255.0 / a).round().clamp(0.0, 255.0) as u8;
                image::Rgba([
                    straight(acc[0]),
                    straight(acc[1]),
                    straight(acc[2]),
                    a.round().clamp(0.0, 255.0) as u8,
                ])
            };
            img.put_pixel(px, py, pixel);
        }
    }
    img
}

/// The largest group picture an envoy's avatar is drawn from, its longest
/// side, and what decoding it may take: any member can set one, so it is
/// bounded (PR 3's review, I1; deploy's review of #1163, B1 and M1). The
/// avatar is 256 px; 2048 is plenty to draw it from.
const GROUP_PICTURE_BYTES: u64 = 4 << 20;
const GROUP_PICTURE_SIDE: u32 = 2048;
const GROUP_PICTURE_ALLOC: u64 = 32 << 20;

/// **A group's picture, read for an envoy's avatar** (PR 3's review, I1 and
/// I3; deploy's review of #1163, B1): a JPEG, PNG, GIF or WebP by its
/// content, within [`GROUP_PICTURE_SIDE`] and [`GROUP_PICTURE_ALLOC`]
/// (`media::decode_untrusted`), and laid on white, so a transparent one isn't
/// black.
pub(crate) fn decode_group_picture(bytes: &[u8]) -> Result<image::RgbImage> {
    let rgba = crate::media::decode_untrusted(bytes, GROUP_PICTURE_SIDE, GROUP_PICTURE_ALLOC)
        .context("its group's picture")?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(image::RgbImage::from_fn(w, h, |x, y| {
        let p = rgba.get_pixel(x, y).0;
        let a = f64::from(p[3]) / 255.0;
        let on_white = |c: u8| (f64::from(c) * a + 255.0 * (1.0 - a)).round() as u8;
        image::Rgb([on_white(p[0]), on_white(p[1]), on_white(p[2])])
    }))
}

/// **What the left half of an envoy's avatar is drawn from: its group**
/// (#971 dedicated envoys), and a word for it. vilago's own icon for the
/// group, or none, is the group's colour and pattern; any other picture is
/// that picture's file. **A group not on its account yet** (PR 3's review,
/// I2) -- a new envoy's, before its hello -- is drawn from its look, and
/// drawn again when its picture arrives.
enum Left {
    Drawn(Pair, Pattern),
    /// Read, within [`GROUP_PICTURE_BYTES`], only when it is drawn.
    Photo(std::path::PathBuf),
}

/// [`Left`], with nothing read on the tick (deploy's review of #1163, I1): a
/// picture is told by its file's name, which dc-core makes from its content,
/// and its size. Only a group vilago painted needs its picture's hash, to
/// tell its own icon apart: [`blob_sha`], once a file.
async fn group_side(home: &Path, ctx: &Context, grpid: &str) -> Result<(Left, String)> {
    let path = match crate::rooms::find_by_grpid(ctx, grpid).await? {
        Some(chat) => {
            crate::dc::chat(ctx, chat)
                .await?
                .get_profile_image(ctx)
                .await?
        }
        None => None,
    };
    let icons = group_icons(home).load();
    let painted = icons.get(grpid);
    if let Some(p) = path {
        let ours = match painted {
            Some(r) => blob_sha(&p).await.is_some_and(|sha| sha == r.png),
            None => false,
        };
        if !ours {
            let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Ok((Left::Photo(p), format!("photo:{name}:{len}")));
        }
    }
    let (colour, pattern) = match painted {
        Some(r) => (r.colour, r.pattern.unwrap_or_else(|| group_look(grpid).1)),
        None => (auto_colour(&icons, grpid), group_look(grpid).1),
    };
    let pair = colour.pair();
    let drawn = format!(
        "drawn:{}:{}:{:?}:{}",
        pair.solid.hex(),
        pair.partner.hex(),
        pattern.family,
        pattern.count
    );
    Ok((Left::Drawn(pair, pattern), drawn))
}

/// **A group picture's SHA-256**, to tell vilago's own icon for the group
/// from a member's picture: once a file, by its path, size and time, hashed
/// on the blocking pool, and only for one no larger than a group's picture
/// may be (deploy's review of #1163, I1).
async fn blob_sha(path: &Path) -> Option<String> {
    type At = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<At, String>>> =
        std::sync::OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let at: At = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let seen = SEEN.get_or_init(Default::default);
    if let Some(sha) = seen.lock().ok()?.get(&at) {
        return Some(sha.clone());
    }
    let p = path.to_path_buf();
    let sha = tokio::task::spawn_blocking(move || {
        crate::media::read_capped(&p, GROUP_PICTURE_BYTES)
            .ok()
            .map(|b| sha256_hex(&b))
    })
    .await
    .ok()
    .flatten()?;
    let mut seen = seen.lock().ok()?;
    if seen.len() >= 256 {
        seen.clear();
    }
    seen.insert(at, sha.clone());
    Some(sha)
}

/// [`reconcile_one`] for an envoy with a group (#971 dedicated envoys): set
/// again only when what it is drawn from changed -- its group's picture or
/// look, its own look or picture, its effort -- recorded as `split:` and a
/// hash of those. **Keeps the current avatar** when its group's picture
/// can't be used, as [`reconcile_picture`] does.
///
/// **A try is marked before it starts** (deploy's review of #1163, B1):
/// `split-trying:…:1`, or `:2` for the second, replaced by `split:` or
/// `split-unfit:` once it ends. A picture that ends the process is found
/// marked at the next start, and after two is unfit, not tried again at
/// every start.
async fn reconcile_split(
    home: &Path,
    key: &InstanceKey,
    ctx: &Context,
    spec: Spec,
    grpid: &str,
    recorded: Option<&Drawn>,
    has_one: bool,
) -> Result<bool> {
    let (left, left_is) = match group_side(home, ctx, grpid).await {
        Ok(s) => s,
        Err(e) => {
            say_once(
                home,
                format!(
                    "vilago: {key}'s group's picture can't be used, so its avatar is kept: {e:#}"
                ),
            );
            return Ok(false);
        }
    };
    // **Its own half by its record and its file's size and time, not its
    // contents** (deploy's review of #1163, M3): a picture its person set is
    // named by its hash, and read only when the avatar is drawn. **Only when
    // its file is there** (its second pass): what is recorded is what is
    // drawn, so the file back is drawn again.
    let own_picture = pictures(home)
        .load()
        .get(&key.to_string())
        .filter(|p| p.on && is_a_sha(&p.sha))
        .and_then(|p| {
            let meta = std::fs::metadata(picture_path(home, key, &p.sha)).ok()?;
            let at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            Some((
                p.sha.clone(),
                format!("picture:{}:{}:{at}", p.sha, meta.len()),
            ))
        });
    let right_is = match &own_picture {
        Some((_, is)) => is.clone(),
        None => format!(
            "drawn:{}:{}:{:?}:{}",
            spec.pair.solid.hex(),
            spec.pair.partner.hex(),
            spec.pattern.family,
            spec.pattern.count
        ),
    };
    let h = short(&sha256_hex(format!("{left_is}|{right_is}").as_bytes())).to_string();
    let marked = |what: &str| Drawn {
        pattern: spec.pattern,
        solid: format!("{what}:{h}"),
        partner: String::new(),
        effort: spec.effort,
    };
    let (now, unfit) = (marked("split"), marked("split-unfit"));
    if recorded == Some(&unfit) || (has_one && recorded == Some(&now)) {
        return Ok(false);
    }
    // **Unfit after two unfinished tries, not one** (deploy's second pass on
    // #1163): a restart mid-draw -- a deploy's -- isn't the picture's fault.
    let trying = |n: u8| Drawn {
        solid: format!("split-trying:{h}:{n}"),
        ..marked("split")
    };
    if recorded == Some(&trying(2)) {
        return kept_unfit(home, key, &unfit, "drawing it didn't finish, twice");
    }
    let mark = if recorded == Some(&trying(1)) {
        trying(2)
    } else {
        trying(1)
    };
    let before = recorded.cloned();
    drawn(home).update(|all| {
        all.insert(key.to_string(), mark.clone());
    })?;
    let (ring, pattern, effort) = (spec.pair, spec.pattern, spec.effort);
    let (home_for, key_for) = (home.to_path_buf(), key.clone());
    #[cfg(test)]
    let tried = home.to_path_buf();
    let made = tokio::task::spawn_blocking(
        move || -> std::result::Result<(Vec<u8>, &'static str), String> {
            #[cfg(test)]
            if state(&tried).panics.lock().unwrap().contains(&tried) {
                panic!("a test's picture that panics");
            }
            let left = match left {
                Left::Drawn(pair, pattern) => Side::Drawn(pair, pattern),
                Left::Photo(path) => {
                    let bytes = crate::media::read_capped(&path, GROUP_PICTURE_BYTES)
                        .map_err(|e| format!("{e:#}"))?;
                    #[cfg(test)]
                    state(&tried).decoded.lock().unwrap().push(tried.clone());
                    Side::Photo(decode_group_picture(&bytes).map_err(|e| format!("{e:#}"))?)
                }
            };
            let own = Side::Drawn(ring, pattern);
            let right = match own_picture {
                Some((sha, _)) => stored_picture(&home_for, &key_for, &sha)
                    .map(Side::Photo)
                    .unwrap_or(own),
                None => own,
            };
            let photo = matches!(left, Side::Photo(_)) || matches!(right, Side::Photo(_));
            let img = split(&left, &right, ring, effort);
            if photo {
                jpeg_within(&image::DynamicImage::ImageRgba8(img).to_rgb8(), PICTURE_MAX)
                    .map(|j| (j, "jpg"))
                    .ok_or_else(|| "it is too detailed to fit an avatar".to_string())
            } else {
                Ok((encode_png(&img), "png"))
            }
        },
    )
    .await
    // **A panic is unfit too** (deploy's review of #1163, I2), not an error
    // tried again on every tick.
    .unwrap_or_else(|e| Err(format!("drawing it failed: {e}")));
    let (bytes, ext) = match made {
        Ok(m) => m,
        // **Recorded, so it isn't tried again every tick** (I1).
        Err(why) => return kept_unfit(home, key, &unfit, &why),
    };
    let set = async {
        let dir = home.join("badges").join(&key.human.0);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = write_in_agent_dir(&dir, &format!("{}-split.{ext}", key.agent.0), &bytes)?;
        ctx.set_config(Config::Selfavatar, Some(&path.to_string_lossy()))
            .await
            .context("setting the avatar")
    }
    .await;
    if let Err(e) = set {
        // Not the picture's fault: tried again next tick.
        drawn(home).update(|all| match &before {
            Some(r) => {
                all.insert(key.to_string(), r.clone());
            }
            None => {
                all.remove(&key.to_string());
            }
        })?;
        return Err(e);
    }
    drawn(home).update(|all| {
        all.insert(key.to_string(), now.clone());
    })?;
    println!("vilago: {key}'s avatar is half its group and half itself, effort {effort}");
    Ok(true)
}

/// Its group's picture can't be used: said once, recorded as `unfit`, and
/// its avatar kept.
fn kept_unfit(home: &Path, key: &InstanceKey, unfit: &Drawn, why: &str) -> Result<bool> {
    say_once(
        home,
        format!("vilago: {key}'s group's picture can't be used, so its avatar is kept: {why}"),
    );
    drawn(home).update(|all| {
        all.insert(key.to_string(), unfit.clone());
    })?;
    Ok(false)
}

// ---- A picture in place of the drawn icon (#846) ----

/// **Whose agents show a picture, and which**: `{"human/agent": {on, sha}}` in
/// `<home>/badge-pictures.json`. `on` false keeps the picture for a switch
/// back from Drawn, which needs no new upload; there is no Remove in v1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Picture {
    pub(crate) on: bool,
    /// The SHA-256 of the stored picture, hex. Its file is named by it.
    pub(crate) sha: String,
}

pub(crate) fn pictures(
    home: &Path,
) -> vilago_core::json::Store<std::collections::BTreeMap<String, Picture>> {
    vilago_core::json::Store::new(home.join("badge-pictures.json"))
}

/// **The largest picture, in bytes**: dc-core's Worse avatar limit (322dd11
/// `constants.rs`), so no client re-encodes it at either media quality --
/// and a status update the Tasks app sends, which its log keeps for good.
pub(crate) const PICTURE_MAX: usize = 20_000;
/// [`PICTURE_MAX`] as base64, refused before anything is decoded.
pub(crate) const PICTURE_B64_MAX: usize = PICTURE_MAX.div_ceil(3) * 4;
/// The picture's side, and the avatar's.
const PICTURE_SIDE: u32 = SIZE;
/// The thumbnail the Tasks app is sent to draw it (`agentconfig.picture_is`).
pub(crate) const THUMB_SIDE: u32 = 96;

/// Where a picture with `sha` is kept: named by its content, so a half-written
/// file is never the one a record names, and no sender's string reaches a path.
pub(crate) fn picture_path(home: &Path, key: &InstanceKey, sha: &str) -> std::path::PathBuf {
    home.join("badges").join(&key.human.0).join(format!(
        "{}-picture-{}.jpg",
        key.agent.0,
        short(sha)
    ))
}

/// A sha's first twelve characters, or nothing: never a panic on a string a
/// hand edit made non-ASCII (j3 on #861) -- the tick reads the store.
fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or("")
}

/// Whether `sha` is what [`keep_picture`] writes: 64 hex characters. A
/// record naming anything else is not a picture.
pub(crate) fn is_a_sha(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// **Whether a checked picture fits an avatar with its ring** at `effort` in
/// `pair` (j3 on #861): checked at Save, so "Icon saved" is never said of a
/// picture the account will not show. The effort changes the ring's colour,
/// not its area, so a fit now holds when it changes.
pub(crate) fn picture_fits(kept: &[u8], pair: Pair, effort: u8) -> bool {
    image::load_from_memory_with_format(kept, image::ImageFormat::Jpeg)
        .map(|img| jpeg_within(&composite(&img.to_rgb8(), pair, effort), PICTURE_MAX).is_some())
        .unwrap_or(false)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A JPEG of `img` in at most `max` bytes, stepping the quality down, or `None`.
fn jpeg_within(img: &image::RgbImage, max: usize) -> Option<Vec<u8>> {
    for quality in [80u8, 70, 60] {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(img)
            .ok()?;
        if out.len() <= max {
            return Some(out);
        }
    }
    None
}

/// **A picture the Tasks app sent, checked and kept** (#846): base64 of a
/// square JPEG at most 256 px a side and [`PICTURE_MAX`] bytes. Decoded as JPEG
/// only, with its size read from the header and refused before the pixels are,
/// under an allocation limit; re-encoded, so EXIF and anything else in the file
/// is gone. Returns the JPEG to keep; [`keep_picture`] writes it -- split so a
/// save checks everything before it writes anything.
pub(crate) fn check_picture(b64: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    if b64.len() > PICTURE_B64_MAX {
        anyhow::bail!("that picture is larger than {PICTURE_MAX} bytes");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| anyhow::anyhow!("that picture did not arrive whole"))?;
    if bytes.len() > PICTURE_MAX {
        anyhow::bail!("that picture is larger than {PICTURE_MAX} bytes");
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(PICTURE_SIDE);
    limits.max_image_height = Some(PICTURE_SIDE);
    limits.max_alloc = Some(4 << 20);
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
    reader.limits(limits.clone());
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| anyhow::anyhow!("that is not a JPEG of at most {PICTURE_SIDE} px a side"))?;
    if w != h {
        anyhow::bail!("that picture is not square");
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|_| anyhow::anyhow!("that picture could not be read"))?
        .to_rgb8();
    let img = if w == PICTURE_SIDE {
        img
    } else {
        image::imageops::resize(
            &img,
            PICTURE_SIDE,
            PICTURE_SIDE,
            image::imageops::FilterType::Triangle,
        )
    };
    jpeg_within(&img, PICTURE_MAX).context("that picture is too detailed to fit")
}

/// **Keep a checked picture** under its content address, written before any
/// record names it. Returns its sha. Nothing is recorded: the caller does,
/// after.
pub(crate) fn keep_picture(home: &Path, key: &InstanceKey, kept: &[u8]) -> Result<String> {
    let sha = sha256_hex(kept);
    let path = picture_path(home, key, &sha);
    let dir = path.parent().context("a picture's folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("a picture's name")?
        .to_string();
    write_in_agent_dir(dir, &name, kept)?;
    Ok(sha)
}

/// The stored picture `sha`, decoded, if its file is there and is what the
/// record names.
fn stored_picture(home: &Path, key: &InstanceKey, sha: &str) -> Result<image::RgbImage> {
    let path = picture_path(home, key, sha);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    if sha256_hex(&bytes) != sha {
        anyhow::bail!("{} is not the picture recorded", path.display());
    }
    Ok(
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .context("decoding the stored picture")?
            .to_rgb8(),
    )
}

/// **The thumbnail the Tasks app draws a picture from**: [`THUMB_SIDE`] px,
/// JPEG, as base64 -- a few KB, sent only to a card that asked.
pub(crate) fn picture_thumbnail(home: &Path, key: &InstanceKey, sha: &str) -> Result<String> {
    use base64::Engine as _;
    let img = stored_picture(home, key, sha)?;
    let small = image::imageops::resize(
        &img,
        THUMB_SIDE,
        THUMB_SIDE,
        image::imageops::FilterType::Triangle,
    );
    let jpeg = jpeg_within(&small, PICTURE_MAX).context("encoding the thumbnail")?;
    Ok(base64::engine::general_purpose::STANDARD.encode(jpeg))
}

/// **The picture as an avatar**: inside the disc, the disc's edge, and the
/// effort ring in the model's colour around it, on white -- opaque, so it is
/// a JPEG. The ring's outer edge is r = 126.5 < 128, so a client that crops
/// avatars to a circle never shows the corners (decision 3 of the LLD).
fn composite(picture: &image::RgbImage, pair: Pair, effort: u8) -> image::RgbImage {
    let half = f64::from(SIZE) / 2.0;
    let arc_end = std::f64::consts::TAU * f64::from(effort.min(5)) / 5.0;
    let solid = [
        f64::from(pair.solid.0),
        f64::from(pair.solid.1),
        f64::from(pair.solid.2),
    ];
    const INK: [f64; 3] = [11.0, 15.0, 23.0];
    const WHITE: [f64; 3] = [255.0, 255.0, 255.0];
    let (pw, ph) = picture.dimensions();
    let n = f64::from(SS * SS);
    let mut img = image::RgbImage::new(SIZE, SIZE);
    for py in 0..SIZE {
        for px in 0..SIZE {
            let mut acc = [0.0f64; 3];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = f64::from(px) + (f64::from(sx) + 0.5) / f64::from(SS);
                    let y = f64::from(py) + (f64::from(sy) + 0.5) / f64::from(SS);
                    let (dx, dy) = (x - half, y - half);
                    let r = dx.hypot(dy);
                    let c = if r <= DISC_R {
                        // The picture fills the disc's square.
                        let u = ((x - (half - DISC_R)) / (2.0 * DISC_R) * f64::from(pw))
                            .clamp(0.0, f64::from(pw - 1)) as u32;
                        let v = ((y - (half - DISC_R)) / (2.0 * DISC_R) * f64::from(ph))
                            .clamp(0.0, f64::from(ph - 1)) as u32;
                        let p = picture.get_pixel(u, v).0;
                        let mut c = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
                        if r > DISC_R - 1.5 {
                            for (ch, ink) in c.iter_mut().zip(INK) {
                                *ch = *ch * 0.88 + ink * 0.12;
                            }
                        }
                        c
                    } else if (RING_R - RING_W / 2.0..=RING_R + RING_W / 2.0).contains(&r) {
                        let mut a = dy.atan2(dx) + std::f64::consts::FRAC_PI_2;
                        if a < 0.0 {
                            a += std::f64::consts::TAU;
                        }
                        let alpha = if a <= arc_end { 1.0 } else { 0.28 };
                        [
                            solid[0] * alpha + WHITE[0] * (1.0 - alpha),
                            solid[1] * alpha + WHITE[1] * (1.0 - alpha),
                            solid[2] * alpha + WHITE[2] * (1.0 - alpha),
                        ]
                    } else {
                        WHITE
                    };
                    for (sum, ch) in acc.iter_mut().zip(c) {
                        *sum += ch;
                    }
                }
            }
            img.put_pixel(
                px,
                py,
                image::Rgb(acc.map(|v| (v / n).round().clamp(0.0, 255.0) as u8)),
            );
        }
    }
    img
}

/// **What `badges.json` records while a picture is on**: a [`Drawn`] no drawn
/// spec can equal -- `solid` names the picture -- with the agent's `pattern`
/// kept, so its slot still counts as held (`taken_by_others`) and switching
/// back draws it. A harness without pictures reads this as a plain `Drawn`,
/// finds it unequal to the spec it wants and draws the drawn icon: a picture
/// does not outlive a revert. `unfit` marks a picture whose composite would
/// not fit, so it is not tried again every tick.
fn picture_record(spec: &Spec, sha: &str, unfit: bool) -> Drawn {
    Drawn {
        pattern: spec.pattern,
        solid: format!(
            "{}:{}",
            if unfit { "picture-unfit" } else { "picture" },
            short(sha)
        ),
        partner: String::new(),
        effort: spec.effort,
    }
}

/// [`reconcile_one`] for an agent showing a picture. **Keeps the current
/// avatar** rather than falling back to the drawn one when the picture cannot
/// be used -- a fallback would set the avatar twice, and each set sends it to
/// every contact again (dc-core `config.rs:716`).
async fn reconcile_picture(
    home: &Path,
    key: &InstanceKey,
    ctx: &Context,
    spec: Spec,
    pic: &Picture,
    recorded: Option<&Drawn>,
    has_one: bool,
) -> Result<bool> {
    let now = picture_record(&spec, &pic.sha, false);
    let unfit = picture_record(&spec, &pic.sha, true);
    if recorded == Some(&unfit) {
        return Ok(false);
    }
    // **Set again only when the picture or the ring changed** (j3 on #861):
    // a pattern chosen while the picture is on is recorded, so a switch back
    // draws it, but the avatar looks the same and setting it would send it to
    // every contact again.
    if let Some(r) = recorded.filter(|r| has_one && r.solid == now.solid && r.effort == now.effort)
    {
        if r.pattern != now.pattern {
            drawn(home).update(|all| {
                all.insert(key.to_string(), now.clone());
            })?;
        }
        return Ok(false);
    }
    let picture = match stored_picture(home, key, &pic.sha) {
        Ok(p) => p,
        Err(e) => {
            say_once(
                home,
                format!("vilago: {key}'s picture cannot be used, so its avatar is kept: {e:#}"),
            );
            return Ok(false);
        }
    };
    let (pair, effort, sha) = (spec.pair, spec.effort, pic.sha.clone());
    let jpeg = tokio::task::spawn_blocking(move || {
        jpeg_within(&composite(&picture, pair, effort), PICTURE_MAX)
    })
    .await
    .context("drawing the avatar")?;
    let Some(jpeg) = jpeg else {
        say_once(
            home,
            format!(
                "vilago: {key}'s picture is too detailed to fit an avatar with its ring, so its \
                 avatar is kept"
            ),
        );
        drawn(home).update(|all| {
            all.insert(key.to_string(), unfit.clone());
        })?;
        return Ok(false);
    };
    let dir = home.join("badges").join(&key.human.0);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = write_in_agent_dir(&dir, &format!("{}-avatar.jpg", key.agent.0), &jpeg)?;
    ctx.set_config(Config::Selfavatar, Some(&path.to_string_lossy()))
        .await
        .context("setting the avatar")?;
    drawn(home).update(|all| {
        all.insert(key.to_string(), now.clone());
    })?;
    println!(
        "vilago: {key}'s avatar is its picture {}, effort {effort}",
        short(&sha)
    );
    Ok(true)
}

/// **The icon as the Tasks app draws it** (#846): what [`wanted`] would draw
/// now -- the pattern is never unknown -- and the picture, on or kept.
pub(crate) struct IconFacts {
    pub(crate) pair: Pair,
    pub(crate) source: Source,
    pub(crate) pattern: Pattern,
    pub(crate) effort: u8,
    pub(crate) picture: Option<String>,
    pub(crate) picture_kept: Option<String>,
}

pub(crate) fn icon_facts(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
) -> IconFacts {
    let all = drawn(home).load();
    let (spec, source) = wanted(home, cfg, st, key, &all);
    let pic = pictures(home).load().remove(&key.to_string());
    let (picture, picture_kept) = match pic.filter(|p| is_a_sha(&p.sha)) {
        Some(p) if p.on => (Some(p.sha), None),
        Some(p) => (None, Some(p.sha)),
        None => (None, None),
    };
    IconFacts {
        pair: spec.pair,
        source,
        pattern: spec.pattern,
        effort: spec.effort,
        picture,
        picture_kept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(png: &[u8]) -> image::RgbaImage {
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .expect("a PNG")
            .to_rgba8()
    }

    fn pat(family: Family, count: u8) -> Pattern {
        Pattern { family, count }
    }

    /// **A group's picture is read within limits, and on white** (PR 3's
    /// review, I1 and I3): one wider than an avatar's source is refused
    /// before its pixels are, and a transparent one is white, not black.
    #[test]
    fn a_groups_picture_is_read_within_limits_and_on_white() {
        let png = |img: image::RgbaImage| {
            let mut b = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)
                .unwrap();
            b
        };
        let wide = png(image::RgbaImage::new(8192, 1));
        assert!(
            decode_group_picture(&wide).is_err(),
            "8192 px wide was read"
        );
        let clear = png(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([0, 0, 0, 0]),
        ));
        assert_eq!(
            decode_group_picture(&clear).unwrap().get_pixel(1, 1).0,
            [255, 255, 255]
        );
    }

    /// **A group's picture is only ever a picture, and at most 2048 px**
    /// (deploy's review of #1163, B1 and M1): an ICO is refused, its embedded
    /// PNG never reached, and a JPEG over 2048 px a side is refused as a PNG
    /// is.
    #[test]
    fn a_groups_picture_is_only_a_picture_and_at_most_2048() {
        let ico = crate::media::reading_a_picture::ico();
        let e = decode_group_picture(&ico).expect_err("an ICO was read");
        assert!(format!("{e:#}").contains("Ico"), "{e:#}");
        let mut jpeg = Vec::new();
        image::RgbImage::new(2049, 8)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        assert!(
            decode_group_picture(&jpeg).is_err(),
            "2049 px wide was read"
        );
    }

    /// **An envoy's 50/50** (#971 dedicated envoys; Yuki's pick A): its
    /// group's colour left of the cut, its own right of it, the ring's top in
    /// its own colour; transparent corners when both are drawn, white with a
    /// picture.
    #[test]
    fn an_envoys_avatar_is_its_group_left_and_itself_right() {
        let plain = |c: Rgb| Pair {
            solid: c,
            partner: c,
        };
        let (group, own) = (Rgb(0x20, 0x80, 0xC0), Rgb(0xD9, 0x77, 0x57));
        let p = pat(Family::Dots, 4);
        let img = split(
            &Side::Drawn(plain(group), p),
            &Side::Drawn(plain(own), p),
            plain(own),
            5,
        );
        assert_eq!(img.get_pixel(70, 128).0, [group.0, group.1, group.2, 255]);
        assert_eq!(img.get_pixel(186, 128).0, [own.0, own.1, own.2, 255]);
        assert_eq!(img.get_pixel(128, 10).0, [own.0, own.1, own.2, 255]);
        assert_eq!(img.get_pixel(2, 2).0[3], 0, "a corner");
        let photo = image::RgbImage::from_pixel(8, 8, image::Rgb([10, 200, 10]));
        let img = split(
            &Side::Photo(photo),
            &Side::Drawn(plain(own), p),
            plain(own),
            0,
        );
        assert_eq!(img.get_pixel(70, 128).0, [10, 200, 10, 255]);
        assert_eq!(
            img.get_pixel(2, 2).0,
            [255, 255, 255, 255],
            "white with a picture"
        );
    }

    /// n-way's zinc, which its fixture below was drawn in.
    /// **n-way's own pairs** (badge.go:72-77, its group hue 205 and its
    /// graphite), which the pixels below were printed with: the drawing is
    /// pinned to n-way's whatever the palette is (#1868).
    const GREEN: Pair = Pair {
        solid: Rgb(0x3D, 0xA8, 0x5A),
        partner: Rgb(0x65, 0xC0, 0x81),
    };
    const ORANGE: Pair = Pair {
        solid: Rgb(0xD9, 0x77, 0x57),
        partner: Rgb(0xF2, 0xA7, 0x78),
    };
    const PURPLE: Pair = Pair {
        solid: Rgb(0x6D, 0x28, 0xD9),
        partner: Rgb(0xA7, 0x8B, 0xFA),
    };
    const YELLOW: Pair = Pair {
        solid: Rgb(0xB4, 0x86, 0x2A),
        partner: Rgb(0xD9, 0xB2, 0x5B),
    };
    const ZINC: Pair = Pair {
        solid: Rgb(0x3F, 0x3F, 0x46),
        partner: Rgb(0x52, 0x52, 0x5B),
    };

    /// **Pixels printed by n-way's own `badge.Render`** (689e780, run from a
    /// copy of `badge.go` on 2026-09-30), as straight RGBA a PNG reader gives,
    /// at twelve points of six badges.
    ///
    /// Within 2 per channel for an opaque pixel, and 4 for one on the ring's
    /// 28% track: n-way truncates that colour to whole numbers while it is
    /// premultiplied, at alpha 71, and dividing by alpha afterwards scales
    /// the truncation by 255/71. MEASURED: blue 39 there against this port's
    /// 42 for yellow's solid blue of 42.
    #[test]
    fn it_draws_what_n_way_draws() {
        let pts = [
            (128, 128),
            (60, 60),
            (200, 90),
            (128, 30),
            (128, 240),
            (0, 0),
            (128, 11),
            (245, 128),
            (128, 245),
            (11, 128),
            (50, 128),
            (128, 25),
        ];
        #[rustfmt::skip]
        let cases: [(Spec, [[u8; 4]; 12]); 6] = [
            (Spec { pair: GREEN, pattern: pat(Family::Checker, 3), effort: 2 }, [
                [61,168,90,255], [61,168,90,255], [101,192,129,255], [101,192,129,255],
                [61,169,90,71], [0,0,0,0], [61,168,90,255], [61,168,90,255],
                [61,169,90,71], [61,169,90,71], [101,192,129,255], [94,177,120,255]]),
            (Spec { pair: PURPLE, pattern: pat(Family::Spokes, 5), effort: 5 }, [
                [122,62,224,255], [109,40,217,255], [109,40,217,255], [167,139,250,255],
                [109,40,217,255], [0,0,0,0], [109,40,217,255], [109,40,217,255],
                [109,40,217,255], [109,40,217,255], [109,40,217,255], [154,129,231,255]]),
            (Spec { pair: ORANGE, pattern: pat(Family::Diagonal, 8), effort: 0 }, [
                [217,119,87,255], [217,119,87,255], [217,119,87,255], [217,119,87,255],
                [216,118,86,71], [0,0,0,0], [216,118,86,71], [216,118,86,71],
                [216,118,86,71], [216,118,86,71], [242,167,120,255], [200,110,82,255]]),
            (Spec { pair: YELLOW, pattern: pat(Family::Dots, 3), effort: 1 }, [
                [217,178,91,255], [217,178,91,255], [180,134,42,255], [217,178,91,255],
                [180,133,39,71], [0,0,0,0], [180,134,42,255], [180,133,39,71],
                [180,133,39,71], [180,133,39,71], [217,178,91,255], [200,165,85,255]]),
            (Spec { pair: ZINC, pattern: pat(Family::Rings, 5), effort: 3 }, [
                [63,63,70,255], [82,82,91,255], [82,82,91,255], [82,82,91,255],
                [63,63,70,255], [0,0,0,0], [63,63,70,255], [63,63,70,255],
                [63,63,70,255], [61,61,68,71], [82,82,91,255], [65,65,73,255]]),
            (Spec { pair: GREEN, pattern: pat(Family::Pie, 13), effort: 4 }, [
                [79,179,107,255], [101,192,129,255], [61,168,90,255], [61,168,90,255],
                [61,168,90,255], [0,0,0,0], [61,168,90,255], [61,168,90,255],
                [61,168,90,255], [61,168,90,255], [101,192,129,255], [57,155,84,255]]),
        ];
        for (spec, want) in cases {
            let img = decode(&render(&spec));
            for ((x, y), w) in pts.iter().zip(want) {
                let got = img.get_pixel(*x, *y).0;
                let within = if w[3] == 255 { 2 } else { 4 };
                let close = got.iter().zip(w).all(|(g, w)| g.abs_diff(w) <= within);
                assert!(
                    close,
                    "{spec:?} at ({x},{y}): got {got:?}, n-way drew {w:?}"
                );
            }
        }
    }

    /// **A group's icon is what n-way's `RenderGroup` draws**: pixels it
    /// printed (689e780, from a copy of `group.go` on 2026-09-30) for three
    /// groups -- one on its automatic spoke, one given hue 205, one graphite
    /// -- within 2 per channel. And it stays under 20,000 bytes at every slot.
    #[test]
    fn a_group_icon_is_what_n_way_draws() {
        let pts = [
            (128, 128),
            (60, 60),
            (200, 90),
            (128, 30),
            (128, 240),
            (0, 0),
            (128, 5),
            (20, 128),
            (236, 128),
            (240, 200),
            (128, 20),
            (16, 128),
        ];
        let cyan = Pair {
            solid: Rgb(0x36, 0xA0, 0xAB),
            partner: Rgb(0x00, 0x81, 0x8C),
        };
        let graphite = Pair {
            solid: Rgb(0x48, 0x48, 0x48),
            partner: Rgb(0x6C, 0x6C, 0x6C),
        };
        #[rustfmt::skip]
        let cases: [(Pair, Pattern, [[u8; 4]; 12]); 3] = [
            (cyan, pat(Family::VStripes, 5), [
                [54,160,171,255], [0,129,140,255], [0,129,140,255], [54,160,171,255],
                [54,160,171,255], [0,0,0,0], [54,160,171,255], [54,160,171,255],
                [54,160,171,255], [0,0,0,0], [54,160,171,255], [0,0,0,0]]),
            (cyan, pat(Family::Pie, 2), [
                [54,160,171,255], [0,129,140,255], [54,160,171,255], [54,160,171,255],
                [54,160,171,255], [0,0,0,0], [54,160,171,255], [0,129,140,255],
                [54,160,171,255], [0,0,0,0], [54,160,171,255], [0,0,0,0]]),
            (graphite, pat(Family::Rings, 2), [
                [72,72,72,255], [108,108,108,255], [108,108,108,255], [108,108,108,255],
                [108,108,108,255], [0,0,0,0], [108,108,108,255], [108,108,108,255],
                [108,108,108,255], [0,0,0,0], [108,108,108,255], [0,0,0,0]]),
        ];
        for (pair, pattern, want) in cases {
            let img = decode(&render_group(pair, pattern));
            for ((x, y), w) in pts.iter().zip(want) {
                let got = img.get_pixel(*x, *y).0;
                let close = got.iter().zip(w).all(|(g, w)| g.abs_diff(w) <= 2);
                assert!(
                    close,
                    "{pattern:?} at ({x},{y}): got {got:?}, n-way drew {w:?}"
                );
            }
        }
        for p in space() {
            let png = render_group(cyan, p);
            assert!(png.len() < 20_000, "{p:?} is {} bytes", png.len());
        }
    }

    /// **Every slot renders, the same spec gives the same bytes, and each
    /// PNG stays inside what dc-core takes without re-encoding** at either
    /// media quality: 512 px and 60,000 bytes for `Balanced`, 256 px and
    /// 20,000 bytes for `Worse` (`constants.rs:156-159`, 322dd11). Past them
    /// it re-encodes, without transparency. At full effort, the ring drawn
    /// all the way round.
    #[test]
    fn every_pattern_renders_small_and_the_same_each_time() {
        let one = Spec {
            pair: PURPLE,
            pattern: pat(Family::Checker, 8),
            effort: 5,
        };
        assert_eq!(render(&one), render(&one));
        for p in space() {
            let png = render(&Spec { pattern: p, ..one });
            assert!(png.len() < 20_000, "{p:?} is {} bytes", png.len());
            let img = decode(&png);
            assert_eq!((img.width(), img.height()), (SIZE, SIZE));
        }
    }

    /// The ring shows effort: 0 and 1 differ.
    #[test]
    fn effort_changes_the_ring() {
        let at = |effort| {
            render(&Spec {
                pair: GREEN,
                pattern: pat(Family::Checker, 2),
                effort,
            })
        };
        assert_ne!(at(0), at(1));
        assert_eq!(effort_ring(Some("low")), 1);
        assert_eq!(effort_ring(Some("max")), 5);
        assert_eq!(effort_ring(Some("ultra")), 5);
        assert_eq!(effort_ring(Some("minimal")), 0);
        assert_eq!(effort_ring(Some("none")), 0);
        assert_eq!(effort_ring(None), 0);
    }
}

/// **The avatar on a real dc-core account** (#635), through [`reconcile`].
#[cfg(test)]
mod on_the_account {
    use super::*;
    use crate::hermetic::Install;
    use crate::state::Assignment;
    use crate::turn::remember_provider;

    /// One provider whose model has no tier, and one whose model is Sonnet.
    const CONFIG: &str = "[providers.plain]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
        model = \"deepseek/deepseek-v4.1-flash\"\n\n\
        [providers.claude]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
        model = \"anthropic/claude-sonnet-5\"\n";

    /// Yuki's two agents, both on the untiered model.
    async fn two_agents(tag: &str, a: &str, b: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &[a, b])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for agent in [a, b] {
            remember_provider(&mut i.st, &InstanceKey::new("yuki", agent), on("plain"));
        }
        i
    }

    fn on(provider: &str) -> Assignment {
        Assignment {
            provider: provider.into(),
            model: None,
        }
    }

    fn record(i: &Install, agent: &str) -> Drawn {
        drawn(&i.home)
            .load()
            .get(&format!("yuki/{agent}"))
            .cloned()
            .unwrap_or_else(|| panic!("no avatar was recorded for {agent}"))
    }

    async fn reconciled(i: &Install) -> usize {
        reconcile(&i.home, &i.st, i.agents_manager()).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unchanged_account_avatar_also_restores_missing_call_video() {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            let i = two_agents("glow-reconcile", "bo1", "bo2").await;
            let key = InstanceKey::new("yuki", "bo1");
            let dir = instance_dir(&i.home, &key);
            std::fs::create_dir_all(&dir).unwrap();
            assert_eq!(reconciled(&i).await, 2);
            let file = dir.join("call-video/pair.vp8");
            crate::call_video::wait_for_test(&i.home);
            std::fs::remove_file(&file).unwrap();
            assert_eq!(reconciled(&i).await, 0);
            crate::call_video::wait_for_test(&i.home);
            assert!(file.is_file());
        })
        .await
        .unwrap();
    }

    /// **Each agent gets an avatar, and a second pass with nothing changed
    /// sets nothing**: setting it again would send the image to every
    /// contact again.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_agent_gets_its_avatar_and_only_once() {
        let i = two_agents("badge-once", "bo1", "bo2").await;
        assert_eq!(reconciled(&i).await, 2);
        for a in ["bo1", "bo2"] {
            let path = i
                .agent(a)
                .1
                .get_config(Config::Selfavatar)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{a} has no avatar"));
            assert!(Path::new(&path).is_file(), "{path}");
            assert_eq!(
                record(&i, a).solid,
                STONE.solid.hex(),
                "an untiered model is Stone"
            );
        }
        assert_eq!(
            reconciled(&i).await,
            0,
            "nothing changed, so nothing was set"
        );
    }

    /// **A model change recolours the avatar and keeps its pattern**, and the
    /// ring follows the effort in `definition.toml`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_change_recolours_and_keeps_the_pattern() {
        let mut i = two_agents("badge-model", "bm1", "bm2").await;
        reconciled(&i).await;
        let before = record(&i, "bm1");
        let key = InstanceKey::new("yuki", "bm1");
        remember_provider(&mut i.st, &key, on("claude"));
        std::fs::create_dir_all(instance_dir(&i.home, &key)).unwrap();
        std::fs::write(
            instance_dir(&i.home, &key).join("definition.toml"),
            "effort = \"max\"\n",
        )
        .unwrap();
        assert_eq!(reconciled(&i).await, 1, "only the agent that changed");
        let after = record(&i, "bm1");
        assert_eq!(after.solid, SAGE.solid.hex(), "sonnet is Sage");
        assert_eq!(
            after.pattern, before.pattern,
            "the pattern stays with the agent"
        );
        assert_eq!(after.effort, 5);
    }

    /// **A colour Yuki picked for an untiered model is that model's colour**
    /// for every agent of his on it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picked_colour_is_used_for_that_model() {
        let i = two_agents("badge-picked", "bp1", "bp2").await;
        colours(&i.home)
            .update(|all| {
                all.entry("yuki".into())
                    .or_default()
                    .insert("deepseek/deepseek-v4.1-flash".into(), "#36a0ab".into());
            })
            .unwrap();
        reconciled(&i).await;
        let want = chosen_pair(Rgb::parse("#36a0ab").unwrap());
        for a in ["bp1", "bp2"] {
            assert_eq!(record(&i, a).solid, want.solid.hex(), "{a}");
            assert_eq!(record(&i, a).partner, want.partner.hex(), "{a}");
        }
    }

    /// **An agent whose pattern another agent already has gets another one**,
    /// whatever their colours, and that agent keeps its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pattern_another_agent_has_is_stepped_past() {
        let i = two_agents("badge-step", "bs1", "bs2").await;
        let hashed = assign(&InstanceKey::new("yuki", "bs1").path(), &[]);
        drawn(&i.home)
            .update(|all| {
                all.insert(
                    "yuki/bs2".into(),
                    Drawn {
                        pattern: hashed,
                        solid: HEATHER.solid.hex(),
                        partner: HEATHER.partner.hex(),
                        effort: 0,
                    },
                );
            })
            .unwrap();
        reconciled(&i).await;
        assert_ne!(record(&i, "bs1").pattern, hashed, "bs1 stepped past bs2's");
        assert_eq!(record(&i, "bs2").pattern, hashed, "bs2 kept its own");
    }

    /// **An agent with no pattern yet holds its hashed slot**, as n-way
    /// counts it: one drawn before it cannot step into that slot. bf0 already
    /// has bf1's hashed slot, and keeps it. So bf1 steps -- past the next
    /// slot too, which is the one the agent drawn after it hashes to.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_not_yet_drawn_keeps_its_hashed_slot() {
        let a = "bf1";
        let slot = |agent: &str| assign(&InstanceKey::new("yuki", agent).path(), &[]);
        let space = space();
        let next = space[(space.iter().position(|p| *p == slot(a)).unwrap() + 1) % space.len()];
        let b = (0..5000)
            .map(|n| format!("bf2x{n}"))
            .find(|b| slot(b) == next)
            .expect("a name that hashes to the slot after bf1's");
        let mut i = Install::new("badge-reserve", &[("yuki", &["bf0", a, &b])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for agent in ["bf0", a, &b] {
            remember_provider(&mut i.st, &InstanceKey::new("yuki", agent), on("plain"));
        }
        drawn(&i.home)
            .update(|all| {
                all.insert(
                    "yuki/bf0".into(),
                    Drawn {
                        pattern: slot(a),
                        solid: STONE.solid.hex(),
                        partner: STONE.partner.hex(),
                        effort: 0,
                    },
                );
            })
            .unwrap();
        reconciled(&i).await;
        assert_eq!(
            record(&i, &b).pattern,
            next,
            "{b} got the slot it hashes to"
        );
        assert_eq!(record(&i, "bf0").pattern, slot(a), "bf0 kept its own");
        let got = record(&i, a).pattern;
        assert!(
            got != slot(a) && got != next,
            "{a} stepped past both: {got:?}"
        );
    }

    /// **An agent whose provider is gone from the config is grey**, with its
    /// pattern, rather than left without an avatar.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_whose_provider_is_gone_is_stone() {
        let mut i = two_agents("badge-gone", "bg1", "bg2").await;
        remember_provider(&mut i.st, &InstanceKey::new("yuki", "bg1"), on("removed"));
        assert_eq!(reconciled(&i).await, 2);
        assert_eq!(record(&i, "bg1").solid, STONE.solid.hex());
    }

    /// **An account that lost its avatar gets it again**, though the record
    /// says it was set.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_account_that_lost_its_avatar_gets_it_again() {
        let i = two_agents("badge-lost", "bl1", "bl2").await;
        reconciled(&i).await;
        i.agent("bl1")
            .1
            .set_config(Config::Selfavatar, None)
            .await
            .unwrap();
        assert_eq!(reconciled(&i).await, 1);
    }

    /// **A link planted at the avatar's file is not written through.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_at_the_avatar_file_is_not_written_through() {
        let i = two_agents("badge-link", "bk1", "bk2").await;
        let dir = i.home.join("badges").join("yuki");
        std::fs::create_dir_all(&dir).unwrap();
        let secret = i.home.join("secret.txt");
        std::fs::write(&secret, "SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, dir.join("bk1.png")).unwrap();
        reconciled(&i).await;
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "SECRET");
        assert!(std::fs::symlink_metadata(dir.join("bk1.png"))
            .unwrap()
            .is_file());
    }
}

/// **Painting a group's icon** on real dc-core accounts (#643).
#[cfg(test)]
mod a_groups_icon {
    use super::*;
    use crate::hermetic::Install;
    use deltachat::chat;

    type Rt = std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Yuki's group with `agent` in it, in use, as the agent's account sees it.
    async fn a_group(tag: &str, agent: &str) -> (Install, ChatId, String) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        i.answer_with(|_, _| std::sync::Arc::new(crate::hermetic::Says::new("")) as Rt);
        let yukis = i.group("yuki", "the room", &[agent]).await;
        i.says("yuki", yukis, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let account = i.agent(agent).0.account;
        let theirs = arrived
            .iter()
            .find(|a| a.account == Some(account))
            .expect("the agent's copy")
            .chat_id;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), yukis)
            .await
            .unwrap()
            .grpid;
        (i, theirs, grpid)
    }

    /// **Painted, recorded, and not set again when nothing changed**: setting
    /// it again would tell every member the image changed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_is_painted_and_not_again_when_unchanged() {
        let (i, chat, grpid) = a_group("paint-once", "pg1").await;
        let ctx = i.agent("pg1").1;
        assert!(
            paint_group(&i.home, &ctx, chat, &grpid, PaintColour::Auto, None)
                .await
                .unwrap()
        );
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!(rec.source, Picked::Auto);
        assert!(
            matches!(rec.colour, GroupColour::Palette(_)),
            "one of the 14, by name"
        );
        assert!(chat::Chat::load_from_db(&ctx, chat)
            .await
            .unwrap()
            .get_profile_image(&ctx)
            .await
            .unwrap()
            .is_some());
        // The group is in use, so setting its image queues a notice to every
        // member: the outgoing queue is what a repeat would cost.
        let queued = || async { i.sent_from(&ctx).await };
        let before = queued().await;
        assert!(
            !paint_group(&i.home, &ctx, chat, &grpid, PaintColour::Keep, None)
                .await
                .unwrap(),
            "the same image is not set again"
        );
        assert_eq!(queued().await, before, "and no notice was queued");
        // Any of the 14 but the one Auto recorded: its grpid is random, and
        // about one run in 14 Auto already painted it the colour chosen, which
        // would draw the same image and rightly not be set.
        let chosen = Warm::ALL
            .iter()
            .map(|w| GroupColour::Palette(*w))
            .find(|c| *c != rec.colour)
            .unwrap();
        assert!(paint_group(
            &i.home,
            &ctx,
            chat,
            &grpid,
            PaintColour::Chosen(chosen),
            None
        )
        .await
        .unwrap());
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!((rec.colour, rec.source), (chosen, Picked::Chosen));
        // Any pattern but the group's own: its grpid is random, and about one
        // run in 24 its own pattern is dots 3, which would draw the same image
        // and rightly not be set.
        let dots = [3, 5]
            .map(|count| Pattern {
                family: Family::Dots,
                count,
            })
            .into_iter()
            .find(|p| *p != group_look(&grpid).1)
            .unwrap();
        assert!(
            paint_group(&i.home, &ctx, chat, &grpid, PaintColour::Keep, Some(dots))
                .await
                .unwrap()
        );
        assert!(
            !paint_group(&i.home, &ctx, chat, &grpid, PaintColour::Keep, None)
                .await
                .unwrap(),
            "keeping keeps the chosen colour and pattern"
        );
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!(
            (rec.colour, rec.source, rec.pattern),
            (chosen, Picked::Chosen, Some(dots))
        );
    }

    /// **A group nothing has been said in is painted without a message**:
    /// the image goes with the first one. What `create_group` relies on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_group_is_painted_without_a_message() {
        let i = Install::new("paint-new", &[("yuki", &["pn1"])]).await;
        let ctx = i.agent("pn1").1;
        let yuki = deltachat::contact::Contact::lookup_id_by_addr(
            &ctx,
            &crate::hermetic::address("yuki"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Yuki is the agent's contact");
        let made = chat::create_group(&ctx, "made by an agent").await.unwrap();
        chat::add_contact_to_chat(&ctx, made, yuki).await.unwrap();
        let grpid = chat::Chat::load_from_db(&ctx, made).await.unwrap().grpid;
        let queued = || async { i.sent_from(&ctx).await };
        assert_eq!(queued().await, 0);
        assert!(
            paint_group(&i.home, &ctx, made, &grpid, PaintColour::Auto, None)
                .await
                .unwrap()
        );
        assert_eq!(queued().await, 0, "nothing sent for the image");
        chat::send_text_msg(&ctx, made, "here we are".into())
            .await
            .unwrap();
        assert_eq!(queued().await, 1, "the first message, carrying it");
    }

    /// **The next group gets the least-used of the 14** (#1868): an old
    /// record's hue counts as its nearest, an old grey as Stone, and a group
    /// repainted with `default` doesn't count its own record.
    #[test]
    fn the_next_group_gets_the_least_used_of_the_14() {
        let rec = |colour| GroupIcon {
            colour,
            source: Picked::Auto,
            pattern: None,
            png: String::new(),
        };
        let mut all = std::collections::BTreeMap::new();
        for w in Warm::ALL
            .iter()
            .filter(|w| !matches!(w, Warm::Lake | Warm::Teal | Warm::Stone))
        {
            all.insert(w.name().to_string(), rec(GroupColour::Palette(*w)));
        }
        all.insert("old-cyan".into(), rec(GroupColour::Hue(205)));
        all.insert("old-grey".into(), rec(GroupColour::Neutral(Neutral::Grey)));
        assert_eq!(
            auto_colour(&all, "newcomer"),
            GroupColour::Palette(Warm::Lake),
            "the one of the 14 nobody holds: hue 205 holds Teal, the grey Stone"
        );
        all.insert("lake".into(), rec(GroupColour::Palette(Warm::Lake)));
        let (preferred, _) = group_look("newcomer");
        assert_eq!(
            auto_colour(&all, "newcomer"),
            GroupColour::Palette(Warm::ALL[preferred]),
            "every one held once: the one its grpid prefers"
        );
        let me = (0..100)
            .map(|n| format!("me{n}"))
            .find(|g| group_look(g).0 != Warm::Plum.index())
            .unwrap();
        let mut thirteen = std::collections::BTreeMap::new();
        for w in Warm::ALL.iter().filter(|w| **w != Warm::Plum) {
            thirteen.insert(w.name().to_string(), rec(GroupColour::Palette(*w)));
        }
        thirteen.insert(me.clone(), rec(GroupColour::Palette(Warm::Plum)));
        assert_eq!(
            auto_colour(&thirteen, &me),
            GroupColour::Palette(Warm::Plum),
            "its own is free"
        );
    }

    /// n-way's hue 205, as the harness painted a group before #1868.
    const OLD_CYAN: Pair = Pair {
        solid: Rgb(0x36, 0xA0, 0xAB),
        partner: Rgb(0x00, 0x81, 0x8C),
    };

    /// `png` set as `chat`'s image, as the harness or a person sets one.
    async fn set_image(i: &Install, ctx: &Context, chat: ChatId, grpid: &str, png: &[u8]) {
        let dir = i.home.join("groups").join(ConvId(grpid.into()).slug());
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_in_agent_dir(&dir, "icon.png", png).unwrap();
        crate::dc::set_chat_image(ctx, chat, &path.to_string_lossy())
            .await
            .unwrap();
    }

    /// **A group as the harness painted it before #1868**: hue 205, its image
    /// set and recorded. Returns the image.
    async fn painted_before(i: &Install, ctx: &Context, chat: ChatId, grpid: &str) -> Vec<u8> {
        let png = render_group(OLD_CYAN, group_look(grpid).1);
        set_image(i, ctx, chat, grpid, &png).await;
        group_icons(&i.home)
            .update(|all| {
                all.insert(
                    grpid.to_string(),
                    GroupIcon {
                        colour: GroupColour::Hue(205),
                        source: Picked::Auto,
                        pattern: None,
                        png: sha256_hex(&png),
                    },
                );
            })
            .unwrap();
        png
    }

    async fn image_of(ctx: &Context, chat: ChatId) -> Vec<u8> {
        let at = chat::Chat::load_from_db(ctx, chat)
            .await
            .unwrap()
            .get_profile_image(ctx)
            .await
            .unwrap()
            .expect("an image");
        std::fs::read(at).unwrap()
    }

    /// **The one repaint in the 14** (#1868; Yuki, 22 Nov 2026): every group
    /// whose image is still ours is painted again -- its pattern kept, its
    /// hue as the nearest of the 14 -- with one notice; a group whose image
    /// someone set by hand is left alone; and a second boot changes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_one_repaint_paints_every_group_still_ours_once_and_leaves_a_hand_set_image() {
        let (i, ours, grpid) = a_group("repaint-once", "rp1").await;
        let ctx = i.agent("rp1").1;
        let before = painted_before(&i, &ctx, ours, &grpid).await;
        // A second group, its image set by a person since it was painted.
        let yukis = i.group("yuki", "the other room", &["rp1"]).await;
        i.says("yuki", yukis, "hi").await;
        let arrived = i.deliver().await;
        let theirs = arrived
            .iter()
            .find(|a| a.account == Some(i.agent("rp1").0.account) && a.chat_id != ours)
            .expect("the agent's copy")
            .chat_id;
        let other = chat::Chat::load_from_db(&ctx, theirs).await.unwrap().grpid;
        painted_before(&i, &ctx, theirs, &other).await;
        let by_hand = render_group(
            Warm::Plum.pair(),
            Pattern {
                family: Family::Checker,
                count: 13,
            },
        );
        set_image(&i, &ctx, theirs, &other, &by_hand).await;
        let hand_record = group_icons(&i.home).load()[&other].clone();

        let queued = || async { i.sent_from(&ctx).await };
        let sent = queued().await;
        assert_eq!(
            repaint_groups_once(Here::new(&i.home, &i.accounts, &i.st)).await,
            1
        );
        let now = image_of(&ctx, ours).await;
        assert_ne!(now, before, "repainted");
        assert_eq!(
            now,
            render_group(Warm::Teal.pair(), group_look(&grpid).1),
            "Teal, its pattern kept"
        );
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!(
            (rec.colour, rec.source),
            (GroupColour::Palette(Warm::Teal), Picked::Auto)
        );
        assert_eq!(rec.png, sha256_hex(&now));
        assert_eq!(
            queued().await,
            sent + 1,
            "one notice, in the group repainted"
        );
        assert_eq!(
            image_of(&ctx, theirs).await,
            by_hand,
            "the image set by hand stays"
        );
        assert_eq!(group_icons(&i.home).load()[&other], hand_record);

        assert_eq!(
            repaint_groups_once(Here::new(&i.home, &i.accounts, &i.st)).await,
            0,
            "a second pass changes nothing"
        );
        assert_eq!(image_of(&ctx, ours).await, now);
        assert_eq!(queued().await, sent + 1, "and sends nothing");
        let done = repainted(&i.home).load();
        assert!(done.contains(&grpid) && done.contains(&other), "{done:?}");
    }
}

/// **`change_icon`'s requests carried out** on real dc-core accounts (#645).
#[cfg(test)]
mod change_icon_carried_out {
    use super::*;
    use crate::hermetic::Install;
    use crate::rooms::seat_of;
    use crate::state::Assignment;
    use crate::turn::remember_provider;
    use deltachat::chat;
    use vilago_core::icons::{Ask, ColourAsk, Icons, PatternAsk};

    type Rt = std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>;

    const CONFIG: &str = "[providers.plain]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
        model = \"deepseek/deepseek-v4.1-flash\"\n";

    fn ask(i: &Install, agent: &str, conv: &ConvId, a: Ask) {
        Icons::open(&i.home)
            .unwrap()
            .request(
                &vilago_core::HumanId("yuki".into()),
                &vilago_core::AgentId(agent.into()),
                conv,
                &vilago_core::TurnId("t".into()),
                a,
            )
            .unwrap();
    }

    /// **A group's colour and pattern change as asked**, from the asking
    /// agent's account, and the request is carried out once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_groups_colour_and_pattern_change() {
        let mut i = Install::new("ci-group-done", &[("yuki", &["cg1"])]).await;
        i.answer_with(|_, _| std::sync::Arc::new(crate::hermetic::Says::new("")) as Rt);
        let yukis = i.group("yuki", "the room", &["cg1"]).await;
        i.says("yuki", yukis, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), yukis)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid.clone());
        ask(
            &i,
            "cg1",
            &conv,
            Ask::Group {
                colour: Some(ColourAsk::Colour(GroupColour::Hue(240))),
                pattern: Some(PatternAsk::Another),
            },
        );
        carry_out_icon_requests(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!(
            (rec.colour, rec.source),
            (GroupColour::Palette(Warm::Sky), Picked::Chosen),
            "an old ask's hue, kept as the nearest of the 14"
        );
        let own = group_look(&grpid).1;
        let slots = space();
        let next = slots[(slots.iter().position(|p| *p == own).unwrap() + 1) % slots.len()];
        assert_eq!(
            rec.pattern,
            Some(next),
            "`another` is the slot after its own"
        );
        assert!(
            Icons::open(&i.home).unwrap().claim().unwrap().is_empty(),
            "done once"
        );

        // `default` goes back to the automatic colour, and keeps the pattern.
        ask(
            &i,
            "cg1",
            &conv,
            Ask::Group {
                colour: Some(ColourAsk::Default),
                pattern: None,
            },
        );
        carry_out_icon_requests(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let rec = group_icons(&i.home).load()[&grpid].clone();
        assert_eq!(rec.source, Picked::Auto);
        assert_eq!(rec.pattern, Some(next));
    }

    /// **An agent's own pattern, chosen in its one-to-one, is what `reconcile`
    /// draws**, and stays through the next pass.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_chosen_pattern_is_drawn() {
        let mut i = Install::new("ci-own", &[("yuki", &["co1", "co2"])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for a in ["co1", "co2"] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", a),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "co1")).unwrap();
        ask(
            &i,
            "co1",
            &seat,
            Ask::Own {
                pattern: PatternAsk::Family(Family::Rings),
            },
        );
        carry_out_icon_requests(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let chose = choices(&i.home).load()["yuki/co1"];
        assert_eq!(chose.family, Family::Rings);
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            1,
            "drawn"
        );
        assert_eq!(drawn(&i.home).load()["yuki/co1"].pattern, chose);
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "and kept"
        );
    }

    /// **A choice never takes a pattern another agent has**: asked for rings,
    /// with co2 wearing the first rings, co1 gets the next.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_choice_skips_another_agents_pattern() {
        let mut i = Install::new("ci-skip", &[("yuki", &["cs1", "cs2"])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for a in ["cs1", "cs2"] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", a),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        let rings2 = Pattern {
            family: Family::Rings,
            count: 2,
        };
        drawn(&i.home)
            .update(|all| {
                all.insert(
                    "yuki/cs2".into(),
                    Drawn {
                        pattern: rings2,
                        solid: STONE.solid.hex(),
                        partner: STONE.partner.hex(),
                        effort: 0,
                    },
                );
            })
            .unwrap();
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "cs1")).unwrap();
        ask(
            &i,
            "cs1",
            &seat,
            Ask::Own {
                pattern: PatternAsk::Family(Family::Rings),
            },
        );
        carry_out_icon_requests(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let chose = choices(&i.home).load()["yuki/cs1"];
        assert_eq!(chose.family, Family::Rings);
        assert_ne!(chose, rings2, "cs2 wears that one");
    }

    /// **`another` and a family never give back the pattern an agent already
    /// has**: when every other slot of its family is taken, the ask fails
    /// rather than "changing" it to what it was.
    #[test]
    fn a_new_pattern_is_never_the_current_one() {
        let dots = |count| Pattern {
            family: Family::Dots,
            count,
        };
        assert_eq!(
            candidates(dots(3), PatternAsk::Family(Family::Dots)),
            vec![dots(5), dots(2)],
            "the next counts round, never dots 3 itself"
        );
        let another = candidates(dots(3), PatternAsk::Another);
        assert_eq!(another.len(), 34, "every slot but its own");
        assert!(!another.contains(&dots(3)));
    }

    /// **A claim a run never finished is failed at boot**, not done again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claim_cut_short_is_failed_at_boot() {
        let i = Install::new("ci-boot", &[("yuki", &["cb1"])]).await;
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "cb1")).unwrap();
        ask(
            &i,
            "cb1",
            &seat,
            Ask::Own {
                pattern: PatternAsk::Another,
            },
        );
        let icons = Icons::open(&i.home).unwrap();
        assert_eq!(
            icons.claim().unwrap().len(),
            1,
            "claimed, then the process stopped"
        );
        fail_unfinished_icon_requests(&i.home).unwrap();
        assert!(icons.unfinished().unwrap().is_empty());
        carry_out_icon_requests(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(choices(&i.home).load().is_empty(), "not done after all");
    }
}

/// **A picture in place of the drawn icon** (#846): checked, kept, set, and
/// switched back from; and the exact pattern the icon page asks for.
#[cfg(test)]
mod a_picture {
    use super::*;
    use crate::hermetic::Install;
    use crate::state::Assignment;
    use crate::turn::remember_provider;
    use base64::Engine as _;

    const CONFIG: &str = "[providers.plain]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
        model = \"deepseek/deepseek-v4.1-flash\"\n";

    async fn two_agents(tag: &str, a: &str, b: &str) -> Install {
        let mut i = Install::new(tag, &[("yuki", &[a, b])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for agent in [a, b] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", agent),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        i
    }

    /// A photo-like JPEG of `w`×`h`: a gradient with some noise, so it does
    /// not compress to nothing.
    fn a_jpeg(w: u32, h: u32, quality: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            let n = ((x * 7919 + y * 104729) % 37) as u8;
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128u8.wrapping_add(n)])
        });
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(&img)
            .unwrap();
        out
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// **What is kept is a re-encoded square JPEG in bounds**, and anything
    /// else is refused -- before its pixels are decoded where the header
    /// already says no.
    #[test]
    fn a_picture_is_checked_and_re_encoded() {
        let kept = check_picture(&b64(&a_jpeg(256, 256, 60))).unwrap();
        assert!(kept.len() <= PICTURE_MAX, "{}", kept.len());
        let back = image::load_from_memory_with_format(&kept, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (256, 256));
        // A smaller square is scaled to the avatar's side.
        let small = check_picture(&b64(&a_jpeg(128, 128, 80))).unwrap();
        let back = image::load_from_memory_with_format(&small, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(back.width(), 256);

        let refused = |b: &str| format!("{:#}", check_picture(b).unwrap_err());
        assert!(refused(&b64(&a_jpeg(256, 200, 60))).contains("not square"));
        assert!(refused(&b64(&a_jpeg(300, 300, 30))).contains("at most 256 px"));
        assert!(refused("not base64 at all!").contains("did not arrive whole"));
        assert!(refused(&"A".repeat(PICTURE_B64_MAX + 4)).contains("larger than"));
        let png = {
            let mut out = Vec::new();
            image::RgbImage::new(64, 64)
                .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        assert!(refused(&b64(&png)).contains("not a JPEG"));
        // A header declaring 60000×60000 is refused by its size, not decoded.
        let mut huge = a_jpeg(16, 16, 80);
        let sof = huge
            .windows(2)
            .position(|w| w == [0xFF, 0xC0])
            .expect("a baseline JPEG has SOF0");
        huge[sof + 5..sof + 9].copy_from_slice(&[0xEA, 0x60, 0xEA, 0x60]);
        assert!(refused(&b64(&huge)).contains("at most 256 px"));
    }

    /// **EXIF does not survive** (#846): a picture carrying a GPS-shaped EXIF
    /// segment comes back without one.
    #[test]
    fn a_pictures_exif_is_gone() {
        let jpeg = a_jpeg(256, 256, 60);
        let mut app1 = vec![0xFF, 0xE1, 0x00, 0x16];
        app1.extend_from_slice(b"Exif\0\0GPSLatitude=51.5");
        let mut with = jpeg[..2].to_vec();
        with.extend_from_slice(&app1);
        with.extend_from_slice(&jpeg[2..]);
        assert!(
            with.windows(4).any(|w| w == b"Exif"),
            "the fixture has EXIF"
        );
        let kept = check_picture(&b64(&with)).unwrap();
        assert!(!kept.windows(4).any(|w| w == b"Exif"), "EXIF survived");
        assert!(!kept.windows(3).any(|w| w == b"GPS"), "GPS survived");
    }

    /// **An exact slot is taken as asked or refused** (#846), through the one
    /// rule `change_icon` uses too.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exact_pattern_is_taken_or_refused() {
        let i = two_agents("picture-exact", "pe1", "pe2").await;
        let (one, two) = (
            InstanceKey::new("yuki", "pe1"),
            InstanceKey::new("yuki", "pe2"),
        );
        let rings2 = Pattern {
            family: Family::Rings,
            count: 2,
        };
        assert_eq!(
            choose_pattern(
                &i.home,
                &i.st.registry,
                &one,
                vilago_core::icons::PatternAsk::Exact(rings2)
            )
            .unwrap(),
            rings2
        );
        let e = format!(
            "{:#}",
            choose_pattern(
                &i.home,
                &i.st.registry,
                &two,
                vilago_core::icons::PatternAsk::Exact(rings2)
            )
            .unwrap_err()
        );
        assert!(e.contains("rings:2 is another agent's"), "{e}");
        let bad = Pattern {
            family: Family::Dots,
            count: 200,
        };
        let e = format!(
            "{:#}",
            choose_pattern(
                &i.home,
                &i.st.registry,
                &two,
                vilago_core::icons::PatternAsk::Exact(bad)
            )
            .unwrap_err()
        );
        assert!(e.contains("dots:200 is not a pattern"), "{e}");
        // Asking again for the one it has keeps it.
        assert_eq!(
            choose_pattern(
                &i.home,
                &i.st.registry,
                &one,
                vilago_core::icons::PatternAsk::Exact(rings2)
            )
            .unwrap(),
            rings2
        );
        // Everything the harness refuses is listed: the choice, and each
        // agent's slot.
        let taken = taken_slots(&i.home, &i.st.registry);
        assert!(taken.contains(&"rings:2".to_string()), "{taken:?}");
        assert!(
            taken.contains(&assign(&two.path(), &[]).slot_name()),
            "an undrawn agent's hashed slot is reserved: {taken:?}"
        );
    }

    /// **After #1868 each drawn avatar is drawn again once, in the 14, and
    /// one showing its person's picture is left as it is** (Yuki, 22 Nov
    /// 2026): what each agent's contacts see is one avatar change.
    #[tokio::test(flavor = "multi_thread")]
    async fn after_the_palette_a_drawn_avatar_is_redrawn_once_and_a_picture_is_not() {
        let i = two_agents("warm-agents", "wa1", "wa2").await;
        let (drawn_one, pictured) = (
            InstanceKey::new("yuki", "wa1"),
            InstanceKey::new("yuki", "wa2"),
        );
        let kept = check_picture(&b64(&a_jpeg(256, 256, 60))).unwrap();
        let sha = keep_picture(&i.home, &pictured, &kept).unwrap();
        pictures(&i.home)
            .update(|all| {
                all.insert(pictured.to_string(), Picture { on: true, sha });
            })
            .unwrap();
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 2);
        // As the harness drew wa1 before #1868: n-way's grey.
        drawn(&i.home)
            .update(|all| {
                let d = all.get_mut(&drawn_one.to_string()).unwrap();
                d.solid = "#7f7f7f".into();
                d.partner = "#595959".into();
            })
            .unwrap();
        let avatar = |a: &'static str| {
            let ctx = i.agent(a).1;
            async move { ctx.get_config(Config::Selfavatar).await.unwrap() }
        };
        let picture_before = (
            avatar("wa2").await,
            drawn(&i.home).load()[&pictured.to_string()].clone(),
        );
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            1,
            "the drawn one, redrawn"
        );
        let now = drawn(&i.home).load()[&drawn_one.to_string()].clone();
        assert_eq!(
            (now.solid, now.partner),
            (STONE.solid.hex(), STONE.partner.hex())
        );
        assert_eq!(
            (
                avatar("wa2").await,
                drawn(&i.home).load()[&pictured.to_string()].clone()
            ),
            picture_before,
            "the picture, untouched"
        );
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "once"
        );
    }

    /// **A picture on is the avatar; switching back draws the same drawn icon;
    /// a reverted harness would not keep the picture** (#846).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_is_set_and_switched_back_from() {
        let i = two_agents("picture-on", "po1", "po2").await;
        let key = InstanceKey::new("yuki", "po1");
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let before = drawn(&i.home).load()[&key.to_string()].clone();

        let kept = check_picture(&b64(&a_jpeg(256, 256, 60))).unwrap();
        let sha = keep_picture(&i.home, &key, &kept).unwrap();
        assert!(picture_path(&i.home, &key, &sha).is_file());
        pictures(&i.home)
            .update(|all| {
                all.insert(
                    key.to_string(),
                    Picture {
                        on: true,
                        sha: sha.clone(),
                    },
                );
            })
            .unwrap();
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 1);
        let avatar = i
            .agent("po1")
            .1
            .get_config(Config::Selfavatar)
            .await
            .unwrap()
            .unwrap();
        let set = std::fs::read(&avatar).unwrap();
        let img = image::load_from_memory(&set).unwrap();
        assert_eq!((img.width(), img.height()), (256, 256));
        assert!(set.len() <= PICTURE_MAX);
        let rec = drawn(&i.home).load()[&key.to_string()].clone();
        assert_eq!(rec.solid, format!("picture:{}", &sha[..12]));
        assert_eq!(
            rec.pattern, before.pattern,
            "the set-aside slot is still held"
        );
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "set twice"
        );

        // **A reverted harness** reads the record as a plain `Drawn`, and it
        // equals no drawn spec, so the drawn icon would be set.
        let as_old: Drawn = serde_json::from_value(serde_json::to_value(&rec).unwrap()).unwrap();
        assert_ne!(as_old, before, "a revert would keep the picture");

        pictures(&i.home)
            .update(|all| all.get_mut(&key.to_string()).unwrap().on = false)
            .unwrap();
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 1);
        assert_eq!(
            drawn(&i.home).load()[&key.to_string()],
            before,
            "switching back draws exactly what was there"
        );
    }

    /// **A pattern chosen while the picture is on is recorded, not set**
    /// (j3 on #861): the avatar looks the same, and setting it would send it
    /// to every contact again. A switch back then draws the new pattern.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pattern_chosen_under_a_picture_is_kept_not_set() {
        let i = two_agents("picture-pattern", "pp1", "pp2").await;
        let key = InstanceKey::new("yuki", "pp1");
        let kept = check_picture(&b64(&a_jpeg(256, 256, 60))).unwrap();
        let sha = keep_picture(&i.home, &key, &kept).unwrap();
        pictures(&i.home)
            .update(|all| {
                all.insert(
                    key.to_string(),
                    Picture {
                        on: true,
                        sha: sha.clone(),
                    },
                );
            })
            .unwrap();
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let free = space()
            .into_iter()
            .find(|p| !taken_slots(&i.home, &i.st.registry).contains(&p.slot_name()))
            .unwrap();
        choose_pattern(
            &i.home,
            &i.st.registry,
            &key,
            vilago_core::icons::PatternAsk::Exact(free),
        )
        .unwrap();
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "set again"
        );
        assert_eq!(drawn(&i.home).load()[&key.to_string()].pattern, free);
    }

    /// **A hand-edited record is not a picture, and does not panic the tick**
    /// (j3 on #861): a sha that is not 64 hex characters is passed over.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_record_that_is_not_a_sha_is_passed_over() {
        let i = two_agents("picture-bad-sha", "pb1", "pb2").await;
        let key = InstanceKey::new("yuki", "pb1");
        pictures(&i.home)
            .update(|all| {
                all.insert(
                    key.to_string(),
                    Picture {
                        on: true,
                        sha: "éééééééééééé".into(),
                    },
                );
            })
            .unwrap();
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            2,
            "drawn instead"
        );
        assert!(drawn(&i.home).load()[&key.to_string()]
            .solid
            .starts_with('#'));
        assert!(picture_fits(
            &check_picture(&b64(&a_jpeg(256, 256, 60))).unwrap(),
            STONE,
            3
        ));
    }

    /// **A picture whose file is gone keeps the current avatar** and sets
    /// nothing: a fallback would send the avatar to everyone twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_picture_keeps_the_avatar() {
        let i = two_agents("picture-gone", "pg1", "pg2").await;
        let key = InstanceKey::new("yuki", "pg1");
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let was = i
            .agent("pg1")
            .1
            .get_config(Config::Selfavatar)
            .await
            .unwrap();
        pictures(&i.home)
            .update(|all| {
                all.insert(
                    key.to_string(),
                    Picture {
                        on: true,
                        sha: "0".repeat(64),
                    },
                );
            })
            .unwrap();
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 0);
        assert_eq!(
            i.agent("pg1")
                .1
                .get_config(Config::Selfavatar)
                .await
                .unwrap(),
            was
        );
    }
}

/// **The Tasks app draws what this draws** (#846): sampled pixels of ten
/// badges -- a tier, a chosen colour and grey, every family once -- kept in
/// the app's fixtures, which the app's own test renders and compares. Run
/// with `VILAGO_WRITE_BADGE_SAMPLES=1` to rewrite them after a deliberate
/// change to the drawing; otherwise a drift fails here.
#[cfg(test)]
mod the_apps_renderer_is_pinned {
    use super::*;

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vilago-board/test/fixtures/badge-samples.json"
    );

    fn specs() -> Vec<Spec> {
        let chosen = chosen_pair(Rgb::parse("#36a0ab").unwrap());
        let pairs = [SAGE, chosen, STONE];
        Family::ALL
            .iter()
            .enumerate()
            .map(|(i, &family)| Spec {
                pair: pairs[i % 3],
                pattern: Pattern {
                    family,
                    count: family.counts()[i % family.counts().len()],
                },
                effort: (i % 6) as u8,
            })
            .chain([
                Spec {
                    pair: chosen,
                    pattern: Pattern {
                        family: Family::Pie,
                        count: 13,
                    },
                    effort: 5,
                },
                Spec {
                    pair: SAGE,
                    pattern: Pattern {
                        family: Family::Diagonal,
                        count: 13,
                    },
                    effort: 0,
                },
            ])
            .collect()
    }

    fn samples() -> serde_json::Value {
        let all: Vec<serde_json::Value> = specs()
            .iter()
            .map(|spec| {
                let img =
                    image::load_from_memory_with_format(&render(spec), image::ImageFormat::Png)
                        .unwrap()
                        .to_rgba8();
                // A 16×16 grid at (16i + 8, 16j + 8), row by row, each
                // pixel as `rrggbbaa`.
                let mut pts = String::new();
                for gy in 0..16u32 {
                    for gx in 0..16u32 {
                        let p = img.get_pixel(gx * 16 + 8, gy * 16 + 8).0;
                        pts.push_str(&format!("{:02x}{:02x}{:02x}{:02x}", p[0], p[1], p[2], p[3]));
                    }
                }
                serde_json::json!({
                    "solid": spec.pair.solid.hex(), "partner": spec.pair.partner.hex(),
                    "family": spec.pattern.family, "count": spec.pattern.count,
                    "effort": spec.effort, "samples": pts,
                })
            })
            .collect();
        serde_json::Value::Array(all)
    }

    #[test]
    fn the_fixture_is_what_render_draws() {
        let now = samples();
        if std::env::var_os("VILAGO_WRITE_BADGE_SAMPLES").is_some() {
            std::fs::write(FIXTURE, serde_json::to_string(&now).unwrap() + "\n").unwrap();
        }
        let kept: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(FIXTURE).expect("the fixture")).unwrap();
        assert_eq!(
            kept, now,
            "render drew something else: rewrite the fixture on purpose"
        );
    }
}

#[cfg(test)]
mod an_envoys_half_and_half {
    use super::*;
    use crate::hermetic::Install;
    use crate::state::Assignment;
    use crate::turn::remember_provider;

    const CONFIG: &str = "[providers.plain]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
        model = \"deepseek/deepseek-v4.1-flash\"\n";

    /// **An envoy with a group shows it, half and half** (#971 dedicated
    /// envoys, design §4; Yuki's pick A): recorded as a split and set once,
    /// and set again when its group's picture changes. j1 keeps its icon.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_with_a_group_shows_it_half_and_half() {
        let mut i = Install::new("badge-split", &[("yuki", &["j1", "e1"]), ("sam", &[])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for a in ["j1", "e1"] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", a),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e1")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), trip).await.unwrap().grpid;
        crate::envoy_group::claim(&i.home, &InstanceKey::new("yuki", "e1"), &grpid).unwrap();
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let first = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(first.solid.starts_with("split:"), "{first:?}");
        assert!(!drawn(&i.home).load()["yuki/j1"].solid.starts_with("split:"));
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "set once"
        );
        let pic = i.home.join("trip.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([10, 200, 10]))
            .save(&pic)
            .unwrap();
        deltachat::chat::set_chat_profile_image(i.person("yuki"), trip, &pic.to_string_lossy())
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            1,
            "set again for Trip's picture"
        );
        assert_ne!(drawn(&i.home).load()["yuki/e1"].solid, first.solid);
    }

    /// **Its 50/50 is drawn before its group reaches it** (PR 3's review,
    /// I2): a new envoy's hello goes out first, so the left half is drawn
    /// from the group's own look, not left for a chat that isn't there yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_split_is_drawn_before_its_group_reaches_it() {
        let mut i = Install::new("badge-split-early", &[("yuki", &["j1", "e1"])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for a in ["j1", "e1"] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", a),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e1")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        crate::envoy_group::claim(
            &i.home,
            &InstanceKey::new("yuki", "e1"),
            "a-group-not-here-yet",
        )
        .unwrap();
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let all = drawn(&i.home).load();
        let e1 = all.get("yuki/e1").expect("e1's avatar was set");
        assert!(e1.solid.starts_with("split:"), "{e1:?}");
    }

    fn e1() -> InstanceKey {
        InstanceKey::new("yuki", "e1")
    }

    /// Yuki's j1 and his envoy e1, in Trip with Sam, and Trip e1's group when
    /// `claimed`; the install, Trip, and its grpid.
    async fn e1_in_trip(tag: &str, claimed: bool) -> (Install, ChatId, String) {
        let mut i = Install::new(tag, &[("yuki", &["j1", "e1"]), ("sam", &[])]).await;
        std::fs::write(i.home.join("config.toml"), CONFIG).unwrap();
        for a in ["j1", "e1"] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new("yuki", a),
                Assignment {
                    provider: "plain".into(),
                    model: None,
                },
            );
        }
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e1")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        let trip = i.group("yuki", "Trip", &["e1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), trip).await.unwrap().grpid;
        if claimed {
            crate::envoy_group::claim(&i.home, &e1(), &grpid).unwrap();
        }
        (i, trip, grpid)
    }

    /// Trip given a picture, and e1's copy of it then made `bytes`, as a
    /// member's own client could send it: dc-core keeps a group's picture as
    /// it arrived.
    async fn trips_picture_is(i: &Install, trip: ChatId, grpid: &str, bytes: &[u8]) {
        let pic = i.home.join("trip.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([10, 200, 10]))
            .save(&pic)
            .unwrap();
        deltachat::chat::set_chat_profile_image(i.person("yuki"), trip, &pic.to_string_lossy())
            .await
            .unwrap();
        i.deliver().await;
        let (_, ec) = i.agent("e1");
        let chat = crate::rooms::find_by_grpid(&ec, grpid)
            .await
            .unwrap()
            .unwrap();
        let blob = crate::dc::chat(&ec, chat)
            .await
            .unwrap()
            .get_profile_image(&ec)
            .await
            .unwrap()
            .expect("Trip's picture on e1's account");
        std::fs::write(blob, bytes).unwrap();
    }

    /// How many group pictures this install decoded.
    fn decoded(i: &Install) -> usize {
        super::state(&i.home)
            .decoded
            .lock()
            .unwrap()
            .iter()
            .filter(|h| **h == i.home)
            .count()
    }

    /// **A picture it can't use is recorded, and not tried again** (deploy's
    /// review of #1163, B1 and M7): an ICO as Trip's picture is unfit, its
    /// avatar kept, and the next tick doesn't read it again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_it_cant_use_is_recorded_and_not_tried_again() {
        let (i, trip, grpid) = e1_in_trip("badge-split-unfit", true).await;
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let ico = crate::media::reading_a_picture::ico();
        trips_picture_is(&i, trip, &grpid, &ico).await;
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "set from an ICO"
        );
        let e1 = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(e1.solid.starts_with("split-unfit:"), "{e1:?}");
        let tries = decoded(&i);
        // Tried once, so "not again" below is about something (#1700).
        assert!(tries > 0, "never tried");
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 0);
        assert_eq!(decoded(&i), tries, "tried again");
    }

    /// **A picture too large to be an avatar's source isn't read** (deploy's
    /// review of #1163, B1): over its size, it is unfit before it is decoded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_too_large_isnt_read() {
        let (i, trip, grpid) = e1_in_trip("badge-split-large", true).await;
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let mut big = crate::media::reading_a_picture::png(16, 16);
        big.resize(5 << 20, 0);
        trips_picture_is(&i, trip, &grpid, &big).await;
        let before = decoded(&i);
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 0);
        assert!(drawn(&i.home).load()["yuki/e1"]
            .solid
            .starts_with("split-unfit:"));
        assert_eq!(decoded(&i), before, "decoded");
    }

    /// **A picture whose drawing twice didn't finish isn't tried again**
    /// (deploy's review of #1163, B1, and its second pass): each try is
    /// marked first, so a picture that ends the process costs two tries, not
    /// one at every start -- and a restart mid-draw, a deploy's, costs one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_whose_drawing_twice_didnt_finish_isnt_tried_again() {
        let (i, trip, grpid) = e1_in_trip("badge-split-trying", true).await;
        let png = crate::media::reading_a_picture::png(64, 64);
        trips_picture_is(&i, trip, &grpid, &png).await;
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let set = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(set.solid.starts_with("split:"), "{set:?}");
        // The record as it stands when the process ends mid-draw.
        let unfinished = |n: u8| Drawn {
            solid: format!("{}:{n}", set.solid.replacen("split:", "split-trying:", 1)),
            ..set.clone()
        };
        for (n, again) in [(1, 1), (2, 0)] {
            drawn(&i.home)
                .update(|all| {
                    all.insert("yuki/e1".into(), unfinished(n));
                })
                .unwrap();
            assert_eq!(
                reconcile(&i.home, &i.st, i.agents_manager()).await,
                again,
                "after {n} unfinished"
            );
        }
        let tries = decoded(&i);
        // Tried twice, once a draw (#1700).
        assert!(tries > 0, "never tried");
        assert_eq!(
            drawn(&i.home).load()["yuki/e1"].solid,
            set.solid.replacen("split:", "split-unfit:", 1)
        );
        assert_eq!(reconcile(&i.home, &i.st, i.agents_manager()).await, 0);
        assert_eq!(decoded(&i), tries, "tried again");
    }

    /// **A store that can't be read keeps its avatar** (deploy's review of
    /// #1163, M4): not its plain icon, sent to every contact and back.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_store_keeps_its_avatar() {
        let (i, _, _) = e1_in_trip("badge-split-unreadable", true).await;
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let set = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(set.solid.starts_with("split:"), "{set:?}");
        std::fs::write(i.home.join("envoy-groups.json"), "not json").unwrap();
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            0,
            "set again"
        );
        assert_eq!(drawn(&i.home).load()["yuki/e1"], set);
    }

    /// **An envoy with no group keeps its name and its icon** (deploy's review
    /// of #1163, M7): no split and no rename -- and with nothing to rename,
    /// the state isn't copied (M6).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_with_no_group_keeps_its_name_and_icon() {
        let (i, _, _) = e1_in_trip("badge-split-none", false).await;
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let e1 = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(!e1.solid.starts_with("split"), "{e1:?}");
        let mut st = std::sync::Arc::new(i.st.clone());
        let shared = st.clone();
        let accounts = i.accounts.clone();
        crate::envoy_group::names_follow(&i.home, &accounts, &mut st).await;
        assert!(std::sync::Arc::ptr_eq(&st, &shared), "the state was copied");
        let id = vilago_core::AgentId("e1".into());
        assert_eq!(st.registry.shown(&id), i.st.registry.shown(&id));
    }

    /// **What its own half was drawn from is what's recorded** (deploy's
    /// second pass on #1163): with its own picture's file missing it is drawn
    /// with its icon, and drawn again once the file is back.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_own_picture_back_is_drawn_again() {
        let (i, _, _) = e1_in_trip("badge-split-own", true).await;
        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(64, 64, image::Rgb([30, 30, 200]))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let sha = keep_picture(&i.home, &e1(), &jpeg).unwrap();
        pictures(&i.home)
            .update(|all| {
                all.insert(
                    "yuki/e1".into(),
                    Picture {
                        on: true,
                        sha: sha.clone(),
                    },
                );
            })
            .unwrap();
        let file = picture_path(&i.home, &e1(), &sha);
        let kept = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let without = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(without.solid.starts_with("split:"), "{without:?}");
        std::fs::write(&file, &kept).unwrap();
        assert_eq!(
            reconcile(&i.home, &i.st, i.agents_manager()).await,
            1,
            "not drawn again with its picture"
        );
        assert_ne!(drawn(&i.home).load()["yuki/e1"], without);
    }

    /// **A panic while drawing is unfit** (deploy's review of #1163, I2):
    /// recorded, not an error tried again on every tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_while_drawing_is_unfit() {
        let (i, _, _) = e1_in_trip("badge-split-panic", true).await;
        super::state(&i.home)
            .panics
            .lock()
            .unwrap()
            .push(i.home.clone());
        reconcile(&i.home, &i.st, i.agents_manager()).await;
        let e1 = drawn(&i.home).load()["yuki/e1"].clone();
        assert!(e1.solid.starts_with("split-unfit:"), "{e1:?}");
    }
}
