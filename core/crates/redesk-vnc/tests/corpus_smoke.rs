//! Poor man's fuzz run for hosts without nightly + cargo-fuzz: replays the checked-in seed corpus
//! of the four decoder fuzz targets and then mutates it (bit flips, byte overwrites, truncation,
//! splices) with a fixed seed. Anything but a panic/hang is fine: decode errors are expected.
//! It drives the very same `run_rect` / `run_cursor` the cargo-fuzz targets use.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "../fuzz/fuzz_common.rs"]
mod common;
#[path = "support/encoders.rs"]
mod encoders;

use std::fs;
use std::path::Path;

use encoders::Rng;
use redesk_vnc::encodings::ids;

/// Override with `SMOKE_ROUNDS=100000` for a longer local run.
fn rounds() -> usize {
    std::env::var("SMOKE_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500)
}

fn seeds(target: &str) -> Vec<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fuzz/corpus")
        .join(target);
    let mut out: Vec<Vec<u8>> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| fs::read(e.unwrap().path()).unwrap())
        .collect();
    assert!(!out.is_empty(), "no seeds in {dir:?}");
    out.sort();
    out
}

fn mutate(rng: &mut Rng, base: &[u8], other: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(6) {
            0 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] ^= 1 << rng.below(8);
            }
            1 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = rng.byte();
            }
            2 => v.truncate(rng.below(v.len() + 1)),
            3 => {
                let at = rng.below(v.len() + 1);
                v.splice(at..at, other.iter().copied().take(rng.below(24)));
            }
            4 if !v.is_empty() => {
                // Boundary values are where the length bugs live.
                let i = rng.below(v.len());
                v[i] = [0, 1, 0x7F, 0x80, 0xFE, 0xFF][rng.below(6)];
            }
            _ => v.push(rng.byte()),
        }
    }
    v
}

fn smoke(target: &str, run: impl Fn(&[u8])) {
    let seeds = seeds(target);
    let mut rng = Rng(0x5EED ^ target.len() as u64);
    for seed in &seeds {
        run(seed);
        for _ in 0..rounds() {
            let other = &seeds[rng.below(seeds.len())];
            run(&mutate(&mut rng, seed, other));
        }
    }
}

#[test]
fn hextile_corpus_smoke() {
    smoke("hextile", |d| common::run_rect(ids::HEXTILE, d, false));
}

#[test]
fn zrle_corpus_smoke() {
    smoke("zrle", |d| common::run_rect(ids::ZRLE, d, true));
}

#[test]
fn tight_corpus_smoke() {
    smoke("tight", |d| common::run_rect(ids::TIGHT, d, false));
}

#[test]
fn cursor_corpus_smoke() {
    smoke("cursor", common::run_cursor);
}

/// A real JPEG rect (zune-jpeg path) mutated in memory. `SMOKE_WRITE_SEED=1` also stores the
/// unmodified rect as a corpus seed for the cargo-fuzz tight target.
#[test]
fn tight_jpeg_mutation_smoke() {
    use jpeg_encoder::{ColorType, Encoder};
    let rgb: Vec<u8> = (0..16 * 16)
        .flat_map(|i| [(i % 200) as u8, (i / 2) as u8, 90])
        .collect();
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 80)
        .encode(&rgb, 16, 16, ColorType::Rgb)
        .unwrap();
    let mut seed = vec![15, 15, 0, 0, 15, 15, 0, 0x90];
    seed.extend(encoders::compact_len(jpeg.len()));
    seed.extend(&jpeg);
    if std::env::var_os("SMOKE_WRITE_SEED").is_some() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/tight/jpeg-16x16");
        fs::write(path, &seed).unwrap();
    }
    let mut rng = Rng(0x1BE6);
    for _ in 0..rounds() {
        common::run_rect(ids::TIGHT, &mutate(&mut rng, &seed, &seed), false);
    }
}
