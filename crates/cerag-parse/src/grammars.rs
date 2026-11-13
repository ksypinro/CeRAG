//! Grammars linked into the binary, with the crate version that pins each (SEC-041).
//!
//! Cargo pins every grammar crate by checksum in `Cargo.lock`; the version here goes into each
//! language's extractor ID, and a test keeps it equal to the lock file.

/// A linked grammar.
pub struct Grammar {
    /// Name used by `grammar:` in `language.yaml`.
    pub name: &'static str,
    /// Crate and version, for example `tree-sitter-python 0.25.0`.
    pub version: &'static str,
    /// The language.
    pub language: fn() -> tree_sitter::Language,
}

/// Every linked grammar.
pub static GRAMMARS: &[Grammar] = &[
    Grammar {
        name: "bash",
        version: "tree-sitter-bash 0.25.1",
        language: || tree_sitter_bash::LANGUAGE.into(),
    },
    Grammar {
        name: "c",
        version: "tree-sitter-c 0.24.2",
        language: || tree_sitter_c::LANGUAGE.into(),
    },
    Grammar {
        name: "cpp",
        version: "tree-sitter-cpp 0.23.4",
        language: || tree_sitter_cpp::LANGUAGE.into(),
    },
    Grammar {
        name: "csharp",
        version: "tree-sitter-c-sharp 0.23.5",
        language: || tree_sitter_c_sharp::LANGUAGE.into(),
    },
    Grammar {
        name: "go",
        version: "tree-sitter-go 0.25.0",
        language: || tree_sitter_go::LANGUAGE.into(),
    },
    Grammar {
        name: "java",
        version: "tree-sitter-java 0.23.5",
        language: || tree_sitter_java::LANGUAGE.into(),
    },
    Grammar {
        name: "javascript",
        version: "tree-sitter-javascript 0.25.0",
        language: || tree_sitter_javascript::LANGUAGE.into(),
    },
    Grammar {
        name: "kotlin",
        version: "tree-sitter-kotlin-ng 1.1.0",
        language: || tree_sitter_kotlin_ng::LANGUAGE.into(),
    },
    Grammar {
        name: "php",
        version: "tree-sitter-php 0.25.1",
        language: || tree_sitter_php::LANGUAGE_PHP.into(),
    },
    Grammar {
        name: "python",
        version: "tree-sitter-python 0.25.0",
        language: || tree_sitter_python::LANGUAGE.into(),
    },
    Grammar {
        name: "ruby",
        version: "tree-sitter-ruby 0.23.1",
        language: || tree_sitter_ruby::LANGUAGE.into(),
    },
    Grammar {
        name: "rust",
        version: "tree-sitter-rust 0.24.2",
        language: || tree_sitter_rust::LANGUAGE.into(),
    },
    Grammar {
        name: "tsx",
        version: "tree-sitter-typescript 0.23.2",
        language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
    },
    Grammar {
        name: "typescript",
        version: "tree-sitter-typescript 0.23.2",
        language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
    },
];

/// A grammar by name.
pub fn grammar(name: &str) -> Option<&'static Grammar> {
    GRAMMARS.iter().find(|g| g.name == name)
}
