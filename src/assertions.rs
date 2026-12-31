// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the macros require of the types they are used with.
//!
//! The generated code names one of these functions with a type and never calls
//! it, so that a wrong type is an error that says what is wrong.

use crate::{InputObjectType, InputType, InterfaceType, ObjectType, OutputType, UnionType};

/// ```
/// use graphql_turbo::{SimpleObject, __private::assertions::object};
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
/// const _: fn() = graphql_turbo::__private::assertions::object::<String>;
/// ```
///
/// Only an object can be flattened:
///
/// ```compile_fail,E0277
/// use graphql_turbo::SimpleObject;
///
/// #[derive(SimpleObject)]
/// struct User {
///     #[graphql(flatten)]
///     name: String,
/// }
/// ```
///
/// ```compile_fail,E0277
/// struct User;
///
/// #[graphql_turbo::Object]
/// impl User {
///     #[graphql(flatten)]
///     async fn name(&self) -> String {
///         String::new()
///     }
/// }
/// ```
pub fn object<T: ObjectType + ?Sized>() {}

/// ```compile_fail,E0277
/// const _: fn() = graphql_turbo::__private::assertions::union_::<String>;
/// ```
pub fn union_<T: UnionType + ?Sized>() {}

/// ```compile_fail,E0277
/// const _: fn() = graphql_turbo::__private::assertions::input_object::<String>;
/// ```
pub fn input_object<T: InputObjectType>() {}

/// For what an output type or a field of it has for input only.
///
/// ```
/// use graphql_turbo::{InputObject, SimpleObject};
///
/// #[derive(SimpleObject, InputObject)]
/// #[graphql(input_name = "UserInput")]
/// struct User {
///     #[graphql(validator(max_length = 50))]
///     name: String,
/// }
/// ```
///
/// ```compile_fail,E0277
/// use graphql_turbo::SimpleObject;
///
/// #[derive(SimpleObject)]
/// struct User {
///     #[graphql(validator(max_length = 50))]
///     name: String,
/// }
/// ```
pub fn also_input<T: AlsoInput>() {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` is no input type, so nothing reads one of its attributes",
    label = "`input_name`, `input_name_suffix`, and `validator`, `default`, `default_with`, `process_with` and `secret` of a field, are for input",
    note = "remove the attribute, or derive `InputObject` or `OneofObject` as well"
)]
pub trait AlsoInput {}

impl<T: InputType> AlsoInput for T {}

/// The same for what an input type has for output only.
///
/// ```compile_fail,E0277
/// use graphql_turbo::InputObject;
///
/// #[derive(InputObject)]
/// struct User {
///     #[graphql(skip_output)]
///     name: String,
/// }
/// ```
pub fn also_output<T: AlsoOutput>() {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` is no output type, so nothing reads one of its attributes",
    label = "`complex`, `getters`, `shareable`, `field` and `skip_output` are for output",
    note = "remove the attribute, or derive `SimpleObject` or `Interface` as well"
)]
pub trait AlsoOutput {}

impl<T: OutputType> AlsoOutput for T {}

/// The kind is inferred, and only can be if the type is an object or an
/// interface.
///
/// ```
/// use graphql_turbo::{Interface, SimpleObject, __private::assertions::interface_member};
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
/// const _: fn() = graphql_turbo::__private::assertions::interface_member::<String, _>;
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
