//! The streaming subcommands against an in-process server.

mod common;

use common::{Following, Host, Peer, Server, Setup, TOKEN, descriptor};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const THREAD: [&str; 4] = ["thread", "follow-events", "--thread-id", "t"];
const SHELL: [&str; 2] = ["shell", "follow-updates"];

fn with<'a>(command: &[&'a str], rest: &[&'a str]) -> Vec<&'a str> {
    [command, rest].concat()
}

fn event(sequence: u64) -> Value {
    json!({"kind": "event", "sequence": sequence, "event": {"type": "turn-item.updated"}})
}

fn types(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["Type"].as_str().unwrap())
        .collect()
}

fn sequences(lines: &[Value], kind: &str) -> Vec<u64> {
    lines
        .iter()
        .filter(|line| line["Type"] == kind)
        .map(|line| line["Sequence"].as_u64().unwrap())
        .collect()
}

fn wait_for(server: &Server, tag: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.sent(tag).is_empty() {
        assert!(Instant::now() < deadline, "no {tag}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_thread_snapshot_becomes_reset_and_entity_lines() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([
            {"kind": "snapshot", "snapshotSequence": 7, "projection": {
                "thread": {"id": "t", "modelSelection": {"instanceId": "x"}},
                "turnItems": [{"id": "a"}, {"id": "b"}], "plans": []}},
            {"kind": "synchronized"}]))
            .await;
        peer.expect("Ack").await;
        peer.chunk(json!([event(9)])).await;
        peer.expect("Ack").await;
        peer.expect("Interrupt").await;
    });
    let outcome = Host::new().run_on(&server, &with(&THREAD, &["--max-events", "4"]));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        format!(
            "{}\n",
            [
                format!(r#"{{"Type":"connected","ServerUrl":"{}","ServerVersion":"0.1.17","ThreadId":"t","AfterSequence":null,"Reconnected":false}}"#, server.origin),
                r#"{"Type":"reset","ThreadId":"t","Sequence":7}"#.into(),
                r#"{"Type":"entity","ThreadId":"t","Collection":"thread","Sequence":7,"Value":{"id":"t","modelSelection":{"instanceId":"x"}}}"#.into(),
                r#"{"Type":"entity","ThreadId":"t","Collection":"turnItems","Sequence":7,"Value":{"id":"a"}}"#.into(),
                r#"{"Type":"entity","ThreadId":"t","Collection":"turnItems","Sequence":7,"Value":{"id":"b"}}"#.into(),
                r#"{"Type":"synchronized","ThreadId":"t","Sequence":7}"#.into(),
                r#"{"Type":"event","ThreadId":"t","Sequence":9,"Event":{"type":"turn-item.updated"}}"#.into(),
            ]
            .join("\n")
        )
    );
    let request = &server.requests()[0];
    assert_eq!(request["tag"], "orchestration.subscribeThread");
    assert_eq!(
        request["payload"],
        json!({"threadId": "t", "requestCompletionMarker": true})
    );
    assert_eq!(server.log.lock().unwrap().tokens, [TOKEN]);
}

#[test]
fn thread_snapshot_leaves_out_omitted_collections() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([
            {"kind": "snapshot", "snapshotSequence": 7, "projection": {
                "thread": {"id": "t"},
                "turnItems": [{"id": "a"}],
                "nodes": [{"id": "n"}],
                "runs": [{"id": "r"}]}},
            {"kind": "synchronized"}]))
            .await;
        peer.expect("Ack").await;
        peer.chunk(json!([event(9)])).await;
        peer.expect("Ack").await;
        peer.expect("Interrupt").await;
    });
    let args = with(
        &THREAD,
        &[
            "--omit-collections",
            "turnItems",
            "nodes",
            "--max-events",
            "3",
        ],
    );
    let outcome = Host::new().run_on(&server, &args);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let lines = outcome.lines();
    assert_eq!(
        types(&lines),
        [
            "connected",
            "reset",
            "entity",
            "entity",
            "synchronized",
            "event"
        ]
    );
    let collections: Vec<_> = lines
        .iter()
        .filter(|line| line["Type"] == "entity")
        .map(|line| line["Collection"].as_str().unwrap())
        .collect();
    assert_eq!(collections, ["thread", "runs"]);
    assert_eq!(
        server.requests()[0]["payload"],
        json!({"threadId": "t", "requestCompletionMarker": true})
    );
}

#[test]
fn a_second_shell_snapshot_is_an_enrichment() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([{"kind": "snapshot", "snapshot": {"snapshotSequence": 5,
            "threads": [{"id": "t"}], "projects": [{"id": "p"}], "olderSettled": {"before": "x"}}}]))
            .await;
        peer.chunk(json!([{"kind": "synchronized"}])).await;
        peer.chunk(
            json!([{"kind": "snapshot", "resolvedRepositoryIdentityRoots": ["/r"],
            "snapshot": {"snapshotSequence": 6, "threads": [], "projects": [{"id": "p"}]}}]),
        )
        .await;
        peer.chunk(json!([{"kind": "thread.removed", "sequence": 6, "threadId": "t"}]))
            .await;
        peer.drain().await;
    });
    let outcome = Host::new().run_on(&server, &with(&SHELL, &["--max-events", "4"]));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let lines = outcome.lines();
    assert_eq!(
        types(&lines),
        [
            "connected",
            "reset",
            "entity",
            "entity",
            "entity",
            "synchronized",
            "enrichment",
            "changed"
        ]
    );
    assert_eq!(lines[4]["Collection"], "olderSettled");
    assert_eq!(lines[7]["Kind"], "thread.removed");
    assert_eq!(
        server.requests()[0]["payload"],
        json!({"requestCompletionMarker": true, "omitIdleSubagents": true, "omitOlderSettled": true})
    );
}

#[test]
fn shell_omissions_follow_the_flags_and_the_capabilities() {
    let script = |mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([{"kind": "cursor", "sequence": 1}])).await;
        peer.drain().await;
    };
    let mut old = descriptor();
    old["capabilities"] = json!({});
    let old = Server::with(
        Setup {
            descriptor: old,
            ..Setup::default()
        },
        script,
    );
    let new = Server::start(script);
    let host = Host::new();
    let limit = ["--max-events", "1"];
    assert_eq!(host.run_on(&old, &with(&SHELL, &limit)).code, 0);
    let flags = [
        "--max-events",
        "1",
        "--no-omit-idle-subagents",
        "--no-omit-older-settled",
        "--omit-older-settled",
    ];
    assert_eq!(host.run_on(&new, &with(&SHELL, &flags)).code, 0);
    assert_eq!(
        old.requests()[0]["payload"],
        json!({"requestCompletionMarker": true})
    );
    assert_eq!(
        new.requests()[0]["payload"],
        json!({"requestCompletionMarker": true, "omitOlderSettled": true})
    );
}

#[test]
fn a_snapshot_behind_the_cursor_rewinds_it_for_events_and_reconnects() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        if peer.index == 0 {
            peer.chunk(json!([{"kind": "snapshot", "snapshotSequence": 10, "projection": {}}]))
                .await;
            peer.expect("Ack").await;
            peer.chunk(json!([event(11)])).await;
            peer.expect("Ack").await;
            return;
        }
        peer.chunk(json!([event(11), event(12)])).await;
        peer.drain().await;
    });
    let args = with(&THREAD, &["--after-sequence", "900", "--max-events", "2"]);
    let outcome = Host::new().run_on(&server, &args);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let lines = outcome.lines();
    assert_eq!(sequences(&lines, "event"), [11, 12]);
    let resumed: Vec<_> = server
        .requests()
        .iter()
        .map(|request| request["payload"]["afterSequence"].clone())
        .collect();
    assert_eq!(resumed, [900, 11]);
    let connected: Vec<_> = lines
        .iter()
        .filter(|line| line["Type"] == "connected")
        .map(|line| (line["AfterSequence"].clone(), line["Reconnected"].clone()))
        .collect();
    assert_eq!(
        connected,
        [(json!(900), json!(false)), (json!(11), json!(true))]
    );
}

#[test]
fn a_caught_up_shell_resumes_after_the_sequence_of_the_marker() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        if peer.index == 0 {
            peer.chunk(json!([{"kind": "synchronized", "throughSequence": 40}]))
                .await;
            peer.expect("Ack").await;
            return;
        }
        peer.chunk(json!([{"kind": "thread.updated", "sequence": 41, "thread": {"id": "t"}}]))
            .await;
        peer.drain().await;
    });
    let args = with(&SHELL, &["--after-sequence", "7", "--max-events", "1"]);
    let outcome = Host::new().run_on(&server, &args);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let lines = outcome.lines();
    assert_eq!(
        types(&lines),
        ["connected", "synchronized", "connected", "changed"]
    );
    assert_eq!(
        lines[1],
        json!({"Type": "synchronized", "Sequence": 40, "ThroughSequence": 40})
    );
    assert_eq!(lines[2]["AfterSequence"], 40);
    let resumed: Vec<_> = server
        .requests()
        .iter()
        .map(|request| request["payload"]["afterSequence"].clone())
        .collect();
    assert_eq!(resumed, [7, 40]);
}

#[test]
fn acknowledgements_wait_until_the_reader_takes_the_lines() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        let text = "x".repeat(2 * 1024 * 1024);
        peer.chunk(json!([{"kind": "event", "sequence": 1, "event": {"text": text}}]))
            .await;
        peer.drain().await;
    });
    let mut following = Host::new().follow(&server, &THREAD);
    assert_eq!(following.line()["Type"], "connected");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(server.requests().len(), 1);
    assert!(server.sent("Ack").is_empty(), "acknowledged unread lines");
    assert_eq!(following.line()["Sequence"], 1);
    wait_for(&server, "Ack");
    following.signal(libc::SIGTERM);
    assert_eq!(following.finish().0, 0);
}

#[test]
fn lines_that_arrive_before_a_lost_connection_are_written_once() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        if peer.index == 0 {
            peer.chunk(json!([event(5)])).await;
            peer.chunk(json!([event(6)])).await;
            return;
        }
        peer.chunk(json!([event(6), event(7)])).await;
        peer.drain().await;
    });
    let args = with(&THREAD, &["--after-sequence", "4", "--max-events", "3"]);
    let outcome = Host::new().run_on(&server, &args);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(sequences(&outcome.lines(), "event"), [5, 6, 7]);
    assert_eq!(server.requests()[1]["payload"]["afterSequence"], 6);
}

#[test]
fn fail_and_die_end_the_stream_without_a_reconnect() {
    for (cause, message) in [
        (
            json!({"_tag": "Fail", "error": {"_tag": "NoThread", "message": "no thread"}}),
            "no thread",
        ),
        (
            json!({"_tag": "Die", "defect": "Unknown request tag"}),
            "Unknown request tag",
        ),
    ] {
        let sent = cause.clone();
        let server = Server::start(move |mut peer: Peer| {
            let cause = sent.clone();
            async move {
                peer.expect("Request").await;
                peer.fail(cause).await;
                peer.drain().await;
            }
        });
        let outcome = Host::new().run_on(&server, &THREAD);
        assert_eq!(outcome.code, 254);
        let lines = outcome.lines();
        assert_eq!(types(&lines), ["connected", "error"]);
        assert_eq!(lines[1]["Code"], "rpc_error");
        assert_eq!(lines[1]["Message"], message);
        assert_eq!(lines[1]["Cause"], json!([cause]));
        assert!(outcome.stderr.contains(message));
        assert_eq!(server.log.lock().unwrap().upgrades, 1);
    }
}

#[test]
fn a_closed_pipe_interrupts_the_request_and_exits_with_zero() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        for sequence in 1.. {
            peer.chunk(json!([event(sequence)])).await;
            if peer
                .receive()
                .await
                .is_none_or(|message| message["_tag"] != "Ack")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        peer.drain().await;
    });
    let mut following = Host::new().follow(&server, &THREAD);
    assert_eq!(following.line()["Type"], "connected");
    assert_eq!(following.line()["Type"], "event");
    assert_eq!(following.close(), 0);
    wait_for(&server, "Interrupt");
}

#[test]
fn a_closed_pipe_ends_a_quiet_stream() {
    let server = Server::start(|mut peer: Peer| async move { peer.drain().await });
    let mut following = Host::new().follow(&server, &THREAD);
    assert_eq!(following.line()["Type"], "connected");
    assert_eq!(following.close(), 0);
}

#[test]
fn termination_signals_exit_with_zero() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let server = Server::start(|mut peer: Peer| async move { peer.drain().await });
        let mut following = Host::new().follow(&server, &THREAD);
        assert_eq!(following.line()["Type"], "connected");
        following.signal(signal);
        assert_eq!(following.finish().0, 0);
    }
}

#[test]
fn a_lost_connection_ends_the_stream_with_no_reconnect() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([event(1)])).await;
    });
    let outcome = Host::new().run_on(&server, &with(&THREAD, &["--no-reconnect"]));
    assert_eq!(outcome.code, 254);
    let lines = outcome.lines();
    assert_eq!(types(&lines), ["connected", "event", "error"]);
    assert_eq!(lines[2]["Code"], "target_error");
}

#[test]
fn a_silent_server_is_pinged_and_then_given_up() {
    let server = Server::start(|mut peer: Peer| async move { peer.drain().await });
    let started = Instant::now();
    let outcome = Host::new().run_on(&server, &with(&THREAD, &["--no-reconnect"]));
    assert_eq!(outcome.code, 254, "{}", outcome.stderr);
    assert!(outcome.stderr.contains("silent"), "{}", outcome.stderr);
    let elapsed = started.elapsed().as_secs_f64();
    assert!((14.5..20.0).contains(&elapsed), "{elapsed}");
    let pings = server.sent("Ping").len();
    assert!((3..=4).contains(&pings), "{pings}");
}

#[test]
fn transient_refusals_are_retried() {
    let server = Server::with(
        Setup {
            descriptor_refusals: vec![503],
            refusals: vec![429],
            ..Setup::default()
        },
        |mut peer: Peer| async move {
            peer.expect("Request").await;
            peer.chunk(json!([event(1)])).await;
            peer.drain().await;
        },
    );
    let outcome = Host::new().run_on(&server, &with(&THREAD, &["--max-events", "1"]));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(outcome.stderr.contains("HTTP 503"), "{}", outcome.stderr);
    assert!(outcome.stderr.contains("HTTP 429"), "{}", outcome.stderr);
    assert!(outcome.stderr.contains("in 1000 ms"), "{}", outcome.stderr);
    assert!(outcome.stderr.contains("in 1500 ms"), "{}", outcome.stderr);
}

#[test]
fn permanent_refusals_are_not_retried() {
    for status in [400, 401, 403, 404, 426] {
        let server = Server::with(
            Setup {
                refusals: vec![status],
                ..Setup::default()
            },
            |mut peer: Peer| async move { peer.drain().await },
        );
        let host = Host::new();
        let outcome = host.run_on(&server, &THREAD);
        assert_eq!(outcome.code, 254, "{status}");
        assert!(outcome.stderr.contains(&format!("HTTP {status}")));
        let lines = outcome.lines();
        assert_eq!(types(&lines), ["error"]);
        if status == 401 {
            assert_eq!(lines[0]["Code"], "unauthorized");
            assert_eq!(lines[0]["HttpStatus"], 401);
        } else {
            assert_eq!(lines[0]["Code"], "http_error");
            assert_eq!(lines[0]["HttpStatus"], status);
        }
        assert_eq!(server.log.lock().unwrap().upgrades, 1);
        assert!(host.t3_calls().is_empty());
    }
}

#[test]
fn another_protocol_version_is_refused_before_the_upgrade() {
    let server = Server::with(
        Setup {
            descriptor: json!({"serverVersion": "9.0.0", "orchestrationProtocolVersion": 3}),
            ..Setup::default()
        },
        |_| async {},
    );
    let outcome = Host::new().run_on(&server, &THREAD);
    assert_eq!(outcome.code, 254);
    assert!(outcome.stderr.contains("protocol 3"), "{}", outcome.stderr);
    assert_eq!(server.log.lock().unwrap().upgrades, 0);
}

#[test]
fn command_output_ends_with_the_command() {
    let server = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([
            {"kind": "replace", "text": "a", "truncated": true, "running": true},
            {"kind": "append", "text": "b", "truncated": false, "running": false}]))
            .await;
        peer.drain().await;
    });
    let host = Host::new();
    let command = [
        "item",
        "follow-output",
        "--thread-id",
        "t",
        "--item-id",
        "i",
    ];
    let outcome = host.run_on(&server, &command);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.lines()[1..],
        [
            json!({"Type": "output", "ThreadId": "t", "ItemId": "i", "Kind": "replace", "Text": "a", "Truncated": true, "Running": true}),
            json!({"Type": "output", "ThreadId": "t", "ItemId": "i", "Kind": "append", "Text": "b", "Truncated": false, "Running": false}),
        ]
    );
    let request = &server.requests()[0];
    assert_eq!(request["tag"], "orchestration.subscribeCommandOutput");
    assert_eq!(request["payload"], json!({"threadId": "t", "itemId": "i"}));

    let ended = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.succeed(Value::Null).await;
        peer.drain().await;
    });
    let outcome = host.run_on(&ended, &command);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(types(&outcome.lines()), ["connected"]);
}

#[test]
fn a_restarted_local_server_is_found_again() {
    let host = Host::new();
    let first = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([event(1)])).await;
        peer.expect("Ack").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
    host.run_server(&first.origin, std::process::id());
    let mut command = host.command(&with(&THREAD, &["--max-events", "2"]));
    command.env("T3_TOKEN", TOKEN);
    let mut following = Following::spawn(command, host);
    following.line();
    assert_eq!(following.line()["Sequence"], 1);
    let runtime = following.host.path(".t3/userdata/server-runtime.json");
    std::fs::remove_file(runtime).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let second = Server::start(|mut peer: Peer| async move {
        peer.expect("Request").await;
        peer.chunk(json!([event(2)])).await;
        peer.drain().await;
    });
    following
        .host
        .run_server(&second.origin, std::process::id());
    let (code, stdout, stderr) = following.finish();
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains(&second.origin), "{stdout}");
    assert_eq!(second.requests()[0]["payload"]["afterSequence"], 1);
}
