# Loom models

Two parts of Helmroom are shared by threads and were only ever tested with the orders a test run happens to
produce. Here [Loom](https://github.com/tokio-rs/loom) runs a small model of each in every order the threads
can take, and a check fails when one order breaks it.

```sh
cargo test --release --manifest-path loom/Cargo.toml
```

About 45 seconds. `LOOM_ALL_ORDERS=1` in front lifts the limits that keep the larger checks short.

| File | Stands for | What every order must keep |
| --- | --- | --- |
| `tests/reader_pool.rs` | `read_conn` and the four pooled readers of `CaptainStore` (`crates/helmroom-store/src/db.rs`) | never more open reads than connections, a connection is back after an error and after a panic, a waiting reader is woken, no deadlock, a reader is not held up by an open write |
| `tests/turn_queue.rs` | the inbox, its drainer, the stop count and the cancel of a turn (`crates/helmroom-server/src/supervisor.rs`) | every message is delivered, merged into a newer report of the same crewmate, or dropped by a cancel that says so; a message a crewmate sent on purpose is never merged away; a message queued before a stop of everything never starts a turn after it; a batch with a human message is never allowed to stay silent; nothing stays queued without a drainer |

## How a model stays honest

A model is a copy, so two things keep it tied to the code.

- **It can fail.** Each file has checks named `broken_by_…` that put one fault into the model (a connection
  kept after an error, a drainer that clears its flag in a second step, and so on). They are ignored in a normal
  run, and a test named `the_model_notices_…` runs each one in a process of its own and demands that it fails
  with the right message.
- **It follows the code.** `the_code_is_still_the_one_this_model_stands_for` reads the real source and compares
  the lines the model was written from. When they change, the check fails and names the line, and the model has
  to be looked at again.

## What a model leaves out

SQLite itself, the agents, and time. A turn is a few steps of a counter, and a timer is a thread that may run
at any moment. Loom also has no unlock that fails or wakes late, so the locks are the ones of the code and
nothing more.

## One gap is kept open on purpose

`a_panic_in_a_turn_leaves_what_is_queued_until_the_next_message` passes only as long as the real code has this
gap: when a turn panics, the drainer of that agent ends, and what is queued behind it waits for the next message
or cancel instead of being run. `docs/VERIFICATION.md` has the details. When the supervisor is repaired, this
check fails, and the model and the check are changed with it.
