use tree_sitter::Node;

use super::ast::{
    Extractor, Scope, child_of_kind, children, clean_comment, end_line, start_line, walk,
};

pub fn extract(ex: &mut Extractor, root: Node) {
    items(ex, root, Scope::TOP);
    imports(ex, root);
}

fn items(ex: &mut Extractor, container: Node, scope: Scope) {
    for node in children(container) {
        item(ex, node, scope);
    }
}

fn item(ex: &mut Extractor, node: Node, scope: Scope) {
    let kind = match node.kind() {
        "function_item" | "function_signature_item" => {
            if scope.parent.is_some() {
                "method"
            } else {
                "function"
            }
        }
        "struct_item" => "struct",
        "enum_item" => "enum",
        "union_item" => "union",
        "trait_item" => "trait",
        "type_item" | "associated_type" => "type",
        "const_item" => "const",
        "static_item" => "static",
        "mod_item" => "module",
        "macro_definition" => "macro",
        "impl_item" => return impl_block(ex, node, scope),
        _ => return,
    };
    let Some(name) = ex.field_text(node, "name") else {
        return;
    };
    let lead = leading(ex, node);
    let body = node.child_by_field_name("body");
    let exported = match kind {
        "macro" => lead.macro_export,
        // Trait members carry no modifier; they are as visible as the trait.
        _ if node
            .parent()
            .and_then(|p| p.parent())
            .is_some_and(|p| p.kind() == "trait_item") =>
        {
            true
        }
        _ => child_of_kind(node, "visibility_modifier").is_some(),
    };
    let signature = if kind == "macro" {
        format!("macro_rules! {name}")
    } else {
        let end = body
            .or_else(|| node.child_by_field_name("value"))
            .map_or(node.end_byte(), |b| b.start_byte());
        ex.signature(node.start_byte(), end)
    };
    let lines = (lead.start_line, end_line(node));
    ex.push(name, kind, scope, exported, signature, lead.doc, lines);

    if let (Some(body), "trait" | "module") = (body, kind) {
        let inner = Scope {
            parent: (kind == "trait").then_some(name),
            depth: scope.depth + 1,
            exported: scope.exported && exported,
        };
        items(ex, body, inner);
    }
}

fn impl_block(ex: &mut Extractor, node: Node, scope: Scope) {
    let (Some(ty), Some(body)) = (
        ex.field_text(node, "type"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let name = ty.split('<').next().unwrap_or(ty).trim();
    let is_trait_impl = node.child_by_field_name("trait").is_some();
    let has_public = children(body)
        .iter()
        .any(|c| child_of_kind(*c, "visibility_modifier").is_some());
    let signature = ex.signature(node.start_byte(), body.start_byte());
    let lines = (start_line(node), end_line(node));
    let shown = is_trait_impl || has_public;
    ex.push(name, "impl", scope, shown, signature, None, lines);
    let inner = Scope {
        parent: Some(name),
        depth: scope.depth + 1,
        // Trait-impl methods repeat the trait's own signatures.
        exported: scope.exported && !is_trait_impl,
    };
    items(ex, body, inner);
}

struct Leading {
    doc: Option<String>,
    start_line: u32,
    macro_export: bool,
}

/// Collect the attributes and doc comments directly above an item.
fn leading(ex: &Extractor, node: Node) -> Leading {
    let mut docs = Vec::new();
    let mut out = Leading {
        doc: None,
        start_line: start_line(node),
        macro_export: false,
    };
    let mut prev = node.prev_named_sibling();
    while let Some(p) = prev {
        let text = ex.text(p);
        match p.kind() {
            "attribute_item" => {
                out.start_line = start_line(p);
                out.macro_export |= text.contains("macro_export");
            }
            "line_comment" if text.starts_with("///") => docs.push(clean_comment(text)),
            "block_comment" if text.starts_with("/**") => docs.push(clean_comment(text)),
            _ => break,
        }
        prev = p.prev_named_sibling();
    }
    if !docs.is_empty() {
        docs.reverse();
        out.doc = Some(docs.join("\n"));
    }
    out
}

/// Emits `mod:<name>` for out-of-line modules and `a::b::c` for paths.
fn imports(ex: &mut Extractor, root: Node) {
    let mut found = Vec::new();
    walk(root, |node| match node.kind() {
        "use_declaration" => {
            if let Some(arg) = node.child_by_field_name("argument") {
                let mut paths = Vec::new();
                use_tree(ex, arg, "", &mut paths);
                let depth = inline_module_depth(node);
                found.extend(paths.iter().filter_map(|p| normalize(p, depth)));
            }
            false
        }
        "mod_item" => {
            if node.child_by_field_name("body").is_none()
                && let Some(name) = ex.field_text(node, "name")
            {
                found.push(format!("mod:{name}"));
            }
            true
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            let path = ex.text(node).split('<').next().unwrap_or("");
            let path = path.trim_end_matches("::");
            let first = path.split("::").next().unwrap_or("");
            let is_module = first.starts_with(|c: char| c.is_ascii_lowercase());
            if is_module && !matches!(first, "std" | "core" | "alloc") {
                found.extend(normalize(path, inline_module_depth(node)));
            }
            false
        }
        _ => true,
    });
    for spec in found {
        ex.import(spec);
    }
}

fn use_tree(ex: &Extractor, node: Node, prefix: &str, out: &mut Vec<String>) {
    let join = |tail: &str| match prefix {
        "" => tail.to_string(),
        _ => format!("{prefix}::{tail}"),
    };
    match node.kind() {
        "use_list" => {
            for child in children(node) {
                use_tree(ex, child, prefix, out);
            }
        }
        "scoped_use_list" => {
            let path = ex.field_text(node, "path").map(join);
            if let Some(list) = node.child_by_field_name("list") {
                use_tree(ex, list, path.as_deref().unwrap_or(prefix), out);
            }
        }
        "use_as_clause" => {
            if let Some(path) = ex.field_text(node, "path") {
                out.push(join(path));
            }
        }
        "use_wildcard" => {
            let inner = ex.text(node).trim_end_matches('*').trim_end_matches("::");
            out.push(if inner.is_empty() {
                prefix.into()
            } else {
                join(inner)
            });
        }
        "self" => out.push(prefix.to_string()),
        "identifier" | "scoped_identifier" | "crate" | "super" => out.push(join(ex.text(node))),
        _ => {}
    }
}

fn inline_module_depth(node: Node) -> usize {
    let mut depth = 0;
    let mut current = node.parent();
    while let Some(n) = current {
        depth += usize::from(n.kind() == "mod_item");
        current = n.parent();
    }
    depth
}

/// Rewrite a path seen inside `depth` inline modules as if it appeared at file
/// level. Returns `None` when it refers back into the same file.
fn normalize(path: &str, depth: usize) -> Option<String> {
    let path: String = path.split_whitespace().collect();
    let segments: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
    let supers = segments.iter().take_while(|s| **s == "super").count();
    if depth > 0 && (supers > 0 || segments.first() == Some(&"self")) {
        if supers <= depth {
            return None;
        }
        return Some(segments[depth..].join("::"));
    }
    (!segments.is_empty()).then(|| segments.join("::"))
}
