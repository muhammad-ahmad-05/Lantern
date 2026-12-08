//! Decides which messages fit in the model's context window.

use crate::db::Msg;
use serde_json::{json, Value};

/// Rough token estimate (about 3.6 characters per token for English and code).
pub fn est_tokens(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    (s.chars().count() as f32 / 3.6).ceil() as usize
}

pub fn msg_tokens(m: &Msg) -> usize {
    let images = if m.images.is_empty() {
        0
    } else {
        serde_json::from_str::<Vec<Value>>(&m.images).map(|v| v.len()).unwrap_or(0)
    };
    4 + est_tokens(&m.content) + est_tokens(&m.tool_calls) + images * 512
}

pub fn to_json(m: &Msg) -> Value {
    let mut v = json!({ "role": m.role, "content": m.content });
    if !m.images.is_empty() {
        if let Ok(arr) = serde_json::from_str::<Value>(&m.images) {
            v["images"] = arr;
        }
    }
    if !m.tool_calls.is_empty() {
        if let Ok(tc) = serde_json::from_str::<Value>(&m.tool_calls) {
            v["tool_calls"] = tc;
        }
    }
    if m.role == "tool" {
        v["tool_name"] = json!(m.tool_name);
    }
    v
}

pub struct Built {
    pub messages: Vec<Value>,
    pub used: usize,
    /// Ids of active messages that did not fit, oldest first.
    pub dropped: Vec<i64>,
    /// The newest message alone does not fit.
    pub blocked: bool,
}

/// Fills the window newest-first: system prompt, summary and pinned messages
/// always go in, then as much recent history as fits `num_ctx - reserve`.
pub fn build(
    system: &str,
    summary: &str,
    msgs: &[Msg],
    num_ctx: usize,
    reserve: usize,
    extra: usize,
) -> Built {
    // One system message only: some models' chat templates reject a second one.
    let mut sys = system.trim().to_string();
    if !summary.trim().is_empty() {
        if !sys.is_empty() {
            sys.push_str("\n\n");
        }
        sys.push_str(&format!("Summary of the earlier conversation:\n{}", summary.trim()));
    }
    let mut head = Vec::new();
    let mut used = extra;
    if !sys.is_empty() {
        used += 4 + est_tokens(&sys);
        head.push(json!({ "role": "system", "content": sys }));
    }

    let active: Vec<&Msg> = msgs.iter().filter(|m| !m.excluded && !m.summarized).collect();
    let budget = num_ctx.saturating_sub(reserve);
    used += active.iter().filter(|m| m.pinned).map(|m| msg_tokens(m)).sum::<usize>();

    let mut keep = vec![false; active.len()];
    for (i, m) in active.iter().enumerate().rev() {
        if m.pinned {
            keep[i] = true;
            continue;
        }
        let t = msg_tokens(m);
        if used + t <= budget {
            used += t;
            keep[i] = true;
        } else {
            break;
        }
    }

    // A tool result whose assistant call was dropped would confuse the model.
    for i in 0..active.len() {
        if !keep[i] || active[i].pinned {
            continue;
        }
        let prev_kept = i > 0 && keep[i - 1];
        if active[i].role == "tool" && !prev_kept {
            keep[i] = false;
            used = used.saturating_sub(msg_tokens(active[i]));
        } else {
            break;
        }
    }

    let blocked = active.last().map(|m| !keep[active.len() - 1] && !m.pinned).unwrap_or(false);
    let dropped = active
        .iter()
        .zip(&keep)
        .filter(|(_, k)| !**k)
        .map(|(m, _)| m.id)
        .collect();
    let mut messages = head;
    messages.extend(active.iter().zip(&keep).filter(|(_, k)| **k).map(|(m, _)| to_json(m)));
    Built { messages, used, dropped, blocked }
}
