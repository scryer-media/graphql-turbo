use std::collections::HashMap;

use futures_util::io::AsyncRead;
use graphql_turbo_value::json;

use super::{MultipartOptions, multipart_reader::MultipartReader};
use crate::{BatchRequest, ParseRequestError, UploadValue};

pub(super) async fn receive_batch_multipart(
    body: impl AsyncRead + Send,
    boundary: &str,
    opts: MultipartOptions,
) -> Result<BatchRequest, ParseRequestError> {
    futures_util::pin_mut!(body);
    let mut multipart = MultipartReader::new(body, boundary, opts)?;

    let mut request = None;
    let mut map = None;
    let mut files = Vec::new();

    while let Some(part) = multipart.next_part().await? {
        match part.name.as_deref() {
            Some("operations") => {
                // A part can have a content type of its own.
                if let Some(content_type) = &part.content_type
                    && content_type.type_() == mime::MULTIPART
                {
                    return Err(ParseRequestError::InvalidRequest(
                        "a multipart request inside a multipart request".into(),
                    ));
                }
                let body = multipart.content().await?;
                request = Some(super::receive_batch_json(body.as_slice()).await?)
            }
            Some("map") => {
                let body = multipart.content().await?;
                map = Some(
                    json::from_slice::<HashMap<String, Vec<String>>>(&body)
                        .map_err(|e| ParseRequestError::InvalidFilesMap(Box::new(e)))?,
                );
            }
            _ => {
                if let (Some(name), Some(filename)) = (part.name, part.filename) {
                    if opts.max_num_files.is_some_and(|max| files.len() >= max) {
                        return Err(ParseRequestError::PayloadTooLarge);
                    }
                    let content_type = part.content_type.map(|mime| mime.to_string());

                    #[cfg(feature = "tempfile")]
                    let content = {
                        use std::io::SeekFrom;

                        use blocking::Unblock;
                        use futures_util::{AsyncSeekExt, AsyncWriteExt};

                        let mut file = Unblock::new(tempfile::tempfile()?);
                        while let Some(chunk) = multipart.chunk().await? {
                            file.write_all(chunk).await?;
                        }
                        file.seek(SeekFrom::Start(0)).await?;
                        file.into_inner().await
                    };

                    #[cfg(not(feature = "tempfile"))]
                    let content = bytes::Bytes::from(multipart.content().await?);

                    files.push((name, filename, content_type, content));
                }
            }
        }
    }

    let mut request: BatchRequest = request.ok_or(ParseRequestError::MissingOperatorsPart)?;
    let map = map.as_mut().ok_or(ParseRequestError::MissingMapPart)?;

    for (name, filename, content_type, file) in files {
        if let Some(var_paths) = map.remove(&name) {
            let upload = UploadValue {
                filename,
                content_type,
                content: file,
            };

            for var_path in var_paths {
                match &mut request {
                    BatchRequest::Single(request) => {
                        request.set_upload(&var_path, upload.try_clone()?);
                    }
                    BatchRequest::Batch(requests) => {
                        let mut s = var_path.splitn(2, '.');
                        let idx = s.next().and_then(|idx| idx.parse::<usize>().ok());
                        let path = s.next();

                        if let (Some(idx), Some(path)) = (idx, path)
                            && let Some(request) = requests.get_mut(idx)
                        {
                            request.set_upload(path, upload.try_clone()?);
                        }
                    }
                }
            }
        }
    }

    if !map.is_empty() {
        return Err(ParseRequestError::MissingFiles);
    }

    Ok(request)
}
