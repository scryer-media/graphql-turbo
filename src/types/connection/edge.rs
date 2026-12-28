// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, marker::PhantomData};

#[cfg(feature = "resolvers")]
use crate::resolver_utils::layout::{cursor_view, edge_view};
use crate::{
    ObjectType, OutputType, TypeName,
    connection::{DefaultEdgeName, EmptyFields},
    registry::{
        Identity, MetaTypeId, ObjectBuilder, Registry, TypeRef, TypeTable, add_field, non_null_name,
    },
    resolver_utils::{ContainerType, ObjectName, ObjectTable, Output, View},
    types::connection::{CursorType, EdgeNameType},
};

/// An edge in a connection.
pub struct Edge<Cursor, Node, EdgeFields, Name = DefaultEdgeName>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    _mark: PhantomData<Name>,
    /// A cursor for use in pagination
    pub cursor: Cursor,
    /// The item at the end of the edge
    pub node: Node,
    pub(crate) additional_fields: EdgeFields,
}

/// For an edge with additional fields.
impl<Cursor, Node, EdgeFields, Name> ContainerType for Edge<Cursor, Node, EdgeFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    fn table(&self) -> &'static ObjectTable {
        const {
            &ObjectTable {
                name: ObjectName::Code(<Self as TypeName>::type_name),
                held: &["node", "cursor"],
                parts: 1,
                ..ObjectTable::EMPTY
            }
        }
    }

    #[cfg(feature = "resolvers")]
    fn held(&self, slot: u16) -> View<'_> {
        match slot {
            0 => self.node.view(),
            1 => cursor_view(&self.cursor),
            _ => View::null(),
        }
    }

    fn part(&self, _number: u16) -> View<'_> {
        self.additional_fields.view()
    }
}

impl<Cursor, Node, EdgeFields, Name> Output for Edge<Cursor, Node, EdgeFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    fn view(&self) -> View<'_> {
        #[cfg(feature = "resolvers")]
        if const { EdgeFields::NO_FIELDS } {
            return edge_view(self);
        }
        View::object(self)
    }
}

impl<Cursor, Node, EdgeFields, Name> ObjectType for Edge<Cursor, Node, EdgeFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
}

impl<Cursor, Node, EdgeFields, Name> OutputType for Edge<Cursor, Node, EdgeFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    const TYPE_REF: TypeRef =
        TypeRef::new(const { &TypeTable::code_object(<Self as OutputType>::create_type_info) });

    fn type_name() -> Cow<'static, str> {
        <Self as TypeName>::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> crate::registry::Text {
        create_type_info(
            registry,
            <Self as TypeName>::type_name(),
            Name::description::<Node>,
            std::any::type_name::<Self>(),
            Node::TYPE_REF,
            EdgeFields::create_type_info,
        )
    }
}

fn create_type_info(
    registry: &mut Registry,
    name: crate::registry::Text,
    description: fn() -> Option<Cow<'static, str>>,
    rust_typename: &'static str,
    node: TypeRef,
    additional_fields: fn(&mut Registry) -> crate::registry::Text,
) -> crate::registry::Text {
    let mut create = |registry: &mut Registry| {
        let mut fields = Default::default();
        let ty = registry.create_type_by_ref(node);
        let field = add_field(&mut fields, "node", ty);
        field.description = Some("The item at the end of the edge".into());
        field.sure = node.is_sure();
        let more = registry.merged_fields(&[additional_fields]).0;
        registry.join_fields(&mut fields, more.into_iter().collect());
        registry
            .add_field(&mut fields, "cursor", <String as OutputType>::TYPE_REF)
            .description = Some("A cursor for use in pagination".into());
        ObjectBuilder::new(name.clone(), fields)
            .description(description())
            .shareable(true)
            .rust_typename(rust_typename)
            .build()
    };
    registry.create_type(
        &mut create,
        name.clone(),
        rust_typename,
        MetaTypeId::Object,
        Identity::Named,
    );
    non_null_name(&name)
}

impl<Cursor, Node, EdgeFields, Name> TypeName for Edge<Cursor, Node, EdgeFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    #[inline]
    fn type_name() -> Cow<'static, str> {
        Name::type_name::<Node>().into()
    }
}

impl<Cursor, Node, EdgeFields, Name> Edge<Cursor, Node, EdgeFields, Name>
where
    Name: EdgeNameType,
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
{
    /// Create a new edge, it can have some additional fields.
    #[inline]
    pub fn with_additional_fields(
        cursor: Cursor,
        node: Node,
        additional_fields: EdgeFields,
    ) -> Self {
        Self {
            _mark: PhantomData,
            cursor,
            node,
            additional_fields,
        }
    }
}

impl<Cursor, Node, Name> Edge<Cursor, Node, EmptyFields, Name>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    Name: EdgeNameType,
{
    /// Create a new edge.
    #[inline]
    pub fn new(cursor: Cursor, node: Node) -> Self {
        Self {
            _mark: PhantomData,
            cursor,
            node,
            additional_fields: EmptyFields,
        }
    }
}
