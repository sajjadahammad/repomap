//! `ctxctl verify`: apply a patch, run checks, return only the failures.

use std::io::Read;
use std::time::Duration;

use clap::Args;
use serde::{Deserialize, Serialize};

use crate::error::{CtxError, Result};
use crate::output::Output;
use crate::tokens::Budget;
use crate::verify::diagnostics::{self, Diagnostic};
use crate::verify::{apply, patch, runner, signals};
use crate::workspace::Workspace;

const DEFAULT_TIMEOUT_SECS: u64 = 300;
const DEFAULT_VERIFY_TOKENS: usize = 4000;
const TAIL_LINES: usize = 40;

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Unified diff to apply, or `-` for stdin
    #[arg(long)]
    pub patch: Option<String>,

    #[command(flatten)]
    pub options: VerifyOptions,
}

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyOptions {
    /// Shell command to run from the workspace root afterwards
    #[arg(long)]
    pub cmd: Option<String>,

    /// Undo the patch if the command fails
    #[arg(long)]
    #[serde(default)]
    pub rollback_on_fail: bool,

    /// Kill the command after this many seconds
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS)]
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,

    /// Hard ceiling on the size of the result
    #[arg(long, default_value_t = DEFAULT_VERIFY_TOKENS)]
    #[serde(default = "default_tokens")]
    pub max_tokens: usize,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

fn default_tokens() -> usize {
    DEFAULT_VERIFY_TOKENS
}

#[derive(Serialize, Default)]
struct Report {
    patched_files: Vec<String>,
    rolled_back: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<Checks>,
}

#[derive(Serialize)]
struct Checks {
    passed: bool,
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    timed_out: bool,
    errors: Vec<Diagnostic>,
    warnings: usize,
    /// Raw tail, only when no parsed error points at a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tail: Option<String>,
}

pub fn run_cli(ws: &Workspace, args: &VerifyArgs) -> Result<Output> {
    let diff =
        match args.patch.as_deref() {
            None => None,
            Some("-") => {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| CtxError::io("cannot read patch from stdin", e))?;
                Some(text)
            }
            // The diff itself may live anywhere; only its targets are sandboxed.
            Some(file) => Some(std::fs::read_to_string(file).map_err(|e| {
                CtxError::InvalidArgs(format!("cannot read patch file {file}: {e}"))
            })?),
        };
    run(ws, diff.as_deref(), &args.options)
}

pub fn run(ws: &Workspace, diff: Option<&str>, options: &VerifyOptions) -> Result<Output> {
    let mut budget = Budget::new(options.max_tokens)?;
    if diff.is_none() && options.cmd.is_none() {
        return Err(CtxError::InvalidArgs(
            "provide a patch, a command, or both".into(),
        ));
    }
    // `sh -c ""` succeeds, so an unset variable would look like a passing check.
    if options.cmd.as_ref().is_some_and(|c| c.trim().is_empty()) {
        return Err(CtxError::InvalidArgs("the check command is empty".into()));
    }
    // From here until the report is ready, signals wait for the cleanup.
    let _guard = signals::Guard::install();
    let applied = match diff {
        Some(diff) => Some(apply::apply(ws, &patch::parse(diff)?)?),
        None => None,
    };
    let mut report = Report::default();
    let mut omitted = Vec::new();
    for file in applied.iter().flat_map(|a| &a.files) {
        if budget.try_add(file) {
            report.patched_files.push(file.clone());
        } else {
            omitted.push(file.clone());
        }
    }
    let Some(cmd) = &options.cmd else {
        return Ok(Output::new(report)?.with_truncated(omitted, options.max_tokens));
    };

    let timeout = Duration::from_secs(options.timeout_secs);
    let result = match runner::run(ws.root(), cmd, timeout) {
        Ok(result) => result,
        Err(e) => {
            // The checks never ran, so honour the rollback request here too.
            if let (true, Some(applied)) = (options.rollback_on_fail, &applied) {
                applied.rollback()?;
            }
            return Err(e);
        }
    };
    if !result.success
        && options.rollback_on_fail
        && let Some(applied) = &applied
    {
        applied.rollback()?;
        report.rolled_back = true;
    }

    let parsed = diagnostics::parse(&result.output, ws.root());
    let mut errors = Vec::new();
    // A passing command has no errors, whatever its log looks like.
    if !result.success {
        for d in parsed.errors {
            if budget.try_add(&d) {
                errors.push(d);
            } else {
                let file = d.file.as_deref().unwrap_or("?");
                omitted.push(format!("{file}:{}", d.line.unwrap_or(0)));
            }
        }
    }
    // An error without a location is often just a runner saying that something
    // failed, so the log itself has to explain why.
    let output_tail = (!result.success && errors.iter().all(|e| e.file.is_none()))
        .then(|| tail(&result.output, &mut budget))
        .filter(|t| !t.is_empty());
    let failure = (!result.success).then(|| {
        CtxError::ChecksFailed(match (result.timed_out, result.exit_code) {
            _ if result.interrupted && applied.is_some() && !report.rolled_back => {
                "interrupted before the command finished; the patch is still applied".into()
            }
            _ if result.interrupted => "interrupted before the command finished".into(),
            (true, _) => format!("command timed out after {}s", options.timeout_secs),
            (_, Some(code)) => format!("command exited with code {code}"),
            _ => "command was killed by a signal".into(),
        })
    });
    report.checks = Some(Checks {
        passed: result.success,
        exit_code: result.exit_code,
        timed_out: result.timed_out,
        errors,
        warnings: parsed.warnings,
        output_tail,
    });
    let mut out = Output::new(report)?.with_truncated(omitted, options.max_tokens);
    out.failure = failure;
    Ok(out)
}

/// Last non-empty lines that fit the remaining budget.
fn tail(output: &str, budget: &mut Budget) -> String {
    let mut lines: Vec<&str> = output
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(TAIL_LINES)
        .take_while(|l| budget.try_add(l))
        .collect();
    lines.reverse();
    lines.join("\n")
}
