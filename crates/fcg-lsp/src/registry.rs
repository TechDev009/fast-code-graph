use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Supported languages for built-in LSP server discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LspLanguage {
    TypeScript,
    JavaScript,
    Rust,
    Python,
    Go,
    C,
    Cpp,
    ObjectiveC,
    ObjectiveCpp,
    Java,
    Swift,
    Ruby,
    Zig,
    CSharp,
    FSharp,
    Kotlin,
    Php,
    Html,
    Css,
    Bash,
    Dart,
    Elixir,
    Scala,
    Lua,
    Haskell,
    OCaml,
    Clojure,
    Elm,
    Nix,
    Gleam,
    Erlang,
    Perl,
    Svelte,
    Vue,
    Terraform,
    Solidity,
}

impl LspLanguage {
    /// All built-in languages supported by the registry.
    /// Languages that share an existing server group (`clangd` or `typescript-language-server`).
    pub const GROUP_ALIASES: &'static [Self] = &[
        Self::JavaScript,
        Self::C,
        Self::ObjectiveC,
        Self::ObjectiveCpp,
    ];

    /// Iterator over every built-in language without duplicating the server group list.
    pub fn iter_all() -> impl Iterator<Item = Self> {
        Self::ALL_SERVER_GROUPS
            .iter()
            .chain(Self::GROUP_ALIASES.iter())
            .copied()
    }

    /// Distinct language server groups (TS/JS share one server; C/C++/Obj-C/Obj-C++ share `clangd`).
    pub const ALL_SERVER_GROUPS: &'static [Self] = &[
        Self::TypeScript,
        Self::Rust,
        Self::Python,
        Self::Go,
        Self::Cpp,
        Self::Java,
        Self::Swift,
        Self::Ruby,
        Self::Zig,
        Self::CSharp,
        Self::FSharp,
        Self::Kotlin,
        Self::Php,
        Self::Html,
        Self::Css,
        Self::Bash,
        Self::Dart,
        Self::Elixir,
        Self::Scala,
        Self::Lua,
        Self::Haskell,
        Self::OCaml,
        Self::Clojure,
        Self::Elm,
        Self::Nix,
        Self::Gleam,
        Self::Erlang,
        Self::Perl,
        Self::Svelte,
        Self::Vue,
        Self::Terraform,
        Self::Solidity,
    ];

    /// Detects the LSP language from a file extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match ext.to_ascii_lowercase().as_str() {
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            "m" => Some(Self::ObjectiveC),
            "mm" => Some(Self::ObjectiveCpp),
            "java" => Some(Self::Java),
            "swift" => Some(Self::Swift),
            "rb" | "rake" | "gemspec" => Some(Self::Ruby),
            "zig" | "zon" => Some(Self::Zig),
            "cs" => Some(Self::CSharp),
            "fs" | "fsi" | "fsx" => Some(Self::FSharp),
            "kt" | "kts" => Some(Self::Kotlin),
            "php" | "phtml" => Some(Self::Php),
            "html" | "htm" => Some(Self::Html),
            "css" | "scss" | "less" => Some(Self::Css),
            "sh" | "bash" | "zsh" => Some(Self::Bash),
            "dart" => Some(Self::Dart),
            "ex" | "exs" => Some(Self::Elixir),
            "scala" | "sc" => Some(Self::Scala),
            "lua" => Some(Self::Lua),
            "hs" => Some(Self::Haskell),
            "ml" | "mli" => Some(Self::OCaml),
            "clj" | "cljs" | "cljc" => Some(Self::Clojure),
            "elm" => Some(Self::Elm),
            "nix" => Some(Self::Nix),
            "gleam" => Some(Self::Gleam),
            "erl" | "hrl" => Some(Self::Erlang),
            "pl" | "pm" => Some(Self::Perl),
            "svelte" => Some(Self::Svelte),
            "vue" => Some(Self::Vue),
            "tf" | "hcl" => Some(Self::Terraform),
            "sol" => Some(Self::Solidity),
            _ => None,
        }
    }

    /// Parses a language name (e.g. from CLI or RPC arguments).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ts" | "tsx" | "typescript" => Some(Self::TypeScript),
            "js" | "jsx" | "javascript" => Some(Self::JavaScript),
            "rs" | "rust" => Some(Self::Rust),
            "py" | "python" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            "c" => Some(Self::C),
            "cpp" | "c++" | "cxx" => Some(Self::Cpp),
            "objc" | "objective-c" | "objectivec" => Some(Self::ObjectiveC),
            "objcpp" | "objective-c++" | "objective-cpp" | "objectivecpp" => {
                Some(Self::ObjectiveCpp)
            }
            "java" => Some(Self::Java),
            "swift" => Some(Self::Swift),
            "rb" | "ruby" => Some(Self::Ruby),
            "zig" => Some(Self::Zig),
            "cs" | "c#" | "csharp" => Some(Self::CSharp),
            "fs" | "f#" | "fsharp" => Some(Self::FSharp),
            "kt" | "kts" | "kotlin" => Some(Self::Kotlin),
            "php" => Some(Self::Php),
            "html" | "htm" => Some(Self::Html),
            "css" | "scss" | "less" => Some(Self::Css),
            "sh" | "bash" | "zsh" | "shell" => Some(Self::Bash),
            "dart" => Some(Self::Dart),
            "ex" | "elixir" => Some(Self::Elixir),
            "scala" => Some(Self::Scala),
            "lua" => Some(Self::Lua),
            "hs" | "haskell" => Some(Self::Haskell),
            "ml" | "ocaml" => Some(Self::OCaml),
            "clj" | "clojure" => Some(Self::Clojure),
            "elm" => Some(Self::Elm),
            "nix" => Some(Self::Nix),
            "gleam" => Some(Self::Gleam),
            "erl" | "erlang" => Some(Self::Erlang),
            "pl" | "perl" => Some(Self::Perl),
            "svelte" => Some(Self::Svelte),
            "vue" => Some(Self::Vue),
            "tf" | "hcl" | "terraform" => Some(Self::Terraform),
            "sol" | "solidity" => Some(Self::Solidity),
            _ => None,
        }
    }

    /// Canonical short name for display and serialization.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::ObjectiveC => "objective-c",
            Self::ObjectiveCpp => "objective-cpp",
            Self::Java => "java",
            Self::Swift => "swift",
            Self::Ruby => "ruby",
            Self::Zig => "zig",
            Self::CSharp => "csharp",
            Self::FSharp => "fsharp",
            Self::Kotlin => "kotlin",
            Self::Php => "php",
            Self::Html => "html",
            Self::Css => "css",
            Self::Bash => "bash",
            Self::Dart => "dart",
            Self::Elixir => "elixir",
            Self::Scala => "scala",
            Self::Lua => "lua",
            Self::Haskell => "haskell",
            Self::OCaml => "ocaml",
            Self::Clojure => "clojure",
            Self::Elm => "elm",
            Self::Nix => "nix",
            Self::Gleam => "gleam",
            Self::Erlang => "erlang",
            Self::Perl => "perl",
            Self::Svelte => "svelte",
            Self::Vue => "vue",
            Self::Terraform => "terraform",
            Self::Solidity => "solidity",
        }
    }

    /// LSP `TextDocumentItem.languageId` for a specific file path.
    pub fn lsp_language_id(self, path: &Path) -> &'static str {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match (self, ext.as_str()) {
            (Self::TypeScript, "tsx") => "typescriptreact",
            (Self::TypeScript, _) => "typescript",
            (Self::JavaScript, "jsx") => "javascriptreact",
            (Self::JavaScript, _) => "javascript",
            (Self::Rust, _) => "rust",
            (Self::Python, _) => "python",
            (Self::Go, _) => "go",
            (Self::C, _) => "c",
            (Self::Cpp, _) => "cpp",
            (Self::ObjectiveC, _) => "objective-c",
            (Self::ObjectiveCpp, _) => "objective-cpp",
            (Self::Java, _) => "java",
            (Self::Swift, _) => "swift",
            (Self::Ruby, _) => "ruby",
            (Self::Zig, _) => "zig",
            (Self::CSharp, _) => "csharp",
            (Self::FSharp, _) => "fsharp",
            (Self::Kotlin, _) => "kotlin",
            (Self::Php, _) => "php",
            (Self::Html, _) => "html",
            (Self::Css, "scss") => "scss",
            (Self::Css, "less") => "less",
            (Self::Css, _) => "css",
            (Self::Bash, _) => "shellscript",
            (Self::Dart, _) => "dart",
            (Self::Elixir, _) => "elixir",
            (Self::Scala, _) => "scala",
            (Self::Lua, _) => "lua",
            (Self::Haskell, _) => "haskell",
            (Self::OCaml, _) => "ocaml",
            (Self::Clojure, _) => "clojure",
            (Self::Elm, _) => "elm",
            (Self::Nix, _) => "nix",
            (Self::Gleam, _) => "gleam",
            (Self::Erlang, _) => "erlang",
            (Self::Perl, _) => "perl",
            (Self::Svelte, _) => "svelte",
            (Self::Vue, _) => "vue",
            (Self::Terraform, _) => "terraform",
            (Self::Solidity, _) => "solidity",
        }
    }

    /// Server pool group key so TypeScript/JavaScript share `typescript-language-server`
    /// and C/C++ share `clangd`.
    pub fn server_group(self) -> Self {
        match self {
            Self::JavaScript => Self::TypeScript,
            Self::C | Self::ObjectiveC | Self::ObjectiveCpp => Self::Cpp,
            other => other,
        }
    }

    /// Trusted environment variable name to override the resolved server executable.
    pub fn env_override_key(self) -> &'static str {
        match self.server_group() {
            Self::TypeScript | Self::JavaScript => "FCG_LSP_TS_BIN",
            Self::Rust => "FCG_LSP_RUST_BIN",
            Self::Python => "FCG_LSP_PYTHON_BIN",
            Self::Go => "FCG_LSP_GO_BIN",
            Self::C | Self::Cpp | Self::ObjectiveC | Self::ObjectiveCpp => "FCG_LSP_CPP_BIN",
            Self::Java => "FCG_LSP_JAVA_BIN",
            Self::Swift => "FCG_LSP_SWIFT_BIN",
            Self::Ruby => "FCG_LSP_RUBY_BIN",
            Self::Zig => "FCG_LSP_ZIG_BIN",
            Self::CSharp => "FCG_LSP_CSHARP_BIN",
            Self::FSharp => "FCG_LSP_FSHARP_BIN",
            Self::Kotlin => "FCG_LSP_KOTLIN_BIN",
            Self::Php => "FCG_LSP_PHP_BIN",
            Self::Html => "FCG_LSP_HTML_BIN",
            Self::Css => "FCG_LSP_CSS_BIN",
            Self::Bash => "FCG_LSP_BASH_BIN",
            Self::Dart => "FCG_LSP_DART_BIN",
            Self::Elixir => "FCG_LSP_ELIXIR_BIN",
            Self::Scala => "FCG_LSP_SCALA_BIN",
            Self::Lua => "FCG_LSP_LUA_BIN",
            Self::Haskell => "FCG_LSP_HASKELL_BIN",
            Self::OCaml => "FCG_LSP_OCAML_BIN",
            Self::Clojure => "FCG_LSP_CLOJURE_BIN",
            Self::Elm => "FCG_LSP_ELM_BIN",
            Self::Nix => "FCG_LSP_NIX_BIN",
            Self::Gleam => "FCG_LSP_GLEAM_BIN",
            Self::Erlang => "FCG_LSP_ERLANG_BIN",
            Self::Perl => "FCG_LSP_PERL_BIN",
            Self::Svelte => "FCG_LSP_SVELTE_BIN",
            Self::Vue => "FCG_LSP_VUE_BIN",
            Self::Terraform => "FCG_LSP_TERRAFORM_BIN",
            Self::Solidity => "FCG_LSP_SOLIDITY_BIN",
        }
    }
}

/// Static specification of a trusted language server binary.
#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub language: LspLanguage,
    pub server_name: String,
    pub candidates: Vec<String>,
    pub args: Vec<String>,
    pub env_allowlist: Vec<String>,
    pub root_markers: Vec<String>,
    pub install_hint: String,
}

/// Base non-secret environment variables forwarded to all LSP subprocesses.
#[cfg(unix)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "HOME", "USER", "LANG", "LC_ALL", "TMPDIR"];

#[cfg(windows)]
pub const BASE_SAFE_ENV: &[&str] = &["PATH", "USERPROFILE", "SystemRoot", "TEMP", "TMP"];

/// Returns the built-in trusted server specification for a language.
pub fn builtin_spec(lang: LspLanguage) -> ServerSpec {
    match lang.server_group() {
        LspLanguage::TypeScript | LspLanguage::JavaScript => ServerSpec {
            language: LspLanguage::TypeScript,
            server_name: "typescript-language-server".into(),
            candidates: vec!["typescript-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into(), "BUN_INSTALL".into()],
            root_markers: vec![
                "tsconfig.json".into(),
                "jsconfig.json".into(),
                "package.json".into(),
            ],
            install_hint: "npm i -g typescript-language-server typescript".into(),
        },
        LspLanguage::Rust => ServerSpec {
            language: LspLanguage::Rust,
            server_name: "rust-analyzer".into(),
            candidates: vec!["rust-analyzer".into()],
            args: Vec::new(),
            env_allowlist: vec![
                "CARGO_HOME".into(),
                "RUSTUP_HOME".into(),
                "RUSTUP_TOOLCHAIN".into(),
                "CARGO_TARGET_DIR".into(),
            ],
            root_markers: vec!["Cargo.toml".into(), "rust-project.json".into()],
            install_hint: "rustup component add rust-analyzer".into(),
        },
        LspLanguage::Python => ServerSpec {
            language: LspLanguage::Python,
            server_name: "pyright-langserver".into(),
            candidates: vec![
                "basedpyright-langserver".into(),
                "pyright-langserver".into(),
            ],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["VIRTUAL_ENV".into(), "CONDA_PREFIX".into()],
            root_markers: vec![
                "pyproject.toml".into(),
                "pyrightconfig.json".into(),
                "setup.py".into(),
            ],
            install_hint: "npm i -g pyright".into(),
        },
        LspLanguage::Go => ServerSpec {
            language: LspLanguage::Go,
            server_name: "gopls".into(),
            candidates: vec!["gopls".into()],
            args: vec!["serve".into()],
            env_allowlist: vec![
                "GOPATH".into(),
                "GOROOT".into(),
                "GOMODCACHE".into(),
                "GOCACHE".into(),
            ],
            root_markers: vec!["go.work".into(), "go.mod".into()],
            install_hint: "go install golang.org/x/tools/gopls@latest".into(),
        },
        LspLanguage::C | LspLanguage::Cpp | LspLanguage::ObjectiveC | LspLanguage::ObjectiveCpp => {
            ServerSpec {
                language: LspLanguage::Cpp,
                server_name: "clangd".into(),
                candidates: vec!["clangd".into()],
                args: vec!["--background-index".into()],
                env_allowlist: Vec::new(),
                root_markers: vec!["compile_commands.json".into(), "CMakeLists.txt".into()],
                install_hint: "brew install llvm".into(),
            }
        }
        LspLanguage::Java => ServerSpec {
            language: LspLanguage::Java,
            server_name: "jdtls".into(),
            candidates: vec!["jdtls".into()],
            args: Vec::new(),
            env_allowlist: vec![
                "JAVA_HOME".into(),
                "JDK_HOME".into(),
                "GRADLE_USER_HOME".into(),
                "M2_HOME".into(),
            ],
            root_markers: vec![
                "settings.gradle.kts".into(),
                "settings.gradle".into(),
                "build.gradle.kts".into(),
                "build.gradle".into(),
                "pom.xml".into(),
            ],
            install_hint: "brew install jdtls".into(),
        },
        LspLanguage::Swift => ServerSpec {
            language: LspLanguage::Swift,
            server_name: "sourcekit-lsp".into(),
            candidates: vec!["sourcekit-lsp".into()],
            args: Vec::new(),
            env_allowlist: vec!["DEVELOPER_DIR".into(), "TOOLCHAIN_DIR".into()],
            root_markers: vec!["Package.swift".into(), "compile_commands.json".into()],
            install_hint: "xcode-select --install".into(),
        },
        LspLanguage::Ruby => ServerSpec {
            language: LspLanguage::Ruby,
            server_name: "ruby-lsp".into(),
            candidates: vec!["ruby-lsp".into()],
            args: Vec::new(),
            env_allowlist: vec![
                "GEM_HOME".into(),
                "GEM_PATH".into(),
                "RBENV_ROOT".into(),
                "BUNDLE_PATH".into(),
            ],
            root_markers: vec!["Gemfile".into(), ".ruby-version".into(), "Rakefile".into()],
            install_hint: "gem install ruby-lsp".into(),
        },
        LspLanguage::Zig => ServerSpec {
            language: LspLanguage::Zig,
            server_name: "zls".into(),
            candidates: vec!["zls".into()],
            args: Vec::new(),
            env_allowlist: vec!["ZIG_GLOBAL_CACHE_DIR".into(), "ZIG_LOCAL_CACHE_DIR".into()],
            root_markers: vec!["build.zig".into(), "build.zig.zon".into()],
            install_hint: "brew install zls".into(),
        },
        LspLanguage::CSharp => ServerSpec {
            language: LspLanguage::CSharp,
            server_name: "csharp-ls".into(),
            candidates: vec!["csharp-ls".into()],
            args: Vec::new(),
            env_allowlist: vec!["DOTNET_ROOT".into(), "NUGET_PACKAGES".into()],
            root_markers: vec![
                "global.json".into(),
                "*.sln".into(),
                "Directory.Build.props".into(),
                "Directory.Packages.props".into(),
                "*.csproj".into(),
            ],
            install_hint: "dotnet tool install --global csharp-ls".into(),
        },
        LspLanguage::Kotlin => ServerSpec {
            language: LspLanguage::Kotlin,
            server_name: "kotlin-language-server".into(),
            candidates: vec!["kotlin-language-server".into()],
            args: Vec::new(),
            env_allowlist: vec![
                "JAVA_HOME".into(),
                "JDK_HOME".into(),
                "GRADLE_USER_HOME".into(),
            ],
            root_markers: vec![
                "settings.gradle.kts".into(),
                "build.gradle.kts".into(),
                "settings.gradle".into(),
                "build.gradle".into(),
                "pom.xml".into(),
            ],
            install_hint: "brew install kotlin-language-server".into(),
        },
        LspLanguage::Php => ServerSpec {
            language: LspLanguage::Php,
            server_name: "intelephense".into(),
            candidates: vec!["intelephense".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["COMPOSER_HOME".into()],
            root_markers: vec!["composer.json".into()],
            install_hint: "npm i -g intelephense".into(),
        },
        LspLanguage::Html => ServerSpec {
            language: LspLanguage::Html,
            server_name: "vscode-html-language-server".into(),
            candidates: vec!["vscode-html-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec!["package.json".into(), "index.html".into()],
            install_hint: "npm i -g vscode-langservers-extracted".into(),
        },
        LspLanguage::Css => ServerSpec {
            language: LspLanguage::Css,
            server_name: "vscode-css-language-server".into(),
            candidates: vec!["vscode-css-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec!["package.json".into()],
            install_hint: "npm i -g vscode-langservers-extracted".into(),
        },
        LspLanguage::FSharp => ServerSpec {
            language: LspLanguage::FSharp,
            server_name: "fsautocomplete".into(),
            candidates: vec!["fsautocomplete".into()],
            args: Vec::new(),
            env_allowlist: vec!["DOTNET_ROOT".into(), "NUGET_PACKAGES".into()],
            root_markers: vec!["*.sln".into(), "*.fsproj".into()],
            install_hint: "dotnet tool install --global fsautocomplete".into(),
        },
        LspLanguage::Dart => ServerSpec {
            language: LspLanguage::Dart,
            server_name: "dart-language-server".into(),
            candidates: vec!["dart".into()],
            args: vec!["language-server".into(), "--protocol=lsp".into()],
            env_allowlist: vec!["PUB_CACHE".into()],
            root_markers: vec!["pubspec.yaml".into()],
            install_hint: "brew install dart-sdk".into(),
        },
        LspLanguage::Elixir => ServerSpec {
            language: LspLanguage::Elixir,
            server_name: "elixir-ls".into(),
            candidates: vec!["elixir-ls".into(), "nextls".into()],
            args: Vec::new(),
            env_allowlist: vec!["MIX_HOME".into(), "HEX_HOME".into()],
            root_markers: vec!["mix.exs".into()],
            install_hint: "brew install elixir-ls".into(),
        },
        LspLanguage::Scala => ServerSpec {
            language: LspLanguage::Scala,
            server_name: "metals".into(),
            candidates: vec!["metals".into()],
            args: Vec::new(),
            env_allowlist: vec!["JAVA_HOME".into(), "JDK_HOME".into()],
            root_markers: vec!["build.sbt".into(), "build.sc".into(), "build.mill".into()],
            install_hint: "cs install metals".into(),
        },
        LspLanguage::Lua => ServerSpec {
            language: LspLanguage::Lua,
            server_name: "lua-language-server".into(),
            candidates: vec!["lua-language-server".into()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec![".luarc.json".into(), ".git".into()],
            install_hint: "brew install lua-language-server".into(),
        },
        LspLanguage::Haskell => ServerSpec {
            language: LspLanguage::Haskell,
            server_name: "haskell-language-server".into(),
            candidates: vec!["haskell-language-server-wrapper".into()],
            args: vec!["--lsp".into()],
            env_allowlist: vec!["STACK_ROOT".into(), "CABAL_DIR".into()],
            root_markers: vec!["hie.yaml".into(), "stack.yaml".into(), "*.cabal".into()],
            install_hint: "ghcup install hls".into(),
        },
        LspLanguage::OCaml => ServerSpec {
            language: LspLanguage::OCaml,
            server_name: "ocamllsp".into(),
            candidates: vec!["ocamllsp".into()],
            args: Vec::new(),
            env_allowlist: vec!["OPAMROOT".into()],
            root_markers: vec!["dune-project".into(), "*.opam".into()],
            install_hint: "opam install ocaml-lsp-server".into(),
        },
        LspLanguage::Clojure => ServerSpec {
            language: LspLanguage::Clojure,
            server_name: "clojure-lsp".into(),
            candidates: vec!["clojure-lsp".into()],
            args: Vec::new(),
            env_allowlist: vec!["JAVA_HOME".into()],
            root_markers: vec!["deps.edn".into(), "project.clj".into(), "bb.edn".into()],
            install_hint: "brew install clojure-lsp/brew/clojure-lsp-native".into(),
        },
        LspLanguage::Elm => ServerSpec {
            language: LspLanguage::Elm,
            server_name: "elm-language-server".into(),
            candidates: vec!["elm-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["ELM_HOME".into()],
            root_markers: vec!["elm.json".into()],
            install_hint: "npm i -g @elm-tooling/elm-language-server".into(),
        },
        LspLanguage::Nix => ServerSpec {
            language: LspLanguage::Nix,
            server_name: "nil".into(),
            candidates: vec!["nil".into(), "nixd".into()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["flake.nix".into(), "default.nix".into()],
            install_hint: "brew install nil".into(),
        },
        LspLanguage::Gleam => ServerSpec {
            language: LspLanguage::Gleam,
            server_name: "gleam".into(),
            candidates: vec!["gleam".into()],
            args: vec!["lsp".into()],
            env_allowlist: Vec::new(),
            root_markers: vec!["gleam.toml".into()],
            install_hint: "brew install gleam".into(),
        },
        LspLanguage::Erlang => ServerSpec {
            language: LspLanguage::Erlang,
            server_name: "erlang_ls".into(),
            candidates: vec!["erlang_ls".into(), "elp".into()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["rebar.config".into(), "erlang.mk".into()],
            install_hint: "brew install erlang_ls".into(),
        },
        LspLanguage::Perl => ServerSpec {
            language: LspLanguage::Perl,
            server_name: "pls".into(),
            candidates: vec!["pls".into(), "perlnavigator".into()],
            args: Vec::new(),
            env_allowlist: Vec::new(),
            root_markers: vec!["cpanfile".into(), "Makefile.PL".into(), ".git".into()],
            install_hint: "cpanm PLS".into(),
        },
        LspLanguage::Svelte => ServerSpec {
            language: LspLanguage::Svelte,
            server_name: "svelteserver".into(),
            candidates: vec!["svelteserver".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec!["svelte.config.js".into(), "package.json".into()],
            install_hint: "npm i -g svelte-language-server".into(),
        },
        LspLanguage::Vue => ServerSpec {
            language: LspLanguage::Vue,
            server_name: "vue-language-server".into(),
            candidates: vec!["vue-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec![
                "vite.config.ts".into(),
                "nuxt.config.ts".into(),
                "package.json".into(),
            ],
            install_hint: "npm i -g @vue/language-server".into(),
        },
        LspLanguage::Terraform => ServerSpec {
            language: LspLanguage::Terraform,
            server_name: "terraform-ls".into(),
            candidates: vec!["terraform-ls".into()],
            args: vec!["serve".into()],
            env_allowlist: Vec::new(),
            root_markers: vec!["*.tf".into(), ".terraform.lock.hcl".into()],
            install_hint: "brew install hashicorp/tap/terraform-ls".into(),
        },
        LspLanguage::Solidity => ServerSpec {
            language: LspLanguage::Solidity,
            server_name: "solidity-language-server".into(),
            candidates: vec!["nomicfoundation-solidity-language-server".into()],
            args: vec!["--stdio".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec![
                "hardhat.config.ts".into(),
                "foundry.toml".into(),
                "package.json".into(),
            ],
            install_hint: "npm i -g @nomicfoundation/solidity-language-server".into(),
        },
        LspLanguage::Bash => ServerSpec {
            language: LspLanguage::Bash,
            server_name: "bash-language-server".into(),
            candidates: vec!["bash-language-server".into()],
            args: vec!["start".into()],
            env_allowlist: vec!["NODE_PATH".into(), "NVM_DIR".into()],
            root_markers: vec![".git".into()],
            install_hint: "npm i -g bash-language-server".into(),
        },
    }
}

/// Resolves an executable path for `spec` using trusted overrides, `PATH`, and standard
/// toolchain directories. Never executes paths read from untrusted repository files.
pub fn resolve_server_binary(spec: &ServerSpec) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(spec.language.env_override_key()) {
        let candidate = PathBuf::from(explicit.trim());
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    for name in &spec.candidates {
        let candidate_path = Path::new(name);
        if candidate_path.is_absolute() && is_executable_file(candidate_path) {
            return Some(candidate_path.to_path_buf());
        }
        if let Some(found) = find_in_search_paths(name) {
            return Some(found);
        }
    }

    None
}

fn find_in_search_paths(binary: &str) -> Option<PathBuf> {
    let bin_name = with_exe_suffix(binary);

    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let candidate = dir.join(&bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    for dir in standard_toolchain_dirs() {
        let candidate = dir.join(&bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

fn standard_toolchain_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/opt/rustup/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/opt/openjdk/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/opt/ruby/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".cargo/bin"));
            dirs.push(h.join(".local/bin"));
            dirs.push(h.join("go/bin"));
            dirs.push(h.join(".bun/bin"));
            dirs.push(h.join(".dotnet/tools"));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let h = PathBuf::from(profile);
            dirs.push(h.join(".cargo").join("bin"));
            dirs.push(h.join("go").join("bin"));
        }
    }
    dirs
}

fn with_exe_suffix(name: &str) -> String {
    #[cfg(windows)]
    {
        if name.ends_with(".exe") {
            name.to_owned()
        } else {
            format!("{name}.exe")
        }
    }
    #[cfg(not(windows))]
    {
        name.to_owned()
    }
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Builds a scrubbed environment vector containing only `BASE_SAFE_ENV` plus `spec.env_allowlist`.
/// Augments `PATH` with standard toolchain directories when missing (important when spawned from
/// Runrail Desktop's scrubbed `FcgPool`).
pub fn build_safe_env(spec: &ServerSpec) -> Vec<(String, OsString)> {
    let mut envs: Vec<(String, OsString)> = Vec::new();

    for key in BASE_SAFE_ENV {
        if *key == "PATH" {
            continue;
        }
        if let Some(val) = std::env::var_os(key) {
            envs.push(((*key).to_owned(), val));
        }
    }

    for key in &spec.env_allowlist {
        if let Some(val) = std::env::var_os(key) {
            envs.push((key.clone(), val));
        }
    }

    // Build augmented PATH so language servers can locate `cargo`, `node`, `go`, etc.
    let mut path_entries: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in standard_toolchain_dirs() {
        if extra.is_dir() && !path_entries.contains(&extra) {
            path_entries.push(extra);
        }
    }
    if let Ok(joined) = std::env::join_paths(&path_entries) {
        envs.push(("PATH".to_owned(), joined));
    }

    envs
}

fn dir_has_marker(dir: &Path, marker: &str) -> bool {
    if let Some(suffix) = marker.strip_prefix('*') {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        return entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(suffix))
        });
    }
    dir.join(marker).exists()
}

/// Walks upward from `file`'s parent to `canonical_root` (never above `canonical_root`)
/// to locate the project root matching `markers`, checking higher-priority markers across
/// the full ancestor chain before falling back to lower-priority markers (e.g. repo-root
/// `tsconfig.json` wins over a sub-package `package.json`). Supports leading `*` suffix
/// patterns such as `*.sln` and `*.csproj`.
pub fn detect_project_root(
    canonical_root: &Path,
    canonical_file: &Path,
    markers: &[String],
) -> PathBuf {
    for marker in markers {
        let mut cursor = canonical_file.parent();
        while let Some(dir) = cursor {
            if !dir.starts_with(canonical_root) {
                break;
            }
            if dir_has_marker(dir, marker) {
                return dir.to_path_buf();
            }
            if dir == canonical_root {
                break;
            }
            cursor = dir.parent();
        }
    }
    canonical_root.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_safe_env_strips_ambient_secrets() {
        std::env::set_var("FCG_LSP_TEST_SECRET_TOKEN", "sk-do-not-leak-12345");
        let spec = builtin_spec(LspLanguage::Rust);
        let envs = build_safe_env(&spec);
        std::env::remove_var("FCG_LSP_TEST_SECRET_TOKEN");

        assert!(!envs.iter().any(|(k, _)| k == "FCG_LSP_TEST_SECRET_TOKEN"));
        for (k, _) in &envs {
            let allowed =
                BASE_SAFE_ENV.contains(&k.as_str()) || spec.env_allowlist.iter().any(|a| a == k);
            assert!(allowed, "unexpected env key forwarded: {k}");
        }
    }

    #[test]
    fn detect_project_root_never_escapes_workspace() {
        let outer = tempfile::tempdir().unwrap();
        std::fs::write(outer.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let ws = outer.path().join("sub");
        let src = ws.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("lib.rs");
        std::fs::write(&file, "pub fn hi() {}\n").unwrap();

        let ws_canon = std::fs::canonicalize(&ws).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let found = detect_project_root(&ws_canon, &file_canon, &["Cargo.toml".into()]);
        assert_eq!(found, ws_canon);
    }

    #[test]
    fn detect_project_root_prefers_higher_priority_root_marker_in_monorepo() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("tsconfig.json"), "{}").unwrap();
        let pkg = root.path().join("packages").join("pkg-a");
        let src = pkg.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        let file = src.join("index.ts");
        std::fs::write(&file, "export const ok = true;\n").unwrap();

        let root_canon = std::fs::canonicalize(root.path()).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let found = detect_project_root(
            &root_canon,
            &file_canon,
            &[
                "tsconfig.json".into(),
                "jsconfig.json".into(),
                "package.json".into(),
            ],
        );
        assert_eq!(found, root_canon);
    }

    #[test]
    fn python_env_allowlist_excludes_pythonpath() {
        let spec = builtin_spec(LspLanguage::Python);
        assert!(
            !spec
                .env_allowlist
                .iter()
                .any(|k| k.eq_ignore_ascii_case("PYTHONPATH")),
            "PYTHONPATH must not be forwarded to LSP subprocesses"
        );
    }

    #[test]
    fn java_root_markers_prefer_gradle_settings_over_subproject_build() {
        let spec = builtin_spec(LspLanguage::Java);
        let settings_idx = spec
            .root_markers
            .iter()
            .position(|m| m == "settings.gradle" || m == "settings.gradle.kts")
            .expect("settings.gradle* marker");
        let build_idx = spec
            .root_markers
            .iter()
            .position(|m| m == "build.gradle" || m == "build.gradle.kts")
            .expect("build.gradle* marker");
        assert!(settings_idx < build_idx);
    }

    #[test]
    fn detect_project_root_matches_csharp_sln_over_nested_csproj() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("App.sln"), "").unwrap();
        let proj = root.path().join("src").join("Api");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("Api.csproj"), "<Project />").unwrap();
        let file = proj.join("Program.cs");
        std::fs::write(&file, "class Program {}\n").unwrap();

        let root_canon = std::fs::canonicalize(root.path()).unwrap();
        let file_canon = std::fs::canonicalize(&file).unwrap();
        let spec = builtin_spec(LspLanguage::CSharp);
        let found = detect_project_root(&root_canon, &file_canon, &spec.root_markers);
        assert_eq!(found, root_canon);
    }

    #[test]
    fn all_registry_languages_roundtrip_and_block_unsafe_env_vars() {
        const FORBIDDEN: &[&str] = &[
            "PYTHONPATH",
            "PERL5OPT",
            "RUBYOPT",
            "NODE_OPTIONS",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
        ];
        for lang in LspLanguage::iter_all() {
            assert_eq!(LspLanguage::from_name(lang.as_str()), Some(lang));
            let spec = builtin_spec(lang);
            assert!(!spec.candidates.is_empty());
            for key in &spec.env_allowlist {
                assert!(
                    !FORBIDDEN.iter().any(|f| f.eq_ignore_ascii_case(key)),
                    "forbidden env var `{key}` in spec for {lang:?}"
                );
            }
        }
        assert_eq!(
            LspLanguage::from_path(Path::new("App.m")),
            Some(LspLanguage::ObjectiveC)
        );
        assert_eq!(
            LspLanguage::from_path(Path::new("App.mm")),
            Some(LspLanguage::ObjectiveCpp)
        );
        assert_eq!(
            LspLanguage::from_path(Path::new("Main.fs")),
            Some(LspLanguage::FSharp)
        );
        assert_eq!(
            LspLanguage::from_path(Path::new("lib.ex")),
            Some(LspLanguage::Elixir)
        );
        assert_eq!(
            LspLanguage::from_path(Path::new("main.tf")),
            Some(LspLanguage::Terraform)
        );
        assert_eq!(
            LspLanguage::from_path(Path::new("Token.sol")),
            Some(LspLanguage::Solidity)
        );
    }
}
