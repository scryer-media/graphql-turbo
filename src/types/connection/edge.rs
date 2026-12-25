use std::{borrow::Cow, marker::PhantomData};

use crate::{
    ObjectType, OutputType, TypeName, Value,
    connection::{DefaultEdgeName, EmptyFields},
    registry::{MetaTypeId, ObjectBuilder, Registry, add_field},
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

    fn held(&self, slot: u16) -> View<'_> {
        match slot {
            0 => self.node.view(),
            1 => View::value(Value::String(self.cursor.encode_cursor())),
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
    fn type_name() -> Cow<'static, str> {
        <Self as TypeName>::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        create_type_info(
            registry,
            &<Self as TypeName>::type_name(),
            std::any::type_name::<Self>(),
            Node::create_type_info,
            EdgeFields::create_type_info,
        )
    }
}

fn create_type_info(
    registry: &mut Registry,
    name: &str,
    rust_typename: &'static str,
    node: fn(&mut Registry) -> String,
    additional_fields: fn(&mut Registry) -> String,
) -> String {
    let mut create = |registry: &mut Registry| {
        let mut fields = Default::default();
        let node = node(registry);
        add_field(&mut fields, "node", node).description =
            Some("The item at the end of the edge".to_string());
        fields.extend(registry.merged_fields(&[additional_fields]).0);
        let cursor = <String as OutputType>::create_type_info(registry);
        add_field(&mut fields, "cursor", cursor).description =
            Some("A cursor for use in pagination".to_string());
        ObjectBuilder::new(name, fields)
            .description(Some("An edge in a connection.".to_string()))
            .shareable(true)
            .rust_typename(rust_typename)
            .build()
    };
    registry.create_type(&mut create, name, rust_typename, MetaTypeId::Object);
    format!("{name}!")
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
