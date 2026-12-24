//! A hand-written parser for the executable documents clients really send.
//!
//! The grammar in `graphql.pest` stays what decides which documents are valid
//! and how errors read, but it is slow: it tries every alternative of every
//! rule character by character. This parser reads a document once, front to
//! back, and gives up (`None`) on an error and on anything unusual, such as
//! escaped or block strings. The caller then parses the document with the
//! grammar. What this parser does accept, it must read exactly like the
//! grammar.

use std::collections::{HashMap, hash_map};

use async_graphql_value::{Name, Number, Value};

use super::executable::MAX_RECURSION_DEPTH;
use crate::{
    pos::{Pos, Positioned},
    types::*,
};

/// How deep lists and objects nest before the grammar takes over.
const MAX_VALUE_DEPTH: usize = 32;

/// Parses an executable document, or gives up.
pub(super) fn parse_query(input: &str) -> Option<ExecutableDocument> {
    let mut cursor = Cursor {
        input,
        at: 0,
        pos_at: 0,
        pos: Pos { line: 1, column: 1 },
    };
    let mut single = None;
    let mut multiple = HashMap::new();
    let mut fragments = HashMap::new();

    cursor.skip_ignored();
    while cursor.peek().is_some() {
        let pos = cursor.pos();
        if cursor.peek() == Some(b'{') {
            let operation = OperationDefinition {
                ty: OperationType::Query,
                variable_definitions: Vec::new(),
                directives: Shared::default(),
                selection_set: cursor.selection_set(MAX_RECURSION_DEPTH)?,
            };
            if single.replace(Positioned::new(operation, pos)).is_some() {
                return None;
            }
            continue;
        }
        let ty = match cursor.word()? {
            "query" => OperationType::Query,
            "mutation" => OperationType::Mutation,
            "subscription" => OperationType::Subscription,
            "fragment" => {
                let (name, fragment) = cursor.fragment_definition()?;
                match fragments.entry(name) {
                    hash_map::Entry::Occupied(_) => return None,
                    hash_map::Entry::Vacant(entry) => {
                        entry.insert(Positioned::new(fragment, pos));
                    }
                }
                continue;
            }
            _ => return None,
        };
        let name = match cursor.peek()? {
            byte if is_name_start(byte) => Some(Name::new(cursor.word()?)),
            _ => None,
        };
        let operation = OperationDefinition {
            ty,
            variable_definitions: cursor.variable_definitions()?,
            directives: cursor.directives()?.into(),
            selection_set: cursor.selection_set(MAX_RECURSION_DEPTH)?,
        };
        let operation = Positioned::new(operation, pos);
        let duplicate = match name {
            Some(name) => multiple.insert(name, operation).is_some(),
            None => single.replace(operation).is_some(),
        };
        if duplicate {
            return None;
        }
    }

    let operations = match (single, multiple.is_empty()) {
        (Some(operation), true) => DocumentOperations::Single(operation),
        (None, false) => DocumentOperations::Multiple(multiple),
        _ => return None,
    };
    Some(ExecutableDocument {
        operations,
        fragments,
    })
}

fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_name_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Reads tokens front to back. Every method that reads a token also skips the
/// ignored characters after it, so the cursor always stands on a token.
struct Cursor<'a> {
    input: &'a str,
    /// The offset of the next token.
    at: usize,
    /// The offset `pos` is the position of.
    pos_at: usize,
    pos: Pos,
}

impl<'a> Cursor<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.input.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.at).copied()
    }

    /// The position of the next token, counted like
    /// [`PositionCalculator`](crate::pos::PositionCalculator) does.
    fn pos(&mut self) -> Pos {
        for byte in &self.bytes()[self.pos_at..self.at] {
            match byte {
                b'\r' => self.pos.column = 1,
                b'\n' => {
                    self.pos.line += 1;
                    self.pos.column = 1;
                }
                // The later bytes of a character count for nothing.
                0x80..=0xBF => {}
                _ => self.pos.column += 1,
            }
        }
        self.pos_at = self.at;
        self.pos
    }

    /// Skips white space, commas and comments.
    fn skip_ignored(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b',' | b'\t' | b'\n' | b'\r' => self.at += 1,
                b'#' => {
                    while !matches!(self.peek(), None | Some(b'\n' | b'\r')) {
                        self.at += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// Reads `byte` if it is next.
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
            self.skip_ignored();
        }
        found
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        self.eat(byte).then_some(())
    }

    /// Reads a name without what is ignored after it.
    fn bare_word(&mut self) -> Option<&'a str> {
        let start = self.at;
        if !is_name_start(self.peek()?) {
            return None;
        }
        while self.peek().is_some_and(is_name_continue) {
            self.at += 1;
        }
        Some(&self.input[start..self.at])
    }

    fn word(&mut self) -> Option<&'a str> {
        let word = self.bare_word()?;
        self.skip_ignored();
        Some(word)
    }

    fn name(&mut self) -> Option<Positioned<Name>> {
        let pos = self.pos();
        Some(Positioned::new(Name::new(self.word()?), pos))
    }

    /// Reads a `$name`.
    fn variable(&mut self) -> Option<Positioned<Name>> {
        if self.peek() != Some(b'$') {
            return None;
        }
        self.at += 1;
        self.name()
    }

    fn fragment_definition(&mut self) -> Option<(Name, FragmentDefinition)> {
        let name = self.word()?;
        // The grammar has its own ideas about a fragment named "on".
        if name == "on" {
            return None;
        }
        let pos = self.pos();
        if self.bare_word()? != "on" {
            return None;
        }
        let type_condition = self.type_condition(pos)?;
        let definition = FragmentDefinition {
            type_condition,
            directives: self.directives()?.into(),
            selection_set: self.selection_set(MAX_RECURSION_DEPTH)?,
        };
        Some((Name::new(name), definition))
    }

    /// Reads the type after an "on" at `pos`. The grammar wants white space
    /// there, and no comment.
    fn type_condition(&mut self, pos: Pos) -> Option<Positioned<TypeCondition>> {
        let start = self.at;
        while matches!(self.peek(), Some(b' ' | b',' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
        if self.at == start {
            return None;
        }
        Some(Positioned::new(TypeCondition { on: self.name()? }, pos))
    }

    fn variable_definitions(&mut self) -> Option<Vec<Positioned<VariableDefinition>>> {
        let mut definitions = Vec::new();
        if self.eat(b'(') {
            while !self.eat(b')') {
                let pos = self.pos();
                let name = self.variable()?;
                self.expect(b':')?;
                let definition = VariableDefinition {
                    name,
                    var_type: self.variable_type()?,
                    directives: self.directives()?.into(),
                    default_value: match self.eat(b'=') {
                        true => {
                            let pos = self.pos();
                            let value = self.value(MAX_VALUE_DEPTH)?.into_const()?;
                            Some(Positioned::new(value, pos))
                        }
                        false => None,
                    },
                };
                definitions.push(Positioned::new(definition, pos));
            }
        }
        Some(definitions)
    }

    fn variable_type(&mut self) -> Option<Positioned<Type>> {
        let pos = self.pos();
        let mut lists = 0;
        while self.peek() == Some(b'[') {
            self.at += 1;
            lists += 1;
        }
        if lists > MAX_VALUE_DEPTH {
            return None;
        }
        let mut base = BaseType::Named(Name::new(self.bare_word()?));
        loop {
            let nullable = self.peek() != Some(b'!');
            if !nullable {
                self.at += 1;
            }
            let ty = Type { base, nullable };
            if lists == 0 {
                self.skip_ignored();
                return Some(Positioned::new(ty, pos));
            }
            if self.peek() != Some(b']') {
                return None;
            }
            self.at += 1;
            lists -= 1;
            base = BaseType::List(Box::new(ty));
        }
    }

    fn directives(&mut self) -> Option<Vec<Positioned<Directive>>> {
        let mut directives = Vec::new();
        while self.peek() == Some(b'@') {
            let pos = self.pos();
            self.at += 1;
            let directive = Directive {
                name: self.name()?,
                arguments: self.arguments()?.into(),
            };
            directives.push(Positioned::new(directive, pos));
        }
        Some(directives)
    }

    fn arguments(&mut self) -> Option<Vec<(Positioned<Name>, Positioned<Value>)>> {
        let mut arguments = Vec::new();
        if self.eat(b'(') {
            loop {
                let name = self.name()?;
                self.expect(b':')?;
                let pos = self.pos();
                arguments.push((name, Positioned::new(self.value(MAX_VALUE_DEPTH)?, pos)));
                if self.eat(b')') {
                    break;
                }
            }
        }
        Some(arguments)
    }

    fn selection_set(&mut self, remaining_depth: usize) -> Option<Positioned<SelectionSet>> {
        let pos = self.pos();
        self.expect(b'{')?;
        let mut items = Vec::new();
        loop {
            items.push(self.selection(remaining_depth)?);
            if self.eat(b'}') {
                return Some(Positioned::new(SelectionSet::new(items), pos));
            }
        }
    }

    fn selection(&mut self, remaining_depth: usize) -> Option<Positioned<Selection>> {
        let pos = self.pos();
        if self.peek()? != b'.' {
            let field = self.field(remaining_depth)?;
            return Some(Positioned::new(
                Selection::Field(Positioned::new(field, pos)),
                pos,
            ));
        }
        if !self.input[self.at..].starts_with("...") {
            return None;
        }
        self.at += 3;
        self.skip_ignored();

        let mut type_condition = None;
        if is_name_start(self.peek()?) {
            let name_pos = self.pos();
            let name = self.bare_word()?;
            if name != "on" {
                self.skip_ignored();
                let spread = FragmentSpread {
                    fragment_name: Positioned::new(Name::new(name), name_pos),
                    directives: self.directives()?.into(),
                };
                return Some(Positioned::new(
                    Selection::FragmentSpread(Positioned::new(spread, pos)),
                    pos,
                ));
            }
            type_condition = Some(self.type_condition(name_pos)?);
        }
        let fragment = InlineFragment {
            type_condition,
            directives: self.directives()?.into(),
            selection_set: self.selection_set(remaining_depth.checked_sub(1)?)?,
        };
        Some(Positioned::new(
            Selection::InlineFragment(Positioned::new(fragment, pos)),
            pos,
        ))
    }

    fn field(&mut self, remaining_depth: usize) -> Option<Field> {
        let mut name = self.name()?;
        let mut alias = None;
        if self.eat(b':') {
            alias = Some(std::mem::replace(&mut name, self.name()?));
        }
        Some(Field {
            alias,
            name,
            arguments: self.arguments()?.into(),
            directives: self.directives()?.into(),
            selection_set: match self.peek() {
                Some(b'{') => self.selection_set(remaining_depth.checked_sub(1)?)?,
                _ => Default::default(),
            },
        })
    }

    fn value(&mut self, remaining_depth: usize) -> Option<Value> {
        Some(match self.peek()? {
            b'$' => Value::Variable(self.variable()?.node),
            b'"' => Value::String(self.string()?.to_string()),
            b'-' | b'0'..=b'9' => Value::Number(self.number()?),
            b'[' => {
                let remaining_depth = remaining_depth.checked_sub(1)?;
                self.expect(b'[')?;
                let mut items = Vec::new();
                while !self.eat(b']') {
                    items.push(self.value(remaining_depth)?);
                }
                Value::List(items)
            }
            b'{' => {
                let remaining_depth = remaining_depth.checked_sub(1)?;
                self.expect(b'{')?;
                let mut fields = Vec::new();
                while !self.eat(b'}') {
                    let name = Name::new(self.word()?);
                    self.expect(b':')?;
                    fields.push((name, self.value(remaining_depth)?));
                }
                Value::Object(fields.into_iter().collect())
            }
            _ => match self.word()? {
                "true" => Value::Boolean(true),
                "false" => Value::Boolean(false),
                "null" => Value::Null,
                // The grammar reads "nullable" as "null" and "able".
                word if ["true", "false", "null"]
                    .iter()
                    .any(|k| word.starts_with(k)) =>
                {
                    return None;
                }
                word => Value::Enum(Name::new(word)),
            },
        })
    }

    /// Reads a string on one line without escapes.
    fn string(&mut self) -> Option<&'a str> {
        let start = self.at + 1;
        let mut end = start;
        loop {
            match self.bytes().get(end)? {
                b'"' => break,
                b'\\' | b'\n' | b'\r' => return None,
                _ => end += 1,
            }
        }
        // A block string.
        if end == start && self.bytes().get(end + 1) == Some(&b'"') {
            return None;
        }
        self.at = end + 1;
        self.skip_ignored();
        Some(&self.input[start..end])
    }

    fn digits(&mut self) -> Option<usize> {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start).then_some(self.at - start)
    }

    fn number(&mut self) -> Option<Number> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        let zero = self.peek() == Some(b'0');
        if self.digits()? > 1 && zero {
            return None;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits()?;
        }
        if self
            .peek()
            .is_some_and(|byte| is_name_start(byte) || byte == b'.')
        {
            return None;
        }
        let number = self.input[start..self.at].parse().ok()?;
        self.skip_ignored();
        Some(number)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::executable::parse_query_with_grammar, *};

    /// A document with every position, which `==` leaves out.
    fn print(document: &ExecutableDocument) -> String {
        serde_json::to_value(document).unwrap().to_string()
    }

    /// Checks that a document this parser accepts reads like the grammar reads
    /// it, and returns whether it did accept it.
    fn check(input: &str) -> bool {
        let Some(fast) = parse_query(input) else {
            return false;
        };
        match parse_query_with_grammar(input) {
            Ok(slow) => assert_eq!(print(&fast), print(&slow), "{input}"),
            Err(err) => panic!("the grammar refuses {input:?}: {err}"),
        }
        true
    }

    fn executables() -> Vec<String> {
        fs::read_dir("tests/executables")
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect()
    }

    #[test]
    fn test_reads_like_the_grammar() {
        for input in [
            "{a}",
            "query{a}",
            " # a comment\r\n query A ($a:[Int!]!=[1,2] $b: E = X) @d(a:$a) { b:c(a:-0.5e-3) d }",
            "query A{a} mutation B{b} fragment C on D{e}",
            "{ ...on A{b} ... @include(if:true){c} ...onA ...{d} ... on\tB @x{e} }",
            "{ a(b:{c:[true,false,null,X,\"\u{e6} x\",\"\"],d:{}}) \u{0}}",
            "{ a(b:\"\u{1f600}\") c }",
            "query($v: [[Int]!]) { a(b: $v, c: 9223372036854775807, d: 1.0) }",
        ] {
            assert_eq!(check(input), !input.contains('\0'), "{input}");
        }
        for input in executables() {
            check(&input);
        }
        for depth in [63, 64] {
            assert!(check(&format!(
                "{}{{b}}{}",
                "{a".repeat(depth),
                "}".repeat(depth)
            )));
        }
    }

    #[test]
    fn test_gives_up() {
        for input in [
            "",
            "{}",
            "{a",
            "{a()}",
            "{a b}}",
            "queryA{a}",
            "{a} {b}",
            "{a} query B{b}",
            "query A{a} query A{a}",
            "fragment A on B{c}",
            "{a} fragment on on B{c}",
            "{a} fragment A on B{c} fragment A on B{c}",
            "{a(b:nullable)}",
            "{a(b:01)}",
            "{a(b:1x)}",
            "{a(b:1.)}",
            "{a(b:\"\\n\")}",
            "{a(b:\"\"\"c\"\"\")}",
            "query($a:[ Int ]){a}",
            "query($a:Int=$b){a}",
            "{... on#x\nB{c}}",
        ] {
            assert!(parse_query(input).is_none(), "{input}");
        }
        assert!(parse_query(&format!("{}{{b}}{}", "{a".repeat(65), "}".repeat(65))).is_none());
    }

    /// Changes documents in every place and checks each result against the
    /// grammar.
    #[test]
    fn test_reads_changed_documents_like_the_grammar() {
        const INSERTS: [&str; 22] = [
            "", " ", "\n", "\r", ",", "#", "\"", "\\", "{", "}", "(", ")", "[", "]", ":", "$", "@",
            "...", "on", "0", "null", "\u{feff}",
        ];
        let mut accepted = 0;
        for input in executables().iter().filter(|input| input.len() < 700) {
            let ends = input.char_indices().map(|(at, _)| at);
            for at in ends {
                let next = input[at..].chars().next().unwrap().len_utf8();
                for insert in INSERTS {
                    let (before, after) = input.split_at(at);
                    accepted += usize::from(check(&format!("{before}{insert}{after}")));
                    accepted += usize::from(check(&format!("{before}{insert}{}", &after[next..])));
                }
            }
        }
        assert!(accepted > 10_000, "{accepted}");
    }
}
