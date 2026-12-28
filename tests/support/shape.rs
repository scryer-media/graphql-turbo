// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The shape of the large schemas that are measured: which types there are and what is in
//! them, as data. `cargo xtask compile-bench` writes them as Rust, and the bench
//! `instructions` makes a dynamic schema of them.
//!
//! The numbers are those of the schema of a large application, 1,602 types: how many
//! types of each kind, how many fields and arguments they have, of what types, how long
//! their descriptions are, how often and how deep types refer to each other. A schema of
//! any other size has the same mix. The names and texts say nothing: they are made of
//! [`WORDS`].
//!
//! Nothing here is random. Each choice goes by a sequence of its own, see [`Mix`], so one
//! size is always the same schema.

/// A size with the types and the fields of a large application.
pub const LARGE: usize = 1_600;

/// The types that are made, and the fields of the roots.
pub struct Shape {
    pub objects: Vec<Object>,
    /// The objects that are the members of each union.
    pub unions: Vec<(Named, Vec<usize>)>,
    pub inputs: Vec<InputObject>,
    pub enums: Vec<Enum>,
    pub queries: Vec<Field>,
    pub mutations: Vec<Field>,
    pub subscriptions: Vec<Field>,
}

/// The name and the description of anything.
#[derive(Default)]
pub struct Named {
    /// Its words, in lower case.
    pub words: Vec<&'static str>,
    pub description: Option<String>,
    pub deprecation: Option<String>,
}

pub struct Object {
    pub named: Named,
    pub fields: Vec<Field>,
}

pub struct Field {
    pub named: Named,
    pub ty: Type,
    pub arguments: Vec<Input>,
}

/// An argument or an input field.
pub struct Input {
    pub named: Named,
    pub ty: Type,
    pub default: Option<DefaultValue>,
}

pub struct InputObject {
    pub named: Named,
    pub one_of: bool,
    pub fields: Vec<Input>,
}

pub struct Enum {
    pub named: Named,
    pub values: Vec<Named>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Type {
    pub of: Of,
    pub wrap: Wrap,
}

/// A type without what is around it. The numbers are places in [`Shape`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Of {
    Scalar(Scalar),
    Enum(usize),
    Object(usize),
    Union(usize),
    Input(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Id,
    String,
    Int,
    Float,
    Boolean,
    Long,
    DateTime,
    Date,
    Json,
}

/// `T`, `T!`, `[T!]` and `[T!]!`. There are no other ones.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    Nullable,
    Required,
    List,
    RequiredList,
}

/// The default of an argument or an input field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DefaultValue {
    Empty,
    False,
    Text,
    Number,
    /// The first value of the enum.
    First,
}

/// The kinds of types that a field can refer to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Scalar,
    Enum,
    Object,
    Input,
}

impl Named {
    /// As a type or a value of a Rust enum has it.
    pub fn pascal(&self) -> String {
        let capital = |word: &&str| word[..1].to_uppercase() + &word[1..];
        self.words.iter().map(capital).collect()
    }

    pub fn snake(&self) -> String {
        self.words.join("_")
    }
}

/// Numbers that are spread evenly from the first one on: each is the one before and a
/// fixed step more, modulo 2^64. So a choice by weights comes out in their proportion
/// for any number of choices, without a period that others share.
struct Mix {
    at: u64,
    step: u64,
}

impl Mix {
    /// The sequence `number`, which has a step of its own.
    fn new(number: u64) -> Self {
        // The fractions of the multiples of the golden ratio, and of those numbers times
        // an odd one.
        let step = 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(2 * number * number + 1);
        Self {
            at: step.rotate_left(17),
            step,
        }
    }

    /// From 0 to 1.
    fn next(&mut self) -> f64 {
        self.at = self.at.wrapping_add(self.step);
        (self.at >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() * end as f64) as usize
    }

    /// One of [`WORDS`]. Two in a row have nothing to do with each other here.
    fn word(&mut self) -> &'static str {
        self.at = self.at.wrapping_add(self.step);
        let mixed = (self.at ^ (self.at >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        WORDS[(mixed >> 40) as usize % WORDS.len()]
    }

    /// Whether it is one of `count` in `all`.
    fn is(&mut self, count: usize, all: usize) -> bool {
        self.below(all) < count
    }

    fn pick<T: Copy>(&mut self, weights: &[(T, u32)]) -> T {
        let all: u32 = weights.iter().map(|(_, weight)| weight).sum();
        let mut at = (self.next() * f64::from(all)) as u32;
        for (value, weight) in weights {
            match at.checked_sub(*weight) {
                Some(rest) => at = rest,
                None => return *value,
            }
        }
        weights[0].0
    }

    /// A length, between the least, the median, that which nine in ten do not exceed, the
    /// same for 99 in a hundred, and the greatest.
    fn length(&mut self, [least, half, most, nearly, all]: [usize; 5]) -> usize {
        let u = self.next();
        let between = |from: f64, to: f64, low: usize, high: usize| {
            low + ((u - from) / (to - from) * (high - low) as f64) as usize
        };
        match u {
            ..0.5 => between(0.0, 0.5, least, half),
            ..0.9 => between(0.5, 0.9, half, most),
            ..0.99 => between(0.9, 0.99, most, nearly),
            // Few are near the greatest.
            _ => between(0.99, 1.0, nearly, nearly + (all - nearly) / 3),
        }
    }
}

/// Names and descriptions.
struct Texts {
    words: Mix,
    lengths: Mix,
    lines: Mix,
    types: usize,
    deprecated: Mix,
}

impl Texts {
    /// The name of a type, which no other one has.
    fn type_name(&mut self, last: &[&'static str]) -> Vec<&'static str> {
        let count = WORDS.len();
        let at = self.types;
        self.types += 1;
        // An odd factor, so each number below the square of the count comes once.
        let mixed = (at * 2_654_435_761) % (count * count);
        let (first, second) = (mixed / count, mixed % count);
        let third = (first + second + at / (count * count)) % count;
        let last = last[self.words.below(last.len())];
        vec![WORDS[first], WORDS[second], WORDS[third], last]
    }

    /// A name that is not among `taken`, of as many words as `weights` have it.
    fn name(&mut self, weights: &[(usize, u32)], taken: &mut Vec<Vec<&'static str>>) -> Named {
        let mut count = self.lengths.pick(weights);
        loop {
            let words: Vec<_> = (0..count).map(|_| self.words.word()).collect();
            if !taken.contains(&words) {
                taken.push(words.clone());
                return Named {
                    words,
                    ..Named::default()
                };
            }
            // There may be no other one of so few.
            count += usize::from(taken.len().is_multiple_of(8));
        }
    }

    /// A sentence of about that length, in lines of about 90 letters if one in `lines`
    /// has more than one.
    fn sentence(&mut self, lengths: [usize; 5], (lines, of): (usize, usize)) -> Option<String> {
        let length = self.lengths.length(lengths);
        let in_lines = self.lines.is(lines, of) || length > 300;
        let mut text = String::from("The");
        let mut line = 0;
        while text.len() + 4 < length {
            if in_lines && text.len() - line > 90.min(length / 2) {
                line = text.len();
                text.push('\n');
            } else {
                text.push(' ');
            }
            text.push_str(self.words.word());
        }
        text.push('.');
        Some(text)
    }

    fn deprecation(&mut self, count: usize, all: usize) -> Option<String> {
        self.deprecated
            .is(count, all)
            .then(|| self.sentence([20, 60, 110, 140, 150], (0, 1)))?
    }
}

/// Which type of a kind is referred to next. Each is once, and some are often.
struct Uses {
    /// Those that nothing refers to yet, the next one last.
    new: Vec<usize>,
    count: usize,
    often: Mix,
    /// One in so many can be referred to again, and those in front most.
    share: usize,
    power: i32,
}

impl Uses {
    fn new(count: usize, number: u64, share: usize, power: i32) -> Self {
        Self {
            new: (0..count).rev().collect(),
            count,
            often: Mix::new(number),
            share,
            power,
        }
    }

    /// The next one that `is_right`, or one that is there already.
    fn first(&mut self, is_right: impl Fn(usize) -> bool) -> Option<usize> {
        let at = self.new.iter().rposition(|it| is_right(*it))?;
        Some(self.new.remove(at))
    }

    fn again(&mut self) -> usize {
        let most = self.count.div_ceil(self.share);
        (self.often.next().powi(self.power) * most as f64) as usize
    }

    /// One for each of `places`, among which all of those that are new are spread.
    fn spread(&mut self, places: usize) -> Vec<usize> {
        let new = self.new.len();
        let is_new = |at: usize| (at + 1) * new / places > at * new / places;
        (0..places)
            .map(|at| match is_new(at).then(|| self.new.pop()).flatten() {
                Some(new) => new,
                None => self.again(),
            })
            .collect()
    }
}

/// How many fields an object has, by how many of them have an object: none, one, two or
/// three, four or five, and more.
const OBJECT_SIZES: [&[(usize, u32)]; 5] = [
    &[
        (1, 16),
        (2, 48),
        (3, 34),
        (4, 24),
        (5, 20),
        (6, 16),
        (7, 10),
        (8, 8),
        (10, 10),
        (12, 6),
        (15, 6),
        (20, 2),
        (40, 1),
    ],
    &[
        (1, 9),
        (2, 17),
        (3, 16),
        (4, 13),
        (5, 9),
        (6, 7),
        (7, 6),
        (8, 5),
        (10, 6),
        (13, 6),
        (17, 4),
        (26, 2),
    ],
    &[
        (3, 12),
        (4, 10),
        (5, 11),
        (6, 11),
        (7, 10),
        (8, 9),
        (10, 12),
        (12, 10),
        (17, 9),
        (24, 4),
        (32, 2),
    ],
    &[
        (6, 15),
        (9, 20),
        (12, 20),
        (16, 20),
        (22, 12),
        (30, 8),
        (42, 5),
    ],
    &[
        (12, 15),
        (15, 20),
        (20, 20),
        (28, 20),
        (36, 12),
        (50, 7),
        (60, 4),
        (95, 2),
    ],
];
/// How many fields of an object have an object.
const OBJECTS_IN: &[(usize, u32)] = &[
    (0, 481),
    (1, 187),
    (2, 73),
    (3, 31),
    (4, 18),
    (5, 7),
    (7, 10),
    (10, 6),
    (15, 4),
];
/// How many objects are inside each other in one that has any, itself included.
const DEPTHS: &[(usize, u32)] = &[
    (2, 47),
    (3, 22),
    (4, 15),
    (5, 4),
    (6, 3),
    (7, 3),
    (8, 2),
    (9, 4),
];
const INPUT_SIZES: &[(usize, u32)] = &[
    (1, 7),
    (2, 26),
    (3, 20),
    (4, 13),
    (5, 11),
    (6, 5),
    (7, 4),
    (8, 3),
    (10, 2),
    (12, 2),
    (15, 3),
    (19, 2),
    (25, 1),
    (30, 1),
];
const INPUT_DEPTHS: &[(usize, u32)] = &[(1, 73), (2, 19), (3, 5), (4, 2), (5, 1)];
const ENUM_SIZES: &[(usize, u32)] = &[
    (1, 20),
    (2, 250),
    (3, 220),
    (4, 130),
    (5, 100),
    (6, 60),
    (7, 50),
    (8, 40),
    (10, 60),
    (12, 15),
    (16, 20),
    (25, 13),
    (37, 13),
    (55, 7),
    (73, 2),
];

/// The arguments of a query, of a mutation and of a subscription.
const QUERY_ARGUMENTS: &[(usize, u32)] = &[
    (0, 370),
    (1, 390),
    (2, 90),
    (3, 60),
    (4, 40),
    (5, 20),
    (6, 15),
    (9, 10),
    (13, 5),
];
const MUTATION_ARGUMENTS: &[(usize, u32)] =
    &[(0, 60), (1, 770), (2, 110), (3, 40), (4, 10), (7, 10)];
const SUBSCRIPTION_ARGUMENTS: &[(usize, u32)] = &[(0, 18), (1, 4), (2, 1), (3, 1), (5, 1)];

type Kinds = &'static [((Kind, Wrap), u32)];

const FIELD_KINDS: Kinds = &[
    ((Kind::Scalar, Wrap::Required), 2399),
    ((Kind::Scalar, Wrap::Nullable), 1465),
    ((Kind::Scalar, Wrap::RequiredList), 253),
    ((Kind::Scalar, Wrap::List), 19),
    ((Kind::Enum, Wrap::Required), 369),
    ((Kind::Enum, Wrap::Nullable), 150),
    ((Kind::Enum, Wrap::RequiredList), 47),
];
/// Around the object of a field that has one.
const OBJECT_WRAPS: &[(Wrap, u32)] = &[
    (Wrap::RequiredList, 345),
    (Wrap::Nullable, 175),
    (Wrap::Required, 166),
    (Wrap::List, 3),
];
const QUERY_KINDS: Kinds = &[
    ((Kind::Object, Wrap::Required), 135),
    ((Kind::Object, Wrap::RequiredList), 116),
    ((Kind::Object, Wrap::Nullable), 39),
    ((Kind::Object, Wrap::List), 1),
    ((Kind::Scalar, Wrap::Required), 6),
    ((Kind::Scalar, Wrap::RequiredList), 3),
    ((Kind::Scalar, Wrap::Nullable), 2),
    ((Kind::Enum, Wrap::Required), 2),
];
const MUTATION_KINDS: Kinds = &[
    ((Kind::Object, Wrap::Required), 389),
    ((Kind::Object, Wrap::RequiredList), 16),
    ((Kind::Object, Wrap::Nullable), 1),
    ((Kind::Scalar, Wrap::Required), 43),
    ((Kind::Scalar, Wrap::RequiredList), 1),
];
const SUBSCRIPTION_KINDS: Kinds = &[
    ((Kind::Object, Wrap::Required), 14),
    ((Kind::Scalar, Wrap::Required), 8),
    ((Kind::Object, Wrap::RequiredList), 1),
    ((Kind::Enum, Wrap::RequiredList), 1),
    ((Kind::Scalar, Wrap::RequiredList), 1),
];
const QUERY_ARGUMENT_KINDS: Kinds = &[
    ((Kind::Scalar, Wrap::Required), 145),
    ((Kind::Scalar, Wrap::Nullable), 100),
    ((Kind::Input, Wrap::Required), 29),
    ((Kind::Enum, Wrap::Nullable), 26),
    ((Kind::Enum, Wrap::Required), 22),
    ((Kind::Scalar, Wrap::List), 21),
    ((Kind::Input, Wrap::Nullable), 14),
    ((Kind::Enum, Wrap::List), 13),
    ((Kind::Scalar, Wrap::RequiredList), 4),
    ((Kind::Input, Wrap::RequiredList), 3),
    ((Kind::Input, Wrap::List), 3),
];
const MUTATION_ARGUMENT_KINDS: Kinds = &[
    ((Kind::Input, Wrap::Required), 248),
    ((Kind::Scalar, Wrap::Required), 219),
    ((Kind::Scalar, Wrap::Nullable), 33),
    ((Kind::Input, Wrap::RequiredList), 9),
    ((Kind::Enum, Wrap::Required), 7),
    ((Kind::Scalar, Wrap::RequiredList), 7),
    ((Kind::Enum, Wrap::Nullable), 6),
    ((Kind::Input, Wrap::List), 3),
    ((Kind::Input, Wrap::Nullable), 3),
    ((Kind::Scalar, Wrap::List), 1),
];
const INPUT_FIELD_KINDS: Kinds = &[
    ((Kind::Scalar, Wrap::Nullable), 681),
    ((Kind::Scalar, Wrap::Required), 480),
    ((Kind::Scalar, Wrap::List), 93),
    ((Kind::Scalar, Wrap::RequiredList), 59),
    ((Kind::Enum, Wrap::Nullable), 97),
    ((Kind::Enum, Wrap::Required), 94),
    ((Kind::Enum, Wrap::List), 26),
    ((Kind::Enum, Wrap::RequiredList), 13),
];
const INPUT_WRAPS: &[(Wrap, u32)] = &[
    (Wrap::RequiredList, 42),
    (Wrap::Nullable, 40),
    (Wrap::List, 35),
    (Wrap::Required, 18),
];

type Scalars = &'static [(Scalar, u32)];

const FIELD_SCALARS: Scalars = &[
    (Scalar::String, 416),
    (Scalar::Int, 154),
    (Scalar::Boolean, 154),
    (Scalar::Id, 135),
    (Scalar::DateTime, 63),
    (Scalar::Long, 56),
    (Scalar::Float, 15),
    (Scalar::Json, 5),
    (Scalar::Date, 2),
];
const ROOT_SCALARS: Scalars = &[
    (Scalar::Boolean, 34),
    (Scalar::Id, 7),
    (Scalar::String, 6),
    (Scalar::Int, 5),
    (Scalar::Json, 2),
];
const ARGUMENT_SCALARS: Scalars = &[
    (Scalar::Id, 567),
    (Scalar::String, 199),
    (Scalar::Int, 153),
    (Scalar::Boolean, 55),
    (Scalar::Long, 17),
    (Scalar::Date, 5),
    (Scalar::Json, 4),
];
const INPUT_SCALARS: Scalars = &[
    (Scalar::String, 434),
    (Scalar::Id, 223),
    (Scalar::Boolean, 192),
    (Scalar::Int, 113),
    (Scalar::Float, 15),
    (Scalar::Json, 11),
    (Scalar::Long, 8),
    (Scalar::DateTime, 3),
];

/// The words of a name.
const FIELD_WORDS: &[(usize, u32)] = &[(1, 48), (2, 38), (3, 14)];
const ROOT_WORDS: &[(usize, u32)] = &[(2, 20), (3, 45), (4, 30), (5, 5)];
const ARGUMENT_WORDS: &[(usize, u32)] = &[(1, 90), (2, 10)];
const VALUE_WORDS: &[(usize, u32)] = &[(1, 40), (2, 40), (3, 20)];

/// What the choices are made with.
struct Making {
    texts: Texts,
    kinds: Mix,
    scalars: Mix,
    sizes: Mix,
    /// One for each of [`OBJECT_SIZES`].
    object_sizes: [Mix; 5],
    rare: Mix,
    defaults: Mix,
    objects: Uses,
    inputs: Uses,
    enums: Uses,
}

/// A schema of so many types, the scalars and the roots not counted.
pub fn shape(types: usize) -> Shape {
    let part = |count: usize| ((types * count + 797) / 1_595).max(1);
    let (unions, inputs, enums) = (part(2), part(344), part(431));
    let objects = types - unions - inputs - enums;
    let mut making = Making {
        texts: Texts {
            words: Mix::new(1),
            lengths: Mix::new(2),
            lines: Mix::new(3),
            types: 0,
            deprecated: Mix::new(4),
        },
        kinds: Mix::new(5),
        scalars: Mix::new(6),
        sizes: Mix::new(7),
        object_sizes: [12, 13, 14, 15, 16].map(Mix::new),
        rare: Mix::new(17),
        defaults: Mix::new(8),
        objects: Uses::new(objects, 9, 3, 2),
        inputs: Uses::new(inputs, 10, 5, 2),
        enums: Uses::new(enums, 11, 3, 3),
    };
    let making = &mut making;
    let objects = making.objects(objects);
    let inputs = making.input_objects(inputs);
    let unions: Vec<_> = (0..unions)
        .map(|at| {
            let words = making.texts.type_name(&["entry"]);
            let members = (0..5 + at % 2).map(|k| (at * 17 + k * 3) % objects.len());
            (making.describe(words, OBJECT_TEXT), members.collect())
        })
        .collect();
    let mut taken = Vec::new();
    let mut root = |making: &mut Making, count, arguments, kinds, of_arguments| -> Vec<Field> {
        (0..part(count))
            .map(|_| making.root_field(&mut taken, arguments, kinds, of_arguments))
            .collect()
    };
    let queries = root(
        making,
        304,
        QUERY_ARGUMENTS,
        QUERY_KINDS,
        QUERY_ARGUMENT_KINDS,
    );
    let mutations = root(
        making,
        450,
        MUTATION_ARGUMENTS,
        MUTATION_KINDS,
        MUTATION_ARGUMENT_KINDS,
    );
    let subscriptions = root(
        making,
        25,
        SUBSCRIPTION_ARGUMENTS,
        SUBSCRIPTION_KINDS,
        QUERY_ARGUMENT_KINDS,
    );
    let mut shape = Shape {
        objects,
        unions,
        inputs,
        enums: (0..enums).map(|_| making.enumeration()).collect(),
        queries,
        mutations,
        subscriptions,
    };
    making.refer(&mut shape);
    shape
}

/// The lengths of a description, and how many of them in how many have several lines.
type Lengths = ([usize; 5], (usize, usize));

const OBJECT_TEXT: Lengths = ([14, 60, 101, 312, 616], (5, 100));
const ENUM_TEXT: Lengths = ([10, 45, 70, 183, 412], (5, 100));
const FIELD_TEXT: Lengths = ([10, 49, 96, 215, 753], (12, 100));
const ROOT_TEXT: Lengths = ([20, 88, 262, 762, 1955], (32, 100));
const ARGUMENT_TEXT: Lengths = ([10, 48, 88, 189, 407], (0, 100));
const INPUT_TEXT: Lengths = ([10, 57, 122, 246, 553], (14, 100));
const VALUE_TEXT: Lengths = ([10, 39, 70, 138, 285], (2, 100));
/// A place that is filled when all of the types are there.
const LATER: usize = usize::MAX;

impl Making {
    fn describe(&mut self, words: Vec<&'static str>, (lengths, lines): Lengths) -> Named {
        Named {
            words,
            description: self.texts.sentence(lengths, lines),
            deprecation: None,
        }
    }

    fn ty(&mut self, kinds: Kinds, scalars: Scalars) -> Type {
        let (kind, wrap) = self.kinds.pick(kinds);
        let of = match kind {
            Kind::Scalar => Of::Scalar(self.scalars.pick(scalars)),
            Kind::Enum => Of::Enum(LATER),
            Kind::Object => Of::Object(LATER),
            Kind::Input => Of::Input(LATER),
        };
        Type { of, wrap }
    }

    /// The objects, and which of them are in each other: one has only those that are not
    /// as deep, but for one cycle.
    fn objects(&mut self, count: usize) -> Vec<Object> {
        // The first ones are one in the other, so that each depth is there.
        let spine = 9.min(count / 4);
        let (inside, depths): (Vec<_>, Vec<_>) = (0..count)
            .map(|at| match self.kinds.pick(OBJECTS_IN) {
                inside if at < spine => (inside.max(1), spine - at),
                0 => (0, 1),
                inside => (inside, self.sizes.pick(DEPTHS).min(spine)),
            })
            .unzip();
        (0..count)
            .map(|at| {
                let inside = if at + 1 == spine { 1 } else { inside[at] };
                let class = match inside {
                    0 | 1 => inside,
                    2 | 3 => 2,
                    4 | 5 => 3,
                    _ => 4,
                };
                let size = self.object_sizes[class].pick(OBJECT_SIZES[class]);
                let size = size.max(inside);
                let mut taken = Vec::new();
                let mut fields: Vec<_> = (0..size - inside)
                    .map(|_| {
                        let ty = self.ty(FIELD_KINDS, FIELD_SCALARS);
                        self.field(&mut taken, ty)
                    })
                    .collect();
                for k in 0..inside {
                    let depth = depths[at];
                    let is_below = |it: usize| match k {
                        0 => depths[it] + 1 == depth,
                        _ => depths[it] < depth,
                    };
                    let (object, wrap) = if at + 1 == spine {
                        // The end of the first ones has the first one again.
                        (0, Wrap::RequiredList)
                    } else {
                        let new = if k % 2 == 0 {
                            self.objects.first(is_below)
                        } else {
                            None
                        };
                        let object = new.or_else(|| {
                            let again = self.objects.again();
                            (again..count).chain(0..again).find(|it| is_below(*it))
                        });
                        (object.unwrap_or(count - 1), self.kinds.pick(OBJECT_WRAPS))
                    };
                    let of = Of::Object(object);
                    let field = self.field(&mut taken, Type { of, wrap });
                    // Not all of them last.
                    fields.insert((k * 5 + at) % (fields.len() + 1), field);
                }
                let words = self
                    .texts
                    .type_name(&["view", "details", "summary", "entry"]);
                Object {
                    named: self.describe(words, OBJECT_TEXT),
                    fields,
                }
            })
            .collect()
    }

    fn field(&mut self, taken: &mut Vec<Vec<&'static str>>, ty: Type) -> Field {
        let named = self.texts.name(FIELD_WORDS, taken);
        let mut named = self.describe(named.words, FIELD_TEXT);
        named.deprecation = self.texts.deprecation(12, 5_396);
        // They take what is converted, or how much of it.
        let arguments = if self.rare.is(8, 5_396) {
            let mut taken = Vec::new();
            let mut number = || Input {
                named: self.texts.name(ARGUMENT_WORDS, &mut taken),
                ty: Type {
                    of: Of::Scalar(Scalar::Int),
                    wrap: Wrap::Required,
                },
                default: Some(DefaultValue::Number),
            };
            vec![number(), number()]
        } else {
            Vec::new()
        };
        Field {
            named,
            ty,
            arguments,
        }
    }

    fn root_field(
        &mut self,
        taken: &mut Vec<Vec<&'static str>>,
        arguments: &[(usize, u32)],
        kinds: Kinds,
        of_arguments: Kinds,
    ) -> Field {
        let named = self.texts.name(ROOT_WORDS, taken);
        let mut named = self.describe(named.words, ROOT_TEXT);
        named.deprecation = self.texts.deprecation(10, 779);
        let mut taken = Vec::new();
        let count = self.sizes.pick(arguments);
        let arguments = (0..count).map(|_| {
            let ty = self.ty(of_arguments, ARGUMENT_SCALARS);
            self.input(&mut taken, (ARGUMENT_WORDS, ARGUMENT_TEXT), ty, 4)
        });
        Field {
            named,
            arguments: arguments.collect(),
            ty: self.ty(kinds, ROOT_SCALARS),
        }
    }

    /// An argument or an input field. `numbers` is how much more often a number has a
    /// default in one than in the other.
    fn input(
        &mut self,
        taken: &mut Vec<Vec<&'static str>>,
        (words, text): (&[(usize, u32)], Lengths),
        ty: Type,
        numbers: usize,
    ) -> Input {
        let named = self.texts.name(words, taken);
        let mut named = self.describe(named.words, text);
        let (default, percent) = match (ty.of, ty.wrap) {
            (_, Wrap::RequiredList) => (DefaultValue::Empty, 14),
            (Of::Scalar(Scalar::Boolean), Wrap::Required) => (DefaultValue::False, 11),
            (Of::Scalar(Scalar::String), Wrap::Required) => (DefaultValue::Text, 3),
            (Of::Scalar(Scalar::Int), Wrap::Required) => (DefaultValue::Number, 10 * numbers),
            (Of::Enum(_), Wrap::Required) => (DefaultValue::First, 5 * numbers),
            _ => (DefaultValue::Empty, 0),
        };
        let default = (percent > 0 && self.defaults.is(percent, 100)).then_some(default);
        if matches!(ty.wrap, Wrap::Nullable | Wrap::List) {
            named.deprecation = self.texts.deprecation(13, 1_000);
        }
        Input { named, ty, default }
    }

    fn input_objects(&mut self, count: usize) -> Vec<InputObject> {
        let spine = 5.min(count / 4);
        let depths: Vec<_> = (0..count)
            .map(|at| match self.sizes.pick(INPUT_DEPTHS) {
                _ if at < spine => spine - at,
                depth => depth.min(spine),
            })
            .collect();
        (0..count)
            .map(|at| {
                let inside = match depths[at] {
                    1 => 0,
                    _ => self.kinds.pick(&[(1, 65), (2, 25), (3, 10)]),
                };
                let size = self.sizes.pick(INPUT_SIZES).max(inside);
                // The last of the simple ones: 4 in 344.
                let one_of = (count - 1 - at).is_multiple_of(86) && inside == 0;
                let mut taken = Vec::new();
                let mut types: Vec<_> = (0..size - inside)
                    .map(|_| self.ty(INPUT_FIELD_KINDS, INPUT_SCALARS))
                    .collect();
                for k in 0..inside {
                    let depth = depths[at];
                    let is_below = |it: usize| match k {
                        0 => depths[it] + 1 == depth,
                        _ => depths[it] < depth,
                    };
                    let new = self.inputs.first(is_below);
                    let input = new.or_else(|| (0..count).rev().find(|it| is_below(*it)));
                    types.push(Type {
                        of: Of::Input(input.unwrap_or(count - 1)),
                        wrap: self.kinds.pick(INPUT_WRAPS),
                    });
                }
                let fields = types.into_iter().map(|mut ty| {
                    if one_of {
                        ty.wrap = Wrap::Nullable;
                    }
                    self.input(&mut taken, (FIELD_WORDS, INPUT_TEXT), ty, 1)
                });
                let fields = fields.collect();
                let words = self.texts.type_name(&["input", "filter", "change"]);
                InputObject {
                    named: self.describe(words, OBJECT_TEXT),
                    one_of,
                    fields,
                }
            })
            .collect()
    }

    fn enumeration(&mut self) -> Enum {
        let mut taken = Vec::new();
        let values = (0..self.sizes.pick(ENUM_SIZES)).map(|_| {
            let named = self.texts.name(VALUE_WORDS, &mut taken);
            self.describe(named.words, VALUE_TEXT)
        });
        let values = values.collect();
        let words = self.texts.type_name(&["kind", "state"]);
        Enum {
            named: self.describe(words, ENUM_TEXT),
            values,
        }
    }

    /// Fills the places that are left, so that each type is used.
    fn refer(&mut self, shape: &mut Shape) {
        let roots = [
            &mut shape.queries,
            &mut shape.mutations,
            &mut shape.subscriptions,
        ];
        let mut types = Vec::new();
        for field in roots.into_iter().flatten() {
            types.extend(field.arguments.iter_mut().map(|argument| &mut argument.ty));
            types.push(&mut field.ty);
        }
        let of_objects = shape
            .objects
            .iter_mut()
            .flat_map(|object| &mut object.fields);
        types.extend(of_objects.map(|field| &mut field.ty));
        let of_inputs = shape.inputs.iter_mut().flat_map(|input| &mut input.fields);
        types.extend(of_inputs.map(|field| &mut field.ty));

        let count = |of: Of| types.iter().filter(|ty| ty.of == of).count();
        let mut objects = self.objects.spread(count(Of::Object(LATER))).into_iter();
        let mut inputs = self.inputs.spread(count(Of::Input(LATER))).into_iter();
        let mut enums = self.enums.spread(count(Of::Enum(LATER))).into_iter();
        for ty in types {
            let (at, places) = match &mut ty.of {
                Of::Object(at) => (at, &mut objects),
                Of::Input(at) => (at, &mut inputs),
                Of::Enum(at) => (at, &mut enums),
                Of::Scalar(_) | Of::Union(_) => continue,
            };
            if *at == LATER {
                *at = places.next().unwrap_or(0);
            }
        }
        // A union is in one field, and that may be null.
        let step = shape.objects.len() / (shape.unions.len() + 1);
        for at in 0..shape.unions.len() {
            let mut objects = shape.objects.iter_mut().skip((at + 1) * step);
            let mut fields = objects.by_ref().flat_map(|object| &mut object.fields);
            if let Some(field) = fields.find(|field| matches!(field.ty.of, Of::Scalar(_))) {
                field.ty = Type {
                    of: Of::Union(at),
                    wrap: Wrap::Nullable,
                };
            }
        }
    }
}

/// What the names and descriptions are made of.
const WORDS: [&str; 64] = [
    "amber",
    "anchor",
    "basalt",
    "basin",
    "beacon",
    "birch",
    "boulder",
    "breeze",
    "canyon",
    "cedar",
    "cinder",
    "clover",
    "cobalt",
    "copper",
    "coral",
    "cove",
    "crystal",
    "delta",
    "driftwood",
    "dune",
    "ember",
    "estuary",
    "fern",
    "fjord",
    "flint",
    "garnet",
    "glacier",
    "granite",
    "harbor",
    "hazel",
    "heather",
    "hollow",
    "indigo",
    "island",
    "ivory",
    "juniper",
    "kelp",
    "lagoon",
    "lantern",
    "larch",
    "ledge",
    "lichen",
    "marble",
    "meadow",
    "mesa",
    "moss",
    "nectar",
    "oasis",
    "ochre",
    "orchard",
    "pebble",
    "pine",
    "plateau",
    "prairie",
    "quartz",
    "ravine",
    "reef",
    "ridge",
    "saffron",
    "slate",
    "spruce",
    "tundra",
    "willow",
    "zephyr",
];
