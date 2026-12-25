# Run time

## Settings of the release profile

A release build splits each crate into 16 parts that are compiled side by side (`codegen-units`), and optimises across the
parts of one crate but not across crates. Two settings change that:

```toml
[profile.release]
lto = "thin"
codegen-units = 1
```

`lto = "thin"` optimises across all crates of the program, so small functions of this library are inlined into your resolvers
and the other way around. `codegen-units = 1` compiles each crate in one piece. What both do to the instructions that a
request takes, against a build without them, with rustc 1.97.1 on an Apple M5 Max:

| Request                             | `codegen-units = 1` | `lto = "thin"` |  Both |
|-------------------------------------|--------------------:|---------------:|------:|
| 100 fields without arguments        |               -0.3% |          -1.6% | -2.2% |
| 100 fields with an `Int` argument   |               +1.2% |          -0.9% | +0.1% |
| 100 fields with a `String` argument |               +3.1% |          -2.4% | -2.2% |
| 100 objects of a `MergedObject`     |               -0.5% |          -4.1% | -4.0% |
| 100 plain structs, `__typename` each |               +0.1% |          -0.5% |  0.0% |
| Parsing a query                     |               +0.7% |          -3.8% | -5.1% |

So `codegen-units = 1` alone does little here. Thin LTO is worth its longer build for a server, and adding the other to it
changes little. They are settings of the program: what a library has in its `Cargo.toml` is not used. Your own resolvers may
gain more or less, so measure your program.

`cargo xtask run-bench` in the repository counts the instructions of some 30 requests with and without
`codegen-units = 1`.
