//! The JSON envelope every command prints to stdout.

use std::io::Write;
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{CtxError, Result};
use crate::tokens;

/// Items left out because of a token or count limit.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Truncated {
    pub count: usize,
    /// First few omitted items; shortened as needed to respect the budget.
    pub items: Vec<String>,
}

/// Result of a command. `failure` marks runs that produced useful data but
/// must still exit non-zero (e.g. `verify` with failing checks).
#[derive(Debug)]
pub struct Output {
    pub data: Value,
    pub truncated: Option<Truncated>,
    pub failure: Option<CtxError>,
}

impl Output {
    pub fn new<T: Serialize>(data: T) -> Result<Self> {
        Ok(Self {
            data: serde_json::to_value(data)?,
            truncated: None,
            failure: None,
        })
    }

    /// Attach the omitted items, listing as many as `max_tokens` leaves room for.
    pub fn with_truncated(mut self, omitted: Vec<String>, max_tokens: usize) -> Self {
        if omitted.is_empty() {
            return self;
        }
        let mut report = Truncated {
            count: omitted.len(),
            items: omitted.into_iter().take(20).collect(),
        };
        let room = max_tokens.saturating_sub(tokens::estimate_json(&self.data));
        while !report.items.is_empty() && tokens::estimate_json(&report) > room {
            report.items.pop();
        }
        self.truncated = Some(report);
        self
    }

    pub fn est_tokens(&self) -> usize {
        tokens::estimate_json(&self.data) + self.truncated.as_ref().map_or(0, tokens::estimate_json)
    }
}

/// Build the envelope and exit code for a finished command.
pub fn envelope(result: Result<Output>, started: Instant) -> (Value, u8) {
    let duration = started.elapsed().as_millis() as u64;
    match result {
        Ok(out) => {
            let mut meta = json!({ "duration_ms": duration, "est_tokens": out.est_tokens() });
            if let Some(t) = &out.truncated {
                meta["truncated"] = json!(t);
            }
            match out.failure {
                None => (json!({ "ok": true, "data": out.data, "meta": meta }), 0),
                Some(e) => (
                    json!({ "ok": false, "error": error_json(&e), "data": out.data, "meta": meta }),
                    e.exit_code(),
                ),
            }
        }
        Err(e) => (
            json!({ "ok": false, "error": error_json(&e), "meta": { "duration_ms": duration } }),
            e.exit_code(),
        ),
    }
}

fn error_json(e: &CtxError) -> Value {
    json!({ "code": e.code(), "message": e.to_string() })
}

/// Write one JSON line to stdout. A closed pipe is not worth a panic.
pub fn print_line(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}
