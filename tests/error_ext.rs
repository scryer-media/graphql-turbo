// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![allow(dead_code)]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_error_extensions() {
    #[derive(Enum, Eq, PartialEq, Copy, Clone)]
    enum MyEnum {
        Create,
        Delete,
        Update,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn extend_err(&self) -> Result<i32> {
            Err("my error".extend_with(|err, e| {
                e.set("msg", err.to_string());
                e.set("code", 100);
                e.set("action", MyEnum::Create)
            }))
        }

        async fn extend_result(&self) -> Result<i32> {
            Err(Error::from("my error"))
                .extend_err(|_, e| {
                    e.set("msg", "my error");
                    e.set("code", 100);
                })
                .extend_err(|_, e| {
                    e.set("code2", 20);
                })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        serde_json::to_value(&schema.execute("{ extendErr }").await).unwrap(),
        serde_json::json!({
            "data": null,
            "errors": [{
                "message": "my error",
                "locations": [{
                    "column": 3,
                    "line": 1,
                }],
                "path": ["extendErr"],
                "extensions": {
                    "msg": "my error",
                    "code": 100,
                    "action": "CREATE",
                }
            }]
        })
    );

    assert_eq!(
        serde_json::to_value(&schema.execute("{ extendResult }").await).unwrap(),
        serde_json::json!({
            "data": null,
            "errors": [{
                "message": "my error",
                "locations": [{
                    "column": 3,
                    "line": 1,
                }],
                "path": ["extendResult"],
                "extensions": {
                    "msg": "my error",
                    "code": 100,
                    "code2": 20
                }
            }]
        })
    );
}

#[tokio::test]
pub async fn test_failure() {
    #[derive(thiserror::Error, Debug, PartialEq)]
    enum MyError {
        #[error("error1")]
        Error1,

        #[error("error2")]
        Error2,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn failure(&self) -> Result<i32> {
            Err(Error::new_with_source(MyError::Error1))
        }

        async fn failure2(&self) -> Result<i32> {
            Err(Error::new_with_source(MyError::Error2))
        }

        async fn failure3(&self) -> Result<i32> {
            Err(Error::new_with_source(MyError::Error1)
                .extend_with(|_, values| values.set("a", 1))
                .extend_with(|_, values| values.set("b", 2)))
        }

        async fn failure4(&self) -> Result<i32> {
            Err(Error::new_with_source(MyError::Error2))
                .extend_err(|_, values| values.set("a", 1))
                .extend_err(|_, values| values.set("b", 2))?;
            Ok(1)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let err = schema
        .execute("{ failure }")
        .await
        .into_result()
        .unwrap_err()
        .remove(0);
    assert_eq!(err.source::<MyError>().unwrap(), &MyError::Error1);

    let err = schema
        .execute("{ failure2 }")
        .await
        .into_result()
        .unwrap_err()
        .remove(0);
    assert_eq!(err.source::<MyError>().unwrap(), &MyError::Error2);

    let err = schema
        .execute("{ failure3 }")
        .await
        .into_result()
        .unwrap_err()
        .remove(0);
    assert_eq!(err.source::<MyError>().unwrap(), &MyError::Error1);
    assert_eq!(
        *err.extensions(),
        ErrorExtensionValues::from_iter([("a", 1), ("b", 2)])
    );

    let err = schema
        .execute("{ failure4 }")
        .await
        .into_result()
        .unwrap_err()
        .remove(0);
    assert_eq!(err.source::<MyError>().unwrap(), &MyError::Error2);
    assert_eq!(
        *err.extensions(),
        ErrorExtensionValues::from_iter([("a", 1), ("b", 2)])
    );
}

#[tokio::test]
pub async fn test_failure2() {
    #[derive(thiserror::Error, Debug, PartialEq)]
    enum MyError {
        #[error("error1")]
        Error1,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn failure(&self) -> Result<i32, MyError> {
            Err(MyError::Error1)
        }
    }
}

/// Both are in what every resolver returns, so they are moved a lot, also when
/// nothing is wrong.
#[test]
fn errors_are_small() {
    assert!(size_of::<Error>() <= 40);
    assert!(size_of::<ServerError>() <= 40);
}

#[test]
fn an_error_keeps_what_it_is_given() {
    let pos = Pos { line: 3, column: 7 };
    let plain = Error::new("no");
    assert!(plain.extensions().is_empty());
    assert_eq!(plain.source::<u8>(), None);
    let plain = plain.into_server_error(pos);
    assert_eq!(plain.locations(), [pos]);
    assert!(plain.path().is_empty());
    assert!(plain.extensions().is_empty());

    let err = Error::new("no")
        .with_code(ErrorCode::BadUserInput)
        .with_source(5_u8)
        .with_extensions(ErrorExtensionValues::from_iter([("a", 1)]));
    assert_eq!(err.source::<u8>(), Some(&5));
    assert_eq!(err.source::<u16>(), None);
    let err = err
        .into_server_error(pos)
        .with_path(vec![PathSegment::Index(2)])
        .with_extension("b", true);
    assert_eq!(err.code, Some(ErrorCode::BadUserInput));
    assert_eq!(err.source::<u8>(), Some(&5));
    assert_eq!(err.locations(), [pos]);
    assert_eq!(err.path(), [PathSegment::Index(2)]);
    assert_eq!(err.extensions().get("a"), Some(&value!(1)));
    assert_eq!(err.extensions().get("b"), Some(&value!(true)));

    let err = err
        .with_locations(Vec::new())
        .with_path(Vec::new())
        .with_extensions(ErrorExtensionValues::default());
    assert_eq!(err, ServerError::coded(ErrorCode::BadUserInput, "no", None));
}

/// What a client gets for a code and how a server reads it are the same.
#[test]
fn the_code_that_is_sent_is_read_in_one_way() {
    use graphql_turbo::{ErrorCode, ErrorExtensionValues, ServerError};

    let set = |name: &str, value: Value| ErrorExtensionValues::from_iter([(name, value)]);
    let library = Error::coded(ErrorCode::BadUserInput, "no");
    for (err, code, sent) in [
        (Error::new("no"), None, value!({})),
        (
            library.clone(),
            Some("BAD_USER_INPUT"),
            value!({ "code": "BAD_USER_INPUT" }),
        ),
        (
            library.clone().with_extensions(set("a", value!(1))),
            Some("BAD_USER_INPUT"),
            value!({ "a": 1, "code": "BAD_USER_INPUT" }),
        ),
        (
            library.clone().with_extensions(set("code", value!("MINE"))),
            Some("MINE"),
            value!({ "code": "MINE" }),
        ),
        (
            library.with_extensions(set("code", value!(5))),
            None,
            value!({ "code": 5 }),
        ),
    ] {
        assert_eq!(err.sent_code(), code);
        assert_eq!(to_value(err.sent_extensions()).unwrap(), sent);

        let err: ServerError = err.into_server_error_without_position();
        assert!(err.locations().is_empty());
        assert_eq!(err.sent_code(), code);
        assert_eq!(to_value(err.sent_extensions()).unwrap(), sent);
        let expected = if sent == value!({}) {
            value!({ "message": "no" })
        } else {
            value!({ "message": "no", "extensions": sent })
        };
        assert_eq!(to_value(&err).unwrap(), expected);
    }
}

#[test]
fn errors_are_errors_of_the_standard_library() {
    fn texts(err: &dyn std::error::Error) -> String {
        err.to_string()
    }

    use graphql_turbo::{
        ErrorCode, ParseRequestError, ServerError, UploadError, http::RequestRefusal,
    };

    assert_eq!(texts(&ServerError::new("no", None)), "no");
    let refusal = RequestRefusal::from(ParseRequestError::Io(std::io::Error::other("broken")));
    assert_eq!(texts(&refusal), texts(&refusal.error));

    let err = UploadError::MissingFile;
    assert_eq!(texts(&err), "The request has no such file");
    // `?` keeps the code.
    let err = Error::from(err);
    assert_eq!(err.message, "The request has no such file");
    assert_eq!(err.code, Some(ErrorCode::UploadMissingFile));
}

/// An error of the standard library with another one behind it.
#[derive(Debug)]
struct Outer(std::io::Error);

impl std::fmt::Display for Outer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("outer")
    }
}

impl std::error::Error for Outer {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

type BoxedError = Box<dyn std::error::Error + Send + Sync>;

/// The messages of an error and of all that are behind it.
fn chain(err: &(dyn std::error::Error + 'static)) -> Vec<String> {
    std::iter::successors(Some(err), |err| err.source())
        .map(ToString::to_string)
        .collect()
}

fn outer() -> Outer {
    Outer(std::io::Error::other("inner"))
}

#[test]
fn an_error_goes_into_code_that_takes_standard_errors() {
    fn fails() -> std::result::Result<(), BoxedError> {
        Err(Error::from_std(outer())
            .with_code(ErrorCode::BadUserInput)
            .with_extension("a", 1)
            .into_std())?
    }

    let boxed = fails().unwrap_err();
    assert_eq!(boxed.to_string(), "outer");
    assert_eq!(chain(&*boxed), ["outer", "outer", "inner"]);
    assert!(boxed.source().unwrap().is::<Outer>());

    let std = *boxed.downcast::<StdError>().unwrap();
    assert_eq!(std.error().code, Some(ErrorCode::BadUserInput));
    assert!(std.error().source::<Outer>().is_some());

    // With `?` it is the error that it was, and so it is with `from_std`.
    let through = |err: StdError| -> Result<()> { Err(err)? };
    for err in [
        through(std.clone()).unwrap_err(),
        Error::from_std(std.clone()),
        std.into_error(),
    ] {
        assert_eq!(err.message, "outer");
        assert_eq!(err.sent_code(), Some("BAD_USER_INPUT"));
        assert_eq!(err.extensions().get("a"), Some(&Value::from(1)));
        assert_eq!(err.source::<Outer>().unwrap().0.to_string(), "inner");
        assert_eq!(chain(&err.clone().into_std()), ["outer", "outer", "inner"]);
        let sent = err.into_server_error(Pos { line: 1, column: 1 });
        assert!(sent.source::<Outer>().is_some());
    }
}

#[test]
fn the_source_of_a_standard_error_is_one_that_is_known() {
    // A boxed or shared one is known for what it is.
    let boxed: BoxedError = Box::new(outer());
    assert_eq!(
        chain(&Error::from(boxed).into_std()),
        ["outer", "outer", "inner"]
    );
    let shared: std::sync::Arc<dyn std::error::Error + Send + Sync> = std::sync::Arc::new(outer());
    assert_eq!(
        chain(&Error::from(shared).into_std()),
        ["outer", "outer", "inner"]
    );

    // All that `?` knows of another one is that it can be written.
    let plain = Error::from(outer()).into_std();
    assert_eq!(chain(&plain), ["outer"]);
    assert!(plain.error().source::<Outer>().is_some());
    let other = plain.clone().with_source_as::<std::io::Error>();
    assert_eq!(chain(&other), ["outer"]);
    assert_eq!(
        chain(&plain.with_source_as::<Outer>()),
        ["outer", "outer", "inner"]
    );

    // No source, or one that is no error.
    assert_eq!(chain(&Error::new("text").into_std()), ["text"]);
    assert_eq!(chain(&Error::from("text").into_std()), ["text"]);
}

/// A code that comes from the type of the source is there however it is made.
#[test]
fn an_error_of_the_library_keeps_its_code_as_a_standard_error() {
    let err = Error::coded(ErrorCode::BadUserInput, "text").into_std();
    assert_eq!(err.error().code, Some(ErrorCode::BadUserInput));
    assert_eq!(format!("{err:?}"), format!("{:?}", err.error()));
}
