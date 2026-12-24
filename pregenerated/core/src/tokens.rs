//! Reading Rust tokens without a parser.

use proc_macro2::{Delimiter, Group, Spacing, TokenStream, TokenTree};

/// The tokens of a stream with the invisible groups that `macro_rules!` puts
/// around its fragments removed.
pub fn flatten(stream: TokenStream) -> Vec<TokenTree> {
    fn push(stream: TokenStream, out: &mut Vec<TokenTree>) {
        for token in stream {
            match token {
                TokenTree::Group(group) if group.delimiter() == Delimiter::None => {
                    push(group.stream(), out)
                }
                token => out.push(token),
            }
        }
    }
    let mut out = Vec::new();
    push(stream, &mut out);
    out
}

pub fn is_punct(token: Option<&TokenTree>, ch: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == ch)
}

pub fn is_ident(token: Option<&TokenTree>, name: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(ident)) if ident == name)
}

pub fn group_of(token: Option<&TokenTree>, delimiter: Delimiter) -> Option<&Group> {
    match token {
        Some(TokenTree::Group(group)) if group.delimiter() == delimiter => Some(group),
        _ => None,
    }
}

/// The content of the outer attribute that starts at `at`.
pub fn attribute_at(tokens: &[TokenTree], at: usize) -> Option<&Group> {
    is_punct(tokens.get(at), '#')
        .then(|| group_of(tokens.get(at + 1), Delimiter::Bracket))
        .flatten()
}

/// The number of tokens the leading outer attributes take.
pub fn attributes_len(tokens: &[TokenTree]) -> usize {
    let mut len = 0;
    while attribute_at(tokens, len).is_some() {
        len += 2;
    }
    len
}

/// Whether the content of an attribute is exactly for `name`: `name`,
/// `name(..)` or `name = ..`.
pub fn attribute_is(content: &Group, name: &str) -> bool {
    let mut tokens = content.stream().into_iter();
    is_ident(tokens.next().as_ref(), name) && !is_punct(tokens.next().as_ref(), ':')
}

/// Tracks whether a token is inside `<..>`, which is not a group.
#[derive(Default)]
pub struct AngleDepth {
    depth: usize,
    arrow: bool,
}

impl AngleDepth {
    /// Takes the next token and returns the depth it leaves.
    pub fn next(&mut self, token: &TokenTree) -> usize {
        if let TokenTree::Punct(punct) = token {
            match punct.as_char() {
                '<' => self.depth += 1,
                // The `>` of `->` and `=>` closes nothing.
                '>' if !self.arrow => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
            self.arrow = matches!(punct.as_char(), '-' | '=') && punct.spacing() == Spacing::Joint;
        } else {
            self.arrow = false;
        }
        self.depth
    }
}

/// Splits at the commas that are not inside `<..>`. A trailing comma does not
/// make another part.
pub fn split_commas(tokens: &[TokenTree]) -> Vec<&[TokenTree]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut angle = AngleDepth::default();
    for (at, token) in tokens.iter().enumerate() {
        if angle.next(token) == 0 && is_punct(Some(token), ',') {
            parts.push(tokens.get(start..at).unwrap_or_default());
            start = at + 1;
        }
    }
    if let Some(last) = tokens.get(start..)
        && !last.is_empty()
    {
        parts.push(last);
    }
    parts
}

/// The number of tokens up to the end of an item, its attributes included: the
/// first `;` or `{..}` that is not inside `<..>`.
pub fn item_len(tokens: &[TokenTree]) -> usize {
    let mut angle = AngleDepth::default();
    for (at, token) in tokens.iter().enumerate() {
        if angle.next(token) == 0
            && (is_punct(Some(token), ';') || group_of(Some(token), Delimiter::Brace).is_some())
        {
            return at + 1;
        }
    }
    tokens.len()
}

/// Where the parameters are in the head of a function.
pub fn params_at(head: &[TokenTree]) -> Option<usize> {
    let mut angle = AngleDepth::default();
    let mut named = false;
    head.iter().position(|token| {
        named |= is_ident(Some(token), "fn");
        angle.next(token) == 0 && named && group_of(Some(token), Delimiter::Parenthesis).is_some()
    })
}

/// One item of an `impl` block.
pub struct Member<'a> {
    pub attributes: &'a [TokenTree],
    /// What follows the attributes, up to the body of a function.
    pub head: &'a [TokenTree],
    /// The body of a function.
    pub body: Option<&'a Group>,
}

/// The items in the braces of an `impl` block.
pub fn members(tokens: &[TokenTree]) -> Vec<Member<'_>> {
    let mut members = Vec::new();
    let mut rest = tokens;
    while !rest.is_empty() {
        let (attributes, item) = rest.split_at(attributes_len(rest));
        let end = item
            .iter()
            .position(|token| {
                is_punct(Some(token), ';') || group_of(Some(token), Delimiter::Brace).is_some()
            })
            .map_or(item.len(), |at| at + 1);
        let start = item.get(..end).unwrap_or(item);
        let is_fn = start.windows(2).any(|pair| {
            is_ident(pair.first(), "fn") && matches!(pair.get(1), Some(TokenTree::Ident(_)))
        });
        // The value of a constant may have braces of its own, and a macro call
        // with braces has no `;`.
        let is_macro = start.iter().any(|token| is_punct(Some(token), '!'));
        let len = if is_fn {
            item_len(item)
        } else if is_macro {
            end
        } else {
            item.iter()
                .position(|token| is_punct(Some(token), ';'))
                .map_or(item.len(), |at| at + 1)
        };
        let (item, next) = item.split_at(len);
        let (head, body) = match item.split_last() {
            Some((last, head)) if is_fn => match group_of(Some(last), Delimiter::Brace) {
                Some(body) => (head, Some(body)),
                None => (item, None),
            },
            _ => (item, None),
        };
        members.push(Member {
            attributes,
            head,
            body,
        });
        rest = next;
    }
    members
}
