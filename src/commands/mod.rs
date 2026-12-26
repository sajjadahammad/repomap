//! One module per subcommand. Each takes plain arguments and returns an
//! [`Output`](crate::output::Output), so the CLI and MCP server share them.

pub mod bundle;
pub mod index;
pub mod map;
pub mod symbol;
pub mod verify;

/// Default token ceiling for commands without a more specific one.
pub const DEFAULT_MAX_TOKENS: usize = 8000;

fn default_max_tokens() -> usize {
    DEFAULT_MAX_TOKENS
}
