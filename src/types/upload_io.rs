// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads and writes the files of uploads without blocking the async runtime.

use std::{
    fs::File,
    future::Future,
    io::{self, Read, Write},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use futures_util::AsyncRead;
use tokio::{runtime::Handle, task::JoinHandle};

use super::UploadFile;

/// What is read or written ahead of a file, in bytes.
pub(crate) const FILE_BUFFER: usize = 256 * 1024;

/// Work on a thread that may block.
pub(super) enum Offloaded<T> {
    Running(JoinHandle<T>),
    Done(Option<T>),
}

/// Starts `work` on a thread of tokio for work that blocks. Outside of tokio there
/// is none, and it is done here.
fn offload<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Offloaded<T> {
    match Handle::try_current() {
        Ok(runtime) => Offloaded::Running(runtime.spawn_blocking(work)),
        Err(_) => Offloaded::Done(Some(work())),
    }
}

impl<T: Unpin> Future for Offloaded<T> {
    type Output = io::Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.get_mut() {
            // This fails if the runtime shuts down.
            Self::Running(work) => Pin::new(work).poll(cx).map_err(io::Error::other),
            Self::Done(result) => {
                let result = result.take();
                Poll::Ready(result.ok_or_else(|| io::Error::other("polled after the end")))
            }
        }
    }
}

/// Writes a file in pieces. One of them is written while the next one comes in.
pub(crate) struct FileWriter {
    file: Arc<File>,
    next: Vec<u8>,
    writing: Option<Offloaded<(Vec<u8>, io::Result<()>)>>,
    len: u64,
}

impl FileWriter {
    pub(crate) async fn new(open: fn() -> io::Result<File>) -> io::Result<Self> {
        Ok(Self {
            file: Arc::new(offload(open).await??),
            next: Vec::new(),
            writing: None,
            len: 0,
        })
    }

    /// How much was given to [`write`](Self::write), in bytes.
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    pub(crate) async fn write(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.next.extend_from_slice(chunk);
        self.len += chunk.len() as u64;
        if self.next.len() >= FILE_BUFFER {
            let empty = self.written().await?;
            let piece = std::mem::replace(&mut self.next, empty);
            let file = self.file.clone();
            self.writing = Some(offload(move || {
                let result = (&*file).write_all(&piece);
                (piece, result)
            }));
        }
        Ok(())
    }

    /// Waits for the piece that is written, and gives its memory back.
    async fn written(&mut self) -> io::Result<Vec<u8>> {
        let Some(writing) = self.writing.take() else {
            return Ok(Vec::new());
        };
        let (mut piece, result) = writing.await?;
        piece.clear();
        result.map(|()| piece)
    }

    /// Waits until everything is written.
    pub(crate) async fn finish(mut self) -> io::Result<Arc<File>> {
        self.written().await?;
        let Self { file, next, .. } = self;
        if next.is_empty() {
            return Ok(file);
        }
        offload(move || (&*file).write_all(&next).map(|()| file)).await?
    }
}

/// Reads an [`UploadFile`] from where it stands.
pub(super) enum FileReader {
    /// What was read ahead, and how much of it was taken.
    Ready(Ahead, usize),
    Reading(Offloaded<(Ahead, io::Result<()>)>),
    /// What reads the file is gone.
    Gone,
}

pub(super) struct Ahead {
    file: UploadFile,
    data: Vec<u8>,
}

impl Ahead {
    fn read(mut self) -> (Self, io::Result<()>) {
        let left = usize::try_from(self.file.left()).unwrap_or(usize::MAX);
        self.data.resize(left.min(FILE_BUFFER), 0);
        let result = self.file.read(&mut self.data);
        self.data.truncate(*result.as_ref().unwrap_or(&0));
        (self, result.map(drop))
    }
}

impl FileReader {
    pub(super) fn new(file: UploadFile) -> Self {
        let data = Vec::new();
        Self::Ready(Ahead { file, data }, 0)
    }
}

impl AsyncRead for FileReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Self::Ready(ahead, taken) = this
            && *taken == ahead.data.len()
            && !buf.is_empty()
            && let Self::Ready(ahead, _) = std::mem::replace(this, Self::Gone)
        {
            *this = Self::Reading(offload(move || ahead.read()));
        }
        if let Self::Reading(reading) = this {
            let read = ready!(Pin::new(reading).poll(cx));
            *this = Self::Gone;
            let (ahead, result) = read?;
            *this = Self::Ready(ahead, 0);
            result?;
        }
        match this {
            Self::Ready(ahead, taken) => {
                let read = ahead.data.get(*taken..).unwrap_or_default().read(buf)?;
                *taken += read;
                Poll::Ready(Ok(read))
            }
            _ => Poll::Ready(Err(io::Error::other("the file can no longer be read"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Seek;

    use futures_util::{AsyncReadExt, FutureExt};

    use super::*;

    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    async fn write(content: &[u8]) -> Arc<File> {
        let mut writer = FileWriter::new(tempfile::tempfile).await.unwrap();
        for chunk in content.chunks(10_000) {
            writer.write(chunk).await.unwrap();
        }
        assert_eq!(writer.len(), content.len() as u64);
        writer.finish().await.unwrap()
    }

    async fn read(file: UploadFile) -> Vec<u8> {
        let mut data = Vec::new();
        let mut reader = FileReader::new(file);
        assert_eq!(reader.read(&mut []).await.unwrap(), 0);
        reader.read_to_end(&mut data).await.unwrap();
        assert_eq!(reader.read(&mut [0]).await.unwrap(), 0);
        data
    }

    async fn round_trip() {
        for len in [0, 1, FILE_BUFFER, 3 * FILE_BUFFER + 7] {
            let content = bytes(len);
            let file = write(&content).await;
            let len = len as u64;
            assert!(read(UploadFile::part(file.clone(), 0, len)).await == content);

            // A part, from its middle.
            let mut part = UploadFile::part(file, len / 4, len / 2);
            part.seek(io::SeekFrom::Start(len / 4)).unwrap();
            let (from, to) = (2 * (len / 4), len / 4 + len / 2);
            assert!(read(part).await == content[from as usize..to as usize]);
        }
    }

    #[tokio::test]
    async fn with_tokio() {
        round_trip().await;
    }

    #[test]
    fn without_tokio() {
        round_trip().now_or_never().unwrap();
    }

    #[tokio::test]
    async fn errors() {
        // One that can only be written to.
        fn write_only() -> io::Result<File> {
            let path = tempfile::NamedTempFile::new()?.into_temp_path();
            File::options().write(true).open(&path)
        }
        let mut writer = FileWriter::new(write_only).await.unwrap();
        writer.write(b"abc").await.unwrap();
        let file = writer.finish().await.unwrap();
        let mut reader = FileReader::new(UploadFile::part(file, 0, 3));
        for _ in 0..2 {
            assert!(reader.read(&mut [0; 3]).await.is_err());
        }
    }
}
