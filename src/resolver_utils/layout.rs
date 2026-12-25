//! The fields of a struct as data: where each one is, and what is done with its
//! type. An object hands out a field and an input object is read without any code
//! for the type itself, by the functions here that all types share.
//!
//! [`Fields<S, _>`](Fields) is the proof that a table is right about `S`. Only the
//! two macros here make one, and they take the place of a field from the struct
//! itself. Their `unsafe` stays in here: a crate that forbids `unsafe` code can use
//! the derive macros, which only call them.

use std::{
    borrow::Cow,
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit},
};

use crate::{
    InputType, InputValueError, InputValueResult, Name, Output, OutputType, PathSegment, Value,
    error::InputErrorParts,
    hash::IndexMap,
    registry::{DefaultValue, FieldDesc, FieldExtra, InputValueDesc, InputValueExtra, TypeRef},
    resolver_utils::{ObjectName, ObjectTable, View},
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
    ops: &'static ShownOps,
    offset: usize,
    extra: Option<&'static FieldExtra>,
}

/// A struct in a constant, of which only the places of its fields are of interest.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Place {
    start: *const u8,
    align: usize,
}

impl Place {
    pub const fn of<S>(object: *const S) -> Self {
        Self {
            start: object.cast(),
            align: align_of::<S>(),
        }
    }
}

/// The field at `at` of a struct: its type and its place are what they are there.
///
/// For constants only: it does not compile if `at` is not in the same struct, or in a
/// packed one, whose fields cannot be borrowed.
#[doc(hidden)]
pub const fn held_field<T: OutputType>(
    name: &'static str,
    description: &'static str,
    object: Place,
    at: *const T,
) -> HeldField {
    // SAFETY: the compiler checks for a constant that both are in one allocation, and
    // in this order.
    let offset = unsafe { at.cast::<u8>().offset_from_unsigned(object.start) };
    assert!(align_of::<T>() <= object.align && offset % align_of::<T>() == 0);
    HeldField {
        name,
        description,
        ops: Shown::<T>::OPS,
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

    pub(crate) fn describe(&self) -> FieldDesc {
        FieldDesc {
            extra: self.extra,
            ..crate::registry::field(self.name, self.description, self.ops.ty)
        }
    }
}

/// What is known of `T` as the type of an object's field.
#[doc(hidden)]
pub struct Shown<T>(PhantomData<T>);

impl<T: OutputType> Shown<T> {
    pub const OPS: &'static ShownOps = &ShownOps {
        ty: T::TYPE_REF,
        view: ViewOf::<T>::AT,
    };
}

#[doc(hidden)]
pub struct ShownOps {
    ty: TypeRef,
    view: ViewAt,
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

/// The items of a list that are next to each other, without their type.
#[derive(Clone, Copy)]
pub(super) struct Slice<'a> {
    start: *const u8,
    len: usize,
    item: &'static Item,
    of: PhantomData<&'a dyn Output>,
}

struct Item {
    size: usize,
    view: ViewAt,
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
                    view: ViewOf::<T>::AT,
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
        // SAFETY: there are `len` items of this size from `start` on, which `view` is
        // for. They are there for `'a`.
        unsafe { (self.item.view)(self.start.add(index * self.item.size)) }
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
        Some(field) => unsafe { (field.ops.view)(object.add(field.offset)) },
        None => View::null(),
    }
}

/// The same for a field of an input object.
#[doc(hidden)]
pub struct ReadField {
    name: &'static str,
    description: &'static str,
    ops: &'static ReadOps,
    offset: usize,
    options: ReadOptions,
}

/// The same for a field of an input object.
#[doc(hidden)]
pub const fn read_field<T: InputType>(
    name: &'static str,
    description: &'static str,
    object: Place,
    at: *const T,
) -> ReadField {
    // SAFETY: as in `held_field`.
    let offset = unsafe { at.cast::<u8>().offset_from_unsigned(object.start) };
    assert!(align_of::<T>() <= object.align && offset % align_of::<T>() == 0);
    ReadField {
        name,
        description,
        ops: Read::<T>::OPS,
        offset,
        options: ReadOptions::NONE,
    }
}

/// A field that is not in the schema, and is always its default.
#[doc(hidden)]
pub const fn skipped_field<T: Default>(object: Place, at: *const T) -> ReadField {
    // SAFETY: as in `held_field`.
    let offset = unsafe { at.cast::<u8>().offset_from_unsigned(object.start) };
    assert!(align_of::<T>() <= object.align && offset % align_of::<T>() == 0);
    ReadField {
        name: "",
        description: "",
        ops: Skipped::<T>::OPS,
        offset,
        options: ReadOptions {
            role: Role::Skipped,
            ..ReadOptions::NONE
        },
    }
}

impl ReadField {
    /// The options have to be for the type that the field at `at` has, which is the
    /// one that `read_field` got.
    #[must_use]
    pub const fn with<T>(self, _at: *const T, options: Options<T>) -> Self {
        Self {
            options: options.all,
            ..self
        }
    }

    /// Nothing if the schema does not have it.
    pub(crate) fn describe(&self) -> Option<InputValueDesc> {
        let options = &self.options;
        (options.role != Role::Skipped).then(|| InputValueDesc {
            default_value: options.default_value,
            extra: options.extra,
            ..crate::registry::input_value(self.name, self.description, self.ops.ty)
        })
    }
}

/// What few fields of an input object have.
#[doc(hidden)]
pub struct ReadOptions {
    role: Role,
    default: Option<Fill>,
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
/// A `fn(&mut T, bool) -> Option<Refusal>`.
type Check = unsafe fn(*mut u8, bool) -> Option<Refusal>;

/// What is known of `T` as the type of an input object's field.
#[doc(hidden)]
pub struct Read<T>(PhantomData<T>);

/// The same for a field that is not in the schema, so `T` need not be a type of it.
struct Skipped<T>(PhantomData<T>);

impl<T: Default> Skipped<T> {
    const OPS: &'static ReadOps = &ReadOps {
        read: made_at::<T>,
        drop: drop_of::<T>(),
        // The rest is not used.
        ..*Read::<bool>::OPS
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

const fn drop_of<T>() -> unsafe fn(*mut u8) {
    // SAFETY: the two only differ in what the pointer is to, and who calls it knows
    // that there is a `T`.
    unsafe { std::mem::transmute(std::ptr::drop_in_place::<T> as unsafe fn(*mut T)) }
}

impl<T: InputType> Read<T> {
    const WRITE: unsafe fn(*const u8) -> crate::Result<Value> = {
        let write: for<'a> fn(&'a T) -> crate::Result<Value> = T::to_value;
        // SAFETY: a reference is passed as a pointer is, and who calls it knows that
        // there is a `T`.
        unsafe { std::mem::transmute(write) }
    };

    pub const OPS: &'static ReadOps = &ReadOps {
        ty: T::TYPE_REF,
        type_name: T::type_name,
        read: read_at::<T>,
        default: default_at::<T>,
        drop: drop_of::<T>(),
        write: Self::WRITE,
    };
}

#[doc(hidden)]
pub struct ReadOps {
    ty: TypeRef,
    type_name: fn() -> Cow<'static, str>,
    read: unsafe fn(*mut u8, &mut Option<Value>) -> Option<Box<InputErrorParts>>,
    default: unsafe fn(*mut u8, Fill),
    drop: unsafe fn(*mut u8),
    write: unsafe fn(*const u8) -> crate::Result<Value>,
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
    of: PhantomData<fn(T)>,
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
            // SAFETY: it is only called as what it is, by `default_at`.
            default: Some(unsafe { std::mem::transmute::<fn() -> T, Fill>(default) }),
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

/// Reads an input object.
#[doc(hidden)]
pub fn read_object<S: ReadFields + InputType>(
    value: &mut Option<Value>,
) -> Result<S, Box<InputErrorParts>> {
    let mut object = MaybeUninit::<S>::uninit();
    let fields = const { S::FIELDS.entries() };
    // SAFETY: `S::FIELDS` is right about `S`, and there is room for one.
    match unsafe { read_all(value, fields, S::type_name, object.as_mut_ptr().cast()) } {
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
            // SAFETY: only fields that are there are put in here, and `read_all`
            // forgets them when the object is complete.
            unsafe { (field.ops.drop)(self.object.add(field.offset)) };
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
    type_name: fn() -> Cow<'static, str>,
    object: *mut u8,
) -> Option<Box<InputErrorParts>> {
    let mut values = match value.take().unwrap_or_default() {
        Value::Object(values) => values,
        value => return Some(InputErrorParts::expected_type(type_name, value)),
    };
    // A flattened field reads the whole object, so the others leave their values in
    // it.
    let keep = fields
        .iter()
        .any(|field| field.options.role == Role::Flattened);
    let mut filled = Filled {
        object,
        fields: &[],
    };
    for (index, field) in fields.iter().enumerate() {
        let ReadField {
            name, ops, options, ..
        } = field;
        let mut value = match options.role {
            Role::Named if keep => values.get(*name).cloned(),
            Role::Named => values.swap_remove(*name),
            Role::Flattened => Some(Value::Object(values.clone())),
            Role::Skipped => None,
        };
        let given = value.is_some() || options.default.is_none();
        // SAFETY: `fields` is right, so there is room for the field, and nothing is
        // there yet, since each one is in there once.
        let at = unsafe { object.add(field.offset) };
        let read = match options.default {
            Some(default) if !given => {
                // SAFETY: as above, and the options are for the type of the field.
                unsafe { (ops.default)(at, default) };
                None
            }
            // SAFETY: as above.
            _ => unsafe { (ops.read)(at, &mut value) },
        };
        let refusal = match read {
            Some(error) => Some(Refusal {
                error,
                from: (ops.type_name)(),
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
        let value = unsafe { (field.ops.write)(object.add(field.offset)) }?;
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
#[doc(hidden)]
#[macro_export]
macro_rules! __held_fields {
    ($($field:ident $name:literal $description:literal [$($extra:expr)?]),* $(,)?) => {{
        // What comes from outside is not in the `unsafe` block.
        let entries: &'static [_] = &const {
            let object = ::std::mem::MaybeUninit::<Self>::uninit();
            let object = object.as_ptr();
            let place = $crate::resolver_utils::Place::of(object);
            [$(
                $crate::resolver_utils::held_field(
                    $name,
                    $description,
                    place,
                    // SAFETY: only the place is taken, and it is in the object.
                    unsafe { &raw const (*object).$field },
                )$(.with(const { &$extra }))?
            ),*]
        };
        // SAFETY: the places are those of fields of an object of this type.
        unsafe { $crate::resolver_utils::Fields::new(entries) }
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
#[doc(hidden)]
#[macro_export]
macro_rules! __read_fields {
    (
        $($field:ident $name:literal $description:literal [$(($($options:tt)+))?]),* $(,)?
        $(; $($skipped:ident),+)?
    ) => {{
        // The pattern does not compile if a field is missing or there twice.
        let _ = |Self { $($field: _,)* $($($skipped: _),+)? }: &Self| {};
        let entries: &'static [_] = &const {
            let object = ::std::mem::MaybeUninit::<Self>::uninit();
            let object = object.as_ptr();
            let place = $crate::resolver_utils::Place::of(object);
            [$(
                $crate::resolver_utils::read_field(
                    $name,
                    $description,
                    place,
                    // SAFETY: only the place is taken, and it is in the object.
                    unsafe { &raw const (*object).$field },
                )$(.with(
                    // SAFETY: as above.
                    unsafe { &raw const (*object).$field },
                    $crate::resolver_utils::Options::NONE $($options)+,
                ))?,
            )* $($(
                $crate::resolver_utils::skipped_field(
                    place,
                    // SAFETY: as above.
                    unsafe { &raw const (*object).$skipped },
                ),
            )+)?]
        };
        // SAFETY: the places are those of fields of an object of this type, and there is
        // one for each of these.
        unsafe { $crate::resolver_utils::Fields::new(entries) }
    }};
}

#[cfg(test)]
mod tests {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use super::*;
    use crate::{
        Enum, InputObject, SimpleObject,
        resolver_utils::{ObjectRef, output::Kind},
        value,
    };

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
