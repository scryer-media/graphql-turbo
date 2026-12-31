// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A recursive-descent parser. It reads a document once, front to back.
//!
//! What both kinds of documents have is here, the rest in a module for each.

mod budget;
mod cursor;
mod executable;
mod service;

pub use budget::ItemBudget;
use budget::{Counted, CountedLists, Unfinished, only};
use cursor::{Cursor, Word};
pub use executable::{parse_query, parse_query_within};
use graphql_turbo_value::{ConstValue, Name, Number, Value, hash::IndexMap, indexmap::map::Entry};
pub use service::parse_schema;

use crate::{
    Error, Expected, Result,
    pos::{Pos, Positioned},
    stack::STACK_GROWS,
    types::*,
};

type Argument<V> = (Positioned<Name>, Positioned<V>);

/// How deep selection sets nest in that of an operation or of a fragment, unless it is said
/// how deep. Each level takes up to 7.4 KiB of the stack without optimizations: with a value
/// as deep as can be in the last one that is 1.5 MiB, of the 2 MiB of a thread.
const NESTED_SELECTIONS: usize = 128;

/// The most that can be said for it. If the stack grows, that is no more than a bound for
/// all that goes over a document.
#[doc(hidden)] // For `graphql-turbo`, whose limit is as large.
pub const MAX_NESTED_SELECTIONS: usize = if STACK_GROWS { 512 } else { NESTED_SELECTIONS };

/// How deep lists and objects nest in a value, which is as deep as in JSON.
const MAX_VALUE_DEPTH: usize = 127;

/// How deep lists nest in a type.
const MAX_TYPE_DEPTH: usize = 128;

/// A value that may have variables in it, or one that may not.
trait AnyValue: Sized {
    /// Makes a variable, unless there are none.
    const VARIABLE: Option<fn(Name) -> Self>;

    fn boolean(value: bool) -> Self;
    fn null() -> Self;
    fn number(value: Number) -> Self;
    fn string(value: String) -> Self;
    fn name(value: Name) -> Self;
    fn list(values: Vec<Self>) -> Self;
    fn object(fields: IndexMap<Name, Self>) -> Self;
    fn lists(lists: &mut Lists) -> &mut ValueLists<Self>;
}

macro_rules! any_value {
    ($value:ident, $lists:ident, $variable:expr) => {
        impl AnyValue for $value {
            const VARIABLE: Option<fn(Name) -> Self> = $variable;

            fn boolean(value: bool) -> Self {
                Self::Boolean(value)
            }
            fn null() -> Self {
                Self::Null
            }
            fn number(value: Number) -> Self {
                Self::Number(value)
            }
            fn string(value: String) -> Self {
                Self::String(value)
            }
            fn name(value: Name) -> Self {
                Self::Enum(value)
            }
            fn list(values: Vec<Self>) -> Self {
                Self::List(values)
            }
            fn object(fields: IndexMap<Name, Self>) -> Self {
                Self::Object(fields)
            }
            fn lists(lists: &mut Lists) -> &mut ValueLists<Self> {
                &mut lists.$lists
            }
        }
    };
}

any_value!(Value, values, Some(Value::Variable));
any_value!(ConstValue, const_values, None);

/// The lists that are not read to their end yet, one kind after the other. A
/// list inside another one of its kind is at the end. This way a list that is
/// complete goes to memory of just its size, once.
#[derive(Default)]
struct Lists {
    selections: Unfinished<Positioned<Selection>>,
    variables: Unfinished<Positioned<VariableDefinition>>,
    directives: Unfinished<Positioned<Directive>>,
    const_directives: Unfinished<Positioned<ConstDirective>>,
    values: ValueLists<Value>,
    const_values: ValueLists<ConstValue>,
    fields: Unfinished<Positioned<FieldDefinition>>,
    inputs: Unfinished<Positioned<InputValueDefinition>>,
    enum_values: Unfinished<Positioned<EnumValueDefinition>>,
}

struct ValueLists<V> {
    arguments: Unfinished<(Positioned<Name>, Positioned<V>)>,
    items: Unfinished<V>,
    fields: Unfinished<(Positioned<Name>, V)>,
}

impl<V> Default for ValueLists<V> {
    fn default() -> Self {
        Self {
            arguments: Unfinished::default(),
            items: Unfinished::default(),
            fields: Unfinished::default(),
        }
    }
}

/// Parse a value without variables, such as the default of an argument.
///
/// # Errors
///
/// Fails if the text is anything else.
pub fn parse_const_value<T: AsRef<str>>(input: T) -> Result<ConstValue> {
    let cursor = &mut Cursor::new(input.as_ref(), ItemBudget::unlimited());
    let value = cursor.positioned_value()?.node;
    match cursor.peek() {
        None => Ok(value),
        Some(_) => Err(cursor.unexpected(Expected::End)),
    }
}

fn list_of(ty: Type, _counted: Counted) -> BaseType {
    BaseType::List(Box::new(ty))
}

impl Cursor<'_> {
    /// Reads all of a list: `open`, one item or more, and `close`. The result is
    /// empty if the list is not there, which this finds out without a call.
    #[inline(always)]
    fn many<T, C: FromIterator<T> + Default>(
        &mut self,
        open: u8,
        close: u8,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: impl Fn(&mut Self) -> Result<T>,
    ) -> Result<C> {
        match self.peek() == Some(open) {
            true => self.items(open, close, list, item),
            false => Ok(C::default()),
        }
    }

    #[inline(never)]
    fn items<T, C: FromIterator<T>>(
        &mut self,
        open: u8,
        close: u8,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: impl Fn(&mut Self) -> Result<T>,
    ) -> Result<C> {
        self.expect(open)?;
        self.items_until(close, list, item)
    }

    /// The rest of such a list after what opens it: one item or more, and `close`.
    #[inline]
    fn items_until<T, C: FromIterator<T>>(
        &mut self,
        close: u8,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: impl Fn(&mut Self) -> Result<T>,
    ) -> Result<C> {
        let start = list(&mut self.lists).len();
        loop {
            let counted = self.count_item()?;
            let item = item(self)?;
            let is_last = self.eat(close);
            let items = list(&mut self.lists);
            if is_last && items.len() == start {
                // The only one is not put into the list of the others.
                return Ok(only(item, counted));
            }
            if items.is_full() {
                self.push_to_full(&list, item, counted);
            } else {
                items.push(item, counted);
            }
            if is_last {
                return Ok(list(&mut self.lists).taken(start));
            }
        }
    }

    #[inline]
    fn push<T>(
        &mut self,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: T,
        counted: Counted,
    ) {
        let items = list(&mut self.lists);
        if items.is_full() {
            self.push_to_full(list, item, counted);
        } else {
            items.push(item, counted);
        }
    }

    #[cold]
    #[inline(never)]
    fn push_to_full<T>(
        &mut self,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: T,
        counted: Counted,
    ) {
        let progress = self.progress();
        let items = list(&mut self.lists);
        items.grow(progress);
        items.push(item, counted);
    }

    /// Like [`Cursor::many`], and the list may be empty.
    fn any<T, C: FromIterator<T>>(
        &mut self,
        open: u8,
        close: u8,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        item: impl Fn(&mut Self) -> Result<T>,
    ) -> Result<C> {
        let start = list(&mut self.lists).len();
        self.expect(open)?;
        while !self.eat(close) {
            let counted = self.count_item()?;
            let item = item(self)?;
            self.push(&list, item, counted);
        }
        Ok(list(&mut self.lists).taken(start))
    }

    fn description(&mut self) -> Result<Option<Positioned<String>>> {
        if self.peek() != Some(b'"') {
            return Ok(None);
        }
        let pos = self.pos();
        Ok(Some(Positioned::new(self.string()?, pos)))
    }

    /// Reads a `$name`. The position is that of the name.
    fn variable(&mut self) -> Result<Positioned<Name>> {
        self.expect(b'$')?;
        self.name()
    }

    fn ty(&mut self) -> Result<Positioned<Type>> {
        let pos = self.pos();
        let mut lists = CountedLists::default();
        while self.peek() == Some(b'[') {
            if lists.len() == MAX_TYPE_DEPTH {
                return Err(self.too_deep());
            }
            lists.add(self.count_item()?);
            self.eat(b'[');
        }
        if !self.at_name() {
            return Err(self.unexpected(Expected::Type));
        }
        let mut base = BaseType::Named(self.name()?.node);
        loop {
            let ty = Type {
                base,
                nullable: !self.eat(b'!'),
            };
            let Some(counted) = lists.next() else {
                return Ok(Positioned::new(ty, pos));
            };
            self.expect(b']')?;
            base = list_of(ty, counted);
        }
    }

    /// Reads all the directives that are next.
    #[inline(always)]
    fn all_directives<T, V, A, C>(
        &mut self,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        directive: impl Fn(Pos, Positioned<Name>, A) -> T,
    ) -> Result<C>
    where
        V: AnyValue,
        A: FromIterator<Argument<V>> + Default,
        C: FromIterator<T> + Default,
    {
        match self.peek() == Some(b'@') {
            true => self.some_directives(list, directive),
            false => Ok(C::default()),
        }
    }

    #[inline(never)]
    fn some_directives<T, V, A, C>(
        &mut self,
        list: impl Fn(&mut Lists) -> &mut Unfinished<T>,
        directive: impl Fn(Pos, Positioned<Name>, A) -> T,
    ) -> Result<C>
    where
        V: AnyValue,
        A: FromIterator<Argument<V>> + Default,
        C: FromIterator<T>,
    {
        let start = list(&mut self.lists).len();
        while self.peek() == Some(b'@') {
            let counted = self.count_item()?;
            let pos = self.pos();
            self.eat(b'@');
            let name = self.name()?;
            #[cfg(feature = "incremental-delivery")]
            self.budget.note_directive(&name.node);
            let arguments = self.arguments::<V, A>()?;
            self.push(&list, directive(pos, name, arguments), counted);
        }
        Ok(list(&mut self.lists).taken(start))
    }

    fn directives(&mut self) -> Result<Shared<Positioned<Directive>>> {
        self.all_directives(
            |lists| &mut lists.directives,
            |pos, name, arguments| Positioned::new(Directive { name, arguments }, pos),
        )
    }

    #[inline(always)]
    fn arguments<V: AnyValue, C: FromIterator<Argument<V>> + Default>(&mut self) -> Result<C> {
        self.many(
            b'(',
            b')',
            |lists| &mut V::lists(lists).arguments,
            |cursor| {
                let name = cursor.name()?;
                cursor.expect(b':')?;
                Ok((name, cursor.positioned_value()?))
            },
        )
    }

    fn positioned_value<V: AnyValue>(&mut self) -> Result<Positioned<V>> {
        let pos = self.pos();
        Ok(Positioned::new(self.value(MAX_VALUE_DEPTH)?, pos))
    }

    /// Reads an `=` and the value after it, if there is an `=`.
    fn default_value(&mut self) -> Result<Option<Positioned<ConstValue>>> {
        match self.eat(b'=') {
            true => self.positioned_value().map(Some),
            false => Ok(None),
        }
    }

    /// Reads the fields of an object, whose names are all different.
    fn object<V: AnyValue>(
        &mut self,
        value: impl Fn(&mut Self) -> Result<V>,
    ) -> Result<IndexMap<Name, V>> {
        let start = V::lists(&mut self.lists).fields.len();
        self.expect(b'{')?;
        while !self.eat(b'}') {
            let counted = self.count_item()?;
            let name = self.name()?;
            self.expect(b':')?;
            let value = value(self)?;
            self.push(|lists| &mut V::lists(lists).fields, (name, value), counted);
        }
        let read = V::lists(&mut self.lists).fields.drain(start);
        let mut fields = IndexMap::with_capacity_and_hasher(read.len(), Default::default());
        for (name, value) in read {
            match fields.entry(name.node) {
                Entry::Vacant(entry) => entry.insert(value),
                Entry::Occupied(entry) => {
                    return Err(Error::InputFieldDuplicated {
                        field: entry.key().clone(),
                        pos: name.pos,
                    });
                }
            };
        }
        Ok(fields)
    }

    fn value<V: AnyValue>(&mut self, remaining_depth: usize) -> Result<V> {
        let deeper = |cursor: &mut Self| match remaining_depth.checked_sub(1) {
            Some(remaining_depth) => cursor.value(remaining_depth),
            None => Err(cursor.too_deep()),
        };
        Ok(match self.peek() {
            Some(b'$') => match V::VARIABLE {
                Some(variable) => variable(self.variable()?.node),
                None => return Err(self.unexpected(Expected::ConstValue)),
            },
            Some(b'"') => V::string(self.string()?),
            Some(b'-' | b'0'..=b'9') => V::number(self.number()?),
            Some(b'[') => {
                V::list(self.any(b'[', b']', |lists| &mut V::lists(lists).items, deeper)?)
            }
            Some(b'{') => V::object(self.object(deeper)?),
            _ if self.at_name() => match self.word()? {
                Word { text: "true", .. } => V::boolean(true),
                Word { text: "false", .. } => V::boolean(false),
                Word { text: "null", .. } => V::null(),
                word => V::name(self.known(word)),
            },
            _ => return Err(self.unexpected(Expected::Value)),
        })
    }
}
