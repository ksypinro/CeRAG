; Definitions
(package_declaration [(identifier) (scoped_identifier)] @name) @definition.package
(class_declaration name: (identifier) @name) @definition.class
(record_declaration name: (identifier) @name) @definition.class
(interface_declaration name: (identifier) @name) @definition.interface
(annotation_type_declaration name: (identifier) @name) @definition.interface
(enum_declaration name: (identifier) @name) @definition.enum
(enum_constant name: (identifier) @name) @definition.enum_member
(method_declaration (modifiers [(marker_annotation name: (identifier) @_a) (annotation name: (identifier) @_a)]) name: (identifier) @name (#match? @_a "^(Test|ParameterizedTest|RepeatedTest|TestFactory)$")) @definition.test
(method_declaration name: (identifier) @name) @definition.method
(constructor_declaration name: (identifier) @name) @definition.constructor
(field_declaration declarator: (variable_declarator name: (identifier) @name)) @definition.field

; References
(method_invocation name: (identifier) @name) @reference.call
(object_creation_expression type: (type_identifier) @name) @reference.call
(superclass (type_identifier) @name) @reference.impl
(super_interfaces (type_list (type_identifier) @name)) @reference.impl
(type_identifier) @name @reference.type
