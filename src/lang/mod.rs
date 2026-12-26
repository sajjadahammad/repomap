//! Language detection and AST extraction.
//!
//! Adding a language means: a [`Lang`] variant, its grammar, and one module
//! implementing `extract(&mut Extractor, root)`.

mod ast;
mod go;
mod python;
pub mod refs;
mod rust;
mod typescript;

use tree_sitter::{Parser, Tree};

use ast::Extractor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
}

/// A declaration. Line numbers are 1-based and inclusive.
#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    /// Owning type or namespace, if any.
    pub parent: Option<String>,
    pub signature: String,
    pub doc: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    /// Lexical nesting, used to indent outlines.
    pub depth: u32,
    pub exported: bool,
}

impl Symbol {
    pub fn qualified(&self) -> String {
        match &self.parent {
            Some(p) => format!("{p}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// Everything the index stores about one file's structure.
#[derive(Debug, Default)]
pub struct FileFacts {
    pub symbols: Vec<Symbol>,
    /// Language-specific import specifiers, resolved later by `graph`.
    pub imports: Vec<String>,
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Self> {
        let (_, ext) = path.rsplit('/').next()?.rsplit_once('.')?;
        Some(match ext {
            "rs" => Self::Rust,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "py" | "pyi" => Self::Python,
            "go" => Self::Go,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript | Self::Tsx => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
        }
    }

    /// Map a user-supplied filter such as `ts` to a canonical name.
    pub fn canonical_name(input: &str) -> Option<&'static str> {
        Some(match input.trim().to_ascii_lowercase().as_str() {
            "rs" | "rust" => "rust",
            "ts" | "tsx" | "typescript" => "typescript",
            "js" | "jsx" | "javascript" => "javascript",
            "py" | "python" => "python",
            "go" | "golang" => "go",
            _ => return None,
        })
    }

    pub fn is_script(self) -> bool {
        matches!(self, Self::TypeScript | Self::Tsx | Self::JavaScript)
    }

    pub fn parse(self, src: &str) -> Option<Tree> {
        let grammar = match self {
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            // The TSX grammar is a superset of JavaScript + JSX.
            Self::Tsx | Self::JavaScript => tree_sitter_typescript::LANGUAGE_TSX,
            Self::Python => tree_sitter_python::LANGUAGE,
            Self::Go => tree_sitter_go::LANGUAGE,
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar.into()).ok()?;
        parser.parse(src, None)
    }

    /// Extract symbols and imports. Syntax errors degrade the result locally;
    /// they never fail the file.
    pub fn analyze(self, src: &str) -> FileFacts {
        let Some(tree) = self.parse(src) else {
            return FileFacts::default();
        };
        let mut ex = Extractor::new(src);
        let root = tree.root_node();
        match self {
            Self::Rust => rust::extract(&mut ex, root),
            Self::TypeScript | Self::Tsx | Self::JavaScript => typescript::extract(&mut ex, root),
            Self::Python => python::extract(&mut ex, root),
            Self::Go => go::extract(&mut ex, root),
        }
        ex.finish()
    }
}

/// Render symbols as `"<line> <signature>"` rows, indented by nesting. This is
/// far cheaper in tokens than one JSON object per symbol.
pub fn outline<'a>(symbols: impl IntoIterator<Item = &'a Symbol>) -> String {
    let mut out = String::new();
    for s in symbols {
        if !out.is_empty() {
            out.push('\n');
        }
        for _ in 0..s.depth {
            out.push_str("  ");
        }
        out.push_str(&format!("{} {}", s.start_line, s.signature));
    }
    out
}

#[cfg(test)]
mod tests;
