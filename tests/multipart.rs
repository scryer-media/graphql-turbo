#![cfg(feature = "multipart")]

use futures_util::AsyncReadExt;
use graphql_turbo::{
    BatchRequest, MultipartError, ParseRequestError, Schema, Upload,
    http::{MultipartOptions, receive_batch_body},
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
        options,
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
        value.size()?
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
        ("operations", None, "{}"),
        ("map", None, "{}"),
        ("0", Some(("a", "text/plain")), "12345"),
        ("1", Some(("b", "text/plain")), "12345"),
    ]);
    let options = MultipartOptions::default;
    for options in [
        options().max_num_files(2),
        options().max_file_size(5),
        options().max_num_files(2).max_file_size(5),
    ] {
        assert!(receive(&body, options).await.is_ok());
    }
    for options in [
        options().max_num_files(1),
        options().max_file_size(4),
        options().max_num_files(0),
    ] {
        assert!(matches!(
            receive(&body, options).await,
            Err(ParseRequestError::PayloadTooLarge)
        ));
    }
}

#[tokio::test]
async fn test_errors() {
    let receive_as = |content_type: &'static str| {
        receive_batch_body(
            Some(content_type),
            &b"--a b\r\nhunter2\r\n\r\n\r\n--a b--"[..],
            MultipartOptions::default(),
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

    let only = |name| body(&[(name, None, "{}")]);
    assert!(matches!(
        receive(&only("map"), MultipartOptions::default()).await,
        Err(ParseRequestError::MissingOperatorsPart)
    ));
    assert!(matches!(
        receive(&only("operations"), MultipartOptions::default()).await,
        Err(ParseRequestError::MissingMapPart)
    ));
    let missing = body(&[
        ("operations", None, SINGLE),
        ("map", None, r#"{ "0": ["variables.file"] }"#),
    ]);
    assert!(matches!(
        receive(&missing, MultipartOptions::default()).await,
        Err(ParseRequestError::MissingFiles)
    ));
}
