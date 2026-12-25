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
#[non_exhaustive]
pub struct MultipartOptions {
    /// The maximum file size, in bytes. It holds for every other part as well, and
    /// counts what is left after a layer in front of the server decompressed the
    /// body. 256 MiB by default, and `None` is no limit.
    pub max_file_size: Option<usize>,
    /// The maximum number of files, 64 by default. `None` is no limit, but a file
    /// is a part.
    pub max_num_files: Option<usize>,
    /// The maximum size of all files of a request together, in bytes. With the
    /// `tempfile` feature this is what a request can take on the disk. 1 GiB by
    /// default, and `None` is no limit.
    pub max_upload_size: Option<usize>,
    /// The maximum size of all files of a request together, in bytes, where they
    /// are kept in memory: without the `tempfile` feature. With it this does
    /// nothing. 64 MiB by default, and `None` is no limit.
    pub max_upload_memory: Option<usize>,
    /// The maximum number of parts, 10,000 by default.
    pub max_num_parts: usize,
    /// The maximum size of all headers of one part, in bytes, 64 KiB by default.
    /// It also bounds what may stand before the first part, and the spaces after
    /// a boundary.
    pub max_header_size: usize,
    /// The maximum number of headers of one part, 64 by default.
    pub max_num_headers: usize,
    /// The maximum length of the name of a part, in bytes, 4 KiB by default.
    pub max_name_length: usize,
    /// The maximum number of files that the `map` part names, 10,000 by default.
    pub max_num_map_entries: usize,
    /// The maximum number of paths that the `map` part has for one file, 10,000
    /// by default.
    pub max_num_map_paths: usize,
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
    /// Set maximum file size, or `None` for no limit.
    #[must_use]
    pub fn max_file_size(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_file_size: size.into(),
            ..self
        }
    }

    /// Set maximum number of files, or `None` for no limit.
    #[must_use]
    pub fn max_num_files(self, n: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_num_files: n.into(),
            ..self
        }
    }

    /// Set maximum size of all files together, or `None` for no limit.
    #[must_use]
    pub fn max_upload_size(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_upload_size: size.into(),
            ..self
        }
    }

    /// Set maximum size of all files together where they are kept in memory, or
    /// `None` for no limit.
    #[must_use]
    pub fn max_upload_memory(self, size: impl Into<Option<usize>>) -> Self {
        MultipartOptions {
            max_upload_memory: size.into(),
            ..self
        }
    }

    /// Set maximum number of parts.
    #[must_use]
    pub fn max_num_parts(self, n: usize) -> Self {
        MultipartOptions {
            max_num_parts: n,
            ..self
        }
    }

    /// Set maximum size of all headers of one part.
    #[must_use]
    pub fn max_header_size(self, size: usize) -> Self {
        MultipartOptions {
            max_header_size: size,
            ..self
        }
    }

    /// Set maximum number of headers of one part.
    #[must_use]
    pub fn max_num_headers(self, n: usize) -> Self {
        MultipartOptions {
            max_num_headers: n,
            ..self
        }
    }

    /// Set maximum length of the name of a part.
    #[must_use]
    pub fn max_name_length(self, length: usize) -> Self {
        MultipartOptions {
            max_name_length: length,
            ..self
        }
    }

    /// Set maximum number of files that the `map` part names.
    #[must_use]
    pub fn max_num_map_entries(self, n: usize) -> Self {
        MultipartOptions {
            max_num_map_entries: n,
            ..self
        }
    }

    /// Set maximum number of paths that the `map` part has for one file.
    #[must_use]
    pub fn max_num_map_paths(self, n: usize) -> Self {
        MultipartOptions {
            max_num_map_paths: n,
            ..self
        }
    }
}
