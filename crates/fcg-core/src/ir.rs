use serde::{Deserialize, Serialize};

pub const SYM_FLAG_EXPORTED: u8 = 1 << 0;
pub const SYM_FLAG_IS_TEST: u8 = 1 << 1;
pub const SYM_FLAG_DEFAULT_EXPORT: u8 = 1 << 2;
pub const SYM_FLAG_TAURI_CMD: u8 = 1 << 3;
/// A PHP function declared in no namespace, so an unqualified call reaches it from any file.
pub const SYM_FLAG_PHP_GLOBAL: u8 = 1 << 4;
/// A JavaScript function listed in an object literal, so it is called as that object's method.
pub const SYM_FLAG_ON_OBJECT: u8 = 1 << 5;
/// A JavaScript function a script hangs on the global object.
pub const SYM_FLAG_SCRIPT_GLOBAL: u8 = 1 << 6;
/// A Swift `static` or `class` function, which `.name()` can call.
pub const SYM_FLAG_STATIC: u8 = 1 << 7;
/// The receiver of Swift's `.name()`, a member of the type expected there.
pub const IMPLICIT_MEMBER: &str = ".";

/// Receiver of `expect(x).toFoo()`, however many modifiers sit between. No name clashes.
pub const MATCHER_CALL: &str = "expect()";

/// C# marks carried in `RawCall::receiver` and `RawImport::namespace`. Keywords, so no name clashes.
pub const CSHARP_NEW: &str = "new";
pub const CSHARP_STATIC_USING: &str = "using static";
pub const CSHARP_GLOBAL_STATIC_USING: &str = "global using static";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Lang {
    TypeScript = 0,
    Tsx = 1,
    JavaScript = 2,
    Rust = 3,
    Svelte = 4,
    Vue = 5,
    Markdown = 6,
    Json = 7,
    Toml = 8,
    Yaml = 9,
    Text = 10,
    Python = 11,
    Go = 12,
    Java = 13,
    C = 14,
    Cpp = 15,
    CSharp = 16,
    Ruby = 17,
    Php = 18,
    Bash = 19,
    GenericCode = 20,
    Kotlin = 21,
    Swift = 22,
    Zig = 23,
    Html = 24,
    Css = 25,
    Scala = 26,
    Elixir = 27,
    Lua = 28,
    Haskell = 29,
    Blood = 30,
}

impl Lang {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::TypeScript,
            1 => Self::Tsx,
            2 => Self::JavaScript,
            3 => Self::Rust,
            4 => Self::Svelte,
            5 => Self::Vue,
            6 => Self::Markdown,
            7 => Self::Json,
            8 => Self::Toml,
            9 => Self::Yaml,
            10 => Self::Text,
            11 => Self::Python,
            12 => Self::Go,
            13 => Self::Java,
            14 => Self::C,
            15 => Self::Cpp,
            16 => Self::CSharp,
            17 => Self::Ruby,
            18 => Self::Php,
            19 => Self::Bash,
            20 => Self::GenericCode,
            21 => Self::Kotlin,
            22 => Self::Swift,
            23 => Self::Zig,
            24 => Self::Html,
            25 => Self::Css,
            26 => Self::Scala,
            27 => Self::Elixir,
            28 => Self::Lua,
            29 => Self::Haskell,
            30 => Self::Blood,
            _ => return None,
        })
    }

    pub fn from_rel_path(rel_path: &str) -> Self {
        let lower = rel_path.to_ascii_lowercase();
        if lower.ends_with(".tsx") {
            Self::Tsx
        } else if lower.ends_with(".ts") || lower.ends_with(".mts") || lower.ends_with(".cts") {
            Self::TypeScript
        } else if lower.ends_with(".js")
            || lower.ends_with(".jsx")
            || lower.ends_with(".mjs")
            || lower.ends_with(".cjs")
        {
            Self::JavaScript
        } else if lower.ends_with(".rs") {
            Self::Rust
        } else if lower.ends_with(".py") || lower.ends_with(".pyi") {
            Self::Python
        } else if lower.ends_with(".go") {
            Self::Go
        } else if lower.ends_with(".java") {
            Self::Java
        } else if lower.ends_with(".c") || lower.ends_with(".h") {
            Self::C
        } else if lower.ends_with(".cc")
            || lower.ends_with(".cpp")
            || lower.ends_with(".cxx")
            || lower.ends_with(".hpp")
            || lower.ends_with(".hh")
            || lower.ends_with(".hxx")
        {
            Self::Cpp
        } else if lower.ends_with(".cs") {
            Self::CSharp
        } else if lower.ends_with(".rb") || lower.ends_with(".rake") {
            Self::Ruby
        } else if lower.ends_with(".php") || lower.ends_with(".phtml") {
            Self::Php
        } else if lower.ends_with(".sh") || lower.ends_with(".bash") || lower.ends_with(".zsh") {
            Self::Bash
        } else if lower.ends_with(".kt") || lower.ends_with(".kts") {
            Self::Kotlin
        } else if lower.ends_with(".swift") {
            Self::Swift
        } else if lower.ends_with(".zig") {
            Self::Zig
        } else if lower.ends_with(".html") || lower.ends_with(".htm") {
            Self::Html
        } else if lower.ends_with(".css") {
            Self::Css
        } else if lower.ends_with(".scala") || lower.ends_with(".sc") {
            Self::Scala
        } else if lower.ends_with(".ex") || lower.ends_with(".exs") {
            Self::Elixir
        } else if lower.ends_with(".lua") {
            Self::Lua
        } else if lower.ends_with(".hs") {
            Self::Haskell
        } else if lower.ends_with(".blood") {
            Self::Blood
        } else if lower.ends_with(".svelte") {
            Self::Svelte
        } else if lower.ends_with(".vue") {
            Self::Vue
        } else if lower.ends_with(".md") || lower.ends_with(".mdx") {
            Self::Markdown
        } else if lower.ends_with(".json") || lower.ends_with(".jsonc") {
            Self::Json
        } else if lower.ends_with(".toml") {
            Self::Toml
        } else if lower.ends_with(".yml") || lower.ends_with(".yaml") {
            Self::Yaml
        } else if is_generic_code_ext(&lower) || is_generic_code_filename(&lower) {
            Self::GenericCode
        } else {
            Self::Text
        }
    }

    pub fn is_polyglot_ast(self) -> bool {
        matches!(
            self,
            Self::Python
                | Self::Go
                | Self::Java
                | Self::C
                | Self::Cpp
                | Self::CSharp
                | Self::Ruby
                | Self::Php
                | Self::Bash
                | Self::Kotlin
                | Self::Swift
                | Self::Zig
                | Self::Html
                | Self::Css
                | Self::Scala
                | Self::Elixir
                | Self::Lua
                | Self::Haskell
                | Self::Blood
        )
    }

    pub fn is_test_path(rel_path: &str) -> bool {
        let lower = rel_path.to_ascii_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        lower.contains("/test/")
            || lower.contains("/tests/")
            // A .NET test project's folder: `App.Tests/`, `IntegrationTests/`, never `Contests/`.
        || file_name.ends_with(".cs") && rel_path.split('/').rev().skip(1).any(|d| d.ends_with("Tests"))
        || lower.contains("/__tests__/")
            || lower.contains("/spec/")
            || lower.starts_with("test/")
            || lower.starts_with("tests/")
            || lower.starts_with("spec/")
            || file_name.starts_with("test_")
            || file_name.ends_with("_test.py")
            || file_name.ends_with("_test.go")
            || file_name.ends_with("_test.rb")
            || file_name.ends_with("_spec.rb")
            || file_name.ends_with("_test.c")
            || file_name.ends_with("_test.cc")
            || file_name.ends_with("_test.cpp")
            || file_name.ends_with("_test.cxx")
            || file_name.ends_with("test.java")
            || file_name.ends_with("tests.java")
            || file_name.ends_with("test.kt")
            || file_name.ends_with("tests.kt")
            || file_name.ends_with("test.swift")
            || file_name.ends_with("tests.swift")
            || file_name.ends_with("_test.zig")
            || file_name.ends_with("tests.zig")
            || file_name.ends_with("test.cs")
            || file_name.ends_with("tests.cs")
            // PHPUnit's `FooTest.php`, not a `Test.php` class or a `Contest.php`.
            || rel_path.ends_with("Test.php") && file_name != "test.php"
            || file_name.ends_with("_test.exs")
            || file_name.ends_with("spec.scala")
            || file_name.ends_with("suite.scala")
            || file_name.ends_with("_spec.lua")
            || file_name.ends_with("_test.lua")
            || file_name.ends_with("spec.hs")
            || file_name.ends_with("_test.blood")
            || file_name.ends_with("_tests.blood")
            || file_name.ends_with(".test.ts")
            || file_name.ends_with(".test.tsx")
            || file_name.ends_with(".test.js")
            || file_name.ends_with(".spec.ts")
            || file_name.ends_with(".spec.tsx")
            || file_name.ends_with(".spec.js")
    }
}

fn is_generic_code_ext(lower: &str) -> bool {
    const EXTS: &[&str] = &[
        ".dart", ".pl", ".pm", ".r", ".sql", ".prisma", ".sol", ".ml", ".mli", ".clj", ".cljs",
        ".cljc", ".ps1", ".jl", ".tf", ".hcl", ".proto", ".graphql", ".gql", ".nix", ".gleam",
        ".v", ".nim", ".cr", ".erl", ".hrl", ".m", ".mm", ".fs", ".fsi", ".fsx", ".groovy",
        ".gradle", ".elm", ".bzl", ".odin", ".mojo", ".cue", ".rego", ".cmake", ".mk",
    ];
    EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn is_generic_code_filename(lower: &str) -> bool {
    let name = lower.rsplit('/').next().unwrap_or(lower);
    matches!(
        name,
        "build" | "workspace" | "cmakelists.txt" | "makefile" | "gnumakefile"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum SymbolKind {
    File = 0,
    Function = 1,
    Method = 2,
    Class = 3,
    Struct = 4,
    Enum = 5,
    Trait = 6,
    Interface = 7,
    TypeAlias = 8,
    Const = 9,
    Module = 10,
    Heading = 11,
    ConfigKey = 12,
    Route = 13,
}

impl SymbolKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::File,
            1 => Self::Function,
            2 => Self::Method,
            3 => Self::Class,
            4 => Self::Struct,
            5 => Self::Enum,
            6 => Self::Trait,
            7 => Self::Interface,
            8 => Self::TypeAlias,
            9 => Self::Const,
            10 => Self::Module,
            11 => Self::Heading,
            12 => Self::ConfigKey,
            13 => Self::Route,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Function => "fn",
            Self::Method => "method",
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Interface => "iface",
            Self::TypeAlias => "type",
            Self::Const => "const",
            Self::Module => "mod",
            Self::Heading => "heading",
            Self::ConfigKey => "key",
            Self::Route => "route",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawSymbol {
    pub name: String,
    pub parent: Option<String>,
    pub kind: SymbolKind,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub flags: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawImport {
    pub specifier: String,
    /// Imported symbol names: `(local_name, exported_name)`. Empty for side-effect or namespace imports.
    pub names: Vec<(String, String)>,
    pub namespace: Option<String>,
    pub line: u32,
    pub is_type_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawReexport {
    pub specifier: String,
    /// `(exported_name, original_name)`; empty when `is_wildcard == true` (`export * from`).
    pub names: Vec<(String, String)>,
    pub is_wildcard: bool,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawCall {
    /// Index into `ParsedFile.symbols` for the enclosing symbol, or `None` for top-level.
    pub caller_sym_idx: Option<u32>,
    pub receiver: Option<String>,
    pub callee: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawTypeRef {
    pub source_sym_idx: Option<u32>,
    pub target_name: String,
    pub is_implements: bool,
    pub line: u32,
}

/// Path-independent per-file IR stored in shared CAS keyed by `blake3(file_bytes)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedFile {
    pub lang: Lang,
    pub line_count: u32,
    pub symbols: Vec<RawSymbol>,
    pub imports: Vec<RawImport>,
    pub reexports: Vec<RawReexport>,
    pub calls: Vec<RawCall>,
    pub type_refs: Vec<RawTypeRef>,
    /// `(class, field, type)`, for C/C++ where a method body may sit in another file.
    pub field_types: Vec<(String, String, String)>,
    pub kotlin: KotlinFacts,
    /// `(property, method)` of `delegate(proto, 'response').method('redirect')`.
    pub delegates: Vec<(String, String)>,
}

/// What linking Kotlin across files needs besides symbols and calls.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KotlinFacts {
    pub package: String,
    /// `(symbol, type, spelled)`: a function's last parameter. `spelled` marks a function type,
    /// where `type` is its receiver; otherwise it is a type name that may be an alias.
    pub last_params: Vec<(u32, String, bool)>,
    /// `(alias, receiver)` of each `typealias` of a function type.
    pub aliases: Vec<(String, String)>,
    /// `(line, callee, functions)`: who takes the lambdas around a bare call, innermost first.
    pub lambda_calls: Vec<(u32, String, Vec<String>)>,
}

impl ParsedFile {
    pub fn empty(lang: Lang, bytes: &[u8]) -> Self {
        let line_count =
            u32::try_from(memchr::memchr_iter(b'\n', bytes).count() + 1).unwrap_or(u32::MAX);
        Self {
            lang,
            line_count,
            symbols: Vec::new(),
            imports: Vec::new(),
            reexports: Vec::new(),
            calls: Vec::new(),
            type_refs: Vec::new(),
            field_types: Vec::new(),
            kotlin: KotlinFacts::default(),
            delegates: Vec::new(),
        }
    }
}

/// Collapses internal whitespace into single spaces and truncates to `max_chars` cleanly.
pub fn compact_signature(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.len() >= max_chars {
            break;
        }
    }
    out.trim_end().to_owned()
}
