//! The live link away from Windows: a socket file in a folder that only this user can open. The
//! game never uses it; it lets the tests and tools run on Linux.

use std::io;
use std::net::Shutdown;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

pub(super) struct Listener {
    inner: UnixListener,
    dir: PathBuf,
    address: String,
}

#[derive(Clone)]
pub(super) struct Closer(Arc<UnixStream>);

impl Closer {
    pub(super) fn close(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

impl Listener {
    pub(super) fn new() -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fablex-live-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let path = dir.join("s");
        Ok(Self {
            inner: UnixListener::bind(&path)?,
            address: path.to_string_lossy().into_owned(),
            dir,
        })
    }

    pub(super) fn address(&self) -> &str {
        &self.address
    }

    pub(super) fn accept(&self) -> io::Result<(UnixStream, UnixStream, Closer)> {
        let (stream, _) = self.inner.accept()?;
        Ok((
            stream.try_clone()?,
            stream.try_clone()?,
            Closer(Arc::new(stream)),
        ))
    }

    /// Wakes [`Self::accept`].
    pub(super) fn stop(&self) {
        let _ = UnixStream::connect(&self.address);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
