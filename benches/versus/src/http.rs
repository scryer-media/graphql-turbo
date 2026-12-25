// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The schema behind axum, asked by clients in the same process.

use std::{collections::BTreeMap, process::Command, time::Instant};

use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use crate::{instructions, queries};

/// The most memory that this process had, in KiB.
#[cfg(unix)]
fn peak_kib() -> u64 {
    /// Two times of two numbers each, and then 14 numbers, of which the first is
    /// the one.
    #[repr(C)]
    struct Usage([i64; 18]);

    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut Usage) -> i32;
    }

    let mut usage = Usage([0; 18]);
    // SAFETY: the structure is as large as the one of a 64-bit system.
    unsafe { getrusage(0, &raw mut usage) };
    let peak = usage.0[4] as u64;
    if cfg!(target_os = "macos") {
        peak / 1024
    } else {
        peak
    }
}

#[cfg(not(unix))]
fn peak_kib() -> u64 {
    0
}

/// Sends the request over and over on one connection.
async fn client(address: std::net::SocketAddr, request: Vec<u8>, times: usize) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let mut buffer = vec![0; 64 * 1024];
    for _ in 0..times {
        stream.write_all(&request).await.unwrap();
        let mut have = 0;
        let mut end = usize::MAX;
        while have < end {
            if have == buffer.len() {
                buffer.resize(have * 2, 0);
            }
            let read = stream.read(&mut buffer[have..]).await.unwrap();
            assert!(read > 0, "the server closed the connection");
            have += read;
            if end == usize::MAX
                && let Some(head) = buffer[..have].windows(4).position(|at| at == b"\r\n\r\n")
            {
                let text = std::str::from_utf8(&buffer[..head]).unwrap();
                assert!(text.starts_with("HTTP/1.1 200"), "{text}");
                let length = text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap();
                end = head + 4 + length.parse::<usize>().unwrap();
            }
        }
        assert_eq!(have, end);
    }
}

/// What was measured of one library, for one case and one number of clients.
type Row = (usize, usize, &'static str);

/// Runs each library in a process of its own, for the memory it takes. They take
/// turns, as the machine may have other work, and the best of each counts.
pub fn compare() {
    const LIBRARIES: [&str; 3] = ["turbo", "turbo-cache", "upstream"];
    const ROUNDS: usize = 5;

    let mut best = BTreeMap::<Row, [u64; 3]>::new();
    let mut names = Vec::new();
    for _ in 0..ROUNDS {
        for library in LIBRARIES {
            let program = std::env::current_exe().unwrap();
            let output = Command::new(program).args(["http", library]).output();
            let output = output.unwrap();
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            for line in text.lines() {
                let cells: Vec<&str> = line.split('|').collect();
                let name = cells[0].to_owned();
                let case = names.iter().position(|it| *it == name).unwrap_or_else(|| {
                    names.push(name);
                    names.len() - 1
                });
                let number = |at: usize| cells[at].parse::<u64>().unwrap();
                let row = (case, number(1) as usize, library);
                let best = best.entry(row).or_insert([0, u64::MAX, u64::MAX]);
                *best = [
                    best[0].max(number(2)),
                    best[1].min(number(3)),
                    best[2].min(number(4)),
                ];
            }
        }
    }
    println!(
        "| case | clients | requests per second: turbo | turbo, query kept | upstream | ratio \
         | instructions: turbo | turbo, query kept | upstream | ratio \
         | peak MiB so far: turbo | turbo, query kept | upstream |"
    );
    println!("|{}", "---|".repeat(13));
    for (case, clients, _) in best.keys().filter(|row| row.2 == LIBRARIES[0]) {
        let of = LIBRARIES.map(|library| best[&(*case, *clients, library)]);
        let mib = of.map(|it| it[2] as f64 / 1024.0);
        println!(
            "| {} | {clients} | {} | {} | {} | {:.2}x | {} | {} | {} | {:.2}x | {:.1} | {:.1} | {:.1} |",
            names[*case],
            of[0][0],
            of[1][0],
            of[2][0],
            of[0][0] as f64 / of[2][0] as f64,
            of[0][1],
            of[1][1],
            of[2][1],
            of[2][1] as f64 / of[0][1] as f64,
            mib[0],
            mib[1],
            mib[2],
        );
    }
}

/// Serves and asks, and prints what [`compare`] reads.
pub fn run(router: axum::Router) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        for case in queries::cases() {
            let Some(total) = case.over_http else {
                continue;
            };
            let body = json!({ "query": case.query, "variables": case.variables }).to_string();
            let request = format!(
                "POST / HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\n\r\n{body}",
                body.len()
            );
            for clients in [1, 4, 16] {
                let run = |times: usize| {
                    let request = request.clone().into_bytes();
                    async move {
                        let clients: Vec<_> = (0..clients)
                            .map(|_| tokio::spawn(client(address, request.clone(), times)))
                            .collect();
                        for client in clients {
                            client.await.unwrap();
                        }
                    }
                };
                let times = total / clients;
                run(times / 10).await;
                let mut best = (0.0_f64, u64::MAX);
                for _ in 0..2 {
                    let (count, start) = (instructions::retired(), Instant::now());
                    run(times).await;
                    let rate = (times * clients) as f64 / start.elapsed().as_secs_f64();
                    let count = instructions::retired().unwrap_or(0) - count.unwrap_or(0);
                    best = (
                        best.0.max(rate),
                        best.1.min(count / (times * clients) as u64),
                    );
                }
                println!(
                    "{}|{clients}|{:.0}|{}|{}",
                    case.name,
                    best.0,
                    best.1,
                    peak_kib()
                );
            }
        }
        server.abort();
    });
}
