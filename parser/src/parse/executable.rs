// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::{DeserializerError, indexmap::map::VacantEntry};

use super::*;
use crate::with_stack;

/// Parse a GraphQL query document.
///
/// # Errors
///
/// Fails if the query is not a valid GraphQL document, or if it has more than 50,000 items:
/// definitions, selections, variables, arguments, directives, items of lists, fields of
/// input objects, and lists of a type. It also fails if selection sets or the lists of a type
/// are nested deeper than 128, or lists and objects of a value deeper than 127.
pub fn parse_query<T: AsRef<str>>(input: T) -> Result<ExecutableDocument> {
    parse_query_within(
        input.as_ref(),
        &mut ItemBudget::default(),
        NESTED_SELECTIONS,
    )
}

/// Parse a GraphQL query document that has no more items than are left in `budget`, from
/// which they are taken. Those that were read before an error are taken as well. Selection
/// sets nest `nesting` levels deep, or [`MAX_NESTED_SELECTIONS`] if that is less.
///
/// # Errors
///
/// Fails if the query is not a valid GraphQL document, or if it has more items.
#[doc(hidden)]
pub fn parse_query_within(
    input: &str,
    budget: &mut ItemBudget,
    nesting: usize,
) -> Result<ExecutableDocument> {
    let mut cursor = Cursor::new(input, std::mem::replace(budget, ItemBudget::new(0)));
    let nesting = nesting.min(MAX_NESTED_SELECTIONS);
    let document = executable_document(&mut cursor, nesting);
    *budget = cursor.budget;
    document
}

fn executable_document(cursor: &mut Cursor<'_>, nesting: usize) -> Result<ExecutableDocument> {
    let mut anonymous: Option<Positioned<OperationDefinition>> = None;
    let mut named: IndexMap<Name, Positioned<OperationDefinition>> = IndexMap::default();
    let mut fragments: IndexMap<Name, Positioned<FragmentDefinition>> = IndexMap::default();

    loop {
        let counted = cursor.count_item()?;
        let description = cursor.description()?;
        let pos = cursor.pos();
        let ty = match cursor.peek_word() {
            "query" => OperationType::Query,
            "mutation" => OperationType::Mutation,
            "subscription" => OperationType::Subscription,
            "fragment" => {
                cursor.word()?;
                let (name, fragment) = cursor.fragment_definition(description, nesting)?;
                match fragments.entry(name) {
                    Entry::Occupied(first) => {
                        return Err(Error::FragmentDuplicated {
                            fragment: first.key().clone(),
                            first: first.get().pos,
                            second: pos,
                        });
                    }
                    Entry::Vacant(entry) => {
                        add_definition(entry, Positioned::new(fragment, pos), counted);
                    }
                }
                if cursor.peek().is_none() {
                    break;
                }
                continue;
            }
            _ if description.is_none() && cursor.peek() == Some(b'{') => OperationType::Query,
            _ => return Err(cursor.unexpected(Expected::ExecutableDefinition)),
        };

        let (name, definition) = cursor.operation_definition(ty, description, nesting)?;
        let operation = Positioned::new(definition, pos);
        // The first of the operations that cannot be there next to this one.
        let other = match name {
            Some(_) => anonymous.as_ref().map(|other| other.pos),
            None => anonymous
                .iter()
                .chain(named.values())
                .map(|other| other.pos)
                .next(),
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
            Some(Entry::Vacant(entry)) => add_definition(entry, operation, counted),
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

#[inline]
fn add_definition<T>(entry: VacantEntry<'_, Name, T>, definition: T, _counted: Counted) {
    entry.insert(definition);
}

impl Cursor<'_> {
    /// Reads an operation. The keyword that gave its type is still next, unless
    /// there is none.
    fn operation_definition(
        &mut self,
        ty: OperationType,
        description: Option<Positioned<String>>,
        nesting: usize,
    ) -> Result<(Option<Name>, OperationDefinition)> {
        let mut name = None;
        let mut variable_definitions = Vec::new();
        let mut directives = Shared::default();
        if self.at_name() {
            self.word()?;
            if self.at_name() {
                name = Some(self.name()?.node);
            }
            variable_definitions = self.variable_definitions()?;
            directives = self.directives()?;
        }
        let definition = OperationDefinition {
            description,
            ty,
            variable_definitions,
            directives,
            selection_set: self.selection_set(nesting)?,
        };
        Ok((name, definition))
    }

    fn fragment_definition(
        &mut self,
        description: Option<Positioned<String>>,
        nesting: usize,
    ) -> Result<(Name, FragmentDefinition)> {
        if self.peek_word() == "on" {
            return Err(self.reserved_name());
        }
        let name = self.name()?.node;
        let pos = self.pos();
        self.expect_keyword("on")?;
        let on = self.name()?;
        let definition = FragmentDefinition {
            description,
            type_condition: Positioned::new(TypeCondition { on }, pos),
            directives: self.directives()?,
            selection_set: self.selection_set(nesting)?,
        };
        Ok((name, definition))
    }

    fn variable_definitions(&mut self) -> Result<Vec<Positioned<VariableDefinition>>> {
        self.many(
            b'(',
            b')',
            |lists| &mut lists.variables,
            Self::variable_definition,
        )
    }

    fn variable_definition(&mut self) -> Result<Positioned<VariableDefinition>> {
        let description = self.description()?;
        let pos = self.pos();
        let name = self.variable()?;
        self.expect(b':')?;
        let var_type = self.ty()?;
        let default_value = self.default_value()?;
        let directives = self.const_directives()?.into_iter().map(|directive| {
            let Positioned { pos, node } = directive;
            Ok(Positioned::new(node.into_directive()?, pos))
        });
        let definition = VariableDefinition {
            description,
            name,
            var_type,
            default_value,
            directives: directives
                .collect::<std::result::Result<_, DeserializerError>>()
                .map_err(|_| self.unexpected(Expected::ConstValue))?,
        };
        Ok(Positioned::new(definition, pos))
    }

    fn selection_set(&mut self, remaining_depth: usize) -> Result<Positioned<SelectionSet>> {
        let pos = self.pos();
        if self.peek() != Some(b'{') {
            return Err(self.unexpected(Expected::Punctuator('{')));
        }
        self.expect(b'{')?;
        if self.eat(b'}') {
            return Ok(Positioned::new(SelectionSet::empty(), pos));
        }
        let items = self.items_until(
            b'}',
            |lists| &mut lists.selections,
            |cursor| cursor.selection(remaining_depth),
        )?;
        let plans = Default::default();
        Ok(Positioned::new(SelectionSet { items, plans }, pos))
    }

    /// Reads a selection set in another one.
    fn nested_selection_set(&mut self, remaining_depth: usize) -> Result<Positioned<SelectionSet>> {
        match remaining_depth.checked_sub(1) {
            Some(remaining_depth) => with_stack!(self.selection_set(remaining_depth)),
            None if self.peek() == Some(b'{') => Err(self.too_many_nested()),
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
                    directives: self.directives()?,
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
                    directives: self.directives()?,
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
            arguments: self.arguments()?,
            directives: self.directives()?,
            selection_set: match self.peek() {
                Some(b'{') => self.nested_selection_set(remaining_depth)?,
                _ => Default::default(),
            },
        })
    }
}
