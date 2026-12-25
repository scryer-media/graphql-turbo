//! What the macros require of the types they are used with.
//!
//! The generated code names one of these functions with a type and never calls
//! it, so that a wrong type is an error that says what is wrong.

use crate::{InputObjectType, InterfaceType, ObjectType, UnionType};

/// ```
/// use graphql_turbo::{SimpleObject, assertions::object};
///
/// #[derive(SimpleObject)]
/// struct User {
///     name: String,
/// }
///
/// const _: fn() = object::<User>;
/// ```
///
/// ```compile_fail,E0277
/// const _: fn() = graphql_turbo::assertions::object::<String>;
/// ```
pub fn object<T: ObjectType + ?Sized>() {}

/// ```compile_fail,E0277
/// const _: fn() = graphql_turbo::assertions::union_::<String>;
/// ```
pub fn union_<T: UnionType + ?Sized>() {}

/// ```compile_fail,E0277
/// const _: fn() = graphql_turbo::assertions::input_object::<String>;
/// ```
pub fn input_object<T: InputObjectType + ?Sized>() {}

/// The kind is inferred, and only can be if the type is an object or an
/// interface.
///
/// ```
/// use graphql_turbo::{Interface, SimpleObject, assertions::interface_member};
///
/// #[derive(SimpleObject)]
/// #[graphql(getters)]
/// struct User {
///     name: String,
/// }
///
/// #[derive(Interface)]
/// #[graphql(field(name = "name", ty = "&String"))]
/// enum Named {
///     User(User),
/// }
///
/// const _: fn() = interface_member::<User, _>;
/// const _: fn() = interface_member::<Named, _>;
/// ```
///
/// ```compile_fail
/// const _: fn() = graphql_turbo::assertions::interface_member::<String, _>;
/// ```
pub fn interface_member<T: InterfaceMember<K> + ?Sized, K>() {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a GraphQL object or interface",
    label = "a member of an interface has to be one of these"
)]
pub trait InterfaceMember<K> {}

pub enum Object {}
pub enum Interface {}

impl<T: ObjectType + ?Sized> InterfaceMember<Object> for T {}
impl<T: InterfaceType + ?Sized> InterfaceMember<Interface> for T {}
