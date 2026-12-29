//! Replays message skeletons recorded from T3 Code v0.1.17. Texts in them are placeholders, while
//! keys, tags, kinds, sequences and nesting are original.

mod common;

use common::{Host, Outcome, Peer, Server};
use serde_json::Value;

/// Serves a recorded file and closes the connection after its last message.
fn replay(name: &str, args: &[&str]) -> (Outcome, Vec<Value>) {
    let path = format!(
        "{}/tests/fixtures/v0.1.17/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let messages: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let recorded = messages.clone();
    let server = Server::start(move |mut peer: Peer| {
        let messages = messages.clone();
        async move {
            peer.expect("Request").await;
            for message in messages {
                let chunk = message["_tag"] == "Chunk";
                peer.send(message).await;
                if chunk {
                    peer.expect("Ack").await;
                }
            }
        }
    });
    let args = [args, &["--no-reconnect"]].concat();
    let outcome = Host::new().run_on(&server, &args);
    let items = recorded
        .into_iter()
        .filter_map(|mut message| message["values"].as_array_mut().map(std::mem::take))
        .flatten()
        .collect();
    (outcome, items)
}

const SHELL: [&str; 2] = ["shell", "follow-updates"];
const THREAD: [&str; 4] = ["thread", "follow-events", "--thread-id", "t"];

#[test]
fn a_shell_snapshot_with_its_enrichment() {
    let (outcome, items) = replay("shell-snapshot", &SHELL);
    let lines = outcome.lines();
    let count = |kind: &str| lines.iter().filter(|line| line["Type"] == kind).count();
    assert_eq!((count("reset"), count("enrichment")), (1, 1));
    assert_eq!(count("synchronized"), 1);
    let threads: Vec<_> = lines
        .iter()
        .filter(|line| line["Collection"] == "threads")
        .map(|line| line["Value"].clone())
        .collect();
    assert_eq!(Value::Array(threads), items[0]["snapshot"]["threads"]);
    let enrichment = lines
        .iter()
        .find(|line| line["Type"] == "enrichment")
        .unwrap();
    assert_eq!(enrichment["Item"], items[2]);
}

#[test]
fn a_shell_resume_keeps_the_update_at_the_enrichment_sequence() {
    let args = [&SHELL[..], &["--after-sequence", "3528566"]].concat();
    let (outcome, items) = replay("shell-resume", &args);
    let lines = outcome.lines();
    let kinds: Vec<_> = lines
        .iter()
        .map(|line| line["Type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "connected",
            "enrichment",
            "changed",
            "synchronized",
            "error"
        ]
    );
    assert_eq!(lines[2]["Item"], items[1]);
    assert_eq!(lines[1]["Sequence"], lines[2]["Sequence"]);
}

#[test]
fn a_thread_snapshot_keeps_every_collection() {
    let (outcome, items) = replay("thread-snapshot", &THREAD);
    let lines = outcome.lines();
    let mut entities = lines.iter().filter(|line| line["Type"] == "entity");
    for (collection, value) in items[0]["projection"].as_object().unwrap() {
        let values = match value {
            Value::Array(values) => values.clone(),
            value => vec![value.clone()],
        };
        for value in values {
            let line = entities.next().unwrap();
            assert_eq!(line["Collection"], collection.as_str());
            assert_eq!(line["Value"], value);
            assert_eq!(line["Sequence"], items[0]["snapshotSequence"]);
        }
    }
    assert!(entities.next().is_none());
}

#[test]
fn thread_events_pass_through_unchanged() {
    let args = [&THREAD[..], &["--after-sequence", "3527867"]].concat();
    let (outcome, items) = replay("thread-resume", &args);
    let events: Vec<_> = outcome
        .lines()
        .into_iter()
        .filter(|line| line["Type"] == "event")
        .map(|line| (line["Sequence"].clone(), line["Event"].clone()))
        .collect();
    let recorded: Vec<_> = items
        .iter()
        .filter(|item| item["kind"] == "event")
        .map(|item| (item["sequence"].clone(), item["event"].clone()))
        .collect();
    assert!(recorded.len() > 10);
    assert_eq!(events, recorded);
}

#[test]
fn recorded_failures_exit_with_254() {
    let output = [
        "item",
        "follow-output",
        "--thread-id",
        "t",
        "--item-id",
        "i",
    ];
    for (name, args, tag) in [
        (
            "thread-missing",
            &THREAD[..],
            "OrchestrationV2GetThreadProjectionError",
        ),
        ("invalid-payload", &THREAD, "Die"),
        ("unknown-method", &THREAD, "Die"),
        (
            "command-output-missing",
            &output,
            "OrchestrationV2CommandOutputError",
        ),
    ] {
        let (outcome, _) = replay(name, args);
        assert_eq!(outcome.code, 254, "{name}");
        assert_eq!(outcome.lines().last().unwrap()["Tag"], tag, "{name}");
    }
}

#[test]
fn a_recorded_keepalive_prints_nothing() {
    let (outcome, _) = replay("keepalive", &THREAD);
    assert_eq!(outcome.lines().len(), 2);
}
