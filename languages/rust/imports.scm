(use_declaration argument: (use_wildcard) @import.source @import.wildcard) @import
(use_declaration argument: (use_as_clause path: (_) @import.source alias: (identifier) @import.alias)) @import
(use_declaration argument: (scoped_use_list path: (_) @import.source list: (use_list [(identifier) (self)] @import.name))) @import
(use_declaration argument: [(scoped_identifier) (identifier) (scoped_use_list) (use_list)] @import.source) @import
(extern_crate_declaration name: (identifier) @import.source) @import
