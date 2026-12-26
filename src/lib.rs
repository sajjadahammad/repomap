//! `ctxctl`: token-budgeted, AST-aware codebase context for coding agents.
//!
//! Layering (each layer only depends on the ones above it):
//!
//! ```text
//! error, output, tokens     contract shared by everything
//! workspace                 root sandbox, file walker, secret rules
//! lang                      tree-sitter parsing -> symbols + imports
//! graph                     import resolution, PageRank, git recency
//! index                     incremental SQLite/FTS5 store
//! verify                    patch application, command runner, log parsers
//! commands                  one module per subcommand
//! cli, mcp                  the two front ends over `commands`
//! ```

pub mod cli;
pub mod commands;
pub mod error;
pub mod graph;
pub mod index;
pub mod lang;
pub mod mcp;
pub mod output;
pub mod tokens;
pub mod verify;
pub mod workspace;
