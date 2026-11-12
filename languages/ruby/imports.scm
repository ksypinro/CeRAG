(call method: (identifier) @_m (#match? @_m "^(require|require_relative|load|autoload)$") arguments: (argument_list (string (string_content) @import.source))) @import
(call method: (identifier) @_m (#match? @_m "^(include|extend|prepend)$") arguments: (argument_list [(constant) (scope_resolution)] @import.source)) @import
