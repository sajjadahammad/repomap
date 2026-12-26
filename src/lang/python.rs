use std::collections::HashSet;

use tree_sitter::Node;

use super::ast::{Extractor, Scope, child_of_kind, children, lines, walk};

pub fn extract(ex: &mut Extractor, root: Node) {
    let mut all = None;
    block(ex, root, Scope::TOP, &mut all);
    if let Some(all) = all {
        for s in &mut ex.symbols {
            let owner = s.parent.as_deref().unwrap_or(&s.name);
            let listed = all.names.contains(owner) && (s.parent.is_none() || is_public(&s.name));
            s.exported = listed || (all.open && s.exported);
        }
    }
    imports(ex, root);
}

/// What a module's `__all__` says.
#[derive(Default)]
struct All {
    names: HashSet<String>,
    /// Part of it is computed, so names it does not list may be public too.
    open: bool,
}

impl All {
    /// Collect the names in a literal; anything else marks the list as open.
    fn read(&mut self, ex: &Extractor, value: Node) {
        match value.kind() {
            "string" => {
                let name = ex.text(value).trim_matches(['"', '\'']);
                self.names.insert(name.to_string());
            }
            "list" | "tuple" | "parenthesized_expression" | "binary_operator" | "argument_list" => {
                for child in children(value) {
                    self.read(ex, child);
                }
            }
            "comment" => {}
            _ => self.open = true,
        }
    }
}

fn is_public(name: &str) -> bool {
    !name.starts_with('_') || name == "__init__" || name == "__call__"
}

fn block(ex: &mut Extractor, container: Node, scope: Scope, all: &mut Option<All>) {
    for node in children(container) {
        match node.kind() {
            "decorated_definition" => {
                if let Some(def) = node.child_by_field_name("definition") {
                    definition(ex, def, node, scope, all);
                }
            }
            "function_definition" | "class_definition" => definition(ex, node, node, scope, all),
            // Declarations are often guarded by version or import checks.
            "if_statement" | "try_statement" | "else_clause" | "elif_clause" | "except_clause"
            | "block" => block(ex, node, scope, all),
            "expression_statement" => {
                if let Some(assign) = child_of_kind(node, "assignment") {
                    assignment(ex, assign, scope, all);
                } else if scope.parent.is_none() {
                    extend_all(ex, node, all);
                }
            }
            _ => {}
        }
    }
}

fn definition(ex: &mut Extractor, node: Node, outer: Node, scope: Scope, all: &mut Option<All>) {
    let (Some(name), Some(body)) = (
        ex.field_text(node, "name"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let is_class = node.kind() == "class_definition";
    let kind = match (is_class, scope.parent) {
        (true, _) => "class",
        (false, Some(_)) => "method",
        (false, None) => "function",
    };
    let exported = is_public(name);
    let signature = ex.signature(node.start_byte(), body.start_byte());
    let doc = docstring(ex, body);
    ex.push(name, kind, scope, exported, signature, doc, lines(outer));
    if is_class {
        let inner = Scope {
            parent: Some(name),
            depth: scope.depth + 1,
            exported: scope.exported && exported,
        };
        block(ex, body, inner, all);
    }
}

fn assignment(ex: &mut Extractor, node: Node, scope: Scope, all: &mut Option<All>) {
    let Some(left) = node.child_by_field_name("left") else {
        return;
    };
    if left.kind() != "identifier" {
        return;
    }
    let name = ex.text(left);
    let right = node.child_by_field_name("right");
    if name == "__all__" && scope.parent.is_none() {
        let mut listed = All::default();
        if let Some(right) = right {
            listed.read(ex, right);
        }
        *all = Some(listed);
        return;
    }
    let end = match right {
        Some(r) if r.byte_range().len() > 60 => r.start_byte(),
        _ => node.end_byte(),
    };
    let kind = if scope.parent.is_some() {
        "property"
    } else {
        "variable"
    };
    let signature = ex.signature(node.start_byte(), end);
    ex.push(
        name,
        kind,
        scope,
        is_public(name),
        signature,
        None,
        lines(node),
    );
}

/// `__all__ += [...]`, `__all__.extend([...])`, and `__all__.append("x")`.
fn extend_all(ex: &Extractor, statement: Node, all: &mut Option<All>) {
    let value = if let Some(n) = child_of_kind(statement, "augmented_assignment") {
        let ours = ex.field_text(n, "left") == Some("__all__");
        n.child_by_field_name("right").filter(|_| ours)
    } else if let Some(n) = child_of_kind(statement, "call") {
        let ours = matches!(
            ex.field_text(n, "function"),
            Some("__all__.extend" | "__all__.append")
        );
        n.child_by_field_name("arguments").filter(|_| ours)
    } else {
        None
    };
    if let Some(value) = value {
        all.get_or_insert_default().read(ex, value);
    }
}

fn docstring(ex: &Extractor, body: Node) -> Option<String> {
    let first = children(body).into_iter().find(|n| n.kind() != "comment")?;
    let string = match first.kind() {
        "string" => first,
        "expression_statement" => child_of_kind(first, "string")?,
        _ => return None,
    };
    let text = ex.text(string).trim_start_matches(['r', 'R', 'u', 'U']);
    let lines: Vec<_> = text
        .trim_matches(['"', '\''])
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    Some(lines.join("\n"))
}

/// Emits dotted module paths; leading dots mark relative imports. For
/// `from a import b` both `a` and `a.b` are emitted since `b` may be a module.
fn imports(ex: &mut Extractor, root: Node) {
    let mut found = Vec::new();
    let target = |n: Node| {
        let n = n.child_by_field_name("name").unwrap_or(n);
        ex.text(n).to_string()
    };
    walk(root, |node| match node.kind() {
        "import_statement" => {
            found.extend(children(node).into_iter().map(target));
            false
        }
        "import_from_statement" => {
            if let Some(module) = node.child_by_field_name("module_name") {
                let base: String = ex.text(module).split_whitespace().collect();
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    let sep = if base.ends_with('.') { "" } else { "." };
                    found.push(format!("{base}{sep}{}", target(name)));
                }
                found.push(base);
            }
            false
        }
        _ => true,
    });
    for spec in found {
        ex.import(spec);
    }
}
