//! AST-verified references: identifiers only, never comments or strings.

use tree_sitter::Node;

use super::{Lang, ast};

#[derive(Debug, PartialEq)]
pub struct Occurrence {
    pub line: u32,
    pub col: u32,
    pub kind: &'static str,
}

pub fn find(lang: Lang, src: &str, name: &str) -> Vec<Occurrence> {
    let Some(tree) = lang.parse(src) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    ast::walk(tree.root_node(), |node| {
        let is_identifier = node.child_count() == 0 && node.kind().ends_with("identifier");
        if is_identifier && &src[node.byte_range()] == name {
            out.push(Occurrence {
                line: node.start_position().row as u32 + 1,
                col: node.start_position().column as u32 + 1,
                kind: classify(node),
            });
        }
        true
    });
    out
}

fn classify(node: Node) -> &'static str {
    let Some(parent) = node.parent() else {
        return "reference";
    };
    if is_field(parent, "name", node) && declares(parent.kind()) {
        return "definition";
    }
    // `a.b.name(...)`: the callee is the member expression around `name`.
    let callee = match parent.kind() {
        "member_expression"
        | "field_expression"
        | "attribute"
        | "selector_expression"
        | "scoped_identifier" => {
            let is_last = ["property", "field", "attribute", "name"]
                .iter()
                .any(|f| is_field(parent, f, node));
            if is_last { parent } else { node }
        }
        _ => node,
    };
    if let Some(call) = callee.parent()
        && ["function", "constructor", "macro"]
            .iter()
            .any(|f| is_field(call, f, callee))
        && !declares(call.kind())
    {
        return "call";
    }
    let mut ancestor = Some(parent);
    while let Some(a) = ancestor {
        match a.kind() {
            "use_declaration"
            | "import_statement"
            | "import_from_statement"
            | "import_declaration" => return "import",
            _ => ancestor = a.parent(),
        }
    }
    "reference"
}

fn is_field(parent: Node, field: &str, child: Node) -> bool {
    parent
        .child_by_field_name(field)
        .is_some_and(|n| n.id() == child.id())
}

fn declares(kind: &str) -> bool {
    [
        "_item",
        "_declaration",
        "_definition",
        "_declarator",
        "_spec",
        "_signature",
    ]
    .iter()
    .any(|suffix| kind.ends_with(suffix))
        && !kind.starts_with("import")
}
