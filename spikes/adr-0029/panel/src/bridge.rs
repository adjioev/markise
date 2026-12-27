//! The bridge, host side, as ADR 0029 §4 sketches it: JSON frames, decoded on a worker thread,
//! never on the UI thread. Reads are answered from a snapshot of the document (an `Arc`, taken by
//! the UI thread once per revision). Edits go back to the UI thread as one `PatchSet`.
//! Offsets are UTF-16 code units, converted here, off the UI thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use markise_doc::{FormatDoc, Patch, PatchSet};
use serde_json::{Value, json};

/// At most this much text in one `document.getText` answer (ADR 0029 §4: 1 MiB a call).
pub const SLICE_LIMIT: usize = 1 << 20;

#[derive(Clone)]
pub struct Snapshot {
    pub doc: Arc<dyn FormatDoc>,
    pub revision: u64,
}

/// The latest snapshot, set by the UI thread when the revision changed.
pub type Latest = Arc<Mutex<Option<Snapshot>>>;

/// A frame from the page, already copied out of the engine's string.
pub struct Inbound {
    pub key: u64,
    pub raw: String,
}

/// Work the UI thread must do: only edits need the session.
pub struct EditJob {
    pub key: u64,
    pub id: Value,
    pub revision: u64,
    pub patches: PatchSet,
    pub changes: Vec<Value>,
}

/// What the worker answers with.
pub enum Answer {
    /// Back to the page at once (no frame of the editor involved).
    Reply { key: u64, json: String },
    /// To the UI thread, at the start of its next frame.
    Edit(EditJob),
}

/// Reports a page sends (`report` method): the test pages say what they saw through the bridge.
pub type Reports = Arc<Mutex<Vec<Value>>>;

pub static HELLOS: AtomicU64 = AtomicU64::new(0);

pub fn spawn(latest: Latest, reports: Reports, out: impl Fn(Answer) + Send + 'static) -> mpsc::Sender<Inbound> {
    let (tx, rx) = mpsc::channel::<Inbound>();
    std::thread::Builder::new()
        .name("bridge".into())
        .spawn(move || {
            for m in rx {
                let snapshot = latest.lock().unwrap().clone();
                out(handle(m, snapshot.as_ref(), &reports));
            }
        })
        .expect("the bridge thread");
    tx
}

fn handle(m: Inbound, snap: Option<&Snapshot>, reports: &Reports) -> Answer {
    let reply = |json: Value| Answer::Reply {
        key: m.key,
        json: json.to_string(),
    };
    let Ok(msg) = serde_json::from_str::<Value>(&m.raw) else {
        return reply(error(Value::Null, "malformed", "not JSON"));
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match (method, snap) {
        ("hello", _) => Ok(hello()),
        ("report", _) => {
            reports.lock().unwrap().push(params);
            Ok(json!(true))
        }
        ("flood", _) => Ok(json!(true)),
        ("document.get", Some(s)) => Ok(document_get(s)),
        ("document.getText", Some(s)) => get_text(s, &params),
        ("document.applyEdits", Some(s)) => match apply_edits(s, &params) {
            Ok((revision, patches, changes)) => {
                let job = EditJob {
                    key: m.key,
                    id,
                    revision,
                    patches,
                    changes,
                };
                return Answer::Edit(job);
            }
            Err(e) => Err(e),
        },
        (m, None) if m.starts_with("document.") => Err(("no_document", "no document is open".to_string())),
        _ => Err(("unknown_method", format!("{method} is not a method"))),
    };
    match result {
        Ok(r) => reply(json!({ "id": id, "result": r })),
        Err((code, message)) => reply(error(id, code, &message)),
    }
}

pub fn error(id: Value, code: &str, message: &str) -> Value {
    json!({ "id": id, "error": { "code": code, "message": message } })
}

fn hello() -> Value {
    HELLOS.fetch_add(1, Ordering::SeqCst);
    json!({
        "api": 1,
        "minor": 0,
        "features": ["document.get", "document.getText", "document.applyEdits", "document.changed"],
        "granted": { "document": "write" },
        "panel": "main",
    })
}

fn document_get(s: &Snapshot) -> Value {
    let text = s.doc.text();
    let length: usize = text.chars().map(char::len_utf16).sum();
    json!({ "id": 1, "revision": s.revision, "length": length, "title": "spike.md", "dirty": false })
}

type Failure = (&'static str, String);

fn number(p: &Value, key: &str) -> Result<usize, Failure> {
    let n = p.get(key).and_then(Value::as_u64);
    n.map(|n| n as usize)
        .ok_or(("invalid_params", format!("{key}: a number is needed")))
}

fn check_revision(s: &Snapshot, p: &Value, required: bool) -> Result<(), Failure> {
    match p.get("revision").and_then(Value::as_u64) {
        Some(r) if r != s.revision => Err(("stale_revision", format!("the document is at {}", s.revision))),
        None if required => Err(("invalid_params", "revision: a number is needed".to_string())),
        _ => Ok(()),
    }
}

fn get_text(s: &Snapshot, p: &Value) -> Result<Value, Failure> {
    check_revision(s, p, false)?;
    let (from, to) = (number(p, "from")?, number(p, "to")?);
    if from > to {
        return Err(("invalid_params", "from is after to".to_string()));
    }
    let text = s.doc.text();
    let bytes = units_to_bytes(text, &[from, to])?;
    if bytes[1] - bytes[0] > SLICE_LIMIT {
        return Err(("too_large", "at most 1 MiB a call".to_string()));
    }
    let slice = &text[bytes[0]..bytes[1]];
    Ok(json!({ "revision": s.revision, "from": from, "to": to, "text": slice }))
}

type Edits = (u64, PatchSet, Vec<Value>);

fn apply_edits(s: &Snapshot, p: &Value) -> Result<Edits, Failure> {
    check_revision(s, p, true)?;
    let edits = p.get("edits").and_then(Value::as_array);
    let edits = edits.ok_or(("invalid_params", "edits: a list is needed".to_string()))?;
    let mut units = Vec::with_capacity(edits.len() * 2);
    let mut inserts = Vec::with_capacity(edits.len());
    for e in edits {
        units.push(number(e, "from")?);
        units.push(number(e, "to")?);
        let insert = e.get("insert").and_then(Value::as_str).unwrap_or("");
        inserts.push(insert.to_string());
    }
    if units.windows(2).any(|w| w[0] > w[1]) {
        return Err(("invalid_edits", "edits must be sorted and must not overlap".to_string()));
    }
    let bytes = units_to_bytes(s.doc.text(), &units)?;
    let mut patches = Vec::with_capacity(inserts.len());
    let mut changes = Vec::with_capacity(inserts.len());
    for (k, insert) in inserts.into_iter().enumerate() {
        let inserted: usize = insert.chars().map(char::len_utf16).sum();
        changes.push(json!({ "from": units[2 * k], "to": units[2 * k + 1], "inserted": inserted }));
        patches.push(Patch::new(bytes[2 * k]..bytes[2 * k + 1], insert));
    }
    let set = PatchSet::new(patches).map_err(|e| ("invalid_edits", format!("{e:?}")))?;
    Ok((s.revision, set, changes))
}

/// UTF-16 offsets (sorted) to byte offsets, in one pass. An offset inside a surrogate pair or
/// past the end is refused.
pub fn units_to_bytes(text: &str, units: &[usize]) -> Result<Vec<usize>, Failure> {
    let mut out = Vec::with_capacity(units.len());
    let mut want = units.iter().copied().peekable();
    let mut at = 0usize;
    for (b, c) in text.char_indices() {
        while want.peek().is_some_and(|&u| u == at) {
            out.push(b);
            want.next();
        }
        if want.peek().is_some_and(|&u| u < at) {
            return Err(("invalid_offset", "an offset is inside a surrogate pair".to_string()));
        }
        if want.peek().is_none() {
            return Ok(out);
        }
        at += c.len_utf16();
    }
    while want.peek().is_some_and(|&u| u == at) {
        out.push(text.len());
        want.next();
    }
    if want.peek().is_some() {
        return Err(("invalid_offset", "an offset is past the end".to_string()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_around_a_pair() {
        let t = "a😀b";
        assert_eq!(units_to_bytes(t, &[0, 1, 3, 4]).unwrap(), vec![0, 1, 5, 6]);
        assert!(units_to_bytes(t, &[2]).is_err());
        assert!(units_to_bytes(t, &[5]).is_err());
    }
}
