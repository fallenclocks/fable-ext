//! Tightly scoped FFI validation, bounded host buffer reads, panic barriers, and
//! callback ownership helpers.

use core::ffi::c_void;
use std::fmt;
use std::sync::{Arc, Mutex};

use fablex_abi::{has_valid_struct_size, FablexStatus};
#[cfg(feature = "experimental-domains")]
use fablex_abi::{
    is_domain_version_compatible, unpack_domain_version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
};

use crate::error::SdkError;

/// Maximum byte size accepted from a host two-call buffer query (16 MiB).
pub const MAX_HOST_BUFFER_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of sizing/retry attempts during a host two-call buffer read.
const MAX_BUFFER_RESIZE_ATTEMPTS: usize = 4;

/// Validates a raw C ABI vtable pointer (`raw`) BEFORE forming a Rust reference `&T`.
///
/// Checks non-null, alignment of `T`, and reads ONLY the `struct_size: u32` field at
/// offset 0 to verify `actual_size >= size_of::<T>()` prior to dereferencing `&*raw`.
///
/// # Safety
///
/// When `raw` is non-null and aligned for `T`, at least the first 4 bytes (`struct_size`)
/// must be readable and initialized; if `struct_size >= size_of::<T>()`, the full
/// `T` value at `raw` must be valid, initialized, and immutable for `'a`.
#[cfg(feature = "experimental-domains")]
#[allow(unsafe_code)]
pub(crate) unsafe fn validate_vtable_ptr<'a, T>(
    raw: *const T,
    context: &'static str,
) -> Result<&'a T, SdkError> {
    const {
        assert!(core::mem::align_of::<T>() >= core::mem::align_of::<u32>());
        assert!(core::mem::size_of::<T>() >= core::mem::size_of::<u32>());
    }

    if raw.is_null() {
        return Err(SdkError::NullPointer { context });
    }
    let addr = raw as usize;
    let align = core::mem::align_of::<T>();
    if !addr.is_multiple_of(align) {
        return Err(SdkError::MisalignedPointer {
            context,
            addr,
            required_align: align,
        });
    }

    // SAFETY: `raw` is non-null and aligned to at least `align_of::<u32>()`; caller
    // guarantees the offset-0 `struct_size: u32` header is readable and initialized.
    let actual_size = unsafe { raw.cast::<u32>().read() };
    let min_required = core::mem::size_of::<T>();
    if !has_valid_struct_size(actual_size, min_required) {
        return Err(SdkError::InvalidStructSize {
            context,
            actual: actual_size,
            min_required,
        });
    }

    // SAFETY: We verified non-null, alignment for `T`, and `struct_size >= size_of::<T>()`.
    // Caller guarantees the full `T` allocation is valid and immutable for `'a`.
    Ok(unsafe { &*raw })
}

/// Validates a raw C ABI vtable pointer (`raw`) against `min_required` bytes (`<= size_of::<T>()`)
/// and copies only the initialized prefix `min(actual_size as usize, size_of::<T>())` into a
/// zero-initialized owned `T` value without ever forming `&T` over unallocated trailing bytes.
///
/// Any trailing `Option<extern "C" fn(...)>` pointers past `actual_size` remain `None`.
///
/// # Safety
///
/// When `raw` is non-null and aligned for `T`, at least the first 4 bytes (`struct_size`)
/// must be readable and initialized; if `struct_size >= min_required`, at least
/// `min(struct_size as usize, size_of::<T>())` bytes at `raw` must be valid and initialized,
/// and all zero bytes in any trailing suffix of `T` must be a valid bit pattern for `T`.
#[allow(unsafe_code)]
pub(crate) unsafe fn validate_prefix_vtable_copy<T: Copy>(
    raw: *const T,
    min_required: usize,
    context: &'static str,
) -> Result<(T, u32), SdkError> {
    const {
        assert!(core::mem::align_of::<T>() >= core::mem::align_of::<u32>());
        assert!(core::mem::size_of::<T>() >= core::mem::size_of::<u32>());
    }
    debug_assert!(min_required >= core::mem::size_of::<u32>());
    debug_assert!(min_required <= core::mem::size_of::<T>());

    if raw.is_null() {
        return Err(SdkError::NullPointer { context });
    }
    let addr = raw as usize;
    let align = core::mem::align_of::<T>();
    if !addr.is_multiple_of(align) {
        return Err(SdkError::MisalignedPointer {
            context,
            addr,
            required_align: align,
        });
    }

    // SAFETY: `raw` is non-null and aligned to at least `align_of::<u32>()`; caller
    // guarantees the offset-0 `struct_size: u32` header is readable and initialized.
    let actual_size = unsafe { raw.cast::<u32>().read() };
    if !has_valid_struct_size(actual_size, min_required) {
        return Err(SdkError::InvalidStructSize {
            context,
            actual: actual_size,
            min_required,
        });
    }

    let copy_len = (actual_size as usize).min(core::mem::size_of::<T>());
    let mut dst = core::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: `copy_len <= size_of::<T>()` and `raw` has at least `copy_len` readable bytes;
    // `dst` is uniquely owned stack storage where all-zero is valid for C-ABI vtable structs.
    unsafe {
        core::ptr::copy_nonoverlapping(raw.cast::<u8>(), dst.as_mut_ptr().cast::<u8>(), copy_len);
        Ok((dst.assume_init(), actual_size))
    }
}

/// Validates that a caller-supplied `min_version` targets a `0.x-experimental` (`V0`)
/// domain vtable (major version `0`) and clamps `0.0` up to `0.1`
/// ([`FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1`]).
///
/// Prevents safe callers from requesting major `>= 1` (which would cause V0/V1 vtable
/// layout type confusion if a host served a breaking V1 struct) or accepting a `0.0` vtable.
#[cfg(feature = "experimental-domains")]
pub(crate) fn validate_v0_min_version(
    domain: &'static str,
    min_version: u32,
) -> Result<u32, SdkError> {
    let (min_major, _) = unpack_domain_version(min_version);
    if min_major != 0 {
        return Err(SdkError::DomainVersionMismatch {
            domain,
            actual: min_version,
            min_required: FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1,
        });
    }
    Ok(min_version.max(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1))
}

/// Validates that a returned domain vtable version shares the expected major version
/// and satisfies `actual_minor >= min_minor`.
#[cfg(feature = "experimental-domains")]
pub(crate) fn validate_domain_version(
    domain: &'static str,
    actual_version: u32,
    min_version: u32,
) -> Result<(), SdkError> {
    if !is_domain_version_compatible(actual_version, min_version) {
        return Err(SdkError::DomainVersionMismatch {
            domain,
            actual: actual_version,
            min_required: min_version,
        });
    }
    Ok(())
}

/// Executes a bounded two-call buffer sizing loop against a host C ABI reader
/// (`cosave_get` or `get_config_toml`).
///
/// Enforces [`MAX_HOST_BUFFER_BYTES`], strictly increasing buffer sizes across at most
/// 4 attempts, and `out_len <= buf.len()` on `Ok`.
pub(crate) fn read_host_bytes<F>(
    operation: &'static str,
    allow_not_found: bool,
    mut call: F,
) -> Result<Option<Vec<u8>>, SdkError>
where
    F: FnMut(*mut u8, usize, *mut usize) -> FablexStatus,
{
    let mut buf: Vec<u8> = Vec::new();

    for attempt in 0..MAX_BUFFER_RESIZE_ATTEMPTS {
        let mut out_len: usize = 0;
        let ptr = if buf.is_empty() {
            core::ptr::null_mut()
        } else {
            buf.as_mut_ptr()
        };

        let status = call(ptr, buf.len(), &mut out_len);
        match status {
            FablexStatus::Ok => {
                if out_len > buf.len() {
                    return Err(SdkError::BufferSizing {
                        operation,
                        detail: format!(
                            "host reported {out_len} written bytes exceeding buffer capacity {}",
                            buf.len()
                        ),
                    });
                }
                buf.truncate(out_len);
                return Ok(Some(buf));
            }
            FablexStatus::ErrNotFound if allow_not_found => return Ok(None),
            FablexStatus::ErrBufferTooSmall => {
                if out_len == 0 || out_len <= buf.len() {
                    return Err(SdkError::BufferSizing {
                        operation,
                        detail: format!(
                            "host returned ErrBufferTooSmall with non-increasing required length {out_len} (current capacity {})",
                            buf.len()
                        ),
                    });
                }
                if out_len > MAX_HOST_BUFFER_BYTES {
                    return Err(SdkError::BufferSizing {
                        operation,
                        detail: format!(
                            "host requested {out_len} bytes exceeding MAX_HOST_BUFFER_BYTES ({MAX_HOST_BUFFER_BYTES})"
                        ),
                    });
                }
                if attempt + 1 == MAX_BUFFER_RESIZE_ATTEMPTS {
                    break;
                }
                buf.resize(out_len, 0);
            }
            other => {
                return Err(SdkError::HostStatus {
                    operation,
                    status: other,
                    code: other.as_i32(),
                });
            }
        }
    }

    Err(SdkError::BufferSizing {
        operation,
        detail: "buffer size did not stabilize within retry limit".to_owned(),
    })
}

/// Converts a host [`FablexStatus`] into `Result<(), SdkError>`.
pub(crate) fn check_host_status(
    operation: &'static str,
    status: FablexStatus,
) -> Result<(), SdkError> {
    if status.is_ok() {
        Ok(())
    } else {
        Err(SdkError::HostStatus {
            operation,
            status,
            code: status.as_i32(),
        })
    }
}

/// Catches any Rust unwind at an `extern "C"` boundary returning [`FablexStatus`],
/// converting panics into [`FablexStatus::ErrInternal`].
pub(crate) fn catch_ffi_panic<F: FnOnce() -> FablexStatus>(f: F) -> FablexStatus {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(status) => status,
        Err(_) => FablexStatus::ErrInternal,
    }
}

/// Catches any Rust unwind at a void-returning `extern "C"` callback trampoline.
#[cfg(feature = "experimental-domains")]
pub(crate) fn catch_void_ffi_panic<F: FnOnce()>(f: F) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
}

/// Type-erased RAII holder for boxed callback closures registered with a C host.
///
/// Reclaimed cleanly during plugin `on_unload` inside `catch_unwind`.
pub(crate) struct OwnedCallback {
    raw: *mut c_void,
    drop_fn: unsafe fn(*mut c_void),
}

// SAFETY: `OwnedCallback` is only constructed from `Box<T>` where `T: Send + 'static` or a count of
// an `Arc<T>` where `T: Send + Sync + 'static`, and retains exclusive ownership of the boxed closure until dropped on plugin unload.
#[allow(unsafe_code)]
unsafe impl Send for OwnedCallback {}

impl fmt::Debug for OwnedCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedCallback")
            .field("registered", &(!self.raw.is_null()))
            .finish()
    }
}

impl OwnedCallback {
    /// Wraps a raw pointer previously created via `Box::into_raw` for deferred cleanup.
    ///
    /// # Safety
    ///
    /// `ptr` must originate from `Box::into_raw(Box::new(...))` of type `T` and must not
    /// be freed elsewhere before this `OwnedCallback` is dropped.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw_box<T: Send + 'static>(ptr: *mut T) -> Self {
        unsafe fn drop_boxed<T>(p: *mut c_void) {
            if !p.is_null() {
                // SAFETY: `p` was produced by `Box::into_raw` for `T` and is dropped once.
                let _ = unsafe { Box::from_raw(p.cast::<T>()) };
            }
        }
        Self {
            raw: ptr.cast::<c_void>(),
            drop_fn: drop_boxed::<T>,
        }
    }

    /// Wraps one reference count previously given out via `Arc::into_raw`.
    ///
    /// # Safety
    ///
    /// `ptr` must originate from `Arc::into_raw` for type `T`, and that count must not be
    /// released elsewhere.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn from_raw_arc<T: Send + Sync + 'static>(ptr: *const T) -> Self {
        unsafe fn release_count<T>(p: *mut c_void) {
            // SAFETY: `p` came from `Arc::into_raw` for `T`, and its count is released once.
            unsafe { Arc::decrement_strong_count(p.cast::<T>().cast_const()) };
        }
        Self {
            raw: ptr.cast_mut().cast::<c_void>(),
            drop_fn: release_count::<T>,
        }
    }
}

impl Drop for OwnedCallback {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let ptr = core::mem::replace(&mut self.raw, core::ptr::null_mut());
        if !ptr.is_null() {
            let drop_fn = self.drop_fn;
            // Catch any panic inside a user closure's `Drop` impl so unload never unwinds across FFI.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: `ptr` is non-null, uniquely owned by `self`, and dropped exactly once.
                unsafe { drop_fn(ptr) };
            }));
        }
    }
}

/// Records an `OwnedCallback` into an optional plugin cleanup sink.
///
/// When called outside a plugin lifecycle (no sink attached), intentionally forgets
/// the `OwnedCallback` so the callback remains valid for `'static` instead of causing UAF.
pub(crate) fn retain_callback(sink: Option<&Mutex<Vec<OwnedCallback>>>, owned: OwnedCallback) {
    if let Some(sink) = sink {
        let mut guard = sink.lock().unwrap_or_else(|p| p.into_inner());
        guard.push(owned);
    } else {
        core::mem::forget(owned);
    }
}
