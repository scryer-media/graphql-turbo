// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Holds the numbers that the book states for a WebSocket to those of the code.

use super::{
    DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_MAX_OPERATIONS, DEFAULT_WRITE_TIMEOUT, MAX_ID,
    SAFE_MAX_OPERATIONS, WebSocketOptions,
};
use crate::{
    book::{
        Stated::{self, Bytes, Count, Time},
        assert_says, assert_table,
    },
    http::RequestOptions,
};

#[test]
fn the_table_of_websocket_options_is_that_of_the_code() {
    let options = WebSocketOptions::default();
    let settings = options.settings();
    let time = |time: Option<_>| time.map_or(Stated::None, Time);
    let operations = settings.max_operations.unwrap_or(DEFAULT_MAX_OPERATIONS);
    assert_table(
        "websockets.md",
        &[
            ("max_frame_size", Bytes(options.frame_limit())),
            (
                "connection_init_timeout",
                time(settings.connection_init_timeout),
            ),
            ("keepalive_interval", time(settings.keepalive_interval)),
            ("write_timeout", time(settings.write_timeout)),
            ("max_operations", Count(operations)),
            ("max_operations_size", Bytes(settings.max_operations_size)),
        ],
    );
}

#[test]
fn the_text_about_websockets_has_the_numbers_of_the_code() {
    let options = WebSocketOptions::default();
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
            Count(SAFE_MAX_OPERATIONS),
            ["a connection has {} operations", "一个连接可以有 {} 个操作"],
        ),
        (
            "websockets.md",
            Count(MAX_ID),
            ["an `id` of at most {} bytes", "`id` 最多 {} 字节"],
        ),
        (
            "websockets.md",
            Bytes(options.frame_limit()),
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
            Bytes(options.read_buffer()),
            ["It is {}: how much", "它是 {}：一次"],
        ),
        (
            "limits.md",
            Count(DEFAULT_MAX_OPERATIONS),
            [
                "It has {} operations at once",
                "一个连接最多同时有 {} 个操作",
            ],
        ),
        (
            "limits.md",
            Count(SAFE_MAX_OPERATIONS),
            [
                "and {} with `LimitMode::SafeMax`",
                "`LimitMode::SafeMax` 时为 {} 个",
            ],
        ),
    ] {
        assert_says(page, value, texts);
    }
}
