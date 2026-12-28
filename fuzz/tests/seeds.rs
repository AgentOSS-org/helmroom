//! Runs every fuzz target on its seeds and on changed copies of them, with the ordinary toolchain and without libFuzzer.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

type Target = fn(&[u8]);

const TARGETS: [(&str, Target); 5] = [
    ("fuzz_redact_secrets", helmroom_fuzz::redact_secrets),
    ("fuzz_cron_schedule", helmroom_fuzz::cron_schedule),
    ("fuzz_skill_pull_detect", helmroom_fuzz::skill_pull_detect),
    ("fuzz_platform_shim", helmroom_fuzz::platform_shim),
    ("fuzz_pin_context", helmroom_fuzz::pin_context),
];
const SPECIAL: &[u8] = b"\0\n\r\t \"'%*/\\-,@:{}[]$~.\x7f\x80\xff";

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn names_in(folder: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(folder).unwrap_or_else(|e| panic!("{}: {e}", folder.display()));
    entries
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .collect()
}

fn seeds(target: &str) -> Vec<(String, Vec<u8>)> {
    let folder = here().join("seeds").join(target);
    let read = |name: String| {
        let data = fs::read(folder.join(&name)).expect("seed");
        (name, data)
    };
    names_in(&folder).into_iter().map(read).collect()
}

// why: the same changes on every run, so a failure here can be repeated, and libFuzzer is left to find the new ones
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides.max(1) as u64) as usize
    }
}

fn changed(dice: &mut Dice, seeds: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut data = seeds[dice.roll(seeds.len())].1.clone();
    for _ in 0..=dice.roll(4) {
        let at = dice.roll(data.len() + 1);
        match dice.roll(7) {
            0 if at < data.len() => data[at] ^= 1 << dice.roll(8),
            1 if at < data.len() => data[at] = SPECIAL[dice.roll(SPECIAL.len())],
            2 => data.insert(at, SPECIAL[dice.roll(SPECIAL.len())]),
            3 => data.insert(at, dice.roll(256) as u8),
            4 => {
                let end = (at + dice.roll(12)).min(data.len());
                data.drain(at..end);
            }
            5 => {
                let end = (at + dice.roll(40)).min(data.len());
                let copy = data[at..end].to_vec();
                data.splice(at..at, copy);
            }
            _ => {
                let other = &seeds[dice.roll(seeds.len())].1;
                let from = dice.roll(other.len() + 1);
                data.truncate(at);
                data.extend_from_slice(&other[from..]);
            }
        }
    }
    data
}

#[test]
fn every_target_passes_its_seeds() {
    for (target, run) in TARGETS {
        let seeds = seeds(target);
        assert!(seeds.len() >= 10, "{target} has only {} seeds", seeds.len());
        for (name, data) in seeds {
            let outcome = std::panic::catch_unwind(|| run(&data));
            assert!(outcome.is_ok(), "{target} fails on the seed {name}");
        }
    }
}

#[test]
fn every_target_passes_changed_seeds() {
    let rounds: usize = std::env::var("HELMROOM_FUZZ_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(4000);
    for (number, (target, run)) in TARGETS.into_iter().enumerate() {
        let seeds = seeds(target);
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15 + number as u64);
        for round in 0..rounds {
            let data = changed(&mut dice, &seeds);
            let outcome = std::panic::catch_unwind(|| run(&data));
            assert!(
                outcome.is_ok(),
                "{target} fails in round {round} on {data:?}"
            );
        }
    }
}

#[test]
fn every_target_takes_any_short_input() {
    for (target, run) in TARGETS {
        run(&[]);
        for first in 0..=255u8 {
            run(&[first]);
            for second in [0u8, 1, 7, b' ', b'*', b'{', 0x80, 0xff] {
                let outcome = std::panic::catch_unwind(|| run(&[first, second, second, first]));
                assert!(outcome.is_ok(), "{target} fails on {first} {second}");
            }
        }
    }
}

#[test]
fn every_target_is_named_in_all_three_places() {
    let listed: BTreeSet<String> = TARGETS.iter().map(|(name, _)| name.to_string()).collect();
    let files: BTreeSet<String> = names_in(&here().join("fuzz_targets"))
        .iter()
        .map(|name| name.trim_end_matches(".rs").to_string())
        .collect();
    assert_eq!(files, listed, "fuzz_targets/ and this test differ");
    assert_eq!(
        names_in(&here().join("seeds")),
        listed,
        "seeds/ and this test differ"
    );
    let manifest = fs::read_to_string(here().join("Cargo.toml")).expect("Cargo.toml");
    for name in &listed {
        assert!(
            manifest.contains(&format!("name = \"{name}\"")),
            "{name} has no [[bin]]"
        );
        let body = fs::read_to_string(here().join("fuzz_targets").join(format!("{name}.rs")));
        let function = name.trim_start_matches("fuzz_");
        assert!(
            body.expect("target")
                .contains(&format!("helmroom_fuzz::{function}(data)"))
        );
    }
}

#[test]
fn the_prefixes_are_still_the_ones_the_redactor_knows() {
    let path = here().join("../crates/helmroom-core/src/security.rs");
    let code = fs::read_to_string(path).expect("security.rs");
    let fn_start = code.find("pub fn redact_secrets").expect("redact_secrets");
    let loop_start = fn_start
        + code[fn_start..]
            .find("for prefix in [")
            .expect("prefix loop");
    let list = &code[loop_start..loop_start + code[loop_start..].find("] {").expect("end of list")];
    let in_code: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
    assert_eq!(in_code, helmroom_fuzz::TOKEN_PREFIXES);
}
