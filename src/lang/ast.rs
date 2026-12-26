//! Helpers shared by the per-language extractors.

use std::collections::BTreeSet;

use tree_sitter::Node;

use super::{FileFacts, Symbol};

const MAX_SIGNATURE_CHARS: usize = 240;
const MAX_DOC_CHARS: usize = 600;

/// Where a declaration sits: its owner, nesting, and visibility.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub parent: Option<&'a str>,
    pub depth: u32,
    pub exported: bool,
}

impl Scope<'_> {
    pub const TOP: Scope<'static> = Scope {
        parent: None,
        depth: 0,
        exported: true,
    };
}

pub struct Extractor<'s> {
    pub src: &'s str,
    pub symbols: Vec<Symbol>,
    imports: BTreeSet<String>,
}

impl<'s> Extractor<'s> {
    pub fn new(src: &'s str) -> Self {
        Self {
            src,
            symbols: Vec::new(),
            imports: BTreeSet::new(),
        }
    }

    pub fn text(&self, node: Node) -> &'s str {
        &self.src[node.byte_range()]
    }

    pub fn field_text(&self, node: Node, field: &str) -> Option<&'s str> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    pub fn import(&mut self, spec: impl Into<String>) {
        let spec = spec.into();
        if !spec.is_empty() {
            self.imports.insert(spec);
        }
    }

    /// Source from byte `start` to byte `end` as a one-line signature.
    pub fn signature(&self, start: usize, end: usize) -> String {
        let joined = self.src[start..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = joined
            .trim_end_matches("=>")
            .trim_end_matches(['{', ';', '=', ':', ' ']);
        truncate(trimmed, MAX_SIGNATURE_CHARS)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        name: &str,
        kind: &str,
        scope: Scope,
        exported: bool,
        signature: String,
        doc: Option<String>,
        lines: (u32, u32),
    ) {
        self.symbols.push(Symbol {
            name: name.to_string(),
            kind: kind.to_string(),
            parent: scope.parent.map(str::to_string),
            signature,
            doc: doc
                .map(|d| truncate(d.trim(), MAX_DOC_CHARS))
                .filter(|d| !d.is_empty()),
            start_line: lines.0,
            end_line: lines.1,
            depth: scope.depth,
            exported: exported && scope.exported,
        });
    }

    pub fn finish(mut self) -> FileFacts {
        self.symbols.sort_by_key(|s| (s.start_line, s.depth));
        FileFacts {
            symbols: self.symbols,
            imports: self.imports.into_iter().collect(),
        }
    }
}

pub fn truncate(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

pub fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|c| c.kind() == kind)
}

pub fn start_line(node: Node) -> u32 {
    node.start_position().row as u32 + 1
}

pub fn end_line(node: Node) -> u32 {
    let end = node.end_position();
    // Nodes that swallow their trailing newline end at column 0 of the next row.
    let row = if end.column == 0 && end.row > node.start_position().row {
        end.row - 1
    } else {
        end.row
    };
    row as u32 + 1
}

pub fn lines(node: Node) -> (u32, u32) {
    (start_line(node), end_line(node))
}

/// Pre-order walk over all nodes without recursion, so that pathologically
/// nested input cannot overflow the stack. `visit` returns whether to descend.
pub fn walk<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>) -> bool) {
    let mut cursor = root.walk();
    loop {
        if visit(cursor.node()) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// Strip comment markers from a doc comment line or block.
pub fn clean_comment(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("/**")
        .trim_end_matches("*/")
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches("///")
                .trim_start_matches("//")
                .trim_start_matches('*')
                .trim()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
