//! Made-up command lines for the argument spill.
//!
//! A failing case is saved beside this file as `supervisor_proptests.proptest-regressions` and tried first on later runs.

use std::collections::BTreeSet;
use std::path::PathBuf;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::FileFailurePersistence;

use super::{ARGV_LIMITS, ArgvLimits, spill_oversized_args};

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    // why: PROPTEST_CASES=<n> must still raise the count for a deeper run
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config.failure_persistence = Some(Box::new(FileFailurePersistence::WithSource(
        "proptest-regressions",
    )));
    config
}

/// How far past the excerpt an argument may run before the spill moves it to a file.
const KEPT_INLINE_SLACK: usize = 4_096;
const POINTER_OPEN: &str = "\n\n[Helmroom: only the first part of this ";
const POINTER_MIDDLE: &str = "-byte message is shown above. The complete message is saved at ";
const POINTER_CLOSE: &str = ". Read that whole file before you act or reply.]";

/// What a spilled argument tells the agent: the start of the message and where the rest is.
struct Pointer<'a> {
    excerpt: &'a str,
    full_bytes: usize,
    file: PathBuf,
}

fn read_pointer(arg: &str) -> Option<Pointer<'_>> {
    let (head, file) = arg
        .strip_suffix(POINTER_CLOSE)?
        .rsplit_once(POINTER_MIDDLE)?;
    let (excerpt, full_bytes) = head.rsplit_once(POINTER_OPEN)?;
    Some(Pointer {
        excerpt,
        full_bytes: full_bytes.parse().ok()?,
        file: PathBuf::from(file),
    })
}

/// One argument of up to about `max_bytes` bytes. Large ones repeat a short piece, which keeps them cheap to build.
fn arg(max_bytes: usize) -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        3 => proptest::char::range(' ', '~'),
        3 => select(vec!['é', 'ß', '日', '語', '😀', '\n', '\u{a0}', '\u{2028}', '\u{10ffff}']),
        1 => any::<char>(),
    ];
    let piece = vec(ch, 1..6).prop_map(String::from_iter);
    prop_oneof![
        2 => vec(any::<char>(), 0..24).prop_map(String::from_iter),
        // why: the short ASCII lead moves the excerpt limit to every position inside a multi-byte character
        3 => ("[a-z]{0,3}", piece, 0..max_bytes).prop_map(|(lead, piece, bytes)| {
            format!("{lead}{}", piece.repeat(bytes / piece.len()))
        }),
    ]
}

/// Limits shaped like the shipped ones: an argument that is kept inline always fits the per-argument limit.
fn limits() -> impl Strategy<Value = ArgvLimits> {
    (1usize..2_000, 0usize..4_000, 0usize..12_000).prop_map(
        |(excerpt, per_arg_room, total_room)| {
            let per_arg = excerpt + KEPT_INLINE_SLACK + per_arg_room;
            ArgvLimits {
                per_arg,
                total: per_arg + total_room,
                excerpt,
            }
        },
    )
}

/// Spills `args` into a fresh folder, checks every promise the spill makes and hands back the new command line.
fn check_spill(args: &[String], limits: ArgvLimits) -> Result<Vec<String>, TestCaseError> {
    let workdir = tempfile::tempdir().expect("tempdir");
    let messages = workdir.path().join(".helmroom").join("messages");
    let kept_inline = limits.excerpt + KEPT_INLINE_SLACK;
    let fits = |args: &[String]| {
        args.iter().all(|arg| arg.len() <= limits.per_arg)
            && args.iter().map(String::len).sum::<usize>() <= limits.total
    };

    let spilled = spill_oversized_args(args.to_vec(), workdir.path(), limits);
    prop_assert!(spilled.is_ok(), "{spilled:?}");
    let out = spilled.unwrap();
    prop_assert_eq!(out.len(), args.len());

    let mut moved = BTreeSet::new();
    for (original, shown) in args.iter().zip(&out) {
        if shown == original {
            continue;
        }
        let pointer = read_pointer(shown);
        prop_assert!(
            pointer.is_some(),
            "a changed argument must end with a pointer to its file"
        );
        let pointer = pointer.unwrap();
        prop_assert!(
            original.len() > kept_inline,
            "a {}-byte argument is small enough to stay inline",
            original.len()
        );

        // why: the excerpt must be the start of the message, cut between characters and as late as the limit allows
        prop_assert!(original.starts_with(pointer.excerpt));
        prop_assert!(original.is_char_boundary(pointer.excerpt.len()));
        prop_assert!(pointer.excerpt.len() <= limits.excerpt);
        prop_assert!(
            limits.excerpt - pointer.excerpt.len() < 4,
            "the cut gave up more than one character: {} of {} bytes",
            pointer.excerpt.len(),
            limits.excerpt
        );

        prop_assert_eq!(pointer.full_bytes, original.len());
        prop_assert!(
            pointer.file.starts_with(&messages),
            "{:?} is outside {messages:?}",
            pointer.file
        );
        let saved = std::fs::read_to_string(&pointer.file);
        prop_assert!(
            saved.is_ok_and(|saved| saved == *original),
            "{:?} does not hold the whole message",
            pointer.file
        );
        moved.insert(original);
    }

    let largest = out.iter().map(String::len).max().unwrap_or(0);
    prop_assert!(
        largest <= limits.per_arg,
        "a {largest}-byte argument is over the per-argument limit"
    );
    // why: the spill stops once every argument is near excerpt size, so the total is only certain while that many of them fit it
    prop_assert!(fits(&out) || largest <= kept_inline);
    if args.len() * kept_inline <= limits.total {
        prop_assert!(
            fits(&out),
            "{} short arguments must end up fitting",
            args.len()
        );
    }

    let files = std::fs::read_dir(&messages).map_or(0, Iterator::count);
    prop_assert_eq!(files, moved.len());
    if fits(args) {
        prop_assert_eq!(&out, args);
        prop_assert!(!messages.exists());
    }

    // why: a retry of the same turn must reuse the same files, and a spilled command line is already final
    let retry = spill_oversized_args(args.to_vec(), workdir.path(), limits).ok();
    prop_assert_eq!(retry.as_ref(), Some(&out));
    let again = spill_oversized_args(out.clone(), workdir.path(), limits).ok();
    prop_assert_eq!(again.as_ref(), Some(&out));
    prop_assert_eq!(
        std::fs::read_dir(&messages).map_or(0, Iterator::count),
        files
    );
    Ok(out)
}

proptest! {
    #![proptest_config(config(96))]

    #[test]
    fn spilled_arguments_fit_the_limits_and_lose_nothing(
        (limits, args) in limits().prop_flat_map(|limits| {
            (Just(limits), vec(arg(limits.total + limits.per_arg), 0..6))
        }),
    ) {
        check_spill(&args, limits)?;
    }
}

proptest! {
    #![proptest_config(config(12))]

    #[test]
    fn the_shipped_limits_hold_for_a_prompt_and_a_system_prompt(
        prompt in arg(ARGV_LIMITS.total + ARGV_LIMITS.per_arg),
        system_prompt in arg(2 * ARGV_LIMITS.per_arg),
    ) {
        let args = [
            "-p".to_string(),
            prompt,
            "--append-system-prompt".to_string(),
            system_prompt,
        ];
        let out = check_spill(&args, ARGV_LIMITS)?;
        // why: Linux refuses any one argument of 128 KiB, and Windows any command line of 32,767 characters
        prop_assert!(out.iter().all(|arg| arg.len() < 128 * 1024));
        if cfg!(windows) {
            let quoted: usize = out.iter().map(|arg| arg.len() + 3).sum();
            prop_assert!(quoted < 32_767, "{quoted} bytes of arguments");
        }
    }
}
