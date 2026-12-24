use std::collections::{HashMap, hash_map::Entry};

use super::*;
use crate::Error;

/// Parse a GraphQL query document.
///
/// # Errors
///
/// Fails if the query is not a valid GraphQL document.
pub fn parse_query<T: AsRef<str>>(input: T) -> Result<ExecutableDocument> {
    executable_document(&mut Cursor::new(input.as_ref()))
}

fn executable_document(cursor: &mut Cursor<'_>) -> Result<ExecutableDocument> {
    let mut anonymous: Option<Positioned<OperationDefinition>> = None;
    let mut named: HashMap<Name, Positioned<OperationDefinition>> = HashMap::new();
    let mut fragments: HashMap<Name, Positioned<FragmentDefinition>> = HashMap::new();

    loop {
        let pos = cursor.pos();
        let ty = match cursor.peek_word() {
            "query" => OperationType::Query,
            "mutation" => OperationType::Mutation,
            "subscription" => OperationType::Subscription,
            "fragment" => {
                cursor.word()?;
                let (name, fragment) = cursor.fragment_definition()?;
                match fragments.entry(name) {
                    Entry::Occupied(first) => {
                        return Err(Error::FragmentDuplicated {
                            fragment: first.key().clone(),
                            first: first.get().pos,
                            second: pos,
                        });
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(Positioned::new(fragment, pos));
                    }
                }
                if cursor.peek().is_none() {
                    break;
                }
                continue;
            }
            _ if cursor.peek() == Some(b'{') => OperationType::Query,
            _ => return Err(cursor.unexpected(Expected::ExecutableDefinition)),
        };

        let (name, definition) = cursor.operation_definition(ty)?;
        let operation = Positioned::new(definition, pos);
        // The first of the operations that cannot be there next to this one.
        let other = match name {
            Some(_) => anonymous.as_ref().map(|other| other.pos),
            None => anonymous
                .iter()
                .chain(named.values())
                .map(|other| other.pos)
                .min(),
        };
        if let Some(other) = other {
            let (anonymous, operation) = match name {
                Some(_) => (other, pos),
                None => (pos, other),
            };
            return Err(Error::MultipleOperations {
                anonymous,
                operation,
            });
        }
        match name.map(|name| named.entry(name)) {
            None => anonymous = Some(operation),
            Some(Entry::Occupied(first)) => {
                return Err(Error::OperationDuplicated {
                    operation: first.key().clone(),
                    first: first.get().pos,
                    second: pos,
                });
            }
            Some(Entry::Vacant(entry)) => {
                entry.insert(operation);
            }
        }
        if cursor.peek().is_none() {
            break;
        }
    }

    Ok(ExecutableDocument {
        operations: match anonymous {
            Some(operation) => DocumentOperations::Single(operation),
            None if named.is_empty() => return Err(Error::MissingOperation),
            None => DocumentOperations::Multiple(named),
        },
        fragments,
    })
}

impl Cursor<'_> {
    /// Reads an operation. The keyword that gave its type is still next, unless
    /// there is none.
    fn operation_definition(
        &mut self,
        ty: OperationType,
    ) -> Result<(Option<Name>, OperationDefinition)> {
        let mut name = None;
        let mut variable_definitions = Vec::new();
        let mut directives = Vec::new();
        if self.at_name() {
            self.word()?;
            if self.at_name() {
                name = Some(self.name()?.node);
            }
            variable_definitions = self.variable_definitions()?;
            directives = self.directives(Variables::Allowed)?;
        }
        let definition = OperationDefinition {
            ty,
            variable_definitions,
            directives: directives.into(),
            selection_set: self.selection_set(MAX_RECURSION_DEPTH)?,
        };
        Ok((name, definition))
    }

    fn fragment_definition(&mut self) -> Result<(Name, FragmentDefinition)> {
        if self.peek_word() == "on" {
            return Err(self.reserved_name());
        }
        let name = self.name()?.node;
        let pos = self.pos();
        self.expect_keyword("on")?;
        let on = self.name()?;
        let definition = FragmentDefinition {
            type_condition: Positioned::new(TypeCondition { on }, pos),
            directives: self.directives(Variables::Allowed)?.into(),
            selection_set: self.selection_set(MAX_RECURSION_DEPTH)?,
        };
        Ok((name, definition))
    }

    fn variable_definitions(&mut self) -> Result<Vec<Positioned<VariableDefinition>>> {
        let mut definitions = Vec::new();
        if self.eat(b'(') {
            while !self.eat(b')') {
                definitions.push(self.variable_definition()?);
            }
        }
        Ok(definitions)
    }

    fn variable_definition(&mut self) -> Result<Positioned<VariableDefinition>> {
        let pos = self.pos();
        let name = self.variable()?;
        self.expect(b':')?;
        let var_type = self.ty()?;
        // Directives belong after the default value, but may also be before it.
        let mut directives = self.directives(Variables::Allowed)?;
        let default_value = self.default_value()?;
        if directives.is_empty() {
            directives = self.directives(Variables::Allowed)?;
        }
        let definition = VariableDefinition {
            name,
            var_type,
            directives: directives.into(),
            default_value,
        };
        Ok(Positioned::new(definition, pos))
    }

    fn selection_set(&mut self, remaining_depth: usize) -> Result<Positioned<SelectionSet>> {
        let pos = self.pos();
        if self.peek() != Some(b'{') {
            return Err(self.unexpected(Expected::Punctuator('{')));
        }
        let items = self.many(b'{', b'}', |cursor| cursor.selection(remaining_depth))?;
        Ok(Positioned::new(SelectionSet::new(items), pos))
    }

    /// Reads a selection set in another one.
    fn nested_selection_set(&mut self, remaining_depth: usize) -> Result<Positioned<SelectionSet>> {
        match remaining_depth.checked_sub(1) {
            Some(remaining_depth) => self.selection_set(remaining_depth),
            None if self.peek() == Some(b'{') => Err(self.too_deep()),
            None => Err(self.unexpected(Expected::Punctuator('{'))),
        }
    }

    fn selection(&mut self, remaining_depth: usize) -> Result<Positioned<Selection>> {
        let pos = self.pos();
        let selection = if self.at_name() {
            Selection::Field(Positioned::new(self.field(remaining_depth)?, pos))
        } else {
            self.ellipsis()?;
            if self.at_name() && self.peek_word() != "on" {
                let spread = FragmentSpread {
                    fragment_name: self.name()?,
                    directives: self.directives(Variables::Allowed)?.into(),
                };
                Selection::FragmentSpread(Positioned::new(spread, pos))
            } else {
                let on = self.pos();
                let type_condition = match self.eat_keyword("on") {
                    true => Some(Positioned::new(TypeCondition { on: self.name()? }, on)),
                    false => None,
                };
                let fragment = InlineFragment {
                    type_condition,
                    directives: self.directives(Variables::Allowed)?.into(),
                    selection_set: self.nested_selection_set(remaining_depth)?,
                };
                Selection::InlineFragment(Positioned::new(fragment, pos))
            }
        };
        Ok(Positioned::new(selection, pos))
    }

    fn field(&mut self, remaining_depth: usize) -> Result<Field> {
        let mut name = self.name()?;
        let mut alias = None;
        if self.eat(b':') {
            alias = Some(std::mem::replace(&mut name, self.name()?));
        }
        Ok(Field {
            alias,
            name,
            arguments: self.arguments(Variables::Allowed)?.into(),
            directives: self.directives(Variables::Allowed)?.into(),
            selection_set: match self.peek() {
                Some(b'{') => self.nested_selection_set(remaining_depth)?,
                _ => Default::default(),
            },
        })
    }
}
