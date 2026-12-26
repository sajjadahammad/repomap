//! AST-verified references: identifiers only, never comments or strings.

use tree_sitter::Node;

use super::{Lang, ast};

#[derive(Debug, PartialEq)]
pub struct Occurrence {
    pub line: u32,
    pub col: u32,
    pub kind: &'static str,
    /// Innermost named function around it, however deeply nested.
    pub function: Option<String>,
}

pub fn find(lang: Lang, src: &str, name: &str) -> Vec<Occurrence> {
    let Some(tree) = lang.parse(src) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    ast::walk(tree.root_node(), |node| {
        let is_identifier = node.child_count() == 0 && is_identifier_kind(node.kind());
        if is_identifier && &src[node.byte_range()] == name {
            out.push(Occurrence {
                line: node.start_position().row as u32 + 1,
                col: node.start_position().column as u32 + 1,
                kind: classify(node, src),
                function: enclosing_function(node, src),
            });
        }
        true
    });
    out
}

/// Named after its declaration, or after the variable, field, or property an
/// anonymous function is assigned to.
fn enclosing_function(node: Node, src: &str) -> Option<String> {
    let mut current = node;
    while let Some(parent) = current.parent() {
        let holder = match parent.kind() {
            "arrow_function" | "function_expression" | "generator_function"
                if parent.child_by_field_name("name").is_none() =>
            {
                parent.parent().filter(|h| is_field(*h, "value", parent))
            }
            "function_expression"
            | "generator_function"
            | "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
            | "method_declaration"
            | "function_definition"
            | "function_item" => Some(parent),
            _ => None,
        };
        let name = holder.and_then(|h| {
            h.child_by_field_name("name")
                .or_else(|| h.child_by_field_name("key"))
        });
        // A function's own name is not inside the function.
        if let Some(name) = name.filter(|n| n.id() != node.id()) {
            return Some(src[name.byte_range()].to_string());
        }
        current = parent;
    }
    None
}

fn is_identifier_kind(kind: &str) -> bool {
    // The second form is `{ name }` in a JavaScript destructuring pattern.
    kind.ends_with("identifier") || kind == "shorthand_property_identifier_pattern"
}

fn classify(node: Node, src: &str) -> &'static str {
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
            // `const { name } = require("./module")`
            "variable_declarator" if a.id() != parent.id() && binds_module(a, node, src) => {
                return "import";
            }
            _ => ancestor = a.parent(),
        }
    }
    "reference"
}

/// Whether `node` is on the left of a declarator that loads a module.
fn binds_module(declarator: Node, node: Node, src: &str) -> bool {
    declarator.child_by_field_name("value").is_some_and(|v| {
        let text = &src[v.byte_range()];
        node.end_byte() <= v.start_byte()
            && (text.starts_with("require(") || text.starts_with("await import("))
    })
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
        "_elem",
    ]
    .iter()
    .any(|suffix| kind.ends_with(suffix))
        && !kind.starts_with("import")
}
