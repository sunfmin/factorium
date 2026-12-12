//! What every harness's session shares: a clock stamp, a worktree path too
//! long for one directory component, and a line of JSON. Which lines start
//! or end a turn stays in that harness's module.

use serde_json::Value;

/// Epoch seconds of an ISO-8601 stamp in UTC, or `None` when it is not one.
/// A fractional second is dropped. The offset is `Z` or zero.
pub(crate) fn parse_iso(text: &str) -> Option<u64> {
    // Session times have seconds, a literal T and a UTC offset. Discard
    // any fractional digits before parsing, including sub-nanoseconds.
    let stamp = text.get(..19)?;
    if stamp.as_bytes()[10] != b'T' {
        return None;
    }
    let tail = &text[19..];
    let fraction = ["Z", "+00:00", "-00:00"].into_iter().find_map(|z| tail.strip_suffix(z))?;
    if !fraction.is_empty() {
        let digits = fraction.strip_prefix('.')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    // Jiff maps :60 to :59. Sessions count it as the following second.
    let at = format!("{stamp}Z").parse::<jiff::Timestamp>().ok()?;
    u64::try_from(at.as_second() + i64::from(stamp.ends_with(":60"))).ok()
}

/// UTC with milliseconds, as the harnesses write their timestamps.
pub(super) fn format_iso(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|s| jiff::Timestamp::from_second(s).ok());
    format!("{:.3}", at.unwrap_or(jiff::Timestamp::UNIX_EPOCH))
}

/// Epoch seconds. A value past year 2286 is milliseconds.
pub(crate) fn epoch_number(value: u64) -> u64 {
    if value > 10_000_000_000 { value / 1000 } else { value }
}

/// `seconds` when the line carries them, otherwise an ISO `timestamp`.
pub(super) fn number_at(seconds: Option<u64>, timestamp: Option<&str>) -> Option<u64> {
    seconds.map(epoch_number).or_else(|| timestamp.and_then(parse_iso))
}

/// One JSON object, field by field.
pub(super) fn object(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// The same worktree, ignoring a trailing slash.
pub(super) fn same_cwd(recorded: &str, cwd: &str) -> bool {
    recorded.trim_end_matches('/') == cwd.trim_end_matches('/')
}

/// One path component holds at most this many bytes. A worktree path longer
/// than that cannot be the harness's own directory name, so the record and
/// the reader share a short name for it. A path that fits keeps the name the
/// harness writes.
pub(super) fn stored_name(natural: String, cwd: &str) -> String {
    if natural.len() <= 255 { natural } else { format!("factorium-{}", mark(cwd)) }
}

/// A short name for `cwd`, shared by the record and the reader.
pub(super) fn mark(cwd: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    cwd.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The directory name pi and DeepSeek Harness write for `cwd`: the path with
/// a trailing slash, every character that is not a letter or a digit turned
/// into `-`, and a `-` at each end.
pub(super) fn wrapped_dir(cwd: &str) -> String {
    let mut with_slash = cwd.to_string();
    if !with_slash.ends_with('/') {
        with_slash.push('/');
    }
    let mut body = String::new();
    for ch in with_slash.chars() {
        if ch.is_ascii_alphanumeric() {
            body.push(ch);
        } else {
            body.push('-');
        }
    }
    stored_name(format!("-{body}-"), cwd)
}

/// Each JSON object `text` holds, one a line. A blank line and a line that
/// is not JSON are not events.
pub(super) fn json_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.is_empty() { None } else { serde_json::from_str(line).ok() }
    })
}

/// The first brief pointer in a user message: whether it names exactly
/// `brief`. `None` means this message has no pointer. Harnesses choose which
/// messages may associate their primary session with a session; this match
/// is shared by readers whose sessions start in a start directory.
pub(super) fn brief_match(line: &Value, brief: &str) -> Option<bool> {
    let expected = crate::brief::brief_pointer(brief);
    user_texts(line)
        .into_iter()
        .find(|said| said.starts_with(crate::brief::BRIEF_POINTER_PREFIX))
        .map(|said| said == expected)
}

/// What one session line gives the model as the user's words. Every harness
/// here writes a message at its prompt with the start directory or the type
/// `user`, at the top of the line, under `message` or under `payload`; Codex
/// also as a `user_message` event.
fn user_texts(line: &Value) -> Vec<&str> {
    let mut said = Vec::new();
    for message in [line, &line["message"], &line["payload"]] {
        let user = message["role"] == "user" || message["type"] == "user" || message["type"] == "user_message";
        if !user {
            continue;
        }
        said.extend(message["message"].as_str());
        said.extend(message["text"].as_str());
        match &message["content"] {
            Value::String(text) => said.push(text.as_str()),
            Value::Array(parts) => said.extend(parts.iter().filter_map(text_part)),
            _ => {}
        }
    }
    said
}

/// A part of a message's content that is text, not a tool's result.
fn text_part(part: &Value) -> Option<&str> {
    match part["type"].as_str() {
        None | Some("text" | "input_text") => part["text"].as_str().or(part.as_str()),
        Some(_) => None,
    }
}

/// Whether `text` could be the session of the worktree `cwd` or of the one
/// handed `brief`, without parsing it: for a harness writing every
/// worktree's sessions into one tree, which knows its own by a line naming
/// `cwd` or `brief`. JSON writes them as themselves unless they hold a
/// quote, a backslash or a control character.
pub(super) fn names_cwd_or_brief(cwd: &str, text: &str, brief: &str) -> bool {
    let written_as_is = |path: &str| !path.chars().any(|ch| ch == '"' || ch == '\\' || ch.is_control());
    let cwd = cwd.trim_end_matches('/');
    if cwd.is_empty() || !written_as_is(cwd) || !written_as_is(brief) {
        return true;
    }
    text.contains(cwd) || text.contains(brief)
}
