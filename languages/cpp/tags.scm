; Definitions
(namespace_definition name: [(namespace_identifier) (nested_namespace_specifier)] @name) @definition.namespace
(class_specifier name: [(type_identifier) (qualified_identifier) (template_type)] @name body: (_)) @definition.class
(struct_specifier name: [(type_identifier) (qualified_identifier) (template_type)] @name body: (_)) @definition.struct
(union_specifier name: (type_identifier) @name body: (_)) @definition.struct
(enum_specifier name: (type_identifier) @name body: (_)) @definition.enum
(enumerator name: (identifier) @name) @definition.enum_member
(field_declaration_list (function_definition declarator: (function_declarator declarator: [(field_identifier) (identifier)] @name)) @definition.method)
(field_declaration_list (field_declaration declarator: (function_declarator declarator: [(field_identifier) (identifier)] @name)) @definition.method)
(field_declaration_list (declaration declarator: (function_declarator declarator: (destructor_name) @name)) @definition.method)
(field_declaration_list (declaration declarator: (function_declarator declarator: [(field_identifier) (identifier)] @name)) @definition.constructor)
(function_definition declarator: (function_declarator declarator: (qualified_identifier name: (qualified_identifier name: [(identifier) (destructor_name)] @name)) @qualified)) @definition.method
(function_definition declarator: (function_declarator declarator: (qualified_identifier name: [(identifier) (destructor_name)] @name) @qualified)) @definition.method
(function_definition declarator: (function_declarator declarator: (identifier) @name)) @definition.function
(function_definition declarator: (pointer_declarator declarator: (function_declarator declarator: (identifier) @name))) @definition.function
(function_definition declarator: (reference_declarator (function_declarator declarator: (identifier) @name))) @definition.function
(translation_unit (declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function)
; Prototypes inside include guards and conditional blocks (BP-14).
(preproc_ifdef (declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function)
(preproc_if (declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function)
(preproc_else (declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function)
(namespace_definition body: (declaration_list (declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function))
(field_declaration declarator: (field_identifier) @name) @definition.field
(field_declaration declarator: (pointer_declarator declarator: (field_identifier) @name)) @definition.field
(field_declaration declarator: (reference_declarator (field_identifier) @name)) @definition.field
(field_declaration declarator: (array_declarator declarator: (field_identifier) @name)) @definition.field
(type_definition declarator: (type_identifier) @name) @definition.type_alias
(alias_declaration name: (type_identifier) @name) @definition.type_alias
(preproc_def name: (identifier) @name) @definition.macro
(preproc_function_def name: (identifier) @name) @definition.macro

; References
(call_expression function: [(identifier) @name (field_expression field: (field_identifier) @name) (qualified_identifier name: (identifier) @name)]) @reference.call
(base_class_clause [(type_identifier) (qualified_identifier)] @name) @reference.impl
(type_identifier) @name @reference.type
