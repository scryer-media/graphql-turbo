// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::*;
use crate::Error;

/// Parse a GraphQL schema document.
///
/// # Errors
///
/// Fails if the schema is not a valid GraphQL document.
pub fn parse_schema<T: AsRef<str>>(input: T) -> Result<ServiceDocument> {
    service_document(&mut Cursor::new(input.as_ref(), ItemBudget::unlimited()))
}

fn service_document(cursor: &mut Cursor<'_>) -> Result<ServiceDocument> {
    let mut definitions = Vec::new();
    loop {
        definitions.push(cursor.type_system_definition()?);
        if cursor.peek().is_none() {
            return Ok(ServiceDocument { definitions });
        }
    }
}

/// The keyword that a definition of a type starts with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeKeyword {
    Scalar,
    Type,
    Interface,
    Union,
    Enum,
    Input,
}

impl TypeKeyword {
    fn of(word: &str) -> Option<Self> {
        Some(match word {
            "scalar" => Self::Scalar,
            "type" => Self::Type,
            "interface" => Self::Interface,
            "union" => Self::Union,
            "enum" => Self::Enum,
            "input" => Self::Input,
            _ => return None,
        })
    }
}

impl Cursor<'_> {
    fn type_system_definition(&mut self) -> Result<TypeSystemDefinition> {
        let pos = self.pos();
        let description = self.description()?;
        let extend = description.is_none() && self.eat_keyword("extend");
        Ok(match self.peek_word() {
            "schema" => {
                self.word()?;
                TypeSystemDefinition::Schema(Positioned::new(
                    self.schema_definition(pos, extend, description)?,
                    pos,
                ))
            }
            "directive" => {
                self.word()?;
                let directive = match extend {
                    true => self.directive_extension()?,
                    false => self.directive_definition(description)?,
                };
                TypeSystemDefinition::Directive(Positioned::new(directive, pos))
            }
            word => {
                let Some(kind) = TypeKeyword::of(word) else {
                    return Err(self.unexpected(match (extend, description) {
                        (true, _) => Expected::ExtendedDefinition,
                        (false, Some(_)) => Expected::DescribedDefinition,
                        (false, None) => Expected::TypeSystemDefinition,
                    }));
                };
                self.word()?;
                TypeSystemDefinition::Type(Positioned::new(
                    self.type_definition(kind, extend, description)?,
                    pos,
                ))
            }
        })
    }

    pub(super) fn const_directives(&mut self) -> Result<Vec<Positioned<ConstDirective>>> {
        self.all_directives(
            |lists| &mut lists.const_directives,
            |pos, name, arguments| Positioned::new(ConstDirective { name, arguments }, pos),
        )
    }

    fn schema_definition(
        &mut self,
        pos: Pos,
        extend: bool,
        description: Option<Positioned<String>>,
    ) -> Result<SchemaDefinition> {
        let mut schema = SchemaDefinition {
            extend,
            description,
            directives: self.const_directives()?,
            query: None,
            mutation: None,
            subscription: None,
        };
        if self.peek() != Some(b'{') {
            return match (extend, schema.directives.is_empty()) {
                (true, false) => Ok(schema),
                (true, true) => Err(self.unexpected(Expected::Extension)),
                (false, _) => Err(self.unexpected(Expected::Punctuator('{'))),
            };
        }
        self.eat(b'{');
        loop {
            let root_pos = self.pos();
            let (ty, root) = match self.peek_word() {
                "query" => (OperationType::Query, &mut schema.query),
                "mutation" => (OperationType::Mutation, &mut schema.mutation),
                "subscription" => (OperationType::Subscription, &mut schema.subscription),
                _ => return Err(self.unexpected(Expected::OperationType)),
            };
            self.word()?;
            self.expect(b':')?;
            if root.replace(self.name()?).is_some() {
                return Err(Error::MultipleRoots {
                    root: ty,
                    schema: pos,
                    pos: root_pos,
                });
            }
            if self.eat(b'}') {
                break;
            }
        }
        if !extend && schema.query.is_none() {
            return Err(Error::MissingQueryRoot { pos });
        }
        Ok(schema)
    }

    /// Reads what comes after the keyword for the kind of a type.
    fn type_definition(
        &mut self,
        kind: TypeKeyword,
        extend: bool,
        description: Option<Positioned<String>>,
    ) -> Result<TypeDefinition> {
        let name = self.name()?;
        let implements = match kind {
            TypeKeyword::Type | TypeKeyword::Interface if self.eat_keyword("implements") => {
                self.names(b'&')?
            }
            _ => Vec::new(),
        };
        let directives = self.const_directives()?;
        let mut is_empty = implements.is_empty() && directives.is_empty();
        let kind = match kind {
            TypeKeyword::Type | TypeKeyword::Interface => {
                let fields: Vec<_> = self.many(
                    b'{',
                    b'}',
                    |lists| &mut lists.fields,
                    Self::field_definition,
                )?;
                is_empty &= fields.is_empty();
                if kind == TypeKeyword::Type {
                    TypeKind::Object(ObjectType { implements, fields })
                } else {
                    TypeKind::Interface(InterfaceType { implements, fields })
                }
            }
            TypeKeyword::Union => {
                let members = match self.eat(b'=') {
                    true => self.names(b'|')?,
                    false => Vec::new(),
                };
                is_empty &= members.is_empty();
                TypeKind::Union(UnionType { members })
            }
            TypeKeyword::Enum => {
                let values: Vec<_> = self.many(
                    b'{',
                    b'}',
                    |lists| &mut lists.enum_values,
                    Self::enum_value_definition,
                )?;
                is_empty &= values.is_empty();
                TypeKind::Enum(EnumType { values })
            }
            TypeKeyword::Input => {
                let fields: Vec<_> = self.many(
                    b'{',
                    b'}',
                    |lists| &mut lists.inputs,
                    Self::input_value_definition,
                )?;
                is_empty &= fields.is_empty();
                TypeKind::InputObject(InputObjectType { fields })
            }
            TypeKeyword::Scalar => TypeKind::Scalar,
        };
        if extend && is_empty {
            return Err(self.unexpected(Expected::Extension));
        }
        Ok(TypeDefinition {
            extend,
            description,
            name,
            directives,
            kind,
        })
    }

    /// Reads names with `separator` between them, and maybe before the first.
    fn names(&mut self, separator: u8) -> Result<Vec<Positioned<Name>>> {
        self.eat(separator);
        let mut names = vec![self.name()?];
        while self.eat(separator) {
            names.push(self.name()?);
        }
        Ok(names)
    }

    fn field_definition(&mut self) -> Result<Positioned<FieldDefinition>> {
        let pos = self.pos();
        let description = self.description()?;
        let name = self.name()?;
        let arguments = self.many(
            b'(',
            b')',
            |lists| &mut lists.inputs,
            Self::input_value_definition,
        )?;
        self.expect(b':')?;
        let definition = FieldDefinition {
            description,
            name,
            arguments,
            ty: self.ty()?,
            directives: self.const_directives()?,
        };
        Ok(Positioned::new(definition, pos))
    }

    fn enum_value_definition(&mut self) -> Result<Positioned<EnumValueDefinition>> {
        let pos = self.pos();
        let description = self.description()?;
        if matches!(self.peek_word(), "true" | "false" | "null") {
            return Err(self.reserved_name());
        }
        let definition = EnumValueDefinition {
            description,
            value: self.name()?,
            directives: self.const_directives()?,
        };
        Ok(Positioned::new(definition, pos))
    }

    fn input_value_definition(&mut self) -> Result<Positioned<InputValueDefinition>> {
        let pos = self.pos();
        let description = self.description()?;
        let name = self.name()?;
        self.expect(b':')?;
        let definition = InputValueDefinition {
            description,
            name,
            ty: self.ty()?,
            default_value: self.default_value()?,
            directives: self.const_directives()?,
        };
        Ok(Positioned::new(definition, pos))
    }

    /// Reads what comes after the keyword `directive`.
    fn directive_definition(
        &mut self,
        description: Option<Positioned<String>>,
    ) -> Result<DirectiveDefinition> {
        self.expect(b'@')?;
        let name = self.name()?;
        let arguments = self.many(
            b'(',
            b')',
            |lists| &mut lists.inputs,
            Self::input_value_definition,
        )?;
        let directives = self.const_directives()?;
        let is_repeatable = self.eat_keyword("repeatable");
        self.expect_keyword("on")?;
        self.eat(b'|');
        let mut locations = vec![self.directive_location()?];
        while self.eat(b'|') {
            locations.push(self.directive_location()?);
        }
        Ok(DirectiveDefinition {
            extend: false,
            description,
            name,
            arguments,
            directives,
            is_repeatable,
            locations,
        })
    }

    /// Reads what comes after `extend directive`.
    fn directive_extension(&mut self) -> Result<DirectiveDefinition> {
        self.expect(b'@')?;
        let name = self.name()?;
        let directives = self.const_directives()?;
        if directives.is_empty() {
            return Err(self.unexpected(Expected::Extension));
        }
        Ok(DirectiveDefinition {
            extend: true,
            description: None,
            name,
            arguments: Vec::new(),
            directives,
            is_repeatable: false,
            locations: Vec::new(),
        })
    }

    fn directive_location(&mut self) -> Result<Positioned<DirectiveLocation>> {
        let pos = self.pos();
        let location = match self.peek_word() {
            "QUERY" => DirectiveLocation::Query,
            "MUTATION" => DirectiveLocation::Mutation,
            "SUBSCRIPTION" => DirectiveLocation::Subscription,
            "FIELD" => DirectiveLocation::Field,
            "FRAGMENT_DEFINITION" => DirectiveLocation::FragmentDefinition,
            "FRAGMENT_SPREAD" => DirectiveLocation::FragmentSpread,
            "INLINE_FRAGMENT" => DirectiveLocation::InlineFragment,
            "VARIABLE_DEFINITION" => DirectiveLocation::VariableDefinition,
            "SCHEMA" => DirectiveLocation::Schema,
            "SCALAR" => DirectiveLocation::Scalar,
            "OBJECT" => DirectiveLocation::Object,
            "FIELD_DEFINITION" => DirectiveLocation::FieldDefinition,
            "ARGUMENT_DEFINITION" => DirectiveLocation::ArgumentDefinition,
            "INTERFACE" => DirectiveLocation::Interface,
            "UNION" => DirectiveLocation::Union,
            "ENUM" => DirectiveLocation::Enum,
            "ENUM_VALUE" => DirectiveLocation::EnumValue,
            "INPUT_OBJECT" => DirectiveLocation::InputObject,
            "INPUT_FIELD_DEFINITION" => DirectiveLocation::InputFieldDefinition,
            "DIRECTIVE_DEFINITION" => DirectiveLocation::DirectiveDefinition,
            _ => return Err(self.unexpected(Expected::DirectiveLocation)),
        };
        self.word()?;
        Ok(Positioned::new(location, pos))
    }
}
