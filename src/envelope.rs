//! Stream items as output lines. Only the envelope written here is PascalCase; everything the
//! server sent stays as it is.

use crate::policy::model::max_events_reached;
use crate::resume::model::{self, Action, Cursor};
use serde_json::{Map, Value, json};

/// Lines of one chunk, up to the `--max-events` limit.
pub struct Batch {
    pub bytes: Vec<u8>,
    /// Lines counted so far by `--max-events`, over the whole run.
    pub counted: u64,
    pub limit: Option<u64>,
    /// No further line is wanted.
    pub complete: bool,
}

impl Batch {
    pub fn new(counted: u64, limit: Option<u64>) -> Self {
        Self {
            bytes: Vec::new(),
            counted,
            limit,
            complete: false,
        }
    }

    pub fn line(&mut self, line: &Value) {
        if !self.complete {
            serde_json::to_writer(&mut self.bytes, line).expect("a JSON value");
            self.bytes.push(b'\n');
        }
    }

    fn counted_line(&mut self, line: &Value) {
        if !self.complete {
            self.line(line);
            self.counted += 1;
            self.complete = max_events_reached(self.limit, self.counted);
        }
    }
}

/// What a stream subscribes to.
#[derive(Debug, Clone)]
pub enum Source {
    Shell {
        omit_idle_subagents: bool,
        omit_older_settled: bool,
    },
    Thread {
        thread_id: String,
        omit_collections: Vec<String>,
    },
    Output {
        thread_id: String,
        item_id: String,
    },
}

impl Source {
    /// The envelope keys that name the source, right after `Type`.
    fn envelope(&self, kind: &str) -> Map<String, Value> {
        let mut line = Map::new();
        line.insert("Type".into(), kind.into());
        match self {
            Self::Shell { .. } => {}
            Self::Thread { thread_id, .. } => {
                line.insert("ThreadId".into(), thread_id.as_str().into());
            }
            Self::Output { thread_id, item_id } => {
                line.insert("ThreadId".into(), thread_id.as_str().into());
                line.insert("ItemId".into(), item_id.as_str().into());
            }
        }
        line
    }

    pub fn connected(
        &self,
        server_url: &str,
        server_version: Option<&str>,
        after: Option<u64>,
        reconnected: bool,
    ) -> Value {
        let mut line = Map::new();
        line.insert("Type".into(), "connected".into());
        line.insert("ServerUrl".into(), server_url.into());
        line.insert("ServerVersion".into(), json!(server_version));
        let mut source = self.envelope("");
        source.shift_remove("Type");
        line.append(&mut source);
        if !matches!(self, Self::Output { .. }) {
            line.insert("AfterSequence".into(), json!(after));
        }
        line.insert("Reconnected".into(), reconnected.into());
        Value::Object(line)
    }

    /// Writes one stream item and returns the cursor after it.
    pub fn write(&self, cursor: Cursor, item: Value, batch: &mut Batch) -> Cursor {
        let Value::Object(item) = item else {
            self.changed(None, item, batch);
            return cursor;
        };
        match self {
            Self::Output { .. } => {
                self.output(item, batch);
                cursor
            }
            Self::Shell { .. } => self.stream_item(cursor, item, "snapshot", batch),
            Self::Thread { .. } => self.stream_item(cursor, item, "projection", batch),
        }
    }

    fn stream_item(
        &self,
        cursor: Cursor,
        mut item: Map<String, Value>,
        body: &str,
        batch: &mut Batch,
    ) -> Cursor {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "snapshot" => {
                let sequence = item
                    .get("snapshotSequence")
                    .or_else(|| item.get(body)?.get("snapshotSequence"))
                    .and_then(Value::as_u64);
                let Some(sequence) = sequence else {
                    self.changed(None, Value::Object(item), batch);
                    return cursor;
                };
                // The key marks a refresh of repository identities, which carries no threads.
                let frame = if item.contains_key("resolvedRepositoryIdentityRoots") {
                    model::Frame::EnrichmentSnapshot { sequence }
                } else {
                    model::Frame::NormalSnapshot { sequence }
                };
                let (cursor, action) = model::receive(cursor, frame);
                if action == Action::Enrichment {
                    let mut line = self.envelope("enrichment");
                    line.insert("Sequence".into(), sequence.into());
                    line.insert("Item".into(), Value::Object(item));
                    batch.line(&Value::Object(line));
                } else {
                    self.snapshot(sequence, item, body, batch);
                }
                cursor
            }
            "synchronized" => {
                let through = item.get("throughSequence").and_then(Value::as_u64);
                let (cursor, _) = model::receive(cursor, model::Frame::Synchronized { through });
                item.shift_remove("kind");
                let mut line = self.envelope("synchronized");
                line.insert("Sequence".into(), json!(cursor.current));
                if let Some(through) = through {
                    item.shift_remove("throughSequence");
                    line.insert("ThroughSequence".into(), through.into());
                }
                extra(&mut line, item);
                batch.line(&Value::Object(line));
                cursor
            }
            _ => {
                let Some(sequence) = item.get("sequence").and_then(Value::as_u64) else {
                    self.changed(None, Value::Object(item), batch);
                    return cursor;
                };
                let (cursor, action) = model::receive(cursor, model::Frame::Event { sequence });
                if action != Action::Emit {
                    return cursor;
                }
                if kind == "event" && matches!(self, Self::Thread { .. }) {
                    let mut line = self.envelope("event");
                    line.insert("Sequence".into(), sequence.into());
                    line.insert(
                        "Event".into(),
                        item.shift_remove("event").unwrap_or_default(),
                    );
                    item.shift_remove("kind");
                    item.shift_remove("sequence");
                    extra(&mut line, item);
                    batch.counted_line(&Value::Object(line));
                } else {
                    self.changed(Some(sequence), Value::Object(item), batch);
                }
                cursor
            }
        }
    }

    /// Splits a snapshot into one line per collection element, or per key that is not a list.
    fn snapshot(&self, sequence: u64, mut item: Map<String, Value>, body: &str, batch: &mut Batch) {
        let content = item.shift_remove(body).unwrap_or_default();
        item.shift_remove("kind");
        item.shift_remove("snapshotSequence");
        let mut line = self.envelope("reset");
        line.insert("Sequence".into(), sequence.into());
        extra(&mut line, item);
        batch.line(&Value::Object(line));
        let Value::Object(content) = content else {
            return;
        };
        let omitted = |collection: &str| match self {
            Self::Thread {
                omit_collections, ..
            } => omit_collections.iter().any(|name| name == collection),
            _ => false,
        };
        for (collection, value) in content {
            if collection == "snapshotSequence" || omitted(&collection) {
                continue;
            }
            let mut entity = |value: Value| {
                let mut line = self.envelope("entity");
                line.insert("Collection".into(), collection.as_str().into());
                line.insert("Sequence".into(), sequence.into());
                line.insert("Value".into(), value);
                batch.counted_line(&Value::Object(line));
            };
            match value {
                Value::Array(values) => values.into_iter().for_each(entity),
                value => entity(value),
            }
        }
    }

    /// Any item without a more specific line, including kinds this client does not know.
    fn changed(&self, sequence: Option<u64>, item: Value, batch: &mut Batch) {
        let mut line = self.envelope("changed");
        line.insert("Kind".into(), item["kind"].clone());
        if let Some(sequence) = sequence {
            line.insert("Sequence".into(), sequence.into());
        }
        line.insert("Item".into(), item);
        batch.counted_line(&Value::Object(line));
    }

    fn output(&self, mut item: Map<String, Value>, batch: &mut Batch) {
        let ended = item.get("running") == Some(&Value::Bool(false));
        let mut line = self.envelope("output");
        for (key, name) in [
            ("kind", "Kind"),
            ("text", "Text"),
            ("truncated", "Truncated"),
            ("running", "Running"),
        ] {
            line.insert(name.into(), item.shift_remove(key).unwrap_or_default());
        }
        extra(&mut line, item);
        batch.counted_line(&Value::Object(line));
        batch.complete |= ended;
    }
}

/// Keeps server fields that have no envelope key of their own.
fn extra(line: &mut Map<String, Value>, rest: Map<String, Value>) {
    if !rest.is_empty() {
        line.insert("Extra".into(), Value::Object(rest));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(source: &Source, cursor: Cursor, items: Value) -> (Cursor, Vec<Value>) {
        let mut batch = Batch::new(0, None);
        let mut cursor = cursor;
        for item in items.as_array().unwrap() {
            cursor = source.write(cursor, item.clone(), &mut batch);
        }
        let text = String::from_utf8(batch.bytes).unwrap();
        let lines = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (cursor, lines)
    }

    fn thread() -> Source {
        Source::Thread {
            thread_id: "t".into(),
            omit_collections: Vec::new(),
        }
    }

    fn shell() -> Source {
        Source::Shell {
            omit_idle_subagents: true,
            omit_older_settled: true,
        }
    }

    #[test]
    fn thread_snapshot_is_split_and_moves_the_cursor_back() {
        let (cursor, lines) = lines(
            &thread(),
            model::start(Some(900)),
            json!([
                {"kind": "snapshot", "snapshotSequence": 10, "historyCursor": "h", "projection": {
                    "thread": {"id": "t"}, "runs": [], "turnItems": [{"id": "a"}, {"id": "b"}], "updatedAt": "now"}},
                {"kind": "synchronized"},
                {"kind": "event", "sequence": 10, "event": {"type": "old"}},
                {"kind": "event", "sequence": 12, "event": {"type": "new", "payload": {"camelCase": 1}}},
                {"kind": "event", "sequence": 12, "event": {"type": "again"}}
            ]),
        );
        assert_eq!(cursor.current, Some(12));
        assert_eq!(
            lines,
            [
                json!({"Type": "reset", "ThreadId": "t", "Sequence": 10, "Extra": {"historyCursor": "h"}}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "thread", "Sequence": 10, "Value": {"id": "t"}}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "turnItems", "Sequence": 10, "Value": {"id": "a"}}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "turnItems", "Sequence": 10, "Value": {"id": "b"}}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "updatedAt", "Sequence": 10, "Value": "now"}),
                json!({"Type": "synchronized", "ThreadId": "t", "Sequence": 10}),
                json!({"Type": "event", "ThreadId": "t", "Sequence": 12, "Event": {"type": "new", "payload": {"camelCase": 1}}}),
            ]
        );
    }

    #[test]
    fn thread_snapshot_leaves_out_omitted_collections() {
        let source = Source::Thread {
            thread_id: "t".into(),
            omit_collections: vec!["turnItems".into(), "nodes".into()],
        };
        let (cursor, lines) = lines(
            &source,
            model::start(None),
            json!([
                {"kind": "snapshot", "snapshotSequence": 10, "projection": {
                    "thread": {"id": "t"}, "turnItems": [{"id": "a"}], "nodes": [{"id": "n"}],
                    "plans": [{"id": "p"}]}},
                {"kind": "synchronized"}
            ]),
        );
        assert_eq!(cursor.current, Some(10));
        assert_eq!(
            lines,
            [
                json!({"Type": "reset", "ThreadId": "t", "Sequence": 10}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "thread", "Sequence": 10, "Value": {"id": "t"}}),
                json!({"Type": "entity", "ThreadId": "t", "Collection": "plans", "Sequence": 10, "Value": {"id": "p"}}),
                json!({"Type": "synchronized", "ThreadId": "t", "Sequence": 10}),
            ]
        );
    }

    #[test]
    fn shell_enrichment_neither_resets_nor_moves_the_cursor() {
        let enrichment = json!({"kind": "snapshot", "resolvedRepositoryIdentityRoots": ["/r"],
            "snapshot": {"snapshotSequence": 20, "projects": [{"id": "p"}], "threads": []}});
        let (cursor, lines) = lines(
            &shell(),
            model::start(Some(17)),
            json!([
                enrichment,
                {"kind": "thread.updated", "sequence": 20, "thread": {"id": "t"}},
                {"kind": "synchronized", "throughSequence": 20}
            ]),
        );
        assert_eq!(cursor.current, Some(20));
        assert_eq!(
            lines,
            [
                json!({"Type": "enrichment", "Sequence": 20, "Item": enrichment}),
                json!({"Type": "changed", "Kind": "thread.updated", "Sequence": 20,
                    "Item": {"kind": "thread.updated", "sequence": 20, "thread": {"id": "t"}}}),
                json!({"Type": "synchronized", "Sequence": 20, "ThroughSequence": 20}),
            ]
        );
    }

    #[test]
    fn a_synchronized_sequence_only_moves_the_cursor_forward() {
        for (after, through, reached) in [
            (Some(5), json!(9), Some(9)),
            (None, json!(9), Some(9)),
            (Some(12), json!(9), Some(12)),
        ] {
            let (cursor, lines) = lines(
                &shell(),
                model::start(after),
                json!([{"kind": "synchronized", "throughSequence": through}]),
            );
            assert_eq!((cursor.current, cursor.flushed), (reached, after));
            assert_eq!(
                lines,
                [json!({"Type": "synchronized", "Sequence": reached, "ThroughSequence": through})]
            );
        }
        let (cursor, lines) = lines(
            &shell(),
            model::start(Some(5)),
            json!([{"kind": "synchronized", "throughSequence": "9"}]),
        );
        assert_eq!(cursor.current, Some(5));
        assert_eq!(
            lines,
            [json!({"Type": "synchronized", "Sequence": 5, "Extra": {"throughSequence": "9"}})]
        );
    }

    #[test]
    fn unknown_kinds_pass_through() {
        for source in [thread(), shell()] {
            let (cursor, lines) = lines(
                &source,
                model::start(None),
                json!([{"kind": "brand-new", "x": {"y": 1}}, {"kind": "later", "sequence": 3}, 7]),
            );
            assert_eq!(cursor.current, Some(3));
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[0]["Kind"], "brand-new");
            assert_eq!(
                lines[0]["Item"],
                json!({"kind": "brand-new", "x": {"y": 1}})
            );
            assert_eq!(lines[2]["Item"], 7);
        }
    }

    #[test]
    fn output_ends_with_the_frame_that_stops_running() {
        let source = Source::Output {
            thread_id: "t".into(),
            item_id: "i".into(),
        };
        let mut batch = Batch::new(0, None);
        for running in [true, false, true] {
            let item = json!({"kind": "append", "text": "x", "truncated": false, "running": running, "new": 1});
            source.write(model::start(None), item, &mut batch);
        }
        assert!(batch.complete);
        assert_eq!(batch.counted, 2);
        let text = String::from_utf8(batch.bytes).unwrap();
        assert_eq!(
            text.lines().next().unwrap(),
            r#"{"Type":"output","ThreadId":"t","ItemId":"i","Kind":"append","Text":"x","Truncated":false,"Running":true,"Extra":{"new":1}}"#
        );
    }

    #[test]
    fn the_event_limit_stops_inside_a_chunk() {
        let mut batch = Batch::new(1, Some(3));
        thread().write(
            model::start(None),
            json!({"kind": "snapshot", "snapshotSequence": 1, "projection": {"runs": [1, 2, 3, 4]}}),
            &mut batch,
        );
        assert!(batch.complete);
        assert_eq!(batch.counted, 3);
        assert_eq!(String::from_utf8(batch.bytes).unwrap().lines().count(), 3);
    }
}
