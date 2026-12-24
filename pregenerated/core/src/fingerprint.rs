use proc_macro2::{Delimiter, TokenStream, TokenTree};

use crate::{
    MacroKind, MacroStyle,
    tokens::{attribute_at, attribute_is, flatten, members},
};

/// Identifies one use of a macro by everything its output depends on.
///
/// It is the same for the tokens the compiler hands to a macro and for the
/// tokens of the source file: spacing, invisible groups and the way a doc
/// comment is written do not count. Neither do attributes the macro does not
/// read, nor the bodies of the methods of an `impl` block, so editing a
/// resolver's body leaves its generated output valid.
pub fn fingerprint(kind: MacroKind, args: TokenStream, item: TokenStream) -> String {
    let mut hasher = Hasher::new();
    hasher.text(b'k', kind.name());
    hash_tokens(&mut hasher, &flatten(args), Attributes::All);
    hasher.tag(b'|');
    let item = flatten(item);
    match kind.style() {
        MacroStyle::Derive => hash_tokens(&mut hasher, &item, Attributes::Read),
        MacroStyle::Function => hash_tokens(&mut hasher, &item, Attributes::All),
        MacroStyle::Impl => match item.split_last() {
            Some((TokenTree::Group(body), head)) if body.delimiter() == Delimiter::Brace => {
                hash_tokens(&mut hasher, head, Attributes::Read);
                hasher.tag(b'{');
                let body = flatten(body.stream());
                for member in members(&body) {
                    hash_tokens(&mut hasher, member.attributes, Attributes::All);
                    hash_tokens(&mut hasher, member.head, Attributes::All);
                    hasher.tag(if member.body.is_some() { b'f' } else { b'm' });
                }
                hasher.tag(b'}');
            }
            _ => hash_tokens(&mut hasher, &item, Attributes::All),
        },
    }
    format!("{:032x}", hasher.0)
}

#[derive(Clone, Copy, PartialEq)]
enum Attributes {
    All,
    /// Only `graphql` and `doc`, which are all a macro reads.
    Read,
}

fn hash_tokens(hasher: &mut Hasher, tokens: &[TokenTree], attributes: Attributes) {
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        if let Some(content) = attribute_at(tokens, at) {
            let is_doc = attribute_is(content, "doc");
            if attributes == Attributes::Read && !is_doc && !attribute_is(content, "graphql") {
                at += 2;
                continue;
            }
            if is_doc {
                hash_doc(hasher, &flatten(content.stream()));
                at += 2;
                continue;
            }
        }
        match token {
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => (b'(', b')'),
                    Delimiter::Brace => (b'{', b'}'),
                    Delimiter::Bracket => (b'[', b']'),
                    Delimiter::None => (b'<', b'>'),
                };
                hasher.tag(open);
                hash_tokens(hasher, &flatten(group.stream()), attributes);
                hasher.tag(close);
            }
            TokenTree::Ident(ident) => hasher.text(b'i', &ident.to_string()),
            TokenTree::Punct(punct) => {
                hasher.tag(b'p');
                hasher.text(b'p', punct.as_char().encode_utf8(&mut [0; 4]));
            }
            TokenTree::Literal(literal) => hasher.text(b'l', &literal.to_string()),
        }
        at += 1;
    }
}

/// `/// text` reaches a macro as `#[doc = "text"]`, with the text escaped or
/// raw as the compiler likes.
fn hash_doc(hasher: &mut Hasher, content: &[TokenTree]) {
    hasher.tag(b'd');
    if let [_, _, TokenTree::Literal(literal)] = content
        && let Some(text) = string_value(&literal.to_string())
    {
        hasher.text(b's', &text);
    } else {
        hash_tokens(
            hasher,
            content.get(1..).unwrap_or_default(),
            Attributes::All,
        );
    }
}

/// The value of a string literal.
fn string_value(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('r') {
        let raw = raw.trim_start_matches('#');
        let raw = raw.trim_end_matches('#');
        return Some(raw.strip_prefix('"')?.strip_suffix('"')?.to_owned());
    }
    let text = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut value = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        match chars.next()? {
            'n' => value.push('\n'),
            'r' => value.push('\r'),
            't' => value.push('\t'),
            '0' => value.push('\0'),
            'x' => {
                let code: String = chars.by_ref().take(2).collect();
                value.push(char::from(u8::from_str_radix(&code, 16).ok()?));
            }
            'u' => {
                let code: String = chars
                    .by_ref()
                    .skip_while(|ch| *ch == '{')
                    .take_while(|ch| *ch != '}')
                    .filter(|ch| *ch != '_')
                    .collect();
                value.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
            }
            '\n' => {
                let rest = chars.as_str().trim_start();
                chars = rest.chars();
            }
            ch => value.push(ch),
        }
    }
    Some(value)
}

/// 128-bit FNV-1a. The fingerprints are committed, so the hash must never
/// change with the compiler or the platform.
struct Hasher(u128);

impl Hasher {
    fn new() -> Self {
        Hasher(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d)
    }

    fn tag(&mut self, byte: u8) {
        self.0 =
            (self.0 ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }

    fn text(&mut self, tag: u8, text: &str) {
        self.tag(tag);
        for byte in text.bytes() {
            self.tag(byte);
        }
        // Not a byte of UTF-8, so it ends the text.
        self.tag(0xff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(kind: MacroKind, args: &str, item: &str) -> String {
        fingerprint(kind, args.parse().unwrap(), item.parse().unwrap())
    }

    #[test]
    fn formatting_and_foreign_attributes_do_not_count() {
        let item = "/// A \"quoted\" name.\n#[graphql(name = \"A\")] struct A { #[graphql(skip)] a: Vec<i32>, }";
        let same = "#[derive(Clone)]\n#[doc = \" A \\\"quoted\\\" name.\"]\n#[serde(default)]\n#[graphql(name=\"A\")]\nstruct A\n{ #[graphql(skip)]\n #[serde(skip)] a : Vec < i32 > , }";
        assert_eq!(
            of(MacroKind::SimpleObject, "", item),
            of(MacroKind::SimpleObject, "", same)
        );
    }

    #[test]
    fn raw_doc_literals_are_the_same_text() {
        assert_eq!(
            of(MacroKind::Enum, "", "#[doc = r#\" a \"b\"\"#] enum A { B }"),
            of(MacroKind::Enum, "", "/// a \"b\"\nenum A { B }"),
        );
    }

    #[test]
    fn what_the_output_depends_on_counts() {
        let base = of(MacroKind::SimpleObject, "", "/// One.\nstruct A { a: i32 }");
        for other in [
            "/// Two.\nstruct A { a: i32 }",
            "/// One.\nstruct A { a: i64 }",
            "/// One.\nstruct A { #[graphql(skip)] a: i32 }",
            "/// One.\nstruct A { pub a: i32 }",
            "/// One.\nstruct A { a: i32, b: i32 }",
        ] {
            assert_ne!(base, of(MacroKind::SimpleObject, "", other), "{other}");
        }
        assert_ne!(
            base,
            of(MacroKind::InputObject, "", "/// One.\nstruct A { a: i32 }")
        );
    }

    #[test]
    fn only_the_signatures_of_methods_count() {
        let base = of(
            MacroKind::Object,
            "",
            "impl A { const C: [i32; 1] = { [1] }; async fn a(&self) -> Vec<i32> { vec![1] } async fn b(&self) -> i32 { 1 } }",
        );
        assert_eq!(
            base,
            of(
                MacroKind::Object,
                "",
                "impl A { const C: [i32; 1] = { [1] }; async fn a(&self) -> Vec<i32> { todo!() } async fn b(&self) -> i32 { let x = 2; x } }",
            )
        );
        for other in [
            "impl A { const C: [i32; 1] = { [1] }; async fn a(&self, b: i32) -> Vec<i32> { vec![1] } async fn b(&self) -> i32 { 1 } }",
            "impl A { const C: [i32; 1] = { [1] }; #[cfg(x)] async fn a(&self) -> Vec<i32> { vec![1] } async fn b(&self) -> i32 { 1 } }",
            "impl A { const C: [i32; 1] = { [1] }; async fn a(&self) -> Vec<i32> { vec![1] } }",
        ] {
            assert_ne!(base, of(MacroKind::Object, "", other), "{other}");
        }
        let item = "impl A { async fn b(&self) -> i32 { 1 } }";
        assert_ne!(
            of(MacroKind::Object, "", item),
            of(MacroKind::Object, "name = \"B\"", item)
        );
    }
}
