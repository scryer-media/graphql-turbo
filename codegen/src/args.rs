#![allow(dead_code)]

use std::fmt;

use quote::format_ident;
use syn::{
    Attribute, Expr, GenericParam, Generics, Ident, Lit, LitBool, LitStr, Meta, Path, Type,
    Visibility,
};

use crate::{
    attrs::{
        Data, Error, Fields, FromMeta, Ignored, NestedMeta, Result, attributes, docs, read_choice,
    },
    case,
    validators::Validators,
};

attributes! {
    #[derive(Clone, Default)]
    pub struct CacheControl from list
    one {
        public: Option<bool>,
        private: bool,
        no_cache: bool,
        max_age: Option<usize>,
    }
}

impl CacheControl {
    pub fn is_public(&self) -> bool {
        !self.private && self.public.unwrap_or(true)
    }
}

pub enum DefaultValue {
    Default,
    Value(Lit),
}

impl FromMeta for DefaultValue {
    fn from_word() -> Result<Self> {
        Ok(DefaultValue::Default)
    }

    fn from_value(value: &Lit) -> Result<Self> {
        Ok(DefaultValue::Value(value.clone()))
    }
}

#[derive(Clone)]
pub enum Visible {
    None,
    HiddenAlways,
    FnName(Path),
}

impl FromMeta for Visible {
    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Bool(LitBool { value: true, .. }) => Ok(Visible::None),
            Lit::Bool(LitBool { value: false, .. }) => Ok(Visible::HiddenAlways),
            Lit::Str(str) => Ok(Visible::FnName(syn::parse_str::<Path>(&str.value())?)),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

pub struct PathList(pub Vec<Path>);

impl FromMeta for PathList {
    fn from_list(items: &[NestedMeta]) -> Result<Self> {
        let mut res = Vec::new();
        for item in items {
            match item {
                NestedMeta::Meta(Meta::Path(p)) => res.push(p.clone()),
                NestedMeta::Lit(Lit::Str(s)) => res.push(
                    syn::parse_str::<Path>(&s.value())
                        .map_err(|_| Error::invalid_path(s.value()))?,
                ),
                _ => return Err(Error::list("Invalid path list")),
            }
        }
        Ok(PathList(res))
    }
}

#[derive(Default)]
pub struct GenericParamList(pub Vec<GenericParam>);

impl FromMeta for GenericParamList {
    fn from_list(items: &[NestedMeta]) -> Result<Self> {
        let mut res = Vec::new();
        for item in items {
            match item {
                NestedMeta::Lit(Lit::Str(s)) => res.push(
                    syn::parse_str::<GenericParam>(&s.value())
                        .map_err(|_| Error::invalid_generic_param(s.value()))?,
                ),
                _ => return Err(Error::list("Invalid GenericParamList")),
            }
        }
        Ok(GenericParamList(res))
    }
}

attributes! {
    pub struct ConcreteType from list
    needs {
        name: String,
        params: PathList,
    }
    one {
        input_name: Option<String>,
        bounds: GenericParamList,
    }
}

#[derive(Debug, Clone, Default)]
pub enum Deprecation {
    #[default]
    NoDeprecated,
    Deprecated {
        reason: Option<String>,
    },
}

impl FromMeta for Deprecation {
    fn from_word() -> Result<Self> {
        Ok(Deprecation::Deprecated { reason: None })
    }

    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Bool(LitBool { value: true, .. }) => Ok(Deprecation::Deprecated { reason: None }),
            Lit::Bool(LitBool { value: false, .. }) => Ok(Deprecation::NoDeprecated),
            Lit::Str(str) => Ok(Deprecation::Deprecated {
                reason: Some(str.value()),
            }),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub enum Resolvability {
    #[default]
    Resolvable,
    Unresolvable {
        key: Option<String>,
    },
}

impl FromMeta for Resolvability {
    fn from_word() -> Result<Self> {
        Ok(Resolvability::Unresolvable { key: None })
    }

    fn from_value(value: &Lit) -> Result<Self> {
        match value {
            Lit::Bool(LitBool { value: true, .. }) => Ok(Resolvability::Unresolvable { key: None }),
            Lit::Bool(LitBool { value: false, .. }) => Ok(Resolvability::Resolvable),
            Lit::Str(str) => Ok(Resolvability::Unresolvable {
                key: Some(str.value()),
            }),
            _ => Err(Error::unexpected_lit(value)),
        }
    }
}

attributes! {
    pub struct SimpleObjectField from field: syn::Field {
        ident: Option<Ident> = field.ident.clone(),
        ty: Type = field.ty.clone(),
        vis: Visibility = field.vis.clone(),
        attrs: Vec<Attribute> = docs(&field.attrs),
    }
    one {
        skip: bool,
        skip_output: bool,
        // for InputObject
        skip_input: bool,
        name: Option<String>,
        deprecation: Deprecation,
        owned: bool,
        cache_control: CacheControl,
        external: bool,
        provides: Option<String>,
        requires: Option<String>,
        shareable: bool,
        inaccessible: bool,
        override_from: Option<String>,
        guard: Option<Expr>,
        visible: Option<Visible>,
        process_with: Option<Expr>,
        // for InputObject
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        validator: Option<Validators>,
        flatten: bool,
        secret: bool,
        complexity: Option<Expr>,
    }
    many {
        tags("tag"): String,
        derived: DerivedField,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    pub struct SimpleObject from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<Ignored, SimpleObjectField> = &input.data }
    one {
        internal: bool,
        /// Generates a getter per field, `fn field(&self, ctx) -> impl Future`,
        /// as an interface needs on the types implementing it.
        getters: bool,
        fake: bool,
        complex: bool,
        name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
        rename_args: Option<RenameRule>,
        cache_control: CacheControl,
        extends: bool,
        shareable: bool,
        inaccessible: bool,
        interface_object: bool,
        visible: Option<Visible>,
        serial: bool,
        resolvability("unresolvable"): Resolvability,
        // for InputObject
        input_name: Option<String>,
        guard: Option<Expr>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct Argument from list
    one {
        name: Option<String>,
        desc: Option<String>,
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        validator: Option<Validators>,
        process_with: Option<Expr>,
        // for entity
        key: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        deprecation: Deprecation,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    #[derive(Default)]
    pub struct Object from list
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
        rename_args: Option<RenameRule>,
        cache_control: CacheControl,
        extends: bool,
        shareable: bool,
        inaccessible: bool,
        interface_object: bool,
        use_type_description: bool,
        visible: Option<Visible>,
        serial: bool,
        resolvability("unresolvable"): Resolvability,
        guard: Option<Expr>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct ObjectField from list
    one {
        skip: bool,
        entity: bool,
        name: Option<String>,
        deprecation: Deprecation,
        cache_control: CacheControl,
        external: bool,
        provides: Option<String>,
        requires: Option<String>,
        shareable: bool,
        inaccessible: bool,
        override_from: Option<String>,
        guard: Option<Expr>,
        visible: Option<Visible>,
        complexity: Option<Expr>,
        flatten: bool,
    }
    many {
        tags("tag"): String,
        derived: DerivedField,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    /// Derivied fields arguments: are used to generate derivied fields.
    #[derive(Default, Clone)]
    pub struct DerivedField from list
    one {
        name: Option<Ident>,
        into: Option<String>,
        with: Option<Path>,
        owned: Option<bool>,
    }
}

attributes! {
    pub struct Enum from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<EnumItem, Ignored> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        display: bool,
        name_type: bool,
        rename_items: Option<RenameRule>,
        remote: Option<Type>,
        visible: Option<Visible>,
        inaccessible: bool,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    pub struct EnumItem from variant: syn::Variant {
        ident: Ident = variant.ident.clone(),
        attrs: Vec<Attribute> = docs(&variant.attrs),
    }
    body { fields: Fields<Ignored> = &variant.fields }
    one {
        name: Option<String>,
        deprecation: Deprecation,
        visible: Option<Visible>,
        inaccessible: bool,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct Union from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<UnionItem, Ignored> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        // for OneofObject
        input_name: Option<String>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
    }
}

attributes! {
    pub struct UnionItem from variant: syn::Variant {
        ident: Ident = variant.ident.clone(),
    }
    body { fields: Fields<syn::Type> = &variant.fields }
    one {
        flatten: bool,
    }
    many {}
}

attributes! {
    pub struct InputObjectField from field: syn::Field {
        ident: Option<Ident> = field.ident.clone(),
        ty: Type = field.ty.clone(),
        vis: Visibility = field.vis.clone(),
        attrs: Vec<Attribute> = docs(&field.attrs),
    }
    one {
        name: Option<String>,
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        validator: Option<Validators>,
        flatten: bool,
        skip: bool,
        skip_input: bool,
        process_with: Option<Expr>,
        // for SimpleObject
        skip_output: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        shareable: bool,
        deprecation: Deprecation,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct InputObject from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<Ignored, InputObjectField> = &input.data }
    one {
        internal: bool,
        /// Belongs to `SimpleObject`, accepted here so a type can derive both.
        #[allow(dead_code)]
        getters: bool,
        name: Option<String>,
        name_type: bool,
        input_name: Option<String>,
        rename_fields: Option<RenameRule>,
        visible: Option<Visible>,
        inaccessible: bool,
        validator: Option<Expr>,
        // for SimpleObject
        complex: bool,
        shareable: bool,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct OneofObjectField from variant: syn::Variant {
        ident: Ident = variant.ident.clone(),
        attrs: Vec<Attribute> = docs(&variant.attrs),
    }
    body { fields: Fields<syn::Type> = &variant.fields }
    one {
        name: Option<String>,
        validator: Option<Validators>,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        deprecation: Deprecation,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct OneofObject from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<OneofObjectField, Ignored> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        input_name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
        visible: Option<Visible>,
        inaccessible: bool,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        // for Interface
        fields("field"): InterfaceField,
    }
}

attributes! {
    pub struct InterfaceFieldArgument from list
    needs {
        name: String,
        ty: Type,
    }
    one {
        desc: Option<String>,
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        deprecation: Deprecation,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

/// The name of the field of an interface.
pub struct FieldName(String);

impl FromMeta for FieldName {
    fn from_string(value: &str) -> Result<Self> {
        Ok(FieldName(value.to_owned()))
    }
}

impl std::ops::Deref for FieldName {
    type Target = String;

    fn deref(&self) -> &String {
        &self.0
    }
}

impl AsRef<String> for FieldName {
    fn as_ref(&self) -> &String {
        &self.0
    }
}

attributes! {
    pub struct InterfaceField from list
    needs {
        name: FieldName,
        ty: Type,
    }
    one {
        method: Option<String>,
        desc: Option<String>,
        deprecation: Deprecation,
        external: bool,
        provides: Option<String>,
        requires: Option<String>,
        visible: Option<Visible>,
        inaccessible: bool,
        shareable: bool,
        override_from: Option<String>,
    }
    many {
        args("arg"): InterfaceFieldArgument,
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    pub struct InterfaceMember from variant: syn::Variant {
        ident: Ident = variant.ident.clone(),
    }
    body { fields: Fields<syn::Type> = &variant.fields }
}

attributes! {
    pub struct Interface from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<InterfaceMember, Ignored> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
        rename_args: Option<RenameRule>,
        extends: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        // for OneofObject
        input_name: Option<String>,
        crate_path("crate"): Option<Path>,
    }
    many {
        fields("field"): InterfaceField,
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct Scalar from list
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        use_type_description: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        specified_by_url: Option<String>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        requires_scopes: String,
        directives("directive"): Expr,
    }
}

attributes! {
    #[derive(Default)]
    pub struct Subscription from list
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
        rename_args: Option<RenameRule>,
        use_type_description: bool,
        extends: bool,
        visible: Option<Visible>,
        guard: Option<Expr>,
        crate_path("crate"): Option<Path>,
    }
    many {
        directives("directive"): Expr,
    }
}

attributes! {
    #[derive(Default)]
    pub struct SubscriptionFieldArgument from list
    one {
        name: Option<String>,
        desc: Option<String>,
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        validator: Option<Validators>,
        process_with: Option<Expr>,
        visible: Option<Visible>,
        secret: bool,
        deprecation: Deprecation,
    }
}

attributes! {
    #[derive(Default)]
    pub struct SubscriptionField from list
    one {
        skip: bool,
        name: Option<String>,
        deprecation: Deprecation,
        guard: Option<Expr>,
        visible: Option<Visible>,
        complexity: Option<Expr>,
    }
    many {
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct MergedObjectField from field: syn::Field {
        ty: Type = field.ty.clone(),
    }
}

attributes! {
    pub struct MergedObject from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<Ignored, MergedObjectField> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        cache_control: CacheControl,
        extends: bool,
        shareable: bool,
        inaccessible: bool,
        interface_object: bool,
        visible: Option<Visible>,
        serial: bool,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct MergedSubscriptionField from field: syn::Field {
        ty: Type = field.ty.clone(),
    }
}

attributes! {
    pub struct MergedSubscription from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<Ignored, MergedSubscriptionField> = &input.data }
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        visible: Option<Visible>,
        extends: bool,
        crate_path("crate"): Option<Path>,
    }
    many {}
}

/// Declares an enum that is read from one of a few names, as `argument = "name"`
/// or `argument(name)`.
macro_rules! choice {
    (pub enum $name:ident { $($variant:ident = $key:literal,)* }) => {
        #[derive(Debug, Copy, Clone)]
        pub enum $name {
            $($variant,)*
        }

        impl $name {
            const NAMES: &[&[&str]] = &[&[$($key),*]];
        }

        impl FromMeta for $name {
            fn from_list(items: &[NestedMeta]) -> Result<Self> {
                Self::from_string(&read_choice(items, Self::NAMES)?)
            }

            fn from_string(value: &str) -> Result<Self> {
                match value {
                    $($key => Ok(Self::$variant),)*
                    _ => Err(Error::unknown_value(value.to_owned(), Self::NAMES)),
                }
            }
        }
    };
}

choice! {
    pub enum RenameRule {
        Lower = "lowercase",
        Upper = "UPPERCASE",
        Pascal = "PascalCase",
        Camel = "camelCase",
        Snake = "snake_case",
        ScreamingSnake = "SCREAMING_SNAKE_CASE",
    }
}

impl RenameRule {
    fn rename(&self, name: impl AsRef<str>) -> String {
        match self {
            Self::Lower => name.as_ref().to_lowercase(),
            Self::Upper => name.as_ref().to_uppercase(),
            Self::Pascal => case::pascal(name.as_ref()),
            Self::Camel => case::camel(name.as_ref()),
            Self::Snake => case::snake(name.as_ref()),
            Self::ScreamingSnake => case::screaming_snake(name.as_ref()),
        }
    }
}

#[derive(Debug, Copy, Clone)]
pub enum RenameTarget {
    Type,
    EnumItem,
    Field,
    Argument,
}

impl RenameTarget {
    fn rule(&self) -> RenameRule {
        match self {
            RenameTarget::Type => RenameRule::Pascal,
            RenameTarget::EnumItem => RenameRule::ScreamingSnake,
            RenameTarget::Field => RenameRule::Camel,
            RenameTarget::Argument => RenameRule::Camel,
        }
    }

    pub fn rename(&self, name: impl AsRef<str>) -> String {
        self.rule().rename(name)
    }
}

pub trait RenameRuleExt {
    fn rename(&self, name: impl AsRef<str>, target: RenameTarget) -> String;
}

impl RenameRuleExt for Option<RenameRule> {
    fn rename(&self, name: impl AsRef<str>, target: RenameTarget) -> String {
        self.unwrap_or(target.rule()).rename(name)
    }
}

attributes! {
    pub struct Description from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    one {
        internal: bool,
        crate_path("crate"): Option<Path>,
    }
    many {}
}

#[derive(Debug, Default)]
pub enum NewTypeName {
    New(String),
    Rust,
    #[default]
    Original,
}

impl FromMeta for NewTypeName {
    fn from_word() -> Result<Self> {
        Ok(Self::Rust)
    }

    fn from_string(value: &str) -> Result<Self> {
        Ok(Self::New(value.to_string()))
    }

    fn from_bool(value: bool) -> Result<Self> {
        if value {
            Ok(Self::Rust)
        } else {
            Ok(Self::Original)
        }
    }
}

attributes! {
    pub struct NewType from input: syn::DeriveInput {
        ident: Ident = input.ident.clone(),
        generics: Generics = input.generics.clone(),
        attrs: Vec<Attribute> = docs(&input.attrs),
    }
    body { data: Data<Ignored, syn::Type> = &input.data }
    one {
        internal: bool,
        name: NewTypeName,
        visible: Option<Visible>,
        inaccessible: bool,
        specified_by_url: Option<String>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct ComplexObject from list
    one {
        internal: bool,
        rename_fields: Option<RenameRule>,
        rename_args: Option<RenameRule>,
        guard: Option<Expr>,
        crate_path("crate"): Option<Path>,
    }
}

attributes! {
    #[derive(Default)]
    pub struct ComplexObjectField from list
    one {
        skip: bool,
        name: Option<String>,
        deprecation: Deprecation,
        cache_control: CacheControl,
        external: bool,
        provides: Option<String>,
        requires: Option<String>,
        shareable: bool,
        inaccessible: bool,
        override_from: Option<String>,
        guard: Option<Expr>,
        visible: Option<Visible>,
        complexity: Option<Expr>,
        flatten: bool,
        batch: bool,
    }
    many {
        tags("tag"): String,
        derived: DerivedField,
        directives("directive"): Expr,
        requires_scopes: String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct Directive from list
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        visible: Option<Visible>,
        repeatable: bool,
        rename_args: Option<RenameRule>,
        crate_path("crate"): Option<Path>,
    }
    many {
        locations("location"): DirectiveLocation,
    }
}

choice! {
    pub enum DirectiveLocation {
        Field = "Field",
    }
}

impl fmt::Display for DirectiveLocation {
    /// The name of the location in a schema.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DirectiveLocation::Field => "FIELD",
        })
    }
}

attributes! {
    #[derive(Default)]
    pub struct TypeDirective from list
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        visible: Option<Visible>,
        repeatable: bool,
        rename_args: Option<RenameRule>,
        composable: Option<String>,
        crate_path("crate"): Option<Path>,
    }
    many {
        locations("location"): TypeDirectiveLocation,
    }
}

choice! {
    pub enum TypeDirectiveLocation {
        ArgumentDefinition = "ArgumentDefinition",
        Enum = "Enum",
        EnumValue = "EnumValue",
        FieldDefinition = "FieldDefinition",
        InputFieldDefinition = "InputFieldDefinition",
        Object = "Object",
        InputObject = "InputObject",
        Interface = "Interface",
        Scalar = "Scalar",
    }
}

impl fmt::Display for TypeDirectiveLocation {
    /// The name of the location in a schema.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TypeDirectiveLocation::ArgumentDefinition => "ARGUMENT_DEFINITION",
            TypeDirectiveLocation::Enum => "ENUM",
            TypeDirectiveLocation::EnumValue => "ENUM_VALUE",
            TypeDirectiveLocation::FieldDefinition => "FIELD_DEFINITION",
            TypeDirectiveLocation::InputFieldDefinition => "INPUT_FIELD_DEFINITION",
            TypeDirectiveLocation::Object => "OBJECT",
            TypeDirectiveLocation::InputObject => "INPUT_OBJECT",
            TypeDirectiveLocation::Interface => "INTERFACE",
            TypeDirectiveLocation::Scalar => "SCALAR",
        })
    }
}

impl TypeDirectiveLocation {
    pub fn location_trait_identifier(&self) -> Ident {
        format_ident!("Directive_At_{}", self.to_string())
    }
}
