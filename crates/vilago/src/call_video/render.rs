//! A fixed badge with a green ring. Both the stroke and its soft edge
//! brighten and dim once in 30 frames, with no duplicated endpoint.
use crate::badge::{self, Spec};
use image::{imageops, Rgba, RgbaImage};

const EDGE: usize = 384;
const AREA: usize = EDGE * EDGE;
// The full halo fits in the central 40%, even after a 9:20 fill crop.
const TILE: usize = 152;
const OFFSET: usize = (EDGE - TILE) / 2;
const MATTE: [u8; 3] = [18, 23, 31];
const GREEN: [u8; 3] = [76, 226, 139];

pub(super) struct Icon {
    tile: RgbaImage,
    // Coordinates and coverage of the stroke and soft edge.
    glow: Vec<(u32, u32, f32, f32)>,
}

impl Icon {
    pub(super) fn new(spec: Spec) -> Self {
        let [r, g, b] = MATTE;
        let mut tile = RgbaImage::from_pixel(TILE as u32, TILE as u32, Rgba([r, g, b, 255]));
        let badge = imageops::resize(
            &badge::disc(&spec),
            110,
            110,
            imageops::FilterType::Triangle,
        );
        imageops::overlay(&mut tile, &badge, 21, 21);
        let mut glow = Vec::new();
        for y in 0..TILE as u32 {
            for x in 0..TILE as u32 {
                let centre = (TILE - 1) as f32 / 2.;
                let radius = (x as f32 - centre).hypot(y as f32 - centre);
                if (55.0..76.0).contains(&radius) {
                    let d = (radius - 61.).abs();
                    let stroke = (2.5 - d).clamp(0., 1.);
                    let halo = (-0.5 * (d / 5.).powi(2)).exp();
                    // At 76–98% the stroke stays visible and successive
                    // ticks differ even after rounding to 8-bit luma.
                    let base = 0.76 * stroke + (1. - stroke) * 0.12 * halo;
                    let pulse = 0.22 * stroke + 0.60 * ((d - 2.5) / 2.).clamp(0., 1.) * halo;
                    glow.push((x, y, base, pulse));
                }
            }
        }
        Self { tile, glow }
    }

    pub(super) fn frame(&self, tick: u32) -> Vec<u8> {
        let phase = std::f32::consts::TAU * tick as f32 / 30.;
        let brightness = 0.5 * (1. - phase.cos());
        let mut tile = self.tile.clone();
        for &(x, y, base, pulse) in &self.glow {
            let light = base + pulse * brightness;
            let pixel = tile.get_pixel_mut(x, y);
            for c in 0..3 {
                pixel[c] = (MATTE[c] as f32 + light * f32::from(GREEN[c] - MATTE[c])).round() as u8;
            }
        }
        i420(&tile)
    }
}

// Limited-range BT.601. Chroma is averaged over each 2x2 block. Only
// convert the icon tile, with the rest of each plane filled from the matte.
fn i420(tile: &RgbaImage) -> Vec<u8> {
    fn y([r, g, b]: [i32; 3]) -> u8 {
        (16 + ((66 * r + 129 * g + 25 * b + 128) >> 8)) as u8
    }
    fn uv([r, g, b]: [i32; 3]) -> (u8, u8) {
        (
            (128 + ((-38 * r - 74 * g + 112 * b + 128) >> 8)) as u8,
            (128 + ((112 * r - 94 * g - 18 * b + 128) >> 8)) as u8,
        )
    }
    let matte = MATTE.map(i32::from);
    let (u, v) = uv(matte);
    let mut out = vec![y(matte); AREA * 3 / 2];
    out[AREA..AREA + AREA / 4].fill(u);
    out[AREA + AREA / 4..].fill(v);
    for row in (0..TILE).step_by(2) {
        for col in (0..TILE).step_by(2) {
            let mut sum = [0; 3];
            for dy in 0..2 {
                for dx in 0..2 {
                    let [r, g, b, _] = tile.get_pixel((col + dx) as u32, (row + dy) as u32).0;
                    let rgb = [r, g, b].map(i32::from);
                    out[(row + dy + OFFSET) * EDGE + col + dx + OFFSET] = y(rgb);
                    for c in 0..3 {
                        sum[c] += rgb[c];
                    }
                }
            }
            let (u, v) = uv(sum.map(|c| (c + 2) / 4));
            let pos = AREA + (row + OFFSET) / 2 * (EDGE / 2) + (col + OFFSET) / 2;
            out[pos] = u;
            out[pos + AREA / 4] = v;
        }
    }
    out
}
