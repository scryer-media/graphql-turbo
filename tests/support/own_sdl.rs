// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The SDL of a schema without the directives that the library has with the feature
//! `incremental-delivery`.

/// As the SDL of each schema has them.
#[cfg(feature = "incremental-delivery")]
pub const DIRECTIVES: [&str; 2] = [
    r#""""
Allows the executor to send this fragment after the first response.
"""
directive @defer(if: Boolean! = true, label: String) on FRAGMENT_SPREAD | INLINE_FRAGMENT
"#,
    r#""""
Allows the executor to send the items of this list after the first response.
"""
directive @stream(if: Boolean! = true, label: String, initialCount: Int! = 0) on FIELD
"#,
];

/// Both have to be there, once.
#[cfg(feature = "incremental-delivery")]
#[track_caller]
pub fn own_sdl(mut sdl: String) -> String {
    for directive in DIRECTIVES {
        assert_eq!(sdl.matches(directive).count(), 1, "{sdl}");
        sdl = sdl.replace(directive, "");
    }
    sdl
}

#[cfg(not(feature = "incremental-delivery"))]
pub fn own_sdl(sdl: String) -> String {
    sdl
}
