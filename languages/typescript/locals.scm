(required_parameter pattern: (identifier) @local.definition)
(optional_parameter pattern: (identifier) @local.definition)
(arrow_function parameter: (identifier) @local.definition)
(statement_block (lexical_declaration (variable_declarator name: (identifier) @local.definition)))
(statement_block (variable_declaration (variable_declarator name: (identifier) @local.definition)))
(arrow_function) @local.scope
(function_expression) @local.scope
