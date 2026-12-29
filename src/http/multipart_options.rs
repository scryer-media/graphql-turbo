// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

/// The limits of a multipart request.
///
/// Such requests are accepted with the `multipart` feature only.
///
/// A request that goes past the size or the number of files is refused with
/// [`ParseRequestError::PayloadTooLarge`](crate::ParseRequestError::PayloadTooLarge),
/// and one that goes past another limit with the
/// [`MultipartError`](crate::MultipartError) of that limit.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(feature = "multipart"),
    allow(dead_code, reason = "without the feature no such request is read")
)]
pub struct MultipartOptions {
    pub(crate) max_file_size: Option<usize>,
    pub(crate) max_num_files: Option<usize>,
    pub(crate) max_upload_size: Option<usize>,
    #[cfg_attr(
        feature = "tempfile",
        allow(dead_code, reason = "the files are on the disk with the feature")
    )]
    pub(crate) max_upload_memory: Option<usize>,
    pub(crate) max_num_parts: usize,
    pub(crate) max_header_size: usize,
    pub(crate) max_num_headers: usize,
    pub(crate) max_name_length: usize,
    pub(crate) max_num_map_entries: usize,
    pub(crate) max_num_map_paths: usize,
}

impl Default for MultipartOptions {
    fn default() -> Self {
        Self {
            max_file_size: Some(256 * 1024 * 1024),
            max_num_files: Some(64),
            max_upload_size: Some(1024 * 1024 * 1024),
            max_upload_memory: Some(64 * 1024 * 1024),
            max_num_parts: 10_000,
            max_header_size: 64 * 1024,
            max_num_headers: 64,
            max_name_length: 4 * 1024,
            max_num_map_entries: 10_000,
            max_num_map_paths: 10_000,
        }
    }
}

impl MultipartOptions {
    /// Set the maximum file size, in bytes. The default is 256 MiB, and `None` is no limit.
    ///
    /// It holds for every other part as well, and counts what is left after a layer in
    /// front of the server decompressed the body.
    #[must_use]
    pub fn max_file_size(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_file_size: size.into(),
            ..self
        }
    }

    /// Set the maximum number of files. The default is 64. `None` is no limit, but a file is
    /// a part, so [`max_num_parts`](Self::max_num_parts) holds.
    #[must_use]
    pub fn max_num_files(self, n: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_num_files: n.into(),
            ..self
        }
    }

    /// Set the maximum size of all files of a request together, in bytes. The default is
    /// 1 GiB, and `None` is no limit. With the `tempfile` feature this is what a request can
    /// take on the disk.
    #[must_use]
    pub fn max_upload_size(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_upload_size: size.into(),
            ..self
        }
    }

    /// Set the maximum size of all files of a request together, in bytes, where they are
    /// kept in memory: without the `tempfile` feature. With it this does nothing. The default
    /// is 64 MiB, and `None` is no limit.
    #[must_use]
    pub fn max_upload_memory(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_upload_memory: size.into(),
            ..self
        }
    }

    /// Set the maximum number of parts. The default is 10,000.
    #[must_use]
    pub fn max_num_parts(self, n: usize) -> Self {
        MultipartOptions {
            max_num_parts: n,
            ..self
        }
    }

    /// Set the maximum size of all headers of one part, in bytes. The default is 64 KiB.
    ///
    /// It also bounds what may stand before the first part, and the spaces after a boundary.
    #[must_use]
    pub fn max_header_size(self, size: usize) -> Self {
        MultipartOptions {
            max_header_size: size,
            ..self
        }
    }

    /// Set the maximum number of headers of one part. The default is 64.
    #[must_use]
    pub fn max_num_headers(self, n: usize) -> Self {
        MultipartOptions {
            max_num_headers: n,
            ..self
        }
    }

    /// Set the maximum length of the name of a part, in bytes. The default is 4 KiB.
    #[must_use]
    pub fn max_name_length(self, length: usize) -> Self {
        MultipartOptions {
            max_name_length: length,
            ..self
        }
    }

    /// Set the maximum number of files that the `map` part names. The default is 10,000.
    #[must_use]
    pub fn max_num_map_entries(self, n: usize) -> Self {
        MultipartOptions {
            max_num_map_entries: n,
            ..self
        }
    }

    /// Set the maximum number of paths that the `map` part has for one file. The default is
    /// 10,000.
    #[must_use]
    pub fn max_num_map_paths(self, n: usize) -> Self {
        MultipartOptions {
            max_num_map_paths: n,
            ..self
        }
    }
}
