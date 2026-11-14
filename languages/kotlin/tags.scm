; Definitions
(package_header (qualified_identifier) @name) @definition.package
(class_declaration "interface" name: (identifier) @name) @definition.interface
(class_declaration name: (identifier) @name (enum_class_body)) @definition.enum
(class_declaration name: (identifier) @name) @definition.class
(object_declaration name: (identifier) @name) @definition.class
(companion_object name: (identifier) @name) @definition.class
(enum_entry (identifier) @name) @definition.enum_member
(class_body (function_declaration name: (identifier) @name) @definition.method)
(function_declaration name: (identifier) @name) @definition.function
(secondary_constructor "constructor" @name) @definition.constructor
(class_body (property_declaration (variable_declaration (identifier) @name)) @definition.property)
; Primary-constructor properties: `class User(val name: String)` (BP-14).
(class_parameter ["val" "var"] (identifier) @name) @definition.property
(source_file (property_declaration (variable_declaration (identifier) @name)) @definition.property)
(type_alias type: (identifier) @name) @definition.type_alias

; References
(call_expression (identifier) @name) @reference.call
(call_expression (navigation_expression (identifier) @name .)) @reference.call
(delegation_specifiers (delegation_specifier (user_type (identifier) @name))) @reference.impl
(delegation_specifiers (delegation_specifier (constructor_invocation (user_type (identifier) @name)))) @reference.impl
