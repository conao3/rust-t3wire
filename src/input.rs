//! Parameter values: `file://` loading and structures given as JSON or shorthand.

use crate::error::{Error, Result};
use crate::shorthand::model as shorthand;
use serde_json::{Map, Value};
use std::io::Read;

const STDIN: &str = "file:///dev/stdin";

/// Rejects commands in which two parameters would consume standard input.
pub fn check_stdin(values: &[Option<&str>]) -> Result<()> {
    if values.iter().filter(|value| **value == Some(STDIN)).count() > 1 {
        return Err(Error::usage(format!("only one parameter can read {STDIN}")));
    }
    Ok(())
}

/// Reads a `file://` value, or returns `None` for a literal. Standard input is read through the
/// inherited handle, because reopening `/dev/stdin` fails for pipes owned by another user.
pub fn load_file(flag: &str, value: &str) -> Result<Option<String>> {
    if value == STDIN {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| Error::usage(format!("{flag}: cannot read standard input: {e}")))?;
        return Ok(Some(text));
    }
    let Some(path) = value.strip_prefix("file://") else {
        return Ok(None);
    };
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|e| Error::usage(format!("{flag}: cannot read {path}: {e}")))
}

/// Loads a text parameter without changing its contents.
pub fn text(flag: &str, value: &str) -> Result<String> {
    Ok(load_file(flag, value)?.unwrap_or_else(|| value.to_string()))
}

/// Loads a structure parameter: a JSON object, or shorthand whose values are all strings.
pub fn object(flag: &str, value: &str) -> Result<Map<String, Value>> {
    let text = text(flag, value)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::usage(format!("{flag}: the value is empty")));
    }
    if text.starts_with(['{', '[', '"']) {
        return match serde_json::from_str(text) {
            Ok(Value::Object(map)) => Ok(map),
            Ok(_) => Err(Error::usage(format!("{flag}: expected a JSON object"))),
            Err(e) => Err(Error::usage(format!("{flag}: invalid JSON: {e}"))),
        };
    }
    let entries = shorthand::parse_shorthand(text).ok_or_else(|| {
        Error::usage(format!(
            "{flag}: expected a JSON object or Key=Value,Key2=Value2 with \\, \\= and \\\\ escapes"
        ))
    })?;
    let mut map = Map::new();
    for entry in entries {
        if map.contains_key(&entry.key) {
            return Err(Error::usage(format!("{flag}: duplicate key {}", entry.key)));
        }
        map.insert(entry.key, Value::String(entry.value));
    }
    Ok(map)
}
