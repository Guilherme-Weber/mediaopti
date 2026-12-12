//! Fuzzing of the parsers of external data (test builds only): random inputs and mutations of
//! valid ones for every parser of bytes or text that comes from outside the app (picture and
//! audio headers, ffmpeg and 7-Zip output, VMAF logs, the history and journal files, GitHub's
//! release answer). No dependencies: its own generator, so it runs in every stable `cargo test`
//! and in CI. Why not cargo-fuzz: `docs/adr/0009-in-tree-fuzz-harness.md`.
//!
//! Each target is a `fuzz_*` test next to its parser, which calls [`run`] (bytes) or
//! [`run_text`] (text mutations) with valid seeds and checks the parser's invariants. Long run:
//!
//! ```text
//! $env:MEDIAOPTI_FUZZ_ITERS = 2000000; cargo test --profile fuzz fuzz_
//! ```
//!
//! `MEDIAOPTI_FUZZ_SEED` sets the seed (the default is fixed, so CI is reproducible). A failure
//! prints the target, the seed, the iteration and the input in hex.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// Iterations per target: `MEDIAOPTI_FUZZ_ITERS`, else 20 thousand (quick in the test profile).
pub fn iters() -> u64 {
    std::env::var("MEDIAOPTI_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000)
}

fn seed() -> u64 {
    std::env::var("MEDIAOPTI_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED_0F7A)
}

/// SplitMix64: fast, no global state, reproducible from its seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n` (`n` > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// An "interesting" 32-bit value: sign and size edges, which reach overflows and corrupt
    /// lengths sooner than uniform values. Lengths in these formats are mostly big-endian
    /// (PNG, JPEG, FLAC) and some little-endian (GIF, WebP, Vorbis): both orders are written.
    fn edge_u32(&mut self) -> u32 {
        const V: [u32; 14] = [
            0,
            1,
            2,
            7,
            8,
            0xFF,
            0x100,
            0x7FFF,
            0x8000,
            0xFFFF,
            0x1_0000,
            0x7FFF_FFFF,
            0x8000_0000,
            0xFFFF_FFFF,
        ];
        if self.chance(4) {
            self.next() as u32
        } else {
            V[self.below(V.len())]
        }
    }

    /// Where a field of `w` bytes goes: half the time aligned, half anywhere.
    fn field(&mut self, len: usize, w: usize) -> Option<usize> {
        if len < w {
            None
        } else if self.chance(2) {
            Some(self.below(len / w) * w)
        } else {
            Some(self.below(len - w + 1))
        }
    }
}

/// One mutation: a bit flip, a random byte, an edge value in a 2 or 4-byte field (either
/// byte order), a small step on a length already there, a copied run, a cut, an extension or
/// a removal.
pub fn mutate(r: &mut Rng, b: &mut Vec<u8>) {
    match r.below(12) {
        0 | 1 if !b.is_empty() => {
            let i = r.below(b.len());
            b[i] ^= 1 << r.below(8);
        }
        2 if !b.is_empty() => {
            let i = r.below(b.len());
            b[i] = r.next() as u8;
        }
        3 => {
            if let Some(i) = r.field(b.len(), 2) {
                let v = r.edge_u32() as u16;
                let bytes = if r.chance(2) {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                };
                b[i..i + 2].copy_from_slice(&bytes);
            }
        }
        4 | 5 => {
            if let Some(i) = r.field(b.len(), 4) {
                let v = r.edge_u32();
                let bytes = if r.chance(2) {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                };
                b[i..i + 4].copy_from_slice(&bytes);
            }
        }
        6 | 7 => {
            // +-1..16 on a big-endian u16 or u32 already there (lengths one too many or few).
            let w = if r.chance(2) { 2 } else { 4 };
            if let Some(i) = r.field(b.len(), w) {
                let d = r.below(16) as u32 + 1;
                let mut x = [0u8; 4];
                x[4 - w..].copy_from_slice(&b[i..i + w]);
                let v = u32::from_be_bytes(x);
                let v = if r.chance(2) {
                    v.wrapping_add(d)
                } else {
                    v.wrapping_sub(d)
                };
                b[i..i + w].copy_from_slice(&v.to_be_bytes()[4 - w..]);
            }
        }
        8 if b.len() >= 2 => {
            let n = r.below(b.len().min(32)) + 1;
            let from = r.below(b.len() - n + 1);
            let to = r.below(b.len() - n + 1);
            b.copy_within(from..from + n, to);
        }
        9 => {
            // A cut (rare: it breaks the whole structure) or a run removed from the middle.
            if r.chance(3) {
                b.truncate(r.below(b.len() + 1));
            } else if !b.is_empty() {
                let at = r.below(b.len());
                let n = (r.below(16) + 1).min(b.len() - at);
                b.drain(at..at + n);
            }
        }
        _ => {
            let n = r.below(64) + 1;
            b.extend(r.bytes(n));
        }
    }
}

/// Mutations in a row: 1 half the time, rarely more than 4 (inputs near the seeds get past
/// the headers and reach the fields inside).
fn mutations(r: &mut Rng) -> usize {
    let mut n = 1;
    while n < 8 && r.chance(2) {
        n += 1;
    }
    n
}

/// Runs `f` on `iters()` inputs: one in eight random (up to `max_len` bytes), the rest
/// mutations of the seeds. A panic is the target's failure, printed with its input.
pub fn run(name: &str, seeds: &[Vec<u8>], max_len: usize, mut f: impl FnMut(&[u8])) {
    let s = seed();
    let mut r = Rng::new(s ^ fnv(name));
    for it in 0..iters() {
        let mut b = if seeds.is_empty() || r.chance(8) {
            let len = r.below(max_len + 1);
            r.bytes(len)
        } else {
            seeds[r.below(seeds.len())].clone()
        };
        for _ in 0..mutations(&mut r) {
            mutate(&mut r, &mut b);
        }
        b.truncate(max_len);
        check(name, s, it, &b, || f(&b));
    }
}

/// Pieces that change the structure of the texts the app reads: ffmpeg listings and logs,
/// 7-Zip listings, the history and journal lines, JSON.
const TOKENS: [&str; 40] = [
    "\n",
    "\r\n",
    "\t",
    " = ",
    ": ",
    ", ",
    "Input #0, ",
    "  Stream #0:",
    "  Duration: ",
    ": Video: ",
    ": Audio: ",
    ": Subtitle: ",
    ": Attachment: ",
    "(attached pic)",
    "Chapter #0:",
    "#tb 0: ",
    "1/0",
    "psnr_y:",
    "inf",
    "nan",
    "-1",
    "99999999999999999999",
    "1e999",
    "Path = ",
    "Folder = +",
    "Encrypted = +",
    "..",
    "\\",
    "/",
    "C:",
    "+\t",
    "-\t",
    "{",
    "}",
    "[",
    "]",
    "\"",
    "\"frames\"",
    "\"metrics\"",
    "\"vmaf\"",
];

/// A text mutation: grammar tokens, runs removed, lines duplicated, swapped or removed, a
/// character replaced by printable ASCII; one time in eight, a byte mutation (lossy UTF-8).
fn mutate_text(r: &mut Rng, t: &mut String) {
    let at = |r: &mut Rng, t: &str| {
        let mut i = r.below(t.len() + 1);
        while !t.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    match r.below(8) {
        0 | 1 => {
            let i = at(r, t);
            t.insert_str(i, TOKENS[r.below(TOKENS.len())]);
        }
        2 => {
            let (a, b) = (at(r, t), at(r, t));
            t.replace_range(a.min(b)..a.max(b), "");
        }
        3 | 4 => {
            let mut lines: Vec<&str> = t.split('\n').collect();
            let n = lines.len();
            let (i, j) = (r.below(n), r.below(n));
            match r.below(3) {
                0 => lines.swap(i, j),
                1 => lines.insert(j, lines[i]),
                _ if n > 1 => {
                    lines.remove(i);
                }
                _ => {}
            }
            *t = lines.join("\n");
        }
        5 | 6 if !t.is_empty() => {
            let i = at(r, t);
            let end = t[i..].chars().next().map_or(i, |c| i + c.len_utf8());
            let c = char::from(b' ' + r.below(95) as u8);
            t.replace_range(i..end, c.encode_utf8(&mut [0; 4]));
        }
        _ => {
            let mut b = std::mem::take(t).into_bytes();
            mutate(r, &mut b);
            *t = String::from_utf8_lossy(&b).into_owned();
        }
    }
}

/// Like [`run`], for text parsers, with text mutations.
pub fn run_text(name: &str, seeds: &[&str], max_len: usize, mut f: impl FnMut(&str)) {
    let s = seed();
    let mut r = Rng::new(s ^ fnv(name));
    for it in 0..iters() {
        let mut t = if seeds.is_empty() {
            String::new()
        } else {
            seeds[r.below(seeds.len())].to_string()
        };
        for _ in 0..mutations(&mut r) {
            mutate_text(&mut r, &mut t);
        }
        if t.len() > max_len {
            let mut i = max_len;
            while !t.is_char_boundary(i) {
                i -= 1;
            }
            t.truncate(i);
        }
        check(name, s, it, t.as_bytes(), || f(&t));
    }
}

/// Runs the target; on a panic, prints what reproduces it and passes the panic on.
fn check(name: &str, seed: u64, it: u64, input: &[u8], f: impl FnOnce()) {
    if let Err(p) = catch_unwind(AssertUnwindSafe(f)) {
        eprintln!(
            "fuzz {name}: failed at iteration {it} (MEDIAOPTI_FUZZ_SEED={seed}); {} bytes of input: {}",
            input.len(),
            hex(&input[..input.len().min(512)])
        );
        resume_unwind(p);
    }
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xCBF2_9CE4_8422_2325, |h, c| {
        (h ^ u64::from(c)).wrapping_mul(0x100_0000_01B3)
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generator_is_reproducible_and_mutations_never_panic() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert!((0..100).all(|_| a.next() == b.next()));
        let mut r = Rng::new(1);
        let mut v = Vec::new();
        let mut t = String::new();
        for _ in 0..100_000 {
            mutate(&mut r, &mut v);
            v.truncate(4096);
            mutate_text(&mut r, &mut t);
            t.truncate(t.floor_char_boundary(4096));
        }
    }

    #[test]
    fn no_seeds_is_fine() {
        run("empty", &[], 16, |b| assert!(b.len() <= 16));
        run_text("empty_text", &[], 16, |t| assert!(t.len() <= 16));
    }

    #[test]
    #[should_panic(expected = "target")]
    fn a_panic_in_the_target_is_passed_on() {
        run("test", &[vec![1, 2, 3]], 16, |_| panic!("target"));
    }
}
