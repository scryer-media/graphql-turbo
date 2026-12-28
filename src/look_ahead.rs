// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use crate::{
    Context, Name, OutputType, Positioned, SelectionField,
    context::{SeenFragments, is_about, selected_on},
    hash::IndexMap,
    parser::{
        types::{Field, FragmentDefinition, Selection},
        with_stack,
    },
};

/// A selection performed by a query.
///
/// A field that returns an interface or a union can have selections for one of
/// its types only. Without a type a `Lookahead` answers for all of them: a field
/// [exists](Self::exists) if it is selected for any type.
/// [`for_type`](Self::for_type) and [`on`](Self::on) ask about one.
///
/// What `@skip` and `@include` leave out is not selected.
pub struct Lookahead<'a> {
    fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    fields: Vec<&'a Field>,
    context: &'a Context<'a>,
    /// The type whose selections are asked for, or all of them.
    on: Option<&'a str>,
}

impl<'a> Lookahead<'a> {
    pub(crate) fn new(
        fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
        field: &'a Field,
        context: &'a Context<'a>,
    ) -> Self {
        Self {
            fragments,
            fields: vec![field],
            context,
            on: None,
        }
    }

    /// Get the field of the selection set with the specified name. This will
    /// ignore aliases.
    ///
    /// For example, calling `.field("a")` on `{ a { b } }` will return a
    /// lookahead that represents `{ b }`.
    #[must_use]
    pub fn field(&self, name: &str) -> Self {
        let mut fields = Vec::new();
        let mut walk = Walk::default();
        for field in &self.fields {
            let items = &field.selection_set.node.items;
            self.filter(&mut fields, &mut walk, items, name);
        }
        walk.count(self.context);

        Self {
            fragments: self.fragments,
            fields,
            context: self.context,
            on: None,
        }
    }

    /// The same selection with only the fields that an object of a type has:
    /// those outside of fragments, and those in fragments on the type, on an
    /// interface it implements or on a union it is in. For an interface these
    /// are the fields that all of its objects have.
    ///
    /// It is about the fields directly below. What these return is of another
    /// type, and has all of its selections again.
    ///
    /// ```
    /// use graphql_turbo::*;
    ///
    /// #[derive(SimpleObject)]
    /// #[graphql(getters)]
    /// struct Movie {
    ///     title: String,
    ///     minutes: i32,
    /// }
    ///
    /// #[derive(SimpleObject)]
    /// #[graphql(getters)]
    /// struct Series {
    ///     title: String,
    ///     minutes: i32,
    /// }
    ///
    /// #[derive(Interface)]
    /// #[graphql(
    ///     field(name = "title", ty = "&String"),
    ///     field(name = "minutes", ty = "&i32")
    /// )]
    /// enum Media {
    ///     Movie(Movie),
    ///     Series(Series),
    /// }
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn media(&self, ctx: &Context<'_>) -> Vec<Media> {
    ///         let selected = ctx.look_ahead();
    ///         // For any type.
    ///         assert!(selected.field("minutes").exists());
    ///         // For one.
    ///         assert!(selected.on::<Movie>().field("minutes").exists());
    ///         assert!(!selected.for_type("Series").field("minutes").exists());
    ///         vec![]
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let query = "{ media { title ... on Movie { minutes } } }";
    /// assert!(schema.execute(query).await.is_ok());
    /// # });
    /// ```
    #[must_use]
    pub fn for_type(&self, type_name: &str) -> Self {
        Self {
            fragments: self.fragments,
            fields: self.fields.clone(),
            context: self.context,
            on: Some(self.context.schema_env.registry.known_name(type_name)),
        }
    }

    /// [`for_type`](Self::for_type) with the name of a Rust type.
    #[must_use]
    pub fn on<T: OutputType>(&self) -> Self {
        let name: Cow<'static, str> = T::type_name();
        self.for_type(&name)
    }

    /// The types that the fragments of this selection are on, each once: those of
    /// the fragments around the fields directly below, also of one in another. After
    /// [`for_type`](Self::for_type) they are those that such an object has.
    ///
    /// A type can be an interface or a union here. Whether a field is selected for an
    /// object is a question for [`for_type`](Self::for_type), which goes by all of the
    /// fragments around it. [`SelectionField::selections`] has the fragments one by
    /// one.
    ///
    /// ```
    /// use graphql_turbo::*;
    ///
    /// #[derive(SimpleObject)]
    /// struct Movie {
    ///     minutes: i32,
    /// }
    ///
    /// #[derive(SimpleObject)]
    /// struct Series {
    ///     episodes: i32,
    /// }
    ///
    /// #[derive(Union)]
    /// enum Media {
    ///     Movie(Movie),
    ///     Series(Series),
    /// }
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn media(&self, ctx: &Context<'_>) -> Vec<Media> {
    ///         assert_eq!(ctx.look_ahead().type_conditions(), ["Movie", "Series"]);
    ///         vec![]
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let query = "{ media { ... on Movie { minutes } ... on Series { episodes } } }";
    /// assert!(schema.execute(query).await.is_ok());
    /// # });
    /// ```
    #[must_use]
    pub fn type_conditions(&self) -> Vec<&'a str> {
        let mut types = IndexMap::default();
        let mut walk = Walk::default();
        for field in &self.fields {
            self.conditions(&mut types, &mut walk, &field.selection_set.node.items);
        }
        walk.count(self.context);
        types.into_keys().collect()
    }

    /// Goes into each fragment once, as [`Self::filter`] does.
    fn conditions(
        &self,
        types: &mut IndexMap<&'a str, ()>,
        walk: &mut Walk,
        items: &'a [Positioned<Selection>],
    ) {
        walk.selections += items.len();
        for item in items {
            let (condition, selection_set) = match &item.node {
                Selection::Field(_) => continue,
                Selection::InlineFragment(fragment) => (
                    fragment.node.type_condition.as_ref(),
                    &fragment.node.selection_set,
                ),
                Selection::FragmentSpread(spread) => {
                    match walk.fragments.first(self.fragments, spread) {
                        Some(fragment) => (Some(&fragment.type_condition), &fragment.selection_set),
                        None => continue,
                    }
                }
            };
            if !is_about(self.context, self.on, condition) {
                continue;
            }
            if let Some(condition) = condition {
                types.insert(condition.node.on.node.as_str(), ());
            }
            with_stack(|| self.conditions(types, walk, &selection_set.node.items));
        }
    }

    /// Returns true if field exists otherwise return false.
    #[inline]
    pub fn exists(&self) -> bool {
        !self.fields.is_empty()
    }

    /// Get the `SelectionField`s for each of the fields covered by this
    /// `Lookahead`.
    ///
    /// There will be multiple fields in situations where the same field is
    /// queried twice. One in a fragment is there once, however many spreads lead to it.
    /// After [`for_type`](Self::for_type) their
    /// [`selection_set`](SelectionField::selection_set) is for that type too.
    pub fn selection_fields(&self) -> Vec<SelectionField<'a>> {
        self.fields
            .iter()
            .map(|field| SelectionField {
                fragments: self.fragments,
                field,
                context: self.context,
                on: self.on,
            })
            .collect()
    }

    fn filter(
        &self,
        fields: &mut Vec<&'a Field>,
        walk: &mut Walk,
        items: &'a [Positioned<Selection>],
        name: &str,
    ) {
        walk.selections += items.len();
        for item in items {
            let (condition, selection_set) = match &item.node {
                Selection::Field(field) => {
                    if field.node.name.node == name {
                        fields.push(&field.node)
                    }
                    continue;
                }
                Selection::InlineFragment(fragment) => (
                    fragment.node.type_condition.as_ref(),
                    &fragment.node.selection_set,
                ),
                Selection::FragmentSpread(spread) => {
                    match walk.fragments.first(self.fragments, spread) {
                        Some(fragment) => (Some(&fragment.type_condition), &fragment.selection_set),
                        None => continue,
                    }
                }
            };
            let selected = selected_on(self.context, self.on, condition, selection_set);
            with_stack(|| self.filter(fields, walk, selected, name));
        }
    }
}

/// One walk over the selections of a field.
#[derive(Default)]
struct Walk {
    fragments: SeenFragments,
    /// How many selections it came by.
    selections: usize,
}

impl Walk {
    fn count(self, context: &Context<'_>) {
        let counters = context.query_env.counters();
        counters.add_looked_at(self.selections, context.limits());
    }
}

impl<'a> From<SelectionField<'a>> for Lookahead<'a> {
    fn from(selection_field: SelectionField<'a>) -> Self {
        Lookahead {
            fragments: selection_field.fragments,
            fields: vec![selection_field.field],
            context: selection_field.context,
            on: selection_field.on,
        }
    }
}

/// Convert a slice of `SelectionField`s to a `Lookahead`.
/// Assumes all `SelectionField`s are from the same query and thus have the same
/// fragments. They are asked about [one type](Lookahead::for_type) if all of
/// them are for that type.
///
/// Fails if either no `SelectionField`s were provided.
impl<'a> TryFrom<&[SelectionField<'a>]> for Lookahead<'a> {
    type Error = ();

    fn try_from(selection_fields: &[SelectionField<'a>]) -> Result<Self, Self::Error> {
        let first = selection_fields.first().ok_or(())?;
        let same = selection_fields.iter().all(|field| field.on == first.on);
        Ok(Lookahead {
            fragments: first.fragments,
            fields: selection_fields.iter().map(|field| field.field).collect(),
            context: first.context,
            on: first.on.filter(|_| same),
        })
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use crate::*;

    #[tokio::test]
    async fn test_look_ahead() {
        #[derive(SimpleObject)]
        #[graphql(internal)]
        struct Detail {
            c: i32,
            d: i32,
        }

        #[derive(SimpleObject)]
        #[graphql(internal)]
        struct MyObj {
            a: i32,
            b: i32,
            detail: Detail,
        }

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn obj(&self, ctx: &Context<'_>, n: i32) -> MyObj {
                if ctx.look_ahead().field("a").exists() {
                    // This is a query like `obj { a }`
                    assert_eq!(n, 1);
                } else if ctx.look_ahead().field("detail").field("c").exists()
                    && ctx.look_ahead().field("detail").field("d").exists()
                {
                    // This is a query like `obj { detail { c } }`
                    assert_eq!(n, 2);
                } else if ctx.look_ahead().field("detail").field("c").exists() {
                    // This is a query like `obj { detail { c } }`
                    assert_eq!(n, 3);
                } else {
                    // This query doesn't have `a`
                    assert_eq!(n, 4);
                }
                MyObj {
                    a: 0,
                    b: 0,
                    detail: Detail { c: 0, d: 0 },
                }
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 1) {
                a
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 1) {
                k:a
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 3) {
                detail {
                    c
                }
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 2) {
                detail {
                    d
                }

                detail {
                    c
                }
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 4) {
                b
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 1) {
                ... {
                    a
                }
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 3) {
                ... {
                    detail {
                        c
                    }
                }
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 2) {
                ... {
                    detail {
                        d
                    }

                    detail {
                        c
                    }
                }
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 1) {
                ... A
            }
        }
        
        fragment A on MyObj {
            a
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 3) {
                ... A
            }
        }
        
        fragment A on MyObj {
            detail {
                c
            }
        }"#,
                )
                .await
                .is_ok()
        );

        assert!(
            schema
                .execute(
                    r#"{
            obj(n: 2) {
                ... A
                ... B
            }
        }
        
        fragment A on MyObj {
            detail {
                d
            }
        }
        
        fragment B on MyObj {
            detail {
                c
            }
        }"#,
                )
                .await
                .is_ok()
        );
    }
}
