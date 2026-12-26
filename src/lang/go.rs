use tree_sitter::Node;

use super::ast::{Extractor, Scope, children, clean_comment, end_line, lines, start_line, walk};

pub fn extract(ex: &mut Extractor, root: Node) {
    for node in children(root) {
        match node.kind() {
            "function_declaration" => function(ex, node, None),
            "method_declaration" => {
                let receiver = ex.field_text(node, "receiver").and_then(receiver_type);
                function(ex, node, receiver);
            }
            "type_declaration" => specs(ex, node, "type"),
            "const_declaration" => specs(ex, node, "const"),
            "var_declaration" => specs(ex, node, "var"),
            _ => {}
        }
    }
    imports(ex, root);
}

fn is_exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// `(s *Server[T])` -> `Server`
fn receiver_type(receiver: &str) -> Option<&str> {
    receiver
        .trim_matches(['(', ')'])
        .split('[')
        .next()?
        .split([' ', '*'])
        .rfind(|s| !s.is_empty())
}

fn function(ex: &mut Extractor, node: Node, receiver: Option<&str>) {
    let Some(name) = ex.field_text(node, "name") else {
        return;
    };
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |b| b.start_byte());
    let scope = Scope {
        parent: receiver,
        ..Scope::TOP
    };
    let kind = if receiver.is_some() {
        "method"
    } else {
        "function"
    };
    let exported = is_exported(name) && receiver.is_none_or(is_exported);
    let signature = ex.signature(node.start_byte(), end);
    ex.push(
        name,
        kind,
        scope,
        exported,
        signature,
        doc(ex, node),
        lines(node),
    );
}

fn specs(ex: &mut Extractor, decl: Node, keyword: &str) {
    let mut specs = Vec::new();
    for child in children(decl) {
        match child.kind() {
            "type_spec" | "type_alias" | "const_spec" | "var_spec" => specs.push(child),
            "var_spec_list" => specs.extend(children(child)),
            _ => {}
        }
    }
    let single = specs.len() == 1;
    for spec in specs {
        // `var a, b = 1, 2` has several names; the commas share the field.
        let mut cursor = spec.walk();
        let names: Vec<&str> = spec
            .children_by_field_name("name", &mut cursor)
            .filter(|n| n.is_named())
            .map(|n| ex.text(n))
            .collect();
        let Some(&name) = names.first() else {
            continue;
        };
        let ty = spec.child_by_field_name("type");
        let (kind, signature) = match ty.map(|t| t.kind()) {
            Some("struct_type") if keyword == "type" => ("struct", format!("type {name} struct")),
            Some("interface_type") if keyword == "type" => {
                ("interface", format!("type {name} interface"))
            }
            _ => {
                let end = match spec.child_by_field_name("value") {
                    Some(v) if v.byte_range().len() > 60 => v.start_byte(),
                    _ => spec.end_byte(),
                };
                let text = ex.signature(spec.start_byte(), end);
                (keyword, format!("{keyword} {text}"))
            }
        };
        let docs = doc(ex, spec).or_else(|| single.then(|| doc(ex, decl)).flatten());
        let first = start_line(if single { decl } else { spec });
        let range = (first, end_line(if single { decl } else { spec }));
        for name in names {
            ex.push(
                name,
                kind,
                Scope::TOP,
                is_exported(name),
                signature.clone(),
                docs.clone(),
                range,
            );
        }
        if let ("interface", Some(ty)) = (kind, ty) {
            interface_methods(ex, ty, name);
        }
    }
}

fn interface_methods(ex: &mut Extractor, interface: Node, owner: &str) {
    let scope = Scope {
        parent: Some(owner),
        depth: 1,
        exported: is_exported(owner),
    };
    for m in children(interface) {
        if m.kind() != "method_elem" {
            continue;
        }
        if let Some(name) = ex.field_text(m, "name") {
            let signature = ex.signature(m.start_byte(), m.end_byte());
            let exported = is_exported(name);
            ex.push(
                name,
                "method",
                scope,
                exported,
                signature,
                doc(ex, m),
                lines(m),
            );
        }
    }
}

fn doc(ex: &Extractor, node: Node) -> Option<String> {
    let mut docs = Vec::new();
    let mut line = start_line(node);
    let mut prev = node.prev_named_sibling();
    while let Some(p) = prev {
        if p.kind() != "comment" || end_line(p) + 1 != line {
            break;
        }
        docs.push(clean_comment(ex.text(p)));
        line = start_line(p);
        prev = p.prev_named_sibling();
    }
    docs.reverse();
    (!docs.is_empty()).then(|| docs.join("\n"))
}

fn imports(ex: &mut Extractor, root: Node) {
    let mut found = Vec::new();
    walk(root, |node| {
        if node.kind() == "import_spec" {
            found.extend(ex.field_text(node, "path"));
        }
        matches!(
            node.kind(),
            "source_file" | "import_declaration" | "import_spec_list"
        )
    });
    for spec in found {
        ex.import(spec.trim_matches(['"', '`']));
    }
}
