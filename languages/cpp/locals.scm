(parameter_declaration declarator: (identifier) @local.definition)
(parameter_declaration declarator: (reference_declarator (identifier) @local.definition))
(parameter_declaration declarator: (pointer_declarator declarator: (identifier) @local.definition))
(compound_statement (declaration declarator: (identifier) @local.definition))
(compound_statement (declaration declarator: (init_declarator declarator: (identifier) @local.definition)))
(lambda_expression) @local.scope
