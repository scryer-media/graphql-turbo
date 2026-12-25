---
title: Enum
---

`Enum` makes a GraphQL enum of a Rust enum whose variants have no fields. The type has to be `Copy` and `Eq`.

By default, variant names become `SCREAMING_SNAKE_CASE` in the schema. For example, `NewHope` becomes `NEW_HOPE`. Set `#[graphql(name = "…")]` on a variant to override its public name.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

/// One of the films in the Star Wars Trilogy
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
pub enum Episode {
    /// Released in 1977.
    NewHope,

    /// Released in 1980.
    Empire,

    /// Released in 1983.
    #[graphql(name="AAA")]
    Jedi,
}
```

## Wrapping a remote enum

A macro cannot be put on an enum of another crate, and Rust does not let your crate implement a trait of this library for it. So write an enum with the same variants, and convert between the two:

```rust
# extern crate graphql_turbo;
# mod remote_crate { pub enum RemoteEnum { A, B, C } }
use graphql_turbo::*;

/// Provides parity with a remote enum type
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
pub enum LocalEnum {
    A,
    B,
    C,
}

/// Conversion interface from remote type to our local GraphQL enum type
impl From<remote_crate::RemoteEnum> for LocalEnum {
    fn from(e: remote_crate::RemoteEnum) -> Self {
        match e {
            remote_crate::RemoteEnum::A => Self::A,
            remote_crate::RemoteEnum::B => Self::B,
            remote_crate::RemoteEnum::C => Self::C,
        }
    }
}
```

`remote` writes this `From` for you, and the one in the other direction. If the other enum has a variant that yours lacks, that is an error of the compiler:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# mod remote_crate { pub enum RemoteEnum { A, B, C } }
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
#[graphql(remote = "remote_crate::RemoteEnum")]
enum LocalEnum {
    A,
    B,
    C,
}
```
