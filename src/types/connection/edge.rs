use std::{borrow::Cow, marker::PhantomData, ops::Deref};

use crate::{
    ContextSelectionSet, JsonWriter, ObjectType, OutputType, Positioned, ServerResult,
    SimpleObject, TypeName, Value,
    connection::{DefaultEdgeName, EmptyFields},
    parser::types::Field,
    registry::{Registry, TypeRef},
    resolver_utils::WriteScope,
    types::connection::{CursorType, EdgeNameType},
};

/// The cursor of an [`Edge`]. It is a `String` in the schema, and is written
/// with [`CursorType::write_cursor`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EdgeCursor<Cursor>(pub Cursor);

impl<Cursor> Deref for EdgeCursor<Cursor> {
    type Target = Cursor;

    #[inline]
    fn deref(&self) -> &Cursor {
        &self.0
    }
}

impl<Cursor: CursorType + Send + Sync> OutputType for EdgeCursor<Cursor> {
    const TYPE_REF: TypeRef = <String as OutputType>::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        <String as OutputType>::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        <String as OutputType>::create_type_info(registry)
    }

    fn write_now(
        &self,
        _scope: WriteScope<'_>,
        _field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        self.0.write_cursor(out);
        true
    }

    async fn resolve(
        &self,
        _ctx: &ContextSelectionSet<'_>,
        _field: &Positioned<Field>,
    ) -> ServerResult<Value> {
        Ok(Value::String(self.0.encode_cursor()))
    }
}

/// An edge in a connection.
#[derive(SimpleObject)]
#[graphql(internal, name_type, shareable)]
pub struct Edge<Cursor, Node, EdgeFields, Name = DefaultEdgeName>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: EdgeNameType,
{
    #[graphql(skip)]
    _mark: PhantomData<Name>,
    /// The item at the end of the edge
    pub node: Node,
    #[graphql(flatten)]
    pub(crate) additional_fields: EdgeFields,
    /// A cursor for use in pagination
    pub cursor: EdgeCursor<Cursor>,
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
            cursor: EdgeCursor(cursor),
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
            cursor: EdgeCursor(cursor),
            node,
            additional_fields: EmptyFields,
        }
    }
}
