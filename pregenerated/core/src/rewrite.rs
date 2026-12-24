use proc_macro2::{Delimiter, Group, Ident, Punct, Spacing, Span, TokenStream, TokenTree};

use crate::{
    MacroKind, MacroStyle,
    tokens::{
        AngleDepth, attribute_at, attribute_is, attributes_len, flatten, group_of, is_ident,
        is_punct, members, params_at, split_commas,
    },
};

/// The item as the macro leaves it, or nothing if the macro's output replaces
/// it.
///
/// An `impl` block keeps every token of the user's, spans included. Only the
/// `graphql` attributes go, the context parameter a resolver left out is added,
/// and a subscription's plain stream is wrapped in a `Result`.
pub fn rewrite_item(kind: MacroKind, crate_path: &TokenStream, item: TokenStream) -> TokenStream {
    match kind.style() {
        MacroStyle::Derive | MacroStyle::Function => return TokenStream::new(),
        MacroStyle::Impl if kind == MacroKind::Scalar => return item,
        MacroStyle::Impl => {}
    }

    let mut tokens: Vec<TokenTree> = item.into_iter().collect();
    let Some(TokenTree::Group(body)) = tokens.last() else {
        return tokens.into_iter().collect();
    };
    let mut out = Vec::new();
    for member in members(&body.stream().into_iter().collect::<Vec<_>>()) {
        let Some(body) = member.body else {
            out.extend(member.attributes.iter().cloned());
            out.extend(member.head.iter().cloned());
            continue;
        };
        out.extend(without_graphql(member.attributes));
        if is_skipped(member.attributes) {
            out.extend(member.head.iter().cloned());
            out.push(TokenTree::Group(body.clone()));
            continue;
        }
        let mut head = with_context(member.head, crate_path);
        let mut body = body.clone();
        if kind == MacroKind::Subscription
            && let Some(wrapped) = with_result(&head, crate_path)
        {
            head = wrapped;
            body = result_body(&body);
        }
        out.extend(head);
        out.push(TokenTree::Group(body));
    }
    let new_body = regroup(body, out.into_iter().collect());
    tokens.pop();
    tokens.push(TokenTree::Group(new_body));
    tokens.into_iter().collect()
}

fn regroup(group: &Group, stream: TokenStream) -> Group {
    let mut new = Group::new(group.delimiter(), stream);
    new.set_span(group.span());
    new
}

/// Removes the first `graphql` attribute.
fn without_graphql(tokens: &[TokenTree]) -> Vec<TokenTree> {
    let end = attributes_len(tokens);
    let found = (0..end).step_by(2).find(|at| {
        attribute_at(tokens, *at).is_some_and(|content| attribute_is(content, "graphql"))
    });
    match found {
        Some(at) => tokens
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != at && *index != at + 1)
            .map(|(_, token)| token.clone())
            .collect(),
        None => tokens.to_vec(),
    }
}

fn is_skipped(attributes: &[TokenTree]) -> bool {
    (0..attributes.len()).step_by(2).any(|at| {
        attribute_at(attributes, at)
            .filter(|content| attribute_is(content, "graphql"))
            .and_then(|content| {
                let content = flatten(content.stream());
                let options = flatten(group_of(content.get(1), Delimiter::Parenthesis)?.stream());
                Some(split_commas(&options).iter().any(|option| {
                    is_ident(option.first(), "skip") && !is_ident(option.get(2), "false")
                }))
            })
            .unwrap_or_default()
    })
}

fn call_site(name: &str) -> TokenTree {
    TokenTree::Ident(Ident::new(name, Span::call_site()))
}

fn punct(ch: char, spacing: Spacing) -> TokenTree {
    TokenTree::Punct(Punct::new(ch, spacing))
}

/// Adds the context parameter if there is none, and removes the attributes of
/// the arguments.
fn with_context(head: &[TokenTree], crate_path: &TokenStream) -> Vec<TokenTree> {
    let Some(at) = params_at(head) else {
        return head.to_vec();
    };
    let Some(TokenTree::Group(group)) = head.get(at) else {
        return head.to_vec();
    };

    let params: Vec<TokenTree> = group.stream().into_iter().collect();
    let trailing = is_punct(params.last(), ',');
    let mut new_params = Vec::new();
    let mut has_context = false;
    for (index, param) in split_commas(&params).into_iter().enumerate() {
        if index == 0 {
            new_params.push(param.to_vec());
            continue;
        }
        let ty = argument_type(param);
        if is_punct(ty.first(), '&') {
            has_context |= index == 1 && last_segment(&ty).is_some_and(|name| name == "Context");
            new_params.push(param.to_vec());
        } else {
            new_params.push(without_graphql(param));
        }
    }
    let count = new_params.len();
    if !has_context {
        let mut context = vec![
            call_site("_"),
            punct(':', Spacing::Alone),
            punct('&', Spacing::Alone),
        ];
        context.extend(crate_path.clone());
        context.extend([
            punct(':', Spacing::Joint),
            punct(':', Spacing::Alone),
            call_site("Context"),
            punct('<', Spacing::Alone),
            punct('\'', Spacing::Joint),
            call_site("_"),
            punct('>', Spacing::Alone),
        ]);
        new_params.insert(count.min(1), context);
    }

    let mut stream: Vec<TokenTree> = Vec::new();
    let last = new_params.len().saturating_sub(1);
    // A comma after the only parameter becomes the one before the new one.
    let trailing = trailing && (has_context || count > 1);
    for (index, param) in new_params.into_iter().enumerate() {
        stream.extend(param);
        if index < last || trailing {
            stream.push(punct(',', Spacing::Alone));
        }
    }

    let mut out = head.to_vec();
    if let Some(slot) = out.get_mut(at) {
        *slot = TokenTree::Group(regroup(group, stream.into_iter().collect()));
    }
    out
}

/// The type of a `pattern: Type` parameter.
fn argument_type(param: &[TokenTree]) -> Vec<TokenTree> {
    let rest = param.get(attributes_len(param)..).unwrap_or_default();
    let colon = rest.iter().position(|token| is_punct(Some(token), ':'));
    colon
        .and_then(|at| rest.get(at + 1..))
        .map(|ty| flatten(ty.iter().cloned().collect()))
        .unwrap_or_default()
}

/// The last segment of the path a type is, after any `&'a mut`.
fn last_segment(ty: &[TokenTree]) -> Option<String> {
    let mut name = None;
    let mut angle = AngleDepth::default();
    let mut lifetime = false;
    for token in ty {
        let depth = angle.next(token);
        match token {
            TokenTree::Ident(_) if lifetime => lifetime = false,
            TokenTree::Ident(ident) if depth == 0 && *ident != "mut" => {
                name = Some(ident.to_string())
            }
            TokenTree::Punct(punct) if punct.as_char() == '\'' => lifetime = true,
            TokenTree::Group(_) if depth == 0 => return None,
            _ => {}
        }
    }
    name
}

/// The head of a subscription method that returns a plain stream, with the
/// stream in a `Result`. `None` if it returns a `Result` already.
fn with_result(head: &[TokenTree], crate_path: &TokenStream) -> Option<Vec<TokenTree>> {
    let arrow = params_at(head)? + 1;
    if !is_punct(head.get(arrow), '-') {
        return None;
    }
    let ty_start = arrow + 2;
    let mut angle = AngleDepth::default();
    let end = head
        .iter()
        .enumerate()
        .skip(ty_start)
        .find(|(_, token)| angle.next(token) == 0 && is_ident(Some(token), "where"))
        .map_or(head.len(), |(at, _)| at);
    let ty = head.get(ty_start..end)?;
    let flat = flatten(ty.iter().cloned().collect());
    let is_path = matches!(flat.first(), Some(TokenTree::Ident(ident))
            if !["impl", "dyn", "fn"].iter().any(|name| ident == name))
        || is_punct(flat.first(), ':');
    if is_path
        && matches!(
            last_segment(&flat).as_deref(),
            Some("Result" | "FieldResult")
        )
    {
        return None;
    }

    let mut out = head.get(..ty_start)?.to_vec();
    out.extend(crate_path.clone());
    out.extend([
        punct(':', Spacing::Joint),
        punct(':', Spacing::Alone),
        call_site("Result"),
        punct('<', Spacing::Alone),
    ]);
    out.extend(ty.iter().cloned());
    out.push(punct('>', Spacing::Alone));
    out.extend(head.get(end..)?.iter().cloned());
    Some(out)
}

/// `{ { let value = (move || { async move BODY })().await; Ok(value) } }`
fn result_body(body: &Group) -> Group {
    let braces = |tokens: Vec<TokenTree>| {
        TokenTree::Group(Group::new(Delimiter::Brace, tokens.into_iter().collect()))
    };
    let parens = |tokens: Vec<TokenTree>| {
        TokenTree::Group(Group::new(
            Delimiter::Parenthesis,
            tokens.into_iter().collect(),
        ))
    };
    let mut inner = vec![
        call_site("let"),
        call_site("value"),
        punct('=', Spacing::Alone),
        parens(vec![
            call_site("move"),
            punct('|', Spacing::Joint),
            punct('|', Spacing::Alone),
            braces(vec![
                call_site("async"),
                call_site("move"),
                TokenTree::Group(body.clone()),
            ]),
        ]),
        parens(Vec::new()),
        punct('.', Spacing::Alone),
        call_site("await"),
        punct(';', Spacing::Alone),
    ];
    for name in ["std", "result", "Result", "Ok"] {
        inner.extend([
            punct(':', Spacing::Joint),
            punct(':', Spacing::Alone),
            call_site(name),
        ]);
    }
    inner.push(parens(vec![call_site("value")]));
    Group::new(
        Delimiter::Brace,
        [braces(inner)].into_iter().collect::<TokenStream>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `macro_rules!` puts an invisible group around a type it was given.
    #[test]
    fn a_context_in_an_invisible_group_is_found() {
        let ty: TokenStream = "&Context<'_>".parse().unwrap();
        let mut params: TokenStream = "&self, ctx:".parse().unwrap();
        params.extend([TokenTree::Group(Group::new(Delimiter::None, ty))]);
        let mut method: TokenStream = "async fn a".parse().unwrap();
        method.extend([TokenTree::Group(Group::new(Delimiter::Parenthesis, params))]);
        method.extend("-> i32 { 1 }".parse::<TokenStream>().unwrap());
        let mut item: TokenStream = "impl Query".parse().unwrap();
        item.extend([TokenTree::Group(Group::new(Delimiter::Brace, method))]);

        let before = item.to_string();
        let after = rewrite_item(MacroKind::Object, &"crate".parse().unwrap(), item);
        assert_eq!(after.to_string(), before);
    }
}
