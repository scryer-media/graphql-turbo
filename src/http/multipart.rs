// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "tempfile")]
use std::io;
use std::{fmt, sync::Arc};

use graphql_turbo_value::json::Reader;
use serde_core::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};

use super::{MultipartOptions, RequestOptions, body::within, multipart_reader::MultipartReader};
#[cfg(feature = "tempfile")]
use crate::types::{FileWriter, UploadFile};
use crate::{BatchRequest, MultipartError, ParseRequestError, UploadValue, hash::HashMap};

pub(super) async fn receive_batch_multipart(
    body: super::DynBody<'_>,
    boundary: &str,
    request_opts: &RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    receive(
        body,
        boundary,
        request_opts,
        #[cfg(feature = "tempfile")]
        tempfile::tempfile,
    )
    .await
}

/// `open` makes the file that the uploaded files are written to.
async fn receive(
    body: super::DynBody<'_>,
    boundary: &str,
    request_opts: &RequestOptions,
    #[cfg(feature = "tempfile")] open: fn() -> io::Result<std::fs::File>,
) -> Result<BatchRequest, ParseRequestError> {
    let opts = request_opts.multipart;
    let mut multipart = MultipartReader::new(body, boundary, opts)?;
    // The limit of a part holds for those of JSON as well.
    let max_json_size = opts
        .max_file_size
        .map_or(request_opts.max_json_size, |max| {
            max.min(request_opts.max_json_size)
        });

    let mut request = None;
    let mut map: Option<FilesMap> = None;
    let mut files = Vec::new();
    // All files of a request are in one, one after the other.
    #[cfg(feature = "tempfile")]
    let mut contents: Option<FileWriter> = None;
    #[cfg(not(feature = "tempfile"))]
    let mut kept = 0;

    while let Some(part) = multipart.next_part().await? {
        match part.name.as_deref() {
            Some(name @ ("operations" | "map"))
                if (name == "map" && map.is_some())
                    || (name == "operations" && request.is_some()) =>
            {
                return Err(MultipartError::DuplicatePart(name.into()).into());
            }
            Some("operations") => {
                // A part can have a content type of its own.
                if let Some(content_type) = &part.content_type
                    && content_type.type_() == mime::MULTIPART
                {
                    return Err(MultipartError::NestedRequest.into());
                }
                let body = multipart.content(max_json_size).await?;
                request = Some(super::parse_batch(&body, request_opts)?);
            }
            Some("map") => {
                let body = multipart.content(max_json_size).await?;
                map = Some(read_map(&body, request_opts)?);
            }
            _ => {
                if let Some(filename) = part.filename {
                    let name = part.name.ok_or(MultipartError::UnmappedFile(None))?;
                    if let Some(max) = opts.max_num_files
                        && files.len() >= max
                    {
                        return Err(ParseRequestError::TooManyFiles(max));
                    }
                    // Clients send the map before the files, so one that has no place
                    // in the request is refused before it is read.
                    let place = match &mut map {
                        Some(map) => (Some(take_paths(map, &name)?), name),
                        None => (None, name),
                    };
                    let content_type = part.content_type.map(|mime| mime.to_string());

                    #[cfg(feature = "tempfile")]
                    let content = {
                        let contents = match &mut contents {
                            Some(contents) => contents,
                            None => {
                                let new = FileWriter::new(open).await;
                                contents.insert(new.map_err(ParseRequestError::UploadStorage)?)
                            }
                        };
                        let start = contents.len();
                        while let Some(chunk) = multipart.chunk().await? {
                            if let Some(max) = opts.max_upload_size
                                && chunk.len() as u64 > (max as u64).saturating_sub(contents.len())
                            {
                                return Err(ParseRequestError::PayloadTooLarge(max));
                            }
                            let written = contents.write(chunk).await;
                            written.map_err(ParseRequestError::UploadStorage)?;
                        }
                        (start, contents.len() - start)
                    };

                    #[cfg(not(feature = "tempfile"))]
                    let content = {
                        let limits = [opts.max_upload_memory, opts.max_upload_size];
                        let max = limits.into_iter().flatten().min();
                        keep_in_memory(&mut multipart, &mut kept, max).await?
                    };

                    files.push((place, filename, content_type, content));
                }
            }
        }
    }

    let mut request: BatchRequest = request.ok_or(ParseRequestError::MissingOperatorsPart)?;
    let mut map = map.ok_or(ParseRequestError::MissingMapPart)?;
    #[cfg(feature = "tempfile")]
    let contents = match contents {
        Some(contents) => {
            let file = contents.finish().await;
            Some(file.map_err(ParseRequestError::UploadStorage)?)
        }
        None => None,
    };

    for ((var_paths, part), filename, content_type, content) in files {
        let var_paths = match var_paths {
            Some(paths) => paths,
            // The map was not there yet when the file was.
            None => take_paths(&mut map, &part)?,
        };
        #[cfg(feature = "tempfile")]
        let content = {
            let Some(contents) = &contents else { continue };
            let (start, len) = content;
            UploadFile::part(contents.clone(), start, len)
        };
        let upload = Arc::new(UploadValue {
            filename,
            content_type,
            content,
        });

        for path in var_paths {
            if !set_upload(&mut request, &path, &upload) {
                return Err(MultipartError::UnknownMapPath { part, path }.into());
            }
        }
    }

    let missing = map
        .into_iter()
        .filter_map(|(name, paths)| paths.map(|_| name))
        .min();
    if let Some(name) = missing {
        return Err(ParseRequestError::MissingFile(name));
    }

    Ok(request)
}

/// Puts a file where a path of the map leads, if there is a variable.
fn set_upload(request: &mut BatchRequest, path: &str, upload: &Arc<UploadValue>) -> bool {
    let (request, path) = match request {
        BatchRequest::Single(request) => (request, path),
        BatchRequest::Batch(requests) => {
            let Some((idx, path)) = path.split_once('.') else {
                return false;
            };
            let Some(request) = idx
                .parse()
                .ok()
                .and_then(|idx: usize| requests.get_mut(idx))
            else {
                return false;
            };
            (request, path)
        }
    };
    request.set_upload(path, upload.clone())
}

/// Reads the file of this part. `kept` is the size of all files that are in memory,
/// which is not to be more than `max`.
#[cfg(any(test, not(feature = "tempfile")))]
async fn keep_in_memory<R: futures_util::AsyncRead + Unpin>(
    multipart: &mut MultipartReader<R>,
    kept: &mut usize,
    max: Option<usize>,
) -> Result<bytes::Bytes, ParseRequestError> {
    let mut content = Vec::new();
    while let Some(chunk) = multipart.chunk().await? {
        *kept = kept.saturating_add(chunk.len());
        if let Some(max) = max
            && *kept > max
        {
            return Err(ParseRequestError::PayloadTooLarge(max));
        }
        content.extend_from_slice(chunk);
    }
    // It is there for as long as the request is, without the room to grow.
    content.shrink_to_fit();
    Ok(content.into())
}

/// The paths of the variables for each file, by the name of its part. They are gone
/// once the file is there.
type FilesMap = HashMap<String, Option<Vec<String>>>;

fn take_paths(map: &mut FilesMap, name: &str) -> Result<Vec<String>, MultipartError> {
    match map.get_mut(name) {
        Some(paths) => paths
            .take()
            .ok_or_else(|| MultipartError::DuplicatePart(name.to_owned())),
        None => Err(MultipartError::UnmappedFile(Some(name.to_owned()))),
    }
}

fn read_map(body: &[u8], opts: &RequestOptions) -> Result<FilesMap, ParseRequestError> {
    let entries = Entries {
        opts: &opts.multipart,
        refusal: &mut None,
    };
    if let Some(map) = Reader::new(body, opts.max_json_values).and_then(|body| body.read(entries)) {
        return Ok(map);
    }
    read_map_or_say_why(body, opts)
}

/// Starts again to find out what is wrong with the map.
#[cold]
#[inline(never)]
fn read_map_or_say_why(body: &[u8], opts: &RequestOptions) -> Result<FilesMap, ParseRequestError> {
    let invalid = |err| ParseRequestError::InvalidFilesMap(Box::new(err));
    let body = within(body, opts, invalid)?;
    // The error of a visitor is one of the JSON library, which has no place for
    // this one.
    let mut refusal = None;
    let entries = Entries {
        opts: &opts.multipart,
        refusal: &mut refusal,
    };
    body.read(entries).map_err(|e| match refusal {
        Some(err) => err.into(),
        None => invalid(e),
    })
}

/// Reads the map, and stops at its limits and at a name that is there again.
struct Entries<'a> {
    opts: &'a MultipartOptions,
    refusal: &'a mut Option<MultipartError>,
}

impl<'de> Visitor<'de> for Entries<'_> {
    type Value = FilesMap;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the paths of each file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<FilesMap, A::Error> {
        let mut map = FilesMap::default();
        while let Some(name) = access.next_key::<String>()? {
            if map.contains_key(&name) {
                *self.refusal = Some(MultipartError::DuplicateMapEntry(name));
                return Err(A::Error::custom(""));
            }
            if map.len() == self.opts.max_num_map_entries {
                *self.refusal = Some(MultipartError::TooManyMapEntries(
                    self.opts.max_num_map_entries,
                ));
                return Err(A::Error::custom(""));
            }
            let paths = access.next_value_seed(Paths {
                max: self.opts.max_num_map_paths,
                refusal: self.refusal,
            })?;
            map.insert(name, Some(paths));
        }
        Ok(map)
    }
}

struct Paths<'a> {
    max: usize,
    refusal: &'a mut Option<MultipartError>,
}

impl<'de> DeserializeSeed<'de> for Paths<'_> {
    type Value = Vec<String>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<String>, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Paths<'_> {
    type Value = Vec<String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of paths")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Vec<String>, A::Error> {
        let mut paths = Vec::new();
        while let Some(path) = access.next_element()? {
            if paths.len() == self.max {
                *self.refusal = Some(MultipartError::TooManyMapPaths(self.max));
                return Err(A::Error::custom(""));
            }
            paths.push(path);
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ways to read the map are the same.
    #[test]
    fn the_map_of_the_files() {
        let options = MultipartOptions::default()
            .max_num_map_entries(2)
            .max_num_map_paths(2);
        let opts = RequestOptions::default()
            .multipart(options)
            .max_json_values(6);
        for (json, expected) in [
            ("{}", "{}"),
            (
                r#" { "0" : [ "variables.a" ] } "#,
                r#"{"0": Some(["variables.a"])}"#,
            ),
            (r#"{"\u0030":["a\n","b"]}"#, r#"{"0": Some(["a\n", "b"])}"#),
            (r#"{"0":["a"],"0":["b"]}"#, "DuplicateMapEntry"),
            (r#"{"0":[],"1":[],"2":[]}"#, "TooManyMapEntries"),
            (r#"{"0":["a","b","c"]}"#, "TooManyMapPaths"),
            (r#"{"0":["a","b"],"1":["a","b"]}"#, "TooManyValues"),
            ("[]", "InvalidFilesMap"),
            (r#"{"0":"a"}"#, "InvalidFilesMap"),
            (r#"{"0":[1]}"#, "InvalidFilesMap"),
            (r#"{"0":["a"]"#, "InvalidFilesMap"),
            (r#"{"0":["a"]} x"#, "InvalidFilesMap"),
        ] {
            let both =
                [read_map, read_map_or_say_why].map(|read| match read(json.as_bytes(), &opts) {
                    Ok(map) => format!("{map:?}"),
                    Err(err) => format!("{err:?}"),
                });
            assert_eq!(both[0], both[1], "{json}");
            assert!(both[0].contains(expected), "{json}: {}", both[0]);
            assert_eq!(
                read_map(json.as_bytes(), &opts).is_ok(),
                expected.starts_with('{')
            );
        }
    }

    #[cfg(feature = "tempfile")]
    use crate::types::FILE_BUFFER;

    /// Reads all parts of three files, and says how much of the body was read.
    async fn keep(max: Option<usize>) -> (Result<Vec<usize>, ParseRequestError>, usize) {
        let part = format!(
            "--part\r\nContent-Disposition: form-data; name=\"0\"; filename=\"a\"\r\n\r\n{}\r\n",
            "x".repeat(100_000)
        );
        let body = format!("{}--part--", part.repeat(3));
        let mut unread = body.as_bytes();
        let options = MultipartOptions::default();
        let mut multipart = MultipartReader::new(&mut unread, "part", options).unwrap();
        let (mut kept, mut sizes) = (0, Vec::new());
        let result = loop {
            match multipart.next_part().await {
                Ok(Some(_)) => {}
                Ok(None) => break Ok(sizes),
                Err(err) => break Err(err),
            }
            match keep_in_memory(&mut multipart, &mut kept, max).await {
                Ok(content) => {
                    sizes.push(content.len());
                    // Nothing is left of the room that it grew into.
                    assert_eq!(Vec::from(content).capacity(), 100_000);
                }
                Err(err) => break Err(err),
            }
        };
        drop(multipart);
        (result, body.len() - unread.len())
    }

    #[tokio::test]
    async fn test_files_in_memory_have_a_limit_together() {
        for max in [None, Some(300_000)] {
            assert_eq!(keep(max).await.0.unwrap(), [100_000; 3]);
        }
        assert!(matches!(
            keep(Some(299_999)).await.0,
            Err(ParseRequestError::PayloadTooLarge(299_999))
        ));
        // What follows is not read.
        let (result, read) = keep(Some(100_000)).await;
        assert!(matches!(
            result,
            Err(ParseRequestError::PayloadTooLarge(100_000))
        ));
        assert!(read < 150_000, "{read}");
    }

    /// Neither a file that cannot be made nor one that cannot be written to is the
    /// fault of the client, which is not told what happened.
    #[cfg(feature = "tempfile")]
    #[tokio::test]
    async fn test_files_that_cannot_be_stored() {
        use std::error::Error;

        fn no_file() -> io::Result<std::fs::File> {
            Err(io::Error::other("no space in /secret"))
        }

        /// Nothing can be written to this one.
        fn read_only() -> io::Result<std::fs::File> {
            std::fs::File::open(std::env::current_exe()?)
        }

        // One is written once all is read, the other one before that.
        for size in [1, 8 * FILE_BUFFER] {
            let parts = [
                (
                    "\"operations\"",
                    r#"{"query":"{ a }","variables":{"f":null}}"#,
                ),
                ("\"map\"", r#"{"0":["variables.f"]}"#),
                ("\"0\"; filename=\"a\"", &*"x".repeat(size)),
            ]
            .map(|(name, content)| {
                format!(
                    "--part\r\nContent-Disposition: form-data; name={name}\r\n\r\n{content}\r\n"
                )
            });
            let body = parts.concat() + "--part--";
            let options = RequestOptions::default();
            let whole = std::pin::pin!(body.as_bytes());
            let stored = receive(whole, "part", &options, tempfile::tempfile).await;
            assert!(stored.is_ok());
            for open in [no_file, read_only] {
                let result = receive(std::pin::pin!(body.as_bytes()), "part", &options, open).await;
                let err = result.unwrap_err();
                assert!(
                    matches!(err, ParseRequestError::UploadStorage(_)),
                    "{err:?}"
                );
                let cause = err.source().unwrap().to_string();

                let response = err.to_response(crate::http::ResponseFormat::GraphqlResponse);
                assert_eq!(response.http_status(), 500);
                let error = &response.errors[0];
                assert_eq!(error.code, Some(crate::ErrorCode::UploadStorageFailed));
                assert_eq!(error.message, "The server could not store the files");
                let sent = String::from_utf8(response.to_json().into()).unwrap();
                assert!(!sent.contains(&cause), "{sent}");
            }
        }
    }
}
