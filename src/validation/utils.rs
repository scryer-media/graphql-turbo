use std::collections::HashSet;

use graphql_turbo_value::{ConstValue, Name, Value, Variables, indexmap::IndexMap};

use crate::{
    QueryPathSegment,
    context::QueryPathNode,
    registry::{MetaInputValue, MetaType, MetaTypeName, Registry},
};

fn valid_error(path_node: &QueryPathNode, msg: String) -> String {
    format!("\"{}\", {}", path_node, msg)
}

/// Names that have to differ.
#[derive(Default)]
pub struct UniqueNames<'a> {
    names: Vec<&'a str>,
    /// All of them, once there are many. Few are compared sooner than hashed.
    many: HashSet<&'a str>,
}

impl<'a> UniqueNames<'a> {
    const FEW: usize = 16;

    pub fn clear(&mut self) {
        self.names.clear();
        // Not `clear`, which goes over the room there is for each field.
        if !self.many.is_empty() {
            self.many = HashSet::new();
        }
    }

    /// Returns `false` if the name is there.
    pub fn insert(&mut self, name: &'a str) -> bool {
        if self.names.len() < Self::FEW {
            let is_new = !self.names.contains(&name);
            if is_new {
                self.names.push(name);
            }
            return is_new;
        }
        if self.many.is_empty() {
            self.many.extend(&self.names);
        }
        self.many.insert(name)
    }
}

/// A value from a document or from the variables of a request.
#[derive(Copy, Clone)]
pub enum Input<'a> {
    Literal(&'a Value),
    Const(&'a ConstValue),
}

/// The fields of an input object. A variable that is not known is among them.
#[derive(Copy, Clone)]
enum Fields<'a> {
    Literal(&'a IndexMap<Name, Value>),
    Const(&'a IndexMap<Name, ConstValue>),
}

impl<'a> Fields<'a> {
    fn get(self, name: &str) -> Option<Input<'a>> {
        match self {
            Fields::Literal(fields) => fields.get(name).map(Input::Literal),
            Fields::Const(fields) => fields.get(name).map(Input::Const),
        }
    }

    /// The value of the only field.
    fn only(self) -> Option<Input<'a>> {
        match self {
            Fields::Literal(fields) if fields.len() == 1 => Some(Input::Literal(&fields[0])),
            Fields::Const(fields) if fields.len() == 1 => Some(Input::Const(&fields[0])),
            _ => None,
        }
    }

    /// The first field that is not one of the type.
    fn unknown(self, known: &IndexMap<String, MetaInputValue>) -> Option<&'a Name> {
        let is_unknown = |name: &&Name| !known.contains_key(name.as_str());
        match self {
            Fields::Literal(fields) => fields.keys().find(is_unknown),
            Fields::Const(fields) => fields.keys().find(is_unknown),
        }
    }
}

/// Says what is wrong with a value for a type, if anything is.
///
/// Nothing is said about the place of a variable that `variables` does not have.
pub fn is_valid_input_value(
    registry: &Registry,
    variables: Option<&Variables>,
    type_name: &str,
    value: Input<'_>,
    path_node: QueryPathNode,
) -> Option<String> {
    let value = match value {
        Input::Literal(Value::Variable(name)) => Input::Const(variables?.get(name)?),
        value => value,
    };
    let is_null = matches!(
        value,
        Input::Literal(Value::Null) | Input::Const(ConstValue::Null)
    );

    match MetaTypeName::create(type_name) {
        MetaTypeName::NonNull(type_name) if is_null => Some(valid_error(
            &path_node,
            format!("expected type \"{}\"", type_name),
        )),
        _ if is_null => None,
        MetaTypeName::NonNull(type_name) => {
            is_valid_input_value(registry, variables, type_name, value, path_node)
        }
        MetaTypeName::List(type_name) => {
            let check = |(idx, elem)| {
                let path_node = QueryPathNode {
                    parent: Some(&path_node),
                    segment: QueryPathSegment::Index(idx),
                };
                is_valid_input_value(registry, variables, type_name, elem, path_node)
            };
            match value {
                Input::Literal(Value::List(elems)) => {
                    elems.iter().map(Input::Literal).enumerate().find_map(check)
                }
                Input::Const(ConstValue::List(elems)) => {
                    elems.iter().map(Input::Const).enumerate().find_map(check)
                }
                _ => is_valid_input_value(registry, variables, type_name, value, path_node),
            }
        }
        MetaTypeName::Named(type_name) => {
            match registry
                .types
                .get(type_name)
                .unwrap_or_else(|| panic!("Type `{}` not defined", type_name))
            {
                MetaType::Scalar {
                    is_valid: Some(is_valid_fn),
                    ..
                } => {
                    let is_valid = match value {
                        Input::Const(value) => is_valid_fn(value),
                        Input::Literal(value) => {
                            // A scalar may be an object with variables in it.
                            let value = value.clone().into_const_with(|name| {
                                variables
                                    .and_then(|variables| variables.get(&name))
                                    .cloned()
                                    .ok_or(())
                            });
                            is_valid_fn(&value.ok()?)
                        }
                    };
                    (!is_valid).then(|| {
                        valid_error(&path_node, format!("expected type \"{}\"", type_name))
                    })
                }
                MetaType::Enum {
                    enum_values,
                    name: enum_name,
                    ..
                } => {
                    let name = match value {
                        Input::Literal(Value::Enum(name))
                        | Input::Const(ConstValue::Enum(name)) => name.as_str(),
                        Input::Literal(Value::String(name))
                        | Input::Const(ConstValue::String(name)) => name.as_str(),
                        _ => {
                            return Some(valid_error(
                                &path_node,
                                format!("expected type \"{}\"", type_name),
                            ));
                        }
                    };
                    (!enum_values.contains_key(name)).then(|| {
                        valid_error(
                            &path_node,
                            format!(
                                "enumeration type \"{}\" does not contain the value \"{}\"",
                                enum_name, name
                            ),
                        )
                    })
                }
                MetaType::InputObject {
                    input_fields,
                    name: object_name,
                    oneof,
                    ..
                } => {
                    let fields = match value {
                        Input::Literal(Value::Object(fields)) => Fields::Literal(fields),
                        Input::Const(ConstValue::Object(fields)) => Fields::Const(fields),
                        _ => return None,
                    };
                    if *oneof && let Some(reason) = one_of_error(variables, fields) {
                        return Some(valid_error(&path_node, reason.to_string()));
                    }

                    for field in input_fields.values() {
                        if let Some(value) = fields.get(&field.name) {
                            let path_node = QueryPathNode {
                                parent: Some(&path_node),
                                segment: QueryPathSegment::Name(&field.name),
                            };
                            let reason = is_valid_input_value(
                                registry, variables, &field.ty, value, path_node,
                            );
                            if reason.is_some() {
                                return reason;
                            }
                        } else if MetaTypeName::create(&field.ty).is_non_null()
                            && field.default_value.is_none()
                        {
                            return Some(valid_error(
                                &path_node,
                                format!(
                                    r#"field "{}" of type "{}" is required but not provided"#,
                                    field.name, field.ty,
                                ),
                            ));
                        }
                    }

                    fields.unknown(input_fields).map(|name| {
                        valid_error(
                            &path_node,
                            format!("unknown field \"{}\" of type \"{}\"", name, object_name),
                        )
                    })
                }
                _ => None,
            }
        }
    }
}

/// What is wrong with the fields of a OneOf input object. All that are written
/// count, whether or not their variables have a value.
fn one_of_error(variables: Option<&Variables>, fields: Fields<'_>) -> Option<&'static str> {
    let Some(value) = fields.only() else {
        return Some("Oneof input objects requires have exactly one field");
    };
    let is_null = match value {
        Input::Literal(Value::Variable(name)) => {
            matches!(variables?.get(name)?, ConstValue::Null)
        }
        Input::Literal(value) => matches!(value, Value::Null),
        Input::Const(value) => matches!(value, ConstValue::Null),
    };
    is_null.then_some(
        "Oneof Input Objects require that exactly one field must be supplied and that field must not be null",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_however_many_there_are() {
        let all = (0..40).map(|n| format!("name{n}")).collect::<Vec<_>>();
        let mut names = UniqueNames::default();
        for count in [3, 40, 16, 17] {
            names.clear();
            for name in &all[..count] {
                assert!(names.insert(name), "{name} of {count}");
            }
            for name in &all[..count] {
                assert!(!names.insert(name), "{name} of {count}");
            }
        }
    }
}
