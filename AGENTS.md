# AGENTS.md

`t3wire` (`conao3/rust-t3wire`) streams the state of a T3 Code server as NDJSON and dispatches commands. Its main user is a frontend, such as an Emacs package, that shows threads without polling.

## Stack

- Rust edition 2024 (`rustfmt.toml` sets `style_edition = "2024"`), one crate with the library and the `t3wire` binary.
- Lean 4.37.1 in `leanfran::lean!` blocks, compiled to Rust by leanfran 0.32.0. Commit `.leanfran/rust/cache/` and `leanfran.manifest.json` together with the block they come from.
- Nix flake with `crane`. The input names match `flake.lock`; do not run `nix flake update` as part of other work.
- TLS is `rustls` with the `ring` provider, so the build needs neither OpenSSL nor CMake.

## Rules of the client

- Stay independent of the T3 Code schema. Never send opt-in flags for compressed or partial messages (`compactShell`, `compactIds`, `acceptShellDeltas`, `acceptTextDeltas`, `frameParts` and similar). Print unknown kinds and fields instead of dropping them, and never rename keys inside a server payload.
- Only the envelope that `src/envelope.rs` and `src/cli.rs` write is PascalCase.
- The grammar follows the AWS CLI: `<command> <subcommand> --kebab-case`, no positional arguments, `--flag` with `--no-flag`, `file://` values, exit codes 0, 252, 254 and 255.
- Tokens never appear in arguments, errors or debug output, and neither does the user name of a refused server URL. A token sent to another host over plain `http` or `ws` causes one warning.
- Only reading commands (`thread follow-events`, `thread get-turn-item`, `shell`, `item`, and `server`) may use an issued session, and only for a loopback server from the runtime file. `TokenCache::new` takes a `ReadOnly`, which `Access::Write` never gives, and `Client` checks the access again.
- An issued session is labeled `t3wire-read-<hash>`, where the hash is the first 12 digits of its cache key (the canonical data directory and the server URL). A reissue revokes only the sessions with that exact label.
- On Linux, a `t3` child process gets `PR_SET_PDEATHSIG`, so start it on the main thread.
- A single call is never repeated after its connection is lost.

## Lean and Rust

| File | Lean (`lean!` block) | Rust |
| --- | --- | --- |
| `src/resume.rs` | The cursor, and what each frame does to it | `src/envelope.rs` names the frames and writes the lines; `src/follow.rs` calls `flush` after the output is flushed, and `reconnect` before each new connection |
| `src/shorthand.rs` | Parser and renderer | `src/input.rs` rejects empty parameters and duplicate keys, and builds the JSON object; `src/cli.rs` renders `NextCursor` |
| `src/policy.rs` | Backoff, HTTP and RPC failure classes, exit codes, the `--max-events` test, the command allowlist, decisions, and the rules of `respond-request` | The callers do the waiting, connecting and exiting |

What the proofs do not cover, and the tests do:

- Snapshots are told apart by `resolvedRepositoryIdentityRoots`. A snapshot with that key is an enrichment. It can carry the sequence of the update that follows it, so it must not move the cursor.
- Sequences are JSON numbers in the `u64` range. An item without a sequence passes through and leaves the cursor alone.
- `synchronized` carries `throughSequence` only after a verified replay of the shell stream. `src/envelope.rs` passes it to `receive` and writes it as `ThroughSequence`; any other value than a `u64` stays in `Extra` and leaves the cursor alone.
- `flush` is called only after the writer thread reports a flushed chunk, and the acknowledgement is sent after that. A chunk that arrived before a lost connection is still written.
- The "at most one reissue" rule needs the caller to set `reissued` after a reissue. `src/client.rs` clears it when a connection succeeds.
- The server's rules can change without a protocol version change. `tests/fixtures/v0.1.17/` holds recorded message skeletons; record new ones for a new T3 Code version.

## Theorems

Independent properties:

- `snapshot_replaces_cursor`, `event_after_snapshot`: a normal snapshot sets the cursor whatever the previous one was, and the next event is judged against the snapshot only.
- `emitted_strictly_increasing` (from `emitted_above`): without normal snapshots in between, accepted event sequences strictly increase.
- `synchronized_never_lowers`, `synchronized_takes_maximum`, `event_after_synchronized`: a `synchronized` frame with a sequence moves the cursor to the larger of the two and leaves `flushed` alone, and events up to that sequence are skipped.
- `duplicate_skipped`: repeating an event changes nothing.
- `receive_keeps_flushed`, `unflushed_never_resumed`, `reconnect_replays_unflushed`: frames that are not flushed do not move the point where a reconnect resumes, and their events are accepted again.
- `parse_render`, `render_parse`, `parse_keys`, `parse_none_iff` (and the forms without premises, `parse_render_keyed` and `parse_canonical`): parsing and rendering are inverse, and a text is rejected exactly when no entries with nonempty keys render to it.
- `nextBackoffMs_bounds`, `nextBackoffMs_monotone`, `nextBackoffMs_grows_by_half`: waits stay within 1000 and 30000 ms, never shrink for a larger input, and grow by half below the cap.
- `parseDecision_wire`: every decision is read back from the name that the server uses.

Restatements of a definition, kept to catch editing mistakes: `first_event_accepted`, `enrichment_keeps_cursor`, `synchronized_keeps_cursor` (a frame without a sequence), `flush_commits`, `start_resumes`, `clampBackoff_toNat`, `nextBackoffMs_toNat`, `nextBackoffMs_from_floor`, `nextBackoffMs_reaches_cap`. The remaining theorems are lemmas.

## Audit

`make audit` runs leanassay on 18 functions. `audit/Audit/` has one file for each `lean!` block, and `using` selects theorems that reject at least one mutant; leanassay reports the others as unhelpful, and `--wfail` turns that into an error.

| Function | Theorems |
| --- | --- |
| `receive` | `snapshot_replaces_cursor`, `event_after_snapshot`, `first_event_accepted`, `enrichment_keeps_cursor`, `synchronized_keeps_cursor`, `synchronized_takes_maximum`, `synchronized_never_lowers`, `event_after_synchronized`, `duplicate_skipped`, `emitted_strictly_increasing` |
| `isNew` | `event_after_snapshot`, `first_event_accepted`, `synchronized_takes_maximum`, `synchronized_never_lowers`, `event_after_synchronized`, `duplicate_skipped`, `emitted_strictly_increasing` |
| `flush` | `snapshot_replaces_cursor`, `flush_commits` |
| `resumeAfter` | `snapshot_replaces_cursor`, `start_resumes` |
| `reconnect` | `unflushed_never_resumed`, `reconnect_replays_unflushed` |
| `parseShorthand`, `renderShorthand`, `step`, `finish`, `isSpecial`, `escapeChar`, `escape`, `renderEntry` | `parse_render_keyed`, `parse_canonical` |
| `run` | `parse_render_keyed` |
| `nextBackoffMs` | `nextBackoffMs_bounds`, `nextBackoffMs_from_floor`, `nextBackoffMs_grows_by_half`, `nextBackoffMs_reaches_cap` |
| `clampBackoff` | `nextBackoffMs_from_floor`, `nextBackoffMs_grows_by_half`, `nextBackoffMs_reaches_cap` |
| `parseDecision`, `decisionWire` | `parseDecision_wire` |

`nextBackoffMs_monotone` and `receive_keeps_flushed` are proved but not listed, because no generated mutant breaks them. The backoff audits raise `assay.maxSize` to 40000 to reach the cap. `Audit/Shorthand.lean` generates texts from a small alphabet in which the syntax characters are common.

Not audited:

- `classifyHttp`, `classifyExit`, `exitCode`, `maxEventsReached`, `frontendCommands`, `isFrontendCommand`, `checkResponse`: they are tables, and any theorem about them would restate the table. They have no theorem, so leanassay has nothing to run on them; `tests/` covers their rows through the binary.
- `initialBackoffMs`: a constant.
- `start`: it builds a structure from its argument and has no part that leanassay can mutate. `reconnect` uses it, and `start_resumes` states what it does.
- `receiveAll`, `emitted`, `Frame.isNormalSnapshot`, `consumed`, `hasKey`: they appear only in theorems.

When Rust starts to call another Lean function, add its theorems and its `#assay` line in the same change, or give the reason here.

## Tests

- Unit tests next to the code: line formats, frame parsing, URLs, the cursor of result pages.
- `tests/stream.rs`, `tests/commands.rs`: the binary against the server in `tests/common/mod.rs`, with an empty environment, a temporary home and a fake `t3`. Tests never reach the T3 Code server of the host.
- `tests/fixtures.rs`: replays of `tests/fixtures/v0.1.17/`, in which texts are replaced by placeholders.
- `tests/documents.rs`: the README names every subcommand and option, and documents, sources and tests avoid U+00B7, U+30FB, U+2014, U+00B6 and U+00A7. In Lean, write `.` for proof bullets and `fun` instead of a centered dot.

## Commands

```bash
nix develop --command make check   # format, Clippy, proofs, leankeel, generated files, tests
nix develop --command make audit   # after every change to a Lean function or theorem
nix build                          # the package, tests included
```

Before a release, commit everything and run `nix develop --command cargo publish --locked --dry-run`. Then start the `Release` workflow (`.github/workflows/release.yml`) on `master` with the kind of version bump. It changes `Cargo.toml` and `Cargo.lock`; the flake reads its version from `Cargo.toml`. The `build-binaries` job attaches the `nix build` output for Linux and macOS to the GitHub Release. After a change to a workflow's `uses:`, run `gh actions-lock --no-interactive` and commit `.github/workflows/actions.lock` with it.
