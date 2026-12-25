// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What one schema costs to build with this library and with async-graphql.
//!
//! The schema is that of a shop: customers, orders, their items, money,
//! addresses, a filter, an input, a union, queries and mutations. That is one
//! part, and a size is a number of parts, each with types of its own. The same
//! text is built with both libraries, which a crate names `library`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

use super::{Step, at, cargo, clear, features, json, load, root, run};

const USAGE: &str = "\
cargo xtask compile-bench versus [--sizes <names>] [--runs <n>] [--release] [--json <file>]
    --sizes <names>  s, m, l, xl and xxl, with commas between. All of them if
                     this is left out
    --runs <n>       builds each schema n times and prints the best of each
                     measure
    --release        builds in the release profile
    --json <file>    also writes the measures to a file";

const SCRATCH: &str = "target/compile-versus";
/// The release this library was forked at.
const UPSTREAM: &str = "8.0.0-rc.5";
/// It has every crate that either library can depend on, at one version each.
const LOCK: &str = "benches/versus/Cargo.lock";

/// The names of the sizes, and how many parts each has.
const SIZES: [(&str, u32); 5] = [("s", 2), ("m", 10), ("l", 40), ("xl", 100), ("xxl", 250)];
/// The types and the fields of one part.
const TYPES: u32 = 11;
const FIELDS: u32 = 43;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Library {
    Turbo,
    Upstream,
}

impl Library {
    const BOTH: [Self; 2] = [Self::Turbo, Self::Upstream];

    fn name(self) -> &'static str {
        match self {
            Self::Turbo => "graphql-turbo",
            Self::Upstream => "async-graphql",
        }
    }

    /// The lines of a manifest that depend on it.
    fn dependency(self, root: &Path) -> String {
        match self {
            Self::Turbo => format!(
                "graphql-turbo = {{ path = {:?} }}\n",
                root.display().to_string()
            ),
            // It writes a response through serde.
            Self::Upstream => {
                format!("async-graphql = \"={UPSTREAM}\"\nserde_json = \"1.0.115\"\n")
            }
        }
    }

    /// Every feature it has.
    fn features(self, root: &Path) -> Step<Vec<String>> {
        match self {
            Self::Turbo => {
                let manifest = root.join("Cargo.toml");
                let text = fs::read_to_string(&manifest).map_err(|error| at(&manifest, error))?;
                let names = features::features(&text);
                Ok(names.into_iter().map(str::to_owned).collect())
            }
            Self::Upstream => Ok(UPSTREAM_FEATURES
                .iter()
                .map(|name| (*name).to_owned())
                .collect()),
        }
    }

    /// What differs between the two in a crate that runs a request.
    fn source(self, parts: u32) -> String {
        let (name, finish, write) = match self {
            Self::Turbo => ("graphql_turbo", ".unwrap()", "response.into_json_text()"),
            Self::Upstream => (
                "async_graphql",
                "",
                "serde_json::to_vec(&response).unwrap()",
            ),
        };
        format!(
            "#![allow(dead_code)]\nuse {name} as library;\n{}\n\
             pub async fn run(query: &str) -> Vec<u8> {{\n    \
             let response = builder().finish(){finish}.execute(query).await;\n    {write}\n}}\n",
            schema(parts)
        )
    }
}

/// The features of async-graphql 8.0.0-rc.5.
const UPSTREAM_FEATURES: &[&str] = &[
    "apollo_persisted_queries",
    "apollo_tracing",
    "boxed-trait",
    "chrono",
    "chrono-duration",
    "dataloader",
    "decimal",
    "dynamic-schema",
    "graphiql",
    "jiff",
    "log",
    "raw_value",
    "secrecy",
    "string_number",
    "tempfile",
    "time",
    "tokio",
    "tracing",
    "url",
    "uuid",
];

/// Which features of a library a build has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Set {
    /// Those that a dependency without options has.
    Default,
    /// Every one.
    All,
}

impl Set {
    const BOTH: [Self; 2] = [Self::Default, Self::All];

    fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::All => "all",
        }
    }
}

/// The schema of a size, for either library.
fn schema(parts: u32) -> String {
    let mut text = String::from(HEAD);
    for part in 0..parts {
        text.push_str(&PART.replace('@', &part.to_string()));
    }
    for (root, of_part) in [("Query", "Shop"), ("Mutation", "ShopMutation")] {
        text.push_str(&format!(
            "\npub struct {root};\n\n#[Object]\nimpl {root} {{\n    \
             async fn version(&self) -> &'static str {{\n        \"1\"\n    }}\n"
        ));
        for part in 0..parts {
            text.push_str(&format!(
                "    async fn shop_{part}(&self) -> {of_part}{part} {{\n        {of_part}{part}\n    }}\n"
            ));
        }
        text.push_str("}\n");
    }
    text.push_str(TAIL);
    text
}

const HEAD: &str = r#"use library::*;

/// What the resolvers wait for.
pub struct Store;

impl Store {
    pub async fn name(&self, id: u64) -> String {
        format!("name {id}")
    }

    pub async fn ids(&self, from: u64, count: i32) -> Vec<u64> {
        (from..from.saturating_add(count.max(0) as u64)).collect()
    }

    pub async fn total(&self, id: u64) -> i64 {
        (id % 1000) as i64
    }
}
"#;

const TAIL: &str = r#"
pub fn builder() -> SchemaBuilder<Query, Mutation, EmptySubscription> {
    Schema::build(Query, Mutation, EmptySubscription).data(Store)
}
"#;

/// One part. `@` is its number.
const PART: &str = r#"
#[derive(Enum, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus@ {
    Pending,
    Paid,
    Shipped,
    Delivered,
    Cancelled,
    Refunded,
}

#[derive(SimpleObject, Clone)]
pub struct Money@ {
    pub amount: i64,
    pub currency: String,
}

#[derive(SimpleObject, Clone)]
pub struct Address@ {
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub region: Option<String>,
    pub postal_code: String,
    pub country: String,
}

#[derive(SimpleObject, Clone)]
pub struct LineItem@ {
    pub sku: String,
    pub title: String,
    pub quantity: i32,
    pub unit_price: Money@,
    pub discounts: Vec<Money@>,
}

#[derive(InputObject)]
pub struct OrderFilter@ {
    pub status: Option<OrderStatus@>,
    pub min_total: Option<i64>,
    pub placed_after: Option<String>,
    pub customer: Option<ID>,
    #[graphql(default = 20)]
    pub limit: i32,
}

#[derive(InputObject)]
pub struct AddressInput@ {
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub region: Option<String>,
    pub postal_code: String,
    pub country: String,
}

pub struct Customer@ {
    id: u64,
}

#[Object]
impl Customer@ {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        Ok(ctx.data::<Store>()?.name(self.id).await)
    }

    async fn email(&self, ctx: &Context<'_>) -> Result<Option<String>> {
        let name = ctx.data::<Store>()?.name(self.id).await;
        Ok(Some(format!("{name}.example.com")))
    }

    async fn address(&self, ctx: &Context<'_>) -> Result<Option<Address@>> {
        let line1 = ctx.data::<Store>()?.name(self.id).await;
        Ok(Some(Address@ {
            line1,
            line2: None,
            city: "Springfield".to_owned(),
            region: None,
            postal_code: "00000".to_owned(),
            country: "US".to_owned(),
        }))
    }

    async fn orders(
        &self,
        ctx: &Context<'_>,
        filter: Option<OrderFilter@>,
        first: Option<i32>,
    ) -> Result<Vec<Order@>> {
        let count = filter.map_or(first.unwrap_or(10), |filter| filter.limit);
        let ids = ctx.data::<Store>()?.ids(self.id, count).await;
        Ok(ids.into_iter().map(|id| Order@ { id }).collect())
    }

    async fn lifetime_value(&self, ctx: &Context<'_>) -> Result<Money@> {
        let amount = ctx.data::<Store>()?.total(self.id).await;
        Ok(Money@ { amount, currency: "USD".to_owned() })
    }
}

pub struct Order@ {
    id: u64,
}

#[Object]
impl Order@ {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn status(&self) -> OrderStatus@ {
        if self.id % 2 == 0 { OrderStatus@::Paid } else { OrderStatus@::Shipped }
    }

    async fn total(&self, ctx: &Context<'_>) -> Result<Money@> {
        let amount = ctx.data::<Store>()?.total(self.id).await;
        Ok(Money@ { amount, currency: "USD".to_owned() })
    }

    async fn customer(&self) -> Customer@ {
        Customer@ { id: self.id / 10 }
    }

    async fn items(&self, ctx: &Context<'_>, first: Option<i32>) -> Result<Vec<LineItem@>> {
        let ids = ctx.data::<Store>()?.ids(self.id, first.unwrap_or(5)).await;
        Ok(ids
            .into_iter()
            .map(|id| LineItem@ {
                sku: format!("sku-{id}"),
                title: format!("item {id}"),
                quantity: 1,
                unit_price: Money@ { amount: 100, currency: "USD".to_owned() },
                discounts: Vec::new(),
            })
            .collect())
    }

    async fn shipping_address(&self) -> Option<Address@> {
        None
    }

    async fn placed_at(&self) -> String {
        "2025-01-01T00:00:00Z".to_owned()
    }

    async fn note(&self) -> Option<&'static str> {
        None
    }
}

#[derive(Union)]
pub enum SearchResult@ {
    Customer(Customer@),
    Order(Order@),
}

pub struct Shop@;

#[Object]
impl Shop@ {
    async fn customer(&self, id: ID) -> Option<Customer@> {
        id.0.parse().ok().map(|id| Customer@ { id })
    }

    async fn orders(&self, ctx: &Context<'_>, filter: OrderFilter@) -> Result<Vec<Order@>> {
        let ids = ctx.data::<Store>()?.ids(0, filter.limit).await;
        Ok(ids.into_iter().map(|id| Order@ { id }).collect())
    }

    async fn search(
        &self,
        term: String,
        #[graphql(default = 10)] first: i32,
    ) -> Vec<SearchResult@> {
        let id = term.len() as u64;
        let found = [
            SearchResult@::Customer(Customer@ { id }),
            SearchResult@::Order(Order@ { id }),
        ];
        found.into_iter().take(first.max(0) as usize).collect()
    }
}

pub struct ShopMutation@;

#[Object]
impl ShopMutation@ {
    async fn update_address(&self, customer: ID, address: AddressInput@) -> Result<Customer@> {
        let id = customer.0.parse::<u64>()?;
        if address.line1.is_empty() {
            return Err(Error::new("an address has a first line"));
        }
        Ok(Customer@ { id })
    }

    async fn cancel_order(
        &self,
        ctx: &Context<'_>,
        id: ID,
        reason: Option<String>,
    ) -> Result<Order@> {
        let id = id.0.parse::<u64>()?;
        let _total = ctx.data::<Store>()?.total(id).await;
        let _reason = reason;
        Ok(Order@ { id })
    }
}
"#;

/// What a build took.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cost {
    /// Seconds from the start of Cargo to its end.
    wall: f64,
    /// Of every run of rustc, in billions.
    instructions: f64,
    /// The most memory that one run of rustc held, in MiB.
    peak: f64,
}

impl Cost {
    /// The smaller of each measure.
    fn best(self, other: Self) -> Self {
        Self {
            wall: self.wall.min(other.wall),
            instructions: self.instructions.min(other.instructions),
            peak: self.peak.min(other.peak),
        }
    }
}

/// A line of the result: a build of a library with a set of features.
struct Row {
    set: Set,
    /// The size, or none for the library and what it depends on, from nothing.
    size: Option<(&'static str, u32)>,
    library: Library,
    cost: Cost,
}

#[derive(Debug, PartialEq)]
struct Options {
    sizes: Vec<(&'static str, u32)>,
    runs: u32,
    release: bool,
    json: Option<PathBuf>,
}

fn options(args: &[&str]) -> Option<Options> {
    let mut options = Options {
        sizes: SIZES.to_vec(),
        runs: 1,
        release: false,
        json: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--sizes" => {
                let names = args.next()?.split(',');
                let sizes = names.map(|name| SIZES.iter().find(|size| size.0 == name).copied());
                options.sizes = sizes.collect::<Option<_>>()?;
            }
            "--runs" => options.runs = args.next()?.parse().ok().filter(|runs| *runs > 0)?,
            "--release" => options.release = true,
            "--json" => options.json = Some(PathBuf::from(args.next()?)),
            _ => return None,
        }
    }
    Some(options)
}

pub fn report(args: &[&str]) -> Step {
    let options = options(args).ok_or(USAGE)?;
    let root = root();
    let scratch = root.join(SCRATCH);
    let result: Step<Vec<Row>> = (|| {
        let mut rows = Vec::new();
        for set in Set::BOTH {
            for library in Library::BOTH {
                measure(&root, &scratch, library, set, &options, &mut rows)?;
            }
        }
        Ok(rows)
    })();
    clear(&scratch)?;
    let rows = result?;

    let conditions = conditions(&options);
    println!();
    for (name, value) in &conditions {
        println!("{name}: {value}");
    }
    for line in table(&rows) {
        println!("{line}");
    }
    if let Some(path) = &options.json {
        fs::write(path, to_json(&conditions, &rows)).map_err(|error| at(path, error))?;
    }
    Ok(())
}

/// Builds a library with a set of features from nothing, and then each size of the
/// schema on top of that.
fn measure(
    root: &Path,
    scratch: &Path,
    library: Library,
    set: Set,
    options: &Options,
    rows: &mut Vec<Row>,
) -> Step {
    let dir = scratch.join(format!("{}-{}", library.name(), set.name()));
    clear(&dir)?;
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|error| at(&src, error))?;
    let all: Vec<String> = library.features(root)?;
    let all: Vec<String> = all
        .iter()
        .filter(|name| *name != "default")
        .map(|name| format!("\"{}/{name}\"", library.name()))
        .collect();
    let manifest = dir.join("Cargo.toml");
    let text = format!(
        "[package]\nname = \"versus-schema\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
         publish = false\n\n[features]\nall = [{}]\n\n[dependencies]\n{}\n[workspace]\n",
        all.join(", "),
        library.dependency(root)
    );
    fs::write(&manifest, text).map_err(|error| at(&manifest, error))?;
    let lib = src.join("lib.rs");
    fs::write(&lib, library.source(0)).map_err(|error| at(&lib, error))?;
    let lock = dir.join("Cargo.lock");
    fs::copy(root.join(LOCK), &lock).map_err(|error| at(&lock, error))?;
    // Cargo removes from the copy what this crate does not use, so `fetch` cannot
    // have `--locked`.
    run(cargo("fetch", &manifest))?;

    let once = || build(&manifest, &dir, set, options.release);
    eprintln!(
        "compile-bench: {} with {} features, from nothing",
        library.name(),
        set.name()
    );
    let row = |size, cost| Row {
        set,
        size,
        library,
        cost,
    };
    rows.push(row(None, once()?));
    for size in &options.sizes {
        eprintln!(
            "compile-bench: {} with {} features, size {}",
            library.name(),
            set.name(),
            size.0
        );
        let mut best: Option<Cost> = None;
        for _ in 0..options.runs {
            // Written again each time: Cargo builds what is newer than its last build.
            fs::write(&lib, library.source(size.1)).map_err(|error| at(&lib, error))?;
            let cost = once()?;
            best = Some(best.map_or(cost, |best| best.best(cost)));
        }
        rows.extend(best.map(|cost| row(Some(*size), cost)));
    }
    // Not kept until the end: the builds of the four are large together.
    clear(&dir)
}

/// Builds what is not built yet, and says what that took.
fn build(manifest: &Path, dir: &Path, set: Set, release: bool) -> Step<Cost> {
    let counts = dir.join("counts");
    clear(&counts)?;
    fs::create_dir_all(&counts).map_err(|error| at(&counts, error))?;
    let this = env::current_exe().map_err(|error| format!("the path of this task: {error}"))?;
    let mut build = cargo("build", manifest);
    build
        .args(["--quiet", "--locked", "--lib", "--target-dir"])
        .arg(dir.join("target"))
        .env("RUSTC_WRAPPER", this)
        .env(features::COUNTS, &counts);
    if release {
        build.arg("--release");
    }
    if set == Set::All {
        build.args(["--features", "all"]);
    }
    let started = Instant::now();
    run(build)?;
    let wall = started.elapsed().as_secs_f64();

    let (mut instructions, mut peak) = (0, 0);
    for file in fs::read_dir(&counts).map_err(|error| at(&counts, error))? {
        let path = file.map_err(|error| at(&counts, error))?.path();
        let text = fs::read_to_string(&path).map_err(|error| at(&path, error))?;
        instructions += features::instructions(&text)
            .ok_or("/usr/bin/time does not count instructions here")?;
        peak = peak.max(resident(&text).unwrap_or(0));
    }
    Ok(Cost {
        wall,
        instructions: instructions as f64 / 1e9,
        peak: peak as f64 / (1024.0 * 1024.0),
    })
}

/// The most memory a program held, in bytes, as `/usr/bin/time -l` prints it.
fn resident(text: &str) -> Option<u64> {
    let mut lines = text.lines();
    lines.find_map(|line| {
        line.trim()
            .strip_suffix(" maximum resident set size")?
            .trim()
            .parse()
            .ok()
    })
}

fn conditions(options: &Options) -> Vec<(&'static str, String)> {
    let rustc = std::process::Command::new("rustc").arg("-vV").output();
    let rustc = rustc.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    let rustc = rustc.unwrap_or_default();
    let field = |name: &str| {
        let found = rustc.lines().find_map(|line| line.strip_prefix(name));
        found.unwrap_or("unknown").to_owned()
    };
    vec![
        ("rustc", field("release: ")),
        ("host", field("host: ")),
        ("upstream", format!("async-graphql {UPSTREAM}")),
        (
            "profile",
            if options.release { "release" } else { "dev" }.to_owned(),
        ),
        ("runs", options.runs.to_string()),
        (
            "load averages at the end",
            load().unwrap_or_else(|| "unknown".into()),
        ),
    ]
}

/// A table for each set of features: a line for each build, with what both
/// libraries took and how many times as much upstream did.
fn table(rows: &[Row]) -> Vec<String> {
    let mut lines = Vec::new();
    for set in Set::BOTH {
        lines.push(String::new());
        lines.push(format!("features: {}", set.name()));
        lines.push(format!(
            "{:<22} {:>27}   {:>27}   {:>13}",
            "", "graphql-turbo", "async-graphql", "times as much"
        ));
        lines.push(format!(
            "{:<22} {:>8} {:>9} {:>8}   {:>8} {:>9} {:>8}   {:>6} {:>6}",
            "", "wall", "instr.", "peak", "wall", "instr.", "peak", "wall", "instr."
        ));
        let of = |library, size: Option<(&str, u32)>| {
            let same = |row: &&Row| {
                row.set == set
                    && row.library == library
                    && row.size.map(|size| size.0) == size.map(|size| size.0)
            };
            rows.iter().find(same).map(|row| row.cost)
        };
        let mut sizes: Vec<Option<(&str, u32)>> = Vec::new();
        for row in rows.iter().filter(|row| row.set == set) {
            if !sizes.contains(&row.size) {
                sizes.push(row.size);
            }
        }
        for size in sizes {
            let (Some(ours), Some(theirs)) =
                (of(Library::Turbo, size), of(Library::Upstream, size))
            else {
                continue;
            };
            let name = match size {
                None => "library, from nothing".to_owned(),
                Some((name, parts)) => format!("{name:<3} {:>5} types", parts * TYPES + 2),
            };
            let cost = |cost: Cost| {
                format!(
                    "{:>7.1}s {:>8.1}G {:>7.0}M",
                    cost.wall, cost.instructions, cost.peak
                )
            };
            lines.push(format!(
                "{name:<22} {}   {}   {:>5.1}x {:>5.1}x",
                cost(ours),
                cost(theirs),
                theirs.wall / ours.wall,
                theirs.instructions / ours.instructions
            ));
        }
    }
    lines
}

fn to_json(conditions: &[(&str, String)], rows: &[Row]) -> String {
    let conditions = conditions
        .iter()
        .map(|(name, value)| format!("  {}: {},\n", json::quote(name), json::quote(value)));
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let (size, types, fields) = match row.size {
                None => ("none", 0, 0),
                Some((name, parts)) => (name, parts * TYPES + 2, parts * (FIELDS + 2) + 2),
            };
            format!(
                "    {{\"features\": {}, \"size\": {}, \"types\": {types}, \"fields\": {fields}, \
                 \"library\": {}, \"wall_s\": {:.3}, \"instructions_g\": {:.3}, \"peak_mib\": {:.1}}}",
                json::quote(row.set.name()),
                json::quote(size),
                json::quote(row.library.name()),
                row.cost.wall,
                row.cost.instructions,
                row.cost.peak
            )
        })
        .collect();
    format!(
        "{{\n{}  \"builds\": [\n{}\n  ]\n}}\n",
        conditions.collect::<String>(),
        rows.join(",\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_a_number_of_parts() {
        let text = schema(2);
        assert!(text.contains("pub struct Customer1 {") && !text.contains("Customer2"));
        assert!(text.contains("async fn shop_1(&self) -> ShopMutation1"));
        assert!(!text.contains('@'));
        // What `TYPES` and `FIELDS` say of a part.
        let part = PART.replace('@', "0");
        let types = part.matches("pub struct ").count() + part.matches("pub enum ").count();
        assert_eq!(types as u32, TYPES);
        let fields = part.matches("    pub ").count() + part.matches("    async fn ").count();
        assert_eq!(fields as u32, FIELDS);
    }

    #[test]
    fn the_options() {
        let all = options(&[]).unwrap();
        assert_eq!((all.sizes.len(), all.runs, all.release), (5, 1, false));
        let some = options(&["--sizes", "s,xl", "--runs", "3", "--release"]).unwrap();
        assert_eq!(some.sizes, [("s", 2), ("xl", 100)]);
        assert_eq!((some.runs, some.release), (3, true));
        for wrong in [&["--sizes", "huge"][..], &["--runs", "0"], &["--fast"]] {
            assert_eq!(options(wrong), None);
        }
    }

    #[test]
    fn what_time_says_of_memory() {
        let text = "  0.5 real\n  1048576  maximum resident set size\n  12  instructions retired\n";
        assert_eq!(resident(text), Some(1_048_576));
        assert_eq!(resident("0.5 real"), None);
    }

    #[test]
    fn a_line_for_each_size_of_each_set() {
        let cost = |wall| Cost {
            wall,
            instructions: wall * 10.0,
            peak: 100.0,
        };
        let row = |library, size, wall| Row {
            set: Set::Default,
            size,
            library,
            cost: cost(wall),
        };
        let rows = [
            row(Library::Turbo, None, 10.0),
            row(Library::Upstream, None, 20.0),
            row(Library::Turbo, Some(("s", 2)), 1.0),
            row(Library::Upstream, Some(("s", 2)), 3.0),
        ];
        let lines = table(&rows);
        let of_size = lines.iter().find(|line| line.starts_with("s ")).unwrap();
        assert!(
            of_size.contains("24 types") && of_size.ends_with("3.0x   3.0x"),
            "{of_size}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("library, from nothing"))
        );
        assert!(
            to_json(&[("rustc", "1".into())], &rows).contains("\"size\": \"s\", \"types\": 24")
        );
    }
}
