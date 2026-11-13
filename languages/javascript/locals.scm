(formal_parameters (identifier) @local.definition)
(formal_parameters (assignment_pattern left: (identifier) @local.definition))
(arrow_function parameter: (identifier) @local.definition)
(statement_block (lexical_declaration (variable_declarator name: (identifier) @local.definition)))
(statement_block (variable_declaration (variable_declarator name: (identifier) @local.definition)))
(for_in_statement left: (identifier) @local.definition)
(arrow_function) @local.scope
(function_expression) @local.scope
