// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(all(feature = "resolvers", feature = "multipart"))]

use futures_util::AsyncReadExt;
use graphql_turbo::{
    BatchRequest, MultipartError, ParseRequestError, Schema, Upload,
    http::{MultipartOptions, RequestOptions, receive_batch_body},
    *,
};

/// Builds a body as a browser does.
fn body(parts: &[(&str, Option<(&str, &str)>, &str)]) -> String {
    let mut body = String::new();
    for (name, file, content) in parts {
        body.push_str("------WebKitFormBoundary7MA4YWxkTrZu0gW\r\n");
        body.push_str(&format!("Content-Disposition: form-data; name=\"{name}\""));
        if let Some((filename, content_type)) = file {
            body.push_str(&format!(
                "; filename=\"{filename}\"\r\nContent-Type: {content_type}"
            ));
        }
        body.push_str(&format!("\r\n\r\n{content}\r\n"));
    }
    body.push_str("------WebKitFormBoundary7MA4YWxkTrZu0gW--\r\n");
    body
}

async fn receive(
    body: &str,
    options: MultipartOptions,
) -> std::result::Result<BatchRequest, ParseRequestError> {
    receive_batch_body(
        Some("multipart/form-data; boundary=----WebKitFormBoundary7MA4YWxkTrZu0gW"),
        body.as_bytes(),
        RequestOptions::default().multipart(options),
    )
    .await
}

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

struct Mutation;

async fn describe(ctx: &Context<'_>, file: Upload) -> Result<String> {
    let value = file.value(ctx)?;
    let mut text = format!(
        "{} {} {} ",
        value.filename,
        value.content_type.as_deref().unwrap_or("-"),
        value.size()
    );
    value.into_async_read().read_to_string(&mut text).await?;
    Ok(text)
}

#[Object]
impl Mutation {
    async fn single_upload(&self, ctx: &Context<'_>, file: Upload) -> Result<String> {
        describe(ctx, file).await
    }

    async fn multiple_upload(&self, ctx: &Context<'_>, files: Vec<Upload>) -> Result<Vec<String>> {
        let mut texts = Vec::new();
        for file in files {
            texts.push(describe(ctx, file).await?);
        }
        Ok(texts)
    }
}

async fn answer(body: &str) -> serde_json::Value {
    let schema = Schema::new(Query, Mutation, EmptySubscription).unwrap();
    let request = receive(body, MultipartOptions::default()).await.unwrap();
    serde_json::to_value(schema.execute_batch(request).await).unwrap()
}

const SINGLE: &str = r#"{ "query": "mutation ($file: Upload!) { singleUpload(file: $file) }", "variables": { "file": null } }"#;
const LIST: &str = r#"{ "query": "mutation($files: [Upload!]!) { multipleUpload(files: $files) }", "variables": { "files": [null, null] } }"#;

/// The three examples of the GraphQL multipart request specification.
#[tokio::test]
async fn test_single_file() {
    let body = body(&[
        ("operations", None, SINGLE),
        ("map", None, r#"{ "0": ["variables.file"] }"#),
        (
            "0",
            Some(("a.txt", "text/plain")),
            "Alpha file content.\r\n",
        ),
    ]);
    assert_eq!(
        answer(&body).await,
        serde_json::json!({ "data": {
            "singleUpload": "a.txt text/plain 21 Alpha file content.\r\n"
        } })
    );
}

#[tokio::test]
async fn test_file_list() {
    let body = body(&[
        ("operations", None, LIST),
        (
            "map",
            None,
            r#"{ "0": ["variables.files.0"], "1": ["variables.files.1"] }"#,
        ),
        ("0", Some(("b.txt", "text/plain")), "Bravo file content."),
        ("1", Some(("c%22.txt", "text/html")), ""),
    ]);
    assert_eq!(
        answer(&body).await,
        serde_json::json!({ "data": { "multipleUpload": [
            "b.txt text/plain 19 Bravo file content.",
            "c\".txt text/html 0 ",
        ] } })
    );
}

#[tokio::test]
async fn test_batching() {
    let body = body(&[
        ("operations", None, &format!("[{SINGLE}, {LIST}]")),
        (
            "map",
            None,
            r#"{ "0": ["0.variables.file"], "1": ["1.variables.files.0"], "2": ["1.variables.files.1"] }"#,
        ),
        ("0", Some(("a.txt", "text/plain")), "Alpha"),
        ("1", Some(("b.txt", "text/plain")), "Bravo"),
        ("2", Some(("c.txt", "text/plain")), "Charlie"),
    ]);
    assert_eq!(
        answer(&body).await,
        serde_json::json!([
            { "data": { "singleUpload": "a.txt text/plain 5 Alpha" } },
            { "data": { "multipleUpload": [
                "b.txt text/plain 5 Bravo",
                "c.txt text/plain 7 Charlie",
            ] } },
        ])
    );
}

#[tokio::test]
async fn test_file_limits() {
    let body = body(&[
        ("operations", None, r#"{"query":"{a}"}"#),
        ("map", None, r#"{"0":[],"1":[]}"#),
        ("0", Some(("a", "text/plain")), "0123456789abcdef"),
        ("1", Some(("b", "text/plain")), "0123456789abcdef"),
    ]);
    let options = MultipartOptions::default;
    for options in [
        options().max_num_files(2),
        options().max_file_size(16),
        options().max_num_files(2).max_file_size(16),
    ] {
        assert!(receive(&body, options).await.is_ok());
    }
    for max in [0, 1] {
        assert!(matches!(
            receive(&body, options().max_num_files(max)).await,
            Err(ParseRequestError::TooManyFiles(limit)) if limit == max
        ));
    }
    assert!(matches!(
        receive(&body, options().max_file_size(15)).await,
        Err(ParseRequestError::PayloadTooLarge(15))
    ));
}

#[test]
fn test_default_limits() {
    let options = RequestOptions::default();
    assert_eq!(options.max_json_size, 16 << 20);
    assert_eq!(options.max_json_values, 250_000);
    let options = options.multipart;
    assert_eq!(options.max_file_size, Some(256 << 20));
    assert_eq!(options.max_num_files, Some(64));
    assert_eq!(options.max_upload_size, Some(1 << 30));
    assert_eq!(options.max_upload_memory, Some(64 << 20));

    let options = options
        .max_file_size(None)
        .max_num_files(None)
        .max_upload_memory(None);
    assert_eq!(options.max_file_size, None);
    assert_eq!(options.max_num_files, None);
    assert_eq!(options.max_upload_memory, None);
}

#[tokio::test]
async fn test_default_number_of_files() {
    let options = MultipartOptions::default;
    assert!(receive(&list_of_files(64, 64), options()).await.is_ok());
    let body = list_of_files(65, 65);
    assert!(matches!(
        receive(&body, options()).await,
        Err(ParseRequestError::TooManyFiles(64))
    ));
    assert!(receive(&body, options().max_num_files(None)).await.is_ok());
}

/// Wherever they are kept.
#[tokio::test]
async fn test_upload_size() {
    let body = list_of_files(3, 3);
    let options = MultipartOptions::default;
    let size = 3 * "file 0".len();
    for max in [Some(size), None] {
        assert!(receive(&body, options().max_upload_size(max)).await.is_ok());
    }
    assert!(matches!(
        receive(&body, options().max_upload_size(size - 1)).await,
        Err(ParseRequestError::PayloadTooLarge(max)) if max == size - 1
    ));
}

#[tokio::test]
async fn test_values_of_the_map() {
    let map = format!(
        r#"{{ "0": [{}] }}"#,
        vec![r#""variables.a""#; 500].join(",")
    );
    let body = body(&[
        ("operations", None, r#"{"query":"{a}"}"#),
        ("map", None, &map),
    ]);
    let content_type = "multipart/form-data; boundary=----WebKitFormBoundary7MA4YWxkTrZu0gW";
    let options = RequestOptions::default().max_json_values(400);
    assert!(matches!(
        receive_batch_body(Some(content_type), body.as_bytes(), options).await,
        Err(ParseRequestError::TooManyValues(400))
    ));
}

/// Only files that are kept in memory have a limit together.
#[tokio::test]
async fn test_upload_memory() {
    let body = list_of_files(3, 3);
    let options = MultipartOptions::default;
    let size = 3 * "file 0".len();
    assert!(
        receive(&body, options().max_upload_memory(size))
            .await
            .is_ok()
    );
    let past = receive(&body, options().max_upload_memory(size - 1)).await;
    if cfg!(feature = "tempfile") {
        assert!(past.is_ok());
        return;
    }
    let refusal = http::RequestRefusal::from(past.unwrap_err());
    let response = refusal.to_response().format(http::ResponseFormat::Json);
    assert_eq!(response.http_status(), 413);
    let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(
        json["errors"][0]["extensions"],
        serde_json::json!({ "code": "PAYLOAD_TOO_LARGE", "limit": size - 1 })
    );
}

#[tokio::test]
async fn test_batch_limits() {
    const BATCH: &str = r#"[{"query":"{a}"},{"query":"{a}"}]"#;
    let body = body(&[("operations", None, BATCH), ("map", None, "{}")]);
    let content_type = "multipart/form-data; boundary=----WebKitFormBoundary7MA4YWxkTrZu0gW";
    let receive = |options| receive_batch_body(Some(content_type), body.as_bytes(), options);
    let options = RequestOptions::default;
    assert!(receive(options().max_batch_size(2)).await.is_ok());
    assert!(matches!(
        receive(options().max_batch_size(1)).await,
        Err(ParseRequestError::BatchTooLarge(1))
    ));
    assert!(matches!(
        receive(options().allow_batch(false)).await,
        Err(ParseRequestError::UnsupportedBatch)
    ));
}

#[tokio::test]
async fn test_errors() {
    let receive_as = |content_type: &'static str| {
        receive_batch_body(
            Some(content_type),
            &b"--a b\r\nhunter2\r\n\r\n\r\n--a b--"[..],
            RequestOptions::default(),
        )
    };
    let err = receive_as("multipart/form-data").await.unwrap_err();
    assert!(matches!(
        err,
        ParseRequestError::InvalidMultipart(MultipartError::MissingBoundary)
    ));
    assert_eq!(
        err.to_string(),
        "Invalid multipart data: the content type has no boundary"
    );

    // A boundary may be quoted, and nothing of the body is in the error.
    let err = receive_as("multipart/form-data; boundary=\"a b\"")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ParseRequestError::InvalidMultipart(MultipartError::InvalidHeader)
    ));
    assert!(!format!("{err} {err:?}").contains("hunter2"));

    let only = |name, content| body(&[(name, None, content)]);
    assert!(matches!(
        receive(&only("map", "{}"), MultipartOptions::default()).await,
        Err(ParseRequestError::MissingOperatorsPart)
    ));
    assert!(matches!(
        receive(&only("operations", SINGLE), MultipartOptions::default()).await,
        Err(ParseRequestError::MissingMapPart)
    ));
    let missing = body(&[
        ("operations", None, SINGLE),
        ("map", None, r#"{ "0": ["variables.file"] }"#),
    ]);
    assert!(matches!(
        receive(&missing, MultipartOptions::default()).await,
        Err(ParseRequestError::MissingFile(name)) if name == "0"
    ));
}

/// Each part has one place in the request, and each place has one part.
#[tokio::test]
async fn test_parts_without_a_place() {
    const OPERATIONS: (&str, Option<(&str, &str)>, &str) = ("operations", None, LIST);
    const MAP: (&str, Option<(&str, &str)>, &str) = (
        "map",
        None,
        r#"{ "0": ["variables.files.0"], "1": ["variables.files.1"] }"#,
    );
    const TWICE: (&str, Option<(&str, &str)>, &str) = (
        "map",
        None,
        r#"{ "0": ["variables.files.0"], "\u0030": ["variables.files.1"] }"#,
    );
    let file = |name| (name, Some(("a", "text/plain")), "hunter2");
    let duplicate = "UPLOAD_DUPLICATE_PART";
    let unmapped = "UPLOAD_UNMAPPED_FILE";
    let missing = "UPLOAD_MISSING_FILE";
    for (parts, code, part) in [
        (vec![OPERATIONS, OPERATIONS], duplicate, "operations"),
        (vec![OPERATIONS, MAP, MAP], duplicate, "map"),
        (vec![OPERATIONS, TWICE], duplicate, "0"),
        (vec![OPERATIONS, MAP, file("0"), file("0")], duplicate, "0"),
        (vec![file("0"), file("0"), OPERATIONS, MAP], duplicate, "0"),
        (vec![file("0"), OPERATIONS, MAP, file("0")], duplicate, "0"),
        (vec![OPERATIONS, MAP, file("2")], unmapped, "2"),
        (vec![file("2"), OPERATIONS, MAP], unmapped, "2"),
        (vec![OPERATIONS, MAP, file("1")], missing, "0"),
        (vec![OPERATIONS, MAP, file("0")], missing, "1"),
        // What is no file has no place either.
        (
            vec![OPERATIONS, MAP, file("0"), ("1", None, "a")],
            missing,
            "1",
        ),
    ] {
        let err = receive(&body(&parts), MultipartOptions::default())
            .await
            .unwrap_err();
        assert!(!format!("{err} {err:?}").contains("hunter2"));
        let response = err.to_response(http::ResponseFormat::Json);
        assert_eq!(response.http_status(), 400);
        let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
        assert_eq!(
            json["errors"][0]["extensions"],
            serde_json::json!({ "code": code, "part": part }),
            "{parts:?}"
        );
    }

    let nameless = body(&[OPERATIONS, MAP, file("0")]).replace("name=\"0\"; ", "");
    let err = receive(&nameless, MultipartOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ParseRequestError::InvalidMultipart(MultipartError::UnmappedFile(None))
    ));

    // The order does not matter, and neither does a field that is no file.
    let body = body(&[
        file("1"),
        ("extra", None, "a"),
        MAP,
        ("extra", None, "b"),
        file("0"),
        OPERATIONS,
    ]);
    assert!(receive(&body, MultipartOptions::default()).await.is_ok());
}

/// Each path of the map leads to a variable of the request.
#[tokio::test]
async fn test_paths_to_no_variable() {
    let single = r#"{"query": "{ value }", "variables": {"files": [null], "of": {"a": null}}}"#;
    let batch = format!("[{single}, {single}]");
    let cases = [
        (single, "variables.files.0", true),
        (single, "variables.of.a", true),
        (single, "variables.file", false),
        (single, "variables.files.1", false),
        (single, "variables.files.x", false),
        (single, "variables.files.0.a", false),
        (single, "variables.of.b", false),
        (single, "variables", false),
        (single, "variables.", false),
        (single, "files.0", false),
        (single, "0.variables.files.0", false),
        (single, "", false),
        (&batch, "1.variables.files.0", true),
        (&batch, "2.variables.files.0", false),
        (&batch, "x.variables.files.0", false),
        (&batch, "variables.files.0", false),
        (&batch, "1", false),
        (&batch, "", false),
    ];
    for (operations, path, is_there) in cases {
        let first = if operations.starts_with('[') {
            "0."
        } else {
            ""
        };
        let map = serde_json::json!({ "0": [format!("{first}variables.of.a"), path] }).to_string();
        let operations = ("operations", None, operations);
        let file = ("0", Some(("a", "text/plain")), "hunter2");
        for parts in [
            [operations, ("map", None, map.as_str()), file],
            [file, ("map", None, map.as_str()), operations],
        ] {
            let result = receive(&body(&parts), MultipartOptions::default()).await;
            let Err(err) = result else {
                assert!(is_there, "{path}");
                continue;
            };
            assert!(!is_there, "{path}: {err}");
            let ParseRequestError::InvalidMultipart(MultipartError::UnknownMapPath {
                part,
                path: refused,
            }) = &err
            else {
                panic!("{path}: {err:?}");
            };
            assert_eq!((part.as_str(), refused.as_str()), ("0", path));
            let response = err.to_response(http::ResponseFormat::Json);
            assert_eq!(response.http_status(), 400);
            let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
            assert_eq!(
                json["errors"][0]["extensions"],
                serde_json::json!({ "code": "UPLOAD_MALFORMED", "part": "0" })
            );
        }
    }
}

#[tokio::test]
async fn test_encoded_file() {
    let file = [
        ("operations", None, SINGLE),
        ("map", None, r#"{ "0": ["variables.file"] }"#),
        ("0", Some(("a", "text/plain")), "aGVsbG8="),
    ];
    let body = body(&file).replace(
        "Content-Type: text/plain",
        "Content-Type: text/plain\r\nContent-Transfer-Encoding: base64",
    );
    let err = receive(&body, MultipartOptions::default())
        .await
        .unwrap_err();
    let refusal = http::RequestRefusal::from(err);
    let response = refusal.to_response().format(http::ResponseFormat::Json);
    assert_eq!(response.http_status(), 400);
    let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(
        json["errors"][0]["extensions"],
        serde_json::json!({ "code": "UPLOAD_ENCODING_NOT_SUPPORTED", "part": "0" })
    );
}

/// The parts that are JSON have a limit of their own, which a file does not have.
#[tokio::test]
async fn test_json_limit() {
    let map = r#"{ "0": ["variables.file"] }"#;
    let file = "x".repeat(4096);
    let body = body(&[
        ("operations", None, SINGLE),
        ("map", None, map),
        ("0", Some(("a", "text/plain")), &file),
    ]);
    let larger = SINGLE.len().max(map.len());
    for (max, fits) in [(larger, true), (larger - 1, false)] {
        let result = receive_batch_body(
            Some("multipart/form-data; boundary=----WebKitFormBoundary7MA4YWxkTrZu0gW"),
            body.as_bytes(),
            RequestOptions::default().max_json_size(max),
        )
        .await;
        match result {
            Ok(_) => assert!(fits),
            Err(ParseRequestError::PayloadTooLarge(limit)) => assert!(!fits && limit == max),
            Err(err) => panic!("{err}"),
        }

        let json = format!("{:<larger$}", r#"{"query":"{ value }"}"#);
        let result = receive_batch_body(
            Some("application/json"),
            json.as_bytes(),
            RequestOptions::default().max_json_size(max),
        )
        .await;
        assert_eq!(result.is_ok(), fits);
    }
}

/// The limit of a part holds for the two parts of JSON too, if it is the smaller one.
#[tokio::test]
async fn test_json_parts_have_the_limit_of_a_part() {
    const REQUEST: &str = r#"{"query":"{ value }"}"#;
    let padded = |text: &str| format!("{text:<64}");
    for (operations, map) in [
        (padded(REQUEST), "{}".into()),
        (REQUEST.into(), padded("{}")),
    ] {
        let body = body(&[("operations", None, &operations), ("map", None, &map)]);
        for (json, part, limit) in [
            (1000, Some(64), None),
            (1000, Some(63), Some(63)),
            (63, Some(1000), Some(63)),
            (63, None, Some(63)),
            (64, None, None),
        ] {
            let result = receive_batch_body(
                Some("multipart/form-data; boundary=----WebKitFormBoundary7MA4YWxkTrZu0gW"),
                body.as_bytes(),
                RequestOptions::default()
                    .max_json_size(json)
                    .multipart(MultipartOptions::default().max_file_size(part)),
            )
            .await;
            match result {
                Ok(_) => assert_eq!(limit, None),
                Err(ParseRequestError::PayloadTooLarge(max)) => assert_eq!(limit, Some(max)),
                Err(err) => panic!("{err}"),
            }
        }
    }
}

/// A list of files, each path of which is in the entry that `entry` says.
fn list_of_files(paths: usize, files: usize) -> String {
    let nulls = vec!["null"; paths].join(",");
    let operations = format!(
        r#"{{ "query": "mutation($files: [Upload!]!) {{ multipleUpload(files: $files) }}", "variables": {{ "files": [{nulls}] }} }}"#
    );
    let mut entries = vec![Vec::new(); files];
    for path in 0..paths {
        entries[path % files].push(format!(r#""variables.files.{path}""#));
    }
    let map: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(name, paths)| format!(r#""{name}":[{}]"#, paths.join(",")))
        .collect();
    let map = format!("{{{}}}", map.join(","));
    let contents: Vec<_> = (0..files)
        .map(|file| (file.to_string(), format!("file {file}")))
        .collect();
    let mut parts = vec![("operations", None, &*operations), ("map", None, &*map)];
    for (name, content) in &contents {
        parts.push((name, Some(("a", "text/plain")), content));
    }
    body(&parts)
}

/// However often a request names a file, and however many it has, it opens a
/// bounded number of files.
#[cfg(all(unix, feature = "tempfile"))]
#[tokio::test]
async fn test_open_files() {
    let open = || std::fs::read_dir("/dev/fd").unwrap().count();
    for files in [1, 2000] {
        let body = list_of_files(2000, files);
        let before = open();
        let options = MultipartOptions::default().max_num_files(None);
        let request = receive(&body, options).await.unwrap();
        let after = open();
        assert!(after < before + 50, "{files} files: {before} and {after}");
        drop(request);
    }
}

/// The file of two paths is there in full for each of them.
#[tokio::test]
async fn test_shared_file() {
    let body = list_of_files(4, 2);
    let (zero, one) = ("a text/plain 6 file 0", "a text/plain 6 file 1");
    assert_eq!(
        answer(&body).await,
        serde_json::json!({ "data": { "multipleUpload": [zero, one, zero, one] } })
    );
}

#[tokio::test]
async fn test_map_limits() {
    let options = MultipartOptions::default;
    let limit = |options, expected| {
        let body = list_of_files(6, 3);
        async move {
            match receive(&body, options).await {
                Ok(_) => assert_eq!(expected, None),
                Err(ParseRequestError::InvalidMultipart(error)) => {
                    assert_eq!(Some(error), expected);
                }
                Err(error) => panic!("{error}"),
            }
        }
    };
    limit(options().max_num_map_entries(3), None).await;
    limit(
        options().max_num_map_entries(2),
        Some(MultipartError::TooManyMapEntries(2)),
    )
    .await;
    limit(options().max_num_map_paths(2), None).await;
    limit(
        options().max_num_map_paths(1),
        Some(MultipartError::TooManyMapPaths(1)),
    )
    .await;

    // What the map is not.
    for map in [
        "",
        "[]",
        "1",
        "{\"0\":1}",
        "{\"0\":[1]}",
        "{} {}",
        "{\"0\":[]",
    ] {
        let body = body(&[("operations", None, SINGLE), ("map", None, map)]);
        assert!(
            matches!(
                receive(&body, options()).await,
                Err(ParseRequestError::InvalidFilesMap(_))
            ),
            "{map}"
        );
    }
}
