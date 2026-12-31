//! How tools find a running game with `[dev] live_link` on: `_runtime/live.json`.
//!
//! The runtime writes the file when it starts listening and removes it when it stops. A game that
//! crashed leaves it behind, so a tool must expect that nobody answers.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Protocol spoken over the connection.
pub const LIVE_PROTOCOL: &str = "fablex.live/1";

/// Longest request line in bytes, without the line end.
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Where a running game listens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveInfo {
    /// [`LIVE_PROTOCOL`].
    pub protocol: String,
    /// Name of the Windows pipe (a socket path on other systems).
    pub address: String,
    /// Process id of the game.
    pub pid: u32,
}

impl LiveInfo {
    /// Where the file is.
    #[must_use]
    pub fn path(mods_dir: &Path) -> PathBuf {
        mods_dir.join("_runtime").join("live.json")
    }

    /// Reads the file, `None` when no game listens or it speaks another protocol.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Option<Self> {
        let raw = fs::read(Self::path(mods_dir)).ok()?;
        serde_json::from_slice::<Self>(&raw)
            .ok()
            .filter(|i| i.protocol == LIVE_PROTOCOL)
    }

    /// Writes the file.
    pub fn save(&self, mods_dir: &Path) -> io::Result<()> {
        let path = Self::path(mods_dir);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = fs::File;

#[cfg(unix)]
fn open(address: &str) -> io::Result<Stream> {
    Stream::connect(address)
}

#[cfg(windows)]
fn open(address: &str) -> io::Result<Stream> {
    use std::os::windows::fs::OpenOptionsExt as _;
    // `SECURITY_IDENTIFICATION`: the game cannot act as the tool's user.
    const IDENTIFICATION: u32 = 0x0001_0000;
    // `ERROR_PIPE_BUSY`: the game is about to offer the next connection.
    const BUSY: i32 = 231;
    let mut tries = 0;
    loop {
        let opened = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(IDENTIFICATION)
            .open(address);
        match opened {
            Err(e) if e.raw_os_error() == Some(BUSY) && tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

/// A tool's side of the connection. Sends a request and reads until its answer, so it needs no
/// thread of its own.
#[derive(Debug)]
pub struct LiveClient {
    stream: Stream,
    read: BufReader<Stream>,
    events: VecDeque<Value>,
    next_id: u64,
}

impl LiveClient {
    /// Connects to the game that uses `mods_dir`.
    pub fn connect(mods_dir: &Path) -> Result<Self, String> {
        let info = LiveInfo::load(mods_dir).ok_or(
            "no running game has the live link on. Set `live_link = true` under `[dev]` in FableExtMods/_config/fablex.toml (`fablex dev` does it for you) and start the game",
        )?;
        let gone = |e: io::Error| {
            format!("the game (process {}) does not answer: {e}. Is it still running, and as the same user?", info.pid)
        };
        let stream = open(&info.address).map_err(gone)?;
        let mut client = Self {
            read: BufReader::new(stream.try_clone().map_err(gone)?),
            stream,
            events: VecDeque::new(),
            next_id: 1,
        };
        let hello = client.read_line()?;
        if hello["protocol"] != LIVE_PROTOCOL {
            return Err(format!("the game speaks another protocol: {hello}"));
        }
        Ok(client)
    }

    fn read_line(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        match self.read.read_line(&mut line) {
            Ok(n) if n > 0 => {
                serde_json::from_str(&line).map_err(|e| format!("unreadable answer: {e}"))
            }
            _ => Err("the game closed the connection".to_owned()),
        }
    }

    /// The events that came with the answers so far. Does not wait.
    pub fn take_events(&mut self) -> Vec<Value> {
        self.events.drain(..).collect()
    }

    /// Sends a request without waiting and returns its id.
    pub fn send(&mut self, mut request: Value) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        request["id"] = id.into();
        let line = format!("{request}\n");
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("the game closed the connection: {e}"))?;
        Ok(id)
    }

    /// Reads up to the answer to request `id`. Events on the way are kept for
    /// [`Self::next_event`].
    pub fn answer(&mut self, id: u64) -> Result<Value, String> {
        loop {
            let mut message = self.read_line()?;
            if message.get("event").is_some() {
                self.events.push_back(message);
            } else if message["ok"] == true && message["id"] == id {
                return Ok(message["result"].take());
            } else if message["id"] == id || message["id"].is_null() {
                let error = message["error"].as_str().unwrap_or("unknown error");
                return Err(error.to_owned());
            }
        }
    }

    /// Sends a request and waits for its result.
    pub fn request(&mut self, request: Value) -> Result<Value, String> {
        let id = self.send(request)?;
        self.answer(id)
    }

    /// The next event, oldest first. Waits until there is one.
    pub fn next_event(&mut self) -> Result<Value, String> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(event);
            }
            let message = self.read_line()?;
            if message.get("event").is_some() {
                return Ok(message);
            }
        }
    }
}
