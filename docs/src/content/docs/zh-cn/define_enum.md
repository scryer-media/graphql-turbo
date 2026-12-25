---
title: 枚举 (Enum)
---

`Enum` 由各成员都没有字段的 Rust 枚举生成 GraphQL 枚举。该类型必须是 `Copy` 和 `Eq`。

默认情况下，变体名会转换为全大写的下划线形式。例如 `NewHope` 变为 `NEW_HOPE`。在变体上设置 `#[graphql(name = "…")]` 可以指定对外名称。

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

## 包装外部的枚举

不能给其他 crate 的枚举加上宏，Rust 也不允许你的 crate 为它实现本库的 trait。因此请写一个成员相同的枚举，并在两者之间转换：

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

`remote` 会为你写出这个 `From` 和相反方向的 `From`。如果另一个枚举有你的枚举所缺少的成员，编译器会报错：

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
