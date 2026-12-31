//! The live link on Windows: a named pipe that only the same user on this computer can open.
#![allow(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Security::{
    AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    TokenUser, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_ALL_ACCESS, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::lock;

const BUFFER: u32 = 64 * 1024;
/// `SECURITY_DESCRIPTOR_REVISION`.
const DESCRIPTOR_REVISION: u32 = 1;

/// A handle this module owns.
struct Handle(HANDLE);

// SAFETY: a kernel handle may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; every call that shares one is an overlapped call or an event call.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned by this value and not used after it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn event() -> io::Result<Handle> {
    // SAFETY: no pointers are passed. Manual reset, not signalled.
    Ok(Handle(unsafe { CreateEventW(None, true, false, None) }?))
}

/// Starts an overlapped call and waits until it ends or `stop` is signalled.
fn finish(
    pipe: &Handle,
    done: &Handle,
    stop: &Handle,
    start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<usize> {
    let mut overlapped = OVERLAPPED {
        hEvent: done.0,
        ..OVERLAPPED::default()
    };
    let raw: *mut OVERLAPPED = &mut overlapped;
    if let Err(err) = start(raw) {
        if err.code() == ERROR_PIPE_CONNECTED.to_hresult() {
            return Ok(0);
        }
        if err.code() != ERROR_IO_PENDING.to_hresult() {
            return Err(err.into());
        }
        // `stop` first, so a busy pipe cannot hide it.
        // SAFETY: both events outlive the wait.
        let hit = unsafe { WaitForMultipleObjects(&[stop.0, done.0], false, INFINITE) };
        if hit.0 != WAIT_OBJECT_0.0 + 1 {
            // SAFETY: the call belongs to `raw`, which lives until its result was read below.
            let _ = unsafe { CancelIoEx(pipe.0, Some(raw)) };
        }
    }
    let mut bytes = 0;
    // SAFETY: waits until the system no longer uses `raw` and the caller's buffer.
    unsafe { GetOverlappedResult(pipe.0, raw, &mut bytes, true) }?;
    Ok(bytes as usize)
}

struct Shared {
    pipe: Handle,
    stop: Handle,
}

/// One end of a connection. Reading and writing have an event each, so they do not wait for
/// each other.
pub(super) struct End {
    shared: Arc<Shared>,
    done: Handle,
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pipe = self.shared.pipe.0;
        let result = finish(&self.shared.pipe, &self.done, &self.shared.stop, |raw| {
            // SAFETY: `buf` and `raw` live until `finish` has the result.
            unsafe { ReadFile(pipe, Some(buf), None, Some(raw)) }
        });
        match result {
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE.to_hresult().0) => Ok(0),
            other => other,
        }
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let pipe = self.shared.pipe.0;
        finish(&self.shared.pipe, &self.done, &self.shared.stop, |raw| {
            // SAFETY: `buf` and `raw` live until `finish` has the result.
            unsafe { WriteFile(pipe, Some(buf), None, Some(raw)) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Closer(Arc<Shared>);

impl Closer {
    pub(super) fn close(&self) {
        // SAFETY: the event lives as long as `self.0`.
        let _ = unsafe { SetEvent(self.0.stop.0) };
    }
}

pub(super) struct Listener {
    address: String,
    name: Vec<u16>,
    acl: Vec<u64>,
    first: AtomicBool,
    stop: Handle,
    /// The end that the next tool gets. There is always one, or a tool would find no pipe.
    next: Mutex<Option<Handle>>,
}

impl Listener {
    pub(super) fn new() -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let address = format!(r"\\.\pipe\fablex-live-{}-{number}", std::process::id());
        let listener = Self {
            name: address.encode_utf16().chain([0]).collect(),
            address,
            acl: only_this_user()?,
            first: AtomicBool::new(true),
            stop: event()?,
            next: Mutex::new(None),
        };
        *lock(&listener.next) = Some(listener.instance()?);
        Ok(listener)
    }

    pub(super) fn address(&self) -> &str {
        &self.address
    }

    /// A new end of the pipe that nobody is connected to.
    fn instance(&self) -> io::Result<Handle> {
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let raw = PSECURITY_DESCRIPTOR((&raw mut descriptor).cast());
        // SAFETY: `descriptor` and the list live until the pipe has copied them.
        unsafe {
            InitializeSecurityDescriptor(raw, DESCRIPTOR_REVISION)?;
            SetSecurityDescriptorDacl(raw, true, Some(self.acl.as_ptr().cast()), false)?;
            SetSecurityDescriptorControl(raw, SE_DACL_PROTECTED, SE_DACL_PROTECTED)?;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: raw.0,
            bInheritHandle: false.into(),
        };
        let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        // Fails when another program already took the name.
        if self.first.load(Ordering::Acquire) {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: the name ends with 0 and the attributes live until the call returns.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(self.name.as_ptr()),
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER,
                BUFFER,
                0,
                Some(&attributes),
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        self.first.store(false, Ordering::Release);
        Ok(Handle(handle))
    }

    pub(super) fn accept(&self) -> io::Result<(End, End, Closer)> {
        let waiting = lock(&self.next).take();
        let pipe = waiting.map_or_else(|| self.instance(), Ok)?;
        let handle = pipe.0;
        let connected = finish(&pipe, &event()?, &self.stop, |raw| {
            // SAFETY: `raw` lives until `finish` has the result.
            unsafe { ConnectNamedPipe(handle, Some(raw)) }
        });
        // Before this connection can end. Without one, the next call tries again.
        *lock(&self.next) = self.instance().ok();
        connected?;
        let shared = Arc::new(Shared {
            pipe,
            stop: event()?,
        });
        let end = || -> io::Result<End> {
            Ok(End {
                shared: Arc::clone(&shared),
                done: event()?,
            })
        };
        Ok((end()?, end()?, Closer(Arc::clone(&shared))))
    }

    /// Wakes [`Self::accept`].
    pub(super) fn stop(&self) {
        // SAFETY: the event lives as long as `self`.
        let _ = unsafe { SetEvent(self.stop.0) };
    }
}

/// An access list with one entry, for the user this process runs as. Without it, Windows lets
/// every user read the pipe.
fn only_this_user() -> io::Result<Vec<u64>> {
    let mut token = HANDLE::default();
    // SAFETY: `token` receives a handle that `Handle` closes.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
    let token = Handle(token);
    // Holds TOKEN_USER and the user's id behind it; u64 for the alignment.
    let mut user = [0_u64; 64];
    let mut used = 0;
    // SAFETY: the buffer and its size match.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(user.as_mut_ptr().cast()),
            size_of_val(&user) as u32,
            &mut used,
        )
    }?;
    // SAFETY: the call above filled the buffer with a TOKEN_USER whose id lies in `user`.
    unsafe {
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let bytes = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + GetLengthSid(sid) as usize;
        let mut acl = vec![0_u64; bytes.div_ceil(8)];
        let raw = acl.as_mut_ptr().cast::<ACL>();
        InitializeAcl(raw, (acl.len() * 8) as u32, ACL_REVISION)?;
        AddAccessAllowedAce(raw, ACL_REVISION, FILE_ALL_ACCESS.0, sid)?;
        Ok(acl)
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows::Win32::Security::{
        EqualSid, GetAce, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
    };

    use super::*;

    #[test]
    fn only_the_same_user_may_open_the_pipe() {
        let listener = Listener::new().unwrap();
        let pipe = listener.instance().unwrap();
        let mut acl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the out pointers live until the call returns; `acl` points into `descriptor`,
        // which this test leaks.
        unsafe {
            GetSecurityInfo(
                pipe.0,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut acl),
                None,
                Some(&mut descriptor),
            )
            .ok()
            .unwrap();
            assert!(!acl.is_null(), "no list means that everyone may open it");
            assert_eq!((*acl).AceCount, 1);
            let mut entry = std::ptr::null_mut();
            GetAce(acl, 0, &mut entry).unwrap();
            let got = PSID((&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast());
            let own = only_this_user().unwrap();
            let mut entry = std::ptr::null_mut();
            GetAce(own.as_ptr().cast(), 0, &mut entry).unwrap();
            let want = PSID((&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast());
            EqualSid(got, want).unwrap();
        }
        // The name cannot be taken twice as the first owner.
        listener.first.store(true, Ordering::Release);
        assert!(listener.instance().is_err());
    }
}
