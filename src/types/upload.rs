// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(all(feature = "resolvers", feature = "tempfile"))]
use std::io;
use std::{borrow::Cow, fmt, ops::Deref, sync::Arc};

#[cfg(feature = "resolvers")]
use futures_util::AsyncRead;

#[cfg(feature = "resolvers")]
use crate::Context;
use crate::{
    ErrorCode, InputType, InputValueError, InputValueResult, Value, registry,
    registry::MetaTypeId,
    resolver_utils::{InputErrorParts, Supplied, from_read},
};

/// A file upload value.
///
/// A clone reads the file from where this one stands, and each on its own from
/// there.
#[cfg(feature = "resolvers")]
#[derive(Clone)]
pub struct UploadValue {
    /// The name of the file.
    pub filename: String,
    /// The content type of the file.
    pub content_type: Option<String>,
    /// The file data.
    #[cfg(feature = "tempfile")]
    pub content: UploadFile,
    /// The file data.
    #[cfg(not(feature = "tempfile"))]
    pub content: bytes::Bytes,
}

#[cfg(feature = "resolvers")]
impl UploadValue {
    /// Convert to a `AsyncRead`.
    pub fn into_async_read(self) -> impl AsyncRead + Sync + Send + 'static {
        #[cfg(feature = "tempfile")]
        {
            super::upload_io::FileReader::new(self.content)
        }

        #[cfg(not(feature = "tempfile"))]
        {
            futures_util::io::Cursor::new(self.content)
        }
    }

    /// Returns the size of the file, in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        #[cfg(feature = "tempfile")]
        {
            self.content.len()
        }

        #[cfg(not(feature = "tempfile"))]
        {
            self.content.len() as u64
        }
    }
}

/// The data of an uploaded file, in a temporary file.
///
/// All files of a request are in one temporary file, which is gone once nothing
/// refers to it any more. This is a part of it, with a position of its own:
/// clones share the open file, and reading one does not move another.
#[cfg(all(feature = "resolvers", feature = "tempfile"))]
#[derive(Debug, Clone)]
pub struct UploadFile {
    file: Arc<std::fs::File>,
    start: u64,
    len: u64,
    position: u64,
}

#[cfg(all(feature = "resolvers", feature = "tempfile"))]
impl UploadFile {
    /// All that `file` has now, from its start.
    ///
    /// # Errors
    ///
    /// Fails if the size of the file cannot be read.
    pub fn new(file: std::fs::File) -> io::Result<Self> {
        let len = file.metadata()?.len();
        Ok(Self::part(Arc::new(file), 0, len))
    }

    /// The `len` bytes of `file` at `start`.
    pub(crate) fn part(file: Arc<std::fs::File>, start: u64, len: u64) -> Self {
        Self {
            file,
            start,
            len,
            position: 0,
        }
    }

    /// How much there is from here to the end, in bytes.
    pub(super) fn left(&self) -> u64 {
        self.len.saturating_sub(self.position)
    }

    /// The size of the data, in bytes, wherever it is read.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether there is no data.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(all(feature = "resolvers", feature = "tempfile"))]
impl io::Read for UploadFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(not(windows))]
        use std::os::unix::fs::FileExt;
        #[cfg(windows)]
        use std::os::windows::fs::FileExt;

        let left = self.left();
        let wanted = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let Some(buf) = buf.get_mut(..wanted).filter(|buf| !buf.is_empty()) else {
            return Ok(0);
        };
        // The position is within the part, and that is within the file.
        let at = self.start + self.position;
        #[cfg(not(windows))]
        let read = self.file.read_at(buf, at)?;
        #[cfg(windows)]
        let read = self.file.seek_read(buf, at)?;
        self.position += read as u64;
        Ok(read)
    }
}

#[cfg(all(feature = "resolvers", feature = "tempfile"))]
impl io::Seek for UploadFile {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let position = match to {
            io::SeekFrom::Start(position) => Some(position),
            io::SeekFrom::End(by) => self.len.checked_add_signed(by),
            io::SeekFrom::Current(by) => self.position.checked_add_signed(by),
        };
        self.position = position.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek to a position before the file or past every file",
            )
        })?;
        Ok(self.position)
    }
}

/// Why there is no [`UploadValue`].
///
/// `?` makes an [`Error`](crate::Error) of it that has its [`code`](Self::code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadError {
    /// The request has no such file.
    MissingFile,
}

impl UploadError {
    /// The code that a client gets.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::MissingFile => ErrorCode::UploadMissingFile,
        }
    }
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingFile => "The request has no such file",
        })
    }
}

impl std::error::Error for UploadError {}

/// Uploaded file
///
/// **Reference:** <https://github.com/jaydenseric/graphql-multipart-request-spec>
///
///
/// Graphql supports file uploads via `multipart/form-data`, which needs the
/// `multipart` feature. Files are kept in memory, or in a temporary file for
/// each request with the `tempfile` feature.
/// Enable this feature by accepting an argument of type `Upload` (single file)
/// or `Vec<Upload>` (multiple files) in your mutation like in the example below.
///
/// # Example
/// ```
/// use graphql_turbo::*;
///
/// struct Mutation;
///
/// #[Object]
/// impl Mutation {
///     async fn upload(&self, ctx: &Context<'_>, file: Upload) -> bool {
///         println!("upload: filename={}", file.value(ctx).unwrap().filename);
///         true
///     }
/// }
/// ```
/// # Example Curl Request
///
/// Assuming you have defined your Mutation like in the example above,
/// you can now upload a file `myFile.txt` with the below curl command:
///
/// ```curl
/// curl 'localhost:8000' \
/// --header 'x-graphql-turbo-preflight: 1' \
/// --form 'operations={
///         "query": "mutation ($file: Upload!) { upload(file: $file)  }",
///         "variables": { "file": null }}' \
/// --form 'map={ "0": ["variables.file"] }' \
/// --form '0=@myFile.txt'
/// ```
#[derive(Debug, Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Hash)]
pub struct Upload(pub usize);

#[cfg(feature = "resolvers")]
impl Upload {
    /// Get the upload value, which reads the file from its start.
    ///
    /// # Errors
    ///
    /// Fails if the request has no such file.
    pub fn value(&self, ctx: &Context<'_>) -> Result<UploadValue, UploadError> {
        match ctx.query_env.uploads().get(self.0) {
            Some(upload) => Ok(UploadValue::clone(upload)),
            None => Err(UploadError::MissingFile),
        }
    }
}

impl Deref for Upload {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// What a variable has in the place of a file: which of the files that were sent it is.
/// A client can send any string there.
pub(crate) struct FileMarker(pub(crate) usize);

impl FileMarker {
    const PREFIX: &str = "#__graphql_file__:";

    pub(crate) fn to_value(&self) -> Value {
        Value::String(format!("{}{}", Self::PREFIX, self.0))
    }

    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => text.strip_prefix(Self::PREFIX)?.parse().ok().map(Self),
            _ => None,
        }
    }
}

impl InputType for Upload {
    type RawValueType = Self;

    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("Upload")
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_input_type::<Self, _>(MetaTypeId::Scalar, |_| {
            registry::ScalarBuilder::new(Self::type_name())
                .description(Some("A multipart file upload".into()))
                .check(Some(Arc::new(|value| match FileMarker::read(value) {
                    Some(_) => Ok(()),
                    None => Err(InputValueError::refused(&"no file was sent for it")),
                })))
                .specified_by_url(Some(
                    "https://github.com/jaydenseric/graphql-multipart-request-spec".into(),
                ))
                .rust_typename(std::any::type_name::<Self>())
                .build()
        })
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        match FileMarker::read(value.get()) {
            Some(FileMarker(index)) => Ok(Upload(index)),
            None => Err(value.unexpected(<Self as InputType>::type_name())),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use crate::*;

    #[cfg(all(feature = "resolvers", feature = "tempfile"))]
    #[test]
    fn test_part_of_a_file() {
        use std::{
            io::{Read, Seek, SeekFrom, Write},
            sync::Arc,
        };

        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"0123456789").unwrap();
        let mut whole = UploadFile::new(file.try_clone().unwrap()).unwrap();
        let mut text = String::new();
        whole.read_to_string(&mut text).unwrap();
        assert_eq!((whole.len(), &*text), (10, "0123456789"));

        let file = Arc::new(file);
        let mut part = UploadFile::part(file.clone(), 3, 4);
        let mut two = [0; 2];
        part.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"34");
        // The clone goes on from there, and neither moves the other.
        let mut clone = part.clone();
        for part in [&mut part, &mut clone] {
            let mut rest = String::new();
            part.read_to_string(&mut rest).unwrap();
            assert_eq!(rest, "56");
            assert_eq!(part.read(&mut two).unwrap(), 0);
        }

        assert_eq!(part.seek(SeekFrom::End(-1)).unwrap(), 3);
        assert_eq!(part.read(&mut two).unwrap(), 1);
        assert_eq!(part.seek(SeekFrom::Current(-3)).unwrap(), 1);
        assert_eq!(part.read(&mut two).unwrap(), 2);
        assert_eq!(&two, b"45");
        for to in [
            SeekFrom::Start(4),
            SeekFrom::Start(u64::MAX),
            SeekFrom::End(1),
        ] {
            part.seek(to).unwrap();
            assert_eq!(part.read(&mut two).unwrap(), 0);
        }
        for to in [SeekFrom::End(-5), SeekFrom::End(i64::MIN)] {
            assert!(part.seek(to).is_err());
        }

        assert!(UploadFile::part(file, 3, 0).is_empty());
    }

    #[tokio::test]
    async fn test_a_file_that_was_not_sent() {
        struct Query;

        #[Object(internal)]
        impl Query {
            async fn name(&self, ctx: &Context<'_>, file: Upload) -> Result<String> {
                Ok(file.value(ctx)?.filename)
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let last = format!("#__graphql_file__:{}", usize::MAX);
        let after_last = format!("#__graphql_file__:{}", usize::MAX as u128 + 1);
        for (file, message) in [
            ("#__graphql_file__:0", "The request has no such file"),
            (last.as_str(), "The request has no such file"),
            ("#__graphql_file__:x", "no file was sent for it"),
            ("#__graphql_file__:-1", "no file was sent for it"),
            (after_last.as_str(), "no file was sent for it"),
            ("a.txt", "no file was sent for it"),
        ] {
            let query = format!(r#"{{ name(file: "{file}") }}"#);
            let errors = schema.execute(query).await.errors;
            assert_eq!(errors.len(), 1);
            assert!(errors[0].message.contains(message), "{errors:?}");
        }
    }
}
