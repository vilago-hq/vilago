//! **The parts of an agent's or a group's icon that are not drawing**
//! (#643): the colours, the patterns and which one an agent or group gets.
//! The drawing and the Delta Chat side are `vilago::badge`. Here so that a
//! tool can check a colour word or a pattern name before it records a
//! request, which `vilago-tools` could not do against `vilago`.
//!
//! Ported from n-way's `internal/badge` (`badge.go`, `colour.go`, `group.go`
//! at 689e780). The tests pin it to values printed by n-way's own Go code.

use serde::{Deserialize, Serialize};

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`, lowercase.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// `#rrggbb` in either case; `None` for anything else.
    pub fn parse(s: &str) -> Option<Rgb> {
        let h = s.strip_prefix('#')?;
        if h.len() != 6 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let at = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some(Rgb(at(0)?, at(2)?, at(4)?))
    }
}

/// A colour pair: the disc, and the pattern drawn on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub solid: Rgb,
    pub partner: Rgb,
}

/// **The 14 warm colours** (#1868; Yuki's pick, from the "huddle of houses"
/// logo), in place of n-way's tier pairs and group hues: each a solid, and
/// the **lighter** shade its pattern is drawn in (his style B). A pattern
/// shade is the solid mixed 42% of the way toward cream `#F8F5EE` in OKLab,
/// its chroma cut to fit sRGB -- but Ochre's and Sage's, which wash out that
/// way and take the brand's richer shades. The brand's `palette.json` holds
/// the same table, and so does the Tasks app's copy
/// (`crates/vilago-board/test/fixtures/palette.json`), which a test here
/// holds this one to.
///
/// Any two solids are at least 0.102 apart in OKLab, past the 0.09 floor
/// for telling icons apart at badge size; every one holds white at 3:1 or
/// better; lightness runs 0.47 to 0.67, inside the band that shows on light
/// and dark clients alike. A few pairs look alike to someone with red-green
/// colour blindness, Rose and Sage among them: the patterns tell them apart,
/// as they did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Warm {
    Rose,
    Brick,
    Terracotta,
    Apricot,
    Walnut,
    Ochre,
    Moss,
    Sage,
    Teal,
    Lake,
    Sky,
    Heather,
    Plum,
    Stone,
}

impl Warm {
    /// All 14, in the palette's order: round the wheel from Rose to Plum,
    /// then Stone.
    pub const ALL: [Warm; 14] = [
        Warm::Rose,
        Warm::Brick,
        Warm::Terracotta,
        Warm::Apricot,
        Warm::Walnut,
        Warm::Ochre,
        Warm::Moss,
        Warm::Sage,
        Warm::Teal,
        Warm::Lake,
        Warm::Sky,
        Warm::Heather,
        Warm::Plum,
        Warm::Stone,
    ];

    /// Its solid, and its pattern's lighter shade.
    pub const fn pair(self) -> Pair {
        let (solid, partner) = match self {
            Warm::Rose => (Rgb(0xC4, 0x6F, 0x87), Rgb(0xDD, 0xA7, 0xB1)),
            Warm::Brick => (Rgb(0xA1, 0x38, 0x3E), Rgb(0xCB, 0x88, 0x84)),
            Warm::Terracotta => (Rgb(0xBC, 0x5A, 0x2D), Rgb(0xD9, 0x9C, 0x80)),
            Warm::Apricot => (Rgb(0xC3, 0x86, 0x54), Rgb(0xDB, 0xB4, 0x95)),
            Warm::Walnut => (Rgb(0x73, 0x57, 0x40), Rgb(0xA9, 0x96, 0x85)),
            Warm::Ochre => (Rgb(0x98, 0x7A, 0x00), Rgb(0xD3, 0xAB, 0x4E)),
            Warm::Moss => (Rgb(0x52, 0x74, 0x35), Rgb(0x95, 0xA9, 0x81)),
            Warm::Sage => (Rgb(0x5A, 0xA1, 0x83), Rgb(0x8B, 0xC7, 0xA9)),
            Warm::Teal => (Rgb(0x00, 0x68, 0x69), Rgb(0x78, 0xA1, 0x9F)),
            Warm::Lake => (Rgb(0x37, 0x81, 0x97), Rgb(0x8B, 0xB1, 0xBB)),
            Warm::Sky => (Rgb(0x75, 0x95, 0xBE), Rgb(0xAB, 0xBD, 0xD3)),
            Warm::Heather => (Rgb(0x82, 0x6E, 0xA5), Rgb(0xB2, 0xA5, 0xC4)),
            Warm::Plum => (Rgb(0x7F, 0x4A, 0x78), Rgb(0xB2, 0x8F, 0xA9)),
            Warm::Stone => (Rgb(0x88, 0x7F, 0x74), Rgb(0xB6, 0xAF, 0xA5)),
        };
        Pair { solid, partner }
    }

    /// Its name, as a group's record stores it and a person may say it.
    pub const fn name(self) -> &'static str {
        match self {
            Warm::Rose => "rose",
            Warm::Brick => "brick",
            Warm::Terracotta => "terracotta",
            Warm::Apricot => "apricot",
            Warm::Walnut => "walnut",
            Warm::Ochre => "ochre",
            Warm::Moss => "moss",
            Warm::Sage => "sage",
            Warm::Teal => "teal",
            Warm::Lake => "lake",
            Warm::Sky => "sky",
            Warm::Heather => "heather",
            Warm::Plum => "plum",
            Warm::Stone => "stone",
        }
    }

    /// Its place in [`Warm::ALL`].
    pub fn index(self) -> usize {
        Warm::ALL.iter().position(|w| *w == self).unwrap_or(0)
    }

    /// **The nearest of the 14 to a colour**, by OKLab distance: a colour a
    /// person picked, drawn as the palette's.
    pub fn nearest(c: Rgb) -> Warm {
        let (l, a, b) = oklab_of(c);
        let d = |w: &Warm| {
            let (l2, a2, b2) = oklab_of(w.pair().solid);
            (l - l2).powi(2) + (a - a2).powi(2) + (b - b2).powi(2)
        };
        Warm::ALL
            .into_iter()
            .min_by(|x, y| d(x).total_cmp(&d(y)))
            .unwrap_or(Warm::Stone)
    }

    /// **The nearest of the 14 to a hue**, round the OKLCH wheel, leaving
    /// out Walnut and Stone, which read as a brown and a grey more than as
    /// hues: a colour word's hue, a hue someone gave, an old group's hue.
    pub fn nearest_hue(hue: f64) -> Warm {
        let h = hue.rem_euclid(360.0);
        let d = |w: &Warm| {
            let (_, a, b) = oklab_of(w.pair().solid);
            let d = (h - b.atan2(a).to_degrees()).rem_euclid(360.0);
            d.min(360.0 - d)
        };
        Warm::ALL
            .into_iter()
            .filter(|w| !matches!(w, Warm::Walnut | Warm::Stone))
            .min_by(|x, y| d(x).total_cmp(&d(y)))
            .unwrap_or(Warm::Stone)
    }
}

/// The tier colours (#1868): Ochre for haiku and luna, Sage for sonnet and
/// terra, Terracotta for opus and sol, Heather for fable and astra -- where
/// n-way's yellow, green, orange and purple were.
pub const OCHRE: Pair = Warm::Ochre.pair();
pub const SAGE: Pair = Warm::Sage.pair();
pub const TERRACOTTA: Pair = Warm::Terracotta.pair();
pub const HEATHER: Pair = Warm::Heather.pair();
/// A model with no tier and no colour of its person's: Stone, where n-way's
/// grey was.
pub const STONE: Pair = Warm::Stone.pair();

/// A pattern's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Family {
    Checker,
    Dots,
    VStripes,
    HStripes,
    Diagonal,
    Pie,
    Rings,
    Spokes,
}

impl Family {
    /// In n-way's order, which is the order the slots are numbered in, so a
    /// key hashes to the same pattern in both.
    pub const ALL: [Family; 8] = [
        Family::Checker,
        Family::Dots,
        Family::VStripes,
        Family::HStripes,
        Family::Diagonal,
        Family::Pie,
        Family::Rings,
        Family::Spokes,
    ];

    /// The counts this shape is drawn at. n-way measured, at 24 px, how many
    /// pieces each shape can be cut into before it reads as a flat colour.
    pub fn counts(self) -> &'static [u8] {
        match self {
            Family::Pie | Family::VStripes | Family::HStripes | Family::Diagonal => {
                &[2, 3, 5, 8, 13]
            }
            Family::Checker | Family::Rings | Family::Spokes => &[2, 3, 5, 8],
            Family::Dots => &[2, 3, 5],
        }
    }
}

/// One slot: a shape at a count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Pattern {
    pub family: Family,
    pub count: u8,
}

impl Pattern {
    /// **Whether this is one of the 35 slots** (#846): `Pattern` deserialises
    /// any `u8`, so `dots:200` reads as one, and is not.
    pub fn is_a_slot(self) -> bool {
        self.family.counts().contains(&self.count)
    }

    /// The slot as the Tasks app names it: `family:count`, the family as it
    /// serialises (`v-stripes:3`).
    pub fn slot_name(self) -> String {
        let family = serde_json::to_value(self.family)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        format!("{family}:{}", self.count)
    }
}

/// Every slot, in order: each family's counts, families in [`Family::ALL`]'s
/// order. 35 of them.
pub fn space() -> Vec<Pattern> {
    Family::ALL
        .iter()
        .flat_map(|&family| {
            family
                .counts()
                .iter()
                .map(move |&count| Pattern { family, count })
        })
        .collect()
}

/// **The pattern an agent gets**: its key hashed into [`space`], stepping
/// forward past slots in `taken`, wrapping. When every slot is taken, the
/// hashed one: that needs 36 agents of one colour, and the answer then is a
/// repeat, not a failure.
///
/// FNV-1a, then murmur3's `fmix32`. n-way found the second step was needed:
/// FNV-1a's low bits follow the input's low bits, so keys differing only in
/// their first character could never land on the same slot.
pub fn assign(key: &str, taken: &[Pattern]) -> Pattern {
    let space = space();
    let idx = (fmix32(fnv1a(key.as_bytes())) % space.len() as u32) as usize;
    (0..space.len())
        .map(|i| space[(idx + i) % space.len()])
        .find(|p| !taken.contains(p))
        .unwrap_or(space[idx])
}

fn fnv1a(b: &[u8]) -> u32 {
    b.iter().fold(2_166_136_261u32, |h, &c| {
        (h ^ u32::from(c)).wrapping_mul(16_777_619)
    })
}

fn fmix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

/// The ring's fill for an effort setting: low 1, medium 2, high 3, xhigh 4,
/// max and Codex's `ultra` 5, and 0 for anything else -- unset, `none`,
/// `minimal`, a level this does not know -- which draws the empty ring
/// (n-way `effortRing`, plus `ultra`).
pub fn effort_ring(effort: Option<&str>) -> u8 {
    match effort {
        Some("low") => 1,
        Some("medium") => 2,
        Some("high") => 3,
        Some("xhigh") => 4,
        Some("max" | "ultra") => 5,
        _ => 0,
    }
}

/// Where a badge's colour came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The model's tier: a Claude or OpenAI model.
    Tier,
    /// The colour the agent's person picked for this model.
    Chosen,
    /// Neither: grey.
    Default,
}

/// **The tier colour for a model id**, or `None` for a model that has none
/// (#634, the design's §2).
///
/// The id is lowercased. Anything before its last `/` names the maker, whose
/// last segment is what is compared. The rest is cut into tokens at every
/// character that is not a letter or digit, and a tier name must be a whole
/// token: `gpt-6.1-sol-pro` is orange, and `console-7b` is nothing. That also
/// covers Claude Code's `opus[1m]` and Vertex's `claude-sonnet-5@20260101`.
///
/// - **Claude**: the maker is `anthropic`, or any token is `claude`
///   (Bedrock's `us.anthropic.claude-...` starts with `us`), or there is no
///   maker and the first token is one of Claude Code's aliases. `haiku`
///   Ochre, `sonnet` Sage, `opus` Terracotta, `fable` Heather (#1868).
/// - **OpenAI**: the maker is `openai`, or the first token is `gpt`. `luna`
///   Ochre, `terra` Sage, `sol` Terracotta, `astra` Heather. An OpenAI model
///   with none of those names -- `gpt-oss:20b` on Ollama -- has no tier.
pub fn tier_of(model: &str) -> Option<Pair> {
    let id = model.trim().to_ascii_lowercase();
    let (maker, rest) = match id.rsplit_once('/') {
        Some((m, r)) => (m.rsplit('/').next().unwrap_or(m), r),
        None => ("", id.as_str()),
    };
    let tokens: Vec<&str> = rest
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let first = tokens.first().copied().unwrap_or("");
    let named = |table: [(&str, Pair); 4]| {
        table
            .into_iter()
            .find(|(name, _)| tokens.contains(name))
            .map(|(_, pair)| pair)
    };
    let claude = maker == "anthropic"
        || tokens.contains(&"claude")
        || (maker.is_empty() && matches!(first, "haiku" | "sonnet" | "opus" | "fable"));
    let openai = maker == "openai" || first == "gpt";
    if claude {
        named([
            ("haiku", OCHRE),
            ("sonnet", SAGE),
            ("opus", TERRACOTTA),
            ("fable", HEATHER),
        ])
    } else if openai {
        named([
            ("luna", OCHRE),
            ("terra", SAGE),
            ("sol", TERRACOTTA),
            ("astra", HEATHER),
        ])
    } else {
        None
    }
}

/// **An agent's colour pair, and where it came from**: its model's tier;
/// else the colour its person picked for that model, as the nearest of the
/// 14; else Stone.
pub fn colour_for(model: &str, chosen: Option<Rgb>) -> (Pair, Source) {
    match (tier_of(model), chosen) {
        (Some(pair), _) => (pair, Source::Tier),
        (None, Some(pick)) => (chosen_pair(pick), Source::Chosen),
        (None, None) => (STONE, Source::Default),
    }
}

/// **The pair for a colour a person picked** (#633; #1868): the nearest of
/// the 14 by OKLab distance, drawn as that colour's pair. A pick saved
/// before #1868 -- any colour -- snaps when it's drawn, so it keeps working.
pub fn chosen_pair(pick: Rgb) -> Pair {
    Warm::nearest(pick).pair()
}

/// sRGB to OKLab: lightness, and the two axes chroma and hue are read from.
/// Björn Ottosson's matrices.
fn oklab_of(c: Rgb) -> (f64, f64, f64) {
    let lin = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(c.0), lin(c.1), lin(c.2));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    (
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    )
}

// ---- Groups (#643; the 14 warm colours, #1868) ----

/// **A grey a group was, before #1868**, as an old record stores it
/// (`{"neutral": "grey"}`): read as Stone now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Neutral {
    Silver,
    Grey,
    Graphite,
}

/// **A group's colour**: one of the 14, stored by name as
/// `{"palette": "terracotta"}`. A record from before #1868 holds a hue,
/// `{"hue": 205}`, read as the nearest of the 14 by hue, or a grey,
/// `{"neutral": "grey"}`, read as Stone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupColour {
    Hue(u16),
    Neutral(Neutral),
    Palette(Warm),
}

impl GroupColour {
    /// Which of the 14 it is: an old hue's nearest, an old grey's Stone.
    pub fn warm(self) -> Warm {
        match self {
            GroupColour::Hue(h) => Warm::nearest_hue(f64::from(h)),
            GroupColour::Neutral(_) => Warm::Stone,
            GroupColour::Palette(w) => w,
        }
    }

    pub fn pair(self) -> Pair {
        self.warm().pair()
    }
}

/// n-way's colour words and their hues (`colour.go:70-88`), each read as the
/// nearest of the 14 by hue (#1868). Those that are the palette's own names
/// -- brick, apricot, ochre, sage, teal, sky, plum, rose -- are that colour
/// first.
const COLOUR_WORDS: &[(&str, u16)] = &[
    ("red", 25),
    ("crimson", 20),
    ("scarlet", 28),
    ("burgundy", 15),
    ("maroon", 18),
    ("brick", 30),
    ("cherry", 22),
    ("ruby", 20),
    ("coral", 35),
    ("salmon", 38),
    ("rust", 45),
    ("peach", 50),
    ("orange", 55),
    ("tangerine", 58),
    ("apricot", 60),
    ("bronze", 70),
    ("ochre", 78),
    ("gold", 85),
    ("amber", 85),
    ("brass", 88),
    ("mustard", 90),
    ("honey", 82),
    ("yellow", 105),
    ("lemon", 108),
    ("butter", 102),
    ("olive", 110),
    ("chartreuse", 122),
    ("lime", 125),
    ("sage", 135),
    ("green", 145),
    ("forest", 148),
    ("emerald", 150),
    ("jade", 158),
    ("mint", 160),
    ("seafoam", 168),
    ("teal", 180),
    ("turquoise", 190),
    ("aqua", 195),
    ("cyan", 205),
    ("sky", 210),
    ("azure", 225),
    ("denim", 235),
    ("blue", 240),
    ("cobalt", 245),
    ("sapphire", 248),
    ("navy", 250),
    ("indigo", 270),
    ("periwinkle", 275),
    ("lavender", 290),
    ("violet", 295),
    ("purple", 300),
    ("plum", 305),
    ("orchid", 310),
    ("magenta", 325),
    ("fuchsia", 330),
    ("pink", 340),
    ("hotpink", 345),
    ("rose", 350),
    ("blush", 355),
];

/// **Browns**, Walnut (#1868), and **greys**, Stone: n-way's grey words
/// (`colour.go:90-95`), its grey names among them.
const BROWN_WORDS: &[&str] = &["brown", "tan", "chocolate", "coffee"];
/// **Pink is Rose** (j2's review of #1868): the hue rule gives Plum, but Rose
/// is what someone saying "pink" means.
const ROSE_WORDS: &[&str] = &["pink", "hotpink"];
const GREY_WORDS: &[&str] = &[
    "white", "silver", "ivory", "pearl", "grey", "gray", "slate", "stone", "black", "charcoal",
    "graphite", "ink", "onyx",
];

/// **What a person's colour word means**, as n-way's `ResolveColour` reads
/// it: lowercased and trimmed, spaces removed, and a trailing `colour` or
/// `color` dropped, so `hot pink` and `teal colour` are words. Then (#1868):
/// one of the 14's names, that colour; a brown, Walnut; a grey, Stone; pink,
/// Rose; a colour word, the nearest of the 14 to its hue. `None` for anything else:
/// an agent maps a colour that is not in the table to a hue itself.
pub fn colour_word(word: &str) -> Option<GroupColour> {
    let k = word.trim().to_lowercase().replace(' ', "");
    let k = k.strip_suffix("colour").unwrap_or(&k);
    let k = k.strip_suffix("color").unwrap_or(k);
    let w = if let Some(w) = Warm::ALL.into_iter().find(|w| w.name() == k) {
        w
    } else if BROWN_WORDS.contains(&k) {
        Warm::Walnut
    } else if GREY_WORDS.contains(&k) {
        Warm::Stone
    } else if ROSE_WORDS.contains(&k) {
        Warm::Rose
    } else {
        let (_, h) = COLOUR_WORDS.iter().find(|(w, _)| *w == k)?;
        Warm::nearest_hue(f64::from(*h))
    };
    Some(GroupColour::Palette(w))
}

/// **A group's own look, from its grpid**: which of the 14 its hash prefers,
/// and its pattern. n-way's `GroupLook`, over 14 colours in place of six
/// hues. The grpid, not the name: a rename would otherwise change the icon,
/// and setting a group's icon tells every member. Lowercased and trimmed
/// first, as n-way does.
pub fn group_look(grpid: &str) -> (usize, Pattern) {
    let h = fmix32(fnv1a(grpid.trim().to_lowercase().as_bytes()));
    let family = Family::ALL[(h % 8) as usize];
    let counts = family.counts();
    let count = counts[((h >> 11) % counts.len() as u32) as usize];
    (((h >> 5) % 14) as usize, Pattern { family, count })
}

/// **The least-used of the 14**, given how many groups already hold each:
/// starting at `preferred` and going round, the first with the lowest
/// count. n-way's `LeastUsedTier`: its hash alone put 9 of 12 rooms on two
/// hues the night that was measured (group.go:273-277).
pub fn least_used(counts: [usize; 14], preferred: usize) -> usize {
    let start = preferred % 14;
    (0..14)
        .map(|step| (start + step) % 14)
        .min_by_key(|&i| counts[i])
        .unwrap_or(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pat(family: Family, count: u8) -> Pattern {
        Pattern { family, count }
    }

    /// **The slots n-way's `badge.Assign` gave** for Sam's key and none, this
    /// build's own for Yuki's (n-way's examples named another person, #2178),
    /// and the step past a taken one.
    #[test]
    fn a_key_gets_the_pattern_n_way_gives_it() {
        assert_eq!(assign("h/yuki/j1", &[]), pat(Family::VStripes, 8));
        assert_eq!(assign("h/yuki/j2", &[]), pat(Family::VStripes, 8));
        assert_eq!(assign("h/sam/s1", &[]), pat(Family::Diagonal, 2));
        assert_eq!(assign("", &[]), pat(Family::Diagonal, 3));
        assert_eq!(
            assign("h/yuki/j1", &[pat(Family::VStripes, 8)]),
            pat(Family::VStripes, 13),
            "one step past the taken slot"
        );
    }

    /// When every slot is taken, the hashed one, not a failure.
    #[test]
    fn a_full_space_gives_the_hashed_pattern() {
        assert_eq!(assign("h/yuki/j1", &space()), assign("h/yuki/j1", &[]));
    }

    /// **35 slots, in n-way's order**, from its measured counts.
    #[test]
    fn the_slots_are_n_ways() {
        let s = space();
        assert_eq!(s.len(), 35);
        assert_eq!(s[0], pat(Family::Checker, 2));
        assert_eq!(s[34], pat(Family::Spokes, 8));
        let counts: Vec<(Family, Vec<u8>)> = Family::ALL
            .iter()
            .map(|f| (*f, f.counts().to_vec()))
            .collect();
        assert_eq!(
            counts,
            vec![
                (Family::Checker, vec![2, 3, 5, 8]),
                (Family::Dots, vec![2, 3, 5]),
                (Family::VStripes, vec![2, 3, 5, 8, 13]),
                (Family::HStripes, vec![2, 3, 5, 8, 13]),
                (Family::Diagonal, vec![2, 3, 5, 8, 13]),
                (Family::Pie, vec![2, 3, 5, 8, 13]),
                (Family::Rings, vec![2, 3, 5, 8]),
                (Family::Spokes, vec![2, 3, 5, 8]),
            ]
        );
        assert_eq!(
            serde_json::to_string(&pat(Family::VStripes, 3)).unwrap(),
            r#"{"family":"v-stripes","count":3}"#,
            "stored with n-way's family names"
        );
    }

    #[test]
    fn a_colour_reads_and_prints_as_hex() {
        assert_eq!(Rgb::parse("#5AA183"), Some(SAGE.solid));
        assert_eq!(SAGE.solid.hex(), "#5aa183");
        for bad in ["3da85a", "#3da85", "#3da85az", "#ggggggg", ""] {
            assert_eq!(Rgb::parse(bad), None, "{bad:?}");
        }
    }

    /// **The 14 are the brand's** (#1868): name, solid and pattern shade, in
    /// order, as the Tasks app's copy of `palette.json` has them -- Ochre's
    /// and Sage's richer shades included -- and as the issue measured them:
    /// any two solids at least 0.102 apart in OKLab, lightness 0.46 to 0.68.
    #[test]
    fn the_14_are_the_brands_palette() {
        let file: serde_json::Value = serde_json::from_str(include_str!(
            "../../vilago-board/test/fixtures/palette.json"
        ))
        .unwrap();
        let colours = file["colours"].as_array().unwrap();
        assert_eq!(colours.len(), 14);
        for (w, c) in Warm::ALL.iter().zip(colours) {
            assert_eq!(w.name(), c["name"].as_str().unwrap().to_lowercase());
            assert_eq!(
                Some(w.pair().solid),
                Rgb::parse(c["hex"].as_str().unwrap()),
                "{w:?}"
            );
            assert_eq!(
                Some(w.pair().partner),
                Rgb::parse(c["pattern"].as_str().unwrap()),
                "{w:?}"
            );
        }
        assert_eq!(
            Warm::Ochre.pair().partner.hex(),
            "#d3ab4e",
            "the brand's Ochre"
        );
        assert_eq!(
            Warm::Sage.pair().partner.hex(),
            "#8bc7a9",
            "the brand's Sage"
        );
        for (i, a) in Warm::ALL.iter().enumerate() {
            let (l, x, y) = oklab_of(a.pair().solid);
            assert!((0.46..=0.68).contains(&l), "{a:?} at L {l:.3}");
            for b in &Warm::ALL[i + 1..] {
                let (l2, x2, y2) = oklab_of(b.pair().solid);
                let d = ((l - l2).powi(2) + (x - x2).powi(2) + (y - y2).powi(2)).sqrt();
                assert!(d >= 0.10, "{a:?} and {b:?} are {d:.3} apart");
            }
            assert_eq!(a.index(), i);
        }
    }

    /// **The tier from the model id** (#634), in the 14 (#1868): Ochre for
    /// haiku and luna, Sage for sonnet and terra, Terracotta for opus and
    /// sol, Heather for fable and astra. From this tree:
    /// `claude-sonnet-5`, `claude-haiku-4-5-20251001`, `sonnet`,
    /// `claude-opus-5-5`, `gpt-5.6-luna`, and, as card fixtures,
    /// `openai/gpt-6.1-sol`, `-sol-pro`, `-sol:batch` and `gpt-5.6-terra`.
    /// The rest are the forms providers write ids in: Bedrock, Vertex,
    /// OpenRouter, Ollama.
    #[test]
    fn a_model_id_gives_its_tier() {
        for (id, want) in [
            ("claude-sonnet-5", Some(SAGE)),
            ("claude-haiku-4-5-20251001", Some(OCHRE)),
            ("claude-fable-5-1", Some(HEATHER)),
            ("claude-opus-5-5", Some(TERRACOTTA)),
            ("sonnet", Some(SAGE)),
            ("opus[1m]", Some(TERRACOTTA)),
            ("sonnet[1m]", Some(SAGE)),
            ("us.anthropic.claude-sonnet-5-v1:0", Some(SAGE)),
            ("claude-opus-5-5@20260101", Some(TERRACOTTA)),
            ("Claude-Opus-5-5[1m]", Some(TERRACOTTA)),
            ("anthropic/claude-sonnet-5", Some(SAGE)),
            ("openai/gpt-6.1-sol", Some(TERRACOTTA)),
            ("openai/gpt-6.1-sol-pro", Some(TERRACOTTA)),
            ("openai/gpt-6.1-sol:batch", Some(TERRACOTTA)),
            ("openai/gpt-5.6-terra", Some(SAGE)),
            ("gpt-5.6-luna", Some(OCHRE)),
            ("openai/gpt-7-astra", Some(HEATHER)),
            ("deepseek/deepseek-v4.1-flash", None),
            ("z-ai/glm-5.3-flash", None),
            ("qwen3:8b", None),
            ("gpt-oss:20b", None),
            ("vendor/opus-distill", None),
            ("someone/console-7b", None),
            ("openai/gpt-7-console", None),
            ("solar-10.7b", None),
            ("", None),
        ] {
            assert_eq!(tier_of(id), want, "{id:?}");
        }
        assert_eq!(SAGE.solid.hex(), "#5aa183");
        assert_eq!(OCHRE.solid.hex(), "#987a00");
        assert_eq!(TERRACOTTA.solid.hex(), "#bc5a2d");
        assert_eq!(HEATHER.solid.hex(), "#826ea5");
    }

    /// **Tier first, then the person's pick, as the nearest of the 14, then
    /// Stone.** A pick never recolours a tiered model.
    #[test]
    fn a_colour_comes_from_the_tier_then_the_pick_then_stone() {
        let pick = Rgb::parse("#36a0ab").unwrap();
        assert_eq!(
            colour_for("claude-sonnet-5", Some(pick)),
            (SAGE, Source::Tier)
        );
        assert_eq!(
            colour_for("deepseek/deepseek-v4.1-flash", Some(pick)),
            (Warm::nearest(pick).pair(), Source::Chosen)
        );
        assert_eq!(
            colour_for("deepseek/deepseek-v4.1-flash", None),
            (STONE, Source::Default)
        );
        assert_eq!(STONE.solid.hex(), "#887f74");
    }

    /// **A picked colour is drawn as the nearest of the 14** by OKLab
    /// distance: each of the 14 as itself, one a step off as that one, and
    /// any colour as the one a search of all 14 finds -- old picks too.
    #[test]
    fn a_picked_colour_snaps_to_the_nearest_of_the_14() {
        for w in Warm::ALL {
            assert_eq!(chosen_pair(w.pair().solid), w.pair(), "{w:?}");
            let Rgb(r, g, b) = w.pair().solid;
            let off = Rgb(
                r.saturating_add(3),
                g.saturating_sub(2),
                b.saturating_add(2),
            );
            assert_eq!(Warm::nearest(off), w, "{w:?} a step off");
        }
        let d = |a: Rgb, b: Rgb| {
            let ((l, x, y), (l2, x2, y2)) = (oklab_of(a), oklab_of(b));
            (l - l2).powi(2) + (x - x2).powi(2) + (y - y2).powi(2)
        };
        for pick in [
            "#ffffff", "#000000", "#ff0000", "#ffff00", "#0000ff", "#ff00ff", "#36a0ab", "#808080",
        ] {
            let pick = Rgb::parse(pick).unwrap();
            let got = Warm::nearest(pick);
            assert!(
                Warm::ALL
                    .iter()
                    .all(|w| d(pick, got.pair().solid) <= d(pick, w.pair().solid)),
                "{pick:?} gave {got:?}"
            );
            assert_eq!(chosen_pair(pick), got.pair());
        }
    }

    /// **A group's look**: its pattern n-way's `GroupLook` printed for these
    /// grpids, and which of the 14 it prefers, from the same hash.
    #[test]
    fn a_grpid_gives_its_look() {
        for (id, preferred, family, count) in [
            ("abc123grpid", 3, Family::VStripes, 5),
            ("XyZ-Group-Id-77", 11, Family::Pie, 2),
            ("  Mixed Case  ", 13, Family::Pie, 3),
            ("solo", 10, Family::Rings, 2),
            ("", 0, Family::HStripes, 3),
        ] {
            assert_eq!(group_look(id), (preferred, pat(family, count)), "{id:?}");
        }
    }

    /// **A hue is the nearest of the 14 round the wheel**, Walnut and Stone
    /// left out; an old record's hue reads so, and its grey as Stone.
    #[test]
    fn a_hue_is_the_nearest_of_the_14() {
        for (hue, want) in [
            (0.0, Warm::Rose),
            (30.0, Warm::Brick),
            (55.0, Warm::Apricot),
            (85.0, Warm::Ochre),
            (145.0, Warm::Moss),
            (205.0, Warm::Teal),
            (240.0, Warm::Sky),
            (300.0, Warm::Heather),
            (325.0, Warm::Plum),
            (359.0, Warm::Rose),
            (-10.0, Warm::Rose),
            (725.0, Warm::Rose),
        ] {
            assert_eq!(Warm::nearest_hue(hue), want, "hue {hue}");
        }
        assert_eq!(GroupColour::Hue(205).warm(), Warm::Teal);
        assert_eq!(GroupColour::Hue(205).pair(), Warm::Teal.pair());
        assert_eq!(GroupColour::Neutral(Neutral::Graphite).warm(), Warm::Stone);
        assert_eq!(GroupColour::Palette(Warm::Lake).pair(), Warm::Lake.pair());
    }

    /// **Words resolve to the 14** (#1868), n-way's spacing and `colour`
    /// suffix rules kept: the palette's own names exactly, the browns to
    /// Walnut, the greys to Stone, and every other colour word to the nearest
    /// by hue -- the issue's table, word for word. "Make it red" is Brick.
    #[test]
    fn colour_words_resolve_to_the_14() {
        use Warm::*;
        let table: &[(Warm, &[&str])] = &[
            (
                Brick,
                &[
                    "red", "crimson", "scarlet", "burgundy", "maroon", "cherry", "ruby", "brick",
                ],
            ),
            (
                Terracotta,
                &["coral", "salmon", "rust", "peach", "terracotta"],
            ),
            (Apricot, &["orange", "tangerine", "bronze", "apricot"]),
            (
                Ochre,
                &[
                    "gold", "amber", "brass", "mustard", "honey", "yellow", "lemon", "butter",
                    "olive", "ochre",
                ],
            ),
            (Moss, &["chartreuse", "lime", "green", "forest", "moss"]),
            (Sage, &["emerald", "jade", "mint", "seafoam", "sage"]),
            (Teal, &["turquoise", "aqua", "cyan", "teal"]),
            (Lake, &["azure", "denim", "lake"]),
            (
                Sky,
                &[
                    "blue",
                    "cobalt",
                    "sapphire",
                    "navy",
                    "indigo",
                    "periwinkle",
                    "sky",
                ],
            ),
            (
                Heather,
                &["lavender", "violet", "purple", "orchid", "heather"],
            ),
            (Plum, &["magenta", "fuchsia", "plum"]),
            // Pink, said, is Rose, where the hue rule gives Plum.
            (Rose, &["pink", "hotpink", "blush", "rose"]),
            (Walnut, &["brown", "tan", "chocolate", "coffee", "walnut"]),
            (
                Stone,
                &[
                    "white", "silver", "ivory", "pearl", "grey", "gray", "slate", "stone", "black",
                    "charcoal", "graphite", "ink", "onyx",
                ],
            ),
        ];
        for (want, words) in table {
            for word in *words {
                assert_eq!(
                    colour_word(word),
                    Some(GroupColour::Palette(*want)),
                    "{word:?}"
                );
            }
        }
        for (word, _) in COLOUR_WORDS {
            assert!(
                table.iter().any(|(_, ws)| ws.contains(word)),
                "{word} is in the issue's table"
            );
        }
        assert_eq!(COLOUR_WORDS.len(), 59, "n-way's table, every word");
        for (word, want) in [
            (" Teal colour", Some(Teal)),
            ("navy color", Some(Sky)),
            ("hot pink", Some(Rose)),
            ("Gold", Some(Ochre)),
            ("nope", None),
            ("", None),
        ] {
            assert_eq!(
                colour_word(word),
                want.map(GroupColour::Palette),
                "{word:?}"
            );
        }
        assert_eq!(
            serde_json::to_string(&GroupColour::Palette(Terracotta)).unwrap(),
            r#"{"palette":"terracotta"}"#
        );
        let old: GroupColour = serde_json::from_str(r#"{"hue":205}"#).unwrap();
        assert_eq!(
            old.warm(),
            Teal,
            "a record from before reads as the nearest"
        );
        let old: GroupColour = serde_json::from_str(r#"{"neutral":"grey"}"#).unwrap();
        assert_eq!(old.warm(), Stone);
    }

    /// **The least-used of the 14**, as n-way's `LeastUsedTier` picked one:
    /// the lowest count, ties to the preferred and then round.
    #[test]
    fn the_least_used_of_the_14() {
        let mut one_each = [1usize; 14];
        one_each[9] = 0;
        let mut two = [1usize; 14];
        two[0] = 2;
        for (counts, preferred, want) in [
            ([0usize; 14], 3, 3),
            (one_each, 0, 9),
            (two, 0, 1),
            ([1usize; 14], 13, 13),
            ([0usize; 14], 20, 6),
        ] {
            assert_eq!(
                least_used(counts, preferred),
                want,
                "{counts:?} from {preferred}"
            );
        }
    }
}
