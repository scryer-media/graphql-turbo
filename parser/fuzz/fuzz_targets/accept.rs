// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
use graphql_turbo::http::{RequestOptions, ResponseFormat, response_format};
use libfuzzer_sys::fuzz_target;

/// The decision, or `None` for a client that accepts nothing the server has.
fn decide(values: &[&str]) -> Option<ResponseFormat> {
    response_format(values.iter().copied(), &RequestOptions::default()).ok()
}

/// The range, how exactly it names each type, and the two in this order: the one
/// of GraphQL and JSON.
const RANGES: [(&str, usize, usize); 7] = [
    ("*/*", 1, 1),
    ("application/*", 2, 2),
    ("application/json", 0, 3),
    ("application/graphql-response+json", 3, 0),
    ("text/*", 0, 0),
    ("application/graphql+json", 0, 0),
    ("application/jso", 0, 0),
];

/// Parameters that mean nothing here, and hide what separates others.
const PARAMETERS: [&str; 6] = [
    "",
    ";charset=utf-8",
    ";charset=\"UTF-8\"",
    ";a=\"application/json;q=0,text/html\"",
    "; b=\"\\\",*/*\"",
    " ;c=d",
];

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        // One value or a list of them is the same, and so is the case.
        let values: Vec<_> = text.split('\n').collect();
        let decision = decide(&values);
        if !text.contains('"') && !text.to_ascii_lowercase().contains("multipart") {
            assert_eq!(decide(&[&values.join(",")]), decision);
            assert_eq!(
                decide(&[&values.join(" , ").to_ascii_uppercase()]),
                decision
            );
        }
    }

    // Three bytes are one range, and it is known what it should do.
    let mut text = String::new();
    let mut weights = [[None::<u16>; 4]; 2];
    for bytes in data.chunks_exact(3) {
        let (range, graphql, json) = RANGES[usize::from(bytes[0]) % RANGES.len()];
        let weight = u16::from(bytes[1]) * 4 % 1001;
        let weight_text = match (weight, bytes[2] & 1) {
            (1000, 0) => ";q=1".to_string(),
            (1000, _) => String::new(),
            (0, 0) => ";q=0".to_string(),
            _ => format!("; Q=0.{weight:03}"),
        };
        let parameter = PARAMETERS[usize::from(bytes[2] >> 1) % PARAMETERS.len()];
        let separator = if bytes[2] & 0x80 == 0 { "," } else { " ,, " };
        text += &format!("{range}{parameter}{weight_text}{separator}");
        for (weights, level) in weights.iter_mut().zip([graphql, json]) {
            weights[level] = weights[level].max(Some(weight));
        }
    }
    if text.is_empty() {
        return;
    }
    // The most exact range counts, and the highest weight among equal ones.
    let [graphql, json] = weights.map(|weights| weights[1..].iter().rev().find_map(|w| *w));
    let named = weights[0][3].is_some();
    let (graphql, json) = (graphql.unwrap_or(0), json.unwrap_or(0));
    let expected = if graphql == 0 && json == 0 {
        None
    } else if graphql > json || graphql == json && named {
        Some(ResponseFormat::GraphqlResponse)
    } else if graphql == 0 {
        Some(ResponseFormat::JsonOnly)
    } else {
        Some(ResponseFormat::Json)
    };
    assert_eq!(decide(&[&text]), expected, "{text}");
});
