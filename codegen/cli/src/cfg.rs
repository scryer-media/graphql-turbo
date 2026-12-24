//! The forms an item has under different `cfg`s.
//!
//! The compiler removes the fields and variants that are configured out before
//! it runs a derive, so the derive's output is different for each set of
//! enabled predicates. All of them are generated.

use std::collections::BTreeSet;

use async_graphql_pregenerated_core::tokens::{
    attribute_at, attribute_is, attributes_len, flatten, group_of, is_ident, split_commas,
};
use proc_macro2::{Delimiter, Group, Punct, Spacing, TokenStream, TokenTree};

/// Each predicate doubles the number of forms.
const MAX_PREDICATES: usize = 5;

/// Every form of a derive's item. The first has everything enabled.
pub fn variants(item: &TokenStream) -> Result<Vec<TokenStream>, String> {
    let tokens = flatten(item.clone());
    let head = attributes_len(&tokens);
    let mut predicates = BTreeSet::new();
    collect(tokens.get(head..).unwrap_or_default(), &mut predicates)?;
    if predicates.len() > MAX_PREDICATES {
        return Err(format!(
            "has {} different `cfg` predicates on its fields, more than the {MAX_PREDICATES} \
             that can be generated ahead of time",
            predicates.len()
        ));
    }
    let predicates: Vec<_> = predicates.into_iter().collect();
    Ok((0..1usize << predicates.len())
        .map(|disabled| {
            let enabled = |predicate: &Predicate| {
                let is_set = predicates
                    .iter()
                    .position(|name| *name == predicate.name)
                    .is_none_or(|at| disabled & (1 << at) == 0);
                is_set != predicate.negated
            };
            let (attributes, rest) = tokens.split_at(head);
            attributes
                .iter()
                .cloned()
                .chain(rest.iter().map(|token| match token {
                    TokenTree::Group(group) => TokenTree::Group(strip(group, &enabled)),
                    token => token.clone(),
                }))
                .collect()
        })
        .collect())
}

struct Predicate {
    name: String,
    negated: bool,
}

/// The predicate of a `cfg` attribute. `not(x)` is the opposite of `x`.
fn predicate(content: &Group) -> Option<Predicate> {
    if !attribute_is(content, "cfg") {
        return None;
    }
    let content = flatten(content.stream());
    let mut name = flatten(group_of(content.get(1), Delimiter::Parenthesis)?.stream());
    let mut negated = false;
    while let [not, TokenTree::Group(inner)] = name.as_slice()
        && is_ident(Some(not), "not")
    {
        negated = !negated;
        name = flatten(inner.stream());
    }
    Some(Predicate {
        name: name.into_iter().collect::<TokenStream>().to_string(),
        negated,
    })
}

/// The fields of a struct, or the variants of an enum and their fields.
fn has_elements(group: &Group) -> bool {
    matches!(group.delimiter(), Delimiter::Brace | Delimiter::Parenthesis)
}

fn collect(tokens: &[TokenTree], predicates: &mut BTreeSet<String>) -> Result<(), String> {
    for token in tokens {
        let TokenTree::Group(group) = token else {
            continue;
        };
        if !has_elements(group) {
            continue;
        }
        let content = flatten(group.stream());
        for element in split_commas(&content) {
            let head = attributes_len(element);
            for at in (0..head).step_by(2) {
                let Some(content) = attribute_at(element, at) else {
                    continue;
                };
                if let Some(predicate) = predicate(content) {
                    predicates.insert(predicate.name);
                }
                if attribute_is(content, "cfg_attr") && content.to_string().contains("graphql") {
                    return Err("has a `graphql` attribute in `cfg_attr`".to_owned());
                }
            }
            collect(element.get(head..).unwrap_or_default(), predicates)?;
        }
    }
    Ok(())
}

fn strip(group: &Group, enabled: &impl Fn(&Predicate) -> bool) -> Group {
    if !has_elements(group) {
        return group.clone();
    }
    let content = flatten(group.stream());
    let elements = split_commas(&content);
    let mut out: Vec<TokenTree> = Vec::new();
    let mut end = 0;
    for element in elements {
        end += element.len();
        // `split_commas` leaves out the comma that ends an element.
        let comma = content.get(end).cloned();
        end += 1;
        let head = attributes_len(element);
        let mut keep = true;
        let mut tokens = Vec::new();
        for at in (0..head).step_by(2) {
            match attribute_at(element, at).and_then(predicate) {
                Some(predicate) => keep &= enabled(&predicate),
                None => tokens.extend(element.get(at..at + 2).unwrap_or_default().iter().cloned()),
            }
        }
        if !keep {
            continue;
        }
        tokens.extend(
            element
                .get(head..)
                .unwrap_or_default()
                .iter()
                .map(|token| match token {
                    TokenTree::Group(group) => TokenTree::Group(strip(group, enabled)),
                    token => token.clone(),
                }),
        );
        out.extend(tokens);
        if comma.is_some() {
            out.push(TokenTree::Punct(Punct::new(',', Spacing::Alone)));
        }
    }
    let mut new = Group::new(group.delimiter(), out.into_iter().collect());
    new.set_span(group.span());
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(item: &str) -> Vec<String> {
        let expected = |item: &str| item.parse::<TokenStream>().unwrap().to_string();
        variants(&expected(item).parse().unwrap())
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn text(item: &str) -> String {
        item.parse::<TokenStream>().unwrap().to_string()
    }

    #[test]
    fn an_item_without_cfg_has_one_form() {
        let item = "#[graphql(name = \"a\")] struct A<T: B<C, D>> { a: (i32, T), #[graphql(skip)] b: [i32; 2] }";
        assert_eq!(of(item), [text(item)]);
    }

    #[test]
    fn each_predicate_is_on_or_off() {
        assert_eq!(
            of("struct A { a: i32, #[cfg(x)] b: i32, #[cfg(not(x))] c: i32 }"),
            [
                text("struct A { a: i32, b: i32, }"),
                text("struct A { a: i32, c: i32 }")
            ]
        );
        assert_eq!(
            of("enum A { #[cfg(x)] B { #[cfg(y)] a: i32 }, C }"),
            [
                text("enum A { B { a: i32 }, C }"),
                text("enum A { C }"),
                text("enum A { B { }, C }"),
                text("enum A { C }"),
            ]
        );
    }

    #[test]
    fn too_many_forms_are_refused() {
        let fields: String = (0..=MAX_PREDICATES)
            .map(|at| format!("#[cfg(p{at})] f{at}: i32,"))
            .collect();
        let item = format!("struct A {{ {fields} }}").parse().unwrap();
        assert!(variants(&item).is_err());
    }
}
