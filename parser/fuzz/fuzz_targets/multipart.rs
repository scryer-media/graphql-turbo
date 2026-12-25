// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! The first byte picks between a file with any content in a request that is
//! right otherwise, and a body that is anything. The second one is how many bytes
//! come at a time.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{AsyncRead, FutureExt};
use graphql_turbo::{
    BatchRequest,
    http::{RequestOptions, receive_batch_body},
};
use libfuzzer_sys::fuzz_target;

/// Hands out as many bytes at a time as each byte of `sizes` says, in turn.
struct Split<'a> {
    body: &'a [u8],
    sizes: &'a [u8],
    at: usize,
}

impl AsyncRead for Split<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let size = match self.sizes.len() {
            0 => usize::MAX,
            len => usize::from(self.sizes[self.at % len]) + 1,
        };
        self.at += 1;
        let size = size.min(self.body.len()).min(buf.len());
        let (now, later) = self.body.split_at(size);
        buf[..size].copy_from_slice(now);
        self.body = later;
        Poll::Ready(Ok(size))
    }
}

/// The files of the request, or the error.
fn read(body: &[u8], sizes: &[u8]) -> Result<Vec<(String, Option<String>, Vec<u8>)>, String> {
    let body = Split { body, sizes, at: 0 };
    let content_type = Some("multipart/form-data; boundary=b-b");
    let requests = receive_batch_body(content_type, body, RequestOptions::default())
        .now_or_never()
        .unwrap()
        .map_err(|err| format!("{err:?}"))?;
    let requests = match requests {
        BatchRequest::Single(request) => vec![request],
        BatchRequest::Batch(requests) => requests,
    };
    let uploads = requests.into_iter().flat_map(|request| request.uploads);
    Ok(uploads
        .map(|upload| {
            let content = upload.content.to_vec();
            (
                upload.filename.clone(),
                upload.content_type.clone(),
                content,
            )
        })
        .collect())
}

const START: &[u8] = b"--b-b\r\n\
    Content-Disposition: form-data; name=\"operations\"\r\n\r\n\
    {\"query\":\"{a}\",\"variables\":{\"f\":null}}\r\n--b-b\r\n\
    Content-Disposition: form-data; name=\"map\"\r\n\r\n\
    {\"0\":[\"variables.f\"]}\r\n--b-b\r\n\
    Content-Disposition: form-data; name=\"0\"; filename=\"f\"\r\n\r\n";
const DELIMITER: &[u8] = b"\r\n--b-b";

fuzz_target!(|data: &[u8]| {
    let [kind, split, data @ ..] = data else {
        return;
    };
    let (sizes, data) = data.split_at(usize::from(split % 8).min(data.len()));
    if kind % 4 == 0 {
        assert_eq!(read(data, sizes), read(data, &[]));
        return;
    }

    // Some are longer than what is read at once.
    let content = data.repeat(1 + usize::from(kind / 4));
    let mut body = [START, &content, DELIMITER, b"--"].concat();
    let whole = read(&body, &[]);
    assert_eq!(read(&body, sizes), whole);

    // One place at a time, as slow and simple as it gets.
    let file = &body[START.len()..];
    let end = (0..file.len())
        .find(|at| file[*at..].starts_with(DELIMITER))
        .unwrap();
    // Behind a delimiter in the content there may be anything. Whatever is there, it
    // neither takes the place of this file nor adds another one.
    if end == content.len() || whole.is_ok() {
        let files = whole.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].2, &file[..end]);
    }

    // Without its end it is never taken for a whole one.
    body.truncate(START.len() + end + DELIMITER.len() - 1);
    assert_eq!(
        read(&body, sizes),
        Err("InvalidMultipart(Incomplete)".to_string())
    );
});
