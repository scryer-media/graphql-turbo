// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Static type descriptions.
//!
//! The derive macros describe each non-generic type as a `static` table (its
//! name, fields, arguments and the types those refer to), and one shared
//! builder here turns the tables into [`MetaType`]s. Before this, every type
//! carried its own `create_type_info` function, so building a schema ran
//! about a thousand separate functions spread over the whole binary. On a cold
//! start each of those pages has to be read from disk first, which made
//! building the schema take 30 times longer than on a warm process. Tables are
//! plain data, packed together, and read by the same few functions.
//!
//! A table refers to the types of its fields through [`TypeRef`], the
//! `TYPE_REF` constant of `OutputType` and `InputType`. A derived type's
//! constant points at its static table. `Option`, lists, `Box`, `Arc`,
//! references and `Result` describe themselves as a wrapper of their inner
//! type's reference. Every other type keeps a function pointer to its own
//! `create_type_info`.

use std::{any::TypeId, borrow::Cow, fmt::Display, marker::PhantomData};

use crate::{
    InputType, OutputType,
    resolver_utils::{
        HeldColumns, ReadColumns,
        layout::{AnyType, Around},
    },
};

use super::{
    CacheControl, ComputeComplexityFn, Deprecation, EnumBuilder, EnumValueDef, FederationDirective,
    Identity, InputObjectBuilder, MetaEnumValue, MetaField, MetaInputValue, MetaType, MetaTypeId,
    MetaTypeName, MetaVisibleFn, ObjectBuilder, Registry, SchemaError, Text, UnionBuilder,
    add_field, add_input_value, enum_value, enum_values, list_name,
};

#[cfg(feature = "resolvers")]
use super::InputGuardFn;
use crate::hash::{IndexMap, IndexSet};

/// A reference to a type's description, as found in a table.
///
/// Two types can refer to each other, so a table can point at a static that
/// points back at it. The compiler refuses that for a constant that holds a
/// plain reference, as it checks what a reference in a constant points at, and
/// goes round in circles. It does not follow the pointer in a [`Kept`].
///
/// What is around the type is in the reference itself, so `Option<T>` and `Vec<T>` have
/// no table of their own, for each of which the compiler would have something to do.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TypeRef {
    table: Kept<TypeTable>,
    /// Two bits for each step, as in [`Wrapper`], and the one that is around all others
    /// first, from the lowest bit on.
    wrappers: u64,
}

/// A `&'static T` that the compiler does not look into.
///
/// It asks of the type of each constant and static whether something in it can change
/// after all. For that it goes through all parts of the type, and does so again each time
/// if one is a reference, since it does not keep the answer then. That was a fifth of what
/// a small type of the derive macros took.
pub(crate) struct Kept<T: 'static>(*const T);

impl<T> Kept<T> {
    pub(crate) const fn new(of: &'static T) -> Self {
        Self(of)
    }

    #[inline]
    pub(crate) const fn get(self) -> &'static T {
        // SAFETY: it is only made of a reference that is there for good.
        unsafe { &*self.0 }
    }
}

impl<T> Clone for Kept<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Kept<T> {}

// SAFETY: it is a shared reference.
unsafe impl<T: Sync> Send for Kept<T> {}
// SAFETY: as above.
unsafe impl<T: Sync> Sync for Kept<T> {}

/// What there is around a type.
#[derive(Clone, Copy)]
enum Wrapper {
    /// It is nullable (`Option<T>`).
    Nullable = 1,
    /// It is a list that is not nullable (`Vec<T>`, slices).
    List = 2,
    /// Its values are secret (`SecretBox<T>`).
    Secret = 3,
}

impl TypeRef {
    /// What a table's `DEFAULT` has, which every field and argument replaces.
    pub(crate) const UNSET: Self = Self::new(const { &TypeTable::code(|_| Text::Borrowed("")) });

    /// Points at a description: a static or a promoted constant.
    #[inline]
    pub const fn new(table: &'static TypeTable) -> Self {
        Self {
            table: Kept::new(table),
            wrappers: 0,
        }
    }

    /// The type registers itself in code. A function, and not in the constant that has it
    /// in one of its branches, which the compiler would make for the others as well.
    pub(crate) const fn input_code<T: InputType>() -> Self {
        Self::new(const { &TypeTable::code(T::create_type_info) })
    }

    /// The same for an output type.
    pub(crate) const fn output_code<T: OutputType + ?Sized>() -> Self {
        Self::new(const { &TypeTable::code(T::create_type_info) })
    }

    /// # Panics
    ///
    /// If there are too many, which makes it an error of the compiler: it is for
    /// constants.
    const fn within(self, wrapper: Wrapper) -> Self {
        assert!(
            self.wrappers >> 62 == 0,
            "a type has more than 32 lists and options around it"
        );
        Self {
            wrappers: self.wrappers << 2 | wrapper as u64,
            ..self
        }
    }

    /// The type of an `Option` of it.
    pub(crate) const fn nullable(self) -> Self {
        self.within(Wrapper::Nullable)
    }

    /// The type of a list of it.
    pub(crate) const fn list(self) -> Self {
        self.within(Wrapper::List)
    }

    /// It with secret values.
    #[cfg(feature = "secrecy")]
    pub(crate) const fn secret(self) -> Self {
        self.within(Wrapper::Secret)
    }

    /// What is around it, and what is in that.
    const fn unwrap(self) -> Option<(Wrapper, Self)> {
        let wrapper = match self.wrappers & 3 {
            0 => return None,
            1 => Wrapper::Nullable,
            2 => Wrapper::List,
            _ => Wrapper::Secret,
        };
        let inner = Self {
            wrappers: self.wrappers >> 2,
            ..self
        };
        Some((wrapper, inner))
    }

    #[cfg(not(feature = "resolvers"))]
    /// The names of its fields, if these are in its table.
    pub(crate) fn field_names(self) -> impl Iterator<Item = &'static str> {
        Texts(self.table().texts).step_by(Inputs::TEXTS)
    }

    /// Whether this refers to a type described by a table.
    pub fn is_desc(self) -> bool {
        self.has_table()
    }

    /// The name in the table, for a type that has one.
    ///
    /// # Panics
    ///
    /// Without a table, which makes it an error of the compiler: it is for constants.
    pub(crate) const fn table_name(self) -> &'static str {
        assert!(
            self.has_table(),
            "an impl of `InputType` or `OutputType` has to have `type_name`"
        );
        self.table().name()
    }

    /// The name of a list of the type, if there is a text of it.
    fn listed(self) -> Option<&'static str> {
        self.has_table().then(|| self.table().listed)
    }

    const fn has_table(self) -> bool {
        self.wrappers == 0 && self.table().code.is_none()
    }

    /// The same reference, and again an error for a type without a table.
    pub(crate) const fn with_table(self) -> Self {
        assert!(
            self.has_table(),
            "an impl of `InputType` or `OutputType` has to have `create_type_info`"
        );
        self
    }

    /// See [`MetaField::sure`].
    pub(crate) fn is_sure(self) -> bool {
        self.is_sure_within(4)
    }

    /// `depth` is how many unions may be in each other. One that has itself in it
    /// is an error elsewhere, and must not go on for ever here.
    fn is_sure_within(self, depth: usize) -> bool {
        let all_sure =
            |types: &[Self]| depth > 0 && types.iter().all(|ty| ty.is_sure_within(depth - 1));
        match &self.table().kind {
            TypeKind::Code => false,
            TypeKind::OneOf(types) => all_sure(types),
            TypeKind::Union(union) => all_sure(union.possible_types),
            _ => true,
        }
    }

    /// Whether a value is secret by its type.
    pub fn is_secret(self) -> bool {
        let mut ty = self;
        while let Some((wrapper, inner)) = ty.unwrap() {
            if matches!(wrapper, Wrapper::Secret) {
                return true;
            }
            ty = inner;
        }
        false
    }

    #[inline]
    const fn table(self) -> &'static TypeTable {
        self.table.get()
    }
}

impl AnyType {
    fn is_sure(self) -> bool {
        match self.around() {
            Around::Nullable(inner) | Around::List(inner) => inner.is_sure(),
            Around::Nothing(ty) => ty.is_sure(),
        }
    }

    fn is_secret(self) -> bool {
        match self.around() {
            Around::Nullable(inner) | Around::List(inner) => inner.is_secret(),
            Around::Nothing(ty) => ty.is_secret(),
        }
    }
}

/// What a [`TypeRef`] points at: a type described by a table, or one that registers
/// itself in code.
///
/// There is one for each type, and the compiler looks into the type of each part of it
/// again for each. So there are few parts, and what is in `kind` is behind a reference,
/// which for most types is to the same constant.
#[doc(hidden)]
pub struct TypeTable {
    /// The name of a list of the type, `[Name!]!`, which has the other names of it in it.
    listed: &'static str,
    /// The Rust type, for the name conflict check.
    rust_typename: &'static str,
    /// Empty if there is none, and [`EMPTY`] if there is one that is empty.
    description: &'static str,
    /// The first two parts of the [`Columns`] of its fields, if it has these here.
    texts: &'static str,
    types: &'static [TypeRef],
    kind: &'static TypeKind,
    /// What registers it and returns its qualified name, if nothing else is here.
    code: Option<Create>,
}

type Create = fn(&mut Registry) -> Text;

// SAFETY: there is nothing in it but shared references and a function, and nothing that
// these lead to can change. The compiler finds that by itself, but takes longer for it
// than for all else it does with a table. `tests::tables_can_be_shared` has it look once.
unsafe impl Sync for TypeTable {}

/// Stands for a description that is there and is empty.
const EMPTY: &str = "\0";

/// What a [`TypeTable`] has for its kind of type.
#[doc(hidden)]
pub enum TypeKind {
    /// A type that registers itself in code.
    Code,
    /// The same for an object of the macros or of this library, whose values are
    /// sure to be of the type that it registers.
    CodeObject,
    /// An interface or a union, which registers itself in code. Its values are of
    /// one of these types, or of one of those that a union among them stands for.
    OneOf(&'static [TypeRef]),
    /// An object, and what some of the fields in the table have.
    Object(&'static [(usize, FieldMore)], &'static ObjectDesc),
    /// One whose fields are elsewhere.
    ObjectOf(ObjectFields, &'static ObjectDesc),
    InputObject(&'static [(usize, InputMore)], &'static InputObjectDesc),
    InputObjectOf(InputFields, &'static InputObjectDesc),
    /// The `TypeId` is that of the enum.
    Enum(EnumValues, &'static EnumDesc, TypeId),
    Union(UnionDesc),
}

impl TypeKind {
    /// An object that has nothing but fields, as most have.
    const PLAIN_OBJECT: &'static Self = &Self::Object(&[], &ObjectDesc::DEFAULT);
    const PLAIN_INPUT: &'static Self = &Self::InputObject(&[], &InputObjectDesc::DEFAULT);

    fn type_id(&self) -> MetaTypeId {
        match self {
            Self::Code | Self::CodeObject | Self::Object(..) | Self::ObjectOf(..) => {
                MetaTypeId::Object
            }
            Self::InputObject(..) | Self::InputObjectOf(..) => MetaTypeId::InputObject,
            Self::Enum(..) => MetaTypeId::Enum,
            Self::OneOf(_) | Self::Union(_) => MetaTypeId::Union,
        }
    }
}

/// The fields of an object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectFields {
    Described(Fields),
    /// Those of a struct, from the table that says where they are.
    Held(HeldColumns),
    /// Those of other objects, which may also say how long the fields may be cached.
    Merged(&'static [TypeRef]),
}

/// The fields of an input object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum InputFields {
    Described(Inputs),
    /// Those of a struct, from the table that says how they are read.
    Read(ReadColumns),
}

/// An object (`Object`, `SimpleObject`), but for its fields. Most have nothing of this.
#[doc(hidden)]
pub struct ObjectDesc {
    /// The fields of its `ComplexObject`, added after its own.
    pub complex: Option<FieldList>,
    pub cache_control: CacheControl,
    pub extends: bool,
    pub shareable: bool,
    pub not_resolvable: bool,
    pub keys: Option<&'static str>,
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub interface_object: bool,
    pub subscription: bool,
    pub tags: &'static [&'static str],
    pub requires_scopes: &'static [&'static str],
    /// Whether the fields in `complex` are not the same for all who may ask for them.
    pub complex_unshared: bool,
    /// The same for a guard that is asked before them.
    pub complex_guarded: bool,
    pub federation: &'static [FederationDirective],
}

impl ObjectDesc {
    /// What an object leaves out.
    pub const DEFAULT: ObjectDesc = ObjectDesc {
        complex: None,
        cache_control: FieldExtra::DEFAULT.cache_control,
        extends: false,
        shareable: false,
        not_resolvable: false,
        keys: None,
        visible: None,
        inaccessible: false,
        interface_object: false,
        subscription: false,
        tags: &[],
        requires_scopes: &[],
        complex_unshared: false,
        complex_guarded: false,
        federation: &[],
    };
}

/// An input object (`InputObject`, `OneofObject`), but for its fields.
#[doc(hidden)]
pub struct InputObjectDesc {
    pub oneof: bool,
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
}

impl InputObjectDesc {
    /// What an input object leaves out.
    pub const DEFAULT: InputObjectDesc = InputObjectDesc {
        oneof: false,
        visible: None,
        inaccessible: false,
        tags: &[],
    };
}

/// The values of an enum.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum EnumValues {
    Described(&'static [EnumValueDef]),
    /// The names of those that have nothing else, and their descriptions. There are
    /// fewer of these if the rest have none.
    Named(&'static [&'static str], &'static [&'static str]),
}

impl EnumValues {
    fn register(self) -> IndexMap<Text, MetaEnumValue> {
        match self {
            Self::Described(values) => enum_values(values),
            Self::Named(names, descriptions) => {
                let descriptions = descriptions.iter().copied().chain(std::iter::repeat(""));
                let values: Vec<_> = names
                    .iter()
                    .zip(descriptions)
                    .map(|(name, description)| enum_value(name, description))
                    .collect();
                enum_values(&values)
            }
        }
    }
}

/// An enum, but for its values.
#[doc(hidden)]
pub struct EnumDesc {
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
    pub requires_scopes: &'static [&'static str],
    pub federation: &'static [FederationDirective],
}

impl EnumDesc {
    /// What an enum leaves out.
    pub const DEFAULT: EnumDesc = EnumDesc {
        visible: None,
        inaccessible: false,
        tags: &[],
        requires_scopes: &[],
        federation: &[],
    };
}

/// A union.
#[doc(hidden)]
pub struct UnionDesc {
    pub possible_types: &'static [TypeRef],
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
    pub federation: &'static [FederationDirective],
}

impl UnionDesc {
    /// What a union leaves out.
    pub const DEFAULT: UnionDesc = UnionDesc {
        possible_types: &[],
        visible: None,
        inaccessible: false,
        tags: &[],
        federation: &[],
    };
}

/// A `ComplexObject`'s fields: a table, or its `fields` function when the
/// derive could not describe them as one.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum FieldList {
    Static(Fields),
    Code(fn(&mut Registry) -> Vec<(Text, MetaField)>),
}

impl FieldList {
    /// # Panics
    ///
    /// If it is code, which makes it an error of the compiler: it is for constants.
    pub(crate) const fn expect_static(self) -> Self {
        assert!(
            matches!(self, Self::Static(_)),
            "an impl of `ComplexObject` has to have `fields`"
        );
        self
    }

    /// Builds the fields, registering their types.
    pub fn build(self, registry: &mut Registry) -> Vec<(Text, MetaField)> {
        match self {
            FieldList::Static(fields) => registry
                .described_fields(ObjectFields::Described(fields))
                .into_iter()
                .collect(),
            FieldList::Code(fields) => fields(registry),
        }
    }
}

/// The types of several fields, as one tuple type. The compiler looks at one constant of
/// it, and not at one for each field.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these fields are not all output types")]
pub trait OutputTypes {
    const LIST: &'static [TypeRef];
}

/// The same for arguments, or the fields of an input object.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these fields are not all input types")]
pub trait InputTypes {
    const LIST: &'static [TypeRef];
}

macro_rules! types {
    ($($first:ident $($rest:ident)*)?) => {$(
        impl<$first: OutputType, $($rest: OutputType),*> OutputTypes for ($first, $($rest,)*) {
            const LIST: &'static [TypeRef] = &[$first::TYPE_REF, $($rest::TYPE_REF),*];
        }

        impl<$first: InputType, $($rest: InputType),*> InputTypes for ($first, $($rest,)*) {
            const LIST: &'static [TypeRef] = &[$first::TYPE_REF, $($rest::TYPE_REF),*];
        }

        types!($($rest)*);
    )?};
}

// The macros know how many there are at most.
types!(A B C D E F G H I J K L M N O P);

/// More values than there are in the longest of these tuples: `A` is such a tuple.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Both<A, B>(pub A, pub B);

/// The same for types, of which there are `N` in both.
#[doc(hidden)]
pub struct Joined<const N: usize, A, B>(PhantomData<(A, B)>);

impl<const N: usize, A: OutputTypes, B: OutputTypes> OutputTypes for Joined<N, A, B> {
    const LIST: &'static [TypeRef] = &joined::<N>(A::LIST, B::LIST);
}

impl<const N: usize, A: InputTypes, B: InputTypes> InputTypes for Joined<N, A, B> {
    const LIST: &'static [TypeRef] = &joined::<N>(A::LIST, B::LIST);
}

const fn joined<const N: usize>(first: &[TypeRef], then: &[TypeRef]) -> [TypeRef; N] {
    let mut all = [first[0]; N];
    let (start, rest) = all.split_at_mut(first.len());
    start.copy_from_slice(first);
    // It is an error of the compiler if there are not as many.
    rest.copy_from_slice(then);
    all
}

/// Several texts in one. How many bytes a text has is before it, as the character that is
/// so many after a space, so that nobody looks for its end. The macros write them.
#[derive(Clone, Copy)]
pub(crate) struct Texts<'a>(pub(crate) &'a str);

impl<'a> Iterator for Texts<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<&'a str> {
        let mut rest = self.0.chars();
        let mut length = 0;
        loop {
            let after = rest.next()?;
            // There are no characters for the surrogates.
            let before = if after < '\u{e000}' { 0x20 } else { 0x820 };
            length += (after as usize).saturating_sub(before);
            // The last one stands for that many and for what the next one says.
            if after != char::MAX {
                break;
            }
        }
        let (text, rest) = rest.as_str().split_at_checked(length)?;
        self.0 = rest;
        Some(text)
    }
}

/// Fields or arguments, with the parts that all of them have next to each other: the
/// compiler has one text and one list of types to work on, and not a value for each.
#[doc(hidden)]
pub struct Columns<M: 'static>(
    /// The name and the description of each, and the default value of an argument, which
    /// is empty if there is none. Each has its length before it, see [`Texts`].
    pub &'static str,
    /// The type of each.
    pub &'static [TypeRef],
    /// What some have beside that, each with the index of the one it is for.
    pub &'static [(usize, M)],
);

/// The fields of an object, a subscription or an interface.
pub type Fields = Columns<FieldMore>;
/// Arguments, or the fields of an input object.
pub type Inputs = Columns<InputMore>;

impl<M> Clone for Columns<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Columns<M> {}

/// One of [`Columns`].
struct Entry<const TEXTS: usize, M: 'static> {
    texts: [&'static str; TEXTS],
    ty: TypeRef,
    more: Option<&'static M>,
}

impl<M> Columns<M> {
    const NONE: Self = Self("", &[], &[]);

    /// Each with its `TEXTS`, of which there are as many for all of one kind.
    fn entries_with<const TEXTS: usize>(self) -> impl Iterator<Item = Entry<TEXTS, M>> {
        let mut texts = Texts(self.0);
        let mut more = self.2.iter().peekable();
        self.1.iter().enumerate().map(move |(index, ty)| Entry {
            texts: [(); TEXTS].map(|()| texts.next().unwrap_or_default()),
            ty: *ty,
            more: more.next_if(|(of, _)| *of == index).map(|(_, more)| more),
        })
    }
}

impl Fields {
    fn entries(self) -> impl Iterator<Item = Entry<2, FieldMore>> {
        self.entries_with()
    }
}

impl Inputs {
    /// The name, the description and the default value.
    const TEXTS: usize = 3;

    fn entries(self) -> impl Iterator<Item = Entry<{ Inputs::TEXTS }, InputMore>> {
        self.entries_with()
    }
}

/// What a field has beside a name, a description and a type.
#[doc(hidden)]
pub enum FieldMore {
    Args(Inputs),
    Extra(&'static FieldExtra),
    Both(Inputs, &'static FieldExtra),
}

/// What an argument or a field of an input object has beside a name, a description
/// and a type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct InputMore {
    pub default_value: Option<DefaultValue>,
    pub extra: Option<&'static InputValueExtra>,
}

impl InputMore {
    /// What most have.
    pub const DEFAULT: Self = Self {
        default_value: None,
        extra: None,
    };
}

/// A text that is there unless it is empty.
pub(super) const fn text(text: &'static str) -> Option<&'static str> {
    if text.is_empty() { None } else { Some(text) }
}

/// The rarely set parts of a field.
#[doc(hidden)]
pub struct FieldExtra {
    /// `None` when not deprecated, otherwise the optional reason.
    pub deprecation: Option<Option<&'static str>>,
    pub cache_control: CacheControl,
    pub external: bool,
    pub requires: Option<&'static str>,
    pub provides: Option<&'static str>,
    pub visible: Option<MetaVisibleFn>,
    pub shareable: bool,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
    pub override_from: Option<&'static str>,
    pub compute_complexity: Option<ComputeComplexityFn>,
    pub requires_scopes: &'static [&'static str],
    /// The answers of a subscription may be for several subscribers. This and the next two are
    /// here without the feature too, as the macros may have it when the library of a build
    /// script has not.
    pub shared: bool,
    /// It is not the same for all who may ask for it.
    pub unshared: bool,
    /// The same for a guard that is asked before it.
    pub guarded: bool,
    pub federation: &'static [FederationDirective],
}

impl FieldExtra {
    /// Every part at its default, to fill in what a field leaves out.
    pub const DEFAULT: FieldExtra = FieldExtra {
        deprecation: None,
        cache_control: CacheControl {
            public: true,
            max_age: 0,
        },
        external: false,
        requires: None,
        provides: None,
        visible: None,
        shareable: false,
        inaccessible: false,
        tags: &[],
        override_from: None,
        compute_complexity: None,
        requires_scopes: &[],
        shared: false,
        unshared: false,
        guarded: false,
        federation: &[],
    };
}

/// A default value as GraphQL.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum DefaultValue {
    Text(&'static str),
    /// It is computed when the schema is built.
    Code(fn() -> Text),
}

/// The text of a default value.
#[doc(hidden)]
pub fn default_text<T: InputType>(value: &T) -> Text {
    default_of(value.to_value())
}

/// The same for a number that `T` is made from. One that does not fit is what
/// [`default_of`] says of a value that there is not.
#[doc(hidden)]
pub fn number_text<T: InputType, N: TryInto<T> + Display + Copy>(number: N) -> Text {
    match number.try_into() {
        Ok(value) => default_text::<T>(&value),
        Err(_) => refused_number(&number),
    }
}

fn refused_number(number: &dyn Display) -> Text {
    Text::Owned(format!("({number})"))
}

fn default_of(value: crate::Result<crate::Value>) -> Text {
    Text::Owned(match value {
        Ok(value) => value.to_string(),
        // Not a value in GraphQL, so the check of the schema refuses it.
        Err(err) => format!("({})", err.message),
    })
}

/// The rarely set parts of an argument or a field of an input object.
#[doc(hidden)]
pub struct InputValueExtra {
    pub deprecation: Option<Option<&'static str>>,
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
    pub is_secret: bool,
    pub pattern: Option<&'static str>,
    #[cfg(feature = "resolvers")]
    pub guard: Option<InputGuardFn>,
    pub federation: &'static [FederationDirective],
}

impl InputValueExtra {
    /// Every part at its default, to fill in what a value leaves out.
    pub const DEFAULT: InputValueExtra = InputValueExtra {
        deprecation: None,
        visible: None,
        inaccessible: false,
        tags: &[],
        is_secret: false,
        pattern: None,
        #[cfg(feature = "resolvers")]
        guard: None,
        federation: &[],
    };
}

fn deprecation(deprecation: Option<Option<&'static str>>) -> Deprecation {
    match deprecation {
        None => Deprecation::NoDeprecated,
        Some(reason) => Deprecation::Deprecated {
            reason: reason.map(Text::Borrowed),
        },
    }
}

fn strings(values: &[&'static str]) -> Vec<Text> {
    values.iter().copied().map(Text::Borrowed).collect()
}

impl TypeTable {
    /// A type that registers itself in code.
    pub const fn code(create: Create) -> Self {
        Self::coded(create, &TypeKind::Code)
    }

    /// The same for an object, see [`TypeKind::CodeObject`].
    pub const fn code_object(create: Create) -> Self {
        Self::coded(create, &TypeKind::CodeObject)
    }

    /// The same with [`TypeKind::OneOf`].
    pub const fn coded(create: Create, kind: &'static TypeKind) -> Self {
        Self {
            code: Some(create),
            ..Self::of("", "", "", kind)
        }
    }

    /// A type that has everything in `kind`.
    pub const fn of(
        rust_typename: &'static str,
        listed: &'static str,
        description: &'static str,
        kind: &'static TypeKind,
    ) -> Self {
        Self {
            listed,
            rust_typename,
            description,
            texts: "",
            types: &[],
            kind,
            code: None,
        }
    }

    /// An object with these fields and nothing else. `texts` is as in [`Columns`].
    pub const fn object<T: OutputTypes>(
        rust_typename: &'static str,
        listed: &'static str,
        description: &'static str,
        texts: &'static str,
    ) -> Self {
        Self {
            listed,
            rust_typename,
            description,
            texts,
            types: T::LIST,
            kind: TypeKind::PLAIN_OBJECT,
            code: None,
        }
    }

    /// The same with what most have not.
    pub const fn object_with<T: OutputTypes>(
        rust_typename: &'static str,
        listed: &'static str,
        description: &'static str,
        texts: &'static str,
        kind: &'static TypeKind,
    ) -> Self {
        Self {
            listed,
            rust_typename,
            description,
            texts,
            types: T::LIST,
            kind,
            code: None,
        }
    }

    /// An input object with these fields and nothing else.
    pub const fn input_object<T: InputTypes>(
        rust_typename: &'static str,
        listed: &'static str,
        description: &'static str,
        texts: &'static str,
    ) -> Self {
        Self {
            listed,
            rust_typename,
            description,
            texts,
            types: T::LIST,
            kind: TypeKind::PLAIN_INPUT,
            code: None,
        }
    }

    /// The same with what most have not.
    pub const fn input_object_with<T: InputTypes>(
        rust_typename: &'static str,
        listed: &'static str,
        description: &'static str,
        texts: &'static str,
        kind: &'static TypeKind,
    ) -> Self {
        Self {
            listed,
            rust_typename,
            description,
            texts,
            types: T::LIST,
            kind,
            code: None,
        }
    }

    const fn name(&self) -> &'static str {
        name_in_list(self.listed)
    }

    /// The name as a type that is not null: with a `!` at the end.
    const fn qualified(&self) -> &'static str {
        match self.listed.as_bytes() {
            [b'[', name @ .., b']', b'!'] => self.listed.split_at(1).1.split_at(name.len()).0,
            _ => self.listed,
        }
    }
}

/// `Name` in the `[Name!]!` that the macros write.
pub(crate) const fn name_in_list(listed: &'static str) -> &'static str {
    match listed.as_bytes() {
        [b'[', name @ .., b'!', b']', b'!'] => listed.split_at(1).1.split_at(name.len()).0,
        _ => listed,
    }
}

/// What the derive macros write for an object that has a table: the tokens they would
/// make themselves, which costs several times as much as having them here.
#[doc(hidden)]
#[macro_export]
macro_rules! __object {
    ($ty:ident $name:literal $description:literal $texts:literal $types:tt $($kind:expr)?) => {
        impl $crate::__private::Output for $ty {}
        impl $crate::ObjectType for $ty {}
        impl $crate::OutputType for $ty {
            const TYPE_REF: $crate::__private::TypeRef = {
                static TABLE: $crate::__private::TypeTable = $crate::__table!(
                    object object_with $ty $name $description $texts $types $($kind)?
                );
                $crate::__private::TypeRef::new(&TABLE)
            };
        }
    };
}

/// The same for an input object, with its fields in the same order. With `resolvers` one
/// has more than that.
#[cfg(not(feature = "resolvers"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __input_object {
    (
        $ty:ident $name:literal $description:literal $texts:literal $types:tt
        [$($fields:tt)*] $($kind:expr)?
    ) => {
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const TYPE_REF: $crate::__private::TypeRef = {
                static TABLE: $crate::__private::TypeTable = $crate::__table!(
                    input_object input_object_with $ty $name $description $texts $types $($kind)?
                );
                $crate::__private::TypeRef::new(&TABLE)
            };

            #[inline]
            fn to_value(&self) -> $crate::Result<$crate::Value> {
                $crate::__private::table_value(
                    <Self as $crate::InputType>::TYPE_REF,
                    $crate::__field_refs!(self $($fields)*),
                )
            }
        }
        impl $crate::InputObjectType for $ty {}
    };
}

/// References to the fields of `$this`, in as many tuples as there are lists of them.
#[cfg(not(feature = "resolvers"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __field_refs {
    ($this:ident [$($field:ident)*]) => {
        ($(&$this.$field,)*)
    };
    ($this:ident [$($field:ident)*] $($more:tt)+) => {
        $crate::__private::Both(($(&$this.$field,)*), $crate::__field_refs!($this $($more)+))
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __table {
    (
        $plain:ident $with:ident
        $ty:ident $name:literal $description:literal $texts:literal ($($types:tt)*)
    ) => {
        $crate::__private::TypeTable::$plain::<($($types)*)>(
            $crate::__rust_name!($ty), $name, $description, $texts,
        )
    };
    (
        $plain:ident $with:ident
        $ty:ident $name:literal $description:literal $texts:literal ($($types:tt)*) $kind:expr
    ) => {
        $crate::__private::TypeTable::$with::<($($types)*)>(
            $crate::__rust_name!($ty), $name, $description, $texts, $kind,
        )
    };
}

/// The name of a type with that of its module. It is used in `unsafe` blocks, so it takes a
/// name or a literal and calls nothing that could be another crate's.
#[doc(hidden)]
#[macro_export]
macro_rules! __rust_name {
    ($ty:ident) => {
        $crate::__private::mem::concat!(
            $crate::__private::mem::module_path!(),
            "::",
            $crate::__private::mem::stringify!($ty)
        )
    };
    ($name:literal) => {
        $crate::__private::mem::concat!($crate::__private::mem::module_path!(), "::", $name)
    };
}

/// The name of a type that may be null, from that of the same one that may not.
fn nullable(name: Text) -> Text {
    match name {
        Text::Borrowed(name) => Text::Borrowed(name.strip_suffix('!').unwrap_or(name)),
        Text::Owned(mut name) => {
            if name.ends_with('!') {
                name.pop();
            }
            Text::Owned(name)
        }
    }
}

impl Registry {
    /// Registers the type a [`TypeRef`] refers to, and the types it uses, and
    /// returns its qualified name: what `create_type_info` does for it.
    #[doc(hidden)]
    pub(crate) fn create_type_by_ref(&mut self, ty: TypeRef) -> Text {
        if let Some((wrapper, inner)) = ty.unwrap() {
            let name = self.create_type_by_ref(inner);
            return match wrapper {
                Wrapper::Nullable => nullable(name),
                Wrapper::List => inner
                    .listed()
                    .map_or_else(|| list_name(&name), Text::Borrowed),
                Wrapper::Secret => name,
            };
        }
        let table = ty.table();
        if let Some(create_type_info) = table.code {
            return create_type_info(self);
        }
        self.create_type(
            &mut |registry| registry.build_table_type(table),
            Text::Borrowed(table.name()),
            table.rust_typename,
            table.kind.type_id(),
            match table.kind {
                TypeKind::Enum(.., id) => Identity::Enum(*id),
                _ => Identity::Table(std::ptr::from_ref(table).addr()),
            },
        );
        Text::Borrowed(table.qualified())
    }

    fn create_members(&mut self, members: &[TypeRef]) -> IndexSet<Text> {
        let mut names = IndexSet::with_capacity_and_hasher(members.len(), Default::default());
        for ty in members {
            names.insert(nullable(self.create_type_by_ref(*ty)));
        }
        names
    }

    /// The types that implement an interface, which `one_of` has all of.
    #[doc(hidden)]
    pub fn create_implementors(&mut self, one_of: TypeRef, interface: Text) -> IndexSet<Text> {
        let TypeKind::OneOf(members) = one_of.table().kind else {
            // `Interface` gives one. An interface without implementors would be a wrong
            // schema, so there is none.
            self.error.get_or_insert_with(|| SchemaError::UnknownType {
                at: interface.to_string(),
                name: one_of.table().rust_typename.to_string(),
            });
            return IndexSet::default();
        };
        let names = self.create_members(members);
        for name in &names {
            self.add_implements(name.clone(), interface.clone());
        }
        names
    }

    fn create_any_type(&mut self, ty: AnyType) -> Text {
        match ty.around() {
            Around::Nullable(inner) => nullable(self.create_any_type(inner)),
            Around::List(inner) => {
                let name = self.create_any_type(inner);
                let listed = match inner.around() {
                    Around::Nothing(ty) => ty.listed(),
                    _ => None,
                };
                listed.map_or_else(|| list_name(&name), Text::Borrowed)
            }
            Around::Nothing(ty) => self.create_type_by_ref(ty),
        }
    }

    /// The fields of an object in a table.
    #[doc(hidden)]
    pub fn described_fields(&mut self, fields: ObjectFields) -> IndexMap<Text, MetaField> {
        let count = match fields {
            ObjectFields::Described(fields) => fields.1.len(),
            ObjectFields::Held(fields) => fields.len(),
            ObjectFields::Merged(members) => return self.merged(members).0,
        };
        let mut map = IndexMap::with_capacity_and_hasher(count, Default::default());
        match fields {
            ObjectFields::Described(fields) => {
                for field in fields.entries() {
                    let ty = AnyType::Ref(field.ty);
                    let (args, extra) = match field.more {
                        None => (Columns::NONE, None),
                        Some(FieldMore::Args(args)) => (*args, None),
                        Some(FieldMore::Extra(extra)) => (Columns::NONE, Some(*extra)),
                        Some(FieldMore::Both(args, extra)) => (*args, Some(*extra)),
                    };
                    self.add_desc_field(&mut map, field.texts, ty, args, extra);
                }
            }
            ObjectFields::Held(fields) => {
                for (texts, ty, extra) in fields.describe() {
                    self.add_desc_field(&mut map, texts, ty, Columns::NONE, extra);
                }
            }
            ObjectFields::Merged(_) => {}
        }
        map
    }

    fn merged(&mut self, members: &[TypeRef]) -> (IndexMap<Text, MetaField>, CacheControl) {
        let names: Vec<_> = members
            .iter()
            .map(|member| self.create_type_by_ref(*member))
            .collect();
        self.merge_fields(&names)
    }

    /// The same of an input object.
    #[doc(hidden)]
    pub fn described_inputs(&mut self, fields: InputFields) -> IndexMap<Text, MetaInputValue> {
        let count = match fields {
            InputFields::Described(fields) => fields.1.len(),
            InputFields::Read(fields) => fields.len(),
        };
        let mut map = IndexMap::with_capacity_and_hasher(count, Default::default());
        match fields {
            InputFields::Described(fields) => {
                self.add_desc_inputs(&mut map, fields);
            }
            InputFields::Read(fields) => {
                for (texts, ty, more) in fields.describe() {
                    self.add_desc_input_value(&mut map, texts, ty, more);
                }
            }
        }
        map
    }

    fn build_table_type(&mut self, table: &'static TypeTable) -> MetaType {
        let name = Text::Borrowed(table.name());
        let description = match table.description {
            EMPTY => Some(Text::Borrowed("")),
            description => text(description).map(Text::Borrowed),
        };
        let rust_typename = table.rust_typename;
        match table.kind {
            // These have code, which is what makes them. Without it, the checks of the
            // schema refuse an object that has no fields.
            TypeKind::Code | TypeKind::CodeObject => {
                ObjectBuilder::new(name, IndexMap::default()).build()
            }
            TypeKind::OneOf(members) => {
                UnionBuilder::new(name, self.create_members(members)).build()
            }
            TypeKind::Object(_, object) | TypeKind::ObjectOf(_, object) => {
                let fields = match *table.kind {
                    TypeKind::ObjectOf(fields, _) => fields,
                    TypeKind::Object(more, _) => {
                        ObjectFields::Described(Columns(table.texts, table.types, more))
                    }
                    _ => ObjectFields::Described(Columns::NONE),
                };
                let (mut fields, cache_control) = match fields {
                    ObjectFields::Merged(members) => {
                        let (fields, merged) = self.merged(members);
                        (fields, merged.merge(&object.cache_control))
                    }
                    fields => (self.described_fields(fields), object.cache_control),
                };
                if let Some(complex) = object.complex {
                    let more = complex.build(self);
                    let more = match (object.complex_unshared, object.complex_guarded) {
                        (true, _) => super::unshared_fields(more),
                        (false, true) => super::guarded_fields(more),
                        (false, false) => more,
                    };
                    self.join_fields(&mut fields, more);
                }
                ObjectBuilder::new(name, fields)
                    .description(description)
                    .cache_control(cache_control)
                    .extends(object.extends)
                    .shareable(object.shareable)
                    .resolvable(!object.not_resolvable)
                    .keys(object.keys.into_iter().map(Text::Borrowed).collect())
                    .visible(object.visible)
                    .inaccessible(object.inaccessible)
                    .interface_object(object.interface_object)
                    .tags(strings(object.tags))
                    .is_subscription(object.subscription)
                    .rust_typename(rust_typename)
                    .requires_scopes(strings(object.requires_scopes))
                    .federation(Cow::Borrowed(object.federation))
                    .build()
            }
            TypeKind::InputObject(_, input) | TypeKind::InputObjectOf(_, input) => {
                let fields = match *table.kind {
                    TypeKind::InputObjectOf(fields, _) => fields,
                    TypeKind::InputObject(more, _) => {
                        InputFields::Described(Columns(table.texts, table.types, more))
                    }
                    _ => InputFields::Described(Columns::NONE),
                };
                let input_fields = self.described_inputs(fields);
                InputObjectBuilder::new(name, input_fields)
                    .description(description)
                    .visible(input.visible)
                    .inaccessible(input.inaccessible)
                    .tags(strings(input.tags))
                    .rust_typename(rust_typename)
                    .oneof(input.oneof)
                    .build()
            }
            TypeKind::Enum(values, e, _) => {
                let enum_values: IndexMap<Text, MetaEnumValue> = values.register();
                EnumBuilder::new(name, enum_values)
                    .description(description)
                    .visible(e.visible)
                    .inaccessible(e.inaccessible)
                    .tags(strings(e.tags))
                    .rust_typename(rust_typename)
                    .requires_scopes(strings(e.requires_scopes))
                    .federation(Cow::Borrowed(e.federation))
                    .build()
            }
            TypeKind::Union(union) => {
                UnionBuilder::new(name, self.create_members(union.possible_types))
                    .description(description)
                    .visible(union.visible)
                    .inaccessible(union.inaccessible)
                    .tags(strings(union.tags))
                    .rust_typename(rust_typename)
                    .federation(Cow::Borrowed(union.federation))
                    .build()
            }
        }
    }

    fn add_desc_field(
        &mut self,
        fields: &mut IndexMap<Text, MetaField>,
        [name, description]: [&'static str; 2],
        ty: AnyType,
        args: Inputs,
        extra: Option<&'static FieldExtra>,
    ) {
        let field = add_field(fields, name, self.create_any_type(ty));
        field.type_index = self.recent.last;
        field.name_is_checked = true;
        field.sure = ty.is_sure();
        if !args.1.is_empty() {
            field.args_mut().reserve_exact(args.1.len());
            self.add_desc_args(field, args);
        }
        field.set_description(text(description).map(Text::Borrowed));
        if let Some(extra) = extra {
            field.set_deprecation(deprecation(extra.deprecation));
            field.set_cache_control(extra.cache_control);
            field.set_external(extra.external);
            field.set_requires(extra.requires.map(Text::Borrowed));
            field.set_provides(extra.provides.map(Text::Borrowed));
            field.set_visible(extra.visible);
            field.set_shareable(extra.shareable);
            field.set_inaccessible(extra.inaccessible);
            field.set_tags(strings(extra.tags));
            field.set_override_from(extra.override_from.map(Text::Borrowed));
            field.set_compute_complexity(extra.compute_complexity);
            field.set_requires_scopes(strings(extra.requires_scopes));
            field.set_shared(extra.shared);
            field.set_unshared(extra.unshared);
            field.set_guarded(extra.guarded);
            field.set_federation(Cow::Borrowed(extra.federation));
        }
    }

    /// The arguments of a field. One without a name has the type of an input object whose
    /// fields are arguments instead of it.
    fn add_desc_args(&mut self, field: &mut MetaField, args: Inputs) {
        let mut are_flat = false;
        for input in args.entries() {
            let [name, ..] = input.texts;
            if name.is_empty() {
                are_flat = true;
                let type_name = self.create_type_by_ref(input.ty);
                let type_name = MetaTypeName::concrete_typename(&type_name);
                let ty = self.types.get(type_name).cloned();
                let extra = input.more.and_then(|more| more.extra);
                self.flatten_into_args(ty, field, extra.is_some_and(|extra| extra.is_secret));
                continue;
            }
            if are_flat && field.args().contains_key(name) {
                self.argument_clash(field.name(), name);
            }
            self.add_desc_input(field.args_mut(), input);
        }
    }

    fn add_desc_inputs(&mut self, values: &mut IndexMap<Text, MetaInputValue>, inputs: Inputs) {
        for input in inputs.entries() {
            self.add_desc_input(values, input);
        }
    }

    fn add_desc_input(
        &mut self,
        values: &mut IndexMap<Text, MetaInputValue>,
        input: Entry<{ Inputs::TEXTS }, InputMore>,
    ) {
        let ty = AnyType::Ref(input.ty);
        let mut more = *input.more.unwrap_or(&InputMore::DEFAULT);
        let [name, description, default] = input.texts;
        if let Some(default) = text(default) {
            more.default_value = Some(DefaultValue::Text(default));
        }
        self.add_desc_input_value(values, [name, description], ty, more);
    }

    fn add_desc_input_value(
        &mut self,
        values: &mut IndexMap<Text, MetaInputValue>,
        [name, description]: [&'static str; 2],
        ty: AnyType,
        more: InputMore,
    ) {
        let value = add_input_value(values, name, self.create_any_type(ty));
        value.type_index = self.recent.last;
        value.name_is_checked = true;
        value.set_description(text(description).map(Text::Borrowed));
        value.set_default_value(more.default_value.map(|value| match value {
            DefaultValue::Text(text) => Text::Borrowed(text),
            DefaultValue::Code(code) => code(),
        }));
        value.set_is_secret(ty.is_secret());
        if let Some(extra) = more.extra {
            value.set_deprecation(deprecation(extra.deprecation));
            value.set_visible(extra.visible);
            value.set_inaccessible(extra.inaccessible);
            value.set_tags(strings(extra.tags));
            value.set_is_secret(value.is_secret() || extra.is_secret);
            value.set_pattern(extra.pattern.map(Text::Borrowed));
            #[cfg(feature = "resolvers")]
            if let Some(guard) = extra.guard {
                value.set_guard(guard);
            }
            value.set_federation(Cow::Borrowed(extra.federation));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn code(_: &mut Registry) -> Text {
        Text::Borrowed("Some!")
    }

    const CODE: TypeRef = TypeRef::new(const { &TypeTable::code(code) });
    const OBJECT: TypeRef = TypeRef::new(const { &TypeTable::code_object(code) });

    const fn object(
        listed: &'static str,
        texts: &'static str,
        types: &'static [TypeRef],
    ) -> TypeTable {
        TypeTable {
            texts,
            types,
            ..TypeTable::of(listed, listed, "", TypeKind::PLAIN_OBJECT)
        }
    }

    /// Two objects that refer to each other.
    static LEFT: TypeTable = object("[Left!]!", "%right ", &[TypeRef::new(&RIGHT).nullable()]);
    static RIGHT: TypeTable = object("[Right!]!", "%lefts ", &[TypeRef::new(&LEFT).list()]);

    const fn either(kind: &'static TypeKind) -> TypeTable {
        TypeTable::of("Either", "[Either!]!", "", kind)
    }

    static EITHER: TypeTable = either(&TypeKind::Union(UnionDesc {
        possible_types: &[TypeRef::new(&LEFT), TypeRef::new(&RIGHT)],
        ..UnionDesc::DEFAULT
    }));
    static IN_CODE: TypeTable =
        TypeTable::coded(code, &TypeKind::OneOf(&[OBJECT, TypeRef::new(&EITHER)]));
    static WITH_CODE: TypeTable = either(&TypeKind::Union(UnionDesc {
        possible_types: &[TypeRef::new(&LEFT), CODE],
        ..UnionDesc::DEFAULT
    }));
    static WITH_ITSELF: TypeTable = either(&TypeKind::Union(UnionDesc {
        possible_types: &[TypeRef::new(&LEFT), TypeRef::new(&WITH_ITSELF)],
        ..UnionDesc::DEFAULT
    }));

    #[test]
    fn texts_have_their_length_before_them() {
        let read = |texts: &'static str| Texts(texts).collect::<Vec<_>>();
        assert_eq!(read("\"é #a\0b"), ["é", "", "a\0b"]);
        assert_eq!(read(""), [""; 0]);
        // Too short, and in the middle of a character. The macros write neither.
        assert_eq!(read("!a#bc"), ["a"]);
        assert_eq!(read("!é"), [""; 0]);
        let long = "x".repeat(0x10_f7e1);
        let lengths = |length: &str, count: usize| {
            let text = [length, &long[..count], "!y"].concat();
            let read = Texts(&text).map(str::len);
            assert_eq!(read.collect::<Vec<_>>(), [count, 1], "{count}");
        };
        lengths(" ", 0);
        lengths("!", 1);
        // Where the character takes another byte, on both sides.
        lengths("\u{7f}", 0x5f);
        lengths("\u{80}", 0x60);
        lengths("\u{7ff}", 0x7df);
        lengths("\u{800}", 0x7e0);
        // Without the surrogates.
        lengths("\u{d7ff}", 0xd7df);
        lengths("\u{e000}", 0xd7e0);
        lengths("\u{ffff}", 0xf7df);
        lengths("\u{10000}", 0xf7e0);
        // One character is not enough from here on.
        lengths("\u{10fffe}", 0x10_f7de);
        lengths("\u{10ffff} ", 0x10_f7df);
        lengths("\u{10ffff}\"", 0x10_f7e1);
    }

    #[test]
    #[cfg_attr(miri, ignore = "it runs no unsafe code")]
    fn tables_can_be_shared() {
        fn is_sync<T: Sync>(_: &T) {}
        // Nobody's word is taken for the parts, and none is left out.
        let TypeTable {
            listed,
            rust_typename,
            description,
            texts,
            types,
            kind,
            code,
        } = &LEFT;
        for text in [listed, rust_typename, description, texts] {
            is_sync(text);
        }
        is_sync(types);
        is_sync(kind);
        is_sync(code);
    }

    #[test]
    fn tables_that_refer_to_each_other() {
        // Built on another thread than the one that looks at the result.
        let (name, registry) = std::thread::spawn(|| {
            let mut registry = Registry::default();
            let name = registry.create_type_by_ref(TypeRef::new(&LEFT));
            (name, registry)
        })
        .join()
        .unwrap();
        assert_eq!(&*name, "Left!");
        let field = |ty: &str, field: &str| {
            let field = registry.types[ty].field_by_name(field).unwrap();
            (field.ty().to_string(), field.is_sure())
        };
        assert_eq!(field("Left", "right"), ("Right".to_owned(), true));
        assert_eq!(field("Right", "lefts"), ("[Left!]!".to_owned(), true));
        // The name of the list is that of the table.
        let lefts = registry.types["Right"].field_by_name("lefts").unwrap();
        assert!(std::ptr::eq(lefts.ty(), LEFT.listed));
    }

    #[test]
    fn names_of_lists() {
        let name = |ty| Registry::default().create_type_by_ref(ty).into_owned();
        let left = TypeRef::new(&LEFT);
        assert_eq!(name(left), "Left!");
        assert_eq!(name(left.nullable()), "Left");
        assert_eq!(name(left.list()), "[Left!]!");
        assert_eq!(name(left.list().nullable()), "[Left!]");
        assert_eq!(name(left.nullable().list()), "[Left]!");
        assert_eq!(name(left.list().list()), "[[Left!]!]!");
        assert_eq!(name(CODE.list()), "[Some!]!");
        assert_eq!(name_in_list("[A!]!"), "A");
        assert_eq!(name_in_list(""), "");
    }

    #[test]
    fn which_references_are_sure() {
        for sure in [
            OBJECT,
            TypeRef::new(&LEFT),
            TypeRef::new(&EITHER),
            OBJECT.nullable(),
            OBJECT.list(),
            TypeRef::new(const { &TypeTable::coded(code, &TypeKind::OneOf(&[OBJECT])) }),
            TypeRef::new(&IN_CODE),
        ] {
            assert!(sure.is_sure());
        }
        for unsure in [
            CODE,
            TypeRef::UNSET,
            TypeRef::new(&WITH_CODE),
            TypeRef::new(&WITH_ITSELF),
            CODE.nullable(),
            CODE.list(),
            TypeRef::new(const { &TypeTable::coded(code, &TypeKind::OneOf(&[OBJECT, CODE])) }),
        ] {
            assert!(!unsure.is_sure());
        }
    }
}
