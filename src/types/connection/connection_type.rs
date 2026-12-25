use std::{borrow::Cow, marker::PhantomData};

use super::{EnableNodesField, NodesFieldSwitcherSealed};
use crate::{
    Error, ObjectType, OutputType, TypeName, Value,
    connection::{
        ConnectionNameType, DefaultConnectionName, DefaultEdgeName, EdgeNameType, PageInfo,
        edge::Edge,
    },
    registry::{
        MetaTypeId, ObjectBuilder, Registry, TypeRef, TypeTable, add_field, list_name,
        non_null_name,
    },
    resolver_utils::{ContainerType, Leaf, List, ObjectName, ObjectTable, Output, View},
    types::connection::{CursorType, EmptyFields},
};

/// Connection type
///
/// Connection is the result of a query for `connection::query`.
pub struct Connection<
    Cursor,
    Node,
    ConnectionFields = EmptyFields,
    EdgeFields = EmptyFields,
    Name = DefaultConnectionName,
    EdgeName = DefaultEdgeName,
    NodesField = EnableNodesField,
> where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    _mark1: PhantomData<Name>,
    _mark2: PhantomData<EdgeName>,
    _mark3: PhantomData<NodesField>,
    /// All edges of the current page.
    pub edges: Vec<Edge<Cursor, Node, EdgeFields, EdgeName>>,
    /// Additional fields for connection object.
    pub additional_fields: ConnectionFields,
    /// If `true` means has previous page.
    pub has_previous_page: bool,
    /// If `true` means has next page.
    pub has_next_page: bool,
}

impl<Cursor, Node, NodesField, EdgeFields, Name, EdgeName>
    Connection<Cursor, Node, EmptyFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    /// Create a new connection.
    #[inline]
    pub fn new(has_previous_page: bool, has_next_page: bool) -> Self {
        Connection {
            _mark1: PhantomData,
            _mark2: PhantomData,
            _mark3: PhantomData,
            additional_fields: EmptyFields,
            has_previous_page,
            has_next_page,
            edges: Vec::new(),
        }
    }
}

impl<Cursor, Node, NodesField, ConnectionFields, EdgeFields, Name, EdgeName>
    Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    /// Create a new connection, it can have some additional fields.
    #[inline]
    pub fn with_additional_fields(
        has_previous_page: bool,
        has_next_page: bool,
        additional_fields: ConnectionFields,
    ) -> Self {
        Connection {
            _mark1: PhantomData,
            _mark2: PhantomData,
            _mark3: PhantomData,
            additional_fields,
            has_previous_page,
            has_next_page,
            edges: Vec::new(),
        }
    }
}

impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> ContainerType
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    fn table(&self) -> &'static ObjectTable {
        const {
            &ObjectTable {
                name: ObjectName::Code(<Self as TypeName>::type_name),
                held: if NodesField::NODES {
                    &["pageInfo", "edges", "nodes"]
                } else {
                    &["pageInfo", "edges"]
                },
                parts: 1,
                ..ObjectTable::EMPTY
            }
        }
    }

    fn held(&self, slot: u16) -> View<'_> {
        match slot {
            0 => page_info(
                [self.has_previous_page, self.has_next_page],
                [self.edges.first().map(leaf), self.edges.last().map(leaf)],
            ),
            1 => self.edges.view(),
            // The list this is of itself.
            2 => View::list(self, self.edges.len()),
            _ => View::null(),
        }
    }

    fn part(&self, _number: u16) -> View<'_> {
        self.additional_fields.view()
    }
}

/// An edge as its cursor.
fn leaf<'a>(edge: &'a (impl Leaf + 'a)) -> &'a dyn Leaf {
    edge
}

/// Not generic, so every connection shares it.
fn page_info<'a>(
    [has_previous_page, has_next_page]: [bool; 2],
    [first, last]: [Option<&dyn Leaf>; 2],
) -> View<'a> {
    let cursor = |edge: Option<&dyn Leaf>| match edge.map(Leaf::value).transpose()? {
        Some(Value::String(cursor)) => Ok::<_, Error>(Some(cursor)),
        _ => Ok(None),
    };
    match cursor(first).and_then(|start| Ok((start, cursor(last)?))) {
        Ok((start_cursor, end_cursor)) => View::made(PageInfo {
            has_previous_page,
            has_next_page,
            start_cursor,
            end_cursor,
        }),
        Err(err) => View::error(err),
    }
}

/// The nodes.
impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> List
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    fn at(&self, index: usize) -> View<'_> {
        match self.edges.get(index) {
            Some(edge) => edge.node.view(),
            None => View::null(),
        }
    }
}

impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> Output
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    fn view(&self) -> View<'_> {
        View::object(self)
    }
}

impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> ObjectType
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
}

impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> OutputType
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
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
            Edge::<Cursor, Node, EdgeFields, EdgeName>::TYPE_REF,
            if NodesField::NODES {
                Some(Node::TYPE_REF)
            } else {
                None
            },
            ConnectionFields::create_type_info,
        )
    }
}

fn create_type_info(
    registry: &mut Registry,
    name: crate::registry::Text,
    description: fn() -> Option<Cow<'static, str>>,
    rust_typename: &'static str,
    edge: TypeRef,
    node: Option<TypeRef>,
    additional_fields: fn(&mut Registry) -> crate::registry::Text,
) -> crate::registry::Text {
    let mut create = |registry: &mut Registry| {
        let mut fields = Default::default();
        let mut field = |name, ty, description: &'static str, sure| {
            let field = add_field(&mut fields, name, ty);
            field.description = Some(description.into());
            field.sure = sure;
        };
        field(
            "pageInfo",
            PageInfo::create_type_info(registry),
            "Information to aid in pagination.",
            PageInfo::TYPE_REF.is_sure(),
        );
        field(
            "edges",
            list_name(&registry.create_type_by_ref(edge)),
            "A list of edges.",
            edge.is_sure(),
        );
        if let Some(node) = node {
            field(
                "nodes",
                list_name(&registry.create_type_by_ref(node)),
                "A list of nodes.",
                node.is_sure(),
            );
        }
        let more = registry.merged_fields(&[additional_fields]).0;
        registry.join_fields(&mut fields, more.into_iter().collect());
        ObjectBuilder::new(name.clone(), fields)
            .description(description().map(Into::into))
            .shareable(true)
            .rust_typename(rust_typename)
            .build()
    };
    registry.create_type(&mut create, name.clone(), rust_typename, MetaTypeId::Object);
    non_null_name(&name)
}

impl<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField> TypeName
    for Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesField>
where
    Cursor: CursorType + Send + Sync,
    Node: OutputType,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    NodesField: NodesFieldSwitcherSealed,
{
    #[inline]
    fn type_name() -> Cow<'static, str> {
        Name::type_name::<Node>().into()
    }
}
