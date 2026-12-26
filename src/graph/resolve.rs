//! Turns raw import specifiers into edges between workspace files.
//!
//! Resolution is purely lexical against the set of indexed paths, so it is
//! deterministic and does no I/O beyond reading project manifests. External
//! packages simply do not resolve.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::lang::Lang;
use crate::workspace::Workspace;
use crate::workspace::walker::FileEntry;

/// Path-alias rules from one `tsconfig.json`.
struct TsConfig {
    base: String,
    has_base_url: bool,
    /// (prefix, suffix, targets) around the `*`; exact aliases have no suffix.
    paths: Vec<(String, Option<String>, Vec<String>)>,
}

pub struct Resolver<'a> {
    files: HashSet<&'a str>,
    go_dirs: BTreeMap<&'a str, Vec<&'a str>>,
    /// Directory of each `Cargo.toml`.
    cargo_dirs: HashSet<String>,
    /// Library crate name -> source directory.
    crates: BTreeMap<String, String>,
    /// npm package name -> directory.
    packages: BTreeMap<String, String>,
    tsconfigs: BTreeMap<String, TsConfig>,
    /// (module path, directory), longest module path first.
    go_modules: Vec<(String, String)>,
}

impl<'a> Resolver<'a> {
    pub fn new(ws: &Workspace, paths: &'a [String], manifests: &[FileEntry]) -> Self {
        let mut r = Self {
            files: paths.iter().map(String::as_str).collect(),
            go_dirs: BTreeMap::new(),
            cargo_dirs: HashSet::new(),
            crates: BTreeMap::new(),
            packages: BTreeMap::new(),
            tsconfigs: BTreeMap::new(),
            go_modules: Vec::new(),
        };
        for p in paths {
            if p.ends_with(".go") && !p.ends_with("_test.go") {
                r.go_dirs.entry(split(p).0).or_default().push(p);
            }
        }
        for m in manifests {
            // An unreadable manifest only costs us some edges.
            if let Ok(text) = ws.read_text(&m.path) {
                r.add_manifest(&m.path, &text);
            }
        }
        r
    }

    fn add_manifest(&mut self, path: &str, text: &str) {
        let (dir, name) = split(path);
        let dir = dir.to_string();
        match name {
            "Cargo.toml" => {
                if let Ok(doc) = text.parse::<toml::Table>() {
                    let get = |table: &str| doc.get(table)?.get("name")?.as_str();
                    if let Some(name) = get("lib").or_else(|| get("package")) {
                        self.crates
                            .insert(name.replace('-', "_"), join(&dir, "src"));
                    }
                }
                self.cargo_dirs.insert(dir);
            }
            "package.json" => {
                let doc: Value = serde_json::from_str(text).unwrap_or_default();
                if let Some(name) = doc["name"].as_str() {
                    self.packages.insert(name.to_string(), dir);
                }
            }
            "tsconfig.json" => {
                let doc: Value = serde_json::from_str(&strip_jsonc(text)).unwrap_or_default();
                let options = &doc["compilerOptions"];
                let base_url = options["baseUrl"].as_str();
                let mut paths = Vec::new();
                for (pattern, targets) in options["paths"].as_object().into_iter().flatten() {
                    let targets = targets.as_array().into_iter().flatten();
                    let targets = targets
                        .filter_map(|t| t.as_str().map(String::from))
                        .collect();
                    let (prefix, suffix) = match pattern.split_once('*') {
                        Some((p, s)) => (p.to_string(), Some(s.to_string())),
                        None => (pattern.clone(), None),
                    };
                    paths.push((prefix, suffix, targets));
                }
                // TypeScript prefers the most specific pattern.
                paths.sort_by_key(|(p, s, _)| (s.is_some(), std::cmp::Reverse(p.len())));
                let config = TsConfig {
                    base: normalize(&join(&dir, base_url.unwrap_or("."))).unwrap_or_default(),
                    has_base_url: base_url.is_some(),
                    paths,
                };
                self.tsconfigs.insert(dir, config);
            }
            "go.mod" => {
                let module = text.lines().find_map(|l| {
                    let mut words = l.split("//").next()?.split_whitespace();
                    (words.next() == Some("module")).then(|| words.next())?
                });
                if let Some(module) = module {
                    self.go_modules
                        .push((module.trim_matches(['"', '`']).into(), dir));
                    self.go_modules
                        .sort_by_key(|(m, _)| std::cmp::Reverse(m.len()));
                }
            }
            _ => {}
        }
    }

    /// Workspace files that `spec`, imported from `file`, refers to.
    pub fn resolve(&self, file: &str, spec: &str) -> Vec<String> {
        let mut found = match Lang::from_path(file) {
            Some(Lang::Rust) => self.rust(file, spec).into_iter().collect(),
            Some(Lang::Python) => self.python(file, spec).into_iter().collect(),
            Some(Lang::Go) => self.go(spec),
            Some(_) => self.script(file, spec).into_iter().collect(),
            None => Vec::new(),
        };
        found.retain(|f| f != file);
        found
    }

    fn existing(&self, candidate: String) -> Option<String> {
        self.files.contains(candidate.as_str()).then_some(candidate)
    }

    // --- TypeScript / JavaScript -------------------------------------------

    fn script(&self, file: &str, spec: &str) -> Option<String> {
        let dir = split(file).0;
        if spec.starts_with('.') {
            return self.script_file(&normalize(&join(dir, spec))?);
        }
        if let Some(config) = ancestors(dir).find_map(|d| self.tsconfigs.get(d)) {
            for (prefix, suffix, targets) in &config.paths {
                let star = match suffix {
                    None if spec == prefix => "",
                    None => continue,
                    Some(s) => match spec.strip_prefix(prefix.as_str()) {
                        Some(rest) if rest.ends_with(s.as_str()) => &rest[..rest.len() - s.len()],
                        _ => continue,
                    },
                };
                let hit = targets.iter().find_map(|t| {
                    let path = join(&config.base, &t.replacen('*', star, 1));
                    self.script_file(&normalize(&path)?)
                });
                if hit.is_some() {
                    return hit;
                }
            }
            if config.has_base_url
                && let Some(hit) = self.script_file(&join(&config.base, spec))
            {
                return Some(hit);
            }
        }
        // Monorepo packages: `@scope/pkg/sub` or `pkg/sub`.
        let cut = if spec.starts_with('@') { 2 } else { 1 };
        let at = spec
            .match_indices('/')
            .nth(cut - 1)
            .map_or(spec.len(), |(i, _)| i);
        let package = self.packages.get(&spec[..at])?;
        let sub = spec[at..].trim_start_matches('/');
        self.script_file(&join(&join(package, "src"), sub))
            .or_else(|| self.script_file(&join(package, sub)))
    }

    fn script_file(&self, base: &str) -> Option<String> {
        const EXTS: &[&str] = &["ts", "tsx", "d.ts", "js", "jsx", "mts", "cts", "mjs", "cjs"];
        if let Some(hit) = self.existing(base.to_string()) {
            return Some(hit);
        }
        // ESM TypeScript imports `./x.js` while the source is `./x.ts`.
        if let Some((stem, ext @ ("js" | "jsx" | "mjs" | "cjs"))) = base.rsplit_once('.') {
            let ts = ext.replace("js", "ts");
            for candidate in [format!("{stem}.{ts}"), format!("{stem}.tsx")] {
                if let Some(hit) = self.existing(candidate) {
                    return Some(hit);
                }
            }
        }
        EXTS.iter()
            .find_map(|e| self.existing(format!("{base}.{e}")))
            .or_else(|| {
                EXTS.iter()
                    .find_map(|e| self.existing(join(base, &format!("index.{e}"))))
            })
    }

    // --- Rust ---------------------------------------------------------------

    fn rust(&self, file: &str, spec: &str) -> Option<String> {
        let (dir, name) = split(file);
        let own = rust_module_dir(file);
        if let Some(module) = spec.strip_prefix("mod:") {
            return self
                .rust_module(&own, module)
                // Crate roots outside src/ (bins, tests) keep modules beside them.
                .or_else(|| self.rust_module(dir, module));
        }
        let segments: Vec<&str> = spec.split("::").collect();
        match segments[0] {
            "crate" => {
                let root = ancestors(dir)
                    .find(|d| self.cargo_dirs.contains(*d))
                    .map(|d| join(d, "src"))
                    .filter(|src| dir == src || dir.starts_with(&format!("{src}/")))
                    .unwrap_or_else(|| dir.to_string());
                self.rust_path(&root, &segments[1..])
            }
            "self" => self.rust_path(&own, &segments[1..]),
            "super" => {
                let ups = segments.iter().take_while(|s| **s == "super").count();
                let mut base = own.as_str();
                for _ in 0..ups {
                    base = split(base).0;
                }
                self.rust_path(base, &segments[ups..])
            }
            first => {
                let local = if name == "mod.rs" || own == dir {
                    dir
                } else {
                    &own
                };
                if self.rust_module(local, first).is_some() {
                    return self.rust_path(local, &segments);
                }
                self.rust_path(self.crates.get(first)?, &segments[1..])
            }
        }
    }

    fn rust_module(&self, dir: &str, name: &str) -> Option<String> {
        self.existing(join(dir, &format!("{name}.rs")))
            .or_else(|| self.existing(join(dir, &format!("{name}/mod.rs"))))
    }

    /// Deepest module along `segments`, else the file defining `base` itself.
    fn rust_path(&self, base: &str, segments: &[&str]) -> Option<String> {
        (1..=segments.len())
            .rev()
            .find_map(|n| {
                self.rust_module(&join(base, &segments[..n - 1].join("/")), segments[n - 1])
            })
            .or_else(|| self.existing(join(base, "lib.rs")))
            .or_else(|| self.existing(join(base, "mod.rs")))
            .or_else(|| self.existing(format!("{base}.rs")))
            .or_else(|| self.existing(join(base, "main.rs")))
    }

    // --- Python -------------------------------------------------------------

    fn python(&self, file: &str, spec: &str) -> Option<String> {
        let dir = split(file).0;
        let module = |base: &str, dotted: &str| {
            let path = join(base, &dotted.replace('.', "/"));
            ["py", "pyi"]
                .iter()
                .find_map(|e| self.existing(format!("{path}.{e}")))
                .or_else(|| self.existing(join(&path, "__init__.py")))
        };
        let dots = spec.len() - spec.trim_start_matches('.').len();
        if dots > 0 {
            let mut base = dir;
            for _ in 1..dots {
                base = split(base).0;
            }
            return module(base, &spec[dots..]);
        }
        // Without knowing sys.path, try each ancestor, nearest first.
        ancestors(dir)
            .find_map(|d| module(d, spec))
            .or_else(|| module("src", spec))
    }

    // --- Go -----------------------------------------------------------------

    /// A Go import names a package, i.e. every file in a directory.
    fn go(&self, spec: &str) -> Vec<String> {
        for (module, dir) in &self.go_modules {
            let Some(rest) = spec.strip_prefix(module.as_str()) else {
                continue;
            };
            if rest.is_empty() || rest.starts_with('/') {
                let target = join(dir, rest.trim_start_matches('/'));
                let files = self.go_dirs.get(target.as_str());
                return files.into_iter().flatten().map(|f| f.to_string()).collect();
            }
        }
        Vec::new()
    }
}

/// Directory that holds the child modules of `file`.
fn rust_module_dir(file: &str) -> String {
    let (dir, name) = split(file);
    match name {
        "mod.rs" | "lib.rs" | "main.rs" => dir.to_string(),
        _ => join(dir, name.trim_end_matches(".rs")),
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn join(base: &str, rest: &str) -> String {
    match (base, rest) {
        ("", r) => r.to_string(),
        (b, "") => b.to_string(),
        (b, r) => format!("{b}/{r}"),
    }
}

/// `dir`, its parent, ..., and finally the root (`""`).
fn ancestors(dir: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(dir), |d| (!d.is_empty()).then(|| split(d).0))
}

/// Collapse `.` and `..`; `None` if the path leaves the workspace.
fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            p => out.push(p),
        }
    }
    Some(out.join("/"))
}

/// Drop comments and trailing commas, leaving string contents (such as the
/// `"@/*"` alias) alone.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            ('}' | ']', _) => {
                let kept = out.trim_end().trim_end_matches(',').len();
                out.truncate(kept);
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(files: &[&str], manifests: &[(&str, &str)], cases: &[(&str, &str, &str)]) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::open(dir.path(), 1 << 20).unwrap();
        let paths: Vec<String> = files.iter().map(|f| f.to_string()).collect();
        let mut r = Resolver::new(&ws, &paths, &[]);
        for (path, text) in manifests {
            r.add_manifest(path, text);
        }
        for (from, spec, want) in cases {
            assert_eq!(r.resolve(from, spec).join(","), *want, "{from} -> {spec}");
        }
    }

    #[test]
    fn typescript() {
        check(
            &[
                "src/app.ts",
                "src/util/index.ts",
                "src/db.ts",
                "packages/core/src/index.ts",
                "packages/core/src/x.ts",
            ],
            &[
                (
                    "tsconfig.json",
                    r#"{ // aliases
                    "compilerOptions": { "paths": { "@/*": ["./src/*"], }, /* x */ } }"#,
                ),
                ("packages/core/package.json", r#"{"name":"@acme/core"}"#),
            ],
            &[
                ("src/app.ts", "./util", "src/util/index.ts"),
                ("src/app.ts", "./db.js", "src/db.ts"),
                ("src/util/index.ts", "../db", "src/db.ts"),
                ("src/app.ts", "@/db", "src/db.ts"),
                ("src/app.ts", "@acme/core", "packages/core/src/index.ts"),
                ("src/app.ts", "@acme/core/x", "packages/core/src/x.ts"),
                ("src/app.ts", "react", ""),
                ("src/app.ts", "../../../etc", ""),
            ],
        );
    }

    #[test]
    fn rust() {
        check(
            &[
                "src/lib.rs",
                "src/main.rs",
                "src/a/mod.rs",
                "src/a/b.rs",
                "src/c.rs",
                "src/c/d.rs",
                "tests/it.rs",
            ],
            &[("Cargo.toml", "[package]\nname = \"my-app\"\n")],
            &[
                ("src/lib.rs", "mod:a", "src/a/mod.rs"),
                ("src/c.rs", "mod:d", "src/c/d.rs"),
                ("src/c.rs", "crate::a::b::Thing", "src/a/b.rs"),
                ("src/a/b.rs", "super::Other", "src/a/mod.rs"),
                ("src/c/d.rs", "super::super::a::X", "src/a/mod.rs"),
                ("src/a/mod.rs", "b::run", "src/a/b.rs"),
                ("src/main.rs", "my_app::c::d::X", "src/c/d.rs"),
                ("tests/it.rs", "my_app::Root", "src/lib.rs"),
                ("src/c.rs", "serde::Serialize", ""),
            ],
        );
    }

    #[test]
    fn python_and_go() {
        check(
            &[
                "app/__init__.py",
                "app/main.py",
                "app/models.py",
                "app/sub/x.py",
            ],
            &[],
            &[
                ("app/main.py", ".models", "app/models.py"),
                ("app/sub/x.py", "..models", "app/models.py"),
                ("app/sub/x.py", "app.models", "app/models.py"),
                ("app/main.py", "os", ""),
            ],
        );
        check(
            &["main.go", "util/a.go", "util/b.go", "util/b_test.go"],
            &[("go.mod", "// x\nmodule example.com/app // main\n")],
            &[
                ("main.go", "example.com/app/util", "util/a.go,util/b.go"),
                ("main.go", "example.com/apple", ""),
            ],
        );
    }
}
