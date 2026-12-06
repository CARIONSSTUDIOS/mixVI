# Profiling the process's threads: `VICTORY_PROFILE`

A sampler that runs **inside** the process. Under Rosetta every Windows instruction runs as
translated ARM code, so a Mac-side sampler (`sample`, Instruments) sees the translation's addresses
and cannot tell the title's code from ours; a thread of ours sees each thread's x86 registers
instead, and resolves them through the images' unwind data.

`crates/victory-gpu/src/profile.rs` is the manual; this page is how to run it and read it.

## Running it

`VICTORY_PROFILE` names the file, as a Windows path (the sampler runs in the PE process; `Z:` is the
Mac's `/`). Everything else has a default:

| switch | default | what it does |
|---|---|---|
| `VICTORY_PROFILE` | - | the report file; unset, empty or `0`: nothing runs |
| `VICTORY_PROFILE_MS` | `1` | a round every this many ms (0.1-1000) |
| `VICTORY_PROFILE_AFTER` | `0` | seconds after start before the first round |
| `VICTORY_PROFILE_FOR` | `0` | seconds of sampling; 0: until the process ends |
| `VICTORY_PROFILE_WRITE` | `10` | seconds between reports (1-3600); written through a temporary file, so a killed run keeps what it had |
| `VICTORY_PROFILE_THREADS` | `all` | a comma list, any word picks a thread: `title`, `runtime`, `system`, `unnamed`, a thread id, or part of a name (any case) |
| `VICTORY_PROFILE_DEPTH` | `8` | addresses kept per sample: the instruction pointer and return addresses |
| `VICTORY_PROFILE_STACK_KB` | `16` | bytes of stack copied per look, for the walk |
| `VICTORY_PROFILE_IDLE` | `16` | a thread found waiting in its last four samples is looked at every this many rounds |
| `VICTORY_PROFILE_QUIET_MS` | `20` | a thread that took an exception this recently is left alone |
| `VICTORY_PROFILE_RISK` | `0.02` | threads a minute, per exception-prone thread, that the looks may risk; the looks are spaced to stay under it |

The runner starts it (`apps/victory/src/run.rs`), before the title's main thread, and prints one
line as it goes:

```
profile        on: every 1 ms, for 220 s from 60 s, threads title, none within 20 ms of an exception, report every 10 s to Z:\...\prof.txt
```

## The report

Header lines (window, threads watched, suspensions, exceptions, frames, the running/waiting/IO
split, how many threads were running per round), then tables of running samples by kind of code, by
module, by function, by 4 KiB page, by 64-byte bucket, by bucket for `alone` samples, then callers of
the hottest buckets, then every thread with its own function and bucket tables, then the images and
the presents seen.

- Times are thread-milliseconds **per presented frame** (`ms/f`) when frames were presented, else per
  second (`ms/s`).
- `running` is not in one of the waits found in ntdll and win32u and not in file I/O; `waiting` is
  the rest; `alone` is the only sampled thread seen running in its round (a rough "this CPU was busy
  with only this"); `not looked at` is a thread that had just taken an exception.
- Functions are named `title+0x<offset> (start..end)` because the title's symbols are not ours; the
  64-byte bucket and caller tables give an exact instruction and its callers.

## What can go wrong

A look that meets an exception ends that thread under Rosetta, and the report says
`LOST: watched thread ... ended without the normal thread exit`. The run after it is not a normal
run: discard it. `VICTORY_PROFILE_THREADS` (watch fewer threads) and `VICTORY_PROFILE_RISK` are the
dials; the report's `suspensions` and `exception starts` lines say how much was risked. Each
suspension also costs the watched thread a few microseconds, so a run under the sampler is a little
slower than the same run without it.

The sampler cannot say which cores the threads ran on: the report has no affinity or QoS column, and
Wine's `set_thread_affinity` does nothing on macOS. What is known of placement on Apple silicon is in
the notes under `~/MIXVI-runs/thread-qos/`.
