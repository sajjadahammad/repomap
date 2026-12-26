use super::{Lang, Symbol, outline, refs};

fn exported(symbols: &[Symbol]) -> Vec<&str> {
    symbols
        .iter()
        .filter(|s| s.exported)
        .map(|s| s.signature.as_str())
        .collect()
}

#[test]
fn rust_symbols_and_imports() {
    let facts = Lang::Rust.analyze(
        r#"
mod child;
use crate::a::{b::C, self, d::*};
/// A server.
#[derive(Debug)]
pub struct Server<T> { port: T }
impl<T> Server<T> {
    /// Start it.
    pub fn start(&self, n: usize) -> Result<(), Error> { helper::go() }
    fn hidden(&self) {}
}
impl std::fmt::Display for Server<u8> { fn fmt(&self) {} }
pub trait Run { fn run(&self); }
fn private() {}
pub const MAX: usize = 3;
#[cfg(test)]
mod tests { use super::*; pub fn helper_in_tests() {} }
"#,
    );
    assert_eq!(
        exported(&facts.symbols),
        [
            "pub struct Server<T>",
            "impl<T> Server<T>",
            "pub fn start(&self, n: usize) -> Result<(), Error>",
            "impl std::fmt::Display for Server<u8>",
            "pub trait Run",
            "fn run(&self)",
            "pub const MAX: usize",
        ]
    );
    let server = facts.symbols.iter().find(|s| s.kind == "struct").unwrap();
    assert_eq!(server.doc.as_deref(), Some("A server."));
    assert_eq!((server.start_line, server.end_line), (5, 6));
    let start = facts.symbols.iter().find(|s| s.name == "start").unwrap();
    assert_eq!(start.qualified(), "Server.start");
    assert_eq!(
        facts.imports,
        [
            "crate::a",
            "crate::a::b::C",
            "crate::a::d",
            "helper::go",
            "mod:child"
        ]
    );
}

#[test]
fn typescript_symbols_and_imports() {
    let facts = Lang::TypeScript.analyze(
        r#"
import { a } from "./a";
export * from './b';
/** Adds. */
export const add = (x: number, y: number): number => { return x + y };
export default class Foo extends Bar {
  private secret(): void {}
  async load(id: string): Promise<User> { const m = await import("./lazy"); }
}
export interface User { id: string; greet(): void }
export type Id = string | number;
export enum Color { Red }
function local() {}
function later(z: Id) {}
export { later };
const cfg: Config = { a: 1 };
"#,
    );
    assert_eq!(
        exported(&facts.symbols),
        [
            "export const add = (x: number, y: number): number =>",
            "export default class Foo extends Bar",
            "async load(id: string): Promise<User>",
            "export interface User",
            "greet(): void",
            "export type Id = string | number",
            "export enum Color",
            "function later(z: Id)",
        ]
    );
    assert_eq!(facts.symbols[0].doc.as_deref(), Some("Adds."));
    assert_eq!(facts.imports, ["./a", "./b", "./lazy"]);
}

#[test]
fn javascript_commonjs() {
    let facts = Lang::JavaScript.analyze(
        "const x = require('./x');\nfunction a() {}\nfunction b() {}\nexports.c = function (q) {};\nmodule.exports = { a };\n",
    );
    assert_eq!(
        exported(&facts.symbols),
        ["function a()", "exports.c = function (q)"]
    );
    assert_eq!(facts.imports, ["./x"]);
}

#[test]
fn python_symbols_and_imports() {
    let facts = Lang::Python.analyze(
        r#"
import os.path as p
from .models import User, Group as G
from . import util
LIMIT = 10

@decorator
class Service(Base):
    """Does things."""
    def run(self, n: int = 1) -> str:
        pass
    def _hidden(self): pass

async def main() -> None: ...
"#,
    );
    assert_eq!(
        exported(&facts.symbols),
        [
            "LIMIT = 10",
            "class Service(Base)",
            "def run(self, n: int = 1) -> str",
            "async def main() -> None",
        ]
    );
    let service = facts.symbols.iter().find(|s| s.name == "Service").unwrap();
    assert_eq!(service.doc.as_deref(), Some("Does things."));
    assert_eq!(service.start_line, 7);
    assert_eq!(
        facts.imports,
        [
            ".",
            ".models",
            ".models.Group",
            ".models.User",
            ".util",
            "os.path"
        ]
    );
}

#[test]
fn python_dunder_all_controls_exports() {
    let facts = Lang::Python.analyze("__all__ = ['a']\ndef a(): pass\ndef b(): pass\n");
    assert_eq!(exported(&facts.symbols), ["def a()"]);
}

#[test]
fn go_symbols_and_imports() {
    let facts = Lang::Go.analyze(
        r#"package x
import (
  "fmt"
  u "example.com/app/util"
)
// Server serves.
type Server struct { Port int }
// Run runs.
func (s *Server) Run(n int) error { return nil }
func hidden() {}
const (
  MaxSize = 10
  minSize = 1
)
"#,
    );
    assert_eq!(
        exported(&facts.symbols),
        [
            "type Server struct",
            "func (s *Server) Run(n int) error",
            "const MaxSize = 10",
        ]
    );
    assert_eq!(facts.symbols[0].doc.as_deref(), Some("Server serves."));
    assert_eq!(facts.symbols[1].parent.as_deref(), Some("Server"));
    assert_eq!(facts.imports, ["example.com/app/util", "fmt"]);
}

#[test]
fn refs_skip_comments_and_strings() {
    let src = "import { foo } from './foo';\n// foo\nconst s = 'foo';\nconst t = `${foo}`;\nfoo();\nobj.foo(1);\nfunction foo() {}\n";
    let kinds: Vec<_> = refs::find(Lang::TypeScript, src, "foo")
        .into_iter()
        .map(|o| (o.line, o.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (1, "import"),
            (4, "reference"),
            (5, "call"),
            (6, "call"),
            (7, "definition"),
        ]
    );
}

#[test]
fn broken_syntax_and_deep_nesting_do_not_crash() {
    let facts = Lang::Rust.analyze("pub fn ok() {}\npub fn broken( {{{\n");
    assert!(facts.symbols.iter().any(|s| s.name == "ok"));
    let deep = format!("const x = {}1{};", "(".repeat(20_000), ")".repeat(20_000));
    Lang::TypeScript.analyze(&deep);
}

#[test]
fn outline_indents_members() {
    let facts = Lang::Python.analyze("class A:\n    def b(self): pass\n");
    assert_eq!(outline(&facts.symbols), "1 class A\n  2 def b(self)");
}

#[test]
fn javascript_inline_commonjs_exports() {
    let object = Lang::JavaScript.analyze(
        "function a() {}\nmodule.exports = {\n  load: function (id) {},\n  save() {},\n  Repo: class { find() {} },\n  b: a,\n  port: 3,\n};\n",
    );
    assert_eq!(
        exported(&object.symbols),
        [
            "function a()",
            "load: function (id)",
            "save()",
            "Repo: class",
            "find()"
        ]
    );
    let names = |src: &str| -> Vec<String> {
        let symbols = Lang::JavaScript.analyze(src).symbols;
        assert!(symbols.iter().all(|s| s.exported), "{src}");
        symbols.iter().map(|s| s.qualified()).collect()
    };
    assert_eq!(names("module.exports = function build() {}"), ["build"]);
    assert_eq!(names("module.exports = () => {}"), ["default"]);
    assert_eq!(
        names("exports = module.exports = class Repo { find() {} }"),
        ["Repo", "Repo.find"]
    );
    assert_eq!(
        names("export default class { run() {} }"),
        ["default", "default.run"]
    );
}

#[test]
fn refs_see_destructuring() {
    let src = "const { load } = require('./u');\nconst { load: x } = await import('./u');\nfunction f({ load }) { return load; }\nconst { load } = obj;\n";
    let kinds: Vec<_> = refs::find(Lang::JavaScript, src, "load")
        .into_iter()
        .map(|o| (o.line, o.kind))
        .collect();
    let want = [
        (1, "import"),
        (2, "import"),
        (3, "reference"),
        (3, "reference"),
        (4, "reference"),
    ];
    assert_eq!(kinds, want);
}

#[test]
fn python_computed_dunder_all() {
    let body = "def foo(): pass\ndef bar(): pass\ndef _baz(): pass\n";
    let public = |all: &str| -> Vec<String> {
        let symbols = Lang::Python.analyze(&format!("{all}\n{body}")).symbols;
        symbols
            .into_iter()
            .filter(|s| s.exported)
            .map(|s| s.name)
            .collect()
    };
    assert_eq!(public("__all__ = ['foo'] + x.__all__"), ["foo", "bar"]);
    assert_eq!(public("__all__ = list(names)"), ["foo", "bar"]);
    assert_eq!(public("__all__ = ['foo'] + ['_baz']"), ["foo", "_baz"]);
    assert_eq!(
        public("__all__ = ['foo']\n__all__ += ['bar']"),
        ["foo", "bar"]
    );
    assert_eq!(
        public("__all__ = ['foo']\n__all__.append('_baz')"),
        ["foo", "_baz"]
    );
    assert_eq!(public("__all__ = ()"), Vec::<String>::new());
}

#[test]
fn go_interface_methods_and_multiple_names() {
    let facts = Lang::Go.analyze(
        "package x\ntype Store interface {\n\t// Get gets.\n\tGet(id string) (int, error)\n\tclose()\n\tio.Reader\n}\nvar A, B = 1, 2\nconst c, D = 1, 2\n",
    );
    assert_eq!(
        exported(&facts.symbols),
        [
            "type Store interface",
            "Get(id string) (int, error)",
            "var A, B = 1, 2",
            "var A, B = 1, 2",
            "const c, D = 1, 2",
        ]
    );
    let get = facts.symbols.iter().find(|s| s.name == "Get").unwrap();
    assert_eq!(
        (get.qualified().as_str(), get.doc.as_deref()),
        ("Store.Get", Some("Get gets."))
    );
    assert!(
        facts.symbols.iter().any(|s| s.name == "B") && facts.symbols.iter().any(|s| s.name == "D")
    );
}
