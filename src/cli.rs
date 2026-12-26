//! Command-line front end.

use std::path::PathBuf;
use std::time::Instant;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};

use crate::commands::{bundle, index, map, symbol, verify};
use crate::error::{CtxError, Result};
use crate::index::Index;
use crate::mcp;
use crate::output::{Output, envelope, print_line};
use crate::workspace::{DEFAULT_MAX_FILE_BYTES, Workspace};

#[derive(Parser)]
#[command(
    name = "ctxctl",
    version,
    about = "Fast, token-budgeted codebase context for coding agents",
    after_help = "Prints one JSON object to stdout.\n\
                  Exit codes: 0 ok, 1 runtime error, 2 invalid input, 3 not found, 4 patch or checks failed."
)]
struct Cli {
    #[command(flatten)]
    global: GlobalArgs,

    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct GlobalArgs {
    /// Workspace root; nothing outside it is read or written
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,

    /// Ignore files larger than this
    #[arg(long, global = true, default_value_t = DEFAULT_MAX_FILE_BYTES)]
    max_file_bytes: u64,

    /// Accepted for compatibility; output is always JSON
    #[arg(long, global = true, hide = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Ranked overview of the repository's public signatures
    Map(map::MapArgs),
    /// Find definitions, references, or the source of a symbol
    #[command(subcommand)]
    Symbol(symbol::SymbolCommand),
    /// Context pack for an entry file and/or a task description
    Bundle(bundle::BundleArgs),
    /// Update, inspect, or rebuild the local index
    Index {
        #[command(subcommand)]
        command: Option<index::IndexCommand>,
    },
    /// Apply a patch and run a check command, returning only failures
    Verify(verify::VerifyArgs),
    /// Serve the commands as MCP tools over stdio
    Mcp(mcp::McpArgs),
}

/// Parse arguments, run the command, print the envelope, return the exit code.
pub fn run() -> u8 {
    let started = Instant::now();
    let result = match Cli::try_parse() {
        Ok(cli) => match dispatch(&cli) {
            Ok(Some(output)) => Ok(output),
            Ok(None) => return 0,
            Err(e) => Err(e),
        },
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            let _ = e.print();
            return 0;
        }
        Err(e) if e.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            eprint!("{e}");
            Err(CtxError::InvalidArgs(
                "missing subcommand; see --help".into(),
            ))
        }
        Err(e) => {
            eprint!("{e}");
            let text = e.to_string();
            let message = text.split("\n\n").next().unwrap_or(&text);
            let message = message.trim_start_matches("error: ").trim();
            Err(CtxError::InvalidArgs(message.to_string()))
        }
    };
    let (value, code) = envelope(result, started);
    print_line(&value);
    code
}

/// `None` means the command already produced its own output (the MCP server).
fn dispatch(cli: &Cli) -> Result<Option<Output>> {
    let ws = Workspace::open(&cli.global.root, cli.global.max_file_bytes)?;
    let recover = |run: &dyn Fn() -> Result<Output>| Index::with_recovery(&ws, run);
    match &cli.command {
        Command::Map(args) => recover(&|| map::run(&ws, args)),
        Command::Symbol(command) => recover(&|| symbol::run(&ws, command)),
        Command::Bundle(args) => recover(&|| bundle::run(&ws, args)),
        Command::Index { command } => recover(&|| index::run(&ws, command.as_ref())),
        Command::Verify(args) => verify::run_cli(&ws, args),
        Command::Mcp(args) => {
            mcp::serve(&ws, args)?;
            return Ok(None);
        }
    }
    .map(Some)
}

#[cfg(test)]
mod tests {
    #[test]
    fn definition_is_valid() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
    }
}
