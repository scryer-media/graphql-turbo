// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is asked of both libraries.

use serde_json::{Value, json};

pub struct Case {
    pub name: &'static str,
    pub query: String,
    pub variables: Value,
    pub times: u32,
    /// Whether both have the same answer.
    pub same: bool,
    /// How many requests to send, if it is one to ask over HTTP.
    pub over_http: Option<usize>,
}

const FIELDS: &str = "a b c d e f g h i j";

/// About 2 KB, as an application sends it.
const REAL_WORLD: &str = r#"query OrdersPage($filter: OrderFilter!, $first: Int = 10, $order: ID!, $withTax: Boolean = false, $withRelated: Boolean!) {
  orders(filter: $filter, first: $first) {
    ...OrderSummary
    lines(first: 4) {
      ...LineDetails
    }
  }
  current: order(id: $order) {
    ...OrderSummary
    lines {
      ...LineDetails
    }
  }
  previous: order(id: "41") {
    __typename
    id
    status
    total
    customer {
      id
      name
      address {
        ...AddressLines
      }
    }
    lines(first: 2) {
      quantity
      content {
        __typename
        ... on Product {
          id
          name
          price(withTax: false)
          tags
          related(first: 1) {
            id
            name
            price
          }
        }
        ... on Gift {
          message
        }
      }
    }
  }
  open: orders(filter: { status: [OPEN], text: "" }, first: 2) {
    ...OrderSummary
  }
  cancelled: orders(filter: { status: [CANCELLED], minTotal: 100 }, first: 2) {
    ...OrderSummary
    lines(first: 1) {
      ...LineDetails
      ... on Line {
        amount: quantity
      }
    }
  }
  expensive: orders(filter: { minTotal: 1000.5 }, first: 1) {
    id
    status
    total
    customer {
      name
      initials
    }
  }
}

fragment OrderSummary on Order {
  __typename
  id
  status
  total
  customer {
    ...CustomerCard
  }
}

fragment CustomerCard on Customer {
  id
  name
  initials
  address {
    ...AddressLines
  }
}

fragment AddressLines on Address {
  __typename
  street
  city
  country
}

fragment LineDetails on Line {
  quantity
  content {
    __typename
    ... on Product {
      ...ProductCard
      related(first: 2) @include(if: $withRelated) {
        ...ProductCard
      }
    }
    ... on Gift {
      message
    }
  }
}

fragment ProductCard on Product {
  id
  name
  title: name
  price(withTax: $withTax)
  listPrice: price
  tags
}
"#;

const MUTATION: &str = r"mutation CreateOrder($input: NewOrder!) {
  createOrder(input: $input) {
    order { id status total }
    quantity
    note
  }
}";

pub const INTROSPECTION: &str = r"query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives { name description locations args { ...InputValue } }
  }
}
fragment FullType on __Type {
  kind
  name
  description
  fields(includeDeprecated: true) {
    name
    description
    args { ...InputValue }
    type { ...TypeRef }
    isDeprecated
    deprecationReason
  }
  inputFields { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue }
fragment TypeRef on __Type {
  kind
  name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } }
}";

pub fn cases() -> Vec<Case> {
    let case = |name, query: String, times| Case {
        name,
        query,
        variables: json!({}),
        times,
        same: true,
        over_http: None,
    };
    let real_world = json!({
        "filter": { "status": ["OPEN", "SHIPPED"], "text": "lamp", "minTotal": 12.5 },
        "order": "42",
        "withTax": true,
        "withRelated": true,
    });
    // The same, with nothing to resolve.
    let checked = REAL_WORLD
        .replace("first: $first)", "first: $first) @skip(if: true)")
        .replace("id: $order)", "id: $order) @skip(if: true)")
        .replace("id: \"41\")", "id: \"41\") @skip(if: true)")
        .replace("1000.5 }, first: 1)", "1000.5 }, first: 1) @skip(if: true)")
        .replace(
            "first: 2) {\n    ...O",
            "first: 2) @skip(if: true) {\n    ...O",
        );
    // The same for what is in memory.
    let stored = REAL_WORLD
        .replacen(") {", ") { store {", 1)
        .replacen("}\n\nfragment", "} }\n\nfragment", 1)
        .replace("on Order ", "on StoredOrder ")
        .replace("on Customer ", "on StoredCustomer ")
        .replace("on Line ", "on StoredLine ")
        .replace("on Product ", "on StoredProduct ")
        .replace("on Gift ", "on StoredGift ");
    vec![
        Case {
            over_http: Some(40_000),
            ..case("smallest query", "{ __typename }".to_owned(), 2000)
        },
        Case {
            over_http: Some(8_000),
            ..case(
                "100 objects, held",
                format!("{{ held {{ {FIELDS} }} }}"),
                200,
            )
        },
        case(
            "100 objects, resolvers",
            format!("{{ called {{ {FIELDS} }} }}"),
            200,
        ),
        case(
            "100 objects, resolvers that wait",
            format!("{{ later {{ {FIELDS} }} }}"),
            200,
        ),
        case(
            "100 objects, 3 deep",
            format!("{{ nested {{ id middle {{ id inner {{ {FIELDS} }} }} }} }}"),
            200,
        ),
        case(
            "100 objects, arguments",
            r#"{ arguments { sum(a: 1, b: 2) text(text: "abc", id: "7", up: true) } }"#.to_owned(),
            200,
        ),
        case("100 loads, 10 keys", "{ loads { name } }".to_owned(), 500),
        case("100 loads, 100 keys", "{ loads { own } }".to_owned(), 500),
        case(
            "100 loads, 10 keys, cache",
            "{ loads { kept } }".to_owned(),
            500,
        ),
        case(
            "100 objects, text arguments that are read",
            r#"{ reads { length(text: "abc", other: "hello world") } }"#.to_owned(),
            200,
        ),
        Case {
            variables: real_world.clone(),
            over_http: Some(8_000),
            ..case("real-world query", REAL_WORLD.to_owned(), 200)
        },
        Case {
            variables: real_world.clone(),
            ..case("real-world query, all of it in memory", stored, 200)
        },
        Case {
            variables: real_world,
            ..case("the same, only parse and validate", checked, 500)
        },
        Case {
            variables: json!({ "input": {
                "name": "Ada Lovelace",
                "status": "SHIPPED",
                "note": "Leave it at the \"door\"",
                "lines": [
                    { "product": "1", "quantity": 2 },
                    { "product": "2", "quantity": 1 },
                    { "product": "3", "quantity": 5 },
                ],
            } }),
            ..case("mutation with an input object", MUTATION.to_owned(), 1000)
        },
        Case {
            same: false,
            ..case("introspection", INTROSPECTION.to_owned(), 100)
        },
        case(
            "a connection of 50 edges",
            "{ page { edges { cursor node { a b c } } pageInfo { hasNextPage endCursor } } }"
                .to_owned(),
            500,
        ),
        case("1 MB response", format!("{{ big {{ {FIELDS} }} }}"), 5),
    ]
}
