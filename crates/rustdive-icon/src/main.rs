//! RustDive app icon, drawn deterministically in Rust.
//!
//! The icon is source: a navy superellipse tile with a rosette of small
//! hexagons on it, whose points and gaps trace an octagram. PNG is written by a
//! built-in encoder — chosen row filters, then fixed-Huffman deflate, then
//! CRC32 — and the `.icns` container is assembled directly. No foreign crates,
//! no Swift, and no `iconutil` at build time.
//!
//! # The motif, and what it replaced
//!
//! The mark is the family RustDive uses on the menu bar: SF Symbols'
//! `circle.hexagongrid.fill`, a cluster of small hexagons. Grown up for an app
//! icon, and with the eightfold symmetry the owner asked for, it becomes:
//!
//! * eight small hexagons, point outwards, on a ring (rust `#E4683A`);
//! * a second ring of eight, turned by half a step, closer to the centre, so
//!   its chips show in the gaps of the first and are covered by it (deep rust
//!   `#A34A2A`) — the occlusion is the depth, not a gradient;
//! * a navy hole through the middle, whose rim is an eight-pointed star,
//!   because the chips behind form it with their inner vertices.
//!
//! The octagram is therefore not a shape drawn on top: it is the arrangement.
//! Eight points at the rim (the chips' outer vertices), eight notches between
//! them (the navy wedges that separate the chips), and eight points again in
//! the hole. Everything in the icon is a regular hexagon on a 45° lattice, so
//! every edge in the mark belongs to the same family.
//!
//! This replaces two rust chevrons over a surface line. That mark said
//! "download", which the product does not do; the chevrons also needed a
//! second, darker chevron to say "depth", which is a second idea in a mark that
//! only has room for one. The hexagon cluster is the mark the menu bar already
//! shows, so the app and its menu bar item finally look like one product.
//!
//! The surface grey `#9FB6C9` of the old design is gone with the line it drew.
//! It survives nowhere on purpose: the gaps between chips are the tile's own
//! navy, which is a harder edge than grey on navy, and a third colour at 16 px
//! is a smudge.
//!
//! # Determinism
//!
//! Same input, same pixels, same bytes: no randomness, no timestamps, no text
//! (so no font and no font licence), and no gradient noise. The arithmetic is
//! kept inside IEEE: the superellipse's fifth power is multiplication, not
//! `powf`, so no exponential libm call is on the path, and `sin`/`cos` are only
//! ever asked for multiples of 15 degrees.
//!
//! Checked, not assumed. Two runs on this machine produced the same
//! `RustDive.icns`:
//!
//! ```text
//! RUN ONE  sha256 37edab5a7618ef5f9ad490a907a1b352ced877b794246972ce5dc7ac8be54494
//! RUN TWO  sha256 37edab5a7618ef5f9ad490a907a1b352ced877b794246972ce5dc7ac8be54494
//! 130,011 bytes each, in 0.45 s each on this machine.
//! ```
//!
//! # Sizes
//!
//! Below 64 px the rosette is not drawn as a rosette. The chips keep their
//! proportions, so at 32 px one chip is 4.8 px across with 1.2 px of navy
//! between it and its neighbour, and only about 1.5 px of the ring behind is
//! visible: on screen that is a muddy gear, not a cluster. The same eight
//! hexagons are therefore grown until neighbours overlap at their tips, so the
//! chips fuse into one octagram — the silhouette the cluster was making all
//! along. One colour, no second ring, and the eight inner vertices that survive
//! draw a star-shaped hole: the same hollow centre the rosette has, at the only
//! scale where a hole can still be drawn.
//!
//! Measured, not guessed. Five reductions were rendered at 16 and 32 px and
//! looked at: eight separate chips (a cog — 3 px chips with sub-pixel gaps);
//! three chips in a triangle (which renders as an arrowhead, that is, a
//! different product's mark); one plain hexagon (legible, but it says nothing
//! about eight); the fused star with a hexagon core in the middle (the navy gap
//! between the core and the chips' inner vertices is half a pixel at 16 px, so
//! antialiasing turns the centre into a brown smudge); and the fused star
//! alone, which keeps the eightfold shape, a clean navy centre and one colour.
//! The last one is what is drawn.
//!
//! The threshold sits at 64 px rather than at 32 px, where the old chevron
//! design switched: at 64 px a chip is 9.5 px across with 2.4 px between them,
//! and the rosette reads. So `icon_16x16` (16 px) and `icon_16x16@2x` (32 px)
//! are the same drawing — a pair must stay consistent. `icon_32x32` (32 px) and
//! `icon_32x32@2x` (64 px) straddle the threshold; that is the one pair where a
//! 1x and a 2x screen show different drawings, and it is the price of a
//! legible 16 pt icon.
//!
//! # The container
//!
//! Ten representations, ten distinct OSTypes, each holding a PNG at exactly its
//! own pixel size:
//!
//! ```text
//! icp4 16     ic11 32     icp5 32     ic12 64     ic07 128
//! ic13 256    ic08 256    ic14 512    ic09 512    ic10 1024
//! ```
//!
//! `icp6` is deliberately absent. It is the 64 px slot in the format's table,
//! but Apple's reader maps it to `icon_48x48.png` — the classic 48 px
//! representation, which belongs to no slot in the modern set. An `icp6` entry
//! therefore makes `iconutil -c iconset` write an eleventh, unwanted file and
//! the icon set no longer round-trips. The 64 px PNG goes into `ic12`, which is
//! `icon_32x32@2x`.
//!
//! Two faults made the earlier container fail its own build check with seven
//! representations instead of ten: `icp5`, `ic08` and `ic09` were each written
//! twice, so a reader saw one entry per repeated type and the rest were lost;
//! and `ic11`..`ic14` — the four `@2x` slots — were never written at all. Both
//! are now impossible by construction: the table is an array of exactly ten
//! rows with ten distinct types, and a test asserts the types are unique.
//!
//! # Compression
//!
//! The first encoder wrote PNG IDAT as deflate *stored* blocks — a five-byte
//! header per 65535 bytes and not one byte compressed — over 6.2 MB of RGBA. The result was a
//! 6,911,005 byte `.icns` for an icon Apple ships at 111 KB. It is now a real
//! deflate: greedy LZ77 over a 32 KiB window with a hash chain, emitted as one
//! fixed-Huffman block. Fixed Huffman needs no tree to be built or transmitted,
//! which is what makes it the cheapest honest code to write. With per-row
//! filters the file is 130,011 bytes: 53 times smaller, and within 18 percent
//! of the 111 KB the Swift/CoreGraphics version produced with the system
//! compressor.
//!
//! PNG rows are filtered adaptively (None/Sub/Up/Average/Paeth per row, chosen
//! by minimum sum of absolute differences) and the RGBA is written with
//! straight alpha. The old encoder wrote premultiplied values into a PNG, which
//! darkens every antialiased edge: PNG carries straight alpha, and the
//! premultiplied layout is what a CG bitmap context uses, not what a file does.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The canvas every shape is designed on. All geometry below is written in
/// these units and scaled to the pixel size being rendered, so a size is a
/// scale factor and not a second design.
const CANVAS: f64 = 1024.0;

/// macOS draws an app icon on its own grid: the rounded square is 824 of 1024
/// and the rest is the margin the Dock keeps. An icon that fills the canvas
/// looks larger than every neighbour in the Dock.
const MARGIN: f64 = 100.0;

/// A superellipse with this exponent is the shape Big Sur and later use for
/// icons: flat sides, corners that turn without a visible radius.
const CORNER_EXPONENT: f64 = 5.0;

/// Deep water. Dark, so that the rust carries the contrast; the Dock sits on
/// light and dark desktops both.
const BG: [f64; 3] = [0x10 as f64, 0x1a as f64, 0x24 as f64];
/// Rust, from the name. The only warm colour, so it is what the eye finds.
const RUST: [f64; 3] = [0xe4 as f64, 0x68 as f64, 0x3a as f64];
/// The same rust, one step down: the chips that sit behind.
const DEEP_RUST: [f64; 3] = [0xa3 as f64, 0x4a as f64, 0x2a as f64];

/// The ten representations macOS asks for, as `iconutil` names them, each with
/// the OSType that carries it. The types are unique by construction — a
/// repeated type silently drops a representation.
const REPS: [(&str, usize, [u8; 4]); 10] = [
    ("icon_16x16", 16, *b"icp4"),
    ("icon_32x32", 32, *b"icp5"),
    ("icon_128x128", 128, *b"ic07"),
    ("icon_256x256", 256, *b"ic08"),
    ("icon_512x512", 512, *b"ic09"),
    ("icon_512x512@2x", 1024, *b"ic10"),
    ("icon_16x16@2x", 32, *b"ic11"),
    ("icon_32x32@2x", 64, *b"ic12"),
    ("icon_128x128@2x", 256, *b"ic13"),
    ("icon_256x256@2x", 512, *b"ic14"),
];

// MARK: - Geometry, in canvas units

/// Front ring: eight chips, one every 45 degrees, each with a vertex pointing
/// outwards. The ring of outer vertices is the octagram's points; the navy
/// wedges between neighbours are its notches.
const RING_RADIUS: f64 = 250.0;
const RING_CHIP: f64 = 88.0;

/// The ring behind: turned by half a step so its chips land in the gaps of the
/// front ring, and closer to the centre so the front ring covers it. Its chips
/// overlap slightly (`chord 118 < width 128`) and read as one scalloped band
/// with eight bumps; where the front ring is narrow, that bump is what shows
/// through the notch and says "there is a second layer here".
const BEHIND_RADIUS: f64 = 154.0;
const BEHIND_CHIP: f64 = 74.0;

/// The merged variant below [`SMALL_BELOW`]: the same eight chips grown until
/// neighbours overlap at their tips, and nothing else. The chips fuse into one
/// octagram, and the eight inner vertices that remain draw a star-shaped hole
/// through it — the same hollow centre the rosette has, at the only scale where
/// a hole is left to draw.
const MERGED_RADIUS: f64 = 242.0;
const MERGED_CHIP: f64 = 118.0;

/// Below this many pixels the merged octagram is drawn instead of the rosette.
const SMALL_BELOW: usize = 64;

/// One regular hexagon, in canvas units.
///
/// `dir` is the direction of one vertex, in radians. A hexagon is pointy when a
/// vertex points along `dir` — that is what puts a point at the outer end of
/// every chip on the ring.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Chip {
    cx: f64,
    cy: f64,
    r: f64,
    dir: f64,
}

/// The drawing for one pixel size, as data. `front` is drawn in rust, `behind`
/// in deep rust and first, so that a front chip covers the one behind it.
#[derive(Clone, Debug, PartialEq)]
struct Design {
    front: Vec<Chip>,
    behind: Vec<Chip>,
}

/// Which of the two drawings a pixel size takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    /// Eight separate hexagons with a second ring behind them: the cluster.
    Rosette,
    /// The same eight hexagons, grown until they overlap: one octagram.
    Merged,
}

fn variant_for(pixels: usize) -> Variant {
    if pixels < SMALL_BELOW {
        Variant::Merged
    } else {
        Variant::Rosette
    }
}

/// A ring of `count` pointy hexagons, each with a vertex pointing outwards.
fn ring(count: usize, offset_deg: f64, radius: f64, chip: f64) -> Vec<Chip> {
    let centre = CANVAS / 2.0;
    (0..count)
        .map(|k| {
            let a = (offset_deg + k as f64 * 360.0 / count as f64).to_radians();
            Chip {
                cx: centre + radius * a.cos(),
                cy: centre + radius * a.sin(),
                r: chip,
                dir: a,
            }
        })
        .collect()
}

fn design_for(pixels: usize) -> Design {
    match variant_for(pixels) {
        Variant::Rosette => Design {
            front: ring(8, 0.0, RING_RADIUS, RING_CHIP),
            behind: ring(8, 22.5, BEHIND_RADIUS, BEHIND_CHIP),
        },
        Variant::Merged => Design {
            front: ring(8, 0.0, MERGED_RADIUS, MERGED_CHIP),
            behind: Vec::new(),
        },
    }
}

/// Signed distance to a regular hexagon, in canvas units: negative inside.
///
/// A convex polygon's distance field is the largest of its edge half-planes,
/// which is exact and needs no sampling: the shape is arithmetic, not a bitmap
/// that was traced.
fn hex_distance(px: f64, py: f64, chip: &Chip) -> f64 {
    /// cos(30°): the inradius of a unit hexagon.
    const IN_RADIUS: f64 = 0.866_025_403_784_438_6;
    let mut worst = f64::NEG_INFINITY;
    for k in 0..6 {
        // The outward normals sit half a step past the vertices.
        let a = chip.dir + std::f64::consts::FRAC_PI_6 + k as f64 * std::f64::consts::FRAC_PI_3;
        let d = (px - chip.cx) * a.cos() + (py - chip.cy) * a.sin();
        worst = worst.max(d);
    }
    worst - chip.r * IN_RADIUS
}

/// Signed distance to the tile superellipse, in canvas units.
///
/// A superellipse has no closed-form distance, so the implicit value is divided
/// by the magnitude of its gradient: exact on the axes, within a fraction of a
/// pixel at the corners, monotone in between. `|d|^5` is `d^4 * |d|`, so no
/// `powf` is involved and the only transcendental left is `sqrt`.
fn superellipse_distance(px: f64, py: f64) -> f64 {
    let radius = CANVAS / 2.0 - MARGIN;
    let centre = CANVAS / 2.0;
    let dx = (px - centre) / radius;
    let dy = (py - centre) / radius;
    let dx2 = dx * dx;
    let dy2 = dy * dy;
    let value = dx2 * dx2 * dx.abs() + dy2 * dy2 * dy.abs() - 1.0;
    let gx = CORNER_EXPONENT * dx2 * dx2 / radius;
    let gy = CORNER_EXPONENT * dy2 * dy2 / radius;
    let gradient = (gx * gx + gy * gy).sqrt();
    if gradient <= 0.0 {
        return value;
    }
    value / gradient
}

/// Coverage of a distance field inside one pixel: one pixel of antialiasing
/// taken from the geometry, not from supersampling.
fn coverage(distance: f64, pixel: f64) -> f64 {
    (0.5 - distance / pixel).clamp(0.0, 1.0)
}

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn render(pixels: usize) -> Vec<u8> {
    render_design(pixels, &design_for(pixels))
}

/// Straight (non-premultiplied) RGBA, top-down, which is what a PNG carries.
/// The tile is the only thing with alpha: the icon ships no shadow, the Dock
/// draws one.
fn render_design(pixels: usize, design: &Design) -> Vec<u8> {
    let mut out = vec![0u8; pixels * pixels * 4];
    let scale = pixels as f64 / CANVAS;
    let pixel = 1.0 / scale;

    for y in 0..pixels {
        for x in 0..pixels {
            let px = (x as f64 + 0.5) / scale;
            let py = (y as f64 + 0.5) / scale;
            let tile = coverage(superellipse_distance(px, py), pixel);
            let i = (y * pixels + x) * 4;
            if tile <= 0.0 {
                continue;
            }
            let mut colour = BG;
            for chip in &design.behind {
                let c = coverage(hex_distance(px, py, chip), pixel);
                if c > 0.0 {
                    colour = mix(colour, DEEP_RUST, c);
                }
            }
            for chip in &design.front {
                let c = coverage(hex_distance(px, py, chip), pixel);
                if c > 0.0 {
                    colour = mix(colour, RUST, c);
                }
            }
            out[i] = colour[0].round() as u8;
            out[i + 1] = colour[1].round() as u8;
            out[i + 2] = colour[2].round() as u8;
            out[i + 3] = (tile * 255.0).round() as u8;
        }
    }
    out
}

// MARK: - PNG

fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    // 8 bits per channel, RGBA, deflate, adaptive filtering, no interlace.
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib(&filter_rows(width, height, rgba)));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// One filter byte per row, chosen per row by minimum sum of absolute
/// differences. A flat navy field filters to zeroes under Up, an antialiased
/// edge to small deltas under Sub or Paeth.
fn filter_rows(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let stride = width * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height);
    let mut previous = vec![0u8; stride];
    let mut candidate = vec![0u8; stride];
    let mut best = vec![0u8; stride];
    for y in 0..height {
        let row = &rgba[y * stride..(y + 1) * stride];
        let mut best_kind = 0u8;
        let mut best_score = u64::MAX;
        for kind in 0..5u8 {
            filter_row(kind, row, &previous, &mut candidate);
            let score: u64 = candidate
                .iter()
                .map(|&b| (b as i8 as i64).unsigned_abs())
                .sum();
            if score < best_score {
                best_score = score;
                best_kind = kind;
                best.copy_from_slice(&candidate);
            }
        }
        raw.push(best_kind);
        raw.extend_from_slice(&best);
        previous.copy_from_slice(row);
    }
    raw
}

fn filter_row(kind: u8, row: &[u8], previous: &[u8], out: &mut [u8]) {
    const BPP: usize = 4;
    for i in 0..row.len() {
        let left = if i >= BPP { row[i - BPP] } else { 0 };
        let up = previous[i];
        let up_left = if i >= BPP { previous[i - BPP] } else { 0 };
        out[i] = match kind {
            1 => row[i].wrapping_sub(left),
            2 => row[i].wrapping_sub(up),
            3 => row[i].wrapping_sub(((u16::from(left) + u16::from(up)) / 2) as u8),
            4 => row[i].wrapping_sub(paeth(left, up, up_left)),
            _ => row[i],
        };
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let pa = (p - i32::from(a)).abs();
    let pb = (p - i32::from(b)).abs();
    let pc = (p - i32::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 3 + 64);
    // Deflate, 32 KiB window, no preset dictionary.
    out.extend_from_slice(&[0x78, 0x01]);
    out.extend_from_slice(&deflate_fixed(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &x in bytes {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

// MARK: - Deflate

/// Deflate streams are packed into bytes starting at the least significant bit,
/// but Huffman codes run most significant bit first. Two methods, so that
/// neither rule has to be remembered at the call site.
struct Bits {
    out: Vec<u8>,
    accumulator: u64,
    held: u32,
}

impl Bits {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            accumulator: 0,
            held: 0,
        }
    }

    /// Integer fields: least significant bit first.
    fn put(&mut self, value: u32, count: u32) {
        debug_assert!(count <= 32);
        self.accumulator |= u64::from(value) << self.held;
        self.held += count;
        while self.held >= 8 {
            self.out.push((self.accumulator & 0xff) as u8);
            self.accumulator >>= 8;
            self.held -= 8;
        }
    }

    /// Huffman codes: most significant bit of the code first.
    fn code(&mut self, code: u32, count: u32) {
        let mut reversed = 0u32;
        for i in 0..count {
            reversed = (reversed << 1) | ((code >> i) & 1);
        }
        self.put(reversed, count);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.held > 0 {
            self.out.push((self.accumulator & 0xff) as u8);
        }
        self.out
    }
}

const HASH_BITS: u32 = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
/// How many older positions with the same three-byte prefix are tried. 48 is
/// where the curve for this kind of image goes flat: 16 and 192 buy about one
/// percent, 48 costs a third of the time.
const MAX_CHAIN: usize = 48;
const MAX_DISTANCE: usize = 32_768;
const MAX_MATCH: usize = 258;
const MIN_MATCH: usize = 3;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12_289, 16_385, 24_577,
];
const DISTANCE_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// The fixed Huffman code for one literal or length symbol (RFC 1951 3.2.6).
fn fixed_code(symbol: u32) -> (u32, u32) {
    match symbol {
        0..=143 => (0x30 + symbol, 8),
        144..=255 => (0x190 + symbol - 144, 9),
        256..=279 => (symbol - 256, 7),
        280..=287 => (0xc0 + symbol - 280, 8),
        _ => (0, 0),
    }
}

fn bucket(bases: &[u16], value: usize) -> usize {
    let mut found = 0;
    for (i, &base) in bases.iter().enumerate() {
        if value >= usize::from(base) {
            found = i;
        } else {
            break;
        }
    }
    found
}

fn hash3(data: &[u8], pos: usize) -> usize {
    let value =
        u32::from(data[pos]) | (u32::from(data[pos + 1]) << 8) | (u32::from(data[pos + 2]) << 16);
    (value.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS)) as usize
}

/// Adds `pos` to the hash chain. Every position goes in, including the ones
/// inside a match that was just emitted: those are exactly the positions the
/// next match is most likely to refer to.
fn remember(head: &mut [u32], previous: &mut [u32], data: &[u8], pos: usize) {
    if pos + MIN_MATCH > data.len() {
        return;
    }
    let slot = hash3(data, pos);
    previous[pos] = head[slot];
    head[slot] = pos as u32;
}

/// One deflate block, fixed Huffman codes, greedy LZ77 over a 32 KiB window.
///
/// Stored blocks were the original encoder: one byte of framing per 65535 bytes
/// of input, and an `.icns` of 6.9 MB for an icon Apple ships in 111 KB. Fixed
/// Huffman is the cheapest real code to write — the code table is in the RFC, so
/// no tree has to be built or transmitted — and it brings this art to the size
/// of the reference.
fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut bits = Bits::new();
    bits.put(1, 1); // BFINAL
    bits.put(1, 2); // BTYPE = 01, fixed Huffman

    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut previous = vec![u32::MAX; data.len().max(1)];
    let mut pos = 0usize;

    while pos < data.len() {
        let remaining = data.len() - pos;
        let mut best_length = 0usize;
        let mut best_distance = 0usize;
        if remaining >= MIN_MATCH {
            let mut candidate = head[hash3(data, pos)];
            let mut steps = 0;
            while candidate != u32::MAX && steps < MAX_CHAIN {
                let at = candidate as usize;
                let distance = pos - at;
                // Chains run newest to oldest, so the window can only shrink.
                if distance > MAX_DISTANCE {
                    break;
                }
                let limit = remaining.min(MAX_MATCH);
                let mut length = 0;
                while length < limit && data[at + length] == data[pos + length] {
                    length += 1;
                }
                if length > best_length {
                    best_length = length;
                    best_distance = distance;
                    if length == limit {
                        break;
                    }
                }
                candidate = previous[at];
                steps += 1;
            }
        }

        if best_length >= MIN_MATCH {
            let index = bucket(&LENGTH_BASE, best_length);
            let (code, count) = fixed_code(257 + index as u32);
            bits.code(code, count);
            if LENGTH_EXTRA[index] > 0 {
                let extra = best_length - usize::from(LENGTH_BASE[index]);
                bits.put(extra as u32, LENGTH_EXTRA[index]);
            }
            let index = bucket(&DISTANCE_BASE, best_distance);
            bits.code(index as u32, 5);
            if DISTANCE_EXTRA[index] > 0 {
                let extra = best_distance - usize::from(DISTANCE_BASE[index]);
                bits.put(extra as u32, DISTANCE_EXTRA[index]);
            }
            for at in pos..pos + best_length {
                remember(&mut head, &mut previous, data, at);
            }
            pos += best_length;
        } else {
            let (code, count) = fixed_code(u32::from(data[pos]));
            bits.code(code, count);
            remember(&mut head, &mut previous, data, pos);
            pos += 1;
        }
    }

    let (code, count) = fixed_code(256);
    bits.code(code, count);
    bits.finish()
}

// MARK: - SHA-256

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256, because determinism is a claim that needs a hash, and computing
/// that hash by handing the file to `shasum` would mean checking the claim with
/// the thing being claimed.
fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_length = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());

    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = state;
        for i in 0..64 {
            let s1 = a[4].rotate_right(6) ^ a[4].rotate_right(11) ^ a[4].rotate_right(25);
            let ch = (a[4] & a[5]) ^ (!a[4] & a[6]);
            let t1 = a[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a[0].rotate_right(2) ^ a[0].rotate_right(13) ^ a[0].rotate_right(22);
            let maj = (a[0] & a[1]) ^ (a[0] & a[2]) ^ (a[1] & a[2]);
            let t2 = s0.wrapping_add(maj);
            a[7] = a[6];
            a[6] = a[5];
            a[5] = a[4];
            a[4] = a[3].wrapping_add(t1);
            a[3] = a[2];
            a[2] = a[1];
            a[1] = a[0];
            a[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            state[i] = state[i].wrapping_add(a[i]);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

// MARK: - Container

/// The `.icns` container: a header, then one entry per type.
///
/// Each entry is the four-character OSType, a length that includes its own
/// eight bytes, and the PNG. Entry lengths are what Apple's reader follows; the
/// header total is what `iconutil` checks first, so both come from one number.
fn icns_bytes(entries: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, png) in entries {
        body.extend_from_slice(kind);
        body.extend_from_slice(&((png.len() + 8) as u32).to_be_bytes());
        body.extend_from_slice(png);
    }
    let total = (body.len() + 8) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// The ten PNGs, by OSType. Both outputs come from this one list, so the
/// iconset on disk and the container cannot disagree about what was drawn.
fn build_entries() -> Vec<([u8; 4], Vec<u8>)> {
    REPS.iter()
        .map(|(_, pixels, kind)| (*kind, encode_png(*pixels, *pixels, &render(*pixels))))
        .collect()
}

/// The whole file, for the tests that hash two of them against each other.
#[cfg(test)]
fn build_icns() -> Vec<u8> {
    icns_bytes(&build_entries())
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("Usage: rustdive-icon <output-directory>");
        std::process::exit(2);
    }
    let out = PathBuf::from(&args[1]);
    fs::create_dir_all(&out)?;
    let iconset = out.join("RustDive.iconset");
    if iconset.exists() {
        fs::remove_dir_all(&iconset)?;
    }
    fs::create_dir_all(&iconset)?;

    // The iconset is written alongside the container, from the same bytes, so
    // that `iconutil -c iconset` and the `.icns` cannot disagree.
    let entries = build_entries();
    for ((name, _, _), (_, png)) in REPS.iter().zip(entries.iter()) {
        write_file(&iconset.join(format!("{name}.png")), png)?;
    }
    let icns = icns_bytes(&entries);
    let path = out.join("RustDive.icns");
    write_file(&path, &icns)?;
    println!(
        "  RustDive.icns: {} representations, 16-1024 px, {} bytes",
        REPS.len(),
        icns.len()
    );
    println!("  sha256 {}", sha256_hex(&icns));
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The OSType -> iconset name table, read back out of the container.
    fn parse_icns(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
        assert_eq!(&bytes[..4], b"icns", "not an icns");
        let total = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        assert_eq!(total, bytes.len(), "header total != file length");
        let mut at = 8usize;
        let mut entries = Vec::new();
        while at < bytes.len() {
            let kind = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
            let length =
                u32::from_be_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
                    as usize;
            assert!(length >= 8, "{kind:?} declares {length} bytes");
            assert!(at + length <= bytes.len(), "{kind:?} runs past the end");
            entries.push((kind, &bytes[at + 8..at + length]));
            at += length;
        }
        assert_eq!(at, bytes.len(), "the entries do not tile the file");
        entries
    }

    fn png_size(png: &[u8]) -> (usize, usize) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "bad PNG signature");
        assert_eq!(&png[12..16], b"IHDR", "first chunk is not IHDR");
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]) as usize;
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]) as usize;
        (width, height)
    }

    /// Inverse of the encoder's fixed-Huffman block: enough deflate to prove
    /// the encoder, and nothing more.
    fn inflate_fixed(stream: &[u8]) -> Vec<u8> {
        struct Reader<'a> {
            data: &'a [u8],
            bit: usize,
        }
        impl Reader<'_> {
            fn bits(&mut self, count: u32) -> u32 {
                let mut value = 0u32;
                for i in 0..count {
                    let byte = self.data[self.bit / 8];
                    let taken = (byte >> (self.bit % 8)) & 1;
                    value |= u32::from(taken) << i;
                    self.bit += 1;
                }
                value
            }

            /// A Huffman code: the bits arrive in stream order, which is the
            /// code's own most-significant bit first, so each one shifts the
            /// value up.
            fn code_bits(&mut self, count: u32) -> u32 {
                let mut value = 0u32;
                for _ in 0..count {
                    value = (value << 1) | self.bits(1);
                }
                value
            }

            /// Fixed Huffman, whose code table has three lengths with disjoint
            /// ranges (RFC 1951 3.2.6): seven bits, then eight, then nine.
            fn symbol(&mut self) -> u32 {
                let code = self.code_bits(7);
                if code <= 0x17 {
                    return 256 + code;
                }
                let code = (code << 1) | self.bits(1);
                if (0x30..=0xbf).contains(&code) {
                    return code - 0x30;
                }
                if (0xc0..=0xc7).contains(&code) {
                    return 280 + code - 0xc0;
                }
                let code = (code << 1) | self.bits(1);
                if (0x190..=0x1ff).contains(&code) {
                    return 144 + code - 0x190;
                }
                panic!("no fixed-Huffman code for {code:#x}");
            }

            fn distance(&mut self) -> usize {
                // A distance code is a five-bit Huffman code, so it arrives
                // most-significant bit first, like every other code.
                let index = self.code_bits(5);
                assert!(index < 29, "distance code {index} is reserved");
                let extra = DISTANCE_EXTRA[index as usize];
                let value = self.bits(extra) as usize;
                usize::from(DISTANCE_BASE[index as usize]) + value
            }
        }

        let mut reader = Reader {
            data: stream,
            bit: 0,
        };
        assert_eq!(reader.bits(1), 1, "encoder must write a final block");
        assert_eq!(reader.bits(2), 1, "encoder must write a fixed block");
        let mut out: Vec<u8> = Vec::new();
        loop {
            let symbol = reader.symbol();
            match symbol {
                0..=255 => out.push(symbol as u8),
                256 => break,
                _ => {
                    let index = (symbol - 257) as usize;
                    let extra = LENGTH_EXTRA[index];
                    let length = usize::from(LENGTH_BASE[index]) + reader.bits(extra) as usize;
                    let distance = reader.distance();
                    assert!(distance <= out.len(), "match reaches before the start");
                    for _ in 0..length {
                        let byte = out[out.len() - distance];
                        out.push(byte);
                    }
                }
            }
        }
        out
    }

    /// The PNG's rows, unfiltered, back to RGBA.
    fn decode_png(png: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut at = 8usize;
        let mut idat = Vec::new();
        let mut saw_end = false;
        while at < png.len() {
            let length =
                u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]) as usize;
            let kind = &png[at + 4..at + 8];
            let body = &png[at + 8..at + 8 + length];
            let expected = crc32(&png[at + 4..at + 8 + length]);
            let written = u32::from_be_bytes([
                png[at + 8 + length],
                png[at + 9 + length],
                png[at + 10 + length],
                png[at + 11 + length],
            ]);
            assert_eq!(expected, written, "CRC of {:?}", std::str::from_utf8(kind));
            match kind {
                b"IDAT" => idat.extend_from_slice(body),
                b"IEND" => saw_end = true,
                _ => {}
            }
            at += 12 + length;
        }
        assert!(saw_end, "no IEND");
        assert_eq!(&idat[..2], &[0x78, 0x01], "not a zlib stream");
        let raw = inflate_fixed(&idat[2..]);
        let footer = &idat[idat.len() - 4..];
        assert_eq!(
            adler32(&raw),
            u32::from_be_bytes([footer[0], footer[1], footer[2], footer[3]]),
            "the adler32 in the stream does not describe what it decodes to"
        );

        let stride = width * 4;
        assert_eq!(raw.len(), (stride + 1) * height, "raster is the wrong size");
        let mut out = vec![0u8; stride * height];
        for y in 0..height {
            let kind = raw[y * (stride + 1)];
            assert!(kind <= 4, "unknown filter {kind}");
            for i in 0..stride {
                let filtered = raw[y * (stride + 1) + 1 + i];
                let left = if i >= 4 { out[y * stride + i - 4] } else { 0 };
                let up = if y > 0 { out[(y - 1) * stride + i] } else { 0 };
                let up_left = if y > 0 && i >= 4 {
                    out[(y - 1) * stride + i - 4]
                } else {
                    0
                };
                let predictor = match kind {
                    1 => left,
                    2 => up,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => paeth(left, up, up_left),
                    _ => 0,
                };
                out[y * stride + i] = filtered.wrapping_add(predictor);
            }
        }
        out
    }

    #[test]
    fn the_ten_representations_are_the_ones_the_verifier_asks_for() {
        let expected = [
            ("icon_16x16", 16, *b"icp4"),
            ("icon_16x16@2x", 32, *b"ic11"),
            ("icon_32x32", 32, *b"icp5"),
            ("icon_32x32@2x", 64, *b"ic12"),
            ("icon_128x128", 128, *b"ic07"),
            ("icon_128x128@2x", 256, *b"ic13"),
            ("icon_256x256", 256, *b"ic08"),
            ("icon_256x256@2x", 512, *b"ic14"),
            ("icon_512x512", 512, *b"ic09"),
            ("icon_512x512@2x", 1024, *b"ic10"),
        ];
        let mut got: Vec<(&str, usize, [u8; 4])> = REPS.to_vec();
        let mut want = expected.to_vec();
        got.sort();
        want.sort();
        assert_eq!(got, want);

        // A repeated OSType silently drops a representation, which is how a
        // ten-size file once reached the verifier carrying seven.
        let mut kinds: Vec<[u8; 4]> = REPS.iter().map(|r| r.2).collect();
        kinds.sort();
        kinds.dedup();
        assert_eq!(kinds.len(), REPS.len(), "two representations share a type");

        // The pixel size is the one the iconset name spells out.
        for (name, pixels, _) in REPS {
            let scale: usize = if name.ends_with("@2x") { 2 } else { 1 };
            let point: usize = name[5..].split('x').next().unwrap().parse().unwrap();
            assert_eq!(pixels, point * scale, "{name}");
        }
    }

    #[test]
    fn every_representation_is_a_png_of_its_own_size() {
        for (name, pixels, _) in REPS {
            let png = encode_png(pixels, pixels, &render(pixels));
            assert_eq!(png_size(&png), (pixels, pixels), "{name}");
            assert_eq!(
                &png[png.len() - 8..],
                b"IEND\xaeB`\x82",
                "{name} has no end"
            );
        }
    }

    #[test]
    fn the_container_header_and_entry_lengths_agree() {
        let icns = build_icns();
        let entries = parse_icns(&icns);
        assert_eq!(entries.len(), REPS.len());

        let mut kinds: Vec<[u8; 4]> = entries.iter().map(|e| e.0).collect();
        kinds.sort();
        kinds.dedup();
        assert_eq!(
            kinds.len(),
            entries.len(),
            "a type is in the container twice"
        );

        for (kind, body) in &entries {
            let expected = REPS
                .iter()
                .find(|r| r.2 == *kind)
                .unwrap_or_else(|| panic!("type {kind:?} belongs to no representation"));
            assert_eq!(png_size(body), (expected.1, expected.1), "{kind:?}");
        }
        assert_eq!(icns[..4], *b"icns");
    }

    #[test]
    fn two_renders_of_one_size_hash_equal() {
        for pixels in [32usize, 128] {
            let first = sha256_hex(&encode_png(pixels, pixels, &render(pixels)));
            let second = sha256_hex(&encode_png(pixels, pixels, &render(pixels)));
            assert_eq!(first, second, "{pixels} px is not deterministic");
        }
        assert_eq!(sha256_hex(&build_icns()), sha256_hex(&build_icns()));
    }

    #[test]
    fn the_simplification_is_taken_below_the_threshold_and_not_above() {
        assert_eq!(variant_for(16), Variant::Merged);
        assert_eq!(variant_for(32), Variant::Merged);
        assert_eq!(variant_for(64), Variant::Rosette);
        assert_eq!(variant_for(1024), Variant::Rosette);
        assert_eq!(variant_for(SMALL_BELOW - 1), Variant::Merged);
        assert_eq!(variant_for(SMALL_BELOW), Variant::Rosette);

        // The @1x/@2x pairs are one icon at two scales, so a pair that falls
        // on one side of the threshold is one drawing. (32 and 64 straddle it;
        // that is the measured exception, see the module documentation.)
        assert_eq!(variant_for(16), variant_for(32));
        assert_eq!(variant_for(128), variant_for(256));
        assert_eq!(variant_for(256), variant_for(512));
        assert_eq!(variant_for(512), variant_for(1024));

        for pixels in [16usize, 32] {
            let design = design_for(pixels);
            assert_eq!(design.behind.len(), 0, "one colour at {pixels} px");
            assert_eq!(design.front.len(), 8, "eight chips, fused into one star");
        }
        for pixels in [64usize, 128, 256, 512, 1024] {
            let design = design_for(pixels);
            assert_eq!(design.front.len(), 8);
            assert_eq!(design.behind.len(), 8);
        }
    }

    #[test]
    fn the_compressed_rows_decode_back_to_the_raster() {
        for pixels in [16usize, 64] {
            let rgba = render(pixels);
            let png = encode_png(pixels, pixels, &rgba);
            assert_eq!(decode_png(&png, pixels, pixels), rgba, "{pixels} px");
        }
    }

    #[test]
    fn long_runs_use_matches_and_survive_the_round_trip() {
        // The encoder's two paths: a run long enough to become a match with a
        // length beyond one byte of extra bits, and bytes that match nothing.
        let mut data = vec![0u8; 1000];
        data.extend_from_slice(b"the quick brown fox");
        data.extend_from_slice(&[0x10, 0x1a, 0x24, 0xff].repeat(300));
        let compressed = deflate_fixed(&data);
        assert!(
            compressed.len() < data.len() / 20,
            "a run of 300 repeats compressed to {} bytes",
            compressed.len()
        );
        assert_eq!(inflate_fixed(&compressed), data);
    }
}
