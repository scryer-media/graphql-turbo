//! The fields of a struct as data: where each one is, and what is done with its
//! type. An object hands out a field and an input object is read without any code
//! for the type itself, by the functions here that all types share.
//!
//! [`Fields<S, _>`](Fields) is the proof that a table is right about `S`. Only the
//! two macros here make one, and they take the place of a field from the struct
//! itself. Their `unsafe` stays in here: a crate that forbids `unsafe` code can use
//! the derive macros, which only call them.

use std::{
    alloc::{self, Layout},
    borrow::Cow,
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit},
    sync::Arc,
};

use crate::{
    InputType, InputValueError, InputValueResult, Name, Output, OutputType, PathSegment, Value,
    error::InputErrorParts,
    hash::IndexMap,
    registry::{
        DefaultValue, EnumDesc, EnumValues, FieldExtra, InputFields, InputMore, InputObjectDesc,
        InputValueExtra, ObjectDesc, ObjectFields, Text, TypeDesc, TypeRef, TypeRefKind,
    },
    resolver_utils::{ObjectName, ObjectTable, View, r#enum::find_name, output::Kind},
};

/// A table that is right about the struct `S`: each entry with a place is about a
/// field of `S` that is there and has the type of the entry.
#[doc(hidden)]
pub struct Fields<S, D: 'static> {
    entries: &'static [D],
    of: PhantomData<fn(&mut S)>,
}

impl<S, D> Fields<S, D> {
    /// # Safety
    ///
    /// The entries have the places and the types of fields of `S`, no two have the
    /// same one, and those of an input object have all of them.
    pub const unsafe fn new(entries: &'static [D]) -> Self {
        Self {
            entries,
            of: PhantomData,
        }
    }

    /// The entries, for those who only want to know the names and the types.
    pub const fn entries(&self) -> &'static [D] {
        self.entries
    }
}

/// An object whose fields are in a table.
#[doc(hidden)]
pub trait HeldFields: Sized {
    const FIELDS: Fields<Self, HeldField>;
}

/// An input object whose fields are in a table.
#[doc(hidden)]
pub trait ReadFields: Sized {
    const FIELDS: Fields<Self, ReadField>;
}

/// A field that an object holds. It says nothing about any struct until it is in a
/// [`Fields`].
#[doc(hidden)]
pub struct HeldField {
    pub(super) name: &'static str,
    description: &'static str,
    look: Look,
    offset: usize,
    extra: Option<&'static FieldExtra>,
}

/// How far from `start` the place `at` is. It is an error of the compiler if a value
/// that is aligned to `of` could not be there, in a struct that is aligned to `align`.
///
/// # Safety
///
/// `at` is in the allocation that `start` is the start of.
const unsafe fn offset_of(start: *const u8, align: usize, at: *const u8, of: usize) -> usize {
    // SAFETY: both are in one allocation, and in this order.
    let offset = unsafe { at.offset_from_unsigned(start) };
    assert!(of <= align && offset % of == 0);
    offset
}

/// The field at `at` of a struct: its type and its place are what they are there.
///
/// `T` may be a supertype of the type of the field, as a field is only read.
///
/// It does not compile in a constant if the field is in a packed struct, whose fields
/// cannot be borrowed.
///
/// # Safety
///
/// `start` is where the struct starts, and `at` is in it. `align` is how the struct is
/// aligned.
#[doc(hidden)]
pub const unsafe fn held_field<T: OutputType>(
    name: &'static str,
    description: &'static str,
    start: *const u8,
    align: usize,
    at: *const T,
) -> HeldField {
    // SAFETY: as the caller says.
    let offset = unsafe { offset_of(start, align, at.cast(), align_of::<T>()) };
    HeldField {
        name,
        description,
        // In a block of its own it is made once for each type, not for each field.
        look: const { Look::by(way_of::<T>()) },
        offset,
        extra: None,
    }
}

impl HeldField {
    #[must_use]
    pub const fn with(self, extra: &'static FieldExtra) -> Self {
        Self {
            extra: Some(extra),
            ..self
        }
    }

    /// Its name and its description, its type, and what most fields do not have.
    pub(crate) fn describe(&self) -> ([&'static str; 2], AnyType, Option<&'static FieldExtra>) {
        let ty = AnyType::Shown(self.look.way);
        ([self.name, self.description], ty, self.extra)
    }
}

/// A type in one of the tables that are here, or in one of the registry.
#[derive(Clone, Copy)]
pub(crate) enum AnyType {
    Ref(TypeRef),
    Shown(Way),
    Read(Ops),
}

/// What there is around a type.
pub(crate) enum Around {
    Nullable(AnyType),
    List(AnyType),
    Nothing(TypeRef),
}

impl AnyType {
    pub(crate) fn around(self) -> Around {
        match self {
            Self::Ref(ty) => Around::Nothing(ty),
            Self::Shown(mut way) => loop {
                way = match way {
                    // The first two are not in a table.
                    Way::Unknown | Way::Coded(_) => return Around::Nothing(TypeRef::UNSET),
                    Way::Code(_, ty) => return Around::Nothing(ty),
                    Way::Object(table) => {
                        return Around::Nothing(TypeRef::new(&table.get().ty));
                    }
                    Way::Nullable(_, inner) => return Around::Nullable(Self::Shown(*inner)),
                    Way::List(_, item) => return Around::List(Self::Shown(item.look.way)),
                    Way::Through(_, inner) | Way::Behind(inner) => *inner,
                }
            },
            Self::Read(mut ops) => loop {
                ops = match ops.get().how {
                    How::Code { ty, .. } | How::Object { ty, .. } | How::Enum { ty, .. } => {
                        return Around::Nothing(ty);
                    }
                    How::Nullable { inner, .. } => return Around::Nullable(Self::Read(inner)),
                    How::List { inner, .. } => return Around::List(Self::Read(inner)),
                    How::Boxed(inner) | How::Shared { inner, .. } => inner,
                }
            },
        }
    }
}

/// How values of the type `T` are shown, for the functions here that all types
/// share. It is known only for a type with a size.
///
/// What is in it can only be made here, so it is right about `T`.
#[doc(hidden)]
pub struct Shows<T: ?Sized> {
    way: Way,
    of: PhantomData<fn(&mut T)>,
}

/// The way from the address of a value to its view.
///
/// A wrapper is a step of it. So there is no code for `Option<T>` or `Vec<T>` but the
/// function of the standard library that gives access to what is in there.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    /// [`Output::view`], and what the type is in the schema.
    Code(ViewAt, TypeRef),
    /// The first only, for a type that says so itself.
    Coded(ViewAt),
    /// The type says nothing, so [`Output::view`] is to be asked.
    Unknown,
    /// An object that only holds its fields.
    Object(Table),
    /// `Option::as_ref`, and the way of what may be in there.
    Nullable(Step, &'static Way),
    /// `Arc::deref`, or another function from a reference to one, and the way from
    /// there.
    Through(Step, &'static Way),
    /// A reference or a `Box` is there, whose layout is that of a pointer.
    Behind(&'static Way),
    /// `Vec::as_slice`, and what the items are.
    List(SliceAt, &'static Item),
}

/// A `fn(&A) -> &B` or a `fn(&A) -> Option<&B>`.
type Step = unsafe fn(*const u8) -> *const u8;
/// A `fn(&A) -> &[B]`. The length is that of the items, not of bytes.
type SliceAt = unsafe fn(*const u8) -> *const [u8];

impl<T: ?Sized> Shows<T> {
    pub const UNKNOWN: Self = Self::by(Way::Unknown);

    const fn by(way: Way) -> Self {
        Self {
            way,
            of: PhantomData,
        }
    }

    /// A step before `way`, unless that is `Unknown`.
    const fn before(way: &'static Way, step: Option<Step>) -> Self {
        Self::by(match (way, step) {
            (Way::Unknown, _) => Way::Unknown,
            (way, Some(step)) => Way::Through(step, way),
            (way, None) => Way::Behind(way),
        })
    }
}

impl<T: Output> Shows<T> {
    /// By its `view`.
    #[must_use]
    pub const fn coded() -> Self {
        Self::by(Way::Coded(ViewOf::<T>::AT))
    }
}

/// The way of a type that may have no size, and is not known then.
const fn any_way_of<T: OutputType + ?Sized>() -> Way {
    match T::SHOWS.way {
        Way::Coded(view) => Way::Code(view, T::TYPE_REF),
        way => way,
    }
}

/// The way of a type with a size, which is always known.
const fn way_of<T: OutputType>() -> Way {
    match any_way_of::<T>() {
        Way::Unknown => Way::Code(ViewOf::<T>::AT, T::TYPE_REF),
        way => way,
    }
}

/// A [`HeldHead`], which may lead to a type that leads to it again. See
/// [`TypeRef`].
#[derive(Clone, Copy)]
pub(crate) struct Table(MaybeUninit<&'static HeldHead>);

impl Table {
    const fn get(self) -> &'static HeldHead {
        // SAFETY: there is a reference in every one that is made.
        unsafe { self.0.assume_init() }
    }
}

/// Everything there is to know of the object type `S`, which only holds its fields:
/// one table for its values and for the schema.
///
/// It is for a `static`, which gives the address of itself.
#[doc(hidden)]
pub struct HeldTable<S, const N: usize> {
    head: HeldHead,
    fields: [HeldField; N],
    of: PhantomData<fn(&mut S)>,
}

/// What there is of a [`HeldTable`] without its type.
struct HeldHead {
    table: ObjectTable,
    ty: TypeRefKind,
}

impl<S: Send + Sync, const N: usize> HeldTable<S, N> {
    /// # Safety
    ///
    /// The entries have the places and the types of fields of `S`, and `this` is the
    /// table that this becomes.
    pub const unsafe fn new(
        this: &'static Self,
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        more: Option<&'static ObjectDesc>,
        fields: [HeldField; N],
    ) -> Self {
        Self {
            head: HeldHead {
                table: ObjectTable {
                    name: ObjectName::Qualified(qualified),
                    fields: &this.fields,
                    ..ObjectTable::EMPTY
                },
                ty: TypeDesc::object_with(
                    rust_typename,
                    qualified,
                    description,
                    ObjectFields::Held(&this.fields),
                    more,
                ),
            },
            fields,
            of: PhantomData,
        }
    }
}

impl<S> Shows<S> {
    #[must_use]
    pub const fn object<const N: usize>(table: &'static HeldTable<S, N>) -> Self {
        Self {
            way: Way::Object(Table(MaybeUninit::new(&table.head))),
            of: PhantomData,
        }
    }
}

impl<T: ?Sized> Shows<T> {
    /// What the schema has for an object with a table.
    pub(crate) const fn type_ref(self) -> Option<TypeRef> {
        match self.way {
            Way::Object(table) => Some(TypeRef::new(&table.get().ty)),
            _ => None,
        }
    }
}

/// The view of a value whose type has a [`Shows`].
#[doc(hidden)]
#[inline]
pub fn show<T: OutputType>(value: &T) -> View<'_> {
    // SAFETY: it is the way of `T`. The view is borrowed from the value by the
    // lifetime that this function returns it with.
    unsafe {
        view_at(
            std::ptr::from_ref(value).cast(),
            const { &Look::by(way_of::<T>()) },
        )
    }
}

const fn step_into_option<T>() -> Step {
    let step: for<'a> fn(&'a Option<T>) -> Option<&'a T> = Option::as_ref;
    // SAFETY: a reference is passed and returned as a pointer is, and so is an
    // `Option` of one, where nothing is the null pointer.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Option<T>) -> Option<&'a T>, Step>(step) }
}

/// Not to be used if `T` has no size, for a reference to it is not one pointer.
const fn step_into_arc<T: ?Sized>() -> Step {
    let step: for<'a> fn(&'a Arc<T>) -> &'a T = std::ops::Deref::deref;
    // SAFETY: a reference is passed and returned as a pointer is.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Arc<T>) -> &'a T, Step>(step) }
}

const fn slice_of_vec<T>() -> SliceAt {
    let step: for<'a> fn(&'a Vec<T>) -> &'a [T] = Vec::as_slice;
    // SAFETY: a reference to a slice is returned as a pointer to one is, whatever the
    // items are.
    unsafe { std::mem::transmute::<for<'a> fn(&'a Vec<T>) -> &'a [T], SliceAt>(step) }
}

impl<T: OutputType> Shows<Option<T>> {
    pub(crate) const fn option() -> Self {
        Self::by(Way::Nullable(
            step_into_option::<T>(),
            const { &way_of::<T>() },
        ))
    }
}

impl<T: OutputType> Shows<Vec<T>> {
    pub(crate) const fn vec() -> Self {
        Self::by(Way::List(slice_of_vec::<T>(), const { &Item::of::<T>() }))
    }
}

impl<T: OutputType + ?Sized> Shows<Box<T>> {
    pub(crate) const fn boxed() -> Self {
        // What is known has a size, so the `Box` is one pointer.
        Self::before(const { &any_way_of::<T>() }, None)
    }
}

impl<T: OutputType + ?Sized> Shows<&T> {
    pub(crate) const fn reference() -> Self {
        Self::before(const { &any_way_of::<T>() }, None)
    }
}

impl<T: OutputType + ?Sized> Shows<Arc<T>> {
    pub(crate) const fn shared() -> Self {
        // No way of a type without a size is known, so `before` does not use the step.
        Self::before(const { &any_way_of::<T>() }, Some(step_into_arc::<T>()))
    }
}

/// [`Output::view`], for a value there is only the address of.
///
/// # Safety
///
/// There is one of the right type at the address, and the view is gone before it is.
type ViewAt = unsafe fn(*const u8) -> View<'static>;

struct ViewOf<T>(PhantomData<T>);

impl<T: Output> ViewOf<T> {
    const AT: ViewAt = {
        let view: for<'a> fn(&'a T) -> View<'a> = T::view;
        // SAFETY: a reference is passed as a pointer is, and the two results only
        // differ in their lifetime. Who calls it knows that there is a `T`.
        unsafe { std::mem::transmute::<for<'a> fn(&'a T) -> View<'a>, ViewAt>(view) }
    };
}

/// A [`Way`], and the function in it if there is nothing but that: nearly every value
/// is a scalar.
#[derive(Clone, Copy)]
struct Look {
    view: Option<ViewAt>,
    way: Way,
}

impl Look {
    const fn by(way: Way) -> Self {
        Self {
            view: match way {
                Way::Coded(view) | Way::Code(view, _) => Some(view),
                _ => None,
            },
            way,
        }
    }
}

/// The view of a value.
///
/// # Safety
///
/// `look` is that of the type of the value at `at`, which is there for `'a`.
#[inline]
unsafe fn view_at<'a>(at: *const u8, look: &'static Look) -> View<'a> {
    if let Some(view) = look.view {
        // SAFETY: as above.
        return unsafe { view(at) };
    }
    match &look.way {
        Way::Object(table) => View::plain(HeldObject {
            start: at,
            table: &table.get().table,
            of: PhantomData,
        }),
        // SAFETY: as above, and `step` is for the type that `look` is of.
        Way::Nullable(step, inner) => unsafe { view_nullable(step(at), inner) },
        // SAFETY: as above.
        way => unsafe { view_through(at, way) },
    }
}

/// The view of what is in an `Option`, where `at` is that or null.
///
/// # Safety
///
/// `inner` is that of the type of the value at `at`, which is there for `'a` if `at`
/// is not null.
#[inline(never)]
unsafe fn view_nullable<'a>(at: *const u8, inner: &'static Way) -> View<'a> {
    if at.is_null() {
        return View::null();
    }
    if let Way::Coded(view) | Way::Code(view, _) = inner {
        // SAFETY: as above.
        let mut view = unsafe { view(at) };
        view.nullable = true;
        return view;
    }
    // SAFETY: as above.
    let mut view = unsafe { view_through(at, inner) };
    view.nullable = true;
    view
}

/// # Safety
///
/// As for [`view_at`].
#[inline(never)]
unsafe fn view_through<'a>(mut at: *const u8, mut way: &'static Way) -> View<'a> {
    let mut nullable = false;
    // SAFETY: `at` is where a value of the type of `way` is. Each step gets the
    // address of what is in that value, and goes on with the way of it. All of it is
    // there for as long as the value is.
    let mut view = loop {
        way = match way {
            Way::Unknown => break View::null(),
            Way::Coded(view) | Way::Code(view, _) => break unsafe { view(at) },
            Way::Object(table) => {
                break View::plain(HeldObject {
                    start: at,
                    table: &table.get().table,
                    of: PhantomData,
                });
            }
            Way::Nullable(step, inner) => {
                at = unsafe { step(at) };
                if at.is_null() {
                    return View::null();
                }
                nullable = true;
                inner
            }
            Way::Through(step, inner) => {
                at = unsafe { step(at) };
                inner
            }
            Way::Behind(inner) => {
                at = unsafe { at.cast::<*const u8>().read() };
                inner
            }
            Way::List(items, item) => {
                let items = unsafe { items(at) };
                break View::items_at(Slice {
                    start: items.cast(),
                    len: items.len(),
                    item,
                    of: PhantomData,
                });
            }
        };
    };
    view.nullable |= nullable;
    view
}

/// The items of a list that are next to each other, without their type.
#[derive(Clone, Copy)]
pub(super) struct Slice<'a> {
    start: *const u8,
    len: usize,
    item: &'static Item,
    of: PhantomData<&'a dyn Output>,
}

pub(crate) struct Item {
    size: usize,
    look: Look,
}

impl Item {
    const fn of<T: OutputType>() -> Self {
        Self {
            size: size_of::<T>(),
            look: Look::by(way_of::<T>()),
        }
    }
}

// SAFETY: it is a reference to items that can be shared with other threads and sent
// to them, as anything that is `Output` can.
unsafe impl Send for Slice<'_> {}
// SAFETY: as above.
unsafe impl Sync for Slice<'_> {}

impl<'a> Slice<'a> {
    pub(super) fn new<T: Output>(items: &'a [T]) -> Self {
        Self {
            start: items.as_ptr().cast(),
            len: items.len(),
            item: const {
                &Item {
                    size: size_of::<T>(),
                    look: Look::by(Way::Coded(ViewOf::<T>::AT)),
                }
            },
            of: PhantomData,
        }
    }

    pub(super) const fn len(self) -> usize {
        self.len
    }

    /// The item at `index`, or `null` if there are not that many.
    #[inline]
    pub(super) fn at(self, index: usize) -> View<'a> {
        if index >= self.len {
            return View::null();
        }
        // SAFETY: there are `len` items of this size from `start` on, which `way` is
        // for. They are there for `'a`.
        unsafe { view_at(self.start.add(index * self.item.size), &self.item.look) }
    }
}

/// The value of a field that an object holds.
#[doc(hidden)]
#[inline]
pub fn held<S: HeldFields>(object: &S, slot: u16) -> View<'_> {
    let fields = const { S::FIELDS.entries() };
    // SAFETY: `S::FIELDS` is right about `S`. The view is borrowed from the object
    // by the lifetime that this function returns it with.
    unsafe { view_of(std::ptr::from_ref(object).cast(), fields, slot) }
}

/// An object that only holds its fields, without its type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct HeldObject<'a> {
    start: *const u8,
    table: &'static ObjectTable,
    of: PhantomData<&'a dyn Output>,
}

// SAFETY: it is a reference to an object that can be shared with other threads,
// since `new` only takes those.
unsafe impl Send for HeldObject<'_> {}
// SAFETY: as above.
unsafe impl Sync for HeldObject<'_> {}

impl<'a> HeldObject<'a> {
    /// The table has the fields that `S` has, and no others.
    const fn table_of<S: HeldFields>(name: ObjectName) -> ObjectTable {
        ObjectTable {
            name,
            fields: S::FIELDS.entries(),
            ..ObjectTable::EMPTY
        }
    }

    #[inline]
    pub(super) const fn table(self) -> &'static ObjectTable {
        self.table
    }

    /// Two of one type at the same place are the same, even without a size: all
    /// there is to an object like this is what is there.
    pub(super) fn address(self) -> usize {
        self.start as usize
    }

    #[inline]
    pub(super) fn held(self, slot: u16) -> View<'a> {
        // SAFETY: the table is from `table_of` for the type of the object, which is
        // there for `'a`.
        unsafe { view_of(self.start, self.table.fields, slot) }
    }
}

/// An object whose type has a table with its name.
#[doc(hidden)]
#[inline]
pub fn plain<S: HeldFields + OutputType + Send + Sync>(object: &S) -> HeldObject<'_> {
    HeldObject {
        start: std::ptr::from_ref(object).cast(),
        table: const { &HeldObject::table_of::<S>(ObjectName::Static(S::TYPE_REF.table_name())) },
        of: PhantomData,
    }
}

/// The same for a type that registers itself in code.
#[doc(hidden)]
#[inline]
pub fn plain_coded<S: HeldFields + OutputType + Send + Sync>(object: &S) -> HeldObject<'_> {
    HeldObject {
        start: std::ptr::from_ref(object).cast(),
        table: const { &HeldObject::table_of::<S>(ObjectName::Code(S::type_name)) },
        of: PhantomData,
    }
}

/// # Safety
///
/// `fields` is right about what is at `object`, which is there for `'a`.
unsafe fn view_of<'a>(object: *const u8, fields: &'static [HeldField], slot: u16) -> View<'a> {
    match fields.get(usize::from(slot)) {
        // SAFETY: as above, so the place is in the object.
        Some(field) => unsafe { view_at(object.add(field.offset), &field.look) },
        None => View::null(),
    }
}

/// The same for a field of an input object.
#[doc(hidden)]
pub struct ReadField {
    name: &'static str,
    description: &'static str,
    ops: Ops,
    offset: usize,
    options: ReadOptions,
}

/// The same for a field of an input object, whose type is `T` and no supertype of it:
/// a `T` is put there. That is why `at` is `*mut`, which is invariant.
///
/// # Safety
///
/// As for [`held_field`].
#[doc(hidden)]
pub const unsafe fn read_field<T: InputType>(
    name: &'static str,
    description: &'static str,
    start: *const u8,
    align: usize,
    at: *mut T,
) -> ReadField {
    // SAFETY: as the caller says.
    let offset = unsafe { offset_of(start, align, at.cast(), align_of::<T>()) };
    ReadField {
        name,
        description,
        ops: const { ops_of::<T>() },
        offset,
        options: ReadOptions::NONE,
    }
}

/// A field that is not in the schema, and is always its default.
///
/// # Safety
///
/// As for [`read_field`].
#[doc(hidden)]
pub const unsafe fn skipped_field<T: Default>(
    start: *const u8,
    align: usize,
    at: *mut T,
) -> ReadField {
    // SAFETY: as the caller says.
    let offset = unsafe { offset_of(start, align, at.cast(), align_of::<T>()) };
    ReadField {
        name: "",
        description: "",
        ops: Ops::new(const { &made_of::<T>() }),
        offset,
        options: ReadOptions {
            role: Role::Skipped,
            ..ReadOptions::NONE
        },
    }
}

impl ReadField {
    /// The options have to be for the type that the field at `at` has, which is the
    /// one that `read_field` got. An entry with others is in no table: it takes an
    /// `unsafe` block to make one, which has to have this right.
    #[must_use]
    pub const fn with<T>(self, _at: *mut T, options: Options<T>) -> Self {
        Self {
            options: options.all,
            ..self
        }
    }

    /// Its name and its description, its type, and what most fields do not have.
    /// `None` if it is not in the schema.
    pub(crate) fn describe(&self) -> Option<([&'static str; 2], AnyType, InputMore)> {
        let ReadOptions {
            role,
            default_value,
            extra,
            ..
        } = self.options;
        let more = InputMore {
            default_value,
            extra,
        };
        let texts = [self.name, self.description];
        (role != Role::Skipped).then_some((texts, AnyType::Read(self.ops), more))
    }
}

/// What few fields of an input object have.
#[doc(hidden)]
pub struct ReadOptions {
    role: Role,
    default: Option<(FillAt, Fill)>,
    default_value: Option<DefaultValue>,
    check: Option<Check>,
    /// Whether errors are not to say what the value was.
    secret: bool,
    extra: Option<&'static InputValueExtra>,
}

impl ReadOptions {
    const NONE: Self = Self {
        role: Role::Named,
        default: None,
        default_value: None,
        check: None,
        secret: false,
        extra: None,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// It is read from the value of its name.
    Named,
    /// It is read from the whole object.
    Flattened,
    /// It is not in the schema, and always has its default.
    Skipped,
}

/// A `fn() -> T`, where `T` is the type of the field.
type Fill = unsafe fn();
/// What puts what it returns at an address.
type FillAt = unsafe fn(*mut u8, Fill);
/// A `fn(&mut T, bool) -> Option<Refusal>`.
type Check = unsafe fn(*mut u8, bool) -> Option<Refusal>;

/// How a value of the type `T` is read, for the functions here that all types share.
///
/// What is in it can only be made here, so it is right about `T`.
#[doc(hidden)]
pub struct Reads<T: InputType> {
    ops: Option<Ops>,
    /// What the schema has for it, if that is in the same table. It is here as well,
    /// as the table cannot be looked into while it is made, and it may lead back here.
    ty: Option<TypeRef>,
    raw: Option<fn(&T) -> Option<&T::RawValueType>>,
}

/// A [`ReadOps`], which may lead to a type that leads to it again. See [`TypeRef`].
#[derive(Clone, Copy)]
pub(crate) struct Ops(MaybeUninit<&'static ReadOps>);

impl Ops {
    const fn new(ops: &'static ReadOps) -> Self {
        Self(MaybeUninit::new(ops))
    }

    const fn get(self) -> &'static ReadOps {
        // SAFETY: there is a reference in every one that is made.
        unsafe { self.0.assume_init() }
    }
}

/// What is known of a type that values are read of.
struct ReadOps {
    size: usize,
    align: usize,
    /// Nothing if there is nothing to drop.
    drop: Option<unsafe fn(*mut u8)>,
    how: How,
}

/// How it is read, into room that there is for it.
///
/// A wrapper is a step around what it is of. So there is no code for `Option<T>` or
/// `Vec<T>` but what puts one together, whose layout only the compiler knows.
enum How {
    /// It is asked to.
    Code {
        ty: TypeRef,
        qualified: fn() -> Text,
        read: unsafe fn(*mut u8, &mut Option<Value>) -> Option<Box<InputErrorParts>>,
        write: unsafe fn(*const u8) -> crate::Result<Value>,
    },
    Object {
        ty: TypeRef,
        name: ObjectName,
        fields: &'static [ReadField],
        /// Whether one of the fields is flattened.
        flattened: bool,
    },
    Enum {
        ty: TypeRef,
        name: ObjectName,
        names: &'static [&'static str],
        /// One for each of these names, in a row.
        values: *const u8,
        /// How many values there are.
        len: usize,
        view: ViewAt,
    },
    Nullable {
        inner: Ops,
        /// Turns the `T` at an address into an `Option<T>` there, or makes a `None`
        /// where nothing is.
        make: unsafe fn(*mut u8, bool),
        step: Step,
    },
    Boxed(Ops),
    Shared {
        inner: Ops,
        /// Moves the `T` at the second address into an `Arc` at the first.
        make: unsafe fn(*mut u8, *mut u8),
        step: Step,
    },
    List {
        inner: Ops,
        /// Makes a `Vec` at the first address of the items at the second, of which
        /// there are as many as the first number says, in room for the second.
        make: unsafe fn(*mut u8, *mut u8, usize, usize),
        items: SliceAt,
    },
}

// SAFETY: the pointer in there is to values that are `Send` and never change.
unsafe impl Sync for ReadOps {}

impl ReadOps {
    const fn of<T>(how: How) -> Self {
        Self {
            size: size_of::<T>(),
            align: align_of::<T>(),
            drop: if std::mem::needs_drop::<T>() {
                // SAFETY: the two only differ in what the pointer is to, and who calls
                // it knows that there is a `T`.
                Some(unsafe {
                    std::mem::transmute::<unsafe fn(*mut T), unsafe fn(*mut u8)>(
                        std::ptr::drop_in_place::<T>,
                    )
                })
            } else {
                None
            },
            how,
        }
    }
}

/// A `T` that is asked to read itself.
const fn coded_of<T: InputType>() -> ReadOps {
    let write: for<'a> fn(&'a T) -> crate::Result<Value> = T::to_value;
    ReadOps::of::<T>(How::Code {
        ty: T::TYPE_REF,
        qualified: T::qualified_type_name,
        read: read_at::<T>,
        // SAFETY: a reference is passed as a pointer is, and who calls it knows that
        // there is a `T`.
        write: unsafe {
            std::mem::transmute::<
                for<'a> fn(&'a T) -> crate::Result<Value>,
                unsafe fn(*const u8) -> crate::Result<Value>,
            >(write)
        },
    })
}

/// The same for a field that is not in the schema, so `T` need not be a type of it.
const fn made_of<T: Default>() -> ReadOps {
    ReadOps::of::<T>(How::Code {
        ty: TypeRef::UNSET,
        qualified: || Text::Borrowed(""),
        read: made_at::<T>,
        // It is not written.
        write: nothing_at,
    })
}

/// # Safety
///
/// There is nothing to it: it reads nothing.
unsafe fn nothing_at(_: *const u8) -> crate::Result<Value> {
    Ok(Value::Null)
}

const fn ops_of<T: InputType>() -> Ops {
    match T::READS.ops {
        Some(ops) => ops,
        None => Ops::new(const { &coded_of::<T>() }),
    }
}

impl<T: InputType> Reads<T> {
    pub const UNKNOWN: Self = Self {
        ops: None,
        ty: None,
        raw: None,
    };

    const fn by(ops: Ops) -> Self {
        Self {
            ops: Some(ops),
            ty: None,
            raw: None,
        }
    }

    /// Whether it is, for the defaults of `InputType`.
    ///
    /// # Panics
    ///
    /// If it is not, which makes it an error of the compiler: it is for constants.
    pub(crate) const fn expect(self) {
        assert!(
            self.ops.is_some(),
            "an impl of `InputType` has to have `parse`, `to_value` and `as_raw_value`"
        );
    }

    /// What the schema has for a type with a table.
    pub(crate) const fn type_ref(self) -> Option<TypeRef> {
        self.ty
    }

    #[inline]
    pub(crate) fn raw(self, value: &T) -> Option<&T::RawValueType> {
        self.raw.and_then(|raw| raw(value))
    }
}

/// What a type is that is its own raw value.
fn itself<T>(value: &T) -> Option<&T> {
    Some(value)
}

impl<T: super::EnumType + InputType<RawValueType = T> + Output> Reads<T> {
    /// An enum that registers itself in code. It is one of its values.
    #[must_use]
    pub const fn enumeration() -> Self {
        Self {
            ops: Some(Ops::new(
                const {
                    &enum_of::<T>(
                        TypeRef::new(&TypeRefKind::Code(<T as InputType>::create_type_info)),
                        ObjectName::Code(<T as InputType>::type_name),
                    )
                },
            )),
            ty: None,
            raw: Some(itself),
        }
    }

    /// An enum with a table.
    #[must_use]
    pub const fn values(table: &'static EnumTable<T>) -> Self {
        Self {
            ops: Some(Ops::new(&table.ops)),
            ty: Some(TypeRef::new(&table.ty)),
            raw: Some(itself),
        }
    }
}

/// Not one more function for each step: the compiler goes through them for each enum.
#[inline]
const fn enum_of<T: super::EnumType + Output>(ty: TypeRef, name: ObjectName) -> ReadOps {
    ReadOps {
        size: size_of::<T>(),
        align: align_of::<T>(),
        // It can be copied.
        drop: None,
        how: How::Enum {
            ty,
            name,
            names: T::NAMES,
            values: T::VALUES.as_ptr().cast(),
            len: T::VALUES.len(),
            view: ViewOf::<T>::AT,
        },
    }
}

/// Everything there is to know of the enum `T`. It is for a `static`, as [`HeldTable`]
/// is.
#[doc(hidden)]
pub struct EnumTable<T> {
    ty: TypeRefKind,
    ops: ReadOps,
    of: PhantomData<fn(&mut T)>,
}

impl<T: super::EnumType + Output> EnumTable<T> {
    /// `this` is the table that this becomes.
    pub const fn new(
        this: &'static Self,
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        more: Option<&'static EnumDesc>,
        values: EnumValues,
    ) -> Self {
        Self {
            ty: TypeDesc::enum_type_with(rust_typename, qualified, description, values, more),
            ops: enum_of::<T>(TypeRef::new(&this.ty), ObjectName::Qualified(qualified)),
            of: PhantomData,
        }
    }
}

impl<T: InputType> Reads<Option<T>> {
    pub(crate) const fn option() -> Self {
        Self::by(Ops::new(
            const {
                assert!(size_of::<T>() <= size_of::<Option<T>>());
                assert!(align_of::<T>() <= align_of::<Option<T>>());
                &ReadOps::of::<Option<T>>(How::Nullable {
                    inner: ops_of::<T>(),
                    make: option_at::<T>,
                    step: step_into_option::<T>(),
                })
            },
        ))
    }
}

impl<T: InputType> Reads<Vec<T>> {
    pub(crate) const fn vec() -> Self {
        Self::by(Ops::new(
            const {
                &ReadOps::of::<Vec<T>>(How::List {
                    inner: ops_of::<T>(),
                    make: vec_at::<T>,
                    items: slice_of_vec::<T>(),
                })
            },
        ))
    }
}

impl<T: InputType> Reads<Box<T>> {
    pub(crate) const fn boxed() -> Self {
        Self::by(Ops::new(
            const { &ReadOps::of::<Box<T>>(How::Boxed(ops_of::<T>())) },
        ))
    }
}

impl<T: InputType> Reads<Arc<T>> {
    pub(crate) const fn shared() -> Self {
        Self::by(Ops::new(
            const {
                &ReadOps::of::<Arc<T>>(How::Shared {
                    inner: ops_of::<T>(),
                    make: arc_at::<T>,
                    step: step_into_arc::<T>(),
                })
            },
        ))
    }
}

/// Everything there is to know of the input object `S`, as [`HeldTable`] is for an
/// object.
#[doc(hidden)]
pub struct ReadTable<S, const N: usize> {
    ty: TypeRefKind,
    ops: ReadOps,
    fields: [ReadField; N],
    of: PhantomData<fn(&mut S)>,
}

impl<S: Send + Sync, const N: usize> ReadTable<S, N> {
    /// # Safety
    ///
    /// The entries have the places and the types of all fields of `S`, each one once,
    /// and `this` is the table that this becomes.
    pub const unsafe fn new(
        this: &'static Self,
        rust_typename: &'static str,
        qualified: &'static str,
        description: &'static str,
        more: Option<&'static InputObjectDesc>,
        fields: [ReadField; N],
    ) -> Self {
        Self {
            ops: ReadOps::of::<S>(How::Object {
                ty: TypeRef::new(&this.ty),
                name: ObjectName::Qualified(qualified),
                fields: &this.fields,
                flattened: any_flattened(&fields),
            }),
            ty: TypeDesc::input_object_with(
                rust_typename,
                qualified,
                description,
                InputFields::Read(&this.fields),
                more,
            ),
            fields,
            of: PhantomData,
        }
    }
}

impl<S: InputType<RawValueType = S>> Reads<S> {
    #[must_use]
    pub const fn object<const N: usize>(table: &'static ReadTable<S, N>) -> Self {
        Self {
            ops: Some(Ops::new(&table.ops)),
            ty: Some(TypeRef::new(&table.ty)),
            raw: Some(itself),
        }
    }
}

/// # Safety
///
/// There is room for an `Option<T>` at `to`, and there is a `T` if it says so.
unsafe fn option_at<T>(to: *mut u8, some: bool) {
    // SAFETY: as above. The `T` is moved out before the `Option` is put there.
    unsafe {
        to.cast::<Option<T>>().write(if some {
            Some(to.cast::<T>().read())
        } else {
            None
        });
    }
}

/// # Safety
///
/// There is room for a `Vec<T>` at `to`, and `len` items at `items` in memory of the
/// global allocator for `room` of them.
unsafe fn vec_at<T>(to: *mut u8, items: *mut u8, len: usize, room: usize) {
    // SAFETY: as above.
    unsafe {
        to.cast::<Vec<T>>()
            .write(Vec::from_raw_parts(items.cast(), len, room));
    }
}

/// # Safety
///
/// There is room for an `Arc<T>` at `to`, and a `T` at `value`, which is moved.
unsafe fn arc_at<T>(to: *mut u8, value: *mut u8) {
    // SAFETY: as above.
    unsafe {
        to.cast::<Arc<T>>()
            .write(Arc::new(value.cast::<T>().read()))
    };
}

/// # Safety
///
/// There is room for a `T` at `to`.
unsafe fn made_at<T: Default>(
    to: *mut u8,
    _value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    // SAFETY: as above.
    unsafe { to.cast::<T>().write(T::default()) };
    None
}

/// # Safety
///
/// There is room for a `T` at `to`. It is there unless an error is returned.
unsafe fn read_at<T: InputType>(
    to: *mut u8,
    value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    // It is moved out by hand, for otherwise there is code for every type that drops
    // it if there is a panic in here, and there is nothing that could.
    let read = ManuallyDrop::new(T::read_value(value));
    match &*read {
        // SAFETY: as above, and what is copied is not used again.
        Ok(value) => unsafe {
            std::ptr::copy_nonoverlapping(value, to.cast(), 1);
            None
        },
        // SAFETY: as above.
        Err(error) => Some(unsafe { std::ptr::read(error) }),
    }
}

/// # Safety
///
/// There is room for a `T` at `to`, and `default` is a `fn() -> T`.
unsafe fn default_at<T>(to: *mut u8, default: Fill) {
    // SAFETY: as above.
    unsafe {
        let default = std::mem::transmute::<Fill, fn() -> T>(default);
        to.cast::<T>().write(default());
    }
}

/// The options of a field of the type `T`.
#[doc(hidden)]
pub struct Options<T> {
    all: ReadOptions,
    /// It both takes and makes a `T`, so it is for no other type, however related.
    of: PhantomData<fn(T) -> T>,
}

impl<T> Options<T> {
    pub const NONE: Self = Self::new(ReadOptions::NONE);

    const fn new(all: ReadOptions) -> Self {
        Self {
            all,
            of: PhantomData,
        }
    }

    /// The field reads the whole object.
    #[must_use]
    pub const fn flattened(self) -> Self {
        Self::new(ReadOptions {
            role: Role::Flattened,
            ..self.all
        })
    }

    /// What the field is when it is not given.
    #[must_use]
    pub const fn or(self, text: Option<DefaultValue>, default: fn() -> T) -> Self {
        Self::new(ReadOptions {
            // SAFETY: it is only called as what it is, by the `default_at` with it.
            default: Some((default_at::<T>, unsafe {
                std::mem::transmute::<fn() -> T, Fill>(default)
            })),
            default_value: text,
            ..self.all
        })
    }

    /// What looks at the field once it is read, and is told whether it was given.
    #[must_use]
    pub const fn check(self, check: fn(&mut T, bool) -> Option<Refusal>) -> Self {
        Self::new(ReadOptions {
            // SAFETY: a reference is passed as a pointer is, and who calls it knows
            // that there is a `T`.
            check: Some(unsafe {
                std::mem::transmute::<fn(&mut T, bool) -> Option<Refusal>, Check>(check)
            }),
            ..self.all
        })
    }

    /// The errors do not say what the value was.
    #[must_use]
    pub const fn secret(self) -> Self {
        Self::new(ReadOptions {
            secret: true,
            ..self.all
        })
    }

    #[must_use]
    pub const fn extra(self, extra: &'static InputValueExtra) -> Self {
        Self::new(ReadOptions {
            extra: Some(extra),
            ..self.all
        })
    }
}

/// What a validator says of a field.
#[doc(hidden)]
pub struct Refusal {
    error: Box<InputErrorParts>,
    from: Cow<'static, str>,
}

/// What a validator says of a field.
#[doc(hidden)]
pub fn refusal<T: InputType>(error: InputValueError<T>) -> Option<Refusal> {
    Some(Refusal {
        error: error.parts,
        from: T::type_name(),
    })
}

const fn any_flattened(fields: &[ReadField]) -> bool {
    let mut index = 0;
    while index < fields.len() {
        if matches!(fields[index].options.role, Role::Flattened) {
            return true;
        }
        index += 1;
    }
    false
}

/// Reads an input object.
#[doc(hidden)]
pub fn read_object<S: ReadFields + InputType>(
    value: &mut Option<Value>,
) -> Result<S, Box<InputErrorParts>> {
    let mut object = MaybeUninit::<S>::uninit();
    let (fields, flattened) = const {
        let fields = S::FIELDS.entries();
        (fields, any_flattened(fields))
    };
    let start = object.as_mut_ptr().cast();
    // SAFETY: `S::FIELDS` is right about `S`, and there is room for one.
    match unsafe { read_all(value, fields, flattened, &S::type_name, start) } {
        // SAFETY: there was no error, so every field is there.
        None => Ok(unsafe { object.assume_init() }),
        Some(error) => Err(error),
    }
}

/// The fields that are read already. They are dropped with it.
struct Filled {
    object: *mut u8,
    fields: &'static [ReadField],
}

impl Drop for Filled {
    fn drop(&mut self) {
        for field in self.fields {
            if let Some(drop) = field.ops.get().drop {
                // SAFETY: only fields that are there are put in here, and `read_all`
                // forgets them when the object is complete.
                unsafe { drop(self.object.add(field.offset)) };
            }
        }
    }
}

/// Reads the fields into `object`, up to the first error. Without one all of them are
/// there, and with one none is.
///
/// # Safety
///
/// `fields` is right about a struct that there is room for at `object`.
unsafe fn read_all(
    value: &mut Option<Value>,
    fields: &'static [ReadField],
    flattened: bool,
    type_name: &dyn Fn() -> Cow<'static, str>,
    object: *mut u8,
) -> Option<Box<InputErrorParts>> {
    let mut values = match value.take().unwrap_or_default() {
        Value::Object(values) => values,
        value => return Some(InputErrorParts::expected(type_name(), value)),
    };
    let mut filled = Filled {
        object,
        fields: &[],
    };
    for (index, field) in fields.iter().enumerate() {
        let ReadField {
            name, ops, options, ..
        } = field;
        let mut value = match options.role {
            // A flattened field reads the whole object, so the others leave their
            // values in it.
            Role::Named if flattened => values.get(*name).cloned(),
            Role::Named => values.swap_remove(*name),
            Role::Flattened => Some(Value::Object(values.clone())),
            Role::Skipped => None,
        };
        let given = value.is_some() || options.default.is_none();
        // SAFETY: `fields` is right, so there is room for the field, and nothing is
        // there yet, since each one is in there once.
        let at = unsafe { object.add(field.offset) };
        let read = match options.default {
            Some((fill, default)) if !given => {
                // SAFETY: as above, and the options are for the type of the field.
                unsafe { fill(at, default) };
                None
            }
            // SAFETY: as above.
            _ => unsafe { read_one(ops.get(), at, &mut value) },
        };
        let refusal = match read {
            Some(error) => Some(Refusal {
                error,
                from: ops.get().name(),
            }),
            None => {
                filled.fields = &fields[..=index];
                // SAFETY: the field is there now, and nothing else uses it.
                options.check.and_then(|check| unsafe { check(at, given) })
            }
        };
        if let Some(Refusal { mut error, from }) = refusal {
            if options.role == Role::Named {
                error.push_step(PathSegment::Field((*name).to_owned()));
            }
            let mut error = error.propagated(from, type_name());
            if options.secret {
                error.hide_value();
            }
            return Some(error);
        }
    }
    std::mem::forget(filled);
    None
}

/// Room for values of one type, which are in there from the start on.
struct Room {
    start: *mut u8,
    /// How many are there. They are dropped with it.
    len: usize,
    /// For how many there is room.
    room: usize,
    ops: &'static ReadOps,
}

impl Room {
    const fn new(ops: &'static ReadOps) -> Self {
        Self {
            start: std::ptr::without_provenance_mut(ops.align),
            len: 0,
            room: 0,
            ops,
        }
    }

    /// `None` if that is more than there can be. It is as for a `Vec<T>`.
    fn layout(&self, room: usize) -> Option<Layout> {
        let size = self.ops.size.checked_mul(room)?;
        Layout::from_size_align(size, self.ops.align).ok()
    }

    /// Makes room for one more, and more than that if there are to be `all` of them.
    /// `false` if there cannot be.
    #[inline(never)]
    fn grow(&mut self, all: usize) -> bool {
        let room = self
            .room
            .saturating_mul(2)
            .max(4)
            .min(all)
            .max(self.len + 1);
        let (Some(old), Some(new)) = (self.layout(self.room), self.layout(room)) else {
            return false;
        };
        if new.size() > 0 {
            // SAFETY: neither has the size 0, and the memory there is, if there is
            // any, was allocated here with the layout `old`.
            let start = unsafe {
                if old.size() == 0 {
                    alloc::alloc(new)
                } else {
                    alloc::realloc(self.start, old, new.size())
                }
            };
            if start.is_null() {
                alloc::handle_alloc_error(new);
            }
            self.start = start;
        }
        self.room = room;
        true
    }

    /// Reads one more.
    #[inline]
    fn read(&mut self, all: usize, value: &mut Option<Value>) -> Option<Box<InputErrorParts>> {
        if self.len == self.room && !self.grow(all) {
            return Some(InputErrorParts::new(
                "There are too many items.".to_owned(),
                None,
            ));
        }
        // SAFETY: there is room for one more after the `len` that are there.
        let error = unsafe {
            let at = self.start.add(self.len * self.ops.size);
            read_one(self.ops, at, value)
        };
        if error.is_none() {
            self.len += 1;
        }
        error
    }

    /// The first of them, all of which are someone else's from now on, as is the
    /// memory.
    fn into_start(self) -> *mut u8 {
        ManuallyDrop::new(self).start
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        if let Some(drop) = self.ops.drop {
            for index in 0..self.len {
                // SAFETY: there are `len` of them, and they are not used again.
                unsafe { drop(self.start.add(index * self.ops.size)) };
            }
        }
        if let Some(layout) = self.layout(self.room).filter(|layout| layout.size() > 0) {
            // SAFETY: that is what it was allocated with.
            unsafe { alloc::dealloc(self.start, layout) };
        }
    }
}

impl ReadOps {
    /// The name of the type.
    fn name(&'static self) -> Cow<'static, str> {
        match self.how {
            How::Code { qualified, .. } => match qualified() {
                Cow::Borrowed(name) => Cow::Borrowed(name.strip_suffix('!').unwrap_or(name)),
                Cow::Owned(mut name) => {
                    if name.ends_with('!') {
                        name.pop();
                    }
                    Cow::Owned(name)
                }
            },
            How::Object { name, .. } | How::Enum { name, .. } => name.get(),
            How::Nullable { inner, .. } | How::Boxed(inner) | How::Shared { inner, .. } => {
                inner.get().name()
            }
            How::List { inner, .. } => Cow::Owned(format!("[{}]", inner.get().qualified())),
        }
    }

    /// The same, with a `!` at the end if it is not nullable.
    fn qualified(&'static self) -> Text {
        match self.how {
            How::Code { qualified, .. } => qualified(),
            How::Nullable { inner, .. } => inner.get().name(),
            How::Boxed(inner) | How::Shared { inner, .. } => inner.get().qualified(),
            How::Object { .. } | How::Enum { .. } | How::List { .. } => {
                Cow::Owned(format!("{}!", self.name()))
            }
        }
    }
}

/// [`read_into`], without a call of it for a scalar, as nearly every value is.
///
/// # Safety
///
/// As for [`read_into`].
#[inline]
unsafe fn read_one(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    if let How::Code { read, .. } = ops.how {
        // SAFETY: as above.
        return unsafe { read(to, value) };
    }
    // SAFETY: as above.
    unsafe { read_into(ops, to, value) }
}

/// Reads a value into `to`. It is there unless an error is returned.
///
/// # Safety
///
/// There is room for a value of the type of `ops`.
unsafe fn read_into(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    match &ops.how {
        // SAFETY: as above.
        How::Code { read, .. } => unsafe { read(to, value) },
        // SAFETY: as above. The fields are those of the type, as `ReadTable` says.
        How::Object {
            fields,
            flattened,
            name,
            ..
        } => unsafe { read_all(value, fields, *flattened, &|| name.get(), to) },
        How::Enum {
            name,
            names,
            values,
            len,
            ..
        } => {
            let mut index = 0;
            let error = find_name(value, names, *len, &|| name.get(), &mut index);
            if error.is_none() {
                // SAFETY: there is a value for each name, which can be copied.
                unsafe {
                    match ops.size {
                        // As nearly every enum is, and there is no call for it then.
                        1 => to.write(values.add(index).read()),
                        size => values.add(index * size).copy_to_nonoverlapping(to, size),
                    }
                };
            }
            error
        }
        How::Nullable { inner, make, .. } => {
            let some = !matches!(value, None | Some(Value::Null));
            // SAFETY: an `Option` has room for what it is of. That is there then, and
            // `make` turns it into the `Option`.
            unsafe {
                if some && let Some(error) = read_one(inner.get(), to, value) {
                    return Some(error);
                }
                make(to, some);
            }
            None
        }
        // SAFETY: as above.
        How::Boxed(_) | How::Shared { .. } => unsafe { read_behind(ops, to, value) },
        // SAFETY: as above.
        How::List { inner, make, .. } => unsafe { read_list(ops, inner.get(), *make, to, value) },
    }
}

/// Reads what a `Box` or an `Arc` is of, and nothing for any other type.
///
/// # Safety
///
/// As for [`read_into`].
#[inline(never)]
unsafe fn read_behind(
    ops: &'static ReadOps,
    to: *mut u8,
    value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    let (inner, make) = match ops.how {
        How::Boxed(inner) => (inner, None),
        How::Shared { inner, make, .. } => (inner, Some(make)),
        _ => return Some(InputErrorParts::expected(ops.name(), Value::Null)),
    };
    let mut room = Room::new(inner.get());
    let error = room.read(1, value);
    if error.is_some() {
        return error;
    }
    match make {
        // SAFETY: a `Box` is a pointer to a value in memory of the global allocator
        // with the layout of the value, which is what is in `room`.
        None => unsafe { to.cast::<*mut u8>().write(room.into_start()) },
        Some(make) => {
            room.len = 0;
            // SAFETY: the value is there, and `room` does not drop it any more.
            unsafe { make(to, room.start) };
        }
    }
    None
}

/// Reads a list. A value that is neither a list nor null stands for a list of one.
///
/// # Safety
///
/// There is room for a `Vec` of values of the type of `inner`, which `make` is for.
#[inline(never)]
unsafe fn read_list(
    ops: &'static ReadOps,
    inner: &'static ReadOps,
    make: unsafe fn(*mut u8, *mut u8, usize, usize),
    to: *mut u8,
    value: &mut Option<Value>,
) -> Option<Box<InputErrorParts>> {
    let mut items = Room::new(inner);
    let wrong = |error: Box<InputErrorParts>| error.propagated(inner.name(), ops.name());
    match value.take().unwrap_or_default() {
        Value::List(values) => {
            let all = values.len();
            let mut values = values.into_iter();
            // Each is moved once, from the list to where it is read from.
            let mut value = values.next();
            while value.is_some() {
                if let Some(error) = items.read(all, &mut value) {
                    let mut error = wrong(error);
                    error.push_step(PathSegment::Index(items.len));
                    return Some(error);
                }
                value = values.next();
            }
        }
        Value::Null => return Some(InputErrorParts::expected(ops.name(), Value::Null)),
        value => {
            if let Some(error) = items.read(1, &mut Some(value)) {
                return Some(wrong(error));
            }
        }
    }
    let (len, room) = (items.len, items.room);
    // SAFETY: `len` items are there, in memory for `room` of them.
    unsafe { make(to, items.into_start(), len, room) };
    None
}

/// The value of what is at `at`, or the first error.
///
/// # Safety
///
/// A value of the type of `ops` is there.
unsafe fn write_from(ops: &'static ReadOps, at: *const u8) -> crate::Result<Value> {
    // SAFETY: each step gets the address of what is in the value that is there, and
    // goes on with the type of it.
    unsafe {
        match ops.how {
            How::Code { write, .. } => write(at),
            How::Object { fields, .. } => write_all(at, fields),
            How::Enum { view, .. } => Ok(match view(at).kind {
                Kind::Enum(name) => super::enum_name_value(name),
                _ => Value::Null,
            }),
            How::Nullable { inner, step, .. } => {
                let at = step(at);
                if at.is_null() {
                    return Ok(Value::Null);
                }
                write_from(inner.get(), at)
            }
            How::Boxed(inner) => write_from(inner.get(), at.cast::<*const u8>().read()),
            How::Shared { inner, step, .. } => write_from(inner.get(), step(at)),
            How::List { inner, items, .. } => {
                let (inner, items) = (inner.get(), items(at));
                (0..items.len())
                    .map(|index| write_from(inner, items.cast::<u8>().add(index * inner.size)))
                    .collect::<crate::Result<_>>()
                    .map(Value::List)
            }
        }
    }
}

/// Reads a value whose type has a [`Reads`].
#[inline]
pub(crate) fn read<T: InputType>(value: &mut Option<Value>) -> Result<T, Box<InputErrorParts>> {
    let mut room = MaybeUninit::<T>::uninit();
    // SAFETY: there is room for a `T`.
    match unsafe { read_into(ops_of::<T>().get(), room.as_mut_ptr().cast(), value) } {
        // SAFETY: there was no error, so it is there.
        None => Ok(unsafe { room.assume_init() }),
        Some(error) => Err(error),
    }
}

/// The value of one whose type has a [`Reads`].
#[inline]
pub(crate) fn write<T: InputType>(value: &T) -> crate::Result<Value> {
    // SAFETY: a `T` is there.
    unsafe { write_from(ops_of::<T>().get(), std::ptr::from_ref(value).cast()) }
}

/// The value of an input object, or the first error.
#[doc(hidden)]
pub fn write_object<S: ReadFields>(object: &S) -> crate::Result<Value> {
    let fields = const { S::FIELDS.entries() };
    // SAFETY: `S::FIELDS` is right about `S`.
    unsafe { write_all(std::ptr::from_ref(object).cast(), fields) }
}

/// # Safety
///
/// `fields` is right about what is at `object`.
unsafe fn write_all(object: *const u8, fields: &'static [ReadField]) -> crate::Result<Value> {
    let mut values = IndexMap::with_capacity_and_hasher(fields.len(), Default::default());
    for field in fields {
        let role = field.options.role;
        if role == Role::Skipped {
            continue;
        }
        // SAFETY: as above, so the field is there.
        let value = unsafe { write_from(field.ops.get(), object.add(field.offset)) }?;
        match (role, value) {
            (Role::Flattened, Value::Object(more)) => values.extend(more),
            (Role::Flattened, _) => {}
            (_, value) => {
                values.insert(Name::new(field.name), value);
            }
        }
    }
    Ok(Value::Object(values))
}

/// What `InputType::parse` returns for what `InputType::read_value` does.
#[doc(hidden)]
#[inline]
pub fn from_read<T>(value: Result<T, Box<InputErrorParts>>) -> InputValueResult<T> {
    value.map_err(InputValueError::from_parts)
}

/// What the validator of an input object says.
#[doc(hidden)]
pub fn rejected<S, T>(error: InputValueError<T>) -> Result<S, Box<InputErrorParts>> {
    Err(error.parts)
}

/// The [`Fields`] of an object, `Self`. Each one is the name of the field in the
/// struct, its name in the schema, its description, and what else is to be said of
/// it.
///
/// A field of a packed struct cannot be borrowed:
///
/// ```compile_fail,E0080
/// #[derive(graphql_turbo::SimpleObject)]
/// #[repr(packed)]
/// struct Packed {
///     small: bool,
///     wide: f64,
/// }
/// # fn main() {
/// graphql_turbo::resolver_utils::plain(&Packed { small: true, wide: 0.5 });
/// # }
/// ```
///
/// The fields are those of no other struct:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::resolver_utils::{Fields, HeldField};
/// struct Small {
///     value: bool,
/// }
/// struct Large {
///     value: String,
/// }
///
/// impl Small {
///     const FIELDS: Fields<Large, HeldField> =
///         graphql_turbo::__held_fields!(value "value" "" []);
/// }
/// ```
///
/// Nor are they those of a union:
///
/// ```compile_fail
/// # use graphql_turbo::resolver_utils::{Fields, HeldField};
/// union Either {
///     number: u64,
///     text: &'static str,
/// }
///
/// impl Either {
///     const FIELDS: Fields<Self, HeldField> =
///         graphql_turbo::__held_fields!(text "text" "" []);
/// }
/// ```
///
/// A table is for the type that it is made of, and what is written in it is no way
/// around `unsafe`:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::resolver_utils::HeldTable;
/// struct Small {
///     value: bool,
/// }
/// struct Large {
///     value: String,
/// }
/// static TABLE: HeldTable<Large, 1> =
///     graphql_turbo::__held_fields!(@table TABLE Small ["" "" ""] value "value" "" []);
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0133
/// # use graphql_turbo::resolver_utils::HeldTable;
/// struct Small {
///     value: bool,
/// }
/// static TABLE: HeldTable<Small, 1> = graphql_turbo::__held_fields!(
///     @table TABLE Small ["" "" "" std::mem::zeroed()] value "value" "" []
/// );
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0133
/// # use graphql_turbo::resolver_utils::HeldTable;
/// struct Small {
///     value: bool,
/// }
/// static TABLE: HeldTable<Small, 1> = graphql_turbo::__held_fields!(
///     @made TABLE Small ["" "" ""] (std::mem::zeroed()) value "value" "" []
/// );
/// # fn main() {}
/// ```
///
/// Nor is a call of the functions that this is made of:
///
/// ```compile_fail,E0133
/// use graphql_turbo::resolver_utils::held_field;
///
/// let (one, two) = (1_u8, 2_u8);
/// held_field::<bool>("", "", &raw const one, 1, (&raw const two).cast());
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __held_fields {
    // The entries of the table of the type `$ty`.
    (@entries $ty:ident; $($field:ident $name:literal $description:literal [$($extra:expr)?]),*) => {{
        let __gql_object = $crate::resolver_utils::mem::MaybeUninit::<$ty>::uninit();
        let __gql_object = &raw const __gql_object as *const $ty;
        // This does not compile if one is no field of the type itself, nor for a union,
        // whose patterns have no `..`.
        // SAFETY: nothing of the object is read, for the pattern takes nothing of it.
        unsafe { let $ty { $($field: _,)* .. } = *__gql_object; }
        let __gql_start = __gql_object as *const _;
        let __gql_align = $crate::resolver_utils::mem::align_of::<$ty>();
        [$(
            // SAFETY: only the place is taken, and it is in the object.
            unsafe {
                $crate::resolver_utils::held_field(
                    $name,
                    $description,
                    __gql_start,
                    __gql_align,
                    &raw const (*__gql_object).$field,
                )
            }$(.with(const { &$extra }))?
        ),*]
    }};
    // The `HeldTable` of that type, which is the static `$this`, with what the schema
    // says of it.
    (
        @table $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal]
        $($entries:tt)*
    ) => {
        $crate::__held_fields!(
            @made $this $ty [$rust_name $name $description]
            ($crate::resolver_utils::mem::Option::None) $($entries)*
        )
    };
    // What most types have not is the constant `$more`.
    (
        @table $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal $more:expr]
        $($entries:tt)*
    ) => {{
        let __gql_more = $crate::resolver_utils::mem::Option::Some(const { &$more });
        $crate::__held_fields!(
            @made $this $ty [$rust_name $name $description] (__gql_more) $($entries)*
        )
    }};
    (
        @made $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal]
        ($more:expr) $($entries:tt)*
    ) => {{
        // What comes from outside is not in the `unsafe` block.
        let __gql_fields = $crate::__held_fields!(@entries $ty; $($entries)*);
        let __gql_more = $more;
        // SAFETY: the places are those of fields of an object of this type, and it is
        // this static that the table is for.
        unsafe { $crate::resolver_utils::HeldTable::<$ty, _>::new(
            &$this,
            $crate::resolver_utils::mem::concat!(
                $crate::resolver_utils::mem::module_path!(), "::", $rust_name
            ),
            $name,
            $description,
            __gql_more,
            __gql_fields,
        ) }
    }};
    ($($field:ident $name:literal $description:literal [$($extra:expr)?]),* $(,)?) => {{
        // What comes from outside is not in the `unsafe` block.
        let entries: &'static [_] = &const {
            $crate::__held_fields!(
                @entries Self; $($field $name $description [$($extra)?]),*
            )
        };
        // SAFETY: the places are those of fields of an object of this type.
        unsafe { $crate::resolver_utils::Fields::<Self, _>::new(entries) }
    }};
}

/// The same for an input object, which has to have every field of the struct. The
/// rest of an entry are the calls on [`Options`] for it. The fields that are not in
/// the schema are at the end, after a `;`.
///
/// ```
/// use graphql_turbo::resolver_utils::{Fields, ReadField};
///
/// struct Size {
///     width: i32,
///     height: i32,
/// }
///
/// impl Size {
///     const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(
///         width "width" "" [],
///         height "height" "" [(.or(None, || 2))],
///     );
/// }
///
/// assert_eq!(Size::FIELDS.entries().len(), 2);
/// ```
///
/// One is missing here:
///
/// ```compile_fail,E0027
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(
///     width "width" "" [],
/// );
/// # }
/// ```
///
/// And there twice here:
///
/// ```compile_fail,E0025
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(
///     width "width" "" [],
///     height "height" "" [],
///     width "again" "" [],
/// );
/// # }
/// ```
///
/// A default is not in an `unsafe` block, nor may it be of another type:
///
/// ```compile_fail,E0133
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # struct Size {
/// #     width: i32,
/// # }
/// unsafe fn width() -> i32 {
///     1
/// }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(
///     width "width" "" [(.or(None, || width()))],
/// );
/// # }
/// ```
///
/// ```compile_fail,E0308
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(
///     width "width" "" [(.or(None, || 1_i64))],
/// );
/// # }
/// ```
///
/// The fields are those of no other struct, nor of a union:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # struct Size {
/// #     width: i32,
/// # }
/// struct Large {
///     width: String,
/// }
/// # impl Size {
/// const FIELDS: Fields<Large, ReadField> = graphql_turbo::__read_fields!(width "width" "" []);
/// # }
/// ```
///
/// ```compile_fail
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// union Either {
///     width: i32,
/// }
/// impl Either {
///     const FIELDS: Fields<Self, ReadField> = graphql_turbo::__read_fields!(width "width" "" []);
/// }
/// ```
///
/// A field that is a `fn(&'a str)` is not one that is only for a `&'static str`, although
/// that is a supertype of it. It would keep the text of a caller for good:
///
/// ```compile_fail
/// use std::borrow::Cow;
///
/// use graphql_turbo::{registry::*, *};
///
/// struct Keep<'a>(fn(&'a str));
///
/// impl InputType for Keep<'static> {
///     type RawValueType = Self;
///
///     fn type_name() -> Cow<'static, str> {
///         "Keep".into()
///     }
///
///     fn create_type_info(registry: &mut Registry) -> Text {
///         <bool as InputType>::create_type_info(registry)
///     }
///
///     fn parse(_: Option<Value>) -> InputValueResult<Self> {
///         Ok(Keep(|_| {}))
///     }
///
///     fn to_value(&self) -> Result<Value> {
///         Ok(Value::Null)
///     }
///
///     fn as_raw_value(&self) -> Option<&Self> {
///         Some(self)
///     }
/// }
///
/// #[derive(InputObject)]
/// struct Holder<'a> {
///     keep: Keep<'a>,
/// }
/// # fn main() {}
/// ```
///
/// A table is for the type that it is made of, and what is written in it is no way
/// around `unsafe`:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::resolver_utils::ReadTable;
/// struct Small {
///     value: u8,
/// }
/// struct Large {
///     value: String,
/// }
/// static TABLE: ReadTable<Large, 1> =
///     graphql_turbo::__read_fields!(@table TABLE Small ["" "" ""] value "value" "" []);
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0133
/// # use graphql_turbo::resolver_utils::{Fields, ReadField};
/// # const unsafe fn seven() -> fn() -> u8 {
/// #     || 7
/// # }
/// struct Small {
///     value: u8,
/// }
/// impl Small {
///     const FIELDS: Fields<Self, ReadField> =
///         graphql_turbo::__read_fields!(value "value" "" [(.or(None, seven()))]);
/// }
/// ```
///
/// ```compile_fail,E0133
/// use graphql_turbo::resolver_utils::read_field;
///
/// let (one, mut two) = (1_u8, 2_u8);
/// read_field::<bool>("", "", &raw const one, 1, (&raw mut two).cast());
/// ```
///
/// ```compile_fail,E0133
/// use graphql_turbo::resolver_utils::skipped_field;
///
/// let (one, mut two) = (1_u8, 2_u8);
/// skipped_field::<bool>(&raw const one, 1, (&raw mut two).cast());
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __read_fields {
    // The entries of the table of the struct `$ty`.
    (
        @entries $ty:ident;
        $($field:ident $name:literal $description:literal [$(($($options:tt)+))?]),* $(,)?
        $(; $($skipped:ident),+)?
    ) => {{
        let mut __gql_object = $crate::resolver_utils::mem::MaybeUninit::<$ty>::uninit();
        // A `*mut` is for no other type, however related.
        let __gql_object = &raw mut __gql_object as *mut $ty;
        // The first pattern does not compile if a field is missing or there twice, nor
        // if one is no field of the type itself. The second one does not for a union.
        // SAFETY: nothing of the object is read, for the patterns take nothing of it.
        unsafe {
            let $ty { $($field: _,)* $($($skipped: _),+)? } = *__gql_object;
            let $ty { .. } = *__gql_object;
        }
        let __gql_start = __gql_object as *const _;
        let __gql_align = $crate::resolver_utils::mem::align_of::<$ty>();
        [$(
            // SAFETY: only the place is taken, and it is in the object.
            unsafe {
                $crate::resolver_utils::read_field(
                    $name,
                    $description,
                    __gql_start,
                    __gql_align,
                    &raw mut (*__gql_object).$field,
                )
            }$(.with(
                // SAFETY: as above.
                unsafe { &raw mut (*__gql_object).$field },
                $crate::resolver_utils::Options::NONE $($options)+,
            ))?,
        )* $($(
            // SAFETY: as above.
            unsafe {
                $crate::resolver_utils::skipped_field(__gql_start, __gql_align, &raw mut (*__gql_object).$skipped)
            },
        )+)?]
    }};
    // The `ReadTable` of that struct, which is the static `$this`, with what the schema
    // says of it.
    (
        @table $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal]
        $($entries:tt)*
    ) => {
        $crate::__read_fields!(
            @made $this $ty [$rust_name $name $description]
            ($crate::resolver_utils::mem::Option::None) $($entries)*
        )
    };
    // What most types have not is the constant `$more`.
    (
        @table $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal $more:expr]
        $($entries:tt)*
    ) => {{
        let __gql_more = $crate::resolver_utils::mem::Option::Some(const { &$more });
        $crate::__read_fields!(
            @made $this $ty [$rust_name $name $description] (__gql_more) $($entries)*
        )
    }};
    (
        @made $this:ident $ty:ident
        [$rust_name:literal $name:literal $description:literal]
        ($more:expr) $($entries:tt)*
    ) => {{
        // What comes from outside is not in the `unsafe` block.
        let __gql_fields = $crate::__read_fields!(@entries $ty; $($entries)*);
        let __gql_more = $more;
        // SAFETY: the places are those of fields of an object of this type, there is
        // one for each of these, and it is this static that the table is for.
        unsafe { $crate::resolver_utils::ReadTable::<$ty, _>::new(
            &$this,
            $crate::resolver_utils::mem::concat!(
                $crate::resolver_utils::mem::module_path!(), "::", $rust_name
            ),
            $name,
            $description,
            __gql_more,
            __gql_fields,
        ) }
    }};
    ($($entries:tt)*) => {{
        // What comes from outside is not in the `unsafe` block.
        let entries: &'static [_] = &const {
            $crate::__read_fields!(@entries Self; $($entries)*)
        };
        // SAFETY: the places are those of fields of an object of this type, and there is
        // one for each of these.
        unsafe { $crate::resolver_utils::Fields::<Self, _>::new(entries) }
    }};
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use super::*;
    use crate::{Enum, InputObject, SimpleObject, resolver_utils::ObjectRef, value};

    #[derive(Enum, Copy, Clone, Debug, Eq, PartialEq)]
    #[graphql(internal)]
    enum Color {
        Red,
        Green,
    }

    fn size(value: &mut u8) {
        *value *= 2;
    }

    /// Fields of many sizes, in an order that the compiler changes.
    #[derive(InputObject, SimpleObject, Debug, PartialEq)]
    #[graphql(internal, input_name = "MixedInput")]
    struct Mixed {
        small: bool,
        text: String,
        #[graphql(default = 3, process_with = "size")]
        byte: u8,
        next: Option<Box<Mixed>>,
        #[graphql(default)]
        numbers: Vec<i64>,
        color: Option<Color>,
        #[graphql(skip)]
        hidden: u16,
        wide: f64,
    }

    fn mixed() -> Mixed {
        Mixed {
            small: true,
            text: "outer".to_owned(),
            byte: 6,
            next: Some(Box::new(Mixed {
                small: false,
                text: "inner".to_owned(),
                byte: 3,
                next: None,
                numbers: vec![],
                color: None,
                hidden: 0,
                wide: -0.5,
            })),
            numbers: vec![1, 2],
            color: Some(Color::Green),
            hidden: 0,
            wide: 2.5,
        }
    }

    fn mixed_value() -> Value {
        value!({
            "wide": 2.5,
            "color": "GREEN",
            "small": true,
            "text": "outer",
            "byte": 3,
            "next": { "small": false, "text": "inner", "wide": -0.5 },
            "numbers": [1, 2],
        })
    }

    #[test]
    fn an_object_is_read_and_written() {
        let object = Mixed::read_value(&mut Some(mixed_value())).unwrap();
        assert_eq!(object, mixed());
        assert_eq!(
            object.to_value().unwrap().to_string(),
            "{small: true, text: \"outer\", byte: 6, next: {small: false, text: \"inner\", \
             byte: 3, next: null, numbers: [], color: null, wide: -0.5}, numbers: [1, 2], \
             color: GREEN, wide: 2.5}"
        );
    }

    fn text(view: &View<'_>) -> String {
        match &view.kind {
            Kind::Str(text) => (*text).to_owned(),
            _ => panic!("no text"),
        }
    }

    #[test]
    fn an_object_shows_its_fields() {
        let objects = vec![mixed(), mixed()];
        let list = Slice::new(&objects);
        assert_eq!(list.len(), 2);
        for index in 0..2 {
            let view = list.at(index);
            let Kind::Object(ObjectRef::Plain(object)) = view.kind else {
                panic!("no object");
            };
            let names: Vec<_> = object.table().fields.iter().map(|it| it.name).collect();
            assert_eq!(
                names,
                ["small", "text", "byte", "next", "numbers", "color", "wide"]
            );
            assert_eq!(text(&object.held(1)), "outer");
            assert!(matches!(object.held(0).kind, Kind::Bool(true)));
            let next = object.held(3);
            let Kind::Object(ObjectRef::Plain(next)) = next.kind else {
                panic!("no object");
            };
            assert_eq!(text(&next.held(1)), "inner");
            assert!(matches!(next.held(3).kind, Kind::Null));
            // There is no such field.
            assert!(matches!(object.held(7).kind, Kind::Null));
            assert!(matches!(object.held(u16::MAX).kind, Kind::Null));
        }
        assert!(matches!(list.at(2).kind, Kind::Null));
        assert!(matches!(list.at(usize::MAX).kind, Kind::Null));
        assert_eq!(Slice::new::<Mixed>(&[]).len(), 0);
    }

    /// Held by who counts.
    static ALL: Mutex<()> = Mutex::new(());
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static MADE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Debug)]
    struct Tracked(#[allow(dead_code)] String);

    impl Tracked {
        fn new(text: &str) -> Self {
            LIVE.fetch_add(1, Ordering::Relaxed);
            MADE.fetch_add(1, Ordering::Relaxed);
            Self(text.to_owned())
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl InputType for Tracked {
        type RawValueType = Self;

        fn type_name() -> Cow<'static, str> {
            "Tracked".into()
        }

        fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
            "Tracked!".into()
        }

        fn parse(value: Option<Value>) -> InputValueResult<Self> {
            match value {
                Some(Value::String(text)) if text == "panic" => panic!("asked for"),
                Some(Value::String(text)) => Ok(Self::new(&text)),
                value => Err(InputValueError::expected_type(value.unwrap_or_default())),
            }
        }

        fn to_value(&self) -> crate::Result<Value> {
            Ok(Value::Null)
        }

        fn as_raw_value(&self) -> Option<&Self> {
            Some(self)
        }
    }

    fn refuse(value: &mut Tracked) {
        assert!(value.0 != "refused", "asked for");
    }

    #[derive(InputObject, Debug)]
    #[graphql(internal)]
    struct Three {
        #[allow(dead_code)]
        one: Tracked,
        #[graphql(default_with = "Tracked::new(\"two\")", process_with = "refuse")]
        #[allow(dead_code)]
        two: Tracked,
        #[allow(dead_code)]
        three: Tracked,
    }

    /// Every field that was read is dropped once, and no other is.
    #[test]
    fn what_was_read_is_dropped() {
        let _all = ALL.lock().unwrap();
        for (value, made, is_there) in [
            (value!({"one": "1", "two": "2", "three": "3"}), 3, true),
            (value!({"one": "1", "three": "3"}), 3, true),
            (value!({"one": "1", "two": "2", "three": 3}), 2, false),
            (value!({"one": "1", "two": 2, "three": "3"}), 1, false),
            (value!({"one": 1}), 0, false),
            (value!({}), 0, false),
            (value!([]), 0, false),
            (value!({"one": "1", "two": "refused"}), 2, false),
            (value!({"one": "1", "two": "2", "three": "panic"}), 2, false),
            (value!({"one": "panic"}), 0, false),
        ] {
            MADE.store(0, Ordering::Relaxed);
            let said = value.to_string();
            let read = catch_unwind(AssertUnwindSafe(|| {
                Three::read_value(&mut Some(value)).ok()
            }));
            assert_eq!(matches!(read, Ok(Some(_))), is_there, "{said}");
            assert_eq!(MADE.load(Ordering::Relaxed), made, "{said}");
            let left = if is_there { 3 } else { 0 };
            assert_eq!(LIVE.load(Ordering::Relaxed), left, "{said}");
            drop(read);
            assert_eq!(LIVE.load(Ordering::Relaxed), 0, "{said}");
        }
    }

    #[derive(SimpleObject, Clone)]
    #[graphql(internal)]
    struct Borrowed<'a> {
        text: &'a str,
        more: Vec<&'a str>,
    }

    /// The view may be there longer than the object, if what it shows is.
    #[test]
    fn a_borrowed_text() {
        let owned = "text".to_owned();
        let object = Borrowed {
            text: &owned,
            more: vec![&owned; 2],
        };
        let plain = plain_coded(&object);
        assert_eq!(text(&plain.held(0)), "text");
        let more = plain.held(1);
        let Kind::Slice(more) = more.kind else {
            panic!("no slice");
        };
        assert_eq!(text(&more.at(1)), "text");
    }

    struct Unit;

    impl Output for Unit {
        fn view(&self) -> View<'_> {
            true.into_returned().0
        }
    }

    impl OutputType for Unit {
        fn type_name() -> Cow<'static, str> {
            "Unit".into()
        }

        fn create_type_info(_: &mut crate::registry::Registry) -> crate::registry::Text {
            "Unit!".into()
        }
    }

    #[test]
    fn items_without_a_size() {
        let items = Slice::new(&[Unit, Unit, Unit]);
        assert!(matches!(items.at(2).kind, Kind::Bool(true)));
        assert!(matches!(items.at(3).kind, Kind::Null));
    }
}
