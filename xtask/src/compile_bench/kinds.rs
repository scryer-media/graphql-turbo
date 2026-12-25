// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `compile-bench shapes`, for what is not a resolver of an object: what one more part of
//! an interface, a union, an input object and so on takes to compile.
//!
//! A crate has 200 of these parts, 10 in each type. It is built with them, and with the
//! same types without them, and the difference is what they take.

use std::fmt::{self, Write as _};

const TYPES: usize = 20;
const PARTS: usize = 10;
/// How many of the parts there are in a crate.
pub const COUNT: usize = TYPES * PARTS;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ObjectField,
    InputField,
    EnumValue,
    Implementor,
    UnionMember,
    MergedMember,
    ComplexMethod,
    Connection,
    Stream,
    MethodGuard,
    FieldGuard,
    Validator,
}

pub const KINDS: [Kind; 12] = [
    Kind::ObjectField,
    Kind::InputField,
    Kind::EnumValue,
    Kind::Implementor,
    Kind::UnionMember,
    Kind::MergedMember,
    Kind::ComplexMethod,
    Kind::Connection,
    Kind::Stream,
    Kind::MethodGuard,
    Kind::FieldGuard,
    Kind::Validator,
];

const ALLOWED: &str = "pub struct Allowed;\n\
    impl Guard for Allowed {\n\
    \x20   async fn check(&self, _: &Context<'_>) -> Result<()> { Ok(()) }\n\
    }\n";

const NUMBERS: &str = "pub struct Numbers;\n\
    impl futures_core::Stream for Numbers {\n\
    \x20   type Item = i32;\n\
    \x20   fn poll_next(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>)\n\
    \x20       -> std::task::Poll<Option<i32>> { std::task::Poll::Ready(None) }\n\
    }\n";

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::ObjectField => "SimpleObject, a field",
            Self::InputField => "InputObject, a field",
            Self::EnumValue => "Enum, a value",
            Self::Implementor => "Interface, an implementor",
            Self::UnionMember => "Union, a member",
            Self::MergedMember => "MergedObject, a member",
            Self::ComplexMethod => "ComplexObject, a method with its body",
            Self::Connection => "Connection of a type, over a Vec of it",
            Self::Stream => "Subscription, a stream with its body",
            Self::MethodGuard => "a guard of a method",
            Self::FieldGuard => "a guard of a field",
            Self::Validator => "a validator of a field",
        }
    }

    /// The crate with these parts, or the one without that is the same otherwise.
    pub fn source(self, with: bool) -> Result<String, fmt::Error> {
        let mut out =
            String::from("#![allow(dead_code, unused_variables)]\nuse graphql_turbo::*;\n");
        match self {
            Self::ObjectField | Self::InputField => {
                let derive = match self {
                    Self::ObjectField => "SimpleObject",
                    _ => "InputObject",
                };
                for ty in 0..TYPES {
                    // One field stays, as a type needs one.
                    let fields = if with { PARTS + 1 } else { 1 };
                    write!(out, "#[derive({derive})] pub struct Type{ty} {{ ")?;
                    for field in 0..fields {
                        write!(out, "pub field{field}: Option<String>, ")?;
                    }
                    writeln!(out, "}}")?;
                }
            }
            Self::EnumValue => {
                for ty in 0..TYPES {
                    let values = if with { PARTS + 1 } else { 1 };
                    write!(
                        out,
                        "#[derive(Enum, Clone, Copy, PartialEq, Eq)] pub enum Type{ty} {{ "
                    )?;
                    for value in 0..values {
                        write!(out, "Value{value}, ")?;
                    }
                    writeln!(out, "}}")?;
                }
            }
            Self::Implementor | Self::UnionMember | Self::MergedMember => {
                objects(&mut out, PARTS)?;
                let attributes = match self {
                    Self::Implementor => {
                        "#[derive(Interface)] #[graphql(field(name = \"name\", ty = \"&String\"))]"
                    }
                    Self::UnionMember => "#[derive(Union)]",
                    _ => "#[derive(MergedObject)]",
                };
                for ty in 0..TYPES {
                    let members = (0..PARTS).filter(|_| with);
                    if self == Self::MergedMember {
                        let members = members.map(|part| format!("Item{part}, "));
                        let attributes = if with { attributes } else { "" };
                        let members = members.collect::<String>();
                        writeln!(out, "{attributes} pub struct Type{ty}({members});")?;
                    } else {
                        let members = members.map(|part| format!("Item{part}(Item{part}), "));
                        let attributes = if with { attributes } else { "" };
                        let members = members.collect::<String>();
                        writeln!(out, "{attributes} pub enum Type{ty} {{ {members} }}")?;
                    }
                }
            }
            Self::ComplexMethod => {
                for ty in 0..TYPES {
                    let complex = if with { "#[graphql(complex)] " } else { "" };
                    writeln!(
                        out,
                        "#[derive(SimpleObject)] {complex}pub struct Type{ty} {{ id: i32 }}"
                    )?;
                    if with {
                        methods(&mut out, "#[ComplexObject]", ty, "", |_| {
                            ("i32".into(), "self.id".into())
                        })?;
                    }
                }
            }
            Self::Connection => {
                objects(&mut out, COUNT)?;
                if with {
                    writeln!(out, "use graphql_turbo::connection::Connection;")?;
                }
                for ty in 0..TYPES {
                    writeln!(out, "pub struct Type{ty};")?;
                    methods(&mut out, "#[Object]", ty, "", |part| {
                        let item = ty * PARTS + part;
                        if with {
                            let value = "Connection::new(false, false)".into();
                            (format!("Connection<i32, Item{item}>"), value)
                        } else {
                            (format!("Vec<Item{item}>"), "Vec::new()".into())
                        }
                    })?;
                }
            }
            Self::Stream => {
                out.push_str(NUMBERS);
                for ty in 0..TYPES {
                    writeln!(out, "pub struct Type{ty};")?;
                    if with {
                        methods(&mut out, "#[Subscription]", ty, "", |_| {
                            let returns = "impl futures_core::Stream<Item = i32> + use<>".into();
                            (returns, "Numbers".into())
                        })?;
                    }
                }
            }
            Self::MethodGuard => {
                out.push_str(ALLOWED);
                for ty in 0..TYPES {
                    writeln!(out, "pub struct Type{ty} {{ id: i32 }}")?;
                    let guard = if with {
                        "#[graphql(guard = \"Allowed\")] "
                    } else {
                        ""
                    };
                    methods(&mut out, "#[Object]", ty, guard, |_| {
                        ("i32".into(), "self.id".into())
                    })?;
                }
            }
            Self::FieldGuard | Self::Validator => {
                out.push_str(ALLOWED);
                let (derive, option) = match self {
                    Self::FieldGuard => ("SimpleObject", "#[graphql(guard = \"Allowed\")] "),
                    _ => ("InputObject", "#[graphql(validator(minimum = 1))] "),
                };
                for ty in 0..TYPES {
                    write!(out, "#[derive({derive})] pub struct Type{ty} {{ ")?;
                    for field in 0..PARTS {
                        let option = if with { option } else { "" };
                        write!(out, "{option}pub field{field}: i32, ")?;
                    }
                    writeln!(out, "}}")?;
                }
            }
        }
        Ok(out)
    }
}

fn objects(out: &mut String, count: usize) -> fmt::Result {
    for item in 0..count {
        writeln!(
            out,
            "#[derive(SimpleObject)] #[graphql(getters)] pub struct Item{item} {{ pub name: String }}"
        )?;
    }
    Ok(())
}

/// A block of methods, of which `each` has the type and the value of one.
fn methods(
    out: &mut String,
    attribute: &str,
    ty: usize,
    option: &str,
    each: impl Fn(usize) -> (String, String),
) -> fmt::Result {
    writeln!(out, "{attribute} impl Type{ty} {{")?;
    for part in 0..PARTS {
        let (returns, value) = each(part);
        writeln!(
            out,
            "    {option}async fn part{part}(&self) -> {returns} {{ {value} }}"
        )?;
    }
    writeln!(out, "}}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_are_all_that_is_different() {
        for (kind, part, always) in [
            (Kind::ObjectField, "pub field", TYPES),
            (Kind::InputField, "pub field", TYPES),
            (Kind::EnumValue, "Value", TYPES),
            (Kind::Implementor, "(Item", 0),
            (Kind::UnionMember, "(Item", 0),
            (Kind::MergedMember, ", ", 0),
            (Kind::ComplexMethod, "async fn part", 0),
            (Kind::Connection, "Connection<i32, Item", 0),
            (Kind::Stream, "async fn part", 0),
            (Kind::MethodGuard, "guard = ", 0),
            (Kind::FieldGuard, "guard = ", 0),
            (Kind::Validator, "validator(", 0),
        ] {
            let found = |with| kind.source(with).unwrap().matches(part).count();
            if kind != Kind::MergedMember {
                assert_eq!(found(false), always, "{}", kind.name());
            }
            assert_eq!(found(true) - found(false), COUNT, "{}", kind.name());
        }
        let mut names = KINDS.map(Kind::name);
        names.sort_unstable();
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
    }
}
