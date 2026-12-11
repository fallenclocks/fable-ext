//! Checked access to the game's own memory for field accessors and the explorer.
//!
//! Reads go through `ReadProcessMemory` on the current process, which fails cleanly on
//! an unmapped or guarded page instead of faulting. Writes are allowed only on committed
//! read-write data pages (never code, never read-only data, never guard pages) and then
//! go through `WriteProcessMemory`, so a page freed in between fails cleanly too.

use fablex_bridge_api::MemoryAccess;

/// Largest single read or write accepted.
pub const MAX_ACCESS_BYTES: usize = 0x1000;

/// [`MemoryAccess`] for the game process this runtime is loaded into.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessMemory;

fn check_len(address: u64, len: usize) -> Result<(), String> {
    if len == 0 || len > MAX_ACCESS_BYTES {
        return Err(format!(
            "access of {len} bytes refused (1..={MAX_ACCESS_BYTES})"
        ));
    }
    if address < 0x1_0000 || address.checked_add(len as u64).is_none() {
        return Err(format!("0x{address:X} is not a valid object address"));
    }
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use core::ffi::c_void;

    use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
    use windows::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_READWRITE,
        PAGE_WRITECOPY,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    pub(super) fn read(address: u64, out: &mut [u8]) -> Result<(), String> {
        let mut done = 0usize;
        // SAFETY: ReadProcessMemory on our own process copies into `out` (len checked) and
        // fails, rather than faults, when any source page is not readable.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                address as *const c_void,
                out.as_mut_ptr().cast(),
                out.len(),
                Some(&mut done),
            )
        };
        match ok {
            Ok(()) if done == out.len() => Ok(()),
            _ => Err(format!("0x{address:X}: memory is not readable")),
        }
    }

    fn writable(address: u64, len: usize) -> Result<(), String> {
        let end = address + len as u64;
        let mut cursor = address;
        while cursor < end {
            let mut mbi = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: VirtualQuery only reads page attributes.
            let n = unsafe {
                VirtualQuery(
                    Some(cursor as *const c_void),
                    &mut mbi,
                    core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if n == 0 || mbi.RegionSize == 0 {
                return Err(format!("0x{cursor:X}: memory is not mapped"));
            }
            let protect = mbi.Protect;
            let plain = protect.0 & !PAGE_GUARD.0;
            if mbi.State != MEM_COMMIT
                || protect.0 & PAGE_GUARD.0 != 0
                || !(plain == PAGE_READWRITE.0 || plain == PAGE_WRITECOPY.0)
            {
                return Err(format!(
                    "0x{cursor:X}: refusing to write to a page that is not plain read-write data"
                ));
            }
            cursor = mbi.BaseAddress as u64 + mbi.RegionSize as u64;
        }
        Ok(())
    }

    pub(super) fn write(address: u64, bytes: &[u8]) -> Result<(), String> {
        writable(address, bytes.len())?;
        let mut done = 0usize;
        // SAFETY: The destination was checked to be committed read-write data above;
        // WriteProcessMemory fails cleanly if it was freed in between.
        let ok = unsafe {
            WriteProcessMemory(
                GetCurrentProcess(),
                address as *const c_void,
                bytes.as_ptr().cast(),
                bytes.len(),
                Some(&mut done),
            )
        };
        match ok {
            Ok(()) if done == bytes.len() => Ok(()),
            _ => Err(format!("0x{address:X}: write failed")),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn read(address: u64, _out: &mut [u8]) -> Result<(), String> {
        Err(format!(
            "0x{address:X}: game memory is only readable inside the game on Windows"
        ))
    }

    pub(super) fn write(address: u64, _bytes: &[u8]) -> Result<(), String> {
        Err(format!(
            "0x{address:X}: game memory is only writable inside the game on Windows"
        ))
    }
}

impl MemoryAccess for ProcessMemory {
    fn read(&self, address: u64, out: &mut [u8]) -> Result<(), String> {
        check_len(address, out.len())?;
        imp::read(address, out)
    }

    fn write(&self, address: u64, bytes: &[u8]) -> Result<(), String> {
        check_len(address, bytes.len())?;
        imp::write(address, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_null_huge_and_wrapping_access() {
        let m = ProcessMemory;
        let mut b = [0u8; 4];
        assert!(m.read(0, &mut b).unwrap_err().contains("not a valid"));
        assert!(m.read(u64::MAX - 1, &mut b).is_err());
        let mut big = vec![0u8; MAX_ACCESS_BYTES + 1];
        assert!(m.read(0x10_0000, &mut big).unwrap_err().contains("refused"));
        assert!(m.write(0x10, &[1]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn reads_and_writes_own_heap_but_not_code() {
        let m = ProcessMemory;
        let mut target = Box::new(41u32);
        let addr = std::ptr::addr_of_mut!(*target) as u64;
        let mut b = [0u8; 4];
        m.read(addr, &mut b).unwrap();
        assert_eq!(u32::from_le_bytes(b), 41);
        m.write(addr, &42u32.to_le_bytes()).unwrap();
        assert_eq!(*target, 42);
        let code = refuses_null_huge_and_wrapping_access as *const () as usize as u64;
        assert!(m.write(code, &[0x90]).is_err());
        let rodata = "literal".as_ptr() as u64;
        assert!(m.write(rodata, &[0]).is_err());
    }
}
