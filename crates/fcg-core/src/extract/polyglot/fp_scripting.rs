use tree_sitter::Node;

use crate::ir::{SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

use super::super::shared::{unquote, AstCtx};
use super::PolyCtx;

impl<'a> PolyCtx<'a> {
    pub(super) fn walk_scala(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "class_definition" | "object_definition" | "trait_definition" | "enum_definition" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let kind = match node.kind() {
                        "object_definition" => SymbolKind::Module,
                        "trait_definition" => SymbolKind::Trait,
                        "enum_definition" => SymbolKind::Enum,
                        _ => SymbolKind::Class,
                    };
                    let head = self.sig_head(node);
                    let flags = inherited_flags | super::visibility_export_flag(&head, false);
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        flags,
                    );
                    if let Some(ext) = node.child_by_field_name("extend") {
                        self.record_scala_extends(ext, idx);
                    }
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "type_definition" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let head = self.sig_head(node);
                    let flags = inherited_flags | super::visibility_export_flag(&head, false);
                    self.push_symbol(
                        name,
                        parent_name.map(str::to_owned),
                        SymbolKind::TypeAlias,
                        node,
                        flags,
                    );
                    return;
                }
            }
            "function_definition" | "function_declaration" => {
                if self.walk_named_fn_with_params(
                    node,
                    parent_name,
                    inherited_flags,
                    false,
                    Self::collect_scala_param_types,
                ) {
                    return;
                }
            }
            "val_definition" => {
                if let (Some(p), Some(t)) = (
                    node.child_by_field_name("pattern"),
                    node.child_by_field_name("type"),
                ) {
                    self.record_var_type(self.text(p), self.text(t));
                }
            }
            "import_declaration" => {
                let raw = self.text(node).trim();
                let spec = raw
                    .strip_prefix("import ")
                    .unwrap_or(raw)
                    .trim_end_matches(';')
                    .trim();
                if !spec.is_empty() {
                    self.push_import(spec.to_owned(), Vec::new(), None, node);
                }
                return;
            }
            "export_clause" => {
                self.record_scala_export(node);
                return;
            }
            "call_expression" => {
                if let Some(func) = node.child_by_field_name("function") {
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    fn collect_scala_param_types(&mut self, fn_node: Node<'_>) {
        let Some(params) = fn_node.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = params.walk();
        for p in params.named_children(&mut cursor) {
            if let (Some(name), Some(ty)) =
                (p.child_by_field_name("name"), p.child_by_field_name("type"))
            {
                self.record_var_type(self.text(name), self.text(ty));
            }
        }
    }

    fn record_scala_export(&mut self, node: Node<'_>) {
        let raw = self.text(node).trim();
        let spec = raw
            .strip_prefix("export ")
            .unwrap_or(raw)
            .trim_end_matches(';')
            .trim();
        if spec.is_empty() {
            return;
        }
        let (base, is_wildcard, names) = parse_scala_export(spec);
        if !base.is_empty() && (is_wildcard || !names.is_empty()) {
            self.parsed.reexports.push(crate::ir::RawReexport {
                specifier: base,
                names,
                is_wildcard,
                line: Self::line_start(node),
            });
        }
    }

    fn record_scala_extends(&mut self, ext: Node<'_>, sym_idx: u32) {
        let mut cursor = ext.walk();
        for child in ext.named_children(&mut cursor) {
            if matches!(
                child.kind(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            ) {
                self.push_supertype(sym_idx, self.text(child), true, child);
            }
        }
    }

    pub(super) fn walk_elixir(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        if node.kind() == "call" {
            if let Some(target) = node.child_by_field_name("target") {
                let head = self.text(target).trim();
                match head {
                    "defmodule" | "defprotocol" | "defimpl" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let name = self.text(arg).trim().to_owned();
                            if !name.is_empty() {
                                let kind = match head {
                                    "defprotocol" => SymbolKind::Trait,
                                    _ => SymbolKind::Module,
                                };
                                let idx = self.push_symbol(
                                    name.clone(),
                                    parent_name.map(str::to_owned),
                                    kind,
                                    node,
                                    inherited_flags | SYM_FLAG_EXPORTED,
                                );
                                self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                                return;
                            }
                        }
                    }
                    "def" | "defp" | "defmacro" | "defmacrop" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let fn_name = elixir_def_name(arg, self.src);
                            if !fn_name.is_empty() {
                                let is_pub = matches!(head, "def" | "defmacro");
                                let is_test = fn_name.starts_with("test_");
                                let flags = inherited_flags
                                    | if is_pub { SYM_FLAG_EXPORTED } else { 0 }
                                    | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                                self.push_fn_and_walk(fn_name, parent_name, node, flags);
                                return;
                            }
                        }
                    }
                    "alias" | "import" | "use" | "require" => {
                        if let Some(arg) = first_elixir_arg(node) {
                            let spec = self.text(arg).trim();
                            if !spec.is_empty() {
                                self.push_import(spec.to_owned(), Vec::new(), None, node);
                            }
                        }
                        return;
                    }
                    _ => {
                        self.record_generic_call(target, enclosing_sym, Self::line_start(node));
                    }
                }
            }
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    pub(super) fn walk_lua(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "function_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let raw = self.text(name_node).trim();
                    let (owner, fn_name) = if let Some((p, m)) = raw.rsplit_once(':') {
                        (Some(p.trim()), m.trim())
                    } else if let Some((p, m)) = raw.rsplit_once('.') {
                        (Some(p.trim()), m.trim())
                    } else {
                        (parent_name, raw)
                    };
                    if !fn_name.is_empty() {
                        let is_local = self.text(node).trim_start().starts_with("local ");
                        let is_test = fn_name.starts_with("test_");
                        let flags = inherited_flags
                            | if is_local { 0 } else { SYM_FLAG_EXPORTED }
                            | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                        let kind = if owner.is_some() {
                            SymbolKind::Method
                        } else {
                            SymbolKind::Function
                        };
                        let idx = self.push_symbol(
                            fn_name.to_owned(),
                            owner.map(str::to_owned),
                            kind,
                            node,
                            flags,
                        );
                        self.walk_children(node, Some(idx), owner, flags);
                        return;
                    }
                }
            }
            "function_call" => {
                if let Some(func) = node.child_by_field_name("name") {
                    let callee = self.text(func).trim();
                    if callee == "require" {
                        if let Some(args) = node.child_by_field_name("arguments") {
                            let raw_arg = self
                                .text(args)
                                .trim()
                                .trim_matches(|c| c == '(' || c == ')');
                            let spec = unquote(raw_arg.trim());
                            if !spec.is_empty() {
                                self.push_import(spec.to_owned(), Vec::new(), None, node);
                            }
                        }
                    }
                    self.record_generic_call(func, enclosing_sym, Self::line_start(node));
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }

    pub(super) fn walk_haskell(
        &mut self,
        node: Node<'_>,
        enclosing_sym: Option<u32>,
        parent_name: Option<&str>,
        inherited_flags: u8,
    ) {
        match node.kind() {
            "header" => {
                if let Some(mod_node) = node.child_by_field_name("module") {
                    let name = self.text(mod_node).trim().to_owned();
                    if !name.is_empty() {
                        self.push_symbol(
                            name,
                            None,
                            SymbolKind::Module,
                            node,
                            inherited_flags | SYM_FLAG_EXPORTED,
                        );
                    }
                }
                return;
            }
            "import" => {
                let raw = self.text(node);
                let after = raw
                    .trim()
                    .strip_prefix("import")
                    .map(str::trim_start)
                    .unwrap_or("");
                let after = after
                    .strip_prefix("qualified")
                    .map(str::trim_start)
                    .unwrap_or(after);
                let spec = after
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !spec.is_empty() {
                    self.push_import(spec.to_owned(), Vec::new(), None, node);
                }
                return;
            }
            "data_type" | "newtype" | "type_synonym" | "class" => {
                let kind = match node.kind() {
                    "data_type" => SymbolKind::Enum,
                    "newtype" => SymbolKind::Struct,
                    "type_synonym" => SymbolKind::TypeAlias,
                    _ => SymbolKind::Trait,
                };
                if let Some(name) = self
                    .field_name_trimmed(node)
                    .or_else(|| first_haskell_name(node, self.src))
                {
                    let idx = self.push_symbol(
                        name.clone(),
                        parent_name.map(str::to_owned),
                        kind,
                        node,
                        inherited_flags | SYM_FLAG_EXPORTED,
                    );
                    self.walk_children(node, Some(idx), Some(&name), inherited_flags);
                    return;
                }
            }
            "function" => {
                if let Some(name) = self.field_name_trimmed(node) {
                    let is_test = name.starts_with("test") || name.starts_with("prop_");
                    let flags = inherited_flags
                        | SYM_FLAG_EXPORTED
                        | if is_test { SYM_FLAG_IS_TEST } else { 0 };
                    self.push_fn_and_walk(name, parent_name, node, flags);
                    return;
                }
            }
            _ => {}
        }
        self.walk_children(node, enclosing_sym, parent_name, inherited_flags);
    }
}

fn first_elixir_arg(call: Node<'_>) -> Option<Node<'_>> {
    let is_args = |c: &Node<'_>| c.kind() == "arguments";
    let arguments = call.named_children(&mut call.walk()).find(is_args);
    arguments?.named_child(0)
}

fn elixir_def_name(arg: Node<'_>, src: &[u8]) -> String {
    let name_node = if arg.kind() == "call" {
        arg.child_by_field_name("target").unwrap_or(arg)
    } else if arg.kind() == "binary_operator" {
        arg.named_child(0)
            .and_then(|l| {
                (l.kind() == "call")
                    .then(|| l.child_by_field_name("target"))
                    .flatten()
                    .or(Some(l))
            })
            .unwrap_or(arg)
    } else {
        arg
    };
    name_node.utf8_text(src).unwrap_or("").trim().to_owned()
}

fn first_haskell_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut cursor = node.walk();
    let name = node
        .named_children(&mut cursor)
        .filter(|c| matches!(c.kind(), "name" | "constructor" | "variable"))
        .find_map(|c| {
            c.utf8_text(src)
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    name
}

fn parse_scala_export(spec: &str) -> (String, bool, Vec<(String, String)>) {
    if let Some((prefix, rest)) = spec.split_once('{') {
        let (mut is_wildcard, mut names) = (false, Vec::new());
        for item in rest
            .split('}')
            .next()
            .unwrap_or(rest)
            .split(',')
            .map(str::trim)
        {
            if matches!(item, "*" | "_") {
                is_wildcard = true;
            } else if !item.is_empty() {
                let (o, l) = item
                    .split_once(" as ")
                    .map_or((item, item), |(o, a)| (o.trim(), a.trim()));
                if !o.is_empty() && !l.is_empty() {
                    names.push((l.to_owned(), o.to_owned()));
                }
            }
        }
        return (
            prefix.trim().trim_end_matches('.').to_owned(),
            is_wildcard,
            names,
        );
    }
    if let Some(base) = spec.strip_suffix(".*").or_else(|| spec.strip_suffix("._")) {
        return (base.trim().to_owned(), true, Vec::new());
    }
    let (orig_path, alias) = spec
        .split_once(" as ")
        .map_or((spec.trim(), None), |(o, a)| (o.trim(), Some(a.trim())));
    let Some((base, orig)) = orig_path.rsplit_once('.') else {
        return (String::new(), false, Vec::new());
    };
    let local = alias.filter(|a| !a.is_empty()).unwrap_or(orig.trim());
    let names = if orig.trim().is_empty() || local.is_empty() {
        Vec::new()
    } else {
        vec![(local.to_owned(), orig.trim().to_owned())]
    };
    (base.trim().to_owned(), false, names)
}

#[cfg(test)]
mod tests {
    use crate::extract::extract_file;
    use crate::ir::{Lang, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

    #[test]
    fn extracts_scala_ast_symbols_imports_and_calls() {
        let src = br#"
import scala.util.Try

trait Greeter {
  def greet(name: String): String
}

class HelloService extends Greeter {
  private def helper(x: String): String = x.trim
  def greet(name: String): String = helper(name)
}

object Main {
  def run(): Unit = println("hi")
}
"#;
        let pf = extract_file("src/HelloService.scala", src, true);
        assert_eq!(pf.lang, Lang::Scala);
        assert!(pf.imports.iter().any(|i| i.specifier == "scala.util.Try"));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "Greeter" && s.kind == SymbolKind::Trait));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "HelloService" && s.kind == SymbolKind::Class));
        assert!(pf.symbols.iter().any(|s| s.name == "greet"
            && s.parent.as_deref() == Some("HelloService")
            && (s.flags & SYM_FLAG_EXPORTED) != 0));
        assert!(pf.symbols.iter().any(|s| s.name == "helper"
            && s.parent.as_deref() == Some("HelloService")
            && (s.flags & SYM_FLAG_EXPORTED) == 0));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "Main" && s.kind == SymbolKind::Module));
        assert!(pf.calls.iter().any(|c| c.callee == "helper"));
    }

    #[test]
    fn extracts_elixir_ast_modules_defs_and_aliases() {
        let src = br#"
defmodule MyApp.Greeter do
  alias MyApp.Formatter

  def greet(name) do
    format_name(name)
  end

  defp format_name(name) do
    Formatter.clean(name)
  end

  def test_greet do
    greet("world")
  end
end
"#;
        let pf = extract_file("lib/my_app/greeter.ex", src, true);
        assert_eq!(pf.lang, Lang::Elixir);
        assert!(pf.imports.iter().any(|i| i.specifier == "MyApp.Formatter"));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "MyApp.Greeter" && s.kind == SymbolKind::Module));
        assert!(pf.symbols.iter().any(|s| s.name == "greet"
            && s.parent.as_deref() == Some("MyApp.Greeter")
            && (s.flags & SYM_FLAG_EXPORTED) != 0));
        assert!(pf.symbols.iter().any(|s| s.name == "format_name"
            && s.parent.as_deref() == Some("MyApp.Greeter")
            && (s.flags & SYM_FLAG_EXPORTED) == 0));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "test_greet" && (s.flags & SYM_FLAG_IS_TEST) != 0));
        assert!(pf.calls.iter().any(|c| c.callee == "format_name"));
    }

    #[test]
    fn extracts_lua_ast_functions_methods_and_require() {
        let src = br#"
local util = require("app.util")

local function helper(x)
  return x
end

function M.greet(name)
  return helper(name)
end

function M:run()
  return util.format("ok")
end
"#;
        let pf = extract_file("lua/app/main.lua", src, true);
        assert_eq!(pf.lang, Lang::Lua);
        assert!(pf.imports.iter().any(|i| i.specifier == "app.util"));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "helper" && (s.flags & SYM_FLAG_EXPORTED) == 0));
        assert!(pf.symbols.iter().any(|s| s.name == "greet"
            && s.parent.as_deref() == Some("M")
            && s.kind == SymbolKind::Method));
        assert!(pf.symbols.iter().any(|s| s.name == "run"
            && s.parent.as_deref() == Some("M")
            && s.kind == SymbolKind::Method));
        assert!(pf.calls.iter().any(|c| c.callee == "helper"));
    }

    #[test]
    fn extracts_haskell_ast_module_imports_types_and_functions() {
        let src = br#"
module Demo.Greet where

import qualified Data.Text as T

data Greeting = Hello | Hi

newtype UserId = UserId Int

type Name = String

greet :: Name -> String
greet n = "Hello " ++ n
"#;
        let pf = extract_file("src/Demo/Greet.hs", src, true);
        assert_eq!(pf.lang, Lang::Haskell);
        assert!(pf.imports.iter().any(|i| i.specifier == "Data.Text"));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "Demo.Greet" && s.kind == SymbolKind::Module));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "Greeting" && s.kind == SymbolKind::Enum));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "UserId" && s.kind == SymbolKind::Struct));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "Name" && s.kind == SymbolKind::TypeAlias));
        assert!(pf
            .symbols
            .iter()
            .any(|s| s.name == "greet" && s.kind == SymbolKind::Function));
    }
}
