// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Holds the defaults that the book states for requests over HTTP to those of the code.

use super::{MultipartOptions, MultipartResponseOptions, RequestOptions};
use crate::book::{
    LANGUAGES,
    Stated::{self, Bytes, Count, Time},
    assert_says, assert_table,
};

fn of_requests() -> Vec<(&'static str, Stated)> {
    // All fields are named, so that a new one is looked at here.
    let RequestOptions {
        multipart: _,
        multipart_response: _,
        max_json_size,
        max_json_values,
        allow_batch: _,
        max_batch_size,
        preflight_check: _,
        preflight_headers: _,
        accept_check: _,
        legacy_status: _,
        statuses: _,
        allow_head: _,
        conditional_get: _,
        credential_headers: _,
        etag_seed: _,
        shutdown: _,
    } = RequestOptions::default();
    vec![
        ("max_json_size", Bytes(max_json_size)),
        ("max_json_values", Count(max_json_values)),
        ("max_batch_size", Count(max_batch_size)),
    ]
}

fn of_uploads() -> Vec<(&'static str, Stated)> {
    let MultipartOptions {
        max_file_size,
        max_num_files,
        max_upload_size,
        max_upload_memory,
        max_num_parts,
        max_header_size,
        max_num_headers,
        max_name_length,
        max_num_map_entries,
        max_num_map_paths,
    } = MultipartOptions::default();
    let bytes = |most: Option<usize>| most.map_or(Stated::None, Bytes);
    vec![
        ("max_file_size", bytes(max_file_size)),
        ("max_num_files", max_num_files.map_or(Stated::None, Count)),
        ("max_upload_size", bytes(max_upload_size)),
        ("max_upload_memory", bytes(max_upload_memory)),
        ("max_num_parts", Count(max_num_parts)),
        ("max_header_size", Bytes(max_header_size)),
        ("max_num_headers", Count(max_num_headers)),
        ("max_name_length", Bytes(max_name_length)),
        ("max_num_map_entries", Count(max_num_map_entries)),
        ("max_num_map_paths", Count(max_num_map_paths)),
    ]
}

#[test]
fn the_tables_of_options_are_those_of_the_code() {
    assert_table("limits.md", &of_requests());
    assert_table("limits.md", &of_uploads());
    let MultipartResponseOptions {
        keepalive_interval,
        write_timeout,
    } = MultipartResponseOptions::default();
    assert_table(
        "limits.md",
        &[
            ("write_timeout", write_timeout.map_or(Stated::None, Time)),
            (
                "keepalive_interval",
                keepalive_interval.map_or(Stated::None, Time),
            ),
        ],
    );
}

/// The page on moving from async-graphql has some of them, with the setter in the last cell.
#[test]
fn the_defaults_that_were_none_are_those_of_the_code() {
    let options = [
        ("RequestOptions", of_requests()),
        ("MultipartOptions", of_uploads()),
    ];
    for language in &LANGUAGES {
        let page = language.page("migrating_from_async_graphql.md");
        let mut seen = 0;
        for (of, options) in &options {
            for (method, value) in options {
                let setter = format!(" | `{of}::{method}`");
                let stated = format!(" | {}{setter}", language.write(*value));
                for row in page.lines().filter(|line| line.contains(&setter)) {
                    assert!(row.contains(&stated), "{language:?} {row}");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 7, "{language:?}");
    }
}

#[test]
fn the_text_about_options_has_the_numbers_of_the_code() {
    let options = MultipartOptions::default();
    let file = Bytes(options.max_file_size.unwrap());
    let times = MultipartResponseOptions::default();
    let keepalive = times.keepalive_interval.unwrap();
    let write = times.write_timeout.unwrap();
    for (page, value, texts) in [
        (
            "query_and_mutation.md",
            file,
            ["A file has at most {},", "单个文件最大 {}，"],
        ),
        (
            "query_and_mutation.md",
            Count(options.max_num_files.unwrap()),
            ["a request at most {} files", "每个请求最多 {} 个文件"],
        ),
        (
            "query_and_mutation.md",
            Bytes(options.max_upload_size.unwrap()),
            ["all of them together at most {}.", "所有文件合计最大 {}。"],
        ),
        (
            "query_and_mutation.md",
            Bytes(options.max_upload_memory.unwrap()),
            ["have at most {} together", "总大小最大 {}。"],
        ),
        (
            "integrations_to_axum.md",
            file,
            ["a file has at most {} by default", "一个文件默认最多 {}"],
        ),
        (
            "integrations_to_actix_web.md",
            file,
            ["a file has at most {} by default", "一个文件默认最多 {}"],
        ),
        (
            "http_requests.md",
            Time(keepalive),
            ["When nothing was sent for {},", "如果 {}没有发送任何内容"],
        ),
        (
            "http_requests.md",
            Time(write),
            ["what it is sent for {},", "如果客户端 {}没有接收"],
        ),
        (
            "http_requests.md",
            Time(2 * write),
            ["it is noticed after {} at most", "最多 {}就会被发现"],
        ),
    ] {
        assert_says(page, value, texts);
    }
}
