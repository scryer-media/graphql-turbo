//! A recursive-descent parser. It reads a document once, front to back.
//!
//! What both kinds of documents have is here, the rest in a module for each.

mod cursor;
mod executable;
mod service;

use cursor::Cursor;
pub use executable::parse_query;
use graphql_turbo_value::{
    ConstValue, Name, Value,
    indexmap::{IndexMap, map::Entry},
};
pub use service::parse_schema;

use crate::{Error, Expected, Result, pos::Positioned, types::*};

/// How deep selection sets nest in that of an operation, and lists and objects
/// in a value.
const MAX_RECURSION_DEPTH: usize = 64;

/// How deep lists nest in a type.
const MAX_TYPE_DEPTH: usize = 128;

/// Whether variables may be in a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variables {
    Allowed,
    /// The value has to be constant.
    Refused,
}

/// Parse a value without variables, such as the default of an argument.
///
/// # Errors
///
/// Fails if the text is anything else.
pub fn parse_const_value<T: AsRef<str>>(input: T) -> Result<ConstValue> {
    let cursor = &mut Cursor::new(input.as_ref());
    let value = cursor.positioned_value(Variables::Refused)?.node;
    match value.into_const() {
        Some(value) if cursor.peek().is_none() => Ok(value),
        _ => Err(cursor.unexpected(Expected::End)),
    }
}

impl Cursor<'_> {
    /// Reads all of a list: `open`, one item or more, and `close`. The result is
    /// empty if the list is not there.
    fn many<T>(
        &mut self,
        open: u8,
        close: u8,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        if self.eat(open) {
            loop {
                items.push(item(self)?);
                if self.eat(close) {
                    break;
                }
            }
        }
        Ok(items)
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
        let mut lists = 0;
        while self.peek() == Some(b'[') {
            if lists == MAX_TYPE_DEPTH {
                return Err(self.too_deep());
            }
            lists += 1;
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
            if lists == 0 {
                return Ok(Positioned::new(ty, pos));
            }
            self.expect(b']')?;
            lists -= 1;
            base = BaseType::List(Box::new(ty));
        }
    }

    fn directives(&mut self, variables: Variables) -> Result<Vec<Positioned<Directive>>> {
        let mut directives = Vec::new();
        while self.peek() == Some(b'@') {
            let pos = self.pos();
            self.eat(b'@');
            let directive = Directive {
                name: self.name()?,
                arguments: self.arguments(variables)?.into(),
            };
            directives.push(Positioned::new(directive, pos));
        }
        Ok(directives)
    }

    fn arguments(
        &mut self,
        variables: Variables,
    ) -> Result<Vec<(Positioned<Name>, Positioned<Value>)>> {
        self.many(b'(', b')', |cursor| {
            let name = cursor.name()?;
            cursor.expect(b':')?;
            Ok((name, cursor.positioned_value(variables)?))
        })
    }

    fn positioned_value(&mut self, variables: Variables) -> Result<Positioned<Value>> {
        let pos = self.pos();
        Ok(Positioned::new(
            self.value(variables, MAX_RECURSION_DEPTH)?,
            pos,
        ))
    }

    /// Reads an `=` and the value after it, if there is an `=`.
    fn default_value(&mut self) -> Result<Option<Positioned<ConstValue>>> {
        if !self.eat(b'=') {
            return Ok(None);
        }
        let Positioned { pos, node } = self.positioned_value(Variables::Refused)?;
        // Variables were refused, so there is one.
        Ok(node.into_const().map(|node| Positioned::new(node, pos)))
    }

    fn value(&mut self, variables: Variables, remaining_depth: usize) -> Result<Value> {
        let deeper = |cursor: &mut Self| match remaining_depth.checked_sub(1) {
            Some(remaining_depth) => cursor.value(variables, remaining_depth),
            None => Err(cursor.too_deep()),
        };
        Ok(match self.peek() {
            Some(b'$') if variables == Variables::Allowed => Value::Variable(self.variable()?.node),
            Some(b'$') => return Err(self.unexpected(Expected::ConstValue)),
            Some(b'"') => Value::String(self.string()?),
            Some(b'-' | b'0'..=b'9') => Value::Number(self.number()?),
            Some(b'[') => {
                self.eat(b'[');
                let mut items = Vec::new();
                while !self.eat(b']') {
                    items.push(deeper(self)?);
                }
                Value::List(items)
            }
            Some(b'{') => {
                self.eat(b'{');
                let mut fields = IndexMap::new();
                while !self.eat(b'}') {
                    let Positioned { pos, node: name } = self.name()?;
                    self.expect(b':')?;
                    let value = deeper(self)?;
                    match fields.entry(name) {
                        Entry::Vacant(entry) => entry.insert(value),
                        Entry::Occupied(entry) => {
                            return Err(Error::InputFieldDuplicated {
                                field: entry.key().clone(),
                                pos,
                            });
                        }
                    };
                }
                Value::Object(fields)
            }
            _ if self.at_name() => match self.word()? {
                "true" => Value::Boolean(true),
                "false" => Value::Boolean(false),
                "null" => Value::Null,
                word => Value::Enum(Name::new(word)),
            },
            _ => return Err(self.unexpected(Expected::Value)),
        })
    }
}
