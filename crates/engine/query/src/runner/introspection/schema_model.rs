//! Pure-Rust GraphQL introspection schema data model.

use rapidhash::{HashMapExt, RapidHashMap};

/// A GraphQL type reference (`T`, `T!`, `[T]`, `[T!]`, `[T!]!`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TypeRef {
    Named(String),
    NonNull(Box<TypeRef>),
    List(Box<TypeRef>),
}

impl TypeRef {
    pub(crate) const BOOLEAN: &'static str = "Boolean";
    pub(crate) const ID: &'static str = "ID";
    pub(crate) const INT: &'static str = "Int";
    pub(crate) const FLOAT: &'static str = "Float";
    pub(crate) const STRING: &'static str = "String";

    pub(crate) fn named<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self::Named(name.into())
    }

    pub(crate) fn named_nn<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self::NonNull(Box::new(Self::Named(name.into())))
    }

    pub(crate) fn named_list<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self::List(Box::new(Self::Named(name.into())))
    }

    pub(crate) fn named_nn_list<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self::List(Box::new(Self::NonNull(Box::new(Self::Named(name.into())))))
    }

    pub(crate) fn named_nn_list_nn<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self::NonNull(Box::new(Self::List(Box::new(Self::NonNull(Box::new(
            Self::Named(name.into()),
        ))))))
    }

    /// Return the innermost concrete type name, peeling all `List` and `NonNull` wrappers.
    pub(crate) fn concrete_typename(&self) -> &str {
        match self {
            Self::Named(name) => name.as_str(),
            Self::NonNull(inner) | Self::List(inner) => inner.concrete_typename(),
        }
    }

    pub(crate) fn concrete_typename_mut(&mut self) -> &mut String {
        match self {
            Self::Named(name) => name,
            Self::NonNull(inner) | Self::List(inner) => inner.concrete_typename_mut(),
        }
    }

    /// Format this type reference in GraphQL type syntax (e.g., `[ID!]!`).
    pub(crate) fn to_graphql_string(&self) -> String {
        match self {
            Self::Named(name) => name.clone(),
            Self::NonNull(inner) => format!("{}!", inner.to_graphql_string()),
            Self::List(inner) => format!("[{}]", inner.to_graphql_string()),
        }
    }

    /// Whether this type (ignoring outer `NonNull`) is a list type.
    pub(crate) fn is_list(&self) -> bool {
        match self {
            Self::List(_) => true,
            Self::NonNull(inner) => inner.is_list(),
            Self::Named(_) => false,
        }
    }
}

/// GraphQL `__TypeKind` values for named types registered in the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeKind {
    Scalar,
    Object,
    Enum,
    InputObject,
}

impl TypeKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "SCALAR",
            Self::Object => "OBJECT",
            Self::Enum => "ENUM",
            Self::InputObject => "INPUT_OBJECT",
        }
    }
}

/// GraphQL `__DirectiveLocation` values used by registered directives and validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectiveLocation {
    Query,
    Mutation,
    Subscription,
    Field,
    FragmentDefinition,
    FragmentSpread,
    InlineFragment,
    Scalar,
    Object,
    FieldDefinition,
    ArgumentDefinition,
    EnumValue,
    InputObject,
    InputFieldDefinition,
}

impl DirectiveLocation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Query => "QUERY",
            Self::Mutation => "MUTATION",
            Self::Subscription => "SUBSCRIPTION",
            Self::Field => "FIELD",
            Self::FragmentDefinition => "FRAGMENT_DEFINITION",
            Self::FragmentSpread => "FRAGMENT_SPREAD",
            Self::InlineFragment => "INLINE_FRAGMENT",
            Self::Scalar => "SCALAR",
            Self::Object => "OBJECT",
            Self::FieldDefinition => "FIELD_DEFINITION",
            Self::ArgumentDefinition => "ARGUMENT_DEFINITION",
            Self::EnumValue => "ENUM_VALUE",
            Self::InputObject => "INPUT_OBJECT",
            Self::InputFieldDefinition => "INPUT_FIELD_DEFINITION",
        }
    }
}

/// An argument or input object field (`__InputValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputValueDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) ty: TypeRef,
    pub(crate) default_value: Option<String>,
    pub(crate) is_deprecated: bool,
    pub(crate) deprecation_reason: Option<String>,
}

impl InputValueDef {
    pub(crate) fn new<T>(name: T, ty: TypeRef) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            ty,
            default_value: None,
            is_deprecated: false,
            deprecation_reason: None,
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }

    pub(crate) fn default_value<T>(mut self, value: T) -> Self
    where
        T: Into<String>,
    {
        self.default_value = Some(value.into());
        self
    }
}

/// A field on an object type (`__Field`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) args: Vec<InputValueDef>,
    arg_index: RapidHashMap<String, usize>,
    pub(crate) ty: TypeRef,
    pub(crate) is_deprecated: bool,
    pub(crate) deprecation_reason: Option<String>,
}

impl FieldDef {
    pub(crate) fn new<T>(name: T, ty: TypeRef) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            args: Vec::new(),
            arg_index: RapidHashMap::new(),
            ty,
            is_deprecated: false,
            deprecation_reason: None,
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }

    pub(crate) fn argument(mut self, arg: InputValueDef) -> Self {
        if let Some(&idx) = self.arg_index.get(&arg.name) {
            self.args[idx] = arg;
        } else {
            let idx = self.args.len();
            self.arg_index.insert(arg.name.clone(), idx);
            self.args.push(arg);
        }
        self
    }

    pub(crate) fn arg(&self, name: &str) -> Option<&InputValueDef> {
        self.arg_index.get(name).map(|&idx| &self.args[idx])
    }
}

/// A value of an enum type (`__EnumValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnumValueDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) is_deprecated: bool,
    pub(crate) deprecation_reason: Option<String>,
}

impl EnumValueDef {
    pub(crate) fn new<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            is_deprecated: false,
            deprecation_reason: None,
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScalarDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) specified_by_url: Option<String>,
}

impl ScalarDef {
    pub(crate) fn new<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            specified_by_url: None,
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObjectDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) fields: Vec<FieldDef>,
    field_index: RapidHashMap<String, usize>,
}

impl ObjectDef {
    pub(crate) fn new<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            fields: Vec::new(),
            field_index: RapidHashMap::new(),
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }

    pub(crate) fn field(mut self, field: FieldDef) -> Self {
        if let Some(&idx) = self.field_index.get(&field.name) {
            self.fields[idx] = field;
        } else {
            let idx = self.fields.len();
            self.field_index.insert(field.name.clone(), idx);
            self.fields.push(field);
        }
        self
    }

    pub(crate) fn field_by_name(&self, name: &str) -> Option<&FieldDef> {
        self.field_index.get(name).map(|&idx| &self.fields[idx])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnumDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) values: Vec<EnumValueDef>,
    value_index: RapidHashMap<String, usize>,
}

impl EnumDef {
    pub(crate) fn new<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            values: Vec::new(),
            value_index: RapidHashMap::new(),
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }

    pub(crate) fn item(mut self, item: EnumValueDef) -> Self {
        if let Some(&idx) = self.value_index.get(&item.name) {
            self.values[idx] = item;
        } else {
            let idx = self.values.len();
            self.value_index.insert(item.name.clone(), idx);
            self.values.push(item);
        }
        self
    }

    pub(crate) fn contains_value(&self, name: &str) -> bool {
        self.value_index.contains_key(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputObjectDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) input_fields: Vec<InputValueDef>,
    field_index: RapidHashMap<String, usize>,
}

impl InputObjectDef {
    pub(crate) fn new<T>(name: T) -> Self
    where
        T: Into<String>,
    {
        Self {
            name: name.into(),
            description: None,
            input_fields: Vec::new(),
            field_index: RapidHashMap::new(),
        }
    }

    pub(crate) fn description<T>(mut self, description: T) -> Self
    where
        T: Into<String>,
    {
        self.description = Some(description.into());
        self
    }

    pub(crate) fn field(mut self, field: InputValueDef) -> Self {
        if let Some(&idx) = self.field_index.get(&field.name) {
            self.input_fields[idx] = field;
        } else {
            let idx = self.input_fields.len();
            self.field_index.insert(field.name.clone(), idx);
            self.input_fields.push(field);
        }
        self
    }

    pub(crate) fn input_field(&self, name: &str) -> Option<&InputValueDef> {
        self.field_index
            .get(name)
            .map(|&idx| &self.input_fields[idx])
    }
}

/// A named GraphQL type definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TypeDef {
    Scalar(ScalarDef),
    Object(ObjectDef),
    Enum(EnumDef),
    InputObject(InputObjectDef),
}

impl TypeDef {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Scalar(t) => &t.name,
            Self::Object(t) => &t.name,
            Self::Enum(t) => &t.name,
            Self::InputObject(t) => &t.name,
        }
    }

    pub(crate) fn kind(&self) -> TypeKind {
        match self {
            Self::Scalar(_) => TypeKind::Scalar,
            Self::Object(_) => TypeKind::Object,
            Self::Enum(_) => TypeKind::Enum,
            Self::InputObject(_) => TypeKind::InputObject,
        }
    }

    pub(crate) fn description(&self) -> Option<&str> {
        match self {
            Self::Scalar(t) => t.description.as_deref(),
            Self::Object(t) => t.description.as_deref(),
            Self::Enum(t) => t.description.as_deref(),
            Self::InputObject(t) => t.description.as_deref(),
        }
    }

    pub(crate) fn is_input_type(&self) -> bool {
        matches!(self, Self::Scalar(_) | Self::Enum(_) | Self::InputObject(_))
    }

    pub(crate) fn is_output_type(&self) -> bool {
        matches!(self, Self::Scalar(_) | Self::Object(_) | Self::Enum(_))
    }

    pub(crate) fn field_by_name(&self, name: &str) -> Option<&FieldDef> {
        match self {
            Self::Object(obj) => obj.field_by_name(name),
            _ => None,
        }
    }
}

impl From<ScalarDef> for TypeDef {
    fn from(value: ScalarDef) -> Self {
        Self::Scalar(value)
    }
}

impl From<ObjectDef> for TypeDef {
    fn from(value: ObjectDef) -> Self {
        Self::Object(value)
    }
}

impl From<EnumDef> for TypeDef {
    fn from(value: EnumDef) -> Self {
        Self::Enum(value)
    }
}

impl From<InputObjectDef> for TypeDef {
    fn from(value: InputObjectDef) -> Self {
        Self::InputObject(value)
    }
}

/// A GraphQL directive definition (`__Directive`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectiveDef {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) locations: Vec<DirectiveLocation>,
    pub(crate) args: Vec<InputValueDef>,
    pub(crate) is_repeatable: bool,
}

impl DirectiveDef {
    pub(crate) fn arg(&self, name: &str) -> Option<&InputValueDef> {
        self.args.iter().find(|arg| arg.name == name)
    }
}
