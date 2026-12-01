//! `lt event claude`: silent, never fails, keeps only whitelisted hook fields.

use std::path::Path;

use serde_json::{Map, Value};

use super::{SOURCE, logic, service};
use crate::core::time::{Clock, SystemClock};
use crate::features::spool;

/// `UserPromptSubmit` input embeds the whole prompt; a pasted log can pass the spool's
/// cap, and a cut-off JSON would drop the event. Only whitelisted fields are kept.
const MAX_HOOK_BYTES: u64 = 64 * 1024 * 1024;

/// Append the filtered hook event to the claude spool. Prints nothing; every error is
/// swallowed so a broken `lt` never blocks Claude Code.
pub fn event() {
    let Some(input) = spool::cmd::read_stdin(MAX_HOOK_BYTES) else {
        return;
    };
    let Some(hook) = logic::filter_hook_input(&input) else {
        return;
    };
    let kind = super::model::HookKind::from_name(&hook.hook_event_name);
    let mut out = Map::new();
    out.insert("session_id".into(), Value::String(hook.session_id));
    out.insert("cwd".into(), Value::String(hook.cwd));
    out.insert("kind".into(), Value::String(hook.hook_event_name));
    if let Some(path) = hook.transcript_path {
        if kind.reads_tail() {
            let tail = service::read_tail(Path::new(&path));
            if let Some((ts, ms)) = tail.last_turn {
                out.insert("turn_ts".into(), ts.into());
                out.insert("turn_ms".into(), ms.into());
            }
            if let Some(t) = tail.title {
                out.insert("title".into(), Value::String(t));
            }
        }
        out.insert("transcript_path".into(), Value::String(path));
    }
    let Ok(json) = serde_json::to_vec(&Value::Object(out)) else {
        return;
    };
    let Some(line) = spool::encode_line(&json, SystemClock.now()) else {
        return;
    };
    if let Ok(dir) = spool::service::dir() {
        let _ = spool::service::append(&dir, SOURCE, &line);
    }
}
