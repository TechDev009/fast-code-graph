//! Extraction tests for Scala, Elixir, Lua, and Haskell (including delegations and aliases).

use fcg_core::extract::extract_file;
use fcg_core::ir::{Lang, SymbolKind, SYM_FLAG_EXPORTED, SYM_FLAG_IS_TEST};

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
  defdelegate forward(name), to: MyApp.Inner, as: run_forward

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
    assert!(pf.reexports.iter().any(|r| {
        r.specifier == "MyApp.Inner"
            && r.names == vec![("forward".to_owned(), "run_forward".to_owned())]
    }));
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
    assert!(pf
        .imports
        .iter()
        .any(|i| i.specifier == "app.util" && i.namespace.as_deref() == Some("util")));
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
    assert!(pf
        .imports
        .iter()
        .any(|i| i.specifier == "Data.Text" && i.namespace.as_deref() == Some("T")));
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
