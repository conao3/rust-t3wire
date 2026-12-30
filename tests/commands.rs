//! Single calls, parameters, tokens and exit codes.

mod common;

use common::{Host, Peer, Server, Setup, TOKEN};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

/// Answers every request with `value`.
fn answering(value: Value) -> Server {
    answering_with(Setup::default(), value)
}

fn answering_with(setup: Setup, value: Value) -> Server {
    Server::with(setup, move |mut peer: Peer| {
        let value = value.clone();
        async move {
            peer.expect("Request").await;
            peer.succeed(value).await;
            peer.drain().await;
        }
    })
}

const ITEM: [&str; 6] = [
    "thread",
    "get-turn-item",
    "--thread-id",
    "t",
    "--item-id",
    "i",
];
const DISPATCH: [&str; 4] = [
    "orchestration",
    "dispatch-command",
    "--command-type",
    "thread.archive",
];
const LAUNCH: [&str; 3] = ["thread", "launch-thread", "--payload"];
const SERVER: [&str; 2] = ["server", "get-config"];

#[test]
fn every_level_has_help() {
    let host = Host::new();
    let leaves = [
        ("thread", "follow-events"),
        ("thread", "get-turn-item"),
        ("thread", "launch-thread"),
        ("shell", "follow-updates"),
        ("shell", "get-thread-family"),
        ("shell", "get-older-settled-threads"),
        ("item", "follow-output"),
        ("request", "respond-request"),
        ("request", "dismiss-request"),
        ("orchestration", "dispatch-command"),
        ("server", "get-config"),
    ];
    for help in ["help", "--help"] {
        let mut commands = vec![vec![help]];
        for (command, subcommand) in leaves {
            commands.push(vec![command, help]);
            commands.push(vec![command, subcommand, help]);
        }
        for args in commands {
            let outcome = host.run(&args);
            assert_eq!(outcome.code, 0, "{args:?}: {}", outcome.stderr);
            assert!(outcome.stdout.contains("Usage: t3wire"), "{args:?}");
        }
    }
    let version = host.run(&["--version"]);
    assert_eq!(version.code, 0);
    assert_eq!(
        version.stdout,
        format!("t3wire {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn grammar_errors_exit_with_252() {
    let host = Host::new();
    for args in [
        &[][..],
        &["thread"],
        &["threads", "follow-events"],
        &["thread", "follow-events"],
        &["thread", "follow-events", "t"],
        &["thread", "follow-events", "--thread-id", ""],
        &[
            "thread",
            "follow-events",
            "--thread-id",
            "t",
            "--max-events",
            "0",
        ],
        &[
            "thread",
            "follow-events",
            "--thread-id",
            "t",
            "--after-sequence",
            "-1",
        ],
        &[
            "thread",
            "follow-events",
            "--thread-id",
            "t",
            "--reconnect=yes",
        ],
        &["shell", "get-older-settled-threads", "--limit", "51"],
        &[
            "shell",
            "get-older-settled-threads",
            "--cursor",
            "settledAt",
        ],
        &["--output", "yaml", "shell", "follow-updates"],
        &[
            "request",
            "respond-request",
            "--thread-id",
            "t",
            "--request-id",
            "r",
            "--decision",
            "maybe",
        ],
    ] {
        let outcome = host.run(args);
        assert_eq!(outcome.code, 252, "{args:?}: {}", outcome.stderr);
        assert_eq!(outcome.stdout, "", "{args:?}");
        assert!(!outcome.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn literal_tokens_and_url_credentials_are_refused_without_echoing_them() {
    let host = Host::new();
    for rest in [
        ["--token", "hunter2"],
        ["--server-url", "http://me:hunter2@127.0.0.1:1"],
        ["--server-url", "http://hunter2@127.0.0.1:1"],
        ["--server-url", "hunter2:password@127.0.0.1:1"],
    ] {
        let args = [&ITEM[..], &rest].concat();
        let outcome = host.run(&args);
        assert_eq!(outcome.code, 252, "{rest:?}");
        assert!(!outcome.stderr.contains("hunter2"), "{}", outcome.stderr);
    }
    let environment = host
        .command(&ITEM)
        .env("T3_SERVER_URL", "http://me:hunter2@127.0.0.1:1")
        .spawn()
        .unwrap();
    assert_eq!(common::finish(environment).code, 252);
    std::fs::write(host.path("empty"), "\n").unwrap();
    for file in ["empty", "missing"] {
        let token = format!("file://{}", host.path(file).display());
        let outcome = host.run(&[&ITEM[..], &["--token", &token]].concat());
        assert_eq!(outcome.code, 252, "{file}");
    }
}

#[test]
fn writing_commands_never_issue_a_token() {
    let server = answering(json!({"sequence": 1}));
    let host = Host::new();
    host.run_server(&server.origin, std::process::id());
    for args in [
        &[
            "request",
            "dismiss-request",
            "--thread-id",
            "t",
            "--request-id",
            "r",
        ][..],
        &[
            "request",
            "respond-request",
            "--thread-id",
            "t",
            "--request-id",
            "r",
            "--decision",
            "accept",
        ],
        &[&DISPATCH[..], &["--payload", "threadId=t"]].concat(),
        &[&LAUNCH[..], &["prompt=hello"]].concat(),
    ] {
        let outcome = host.run(args);
        assert_eq!(outcome.code, 252, "{args:?}");
        assert!(outcome.stderr.contains("T3_TOKEN"), "{}", outcome.stderr);
    }
    assert!(host.t3_calls().is_empty());
    assert_eq!(server.log.lock().unwrap().upgrades, 0);

    let refused = answering_with(
        Setup {
            tokens: vec![],
            ..Setup::default()
        },
        Value::Null,
    );
    host.run_server(&refused.origin, std::process::id());
    let mut command = host.command(&[&DISPATCH[..], &["--payload", "threadId=t"]].concat());
    let outcome = common::finish(command.env("T3_TOKEN", TOKEN).spawn().unwrap());
    assert_eq!(outcome.code, 254, "{}", outcome.stderr);
    assert_eq!(refused.log.lock().unwrap().upgrades, 1);
    assert!(host.t3_calls().is_empty());
}

#[test]
fn a_local_server_gets_a_cached_read_token() {
    let server = answering_with(
        Setup {
            tokens: vec!["issued-1".into()],
            ..Setup::default()
        },
        json!({"item": null}),
    );
    let host = Host::new();
    host.run_server(&server.origin, std::process::id());
    for args in [&ITEM[..], &SERVER[..]] {
        for _ in 0..2 {
            let outcome = host.run(args);
            assert_eq!(outcome.code, 0, "{args:?}: {}", outcome.stderr);
        }
    }
    let directory = host.path(".local/state/t3wire/tokens");
    let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&directory), 0o700);
    let files: Vec<_> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let cache = files
        .iter()
        .find(|path| path.extension().is_some_and(|name| name == "json"))
        .unwrap();
    let key = cache.file_stem().unwrap().to_str().unwrap();
    assert_eq!(key.len(), 64);
    assert!(files.iter().all(|path| mode(path) == 0o600), "{files:?}");
    let base = host.path(".t3");
    let base = base.display();
    assert_eq!(
        host.t3_calls(),
        [
            format!("auth session list --base-dir {base} --json"),
            format!(
                "auth session issue --base-dir {base} --ttl 30d --label t3wire-read-{} --scope orchestration:read --token-only",
                &key[..12]
            ),
        ]
    );
}

#[test]
fn spellings_of_one_base_directory_share_a_token() {
    let server = answering_with(
        Setup {
            tokens: vec!["issued-1".into()],
            ..Setup::default()
        },
        json!({"item": null}),
    );
    let host = Host::new();
    host.run_server(&server.origin, std::process::id());
    std::os::unix::fs::symlink(host.path(".t3"), host.path("link")).unwrap();
    for name in [".t3", ".t3/", "link", "link/", "bin/../.t3"] {
        let base = host.path(name).display().to_string();
        let outcome = host.run(&[&ITEM[..], &["--base-dir", &base]].concat());
        assert_eq!(outcome.code, 0, "{name}: {}", outcome.stderr);
    }
    assert_eq!(host.t3_calls().len(), 2, "{:?}", host.t3_calls());
}

#[test]
fn a_reissue_revokes_only_the_sessions_of_its_own_server() {
    let answer = |token: &str| {
        answering_with(
            Setup {
                tokens: vec![token.into()],
                ..Setup::default()
            },
            json!({"item": null}),
        )
    };
    let host = Host::new();
    let other = answer("issued-1");
    host.run_server(&other.origin, std::process::id());
    std::fs::rename(host.path(".t3"), host.path("other")).unwrap();
    let base = host.path("other").display().to_string();
    let in_other = [&ITEM[..], &["--base-dir", &base]].concat();
    assert_eq!(host.run(&in_other).code, 0);

    // The first token for this server is `issued-2`, which it refuses.
    let server = answer("issued-3");
    host.run_server(&server.origin, std::process::id());
    let outcome = host.run(&ITEM);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let revoked: Vec<_> = host
        .t3_calls()
        .into_iter()
        .filter(|call| call.contains(" revoke "))
        .collect();
    assert_eq!(
        revoked,
        [format!(
            "auth session revoke --base-dir {} session-2",
            host.path(".t3").display()
        )]
    );
    assert_eq!(host.run(&in_other).code, 0);
    assert_eq!(other.log.lock().unwrap().tokens, ["issued-1", "issued-1"]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_killed_client_takes_its_t3_process_along() {
    let server = answering(Value::Null);
    let host = Host::new();
    host.run_server(&server.origin, std::process::id());
    // Stops itself, so it ends only by the signal.
    let script = "#!/bin/sh\necho $$ >\"$HOME/pid.new\"\nkill -STOP $$\n";
    std::fs::write(host.path("bin/t3"), script).unwrap();
    let mut client = host.command(&ITEM).spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let wait = |ready: &dyn Fn() -> bool, what: &str| {
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let pid = || std::fs::read_to_string(host.path("pid.new")).unwrap_or_default();
    wait(&|| pid().ends_with('\n'), "t3 did not start");
    let stat = format!("/proc/{}/stat", pid().trim());
    // A dead process can stay as a zombie until its new parent collects it.
    let state = || {
        let text = std::fs::read_to_string(&stat).unwrap_or_default();
        text.rsplit(") ")
            .next()
            .and_then(|rest| rest.chars().next())
    };
    wait(&|| state() == Some('T'), "t3 did not stop");
    client.kill().unwrap();
    client.wait().unwrap();
    wait(
        &|| matches!(state(), None | Some('Z' | 'X')),
        "t3 outlived the client",
    );
}

#[test]
fn a_plain_connection_to_another_host_is_warned_about_once() {
    let host = Host::new();
    let token = format!("file://{}", host.path("token").display());
    let run = |url: &str| {
        let args = [&ITEM[..], &["--server-url", url, "--token", &token]].concat();
        host.run(&args)
    };
    for url in ["http://t3.invalid:1", "ws://t3.invalid:1"] {
        let outcome = run(url);
        assert_eq!(outcome.code, 254, "{}", outcome.stderr);
        assert_eq!(outcome.stderr.matches("warning:").count(), 1);
        assert!(!outcome.stderr.contains(TOKEN), "{}", outcome.stderr);
    }
    for url in ["https://t3.invalid:1", "http://127.0.0.1:1"] {
        let outcome = run(url);
        assert_eq!(outcome.code, 254);
        assert!(!outcome.stderr.contains("warning:"), "{}", outcome.stderr);
    }
}

#[test]
fn a_rejected_cached_token_is_reissued_once() {
    let host = Host::new();
    let setup = |token: &str| Setup {
        tokens: vec![token.into()],
        ..Setup::default()
    };
    let renewed = answering_with(setup("issued-2"), json!({"item": null}));
    host.run_server(&renewed.origin, std::process::id());
    let outcome = host.run(&ITEM);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(renewed.log.lock().unwrap().tokens, ["issued-1", "issued-2"]);
    let revoked = format!(
        "auth session revoke --base-dir {} session-1",
        host.path(".t3").display()
    );
    assert_eq!(host.t3_calls()[3], revoked);

    let host = Host::new();
    let hopeless = answering_with(setup("never"), Value::Null);
    host.run_server(&hopeless.origin, std::process::id());
    let outcome = host.run(&ITEM);
    assert_eq!(outcome.code, 254);
    assert_eq!(
        hopeless.log.lock().unwrap().tokens,
        ["issued-1", "issued-2"]
    );
}

#[test]
fn tokens_are_issued_only_for_the_local_server() {
    let server = answering(json!({"item": null}));
    let host = Host::new();
    let outcome = host.run(&[&ITEM[..], &["--server-url", &server.origin]].concat());
    assert_eq!(outcome.code, 252);
    assert!(host.t3_calls().is_empty());
}

#[test]
fn a_missing_or_stopped_local_server_exits_with_254() {
    let host = Host::new();
    let outcome = host.run(&ITEM);
    assert_eq!(outcome.code, 254);
    assert!(outcome.stderr.contains("server-runtime.json"));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_t3wire"))
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child.wait().unwrap();
    host.run_server("http://127.0.0.1:1", child.id());
    let outcome = host.run(&ITEM);
    assert_eq!(outcome.code, 254);
    assert!(outcome.stderr.contains("not running"), "{}", outcome.stderr);
}

#[test]
fn an_unusable_token_cache_exits_with_255() {
    let server = answering(Value::Null);
    let host = Host::new();
    host.run_server(&server.origin, std::process::id());
    std::fs::write(host.path("file"), "").unwrap();
    let mut command = host.command(&ITEM);
    let outcome = common::finish(
        command
            .env("XDG_STATE_HOME", host.path("file"))
            .spawn()
            .unwrap(),
    );
    assert_eq!(outcome.code, 255, "{}", outcome.stderr);
}

#[test]
fn single_reads_return_the_result_in_an_envelope() {
    let host = Host::new();
    let server = answering(json!({"item": {"id": "i", "output": "a\tb"}}));
    let outcome = host.run_on(&server, &ITEM);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.json(),
        json!({"ThreadId": "t", "ItemId": "i", "Result": {"item": {"id": "i", "output": "a\tb"}}})
    );
    assert_eq!(server.requests()[0]["tag"], "orchestration.getTurnItem");
    let text = host.run_on(&server, &[&ITEM[..], &["--output", "text"]].concat());
    assert_eq!(
        text.stdout,
        "ThreadId\tt\nItemId\ti\nResult.item.id\ti\nResult.item.output\ta\\tb\n"
    );
    let table = host.run_on(&server, &[&["--output", "table"], &ITEM[..]].concat());
    assert!(table.stdout.starts_with("Key "), "{}", table.stdout);

    let family = answering(json!({"threads": []}));
    let args = ["shell", "get-thread-family", "--thread-id", "t"];
    assert_eq!(host.run_on(&family, &args).code, 0);
    let request = &family.requests()[0];
    assert_eq!(request["tag"], "orchestration.getThreadFamily");
    assert_eq!(request["payload"], json!({"threadId": "t"}));

    let config = answering(json!({"providers": [{"id": "p", "models": []}], "models": []}));
    let outcome = host.run_on(&config, &SERVER);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.json(),
        json!({"Result": {"providers": [{"id": "p", "models": []}], "models": []}})
    );
    let request = &config.requests()[0];
    assert_eq!(request["tag"], "server.getConfig");
    assert_eq!(request["payload"], json!({}));
}

#[test]
fn older_settled_pages_continue_with_the_printed_cursor() {
    let host = Host::new();
    let page =
        json!({"threads": [{"id": "b", "settledAt": "2026-01-01T00:00:00.000Z"}], "counts": []});
    let server = answering(page);
    let args = ["shell", "get-older-settled-threads", "--limit", "1"];
    let first = host.run_on(&server, &args).json();
    let cursor = first["NextCursor"].as_str().unwrap();
    let outcome = host.run_on(&server, &[&args[..], &["--cursor", cursor]].concat());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let requests = server.requests();
    assert_eq!(requests[0]["payload"]["limit"], 1);
    assert_eq!(
        requests[1]["payload"]["before"],
        json!({"settledAt": "2026-01-01T00:00:00.000Z", "threadId": "b"})
    );
}

#[test]
fn responses_reach_the_server_with_its_own_names() {
    let host = Host::new();
    let server = answering(json!({"sequence": 3}));
    let respond = |rest: &[&str]| {
        let args = [
            "request",
            "respond-request",
            "--thread-id",
            "t",
            "--request-id",
            "r",
        ];
        host.run_on(&server, &[&args[..], rest].concat())
    };
    std::fs::write(host.path("why"), "too broad\n").unwrap();
    let feedback = format!("file://{}", host.path("why").display());
    for rest in [
        &["--decision", "accept"][..],
        &["--decision", "accept-for-session"],
        &["--decision", "acceptForSession"],
        &["--decision", "accept-always"],
        &["--decision", "cancel"],
        &["--decision", "decline", "--feedback", &feedback],
        &["--answers", "q1=Yes\\, please,Q2=b"],
        &["--answers", r#"{"q1": ["a", "b"]}"#],
    ] {
        let outcome = respond(rest);
        assert_eq!(outcome.code, 0, "{rest:?}: {}", outcome.stderr);
        let json = outcome.json();
        assert_eq!(json["CommandType"], "runtime-request.respond");
        assert_eq!(json["Result"], json!({"sequence": 3}));
    }
    let payloads: Vec<Value> = server
        .requests()
        .into_iter()
        .map(|mut request| {
            assert_eq!(request["tag"], "orchestration.dispatchCommand");
            let payload = request["payload"].as_object_mut().unwrap();
            assert_eq!(
                payload.shift_remove("type").unwrap(),
                "runtime-request.respond"
            );
            assert_eq!(payload.shift_remove("threadId").unwrap(), "t");
            assert_eq!(payload.shift_remove("requestId").unwrap(), "r");
            let id = payload.shift_remove("commandId").unwrap();
            assert_eq!(id.as_str().unwrap().len(), 36);
            request["payload"].take()
        })
        .collect();
    assert_eq!(
        payloads,
        [
            json!({"decision": "accept"}),
            json!({"decision": "acceptForSession"}),
            json!({"decision": "acceptForSession"}),
            json!({"decision": "acceptAlways"}),
            json!({"decision": "cancel"}),
            json!({"decision": "decline", "feedback": "too broad\n"}),
            json!({"answers": {"q1": "Yes, please", "Q2": "b"}}),
            json!({"answers": {"q1": ["a", "b"]}}),
        ]
    );
    for rest in [
        &[][..],
        &["--decision", "accept", "--feedback", "why"],
        &["--answers", "q=a", "--feedback", "why"],
        &["--decision", "accept", "--answers", "q=a"],
        &["--answers", "q=a,q=b"],
        &["--answers", "q=a=b"],
        &["--answers", "[1]"],
    ] {
        assert_eq!(respond(rest).code, 252, "{rest:?}");
    }
    assert_eq!(server.requests().len(), 8);
}

#[test]
fn commands_are_sent_as_given() {
    let host = Host::new();
    let server = answering(json!({"sequence": 3}));
    let dispatch = |rest: &[&str]| host.run_on(&server, &[&DISPATCH[..], rest].concat());
    let outcome = dispatch(&[
        "--payload",
        r#"{"threadId": "t", "Nested": {"snake_case": null}}"#,
        "--command-id",
        "c",
    ]);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.json(),
        json!({"CommandType": "thread.archive", "CommandId": "c", "Result": {"sequence": 3}})
    );
    assert_eq!(
        server.requests()[0]["payload"],
        json!({"type": "thread.archive", "commandId": "c", "threadId": "t", "Nested": {"snake_case": null}})
    );
    let own_id = dispatch(&["--payload", "threadId=t,commandId=mine"]);
    assert_eq!(own_id.json()["CommandId"], "mine");
    for rest in [
        &["--payload", ""][..],
        &["--payload", "threadId"],
        &["--payload", "{"],
        &["--payload", "type=thread.delete"],
        &["--payload", "commandId=a", "--command-id", "b"],
        &["--payload", "file:///does/not/exist"],
    ] {
        assert_eq!(dispatch(rest).code, 252, "{rest:?}");
    }
    let forbidden = [
        "orchestration",
        "dispatch-command",
        "--command-type",
        "thread.delete",
        "--payload",
        "threadId=t",
    ];
    assert_eq!(host.run_on(&server, &forbidden).code, 252);
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn launch_thread_completes_the_payload_with_a_command_id() {
    let host = Host::new();
    let server = answering(json!({"threadId": "t"}));
    let launch = |rest: &[&str]| host.run_on(&server, &[&LAUNCH[..], rest].concat());
    let outcome = launch(&["prompt=hi", "--command-id", "c"]);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.json(),
        json!({"CommandId": "c", "Result": {"threadId": "t"}})
    );
    let request = &server.requests()[0];
    assert_eq!(request["tag"], "orchestration.launchThread");
    assert_eq!(
        request["payload"],
        json!({"prompt": "hi", "commandId": "c"})
    );

    let auto = launch(&[r#"{"prompt": "hi", "Nested": {"snake_case": null}}"#]);
    assert_eq!(auto.code, 0, "{}", auto.stderr);
    let json = auto.json();
    let id = json["CommandId"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(
        server.requests()[1]["payload"],
        json!({"prompt": "hi", "Nested": {"snake_case": null}, "commandId": id})
    );

    let own = launch(&["prompt=hi,commandId=mine"]);
    assert_eq!(own.code, 0, "{}", own.stderr);
    assert_eq!(own.json()["CommandId"], "mine");
    assert_eq!(
        server.requests()[2]["payload"],
        json!({"prompt": "hi", "commandId": "mine"})
    );

    let token = format!("file://{}", host.path("token").display());
    let args = [
        &LAUNCH[..],
        &[
            "file:///dev/stdin",
            "--server-url",
            &server.origin,
            "--token",
            &token,
        ][..],
    ]
    .concat();
    let stdin = host.run_with_stdin(&args, "prompt=from-stdin\n");
    assert_eq!(stdin.code, 0, "{}", stdin.stderr);
    assert_eq!(server.requests()[3]["payload"]["prompt"], "from-stdin");
    assert_eq!(
        server.requests()[3]["payload"]["commandId"]
            .as_str()
            .unwrap()
            .len(),
        36
    );

    for rest in [
        &["commandId=a", "--command-id", "b"][..],
        &[""],
        &["prompt"],
        &["{"],
        &["file:///does/not/exist"],
    ] {
        assert_eq!(launch(rest).code, 252, "{rest:?}");
    }
    assert_eq!(server.requests().len(), 4);
}

#[test]
fn a_single_call_reports_an_http_error_as_json() {
    let host = Host::new();
    let refused = answering_with(
        Setup {
            tokens: vec![],
            ..Setup::default()
        },
        Value::Null,
    );
    let outcome = host.run_on(&refused, &ITEM);
    assert_eq!(outcome.code, 254);
    let line = outcome.json();
    assert_eq!(line["Type"], "error");
    assert_eq!(line["Code"], "unauthorized");
    assert_eq!(line["HttpStatus"], 401);
    assert!(outcome.stderr.contains("HTTP 401"), "{}", outcome.stderr);
    let text = host.run_on(&refused, &[&ITEM[..], &["--output", "text"]].concat());
    assert_eq!((text.code, text.stdout.as_str()), (254, ""));
}

#[test]
fn a_long_shorthand_value_does_not_exhaust_the_stack() {
    let host = Host::new();
    let server = answering(Value::Null);
    let text = "a\\,".repeat(500_000);
    std::fs::write(host.path("payload"), format!("text={text}\n")).unwrap();
    let payload = format!("file://{}", host.path("payload").display());
    let outcome = host.run_on(&server, &[&DISPATCH[..], &["--payload", &payload]].concat());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        server.requests()[0]["payload"]["text"],
        "a,".repeat(500_000)
    );
}

#[test]
fn standard_input_feeds_one_parameter() {
    let host = Host::new();
    let server = answering(Value::Null);
    let stdin = "file:///dev/stdin";
    let connection = ["--server-url", &server.origin];
    let token = [&ITEM[..], &connection, &["--token", stdin]].concat();
    let outcome = host.run_with_stdin(&token, &format!("{TOKEN}\n"));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let file = format!("file://{}", host.path("token").display());
    let payload = [
        &DISPATCH[..],
        &connection,
        &["--token", &file, "--payload", stdin],
    ]
    .concat();
    let outcome = host.run_with_stdin(&payload, "threadId=t\n");
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(server.requests()[1]["payload"]["threadId"], "t");
    let both = [
        &DISPATCH[..],
        &connection,
        &["--token", stdin, "--payload", stdin],
    ]
    .concat();
    assert_eq!(host.run_with_stdin(&both, TOKEN).code, 252);
}

#[test]
fn a_failed_command_reports_the_server_error() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.fail(json!({"_tag": "Fail", "error": {"_tag": "OrchestratorDispatchError", "message": "already resolved"}}))
            .await;
        peer.drain().await;
    });
    let host = Host::new();
    let args = [&DISPATCH[..], &["--payload", "threadId=t"]].concat();
    let outcome = host.run_on(&server, &args);
    assert_eq!(outcome.code, 254);
    assert_eq!(outcome.json()["Tag"], "OrchestratorDispatchError");
    assert_eq!(outcome.json()["Code"], "rpc_error");
    assert!(outcome.stderr.contains("already resolved"));
    let text = host.run_on(&server, &[&args[..], &["--output", "text"]].concat());
    assert_eq!((text.code, text.stdout.as_str()), (254, ""));
}

#[test]
fn a_command_is_not_repeated_after_a_lost_connection() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
    });
    let args = [&DISPATCH[..], &["--payload", "threadId=t"]].concat();
    let outcome = Host::new().run_on(&server, &args);
    assert_eq!(outcome.code, 254, "{}", outcome.stderr);
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn debug_output_goes_to_standard_error_without_the_token() {
    let server = answering(Value::Null);
    let host = Host::new();
    let outcome = host.run_on(&server, &[&["--debug"], &ITEM[..]].concat());
    assert!(outcome.stderr.contains("[debug]"), "{}", outcome.stderr);
    assert!(!outcome.stderr.contains(TOKEN));
    let quiet = host.run_on(&server, &[&["--debug", "--no-debug"], &ITEM[..]].concat());
    assert_eq!(quiet.stderr, "");
}
