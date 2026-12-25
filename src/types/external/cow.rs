// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use crate::{
    Output, OutputType, registry,
    resolver_utils::{Returned, View},
};

impl<T> OutputType for Cow<'_, T>
where
    T: OutputType + ToOwned + ?Sized,
    <T as ToOwned>::Owned: Output,
{
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <T as OutputType>::create_type_info(registry)
    }
}

impl<T> Output for Cow<'_, T>
where
    T: Output + ToOwned + ?Sized,
    <T as ToOwned>::Owned: Output,
{
    fn view(&self) -> View<'_> {
        self.as_ref().view()
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        match self {
            Self::Borrowed(value) => Returned::view(value.view()),
            Self::Owned(value) => value.into_returned(),
        }
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod test {
    use std::borrow::Cow;

    use crate::*;

    #[tokio::test]
    async fn test_cow_type() {
        struct Query {
            obj: MyObj,
        }

        #[derive(SimpleObject, Clone)]
        #[graphql(internal)]
        struct MyObj {
            a: i32,
            b: i32,
        }

        #[Object(internal)]
        impl Query {
            async fn value1(&self) -> Cow<'_, str> {
                Cow::Borrowed("abc")
            }

            async fn value2(&self) -> Cow<'_, str> {
                Cow::Owned("def".to_string())
            }

            async fn obj1(&self) -> Cow<'_, MyObj> {
                Cow::Borrowed(&self.obj)
            }

            async fn obj2(&self) -> Cow<'_, MyObj> {
                Cow::Owned(MyObj { a: 300, b: 400 })
            }
        }

        let query = r#"{
            value1
            value2
            obj1 {
                a b
            }
            obj2 {
                a b
            }
        }"#;
        let schema = Schema::new(
            Query {
                obj: MyObj { a: 100, b: 200 },
            },
            EmptyMutation,
            EmptySubscription,
        )
        .unwrap();

        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
             "value1": "abc",
             "value2": "def",
             "obj1": {"a": 100, "b": 200},
             "obj2": {"a": 300, "b": 400},
            })
        );
    }
}
