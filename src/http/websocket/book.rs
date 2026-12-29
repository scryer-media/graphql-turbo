// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Holds the numbers that the book states for a WebSocket to those of the code.

use super::{
    AcceptedWebSocket, DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, WebSocketOptions,
    connection::MAX_ID,
    limits::{
        ConnectionLimit::{self, Operations, OperationsSize},
        ConnectionLimits,
    },
};
use crate::{
    LimitMode,
    book::{
        LANGUAGES,
        Stated::{self, Bytes, Count, Time},
        assert_says, assert_table,
    },
    http::{MAX_PIECE_SIZE, RequestHead, RequestOptions},
};

/// What an integration is told of a connection with the defaults.
fn accepted() -> AcceptedWebSocket {
    let protocol = ("sec-websocket-protocol", "graphql-transport-ws");
    let head = RequestHead::new("GET", "", [protocol]);
    WebSocketOptions::default().accept(&head).unwrap()
}

fn stated(name: &str, limit: ConnectionLimit, mode: LimitMode) -> Stated {
    let value = ConnectionLimits::default().get(limit, mode);
    if name.ends_with("_size") {
        Bytes(value)
    } else {
        Count(value)
    }
}

#[test]
fn the_table_of_websocket_options_is_that_of_the_code() {
    let options = WebSocketOptions::default();
    let settings = options.settings();
    let time = |time: Option<_>| time.map_or(Stated::None, Time);
    let mut rows = vec![
        ("max_frame_size", Bytes(accepted().max_frame_size())),
        (
            "connection_init_timeout",
            time(settings.connection_init_timeout),
        ),
        ("keepalive_interval", time(settings.keepalive_interval)),
        ("write_timeout", time(settings.write_timeout)),
    ];
    let limits = ConnectionLimit::ALL.iter();
    rows.extend(limits.map(|(name, limit)| (*name, stated(name, *limit, LimitMode::Strict))));
    assert_table("websockets.md", &rows);
}

#[test]
fn the_codes_of_the_limits_of_a_connection_are_those_of_the_code() {
    for language in &LANGUAGES {
        for (name, limit) in ConnectionLimit::ALL {
            let code = limit.error(1).code.expect("it has one");
            let (name, code) = (format!("`{name}`"), format!("`{}`", code.as_str()));
            for (page, first, other) in [
                ("websockets.md", &name, &code),
                ("error_codes.md", &code, &name),
            ] {
                let start = format!("| {first} |");
                let page_text = language.page(page);
                let mut rows = page_text.lines().filter(|line| line.starts_with(&start));
                let row = rows.next().unwrap_or_default();
                assert!(row.contains(other), "{language:?} {page} {first}: {row}");
            }
        }
    }
}

#[test]
fn the_text_about_websockets_has_the_numbers_of_the_code() {
    let accepted = accepted();
    let (strict, safe) = (LimitMode::Strict, LimitMode::SafeMax);
    let operations = |mode| stated("max_operations", Operations, mode);
    for (page, value, texts) in [
        (
            "websockets.md",
            Time(DEFAULT_KEEPALIVE_INTERVAL),
            ["asks each client every {} ", "服务端每 {}询问一次"],
        ),
        (
            "websockets.md",
            Time(2 * DEFAULT_KEEPALIVE_INTERVAL),
            ["ends after 30 to {}.", "在 30 到 {}后结束"],
        ),
        (
            "websockets.md",
            Time(DEFAULT_WRITE_TIMEOUT),
            ["has waited for {} without", "一条消息等待了 {}，"],
        ),
        (
            "websockets.md",
            Time(2 * DEFAULT_WRITE_TIMEOUT),
            ["noticed after {} at most", "最多 {}就会被发现"],
        ),
        (
            "websockets.md",
            operations(safe),
            ["a connection has {} operations", "一个连接可以有 {} 个操作"],
        ),
        (
            "websockets.md",
            stated("max_operations_size", OperationsSize, safe),
            ["operations of {} together", "合计 {}；"],
        ),
        (
            "websockets.md",
            Bytes(MAX_PIECE_SIZE),
            [
                "A message of more than {} goes out",
                "超过 {} 的消息用多个帧",
            ],
        ),
        (
            "websockets.md",
            Count(MAX_ID),
            ["an `id` of at most {} bytes", "`id` 最多 {} 字节"],
        ),
        (
            "websockets.md",
            Bytes(accepted.max_frame_size()),
            [
                "sent as one frame has at most {} by default",
                "用一个帧发送的消息最多 {}。",
            ],
        ),
        (
            "websockets.md",
            Bytes(RequestOptions::default().max_json_size),
            ["`max_json_size`, which is {}.", "`max_json_size`，即 {}。"],
        ),
        (
            "websockets.md",
            Bytes(accepted.read_buffer_size()),
            ["It is {}: how much", "它是 {}：一次"],
        ),
        (
            "limits.md",
            operations(strict),
            [
                "It has {} operations at once",
                "一个连接最多同时有 {} 个操作",
            ],
        ),
        (
            "limits.md",
            operations(safe),
            [
                "and {} with `LimitMode::SafeMax`",
                "`LimitMode::SafeMax` 时为 {} 个",
            ],
        ),
    ] {
        assert_says(page, value, texts);
    }
}
