// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The types that the request of `stages` asks for: records in each other, objects with
//! a resolver for each field, a filter, and pages.

use std::fmt;

use chrono::{DateTime, Utc};
use graphql_turbo::{
    connection::{Connection, Edge, query},
    *,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
}

pub struct RoleGuard(Role);

impl RoleGuard {
    pub fn new(role: Role) -> Self {
        Self(role)
    }
}

impl Guard for RoleGuard {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        if ctx.data_opt::<Role>() == Some(&self.0) {
            Ok(())
        } else {
            Err("forbidden".into())
        }
    }
}

#[derive(Debug, Clone)]
pub struct StoreError;

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the store failed")
    }
}

/// Stands for the database.
pub struct Store;

impl Store {
    pub async fn count(&self, name: &str) -> Result<i32, StoreError> {
        i32::try_from(name.len()).map_err(|_| StoreError)
    }

    pub async fn names(&self, limit: i32, offset: i32) -> Result<Vec<String>, StoreError> {
        let end = offset.checked_add(limit).ok_or(StoreError)?;
        Ok((offset..end).map(|id| id.to_string()).collect())
    }
}

/// Record 0.
#[derive(SimpleObject, Clone, Default)]
pub struct Record0x0 {
    /// Value 0 of the record.
    pub value_0: ID,
    /// Value 1 of the record.
    pub value_1: String,
    /// Value 2 of the record.
    pub value_2: Option<String>,
    /// Value 3 of the record.
    pub value_3: i32,
    /// Value 4 of the record.
    pub value_4: bool,
    /// Value 5 of the record.
    pub value_5: Vec<String>,
    /// Value 6 of the record.
    pub value_6: Option<i64>,
    /// Value 7 of the record.
    pub value_7: f64,
    /// Value 8 of the record.
    pub value_8: DateTime<Utc>,
    pub kind: Option<Kind0>,
}

/// Record 1.
#[derive(SimpleObject, Clone, Default)]
pub struct Record0x1 {
    /// Value 0 of the record.
    pub value_0: ID,
    /// Value 1 of the record.
    pub value_1: String,
    /// Value 2 of the record.
    pub value_2: Option<String>,
    /// Value 3 of the record.
    pub value_3: i32,
    /// Value 4 of the record.
    pub value_4: bool,
    /// Value 5 of the record.
    pub value_5: Vec<String>,
    /// Value 6 of the record.
    pub value_6: Option<i64>,
    /// Value 7 of the record.
    #[graphql(guard = "RoleGuard::new(Role::Admin)")]
    pub value_7: f64,
    /// Value 8 of the record.
    pub value_8: DateTime<Utc>,
    pub children: Vec<Record0x0>,
}

/// Record 2.
#[derive(SimpleObject, Clone, Default)]
pub struct Record0x2 {
    /// Value 0 of the record.
    pub value_0: ID,
    /// Value 1 of the record.
    pub value_1: String,
    /// Value 2 of the record.
    pub value_2: Option<String>,
    /// Value 3 of the record.
    pub value_3: i32,
    /// Value 4 of the record.
    pub value_4: bool,
    /// Value 5 of the record.
    pub value_5: Vec<String>,
    /// Value 6 of the record.
    pub value_6: Option<i64>,
    /// Value 7 of the record.
    pub value_7: f64,
    /// Value 8 of the record.
    pub value_8: DateTime<Utc>,
    pub children: Vec<Record0x1>,
}

pub struct Node0x0 {
    pub id: i32,
    pub name: String,
}

/// Node 0.
#[Object]
impl Node0x0 {
    /// The id.
    fn id(&self) -> i32 {
        self.id
    }

    /// The name.
    fn name(&self) -> &str {
        &self.name
    }

    async fn note(&self) -> Option<String> {
        (self.id > 0).then(|| self.name.clone())
    }

    /// A sum of its arguments.
    async fn sum(
        &self,
        #[graphql(desc = "The first.")] first: i32,
        #[graphql(default = 3)] second: i32,
    ) -> Result<i32> {
        first
            .checked_add(second)
            .ok_or_else(|| Error::new("too large"))
    }

    async fn count(&self, ctx: &Context<'_>, name: Option<String>) -> Result<i32> {
        let store = ctx.data::<Store>()?;
        Ok(store.count(name.as_deref().unwrap_or(&self.name)).await?)
    }

    async fn names(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 25)] limit: i32,
        #[graphql(default)] offset: i32,
    ) -> Result<Vec<String>> {
        let store = ctx.data::<Store>()?;
        Ok(store.names(limit, offset).await?)
    }

    /// Only for administrators.
    #[graphql(guard = "RoleGuard::new(Role::Admin)")]
    async fn secret(&self, ctx: &Context<'_>) -> Result<Record0x0> {
        let count = ctx.data::<Store>()?.count(&self.name).await?;
        Ok(Record0x0 {
            value_3: count,
            ..Default::default()
        })
    }

    async fn records(&self, ctx: &Context<'_>, filter: Option<Filter0>) -> Result<Vec<Record0x0>> {
        let limit = filter.map_or(10, |filter| filter.value_3);
        let names = ctx.data::<Store>()?.names(limit, self.id).await?;
        Ok(names
            .into_iter()
            .map(|name| Record0x0 {
                value_1: name,
                ..Default::default()
            })
            .collect())
    }

    async fn kind(&self, kinds: Vec<Kind0>) -> Option<Kind0> {
        kinds.first().copied()
    }

    async fn last(&self) -> Option<Record0x2> {
        None
    }
}

pub struct Node0x1 {
    pub id: i32,
    pub name: String,
}

/// Node 1.
#[Object]
impl Node0x1 {
    /// The id.
    fn id(&self) -> i32 {
        self.id
    }

    /// The name.
    fn name(&self) -> &str {
        &self.name
    }

    async fn note(&self) -> Option<String> {
        (self.id > 0).then(|| self.name.clone())
    }

    /// A sum of its arguments.
    async fn sum(
        &self,
        #[graphql(desc = "The first.")] first: i32,
        #[graphql(default = 3)] second: i32,
    ) -> Result<i32> {
        first
            .checked_add(second)
            .ok_or_else(|| Error::new("too large"))
    }

    async fn count(&self, ctx: &Context<'_>, name: Option<String>) -> Result<i32> {
        let store = ctx.data::<Store>()?;
        Ok(store.count(name.as_deref().unwrap_or(&self.name)).await?)
    }

    async fn names(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 25)] limit: i32,
        #[graphql(default)] offset: i32,
    ) -> Result<Vec<String>> {
        let store = ctx.data::<Store>()?;
        Ok(store.names(limit, offset).await?)
    }

    /// Only for administrators.
    #[graphql(guard = "RoleGuard::new(Role::Admin)")]
    async fn secret(&self, ctx: &Context<'_>) -> Result<Record0x1> {
        let count = ctx.data::<Store>()?.count(&self.name).await?;
        Ok(Record0x1 {
            value_3: count,
            ..Default::default()
        })
    }

    async fn records(&self, ctx: &Context<'_>, filter: Option<Filter0>) -> Result<Vec<Record0x1>> {
        let limit = filter.map_or(10, |filter| filter.value_3);
        let names = ctx.data::<Store>()?.names(limit, self.id).await?;
        Ok(names
            .into_iter()
            .map(|name| Record0x1 {
                value_1: name,
                ..Default::default()
            })
            .collect())
    }

    async fn kind(&self, kinds: Vec<Kind0>) -> Option<Kind0> {
        kinds.first().copied()
    }

    async fn last(&self) -> Option<Record0x2> {
        None
    }
}

pub struct Node0x2 {
    pub id: i32,
    pub name: String,
}

/// Node 2.
#[Object]
impl Node0x2 {
    /// The id.
    fn id(&self) -> i32 {
        self.id
    }

    /// The name.
    fn name(&self) -> &str {
        &self.name
    }

    async fn note(&self) -> Option<String> {
        (self.id > 0).then(|| self.name.clone())
    }

    /// A sum of its arguments.
    async fn sum(
        &self,
        #[graphql(desc = "The first.")] first: i32,
        #[graphql(default = 3)] second: i32,
    ) -> Result<i32> {
        first
            .checked_add(second)
            .ok_or_else(|| Error::new("too large"))
    }

    async fn count(&self, ctx: &Context<'_>, name: Option<String>) -> Result<i32> {
        let store = ctx.data::<Store>()?;
        Ok(store.count(name.as_deref().unwrap_or(&self.name)).await?)
    }

    async fn names(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 25)] limit: i32,
        #[graphql(default)] offset: i32,
    ) -> Result<Vec<String>> {
        let store = ctx.data::<Store>()?;
        Ok(store.names(limit, offset).await?)
    }

    /// Only for administrators.
    #[graphql(guard = "RoleGuard::new(Role::Admin)")]
    async fn secret(&self, ctx: &Context<'_>) -> Result<Record0x2> {
        let count = ctx.data::<Store>()?.count(&self.name).await?;
        Ok(Record0x2 {
            value_3: count,
            ..Default::default()
        })
    }

    async fn records(&self, ctx: &Context<'_>, filter: Option<Filter0>) -> Result<Vec<Record0x2>> {
        let limit = filter.map_or(10, |filter| filter.value_3);
        let names = ctx.data::<Store>()?.names(limit, self.id).await?;
        Ok(names
            .into_iter()
            .map(|name| Record0x2 {
                value_1: name,
                ..Default::default()
            })
            .collect())
    }

    async fn kind(&self, kinds: Vec<Kind0>) -> Option<Kind0> {
        kinds.first().copied()
    }

    async fn last(&self) -> Option<Record0x2> {
        None
    }
}

/// Selects records.
#[derive(InputObject)]
pub struct Filter0 {
    /// Value 0 of the filter.
    pub value_0: ID,
    #[graphql(validator(max_length = 200))]
    pub value_1: String,
    /// Value 2 of the filter.
    pub value_2: Option<String>,
    #[graphql(default = 25)]
    pub value_3: i32,
    #[graphql(default)]
    pub value_4: bool,
    /// Value 5 of the filter.
    pub value_5: Vec<String>,
    /// Value 6 of the filter.
    pub value_6: Option<i64>,
    /// Value 7 of the filter.
    pub value_7: f64,
    /// Value 8 of the filter.
    pub value_8: DateTime<Utc>,
    pub kind: Option<Kind0>,
}

/// The kinds.
#[derive(Enum, Clone, Copy, PartialEq, Eq)]
pub enum Kind0 {
    New,
    Open,
    Waiting,
    Running,
    Paused,
    Done,
}

pub struct Query;

#[Object]
impl Query {
    async fn node_0_0(&self, id: i32) -> Node0x0 {
        Node0x0 {
            id,
            name: id.to_string(),
        }
    }

    async fn node_0_1(&self, id: i32) -> Node0x1 {
        Node0x1 {
            id,
            name: id.to_string(),
        }
    }

    async fn node_0_2(&self, id: i32) -> Node0x2 {
        Node0x2 {
            id,
            name: id.to_string(),
        }
    }
}

pub struct List0;

#[Object]
impl List0 {
    /// A page of the records.
    async fn page_0(
        &self,
        ctx: &Context<'_>,
        after: Option<String>,
        before: Option<String>,
        first: Option<i32>,
        last: Option<i32>,
    ) -> Result<Connection<i32, Record0x1>> {
        let store = ctx.data::<Store>()?;
        query(
            after,
            before,
            first,
            last,
            |after, _, first, _| async move {
                let start: i32 = after.map_or(0, |after: i32| after + 1);
                let count = store.count("records").await?;
                let end = start.saturating_add(first.unwrap_or(10) as i32).min(count);
                let mut connection = Connection::new(start > 0, end < count);
                connection
                    .edges
                    .extend((start..end).map(|id| Edge::new(id, Record0x1::default())));
                Ok::<_, Error>(connection)
            },
        )
        .await
    }
}
