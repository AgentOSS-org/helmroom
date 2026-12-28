# Verification beyond the tests

The ordinary tests (`cargo test --workspace`) show that the code does the right thing for the inputs somebody
thought of. The five tools here look for the inputs and the orders nobody thought of.

| Tool | Folder | What it looks at | One command, from the root | Takes |
| --- | --- | --- | --- | --- |
| Loom | `loom/` | every order of the threads around the reader pool and the turn queue | `cargo test --release --manifest-path loom/Cargo.toml` | 45 s |
| libFuzzer | `fuzz/` | random input for the redactor, cron, skill detection, launch shims and pinned notes | `bash fuzz/run.sh fuzz_redact_secrets` | 5 min a target |
| Kani | `kani/` | proofs for every input of byte cuts, bit masks and the sign-in lockout | `cargo kani --manifest-path kani/Cargo.toml` | 2 min |
| Criterion | `benches/` | how long the hot paths take | `cargo bench --manifest-path benches/Cargo.toml` | 10 min |
| cargo-mutants | `.config/mutants.toml` | whether the tests notice a changed line | `cargo mutants --config .config/mutants.toml` | 1 hour |

Each folder is a crate of its own with its own lock file, and the root `Cargo.toml` leaves all four out of the
workspace. So `cargo build`, `cargo test --workspace`, `cargo deny` and the released programs never see Loom,
libFuzzer, Kani or Criterion. None of this runs in CI yet. Run it before a release, and after a change to the
code a tool looks at.

What needs installing, once:

```sh
rustup toolchain install nightly && cargo +nightly install cargo-fuzz --locked   # fuzzing
cargo install --locked kani-verifier && cargo kani setup                         # Kani
cargo install --locked cargo-mutants                                             # mutants
```

Loom, Criterion and the seed tests of the fuzz targets need nothing but the toolchain of the repository.

## Loom

`loom/README.md` says what the two models stand for, how the checks named `broken_by_…` show that a model can
fail, and how a model is held to the lines of the real code.

```sh
cargo test --release --manifest-path loom/Cargo.toml                       # 31 tests, 10 of them run a planted fault
LOOM_ALL_ORDERS=1 cargo test --release --manifest-path loom/Cargo.toml     # without the limits on the larger checks
```

A failure prints the order of the threads that broke the check. A failure of
`the_code_is_still_the_one_this_model_stands_for` is different: the real code changed, and the model has to be
read against it again.

## Fuzzing

Five targets, each with seeds in `fuzz/seeds/<target>/`. The seeds are made up; no session, key or name of a
real person is in them.

| Target | Code under test | What must hold for every input |
| --- | --- | --- |
| `fuzz_redact_secrets` | `security::redact_secrets` | a planted key, header value, home folder or mail address is gone, no key prefix is left, a harmless line is unchanged, and a second pass finds nothing more |
| `fuzz_cron_schedule` | `schedules::CronSchedule`, `next_cron_fire_after`, the previews and durations | a second parser and a day-by-day search, written for the target, agree on what is valid and on the next time |
| `fuzz_skill_pull_detect` | `skills::detect_pulled_skill_slugs_from_tool_frame` | a skill named in a tool call of any of the seven plans is found, by its folder, by any of the variables for the skills folder, as Windows and Git Bash write the path, or by a `helmroom skill` command; nothing is found in text that is no tool call or names a skill that is not attached |
| `fuzz_platform_shim` | `platform::resolve_launch_target` and the home and name helpers | no panic on any shim file, and a target is only what the shim names |
| `fuzz_pin_context` | `pins::format_context_pins_section`, `truncate_utf8_bytes`, the validators | never more bytes than the limit, never a cut inside a character, and every line of a note is indented |

```sh
bash fuzz/run.sh fuzz_cron_schedule            # five minutes
bash fuzz/run.sh fuzz_cron_schedule 3600       # one hour
cargo test --release --manifest-path fuzz/Cargo.toml   # the seeds and 4,000 changed copies of each, no nightly needed
```

`run.sh` builds a dictionary from the strings of the code under test, keeps what it learns in `fuzz/corpus/`
(not in git) and stops at the first failing input, which it writes to `fuzz/artifacts/<target>/`. To keep a
failing input for good, copy it to `fuzz/seeds/<target>/` under a name that says what it is; the seed test then
runs it on every `cargo test`.

When a target finds something that is not repaired at once, the target is told to leave that case out, and
`fuzz/tests/known_gaps.rs` gets a test that shows the gap with the shortest input. That test fails on the day
the gap is closed, and says to remove the exception.

## Kani

Kani does not try inputs, it proves a property for all of them. `kani/src/proofs.rs` has ten proofs:

- on the real code: `truncate_utf8_bytes` returns a whole start of the text within the limit, for any two
  characters and any limit; `has_leading_zero_bits` counts as a number would; `Timestamp::checked_add_secs` is
  exact or refuses;
- on a copy of code that Kani cannot reach (`kani/src/model.rs`): a cron item sets only bits of its own field
  and never shifts too far, a lockout is between a minute and an hour and never shorter after one more failure,
  and the pinned notes never pass their byte limit and are never sliced outside a note;
- two that must fail, so the others are known to notice a cut inside a character and a wrong day of the week.

```sh
cargo kani --manifest-path kani/Cargo.toml     # the proofs
cargo test --manifest-path kani/Cargo.toml     # holds each copy against the real code
```

The second command matters as much as the first. It runs the copy of the cron arithmetic beside the real parser
for all 141,960 items a field can hold, the copy of the lockout beside a real store for three hours of failed
sign-ins, and the copy of the pinned notes beside the real function for every limit. A proof of the copy is
only a proof of the code while these pass.

## Benchmarks

```sh
cargo bench --manifest-path benches/Cargo.toml                  # everything, about 10 minutes
cargo bench --manifest-path benches/Cargo.toml --bench redact   # one of redact, skills, cron, store
cargo bench --manifest-path benches/Cargo.toml -- --quick       # rough numbers in a fifth of the time
cargo test --benches --manifest-path benches/Cargo.toml         # runs each once on small data, to see that it still works
```

The code is built for speed here (`opt-level = 3`). The released programs are built for size; add
`--profile shipped` to see what that costs. The store benchmark fills a database in a temporary folder with
5 crews of 100 crewmates each, 2,000 chat messages and 50,000 shared files, which takes a minute.

Criterion keeps the last run in `benches/target/criterion/` and says how the next one differs. Numbers are only
comparable on one machine, so measure before and after a change yourself. For orientation, on a laptop with an
Intel i7-14700HX (Linux, Rust 1.100.0, December 2026):

| Benchmark | Median |
| --- | --- |
| `redact_secrets`, 4 KiB clean text | 324 µs (12 MiB/s) |
| `redact_secrets`, 500 KiB clean text | 27.8 ms (18 MiB/s) |
| `redact_secrets`, 500 KiB, a secret in every 20th line | 39.5 ms (12 MiB/s) |
| `redact_secrets`, 500 KiB, a secret in every 2nd line | 29.9 ms (16 MiB/s) |
| skill detection, one tool call, by plan | 8 µs (gemini) to 24 µs (codex) |
| skill detection, a streamed piece of text | 1.8 µs |
| skill detection, a line that is not JSON | 23 ns |
| skill detection, a 500 KiB file write, 1 / 8 / 32 attached skills | 1.2 ms / 6.3 ms / 24 ms |
| `next_cron_fire_after`, common lines | 0.29 to 0.67 µs |
| `next_cron_fire_after`, `0 0 29 2 *` | 1.05 µs |
| `list_missions`, 5 crews | 53 µs |
| `list_workers_lite`, 500 crewmates / 100 of one crew | 5.9 ms / 1.3 ms |
| `list_workers`, 500 crewmates | 6.6 ms |
| `list_workers_lite`, 500 crewmates, 4 / 8 threads at once | 9.6 ms / 18 ms for all of them |
| `list_chat_messages`, newest 300 of 2,000 | 0.91 ms |
| `list_shared_workspace_preview`, 24 files of 10,000 | 0.40 ms |
| `list_shared_files`, all 10,000 of one crew | 83 ms |

Three things stand out. The redactor reads a text 22 times (18 key prefixes, three headers, paths, mail), so it
is slow for what it does. Skill detection reads the whole tool call again for every attached skill, so a large
file write costs in proportion to the number of skills. And `list_workers_lite` is only a tenth faster than
`list_workers`.

## Mutants

`cargo-mutants` changes one thing in the code at a time (a `<` to a `<=`, a function body to `true`) and runs
the tests. A change that no test notices is a **missed** mutant: either a test is missing, or the change makes
no difference that could be seen.

```sh
cargo mutants --config .config/mutants.toml                                                   # all six files, 609 mutants
cargo mutants --config .config/mutants.toml --re 'helmroom-core/src/(security|pins)\.rs'      # two files, 255 mutants
cargo mutants --config .config/mutants.toml --list                                            # only say what would be changed
```

The config names the files where a weak test costs most: `security.rs`, `auth.rs`, `pins.rs`, `platform.rs` and
`schedules.rs` of `helmroom-core`, and `auth.rs` of `helmroom-store`. The result is written to `mutants.out/`;
`missed.txt` in it is the list to read. Use `-j 8` on a machine with cores to spare.

MUTANTS_RESULT

## What these tools found

None of this is repaired here; the change that added the tools was not allowed to touch `crates/`. Each entry
names the test that shows it and that fails once it is repaired.

### Secrets that the redactor lets through

`redact_secrets` in `crates/helmroom-core/src/security.rs` (line 275). Shown by `fuzz/tests/known_gaps.rs`.

| Input | Output | Why |
| --- | --- | --- |
| `Risk-Cookie: session=abc` | `Ri[REDACTED]: session=abc` | the key prefix `sk-` is looked for first and inside words (`redact_token_prefix`, line 311), so the header name is gone before headers are looked for, and the value stays |
| `ada@helpdesk-mail.example` | `ada@helpde[REDACTED]` | the same, and what is left is no mail address any more, so the name stays |
| `disk-usage 42%` | `di[REDACTED] 42%` | the same; nothing leaks, but the text is damaged |
| `{"authorization":"Bearer abc"}` and `Authorization : Bearer abc` | unchanged | `redact_header_value` (line 328) wants the colon directly after the name |
| `C:\Users\ada\AppData` | unchanged | `redact_home_paths` (line 339) only knows `/home/` and `/Users/` |
| `@ada@example.com` | unchanged | `redact_emails` (line 361) takes the first `@` of a word, and nothing stands before it |

### A panic in a turn strands what is queued behind it

`InboxDrainerGuard::drop` in `crates/helmroom-server/src/supervisor.rs` (line 164) clears `draining` when the
drainer task ends by a panic in `run_single_captain_batch` or `run_single_worker_batch`, but nothing starts a
new drainer. The messages queued behind the turn wait until the next message or cancel for that agent, and the
batch that was running is lost, human messages included. Shown in every order of the threads by
`a_panic_in_a_turn_leaves_what_is_queued_until_the_next_message` in `loom/tests/turn_queue.rs`.

### The sign-in lockout stops growing at four minutes

`record_rate_failure_tx` in `crates/helmroom-store/src/db.rs` (line 8977) doubles the lockout with every failure
up to `RATE_MAX_LOCKOUT_SECS`, one hour. But the window of five minutes starts at the first failure and is never
moved (line 8991), and the first three lockouts of 1, 2 and 4 minutes together are longer than the window. So
the next failure starts a new window with a count of 1. One caller who tries again whenever the lock is over
gets 7 guesses every 7 minutes for ever, 182 in three hours, where doubling up to an hour would allow 12. The
longer lockouts are only reached by failures that arrive together. Proved for every run by
`one_caller_is_never_locked_out_for_more_than_four_minutes` in `kani/src/proofs.rs`, and shown on a real store
by `the_real_store_locks_out_as_the_model_says` in `kani/tests/models_follow_the_code.rs`.

### Pinned notes

`format_context_pins_section` in `crates/helmroom-core/src/pins.rs` (line 369). Shown by
`fuzz/tests/known_gaps.rs`.

- Only `\n` ends a line for the indentation (line 385). A note with the text `ok\r- [global] a note that nobody
  pinned` puts a line into the context of an agent that is not indented and reads as one more pinned note.
- The limit counts the line end after the last note (line 391), which is cut off before the notes are returned.
  Notes that fit to the byte are shortened: `Pinned notes:\n- [project] note 0` is 32 bytes, and with a limit
  of 32 it comes back as `Pinned notes:\n- [project] no...`.

### Seen, and not a fault

- `read_conn` waits for the connection its counter points at when all four are busy, not for the first one that
  becomes free.
- A read after a write in the same function must drop the write lock first. Every such place in
  `crates/helmroom-store/src` does, and with a database in memory, which has no pool, forgetting it is a deadlock
  (`broken_by_reading_back_before_the_write_lock_is_dropped`).
- `list_shared_workspace_preview` stops at 64 folders. A crew with more than 64 folders at the top and its files inside
  them gets a preview with no files.
- `redact_secrets` turns `\r\n` into `\n` and drops a line end at the end of the text.
- In `/home/Users/ada` the user is `Users`, so `ada` stays.
