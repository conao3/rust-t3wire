//! Standard output: the NDJSON writer thread and the formats of single results.

use clap::ValueEnum;
use serde_json::Value;
use std::io::{self, Write};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Json,
    Text,
    Table,
}

/// Writes batches on its own thread, so a slow reader never stops the socket's keepalive.
pub struct Writer {
    batches: std::sync::mpsc::Sender<Vec<u8>>,
    results: mpsc::UnboundedReceiver<io::Result<()>>,
}

impl Writer {
    pub fn spawn() -> Self {
        let (batches, inbox) = std::sync::mpsc::channel::<Vec<u8>>();
        let (report, results) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            while let Ok(batch) = inbox.recv() {
                let mut stdout = io::stdout().lock();
                let result = stdout.write_all(&batch).and_then(|()| stdout.flush());
                if report.send(result).is_err() {
                    break;
                }
            }
        });
        Self { batches, results }
    }

    /// Starts writing a batch; `flushed` reports its end.
    pub fn start(&self, batch: Vec<u8>) {
        let _ = self.batches.send(batch);
    }

    /// Waits until the oldest unreported batch is flushed.
    pub async fn flushed(&mut self) -> io::Result<()> {
        self.results
            .recv()
            .await
            .unwrap_or_else(|| Err(io::Error::other("the output thread stopped")))
    }
}

/// Whether the reader of standard output is gone, found without writing.
pub fn reader_gone() -> bool {
    let mut fd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: 0,
        revents: 0,
    };
    // SAFETY: `fd` is one valid pollfd and the call does not block.
    let ready = unsafe { libc::poll(&mut fd, 1, 0) };
    ready > 0 && fd.revents & (libc::POLLERR | libc::POLLHUP) != 0
}

pub fn render(value: &Value, format: Format) -> String {
    if format == Format::Json {
        let mut text = serde_json::to_string_pretty(value).expect("a JSON value");
        text.push('\n');
        return text;
    }
    let mut rows = Vec::new();
    flatten(value, String::new(), &mut rows);
    if format == Format::Text {
        return rows
            .iter()
            .map(|(key, value)| format!("{key}\t{value}\n"))
            .collect();
    }
    let width = rows
        .iter()
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0)
        .max("Key".len());
    let mut text = format!("{:width$} | Value\n{:-<width$}-+------\n", "Key", "");
    for (key, value) in rows {
        text.push_str(&format!("{key:width$} | {value}\n"));
    }
    text
}

/// One row per leaf, named by its path.
fn flatten(value: &Value, path: String, rows: &mut Vec<(String, String)>) {
    let join = |key: &str| {
        if path.is_empty() {
            single_line(key)
        } else {
            format!("{path}.{}", single_line(key))
        }
    };
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, value) in map {
                flatten(value, join(key), rows);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, value) in items.iter().enumerate() {
                flatten(value, join(&index.to_string()), rows);
            }
        }
        Value::String(text) => rows.push((path, single_line(text))),
        _ => rows.push((path, value.to_string())),
    }
}

fn single_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => line.push_str("\\\\"),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            c if c.is_control() => line.push_str(&format!("\\u{:04x}", c as u32)),
            c => line.push(c),
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_and_table_rows_stay_on_one_line() {
        let value = json!({"Result": {"text": "a\tb\nc\u{1b}[0m", "list": [1, null], "none": []}});
        assert_eq!(
            render(&value, Format::Text),
            "Result.text\ta\\tb\\nc\\u001b[0m\nResult.list.0\t1\nResult.list.1\tnull\nResult.none\t[]\n"
        );
        let table = render(&value, Format::Table);
        assert_eq!(table.lines().count(), 6);
        assert!(table.starts_with("Key           | Value\n--------------+------\n"));
    }
}
