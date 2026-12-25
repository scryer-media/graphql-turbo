// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalar `UUID`: RFC 9562 text both ways.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// An example of RFC 9562, section 4.
const TEXT: &str = "f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
const BYTES: [u8; 16] = [
    0xf8, 0x1d, 0x4f, 0xae, 0x7d, 0xec, 0x11, 0xd0, 0xa7, 0x65, 0x00, 0xa0, 0xc9, 0x1e, 0x6b, 0xf6,
];

#[test]
fn it_is_written_as_it_is_read() {
    for text in [
        TEXT,
        "00000000-0000-0000-0000-000000000000",
        "ffffffff-ffff-ffff-ffff-ffffffffffff",
        "01234567-89ab-cdef-0123-456789abcdef",
    ] {
        let id = Uuid::parse(text).unwrap();
        assert_eq!(id.to_string(), text);
        assert_eq!(Uuid::parse(&text.to_uppercase()), Ok(id));
        assert_eq!(to_value(id).unwrap(), Value::from(text));
        assert_eq!(from_value::<Uuid>(Value::from(text)).unwrap(), id);
    }
    assert_eq!(Uuid::parse(TEXT), Ok(Uuid(BYTES)));
}

#[test]
fn what_is_no_uuid_is_refused() {
    for text in [
        "",
        "f81d4fae7dec11d0a76500a0c91e6bf6",
        "{f81d4fae-7dec-11d0-a765-00a0c91e6bf6}",
        "urn:uuid:f81d4fae-7dec-11d0-a765-00a0c91e6bf6",
        "f81d4fae-7dec-11d0-a765-00a0c91e6bf",
        "f81d4fae-7dec-11d0-a765-00a0c91e6bf60",
        "f81d4fa-e7dec-11d0-a765-00a0c91e6bf6",
        "f81d4fae-7dec-11d0-a76500a0c91e6bf6--",
        "f81d4fae07dec011d00a765000a0c91e6bf6",
        "------------------------------------",
    ] {
        assert_eq!(Uuid::parse(text), Err(UuidError::Format), "{text}");
    }
    for text in [
        "g81d4fae-7dec-11d0-a765-00a0c91e6bf6",
        "f81d4fae-7dec-11d0-a765-00a0c91e6bf ",
        "f81d4fae-7dec-11d0-a765-00a0c91e6b\u{e4}",
        "+81d4fae-7dec-11d0-a765-00a0c91e6bf6",
    ] {
        assert_eq!(Uuid::parse(text), Err(UuidError::Digit), "{text}");
    }
}

struct Query;

#[Object]
impl Query {
    async fn own(&self, id: Uuid) -> Uuid {
        id
    }

    #[cfg(feature = "uuid")]
    async fn other(&self, id: uuid::Uuid) -> uuid::Uuid {
        assert_eq!(uuid::Uuid::from(Uuid::from(id)), id);
        id
    }
}

#[tokio::test]
async fn a_schema_has_the_scalar_once() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    let scalar =
        "scalar UUID @specifiedBy(url: \"https://scalars.graphql.org/chillicream/uuid.html\")";
    assert_eq!(sdl.matches(scalar).count(), 1, "{sdl}");

    let fields: &[&str] = if cfg!(feature = "uuid") {
        &["own", "other"]
    } else {
        &["own"]
    };
    for field in fields {
        let query = format!("{{ id: {field}(id: \"{}\") }}", TEXT.to_uppercase());
        let data = schema.execute(query).await.into_result().unwrap().data;
        assert_eq!(data, value!({ "id": TEXT }));

        for id in [r#""f81d4fae7dec11d0a76500a0c91e6bf6""#, "1"] {
            let response = schema.execute(format!("{{ {field}(id: {id}) }}")).await;
            assert_eq!(response.errors.len(), 1, "{field} {id}");
        }
        let response = schema.execute(format!("{{ {field}(id: \"{{}}\") }}")).await;
        assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_it() {
    use graphql_turbo::dynamic::*;

    let field = Field::new("same", TypeRef::named_nn(TypeRef::UUID), |ctx| {
        FieldFuture::new(async move { Ok(Some(ctx.args.try_get("id")?.as_value().clone())) })
    });
    let id = InputValue::new("id", TypeRef::named_nn(TypeRef::UUID));
    let query = Object::new("Query").field(field.argument(id));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    let response = schema.execute(format!("{{ same(id: \"{TEXT}\") }}")).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "same": TEXT })
    );
    assert!(schema.execute(r#"{ same(id: "1") }"#).await.is_err());
}
