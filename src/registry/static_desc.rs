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

use std::mem::MaybeUninit;

use crate::{
    InputType,
    resolver_utils::{
        HeldField, ReadField,
        layout::{AnyType, Around},
    },
};

use super::{
    CacheControl, ComputeComplexityFn, Deprecation, EnumValueDef, MetaEnumValue, MetaField,
    MetaInputValue, MetaType, MetaTypeId, MetaVisibleFn, Registry, Text, add_field,
    add_input_value, enum_value, enum_values,
};

use crate::hash::{IndexMap, IndexSet};

/// A reference to a type's description, as found in a table.
///
/// Two types can refer to each other, so a table can point at a static that
/// points back at it. The compiler refuses that for a constant that holds a
/// plain reference, as it checks what a reference in a constant points at, and
/// goes round in circles. It does not look into a `MaybeUninit`.
#[doc(hidden)]
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct TypeRef(MaybeUninit<&'static TypeRefKind>);

impl TypeRef {
    /// What a table's `DEFAULT` has, which every field and argument replaces.
    pub(crate) const UNSET: Self = Self::new(&TypeRefKind::Code(|_| Text::Borrowed("")));

    /// Points at a description: a static or a promoted constant.
    #[inline]
    pub const fn new(kind: &'static TypeRefKind) -> Self {
        Self(MaybeUninit::new(kind))
    }

    /// Whether this refers to a type described by a table.
    pub fn is_desc(self) -> bool {
        matches!(self.kind(), TypeRefKind::Desc(_))
    }

    /// The name in the table, for a type that has one.
    ///
    /// # Panics
    ///
    /// Without a table, which makes it an error of the compiler: it is for constants.
    pub(crate) const fn table_name(self) -> &'static str {
        match self.kind() {
            TypeRefKind::Desc(desc) => desc.name(),
            _ => panic!("an impl of `InputType` or `OutputType` has to have `type_name`"),
        }
    }

    /// The same reference, and again an error for a type without a table.
    pub(crate) const fn with_table(self) -> Self {
        match self.kind() {
            TypeRefKind::Desc(_) => self,
            _ => panic!("an impl of `InputType` or `OutputType` has to have `create_type_info`"),
        }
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
        match self.kind() {
            TypeRefKind::Code(_) => false,
            TypeRefKind::Object(_) => true,
            TypeRefKind::Nullable(inner)
            | TypeRefKind::List(inner)
            | TypeRefKind::Secret(inner) => inner.is_sure_within(depth),
            TypeRefKind::OneOf(_, types) => all_sure(types),
            TypeRefKind::Desc(desc) => match &desc.kind {
                TypeDescKind::Union(union) => all_sure(union.possible_types),
                _ => true,
            },
        }
    }

    /// Whether a value is secret by its type.
    pub fn is_secret(self) -> bool {
        match self.kind() {
            TypeRefKind::Secret(_) => true,
            TypeRefKind::Nullable(inner) | TypeRefKind::List(inner) => inner.is_secret(),
            _ => false,
        }
    }

    #[inline]
    const fn kind(self) -> &'static TypeRefKind {
        // SAFETY: `new` is the only place that makes a `TypeRef`, and it puts a
        // reference in.
        unsafe { self.0.assume_init() }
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

/// What a [`TypeRef`] points at.
#[doc(hidden)]
pub enum TypeRefKind {
    /// A type that registers itself in code, returning its qualified name.
    Code(fn(&mut Registry) -> Text),
    /// The same for an object of the macros or of this library, whose values are
    /// sure to be of the type that it registers.
    Object(fn(&mut Registry) -> Text),
    /// An interface or a union, which registers itself in code. Its values are of
    /// one of these types, or of one of those that a union among them stands for.
    OneOf(fn(&mut Registry) -> Text, &'static [TypeRef]),
    /// The inner type, nullable (`Option<T>`).
    Nullable(TypeRef),
    /// A non-null list of the inner type (`Vec<T>`, slices).
    List(TypeRef),
    /// The inner type, whose values are secret (`SecretBox<T>`).
    Secret(TypeRef),
    /// A type described by a table.
    Desc(TypeDesc),
}

/// A type described by a table.
#[doc(hidden)]
pub struct TypeDesc {
    /// The type's name as a type that is not null: with a `!` at the end.
    pub qualified: &'static str,
    /// The Rust type, for the name conflict check.
    pub rust_typename: &'static str,
    pub description: Option<&'static str>,
    pub kind: TypeDescKind,
}

/// The kind-specific part of a [`TypeDesc`].
#[doc(hidden)]
pub enum TypeDescKind {
    Object(ObjectFields, &'static ObjectDesc),
    InputObject(InputFields, &'static InputObjectDesc),
    Enum(EnumValues, &'static EnumDesc),
    Union(UnionDesc),
}

/// The fields of an object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectFields {
    Described(Fields),
    /// Those of a struct, from the table that says where they are.
    Held(&'static [HeldField]),
    /// Those of other objects, which may also say how long the fields may be cached.
    Merged(&'static [TypeRef]),
}

/// The fields of an input object.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum InputFields {
    Described(Inputs),
    /// Those of a struct, from the table that says how they are read.
    Read(&'static [ReadField]),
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
}

impl EnumDesc {
    /// What an enum leaves out.
    pub const DEFAULT: EnumDesc = EnumDesc {
        visible: None,
        inaccessible: false,
        tags: &[],
        requires_scopes: &[],
    };
}

/// A union.
#[doc(hidden)]
pub struct UnionDesc {
    pub possible_types: &'static [TypeRef],
    pub visible: Option<MetaVisibleFn>,
    pub inaccessible: bool,
    pub tags: &'static [&'static str],
}

impl UnionDesc {
    /// What a union leaves out.
    pub const DEFAULT: UnionDesc = UnionDesc {
        possible_types: &[],
        visible: None,
        inaccessible: false,
        tags: &[],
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

/// Fields or arguments, with the parts that all of them have next to each other: the
/// compiler has one text and one list of types to work on, and not a value for each.
#[doc(hidden)]
pub struct Columns<M: 'static>(
    /// The name and the description of each, and a `\0` between any two of these.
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
struct Entry<M: 'static> {
    name: &'static str,
    description: &'static str,
    ty: TypeRef,
    more: Option<&'static M>,
}

impl<M> Columns<M> {
    const NONE: Self = Self("", &[], &[]);

    fn entries(self) -> impl Iterator<Item = Entry<M>> {
        let mut texts = self.0.split('\0');
        let mut more = self.2.iter().peekable();
        self.1.iter().enumerate().map(move |(index, ty)| Entry {
            name: texts.next().unwrap_or_default(),
            description: texts.next().unwrap_or_default(),
            ty: *ty,
            more: more.next_if(|(of, _)| *of == index).map(|(_, more)| more),
        })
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

impl TypeDesc {
    /// An object, which has nothing but fields, as most have.
    pub const fn object(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        fields: ObjectFields,
    ) -> TypeRefKind {
        Self::object_with(rust_typename, qualified, description, fields, None)
    }

    /// The same with what most have not.
    pub(crate) const fn object_with(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        fields: ObjectFields,
        more: Option<&'static ObjectDesc>,
    ) -> TypeRefKind {
        TypeRefKind::Desc(Self {
            qualified,
            rust_typename,
            description: text(description),
            kind: TypeDescKind::Object(
                fields,
                match more {
                    Some(more) => more,
                    None => &ObjectDesc::DEFAULT,
                },
            ),
        })
    }

    /// The same for an input object.
    pub const fn input_object(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        fields: InputFields,
    ) -> TypeRefKind {
        Self::input_object_with(rust_typename, qualified, description, fields, None)
    }

    /// The same with what most have not.
    pub(crate) const fn input_object_with(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        fields: InputFields,
        more: Option<&'static InputObjectDesc>,
    ) -> TypeRefKind {
        TypeRefKind::Desc(Self {
            qualified,
            rust_typename,
            description: text(description),
            kind: TypeDescKind::InputObject(
                fields,
                match more {
                    Some(more) => more,
                    None => &InputObjectDesc::DEFAULT,
                },
            ),
        })
    }

    /// The same for an enum.
    pub const fn enum_type(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        values: EnumValues,
    ) -> TypeRefKind {
        Self::enum_type_with(rust_typename, qualified, description, values, None)
    }

    /// The same with what most have not.
    pub(crate) const fn enum_type_with(
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        values: EnumValues,
        more: Option<&'static EnumDesc>,
    ) -> TypeRefKind {
        TypeRefKind::Desc(Self {
            qualified,
            rust_typename,
            description: text(description),
            kind: TypeDescKind::Enum(
                values,
                match more {
                    Some(more) => more,
                    None => &EnumDesc::DEFAULT,
                },
            ),
        })
    }

    /// The macros put the `!` there.
    const fn name(&self) -> &'static str {
        match self.qualified.as_bytes() {
            [name @ .., b'!'] => self.qualified.split_at(name.len()).0,
            _ => self.qualified,
        }
    }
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

impl TypeDescKind {
    fn type_id(&self) -> MetaTypeId {
        match self {
            TypeDescKind::Object(..) => MetaTypeId::Object,
            TypeDescKind::InputObject(..) => MetaTypeId::InputObject,
            TypeDescKind::Enum(..) => MetaTypeId::Enum,
            TypeDescKind::Union(_) => MetaTypeId::Union,
        }
    }
}

impl Registry {
    /// Registers the type a [`TypeRef`] refers to, and the types it uses, and
    /// returns its qualified name: what `create_type_info` does for it.
    #[doc(hidden)]
    pub fn create_type_by_ref(&mut self, ty: TypeRef) -> Text {
        match ty.kind() {
            TypeRefKind::Code(create_type_info)
            | TypeRefKind::Object(create_type_info)
            | TypeRefKind::OneOf(create_type_info, _) => create_type_info(self),
            TypeRefKind::Nullable(inner) => nullable(self.create_type_by_ref(*inner)),
            TypeRefKind::Secret(inner) => self.create_type_by_ref(*inner),
            TypeRefKind::List(inner) => {
                let inner = self.create_type_by_ref(*inner);
                Text::Owned(format!("[{}]!", inner))
            }
            TypeRefKind::Desc(desc) => {
                self.create_type(
                    &mut |registry| registry.build_desc_type(desc),
                    Text::Borrowed(desc.name()),
                    desc.rust_typename,
                    desc.kind.type_id(),
                );
                Text::Borrowed(desc.qualified)
            }
        }
    }

    fn create_any_type(&mut self, ty: AnyType) -> Text {
        match ty.around() {
            Around::Nullable(inner) => nullable(self.create_any_type(inner)),
            Around::List(inner) => {
                let inner = self.create_any_type(inner);
                Text::Owned(format!("[{inner}]!"))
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
                    let texts = [field.name, field.description];
                    let (args, extra) = match field.more {
                        None => (Columns::NONE, None),
                        Some(FieldMore::Args(args)) => (*args, None),
                        Some(FieldMore::Extra(extra)) => (Columns::NONE, Some(*extra)),
                        Some(FieldMore::Both(args, extra)) => (*args, Some(*extra)),
                    };
                    self.add_desc_field(&mut map, texts, ty, args, extra);
                }
            }
            ObjectFields::Held(fields) => {
                for field in fields {
                    let (texts, ty, extra) = field.describe();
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
                for (texts, ty, more) in fields.iter().filter_map(ReadField::describe) {
                    self.add_desc_input_value(&mut map, texts, ty, more);
                }
            }
        }
        map
    }

    fn build_desc_type(&mut self, desc: &'static TypeDesc) -> MetaType {
        let name = Text::Borrowed(desc.name());
        let description = desc.description.map(Text::Borrowed);
        let rust_typename = Some(desc.rust_typename);
        match &desc.kind {
            TypeDescKind::Object(fields, object) => {
                let (mut fields, cache_control) = match *fields {
                    ObjectFields::Merged(members) => self.merged(members),
                    fields => (self.described_fields(fields), object.cache_control),
                };
                if let Some(complex) = object.complex {
                    fields.extend(complex.build(self));
                }
                MetaType::Object {
                    name,
                    description,
                    fields,
                    cache_control,
                    extends: object.extends,
                    shareable: object.shareable,
                    resolvable: !object.not_resolvable,
                    keys: object.keys.map(|keys| vec![Text::Borrowed(keys)]),
                    visible: object.visible,
                    inaccessible: object.inaccessible,
                    interface_object: object.interface_object,
                    tags: strings(object.tags),
                    is_subscription: object.subscription,
                    rust_typename,
                    directive_invocations: Vec::new(),
                    requires_scopes: strings(object.requires_scopes),
                }
            }
            TypeDescKind::InputObject(fields, input) => {
                let input_fields = self.described_inputs(*fields);
                MetaType::InputObject {
                    name,
                    description,
                    input_fields,
                    visible: input.visible,
                    inaccessible: input.inaccessible,
                    tags: strings(input.tags),
                    rust_typename,
                    oneof: input.oneof,
                    directive_invocations: Vec::new(),
                }
            }
            TypeDescKind::Enum(values, e) => {
                let enum_values: IndexMap<Text, MetaEnumValue> = values.register();
                MetaType::Enum {
                    name,
                    description,
                    enum_values,
                    visible: e.visible,
                    inaccessible: e.inaccessible,
                    tags: strings(e.tags),
                    rust_typename,
                    directive_invocations: Vec::new(),
                    requires_scopes: strings(e.requires_scopes),
                }
            }
            TypeDescKind::Union(union) => {
                let mut possible_types = IndexSet::with_capacity_and_hasher(
                    union.possible_types.len(),
                    Default::default(),
                );
                for ty in union.possible_types {
                    possible_types.insert(nullable(self.create_type_by_ref(*ty)));
                }
                MetaType::Union {
                    name,
                    description,
                    possible_types,
                    visible: union.visible,
                    inaccessible: union.inaccessible,
                    tags: strings(union.tags),
                    rust_typename,
                    directive_invocations: Vec::new(),
                }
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
        field.sure = ty.is_sure();
        self.add_desc_inputs(&mut field.args, args);
        field.description = text(description).map(Text::Borrowed);
        if let Some(extra) = extra {
            field.deprecation = deprecation(extra.deprecation);
            field.cache_control = extra.cache_control;
            field.external = extra.external;
            field.requires = extra.requires.map(Text::Borrowed);
            field.provides = extra.provides.map(Text::Borrowed);
            field.visible = extra.visible;
            field.shareable = extra.shareable;
            field.inaccessible = extra.inaccessible;
            field.tags = strings(extra.tags);
            field.override_from = extra.override_from.map(Text::Borrowed);
            field.compute_complexity = extra.compute_complexity;
            field.requires_scopes = strings(extra.requires_scopes);
        }
    }

    fn add_desc_inputs(&mut self, values: &mut IndexMap<Text, MetaInputValue>, inputs: Inputs) {
        for input in inputs.entries() {
            let ty = AnyType::Ref(input.ty);
            let more = *input.more.unwrap_or(&InputMore::DEFAULT);
            self.add_desc_input_value(values, [input.name, input.description], ty, more);
        }
    }

    fn add_desc_input_value(
        &mut self,
        values: &mut IndexMap<Text, MetaInputValue>,
        [name, description]: [&'static str; 2],
        ty: AnyType,
        more: InputMore,
    ) {
        let value = add_input_value(values, name, self.create_any_type(ty));
        value.description = text(description).map(Text::Borrowed);
        value.default_value = more.default_value.map(|value| match value {
            DefaultValue::Text(text) => Text::Borrowed(text),
            DefaultValue::Code(code) => code(),
        });
        value.is_secret = ty.is_secret();
        if let Some(extra) = more.extra {
            value.deprecation = deprecation(extra.deprecation);
            value.visible = extra.visible;
            value.inaccessible = extra.inaccessible;
            value.tags = strings(extra.tags);
            value.is_secret |= extra.is_secret;
            value.pattern = extra.pattern.map(Text::Borrowed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn code(_: &mut Registry) -> Text {
        Text::Borrowed("Some!")
    }

    const fn desc(qualified: &'static str, kind: TypeDescKind) -> TypeRefKind {
        TypeRefKind::Desc(TypeDesc {
            qualified,
            rust_typename: qualified,
            description: None,
            kind,
        })
    }

    const CODE: TypeRef = TypeRef::new(&TypeRefKind::Code(code));
    const OBJECT: TypeRef = TypeRef::new(&TypeRefKind::Object(code));

    /// Two objects that refer to each other.
    static LEFT: TypeRefKind = desc(
        "Left!",
        TypeDescKind::Object(
            ObjectFields::Described(Columns(
                "right",
                &[TypeRef::new(&TypeRefKind::Nullable(TypeRef::new(&RIGHT)))],
                &[],
            )),
            &ObjectDesc::DEFAULT,
        ),
    );
    static RIGHT: TypeRefKind = desc(
        "Right!",
        TypeDescKind::Object(
            ObjectFields::Described(Columns(
                "lefts",
                &[TypeRef::new(&TypeRefKind::List(TypeRef::new(&LEFT)))],
                &[],
            )),
            &ObjectDesc::DEFAULT,
        ),
    );

    const fn union(possible_types: &'static [TypeRef]) -> TypeRefKind {
        desc(
            "Either!",
            TypeDescKind::Union(UnionDesc {
                possible_types,
                ..UnionDesc::DEFAULT
            }),
        )
    }

    static EITHER: TypeRefKind = union(&[TypeRef::new(&LEFT), TypeRef::new(&RIGHT)]);
    static IN_CODE: TypeRefKind = TypeRefKind::OneOf(code, &[OBJECT, TypeRef::new(&EITHER)]);
    static WITH_CODE: TypeRefKind = union(&[TypeRef::new(&LEFT), CODE]);
    static WITH_ITSELF: TypeRefKind = union(&[TypeRef::new(&LEFT), TypeRef::new(&WITH_ITSELF)]);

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
            (field.ty.to_string(), field.sure)
        };
        assert_eq!(field("Left", "right"), ("Right".to_owned(), true));
        assert_eq!(field("Right", "lefts"), ("[Left!]!".to_owned(), true));
    }

    #[test]
    fn which_references_are_sure() {
        for sure in [
            OBJECT,
            TypeRef::new(&LEFT),
            TypeRef::new(&EITHER),
            TypeRef::new(&TypeRefKind::Nullable(OBJECT)),
            TypeRef::new(&TypeRefKind::List(OBJECT)),
            TypeRef::new(&TypeRefKind::OneOf(code, &[OBJECT])),
            TypeRef::new(&IN_CODE),
        ] {
            assert!(sure.is_sure());
        }
        for unsure in [
            CODE,
            TypeRef::UNSET,
            TypeRef::new(&WITH_CODE),
            TypeRef::new(&WITH_ITSELF),
            TypeRef::new(&TypeRefKind::Nullable(CODE)),
            TypeRef::new(&TypeRefKind::List(CODE)),
            TypeRef::new(&TypeRefKind::OneOf(code, &[OBJECT, CODE])),
        ] {
            assert!(!unsure.is_sure());
        }
    }
}
