(import_statement (import_clause (identifier) @import.name) source: (string) @import.source) @import
(import_statement (import_clause (named_imports (import_specifier name: (_) @import.name))) source: (string) @import.source) @import
(import_statement (import_clause (namespace_import (identifier) @import.alias)) source: (string) @import.source @import.wildcard) @import
(import_statement source: (string) @import.source) @import
(export_statement (export_clause (export_specifier name: (_) @import.name)) source: (string) @import.source @import.reexport) @import
(export_statement "*" source: (string) @import.source @import.reexport @import.wildcard) @import
(call_expression function: (identifier) @_req (#eq? @_req "require") arguments: (arguments (string) @import.source)) @import
