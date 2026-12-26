//! TypeScript, TSX, and JavaScript (including CommonJS).

use std::collections::HashSet;

use tree_sitter::Node;

use super::ast::{Extractor, Scope, child_of_kind, children, clean_comment, lines, walk};

pub fn extract(ex: &mut Extractor, root: Node) {
    let mut late_exports = HashSet::new();
    for node in children(root) {
        statement(ex, node, node, Scope::TOP, false, &mut late_exports);
    }
    // `export { a }` and `module.exports = { a }` may precede or follow `a`.
    for symbol in &mut ex.symbols {
        let owner = symbol.parent.as_deref().unwrap_or(&symbol.name);
        if late_exports.contains(owner) && !is_private_member(&symbol.signature, &symbol.name) {
            symbol.exported = true;
        }
    }
    imports(ex, root);
}

/// `outer` is the node whose text and range represent the declaration, i.e.
/// the enclosing `export`/`declare` statement when there is one.
fn statement(
    ex: &mut Extractor,
    node: Node,
    outer: Node,
    scope: Scope,
    exported: bool,
    late: &mut HashSet<String>,
) {
    match node.kind() {
        "export_statement" => export(ex, node, scope, late),
        "ambient_declaration" => {
            for child in children(node) {
                statement(ex, child, outer, scope, exported, late);
            }
        }
        "function_declaration" | "generator_function_declaration" | "function_signature" => {
            declare(ex, node, outer, "function", scope, exported);
        }
        "class_declaration" | "abstract_class_declaration" => {
            declare(ex, node, outer, "class", scope, exported);
            members(ex, node, declared_name(ex, node), scope, exported);
        }
        "interface_declaration" => {
            declare(ex, node, outer, "interface", scope, exported);
            members(ex, node, declared_name(ex, node), scope, exported);
        }
        "type_alias_declaration" => declare(ex, node, outer, "type", scope, exported),
        "enum_declaration" => declare(ex, node, outer, "enum", scope, exported),
        "lexical_declaration" | "variable_declaration" => {
            for d in children(node) {
                if d.kind() == "variable_declarator" {
                    variable(ex, d, outer, scope, exported);
                }
            }
        }
        "internal_module" | "module" => {
            declare(ex, node, outer, "namespace", scope, exported);
            if let (Some(name), Some(body)) = (
                ex.field_text(node, "name"),
                node.child_by_field_name("body"),
            ) {
                let inner = Scope {
                    parent: Some(name),
                    depth: scope.depth + 1,
                    exported: scope.exported && exported,
                };
                for child in children(body) {
                    statement(ex, child, child, inner, false, late);
                }
            }
        }
        "expression_statement" => {
            for child in children(node) {
                match child.kind() {
                    // `namespace X {}` parses as an expression statement.
                    "internal_module" => statement(ex, child, outer, scope, exported, late),
                    "assignment_expression" => commonjs(ex, child, node, scope, late),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn export(ex: &mut Extractor, node: Node, scope: Scope, late: &mut HashSet<String>) {
    if let Some(decl) = node.child_by_field_name("declaration") {
        return statement(ex, decl, node, scope, true, late);
    }
    if let Some(clause) = child_of_kind(node, "export_clause") {
        if node.child_by_field_name("source").is_none() {
            for spec in children(clause) {
                late.extend(ex.field_text(spec, "name").map(str::to_string));
            }
        }
        return;
    }
    // `export default <expression>`
    if let Some(value) = node.child_by_field_name("value") {
        if value.kind() == "identifier" {
            late.insert(ex.text(value).to_string());
            return;
        }
        if value.kind() == "class" {
            return inline_export(ex, "default", value, node, scope);
        }
        let end = value
            .child_by_field_name("body")
            .map_or(value.end_byte(), |b| b.start_byte());
        let signature = ex.signature(node.start_byte(), end);
        let kind = if is_function(value) {
            "function"
        } else {
            "const"
        };
        ex.push(
            "default",
            kind,
            scope,
            true,
            signature,
            doc(ex, node),
            lines(node),
        );
    }
}

fn declare(ex: &mut Extractor, node: Node, outer: Node, kind: &str, scope: Scope, exported: bool) {
    let name = declared_name(ex, node);
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    let signature = ex.signature(after_decorators(outer, node), end);
    ex.push(
        name,
        kind,
        scope,
        exported,
        signature,
        doc(ex, outer),
        lines(outer),
    );
}

/// `export default class {}` has no name of its own.
fn declared_name<'s>(ex: &Extractor<'s>, node: Node) -> &'s str {
    ex.field_text(node, "name").unwrap_or("default")
}

/// Decorators can span many lines and are not part of the signature.
fn after_decorators(outer: Node, node: Node) -> usize {
    let last = |n: Node| {
        children(n)
            .into_iter()
            .filter(|c| c.kind() == "decorator")
            .map(|c| c.end_byte())
            .max()
    };
    last(node)
        .or_else(|| last(outer))
        .unwrap_or(outer.start_byte())
}

fn variable(ex: &mut Extractor, node: Node, outer: Node, scope: Scope, exported: bool) {
    let Some(name) = node.child_by_field_name("name") else {
        return;
    };
    if name.kind() != "identifier" {
        return; // destructuring introduces no declaration worth listing
    }
    let value = node.child_by_field_name("value");
    let function = value.filter(|v| is_function(*v));
    let typed = node.child_by_field_name("type").is_some();
    let end = match (function, value) {
        (Some(f), _) => f
            .child_by_field_name("body")
            .map_or(node.end_byte(), |b| b.start_byte()),
        (None, Some(v)) if typed || v.byte_range().len() > 60 => v.start_byte(),
        _ => node.end_byte(),
    };
    let keyword = outer_prefix(ex, outer, node);
    let signature = format!("{keyword}{}", ex.signature(node.start_byte(), end));
    let kind = if function.is_some() {
        "function"
    } else {
        "const"
    };
    let text = ex.text(name);
    ex.push(
        text,
        kind,
        scope,
        exported,
        signature,
        doc(ex, outer),
        lines(outer),
    );
}

/// `export const ` for any declarator, including later ones in `const a, b`.
fn outer_prefix(ex: &Extractor, outer: Node, declarator: Node) -> String {
    let start = outer.start_byte();
    let first = declarator
        .parent()
        .and_then(|p| child_of_kind(p, "variable_declarator"))
        .map_or(start, |d| d.start_byte());
    format!("{} ", ex.signature(start, first))
}

fn is_function(node: Node) -> bool {
    matches!(
        node.kind(),
        "arrow_function" | "function_expression" | "generator_function"
    )
}

fn members(ex: &mut Extractor, owner: Node, name: &str, scope: Scope, exported: bool) {
    let Some(body) = owner.child_by_field_name("body") else {
        return;
    };
    let inner = Scope {
        parent: Some(name),
        depth: scope.depth + 1,
        exported: scope.exported,
    };
    for m in children(body) {
        let value = m.child_by_field_name("value");
        let kind = match m.kind() {
            "method_definition" | "method_signature" | "abstract_method_signature" => "method",
            "public_field_definition" if value.is_some_and(is_function) => "method",
            "public_field_definition" => "property",
            _ => continue,
        };
        let Some(member) = ex.field_text(m, "name") else {
            continue;
        };
        let end = m
            .child_by_field_name("body")
            .or_else(|| value.and_then(|v| v.child_by_field_name("body")))
            .or(value)
            .map_or(m.end_byte(), |b| b.start_byte());
        let signature = ex.signature(after_decorators(m, m), end);
        let visible = exported && !is_private_member(&signature, member);
        ex.push(
            member,
            kind,
            inner,
            visible,
            signature,
            doc(ex, m),
            lines(m),
        );
    }
}

fn is_private_member(signature: &str, name: &str) -> bool {
    name.starts_with('#')
        || signature.starts_with("private ")
        || signature.starts_with("protected ")
}

/// `exports.x = ...`, `module.exports.x = ...`, and `module.exports = ...`.
fn commonjs(
    ex: &mut Extractor,
    assign: Node,
    stmt: Node,
    scope: Scope,
    late: &mut HashSet<String>,
) {
    let (Some(left), Some(right)) = (
        ex.field_text(assign, "left"),
        assign.child_by_field_name("right"),
    ) else {
        return;
    };
    if left == "exports" && right.kind() == "assignment_expression" {
        return commonjs(ex, right, stmt, scope, late); // exports = module.exports = ...
    }
    if left == "module.exports" {
        match right.kind() {
            _ if is_function(right) || right.kind() == "class" => {
                let name = ex.field_text(right, "name").unwrap_or("default");
                inline_export(ex, name, right, stmt, scope);
            }
            "identifier" => {
                late.insert(ex.text(right).to_string());
            }
            "object" => {
                for entry in children(right) {
                    match entry.kind() {
                        "shorthand_property_identifier" => {
                            late.insert(ex.text(entry).to_string());
                        }
                        "method_definition" => {
                            if let Some(name) = ex.field_text(entry, "name") {
                                inline_export(ex, name, entry, entry, scope);
                            }
                        }
                        "pair" => {
                            let Some(value) = entry.child_by_field_name("value") else {
                                continue;
                            };
                            let key = ex.field_text(entry, "key").unwrap_or("default");
                            if value.kind() == "identifier" {
                                late.insert(ex.text(value).to_string());
                            } else if is_function(value) || value.kind() == "class" {
                                let key = key.trim_matches(['"', '\'']);
                                inline_export(ex, key, value, entry, scope);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        return;
    }
    let Some(name) = left
        .strip_prefix("module.exports.")
        .or_else(|| left.strip_prefix("exports."))
        .filter(|n| !n.contains(['.', '[']))
    else {
        return;
    };
    if ex.text(right) == name {
        late.insert(name.to_string());
        return;
    }
    inline_export(ex, name, right, stmt, scope);
}

/// A value defined right where it is exported. `outer` is the statement or
/// object entry that stands for the declaration.
fn inline_export(ex: &mut Extractor, name: &str, value: Node, outer: Node, scope: Scope) {
    let end = value
        .child_by_field_name("body")
        .map_or(value.start_byte(), |b| b.start_byte());
    let kind = match value.kind() {
        "class" => "class",
        "method_definition" => "function",
        _ if is_function(value) => "function",
        _ => "const",
    };
    let signature = ex.signature(outer.start_byte(), end);
    ex.push(
        name,
        kind,
        scope,
        true,
        signature,
        doc(ex, outer),
        lines(outer),
    );
    if kind == "class" {
        members(ex, value, name, scope, true);
    }
}

fn doc(ex: &Extractor, node: Node) -> Option<String> {
    let prev = node.prev_named_sibling()?;
    let text = ex.text(prev);
    (prev.kind() == "comment" && text.starts_with("/**")).then(|| clean_comment(text))
}

fn imports(ex: &mut Extractor, root: Node) {
    let mut found = Vec::new();
    let unquote = |n: Node| ex.text(n).trim_matches(['"', '\'', '`']).to_string();
    walk(root, |node| {
        match node.kind() {
            "import_statement" | "export_statement" | "import_require_clause" => {
                found.extend(node.child_by_field_name("source").map(unquote));
            }
            "call_expression" => {
                let callee = ex.field_text(node, "function");
                if matches!(callee, Some("require" | "import"))
                    && let Some(args) = node.child_by_field_name("arguments")
                    && let Some(arg) = children(args).first()
                    && arg.kind() == "string"
                {
                    found.push(unquote(*arg));
                }
            }
            _ => {}
        }
        true
    });
    for spec in found {
        ex.import(spec);
    }
}
