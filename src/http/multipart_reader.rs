// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads a `multipart/form-data` body as it arrives.
//!
//! The format is that of [RFC 7578](https://www.rfc-editor.org/rfc/rfc7578) and
//! section 5.1 of [RFC 2046](https://www.rfc-editor.org/rfc/rfc2046#section-5.1).
//! One buffer is all that is kept: the content of a part is handed out from it
//! piece by piece, and what is moved to the front before the next read is no
//! more than the start of a delimiter, or the headers of one part.

use std::ops::Range;

use futures_util::io::{AsyncRead, AsyncReadExt};

use super::{MultipartOptions, multipart_scan::find};
use crate::{MultipartError, ParseRequestError};

/// How much is read at once.
const CHUNK: usize = 16 * 1024;

/// The longest boundary that RFC 2046 allows.
const MAX_BOUNDARY: usize = 70;

/// Where the reader stands.
enum State {
    /// Before the first delimiter.
    Preamble,
    /// In the content of a part, of which `size` bytes were handed out.
    Content { size: usize },
    /// Behind a delimiter.
    Delimiter,
    /// Behind the last delimiter. What follows it is not read.
    End,
}

/// What the headers of a part say.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Part {
    pub(super) name: Option<String>,
    pub(super) filename: Option<String>,
    pub(super) content_type: Option<mime::Mime>,
}

pub(super) struct MultipartReader<R> {
    body: R,
    /// The bytes of `start..end` were read from the body and not used yet.
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    /// The end of the line before, two dashes and the boundary.
    delimiter: Vec<u8>,
    options: MultipartOptions,
    parts: usize,
    state: State,
}

impl<R: AsyncRead + Unpin> MultipartReader<R> {
    pub(super) fn new(
        body: R,
        boundary: &str,
        options: MultipartOptions,
    ) -> Result<Self, MultipartError> {
        if boundary.is_empty()
            || boundary.len() > MAX_BOUNDARY
            || boundary.ends_with(' ')
            || boundary.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(MultipartError::InvalidBoundary);
        }
        // The first delimiter may stand at the very start, without the end of a
        // line before it. With one put there it is no special case.
        let mut buffer = vec![0; CHUNK];
        buffer[..2].copy_from_slice(b"\r\n");
        Ok(Self {
            body,
            buffer,
            start: 0,
            end: 2,
            delimiter: [b"\r\n--", boundary.as_bytes()].concat(),
            options,
            parts: 0,
            state: State::Preamble,
        })
    }

    /// The next part, after skipping what was not read of the one before.
    pub(super) async fn next_part(&mut self) -> Result<Option<Part>, ParseRequestError> {
        match self.state {
            State::Preamble => {
                let mut size = 0;
                while let Some(range) = self.next_range().await? {
                    size += range.len();
                    // The end of a line that was put there does not count.
                    if size > self.options.max_header_size.saturating_add(2) {
                        return Err(
                            MultipartError::PreambleTooLarge(self.options.max_header_size).into(),
                        );
                    }
                }
            }
            State::Content { .. } => while self.chunk().await?.is_some() {},
            State::Delimiter => {}
            State::End => return Ok(None),
        }
        self.state = State::Delimiter;
        if self.finish_delimiter().await? {
            self.state = State::End;
            return Ok(None);
        }
        if self.parts == self.options.max_num_parts {
            return Err(MultipartError::TooManyParts(self.options.max_num_parts).into());
        }
        self.parts += 1;
        let part = self.headers().await?;
        self.state = State::Content { size: 0 };
        Ok(Some(part))
    }

    /// The next piece of the content of this part.
    pub(super) async fn chunk(&mut self) -> Result<Option<&[u8]>, ParseRequestError> {
        self.chunk_within(self.options.max_file_size).await
    }

    async fn chunk_within(
        &mut self,
        max: Option<usize>,
    ) -> Result<Option<&[u8]>, ParseRequestError> {
        let State::Content { size } = self.state else {
            return Ok(None);
        };
        let Some(range) = self.next_range().await? else {
            self.state = State::Delimiter;
            return Ok(None);
        };
        let size = size.saturating_add(range.len());
        if let Some(max) = max
            && size > max
        {
            return Err(ParseRequestError::PayloadTooLarge(max));
        }
        self.state = State::Content { size };
        Ok(Some(&self.buffer[range]))
    }

    /// The content of this part, which is no file, if it is no more than `max` bytes.
    pub(super) async fn content(&mut self, max: usize) -> Result<Vec<u8>, ParseRequestError> {
        let mut content = Vec::new();
        while let Some(chunk) = self.chunk_within(Some(max)).await? {
            content.extend_from_slice(chunk);
        }
        Ok(content)
    }

    /// Where in the buffer the next bytes before a delimiter are, or nothing
    /// once the delimiter was passed.
    async fn next_range(&mut self) -> Result<Option<Range<usize>>, ParseRequestError> {
        loop {
            let bytes = &self.buffer[self.start..self.end];
            let clean = match find(bytes, &self.delimiter) {
                Some(0) => {
                    self.start += self.delimiter.len();
                    return Ok(None);
                }
                Some(clean) => clean,
                // The end may be the start of a delimiter.
                None => bytes.len().saturating_sub(self.delimiter.len() - 1),
            };
            if clean > 0 {
                let range = self.start..self.start + clean;
                self.start = range.end;
                return Ok(Some(range));
            }
            self.fill().await?;
        }
    }

    /// Reads what follows the boundary on its line, but not the end of the line.
    /// Returns if it was the last one.
    async fn finish_delimiter(&mut self) -> Result<bool, ParseRequestError> {
        let mut padding = 0;
        loop {
            match &self.buffer[self.start..self.end] {
                [b'-', b'-', ..] if padding == 0 => return Ok(true),
                [b'\r', b'\n', ..] => return Ok(false),
                [b' ' | b'\t', ..] if padding < self.options.max_header_size => {
                    padding += 1;
                    self.start += 1;
                }
                [] | [b'\r'] => self.fill().await?,
                [b'-'] if padding == 0 => self.fill().await?,
                _ => return Err(MultipartError::InvalidDelimiter.into()),
            }
        }
    }

    /// Reads the headers of a part, starting at the end of the line before them.
    async fn headers(&mut self) -> Result<Part, ParseRequestError> {
        const END: &[u8] = b"\r\n\r\n";

        let max = self.options.max_header_size;
        let mut searched = 0;
        let len = loop {
            let bytes = &self.buffer[self.start..self.end];
            let place = bytes[searched..]
                .windows(END.len())
                .position(|window| window == END);
            if let Some(place) = place {
                break searched + place;
            }
            // Without the two ends of a line around them, and as much of the
            // second one as may be here.
            if bytes.len() > max.saturating_add(5) {
                return Err(MultipartError::HeadersTooLarge(max).into());
            }
            searched = bytes.len().saturating_sub(END.len() - 1);
            self.fill().await?;
        };
        // Without a header there is only one end of a line before the empty one.
        let headers = self.buffer[self.start..self.start + len]
            .get(2..)
            .unwrap_or_default();
        if headers.len() > max {
            return Err(MultipartError::HeadersTooLarge(max).into());
        }
        let part = parse_headers(headers, &self.options)?;
        self.start += len + END.len();
        Ok(part)
    }

    /// Reads more of the body.
    async fn fill(&mut self) -> Result<(), ParseRequestError> {
        if self.start > 0 {
            self.buffer.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        // Only headers, whose size is limited, can fill it.
        if self.end == self.buffer.len() {
            self.buffer.resize(self.end + CHUNK, 0);
        }
        let space = &mut self.buffer[self.end..];
        let len = space.len();
        match self.body.read(space).await? {
            0 => Err(MultipartError::Incomplete.into()),
            read => {
                self.end += read.min(len);
                Ok(())
            }
        }
    }
}

fn parse_headers(headers: &[u8], options: &MultipartOptions) -> Result<Part, MultipartError> {
    let mut part = Part::default();
    if headers.is_empty() {
        return Ok(part);
    }
    let headers = std::str::from_utf8(headers).map_err(|_| MultipartError::InvalidHeader)?;
    let (mut disposition, mut content_type, mut encoding) = (false, false, false);
    let mut decoded = true;
    for (index, header) in headers.split("\r\n").enumerate() {
        if index == options.max_num_headers {
            return Err(MultipartError::TooManyHeaders(options.max_num_headers));
        }
        let (name, value) = header
            .split_once(':')
            .ok_or(MultipartError::InvalidHeader)?;
        if !is_token(name) || value.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
            return Err(MultipartError::InvalidHeader);
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("content-disposition") {
            if std::mem::replace(&mut disposition, true) {
                return Err(MultipartError::DuplicateHeader);
            }
            (part.name, part.filename) =
                parse_disposition(value).ok_or(MultipartError::InvalidDisposition)?;
            if part
                .name
                .as_ref()
                .is_some_and(|name| name.len() > options.max_name_length)
            {
                return Err(MultipartError::NameTooLong(options.max_name_length));
            }
        } else if name.eq_ignore_ascii_case("content-type") {
            if std::mem::replace(&mut content_type, true) {
                return Err(MultipartError::DuplicateHeader);
            }
            part.content_type = value.parse().ok();
        } else if name.eq_ignore_ascii_case("content-transfer-encoding") {
            if std::mem::replace(&mut encoding, true) {
                return Err(MultipartError::DuplicateHeader);
            }
            // With these the content is there as it is.
            decoded = ["binary", "8bit", "7bit"]
                .iter()
                .any(|plain| value.eq_ignore_ascii_case(plain));
        }
    }
    if !decoded {
        return Err(MultipartError::UnsupportedTransferEncoding(part.name));
    }
    Ok(part)
}

/// If this can be the name of a header or of a parameter.
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// The `name` and the `filename` of `form-data`.
///
/// `filename*` must not be sent with it according to RFC 7578, and is passed
/// over like any other parameter.
fn parse_disposition(value: &str) -> Option<(Option<String>, Option<String>)> {
    let kind = value.split(';').next()?;
    if !kind
        .trim_end_matches([' ', '\t'])
        .eq_ignore_ascii_case("form-data")
    {
        return None;
    }
    let (mut name, mut filename) = (None, None);
    let mut rest = &value[kind.len()..];
    while let Some(parameter) = rest.strip_prefix(';') {
        let parameter = parameter.trim_start_matches([' ', '\t']);
        if parameter.is_empty() {
            break;
        }
        let (key, value) = parameter.split_once('=')?;
        if !is_token(key) {
            return None;
        }
        let (value, after) = match value.strip_prefix('"') {
            Some(value) => unquote(value)?,
            None => {
                let (value, after) = value.split_at(value.find(';').unwrap_or(value.len()));
                let value = value.trim_end_matches([' ', '\t']);
                if value.is_empty() || value.contains('"') {
                    return None;
                }
                (value.to_string(), after)
            }
        };
        rest = after.trim_start_matches([' ', '\t']);
        if !rest.is_empty() && !rest.starts_with(';') {
            return None;
        }
        let known = if key.eq_ignore_ascii_case("name") {
            &mut name
        } else if key.eq_ignore_ascii_case("filename") {
            &mut filename
        } else {
            continue;
        };
        if known.replace(value).is_some() {
            return None;
        }
    }
    Some((name, filename))
}

/// Reads a string behind its opening quote. Returns it and what follows the
/// closing one.
///
/// Browsers write a quote and the ends of a line as `%22`, `%0D` and `%0A`, and
/// leave every other percent sign as it is. Other clients put a backslash before
/// a quote or a backslash. Before anything else it is a backslash, as in the
/// paths that old browsers send.
fn unquote(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut rest = text;
    loop {
        let (plain, special) = rest.split_at(rest.find(['"', '\\', '%'])?);
        value.push_str(plain);
        let (char, len) = match special.as_bytes() {
            [b'"', ..] => return Some((value, &special[1..])),
            [b'\\', char @ (b'"' | b'\\'), ..] => (*char, 2),
            [b'%', b'2', b'2', ..] => (b'"', 3),
            [b'%', b'0', b'd' | b'D', ..] => (b'\r', 3),
            [b'%', b'0', b'a' | b'A', ..] => (b'\n', 3),
            [char, ..] => (*char, 1),
            [] => return None,
        };
        value.push(char::from(char));
        rest = &special[len..];
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };

    use super::*;

    /// Hands out no more than `chunk` bytes at a time.
    struct Chunks<'a> {
        body: &'a [u8],
        chunk: usize,
    }

    impl AsyncRead for Chunks<'_> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            let len = self.chunk.min(self.body.len()).min(buf.len());
            let (now, later) = self.body.split_at(len);
            buf[..len].copy_from_slice(now);
            self.body = later;
            Poll::Ready(Ok(len))
        }
    }

    #[derive(Debug, PartialEq)]
    enum Failure {
        Multipart(MultipartError),
        TooLarge,
    }

    type Parts = Vec<(Part, Vec<u8>)>;

    async fn read_chunks(
        body: &[u8],
        boundary: &str,
        chunk: usize,
        options: MultipartOptions,
    ) -> Result<Parts, ParseRequestError> {
        let mut reader = MultipartReader::new(Chunks { body, chunk }, boundary, options)?;
        let mut parts = Vec::new();
        while let Some(part) = reader.next_part().await? {
            let mut content = Vec::new();
            while let Some(chunk) = reader.chunk().await? {
                content.extend_from_slice(chunk);
            }
            parts.push((part, content));
            // Reading on after the end of a part does nothing.
            assert!(reader.chunk().await?.is_none());
        }
        assert!(reader.next_part().await?.is_none());
        Ok(parts)
    }

    /// Reads a body whole and in chunks of every length, which must not make a
    /// difference.
    async fn read_with(body: &[u8], options: MultipartOptions) -> Result<Parts, Failure> {
        let mut first = None;
        for chunk in (1..=body.len().min(300)).chain([usize::MAX]) {
            let result = match read_chunks(body, "part", chunk, options).await {
                Ok(parts) => Ok(parts),
                Err(ParseRequestError::InvalidMultipart(err)) => Err(Failure::Multipart(err)),
                Err(ParseRequestError::PayloadTooLarge(_)) => Err(Failure::TooLarge),
                Err(err) => panic!("{err:?}"),
            };
            match &first {
                None => first = Some(result),
                Some(first) => assert_eq!(&result, first, "{chunk}"),
            }
        }
        first.unwrap()
    }

    async fn read(body: impl AsRef<[u8]>) -> Result<Parts, Failure> {
        read_with(body.as_ref(), MultipartOptions::default()).await
    }

    fn named(name: &str) -> Part {
        Part {
            name: Some(name.to_string()),
            ..Part::default()
        }
    }

    const A: &str = "Content-Disposition: form-data; name=\"a\"\r\n";

    #[tokio::test]
    async fn test_parts() {
        let body = concat!(
            "a preamble\r\n--other\r\n--par\r\n",
            "--part \t\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\none\r\n",
            "--part\r\ncontent-DISPOSITION:form-data;filename=b.txt; name=b\r\n",
            "Content-Type: Text/plain; charset=utf-8\r\nX-Other: 1\r\n\r\n",
            "\r\n--par\r\n-\r\r\n--part-less--\r\n",
        );
        // `--part-less` has the delimiter at its start.
        assert_eq!(
            read(body).await,
            Err(Failure::Multipart(MultipartError::InvalidDelimiter))
        );

        let body = body.replace(
            "--part-less--",
            "-- part\r\n\r\n\r\n--part--\r\n--part\r\nepilogue",
        );
        let parts = read(body).await.unwrap();
        assert_eq!(
            parts,
            [
                (named("a"), b"one".to_vec()),
                (
                    Part {
                        name: Some("b".to_string()),
                        filename: Some("b.txt".to_string()),
                        content_type: Some(mime::TEXT_PLAIN_UTF_8),
                    },
                    b"\r\n--par\r\n-\r\r\n-- part\r\n\r\n".to_vec()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn test_empty_parts() {
        assert_eq!(read("--part--").await, Ok(vec![]));
        assert_eq!(
            read(format!("--part\r\n{A}\r\n\r\n--part--")).await,
            Ok(vec![(named("a"), vec![])])
        );
        assert_eq!(
            read("--part\r\n\r\nno headers\r\n--part--").await,
            Ok(vec![(Part::default(), b"no headers".to_vec())])
        );
    }

    /// Larger than the buffer, with something like a delimiter everywhere.
    #[tokio::test]
    async fn test_large_content() {
        let content = b"\r\n--par\r\r\n-\r\n--pari".repeat(5000);
        let mut body = format!("--part\r\n{A}\r\n").into_bytes();
        body.extend_from_slice(&content);
        body.extend_from_slice(b"\r\n--part--");
        for chunk in [1, 7, 1000, CHUNK - 1, CHUNK, usize::MAX] {
            let body = Chunks { body: &body, chunk };
            let mut reader =
                MultipartReader::new(body, "part", MultipartOptions::default()).unwrap();
            reader.next_part().await.unwrap().unwrap();
            let mut read = Vec::new();
            while let Some(chunk) = reader.chunk().await.unwrap() {
                read.extend_from_slice(chunk);
            }
            assert!(read == content);
            assert_eq!(reader.buffer.len(), CHUNK);
        }
    }

    #[tokio::test]
    async fn test_a_part_that_is_not_read() {
        let body = format!("--part\r\n{A}\r\nskipped\r\n--part\r\n{A}\r\nread\r\n--part--");
        for chunk in 1..=body.len() {
            let body = Chunks {
                body: body.as_bytes(),
                chunk,
            };
            let mut reader =
                MultipartReader::new(body, "part", MultipartOptions::default()).unwrap();
            reader.next_part().await.unwrap().unwrap();
            reader.next_part().await.unwrap().unwrap();
            assert_eq!(reader.content(4).await.unwrap(), b"read");
            assert!(reader.next_part().await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn test_cut_short() {
        let body = format!("--part\r\n{A}\r\none\r\n--part--");
        for len in 0..body.len() {
            assert_eq!(
                read(&body[..len]).await,
                Err(Failure::Multipart(MultipartError::Incomplete)),
                "{len}"
            );
        }
        assert!(read(&body).await.is_ok());
    }

    #[tokio::test]
    async fn test_malformed() {
        use MultipartError::*;
        for (headers, expected) in [
            ("no colon", InvalidHeader),
            (": no name", InvalidHeader),
            ("a b: 1", InvalidHeader),
            ("a: 1\r\n folded", InvalidHeader),
            ("a: 1\rb: 2", InvalidHeader),
            ("a: 1\nb: 2", InvalidHeader),
            ("a: \0", InvalidHeader),
            ("Content-Disposition: attachment", InvalidDisposition),
            ("Content-Disposition:", InvalidDisposition),
            ("Content-Disposition: form-data; name", InvalidDisposition),
            ("Content-Disposition: form-data; name=", InvalidDisposition),
            (
                "Content-Disposition: form-data; name=\"a",
                InvalidDisposition,
            ),
            (
                "Content-Disposition: form-data; name=\"a\\\"",
                InvalidDisposition,
            ),
            (
                "Content-Disposition: form-data; name=\"a\"b",
                InvalidDisposition,
            ),
            (
                "Content-Disposition: form-data; name=a; name=b",
                InvalidDisposition,
            ),
            (
                "Content-Disposition: form-data\r\ncontent-disposition: form-data",
                DuplicateHeader,
            ),
            ("Content-Type: a/b\r\nContent-Type: a/b", DuplicateHeader),
            (
                "Content-Transfer-Encoding: 8bit\r\ncontent-transfer-encoding: 8bit",
                DuplicateHeader,
            ),
        ] {
            assert_eq!(
                read(format!("--part\r\n{headers}\r\n\r\n\r\n--part--")).await,
                Err(Failure::Multipart(expected)),
                "{headers:?}"
            );
        }
        for line in ["-", "x", "-x", "\r", "\rx", " --", "\n"] {
            assert_eq!(
                read(format!("--part{line}xx\r\n\r\n\r\n--part--")).await,
                Err(Failure::Multipart(InvalidDelimiter)),
                "{line:?}"
            );
        }
        assert_eq!(
            read(b"--part\r\na: \xff\r\n\r\n\r\n--part--").await,
            Err(Failure::Multipart(InvalidHeader))
        );
    }

    #[tokio::test]
    async fn test_transfer_encoding() {
        let body = |headers: String| format!("--part\r\n{headers}\r\n\r\nYQ==\r\n--part--");
        const NAME: &str = "Content-Disposition: form-data; name=\"a\"";
        for plain in ["binary", "8bit", "7bit", "Binary", "8BIT"] {
            let parts = read(body(format!(
                "{NAME}\r\nContent-Transfer-Encoding: {plain}"
            )))
            .await;
            assert_eq!(parts, Ok(vec![(named("a"), b"YQ==".to_vec())]), "{plain}");
        }
        for encoding in ["base64", "BASE64", "quoted-printable", "x-other", ""] {
            let header = format!("content-transfer-encoding: {encoding}");
            for (headers, name) in [
                (format!("{NAME}\r\n{header}"), Some("a".to_string())),
                (format!("{header}\r\n{NAME}"), Some("a".to_string())),
                (header, None),
            ] {
                assert_eq!(
                    read(body(headers)).await,
                    Err(Failure::Multipart(
                        MultipartError::UnsupportedTransferEncoding(name)
                    ))
                );
            }
        }
    }

    #[tokio::test]
    async fn test_boundary() {
        let longest = "b".repeat(70);
        for boundary in ["a", "a b", "=_'()+,./:?", &longest] {
            let body = format!("--{boundary}\r\n\r\nx\r\n--{boundary}--");
            let parts = read_chunks(body.as_bytes(), boundary, 1, MultipartOptions::default())
                .await
                .unwrap();
            assert_eq!(parts.len(), 1);
        }
        for boundary in ["", "a ", "a\r\n", "\0", &"b".repeat(71)] {
            assert!(matches!(
                read_chunks(b"", boundary, 1, MultipartOptions::default()).await,
                Err(ParseRequestError::InvalidMultipart(
                    MultipartError::InvalidBoundary
                ))
            ));
        }
    }

    #[test]
    fn test_disposition() {
        for (value, name, filename) in [
            ("form-data", None, None),
            ("Form-Data ; NAME=\"a\" ; ", Some("a"), None),
            ("form-data; name=\"\"", Some(""), None),
            ("form-data; name=a b ;x=y", Some("a b"), None),
            ("form-data; name=\"a;b=c\"", Some("a;b=c"), None),
            (
                "form-data; name=\"\u{e4}\u{1f600}\"",
                Some("\u{e4}\u{1f600}"),
                None,
            ),
            // How browsers write a quote and the end of a line.
            (
                "form-data; name=\"%22%0D%0a%41%\"",
                Some("\"\r\n%41%"),
                None,
            ),
            // How other clients write a quote and a backslash.
            ("form-data; name=\"\\\"a\\\\\"", Some("\"a\\"), None),
            (
                "form-data; name=a; filename=\"C:\\dir\\a.txt\"",
                Some("a"),
                Some("C:\\dir\\a.txt"),
            ),
            (
                "form-data; name=a; filename=\"b\"; filename*=UTF-8''c",
                Some("a"),
                Some("b"),
            ),
        ] {
            let expected = (name.map(String::from), filename.map(String::from));
            assert_eq!(parse_disposition(value), Some(expected), "{value}");
        }
        assert_eq!(parse_disposition("form-data; name = \"a\""), None);
    }

    /// Reads a body that is exactly at a limit, and then with the limit one less.
    async fn at_and_past(
        body: &str,
        at: usize,
        limit: fn(MultipartOptions, usize) -> MultipartOptions,
        expected: Failure,
    ) {
        let options = |at| limit(MultipartOptions::default(), at);
        assert!(read_with(body.as_bytes(), options(at)).await.is_ok());
        assert_eq!(
            read_with(body.as_bytes(), options(at - 1)).await,
            Err(expected)
        );
    }

    #[tokio::test]
    async fn test_limits() {
        use Failure::*;
        use MultipartError::*;

        let body = format!("--part\r\n{A}\r\none\r\n--part\r\n{A}\r\nthree\r\n--part--");
        at_and_past(
            &body,
            2,
            MultipartOptions::max_num_parts,
            Multipart(TooManyParts(1)),
        )
        .await;
        at_and_past(&body, 5, MultipartOptions::max_file_size, TooLarge).await;
        // Without the end of the last line.
        at_and_past(
            &body,
            A.len() - 2,
            MultipartOptions::max_header_size,
            Multipart(HeadersTooLarge(A.len() - 3)),
        )
        .await;

        let body = format!("--part\r\n{A}A: 1\r\nB: 2\r\n\r\n\r\n--part--");
        at_and_past(
            &body,
            3,
            MultipartOptions::max_num_headers,
            Multipart(TooManyHeaders(2)),
        )
        .await;

        let body = format!(
            "--part\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n\r\n--part--",
            "n".repeat(100)
        );
        at_and_past(
            &body,
            100,
            MultipartOptions::max_name_length,
            Multipart(NameTooLong(99)),
        )
        .await;

        at_and_past(
            &format!("{}\r\n--part--", "p".repeat(100)),
            100,
            MultipartOptions::max_header_size,
            Multipart(PreambleTooLarge(99)),
        )
        .await;
        at_and_past(
            &format!("--part{}\r\n\r\n\r\n--part--", " ".repeat(100)),
            100,
            MultipartOptions::max_header_size,
            Multipart(InvalidDelimiter),
        )
        .await;
    }

    /// Headers that never end are refused before the buffer grows past the
    /// limit.
    #[tokio::test]
    async fn test_endless_headers() {
        let mut body = b"--part\r\nA: ".to_vec();
        body.resize(1024 * 1024, b'a');
        let options = MultipartOptions::default();
        let mut reader = MultipartReader::new(&body[..], "part", options).unwrap();
        assert!(matches!(
            reader.next_part().await,
            Err(ParseRequestError::InvalidMultipart(
                MultipartError::HeadersTooLarge(_)
            ))
        ));
        assert!(reader.buffer.len() <= options.max_header_size + 2 * CHUNK);
    }
}
