//! Built-in GraphQL scalars, introspection meta-types, and standard directives.
//!
//! Field order, nullability, and descriptions match the previous `async-graphql`
//! 7.2.1 introspection schema so replacing the backend is behavior-preserving.

use super::schema_model::{
    DirectiveDef, DirectiveLocation, EnumDef, EnumValueDef, FieldDef, InputValueDef, ObjectDef,
    ScalarDef, TypeDef, TypeRef,
};

pub(super) const SCHEMA_DESCRIPTION: &str = "A GraphQL Schema defines the capabilities of a GraphQL server. It exposes all available types and directives on the server, as well as the entry points for query, mutation, and subscription operations.";

pub(super) const INTROSPECTION_TYPE_NAMES: &[&str] = &[
    "__Schema",
    "__Type",
    "__TypeKind",
    "__Field",
    "__InputValue",
    "__EnumValue",
    "__Directive",
    "__DirectiveLocation",
];

pub(super) fn builtin_scalars() -> Vec<ScalarDef> {
    vec![
        ScalarDef::new(TypeRef::BOOLEAN)
            .description("The `Boolean` scalar type represents `true` or `false`."),
        ScalarDef::new(TypeRef::FLOAT).description(
            "The `Float` scalar type represents signed double-precision fractional values as specified by [IEEE 754](https://en.wikipedia.org/wiki/IEEE_floating_point).",
        ),
        ScalarDef::new(TypeRef::ID).description(super::descriptions::ID_SCALAR),
        ScalarDef::new(TypeRef::INT)
            .description("The `Int` scalar type represents non-fractional whole numeric values."),
        ScalarDef::new(TypeRef::STRING).description(
            "The `String` scalar type represents textual data, represented as UTF-8\ncharacter sequences. The String type is most often used by GraphQL to\nrepresent free-form human-readable text.",
        ),
    ]
}

pub(super) fn builtin_directives() -> Vec<DirectiveDef> {
    vec![
        DirectiveDef {
            name: "include".to_string(),
            description: Some(
                "Directs the executor to include this field or fragment only when the `if` argument is true."
                    .to_string(),
            ),
            locations: vec![
                DirectiveLocation::Field,
                DirectiveLocation::FragmentSpread,
                DirectiveLocation::InlineFragment,
            ],
            args: vec![InputValueDef::new("if", TypeRef::named_nn(TypeRef::BOOLEAN))
                .description("Included when true.")],
            is_repeatable: false,
        },
        DirectiveDef {
            name: "skip".to_string(),
            description: Some(
                "Directs the executor to skip this field or fragment when the `if` argument is true."
                    .to_string(),
            ),
            locations: vec![
                DirectiveLocation::Field,
                DirectiveLocation::FragmentSpread,
                DirectiveLocation::InlineFragment,
            ],
            args: vec![InputValueDef::new("if", TypeRef::named_nn(TypeRef::BOOLEAN))
                .description("Skipped when true.")],
            is_repeatable: false,
        },
        DirectiveDef {
            name: "deprecated".to_string(),
            description: Some(
                "Marks an element of a GraphQL schema as no longer supported.".to_string(),
            ),
            locations: vec![
                DirectiveLocation::FieldDefinition,
                DirectiveLocation::ArgumentDefinition,
                DirectiveLocation::InputFieldDefinition,
                DirectiveLocation::EnumValue,
            ],
            args: vec![InputValueDef::new("reason", TypeRef::named(TypeRef::STRING))
                .description(
                    "A reason for why it is deprecated, formatted using Markdown syntax",
                )
                .default_value("\"No longer supported\"")],
            is_repeatable: false,
        },
        DirectiveDef {
            name: "specifiedBy".to_string(),
            description: Some(
                "Provides a scalar specification URL for specifying the behavior of custom scalar types."
                    .to_string(),
            ),
            locations: vec![DirectiveLocation::Scalar],
            args: vec![InputValueDef::new("url", TypeRef::named_nn(TypeRef::STRING))
                .description("URL that specifies the behavior of this scalar.")],
            is_repeatable: false,
        },
        DirectiveDef {
            name: "oneOf".to_string(),
            description: Some(
                "Indicates that an Input Object is a OneOf Input Object (and thus requires exactly one of its field be provided)"
                    .to_string(),
            ),
            locations: vec![DirectiveLocation::InputObject],
            args: Vec::new(),
            is_repeatable: false,
        },
    ]
}

fn include_deprecated_arg() -> InputValueDef {
    InputValueDef::new("includeDeprecated", TypeRef::named_nn(TypeRef::BOOLEAN))
        .default_value("false")
}

pub(super) fn introspection_types() -> Vec<TypeDef> {
    let schema = ObjectDef::new("__Schema")
        .description(
            "A GraphQL Schema defines the capabilities of a GraphQL server. It exposes\nall available types and directives on the server, as well as the entry\npoints for query, mutation, and subscription operations.",
        )
        .field(
            FieldDef::new("description", TypeRef::named_nn(TypeRef::STRING)).description(
                "description of __Schema for newer graphiql introspection schema\nrequirements",
            ),
        )
        .field(
            FieldDef::new("types", TypeRef::named_nn_list_nn("__Type"))
                .description("A list of all types supported by this server."),
        )
        .field(
            FieldDef::new("queryType", TypeRef::named_nn("__Type"))
                .description("The type that query operations will be rooted at."),
        )
        .field(
            FieldDef::new("mutationType", TypeRef::named("__Type")).description(
                "If this server supports mutation, the type that mutation operations will\nbe rooted at.",
            ),
        )
        .field(
            FieldDef::new("subscriptionType", TypeRef::named("__Type")).description(
                "If this server support subscription, the type that subscription\noperations will be rooted at.",
            ),
        )
        .field(
            FieldDef::new("directives", TypeRef::named_nn_list_nn("__Directive"))
                .description("A list of all directives supported by this server."),
        );

    let gql_type = ObjectDef::new("__Type")
        .description(
            "The fundamental unit of any GraphQL Schema is the type. There are many kinds\nof types in GraphQL as represented by the `__TypeKind` enum.\n\nDepending on the kind of a type, certain fields describe information about\nthat type. Scalar types provide no information beyond a name and\ndescription, while Enum types provide their values. Object and Interface\ntypes provide the fields they describe. Abstract types, Union and Interface,\nprovide the Object types possible at runtime. List and NonNull types compose\nother types.",
        )
        .field(FieldDef::new("kind", TypeRef::named_nn("__TypeKind")))
        .field(FieldDef::new("name", TypeRef::named(TypeRef::STRING)))
        .field(FieldDef::new("description", TypeRef::named(TypeRef::STRING)))
        .field(
            FieldDef::new("fields", TypeRef::named_nn_list("__Field"))
                .argument(include_deprecated_arg()),
        )
        .field(FieldDef::new("interfaces", TypeRef::named_nn_list("__Type")))
        .field(FieldDef::new(
            "possibleTypes",
            TypeRef::named_nn_list("__Type"),
        ))
        .field(
            FieldDef::new("enumValues", TypeRef::named_nn_list("__EnumValue"))
                .argument(include_deprecated_arg()),
        )
        .field(
            FieldDef::new("inputFields", TypeRef::named_nn_list("__InputValue"))
                .argument(include_deprecated_arg()),
        )
        .field(FieldDef::new("ofType", TypeRef::named("__Type")))
        .field(FieldDef::new(
            "specifiedByURL",
            TypeRef::named(TypeRef::STRING),
        ))
        .field(FieldDef::new("isOneOf", TypeRef::named(TypeRef::BOOLEAN)));

    let field = ObjectDef::new("__Field")
        .description(
            "Object and Interface types are described by a list of Fields, each of which\nhas a name, potentially a list of arguments, and a return type.",
        )
        .field(FieldDef::new("name", TypeRef::named_nn(TypeRef::STRING)))
        .field(FieldDef::new("description", TypeRef::named(TypeRef::STRING)))
        .field(
            FieldDef::new("args", TypeRef::named_nn_list_nn("__InputValue"))
                .argument(include_deprecated_arg()),
        )
        .field(FieldDef::new("type", TypeRef::named_nn("__Type")))
        .field(FieldDef::new(
            "isDeprecated",
            TypeRef::named_nn(TypeRef::BOOLEAN),
        ))
        .field(FieldDef::new(
            "deprecationReason",
            TypeRef::named(TypeRef::STRING),
        ));

    let input_value = ObjectDef::new("__InputValue")
        .description(
            "Arguments provided to Fields or Directives and the input fields of an\nInputObject are represented as Input Values which describe their type and\noptionally a default value.",
        )
        .field(FieldDef::new("name", TypeRef::named_nn(TypeRef::STRING)))
        .field(FieldDef::new("description", TypeRef::named(TypeRef::STRING)))
        .field(FieldDef::new("type", TypeRef::named_nn("__Type")))
        .field(FieldDef::new(
            "defaultValue",
            TypeRef::named(TypeRef::STRING),
        ))
        .field(FieldDef::new(
            "isDeprecated",
            TypeRef::named_nn(TypeRef::BOOLEAN),
        ))
        .field(FieldDef::new(
            "deprecationReason",
            TypeRef::named(TypeRef::STRING),
        ));

    let enum_value = ObjectDef::new("__EnumValue")
        .description(
            "One possible value for a given Enum. Enum values are unique values, not a\nplaceholder for a string or numeric value. However an Enum value is returned\nin a JSON response as a string.",
        )
        .field(FieldDef::new("name", TypeRef::named_nn(TypeRef::STRING)))
        .field(FieldDef::new("description", TypeRef::named(TypeRef::STRING)))
        .field(FieldDef::new(
            "isDeprecated",
            TypeRef::named_nn(TypeRef::BOOLEAN),
        ))
        .field(FieldDef::new(
            "deprecationReason",
            TypeRef::named(TypeRef::STRING),
        ));

    let type_kind = EnumDef::new("__TypeKind")
        .description("An enum describing what kind of type a given `__Type` is.")
        .item(EnumValueDef::new("SCALAR").description("Indicates this type is a scalar."))
        .item(EnumValueDef::new("OBJECT").description(
            "Indicates this type is an object. `fields` and `interfaces` are valid\nfields.",
        ))
        .item(EnumValueDef::new("INTERFACE").description(
            "Indicates this type is an interface. `fields` and `possibleTypes` are\nvalid fields.",
        ))
        .item(
            EnumValueDef::new("UNION")
                .description("Indicates this type is a union. `possibleTypes` is a valid field."),
        )
        .item(
            EnumValueDef::new("ENUM")
                .description("Indicates this type is an enum. `enumValues` is a valid field."),
        )
        .item(
            EnumValueDef::new("INPUT_OBJECT").description(
                "Indicates this type is an input object. `inputFields` is a valid field.",
            ),
        )
        .item(
            EnumValueDef::new("LIST")
                .description("Indicates this type is a list. `ofType` is a valid field."),
        )
        .item(
            EnumValueDef::new("NON_NULL")
                .description("Indicates this type is a non-null. `ofType` is a valid field."),
        );

    let directive = ObjectDef::new("__Directive")
        .description(
            "A Directive provides a way to describe alternate runtime execution and type\nvalidation behavior in a GraphQL document.\n\nIn some cases, you need to provide options to alter GraphQL's execution\nbehavior in ways field arguments will not suffice, such as conditionally\nincluding or skipping a field. Directives provide this by describing\nadditional information to the executor.",
        )
        .field(FieldDef::new("name", TypeRef::named_nn(TypeRef::STRING)))
        .field(FieldDef::new("description", TypeRef::named(TypeRef::STRING)))
        .field(FieldDef::new(
            "locations",
            TypeRef::named_nn_list_nn("__DirectiveLocation"),
        ))
        .field(
            FieldDef::new("args", TypeRef::named_nn_list_nn("__InputValue"))
                .argument(include_deprecated_arg()),
        )
        .field(FieldDef::new(
            "isRepeatable",
            TypeRef::named_nn(TypeRef::BOOLEAN),
        ));

    let directive_location = EnumDef::new("__DirectiveLocation")
        .description(
            "A Directive can be adjacent to many parts of the GraphQL language, a\n__DirectiveLocation describes one such possible adjacencies.",
        )
        .item(EnumValueDef::new("QUERY").description("Location adjacent to a query operation."))
        .item(
            EnumValueDef::new("MUTATION")
                .description("Location adjacent to a mutation operation."),
        )
        .item(
            EnumValueDef::new("SUBSCRIPTION")
                .description("Location adjacent to a subscription operation."),
        )
        .item(EnumValueDef::new("FIELD").description("Location adjacent to a field."))
        .item(
            EnumValueDef::new("FRAGMENT_DEFINITION")
                .description("Location adjacent to a fragment definition."),
        )
        .item(
            EnumValueDef::new("FRAGMENT_SPREAD")
                .description("Location adjacent to a fragment spread."),
        )
        .item(
            EnumValueDef::new("INLINE_FRAGMENT")
                .description("Location adjacent to an inline fragment."),
        )
        .item(
            EnumValueDef::new("VARIABLE_DEFINITION")
                .description("Location adjacent to a variable definition."),
        )
        .item(
            EnumValueDef::new("SCHEMA").description("Location adjacent to a schema definition."),
        )
        .item(
            EnumValueDef::new("SCALAR").description("Location adjacent to a scalar definition."),
        )
        .item(
            EnumValueDef::new("OBJECT")
                .description("Location adjacent to an object type definition."),
        )
        .item(
            EnumValueDef::new("FIELD_DEFINITION")
                .description("Location adjacent to a field definition."),
        )
        .item(
            EnumValueDef::new("ARGUMENT_DEFINITION")
                .description("Location adjacent to an argument definition."),
        )
        .item(
            EnumValueDef::new("INTERFACE")
                .description("Location adjacent to an interface definition."),
        )
        .item(
            EnumValueDef::new("UNION").description("Location adjacent to a union definition."),
        )
        .item(
            EnumValueDef::new("ENUM").description("Location adjacent to an enum definition."),
        )
        .item(
            EnumValueDef::new("ENUM_VALUE")
                .description("Location adjacent to an enum value definition."),
        )
        .item(
            EnumValueDef::new("INPUT_OBJECT")
                .description("Location adjacent to an input object type definition."),
        )
        .item(
            EnumValueDef::new("INPUT_FIELD_DEFINITION")
                .description("Location adjacent to an input object field definition."),
        );

    vec![
        schema.into(),
        gql_type.into(),
        field.into(),
        input_value.into(),
        enum_value.into(),
        type_kind.into(),
        directive.into(),
        directive_location.into(),
    ]
}

pub(super) fn schema_meta_field() -> FieldDef {
    FieldDef::new("__schema", TypeRef::named_nn("__Schema"))
}

pub(super) fn type_meta_field() -> FieldDef {
    FieldDef::new("__type", TypeRef::named("__Type")).argument(InputValueDef::new(
        "name",
        TypeRef::named_nn(TypeRef::STRING),
    ))
}

pub(super) fn typename_meta_field() -> FieldDef {
    FieldDef::new("__typename", TypeRef::named_nn(TypeRef::STRING))
}
