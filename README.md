<p align="center"><img src="docs/assets/banner.png" alt="t3wire: stream T3 Code state as NDJSON and dispatch commands from headless frontends" width="880"></p>
<p align="center"><strong>Stream T3 Code state as NDJSON and dispatch commands from headless frontends</strong></p>
<p align="center"><a href="https://crates.io/crates/t3wire"><img src="https://img.shields.io/crates/v/t3wire" alt="crates.io"></a> <a href="https://github.com/conao3/rust-t3wire/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/conao3/rust-t3wire/ci.yml?branch=master" alt="CI"></a> <a href="LICENSE"><img src="https://img.shields.io/github/license/conao3/rust-t3wire" alt="License: Apache-2.0"></a> <a href="https://github.com/conao3/rust-t3wire/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-t3wire?style=flat" alt="GitHub stars"></a></p>
<p align="center"><a href="#quick-start">Quick start</a> | <a href="#before-and-after">Before and after</a> | <a href="#commands">Commands</a> | <a href="#output">Output</a> | <a href="#servers-and-tokens">Servers and tokens</a> | <a href="#verification">Verification</a> | <a href="#license">License</a></p>
<h1>t3wire</h1>

An editor or script that shows [T3 Code](https://github.com/pingdotgg/t3code) threads has to run `t3 thread show` repeatedly, and `t3 thread` can neither stream a running command's output nor answer an approval. `t3wire` keeps one WebSocket open to a T3 Code server and prints every change to a thread, or to the thread list, as one JSON object per line. The same binary answers approvals and sends the other commands a frontend needs.

## Quick start

With T3 Code running on this machine, follow a thread:

```bash
nix run github:conao3/rust-t3wire -- thread follow-events --thread-id <thread-id>
```

To install `t3wire`, run `cargo install t3wire --locked`. It runs on Linux and macOS and speaks orchestration protocol 2 (T3 Code v0.1.17).

## Before and after

Before, a frontend polls. Each call starts Node, takes about half a second, and prints the full state again:

```bash
while sleep 2; do t3 thread show <thread-id> --json; done
```

After, one process prints the current state and then only what changes:

```bash
t3wire thread follow-events --thread-id 0b9d
```

```json
{"Type":"connected","ServerUrl":"http://127.0.0.1:3774","ServerVersion":"0.1.17","ThreadId":"0b9d","AfterSequence":null,"Reconnected":false}
{"Type":"reset","ThreadId":"0b9d","Sequence":3527907}
{"Type":"entity","ThreadId":"0b9d","Collection":"thread","Sequence":3527907,"Value":{"id":"0b9d","title":"Fix the parser"}}
{"Type":"entity","ThreadId":"0b9d","Collection":"turnItems","Sequence":3527907,"Value":{"id":"turn-item:01","type":"command_execution","status":"completed","outputOmitted":true}}
{"Type":"synchronized","ThreadId":"0b9d","Sequence":3527907}
{"Type":"event","ThreadId":"0b9d","Sequence":3527912,"Event":{"type":"turn-item.updated","payload":{"id":"turn-item:02","type":"reasoning","text":"...","streaming":true}}}
```

## Commands

| Command | Purpose |
| --- | --- |
| `t3wire thread follow-events --thread-id <ID>` | Stream one thread: a snapshot, then every update |
| `t3wire thread get-turn-item --thread-id <ID> --item-id <ID>` | Read one item in full, such as output marked `outputOmitted` |
| `t3wire thread launch-thread --payload <PAYLOAD>` | Launch or resume a thread with an explicit operate token |
| `t3wire shell follow-updates` | Stream project and thread lists |
| `t3wire shell get-thread-family --thread-id <ID>` | Read a thread with its forks and subagents |
| `t3wire shell get-older-settled-threads` | Page through settled threads that snapshots leave out |
| `t3wire item follow-output --thread-id <ID> --item-id <ID>` | Stream the output of a running command until it ends |
| `t3wire request respond-request --thread-id <ID> --request-id <ID>` | Respond to an approval with `--decision`, or answer questions with `--answers` |
| `t3wire request dismiss-request --thread-id <ID> --request-id <ID>` | Dismiss a question |
| `t3wire orchestration dispatch-command --command-type <TYPE> --payload <PAYLOAD>` | Send any other frontend command, such as `thread.archive` |
| `t3wire server get-config` | Read the server configuration, providers, and models |

There are no positional arguments. Every level has `help` and `--help`.

| Option | Applies to | Meaning |
| --- | --- | --- |
| `--output json\|text\|table` | Single-result commands | Format of the result, `json` by default. `text` prints one `path<TAB>value` row per leaf |
| `--debug`, `--no-debug` | All commands | Log connection steps to standard error, omitting tokens |
| `--server-url`, `--base-dir`, `--token` | All commands | See [Servers and tokens](#servers-and-tokens) |
| `--reconnect`, `--no-reconnect` | Streams | Resume after a lost connection (default), or exit with 254 |
| `--max-events <N>` | Streams | Exit after `N` `entity`, `event`, `changed`, or `output` lines |
| `--after-sequence <N>` | `follow-events`, `follow-updates` | Resume after a sequence instead of starting from a snapshot |
| `--omit-collections <COLLECTION...>` | `follow-events` | Snapshot collections to leave out, such as `turnItems` and `nodes` |
| `--omit-idle-subagents`, `--no-omit-idle-subagents` | `follow-updates` | Leave idle subagent threads out of snapshots (default), or include them |
| `--omit-older-settled`, `--no-omit-older-settled` | `follow-updates` | Leave older settled threads out of snapshots (default), or include them |
| `--cursor <CURSOR>`, `--limit <N>` | `get-older-settled-threads` | Page start and size (0 to 50) |
| `--decision <DECISION>` | `respond-request` | `accept`, `accept-for-session`, `accept-always`, `decline`, or `cancel` |
| `--feedback <TEXT>` | `respond-request` | Reason for the agent, only with `--decision decline` |
| `--answers <ANSWERS>` | `respond-request` | Answers by question ID, instead of `--decision` |
| `--command-id <ID>` | `launch-thread`, `dispatch-command` | ID for safe retries of a single launch or command, defaulting to a new UUID |

`--payload`, `--answers`, and `--cursor` take a JSON object or shorthand: `Key=Value,Key2=Value2`. Shorthand values are always strings, and `\,`, `\=`, and `\\` represent the literal characters. Those options, `--feedback`, and `--token` also accept `file://<path>`, and `file:///dev/stdin` reads standard input.

```bash
export T3_TOKEN="$(t3 auth session issue --scope orchestration:operate --ttl 12h --label my-editor --token-only)"
t3wire request respond-request --thread-id 0b9d --request-id <request-id> --decision decline --feedback "Use a branch"
t3wire orchestration dispatch-command --command-type thread.archive --payload threadId=0b9d
```

`dispatch-command` checks only the type and leaves the payload to the server. Types that only the server or its tools should send, such as `thread.delete`, are refused. `launch-thread` sends its payload to `orchestration.launchThread` with a `commandId`, which `--command-id` or the payload itself can fix for a retry.

## Output

Only the outer envelope that `t3wire` writes is PascalCase (`Type`, `Sequence`, `ThreadId`, `Collection`, `Value`, `Event`, `Item`, `CommandId`, `Code`, `HttpStatus`, `Result`). Everything inside it is T3 Code's original JSON in camelCase, so values can go back into `--payload` as they are.

| `Type` | Meaning |
| --- | --- |
| `connected` | Connection established. `Reconnected` distinguishes reconnects from the initial connection |
| `reset` | A snapshot follows: drop everything you hold |
| `entity` | One element of the snapshot collection `Collection`, or one key that is not a list |
| `enrichment` | Refreshed repository identities of projects. Keep what you hold |
| `synchronized` | The stream has caught up with the server. `ThroughSequence`, when the server sends it, is the sequence covered so far, and `Sequence` is at least that high |
| `event` | One thread update, in `Event` |
| `changed` | One list update, or an unrecognized item kind, in `Item` |
| `output` | Command output. `Kind` is `replace` or `append`, and `Running: false` ends the stream |
| `error` | The stream ends for the reason in `Message`. `Code` is `unauthorized`, `http_error`, `rpc_error`, or `target_error`, and HTTP failures carry `HttpStatus` |

With `--output json`, a failed single call writes an `error` line to standard output as well; `text` and `table` leave standard output empty. Unrecognized server fields are kept under `Extra`. Collections that are empty in a snapshot print no line.

`Sequence` is server-wide, so sequence numbers for a single thread have gaps. `t3wire` remembers the last sequence flushed to standard output and resumes there after a lost connection. When the server cannot replay from that point, it sends a snapshot, and you see a new `reset`. Chunks are acknowledged only after their lines are flushed, so a slow reader slows the server down instead of filling memory.

Older settled threads continue where the shell snapshot stops: pass `settledAt=<time>` with the `before` time of its `olderSettled` entity as `--cursor`, then pass each printed `NextCursor` until it is `null`.

| Exit code | Meaning |
| --- | --- |
| 0 | Success, `--max-events` reached, a closed output pipe, or a termination signal during a stream |
| 252 | Invalid command line or parameter, or a missing token |
| 254 | The server is not running, refused the request, or reported an error; or the connection was lost with `--no-reconnect` |
| 255 | Any other failure, such as an unusable token cache |

## Servers and tokens

The server URL is resolved from `--server-url`, then `T3_SERVER_URL`, then the running server in the data directory (`--base-dir`, `T3CODE_HOME`, or `~/.t3`). The token is resolved from `--token file://...`, then `T3_TOKEN`. Passing a literal token to `--token` is refused because it would appear in the process list. Sending a token to another host over `http` or `ws` prints a warning, because the connection is not encrypted.

Reading commands (`thread follow-events`, `thread get-turn-item`, `shell`, `item`, and `server`) use a cached read token for a local loopback server from the runtime file: `t3wire` issues a read-only session named `t3wire-read-<hash>` with the `t3` command, keeps it for 30 days in `$XDG_STATE_HOME/t3wire/tokens`, and replaces it when the server rejects it. The hash stands for the data directory and the server URL, so replacing one session leaves those of other servers alone.

Writing commands (`thread launch-thread`, `request`, and `orchestration`) always need an explicit token with the `orchestration:operate` scope and never auto-issue one, so calling them from inside a thread is not enough to approve a request or launch a thread.

To follow a server on another machine, issue the token there and pass it through standard input:

```bash
ssh my-host t3 auth session issue --scope orchestration:read --ttl 12h --label my-editor --token-only |
  t3wire shell follow-updates --server-url https://my-host.example:8443 --token file:///dev/stdin
```

## Verification

The resume cursor, the shorthand syntax, and the backoff and exit code rules are written in [Lean 4](https://lean-lang.org/) and compiled to Rust with [leanfran](https://github.com/conao3/lean-leanfran). The proofs cover properties such as:

- A snapshot always replaces the cursor, even when its sequence is lower, so later events are not dropped as duplicates.
- Between snapshots, the printed event sequences strictly increase.
- A `synchronized` line never moves the cursor back, and events up to its `ThroughSequence` are not printed again.
- Lines that are not flushed never move the point where a reconnect resumes.
- Parsing rendered shorthand recovers the exact original entries, and any malformed input is rejected.

Networking, token handling, and output formatting are written in Rust and tested against an in-process server and messages recorded from T3 Code v0.1.17. [AGENTS.md](AGENTS.md) describes the boundary.

```bash
nix develop --command make check
nix develop --command make audit
```

Releases run from the `Release` workflow, which bumps the version, tags it, and publishes to crates.io and GitHub Releases.

## Name

`t3` is T3 Code, and `wire` is the wire protocol that this command puts on standard output. `t3wire` is an unofficial client. It is not affiliated with T3 Code, and it is not the T3 Connect relay.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
