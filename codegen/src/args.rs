// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt;

use proc_macro2::TokenStream;
use quote::format_ident;
use syn::{Expr, GenericParam, Generics, Ident, Lit, LitBool, LitStr, Meta, Path, Type};

use crate::{
    Mode,
    attrs::{Data, Error, Fields, FromMeta, Ignored, NestedMeta, Result, attributes, read_choice},
    case,
    federation::{self, Federation, ListSize},
    item::{self, Docs, Item, Ty},
    utils::Text,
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
        input_name_suffix: Option<LitStr>,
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

impl Deprecation {
    fn is_set(&self) -> bool {
        matches!(self, Self::Deprecated { .. })
    }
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

/// Whether an object or a field of one says with `shared = false` that it is not the same for
/// all subscribers. It is so by default, and nothing says that it is.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unshared(pub bool);

impl FromMeta for Unshared {
    fn from_word() -> Result<Self> {
        Self::from_bool(true)
    }

    fn from_bool(shared: bool) -> Result<Self> {
        match shared {
            true => Err(Error::list(
                "`shared` is for a field of a `#[Subscription]`. An object or a field of one can \
                 only have `shared = false`",
            )),
            false => Ok(Unshared(true)),
        }
    }
}

/// Why a field is marked as one that is not the same for all subscribers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// It or its type says so.
    Unshared,
    /// A guard is asked before it.
    Guarded,
}

impl Unshared {
    /// How a field is marked. None is without the feature `shared-subscriptions`, as nothing
    /// would read it.
    pub fn marks(self, of_type: Self, is_guarded: bool, mode: Mode) -> Option<Mark> {
        if !cfg!(feature = "shared-subscriptions") || mode != Mode::Full {
            return None;
        }
        match self.0 || of_type.0 {
            true => Some(Mark::Unshared),
            false => is_guarded.then_some(Mark::Guarded),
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
    pub struct SimpleObjectField from field: item::Field {
        ident: Option<Ident> = field.ident,
        ty: Ty = field.ty,
        vis: TokenStream = field.vis,
        attrs: Docs = field.attrs.docs,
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
        skip_object_guard: bool,
        visible: Option<Visible>,
        process_with: Option<Expr>,
        // for InputObject
        default: Option<DefaultValue>,
        default_with: Option<LitStr>,
        validator: Option<Validators>,
        flatten: bool,
        secret: bool,
        complexity: Option<Expr>,
        unshared("shared"): Unshared,
        authenticated: bool,
        override_label: Option<String>,
        cost: Option<i32>,
        list_size: Option<ListSize>,
    }
    many {
        tags("tag"): String,
        derived: DerivedField,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        cache_tag: String,
    }
}

impl SimpleObjectField {
    /// Whether it has something that only the derive macro of an input object
    /// reads.
    fn is_for_input(&self) -> bool {
        self.validator.is_some()
            || self.default.is_some()
            || self.default_with.is_some()
            || self.process_with.is_some()
            || self.secret
    }
}

attributes! {
    pub struct SimpleObject from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<Ignored, SimpleObjectField> = input.body }
    one {
        internal: bool,
        /// Generates a getter per field, `fn field(&self, ctx) -> impl Future`,
        /// as an interface needs on the types implementing it.
        getters: bool,
        complex: bool,
        name: Option<String>,
        name_type: bool,
        rename_fields: Option<RenameRule>,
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
        input_name_suffix: Option<LitStr>,
        guard: Option<Expr>,
        unshared("shared"): Unshared,
        crate_path("crate"): Option<Path>,
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        cache_tag: String,
        context: String,
    }
}

impl SimpleObject {
    /// What has something that only the derive macro of an input object reads.
    pub fn for_input(&self) -> Option<&Ident> {
        let Data::Struct(all) = &self.data else {
            return None;
        };
        let reads =
            |field: &&SimpleObjectField| field.is_for_input() && !(field.skip || field.skip_input);
        let field = all.fields.iter().find(reads);
        field.and_then(|field| field.ident.as_ref()).or(for_input(
            &self.ident,
            self.input_name.is_some() || self.input_name_suffix.is_some(),
            &self.concretes,
        ))
    }
}

/// The type, if a name is given to it as an input type.
fn for_input<'a>(
    ident: &'a Ident,
    is_named: bool,
    concretes: &[ConcreteType],
) -> Option<&'a Ident> {
    let named = is_named || concretes.iter().any(ConcreteType::is_for_input);
    named.then_some(ident)
}

/// The name of a type as an input type: `input_name`, or `name` with the suffix, if one of
/// these is given.
pub fn input_name(
    input_name: Option<&String>,
    suffix: Option<&LitStr>,
    name: impl FnOnce() -> String,
) -> syn::Result<String> {
    match (input_name, suffix) {
        (Some(_), Some(suffix)) => Err(syn::Error::new_spanned(
            suffix,
            "`input_name` is the whole name, so `input_name_suffix` cannot be there as well.",
        )),
        (Some(name), None) => Ok(name.clone()),
        (None, Some(suffix)) => Ok(name() + &suffix.value()),
        (None, None) => Ok(name()),
    }
}

/// Refuses a suffix for a name that only the type knows.
pub fn refuse_suffix_of_name_type(name_type: bool, suffix: Option<&LitStr>) -> syn::Result<()> {
    match suffix.filter(|_| name_type) {
        Some(suffix) => Err(syn::Error::new_spanned(
            suffix,
            "With `name_type` the name is that of `TypeName`, which has no suffix.",
        )),
        None => Ok(()),
    }
}

impl ConcreteType {
    /// The attribute that only the derive macro of an input object reads, if it has one.
    pub fn for_input(&self) -> Option<&'static str> {
        let suffix = self.input_name_suffix.as_ref().map(|_| "input_name_suffix");
        self.input_name.as_ref().map(|_| "input_name").or(suffix)
    }

    /// Whether it has something that only the derive macro of an input object reads.
    fn is_for_input(&self) -> bool {
        self.for_input().is_some()
    }

    /// Its name as an input type. The `suffix` is that of the generic type.
    pub fn name_as_input(&self, suffix: Option<&LitStr>) -> syn::Result<String> {
        let own = self.input_name_suffix.as_ref();
        let suffix = own.or(suffix.filter(|_| self.input_name.is_none()));
        input_name(self.input_name.as_ref(), suffix, || self.name.clone())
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
        flatten: bool,
        cost: Option<i32>,
        from_context: Option<String>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

/// The first of these that has been set.
fn first_set(all: &[(&'static str, bool)]) -> Option<&'static str> {
    all.iter()
        .find(|(_, is_set)| *is_set)
        .map(|(name, _)| *name)
}

impl Argument {
    /// What an entity resolver does nothing with, as its arguments are not in the schema.
    pub fn unused_by_entity(&self) -> Option<&'static str> {
        first_set(&[
            ("desc", self.desc.is_some()),
            ("default", self.default.is_some()),
            ("default_with", self.default_with.is_some()),
            ("visible", self.visible.is_some()),
            ("inaccessible", self.inaccessible),
            ("deprecation", self.deprecation.is_set()),
            ("tag", !self.tags.is_empty()),
            ("directive", !self.directives.is_empty()),
            ("flatten", self.flatten),
            ("cost", self.cost.is_some()),
            ("from_context", self.from_context.is_some()),
        ])
    }

    /// Refuses what is about an argument, for one that is not in the schema itself: the
    /// fields of its type are.
    pub fn check_flatten(&self, ident: &Ident, ty: &Type) -> syn::Result<()> {
        if !self.flatten {
            return Ok(());
        }
        if Text::of(ty).is_some() {
            let message = "Only an input object has fields that can be flattened.";
            return Err(syn::Error::new_spanned(ty, message));
        }
        let unused = first_set(&[
            ("name", self.name.is_some()),
            ("desc", self.desc.is_some()),
            ("default", self.default.is_some()),
            ("default_with", self.default_with.is_some()),
            ("visible", self.visible.is_some()),
            ("inaccessible", self.inaccessible),
            ("deprecation", self.deprecation.is_set()),
            ("tag", !self.tags.is_empty()),
            ("directive", !self.directives.is_empty()),
            ("cost", self.cost.is_some()),
            ("from_context", self.from_context.is_some()),
        ]);
        match unused {
            Some(name) => Err(no_use_flattened(ident, name)),
            None => Ok(()),
        }
    }
}

fn no_use_flattened(at: &Ident, name: &str) -> syn::Error {
    let message = format!(
        "An argument with `flatten` has no use for `{name}`: the fields of its type are in the \
         schema instead of it."
    );
    syn::Error::new_spanned(at, message)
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
        unshared("shared"): Unshared,
        crate_path("crate"): Option<Path>,
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        cache_tag: String,
        context: String,
    }
}

attributes! {
    #[derive(Default)]
    pub struct ObjectField from list
    one {
        skip: bool,
        // for Object
        entity: bool,
        // for ComplexObject
        batch: bool,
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
        skip_object_guard: bool,
        visible: Option<Visible>,
        complexity: Option<Expr>,
        flatten: bool,
        unshared("shared"): Unshared,
        authenticated: bool,
        override_label: Option<String>,
        cost: Option<i32>,
        list_size: Option<ListSize>,
    }
    many {
        tags("tag"): String,
        derived: DerivedField,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        cache_tag: String,
    }
}

impl ObjectField {
    /// What an entity resolver does nothing with, as it is not in the schema.
    pub fn unused_by_entity(&self) -> Option<&'static str> {
        let cache = &self.cache_control;
        first_set(&[
            ("skip", self.skip),
            ("name", self.name.is_some()),
            ("deprecation", self.deprecation.is_set()),
            (
                "cache_control",
                cache.public.is_some()
                    || cache.private
                    || cache.no_cache
                    || cache.max_age.is_some(),
            ),
            ("external", self.external),
            ("provides", self.provides.is_some()),
            ("requires", self.requires.is_some()),
            ("shareable", self.shareable),
            ("inaccessible", self.inaccessible),
            ("override_from", self.override_from.is_some()),
            ("visible", self.visible.is_some()),
            ("complexity", self.complexity.is_some()),
            ("flatten", self.flatten),
            ("shared", self.unshared.0),
            ("tag", !self.tags.is_empty()),
            ("directive", !self.directives.is_empty()),
            ("requires_scopes", !self.requires_scopes.is_empty()),
            ("authenticated", self.authenticated),
            ("policy", !self.policy.is_empty()),
            ("override_label", self.override_label.is_some()),
            ("cost", self.cost.is_some()),
            ("list_size", self.list_size.is_some()),
            ("cache_tag", !self.cache_tag.is_empty()),
        ])
    }
}

attributes! {
    /// Derivied fields arguments: are used to generate derivied fields.
    #[derive(Clone)]
    pub struct DerivedField from list
    needs {
        name: Ident,
        into: String,
    }
    one {
        with: Option<Path>,
        owned: Option<bool>,
    }
}

attributes! {
    pub struct Enum from input: Item {
        ident: Ident = input.ident,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<EnumItem, Ignored> = input.body }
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
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
    }
}

attributes! {
    pub struct EnumItem from variant: item::Variant {
        ident: Ident = variant.ident,
        attrs: Docs = variant.attrs.docs,
        numbered: bool = variant.numbered,
    }
    body { fields: Fields<Ignored> = variant.fields }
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
    pub struct Union from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<UnionItem, Ignored> = input.body }
    one {
        internal: bool,
        name: Option<String>,
        name_type: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        // for OneofObject
        input_name: Option<String>,
        input_name_suffix: Option<LitStr>,
        crate_path("crate"): Option<Path>,
    }
    many {
        tags("tag"): String,
        concretes("concrete"): ConcreteType,
        directives("directive"): Expr,
        context: String,
    }
}

impl Union {
    /// The type, if it has something that only the derive macro of an input object
    /// reads.
    pub fn for_input(&self) -> Option<&Ident> {
        for_input(
            &self.ident,
            self.input_name.is_some() || self.input_name_suffix.is_some(),
            &self.concretes,
        )
    }
}

attributes! {
    pub struct UnionItem from variant: item::Variant {
        ident: Ident = variant.ident,
    }
    body { fields: Fields<Ty> = variant.fields }
    one {
        flatten: bool,
    }
    many {}
}

attributes! {
    pub struct InputObjectField from field: item::Field {
        ident: Option<Ident> = field.ident,
        ty: Ty = field.ty,
        attrs: Docs = field.attrs.docs,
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
        guard: Option<Expr>,
        // for SimpleObject
        skip_output: bool,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        shareable: bool,
        deprecation: Deprecation,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct InputObject from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<Ignored, InputObjectField> = input.body }
    one {
        internal: bool,
        /// Belongs to `SimpleObject`, accepted here so a type can derive both.
        getters: bool,
        name: Option<String>,
        name_type: bool,
        input_name: Option<String>,
        input_name_suffix: Option<LitStr>,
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

impl InputObject {
    /// What has something that only the derive macro of an output object reads.
    pub fn for_output(&self) -> Option<&Ident> {
        let Data::Struct(all) = &self.data else {
            return None;
        };
        let reads = |field: &&InputObjectField| {
            (field.skip_output || field.shareable) && !(field.skip || field.skip_input)
        };
        let field = all.fields.iter().find(reads);
        field
            .and_then(|field| field.ident.as_ref())
            .or((self.getters || self.complex || self.shareable).then_some(&self.ident))
    }
}

attributes! {
    pub struct OneofObjectField from variant: item::Variant {
        ident: Ident = variant.ident,
        attrs: Docs = variant.attrs.docs,
    }
    body { fields: Fields<Ty> = variant.fields }
    one {
        name: Option<String>,
        validator: Option<Validators>,
        guard: Option<Expr>,
        visible: Option<Visible>,
        inaccessible: bool,
        secret: bool,
        deprecation: Deprecation,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct OneofObject from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<OneofObjectField, Ignored> = input.body }
    one {
        internal: bool,
        name: Option<String>,
        input_name: Option<String>,
        input_name_suffix: Option<LitStr>,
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
        flatten: bool,
        cost: Option<i32>,
        from_context: Option<String>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
    }
}

impl InterfaceFieldArgument {
    /// See [`Argument::check_flatten`]. The name says which argument it is.
    pub fn check_flatten(&self, interface: &Ident) -> syn::Result<()> {
        let unused = first_set(&[
            ("desc", self.desc.is_some()),
            ("default", self.default.is_some()),
            ("default_with", self.default_with.is_some()),
            ("visible", self.visible.is_some()),
            ("inaccessible", self.inaccessible),
            ("deprecation", self.deprecation.is_set()),
            ("tag", !self.tags.is_empty()),
            ("directive", !self.directives.is_empty()),
            ("cost", self.cost.is_some()),
            ("from_context", self.from_context.is_some()),
        ]);
        match unused.filter(|_| self.flatten) {
            Some(name) => Err(no_use_flattened(interface, name)),
            None => Ok(()),
        }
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
        authenticated: bool,
    }
    many {
        args("arg"): InterfaceFieldArgument,
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
    }
}

attributes! {
    pub struct InterfaceMember from variant: item::Variant {
        ident: Ident = variant.ident,
    }
    body { fields: Fields<Ty> = variant.fields }
    // The enum may be a `OneofObject` too.
    refuses federation::NOT_OF_VARIANTS;
}

attributes! {
    pub struct Interface from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<InterfaceMember, Ignored> = input.body }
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
        input_name_suffix: Option<LitStr>,
        crate_path("crate"): Option<Path>,
        authenticated: bool,
    }
    many {
        fields("field"): InterfaceField,
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        context: String,
    }
}

impl Interface {
    /// The type, if it has something that only the derive macro of an input object
    /// reads.
    pub fn for_input(&self) -> Option<&Ident> {
        for_input(
            &self.ident,
            self.input_name.is_some() || self.input_name_suffix.is_some(),
            &[],
        )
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
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        requires_scopes: String,
        directives("directive"): Expr,
        policy: String,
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
    pub struct SubscriptionField from list
    one {
        skip: bool,
        name: Option<String>,
        deprecation: Deprecation,
        guard: Option<Expr>,
        skip_object_guard: bool,
        visible: Option<Visible>,
        complexity: Option<Expr>,
        shared: bool,
    }
    many {
        directives("directive"): Expr,
    }
}

attributes! {
    pub struct MergedObjectField from field: item::Field {
        ident: Option<Ident> = field.ident,
        ty: Ty = field.ty,
    }
    refuses federation::NAMES;
}

attributes! {
    pub struct MergedObject from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<Ignored, MergedObjectField> = input.body }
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
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        directives("directive"): Expr,
        requires_scopes: String,
        policy: String,
        cache_tag: String,
        context: String,
    }
}

attributes! {
    pub struct MergedSubscriptionField from field: item::Field {
        ident: Option<Ident> = field.ident,
        ty: Ty = field.ty,
    }
    refuses federation::NAMES;
}

attributes! {
    pub struct MergedSubscription from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<Ignored, MergedSubscriptionField> = input.body }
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

            /// The name that it is read from.
            #[allow(dead_code)]
            fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => $key,)*
                }
            }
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
    pub struct Description from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    // The others are for the other derive macros of the type.
    any {
        internal: bool,
        crate_path("crate"): Option<Path>,
    }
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
    pub struct NewType from input: Item {
        ident: Ident = input.ident,
        generics: Generics = input.generics,
        attrs: Docs = input.attrs.docs,
    }
    body { data: Data<Ignored, Ty> = input.body }
    one {
        internal: bool,
        name: NewTypeName,
        visible: Option<Visible>,
        inaccessible: bool,
        specified_by_url: Option<String>,
        crate_path("crate"): Option<Path>,
        authenticated: bool,
        cost: Option<i32>,
    }
    many {
        tags("tag"): String,
        requires_scopes: String,
        policy: String,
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
        unshared("shared"): Unshared,
        crate_path("crate"): Option<Path>,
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
        deprecation: Deprecation,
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
        deprecation: Deprecation,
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
        Union = "Union",
    }
}

impl fmt::Display for TypeDirectiveLocation {
    /// The name of the location in a schema.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&RenameRule::ScreamingSnake.rename(self.key()))
    }
}

impl TypeDirectiveLocation {
    pub fn location_trait_identifier(&self) -> Ident {
        format_ident!("Directive_At_{}", self.to_string())
    }
}

/// What the attributes say of the directives of federation that few things have.
macro_rules! federated {
    ($($name:ident { $($part:ident: $value:ident,)* })*) => {$(
        impl $name {
            pub fn federation(&self) -> Federation<'_> {
                Federation {
                    $($part: federated!(@$value self $part),)*
                    ..Federation::default()
                }
            }
        }
    )*};
    (@copy $this:ident $part:ident) => { $this.$part };
    (@list $this:ident $part:ident) => { &$this.$part };
    (@text $this:ident $part:ident) => { $this.$part.as_deref() };
    (@reference $this:ident $part:ident) => { $this.$part.as_ref() };
}

federated! {
    SimpleObjectField {
        authenticated: copy, policy: list, override_label: text, cost: copy,
        list_size: reference, cache_tag: list,
    }
    ObjectField {
        authenticated: copy, policy: list, override_label: text, cost: copy,
        list_size: reference, cache_tag: list,
    }
    InterfaceField { authenticated: copy, policy: list, }
    SimpleObject { authenticated: copy, policy: list, cost: copy, cache_tag: list, context: list, }
    Object { authenticated: copy, policy: list, cost: copy, cache_tag: list, context: list, }
    InterfaceFieldArgument { cost: copy, from_context: text, }
    Interface { authenticated: copy, policy: list, context: list, }
    MergedObject {
        authenticated: copy, policy: list, cost: copy, cache_tag: list, context: list,
    }
    NewType { authenticated: copy, policy: list, cost: copy, }
    Union { context: list, }
    Enum { authenticated: copy, policy: list, cost: copy, }
    Scalar { authenticated: copy, policy: list, cost: copy, }
    Argument { cost: copy, from_context: text, }
    InputObjectField { cost: copy, }
    OneofObjectField { cost: copy, }
}
