//! Field offsets from the address library (`field_offset` IDs).
//!
//! Struct layouts move between game patches. A native plugin never hard-codes an offset:
//! it asks the host for the field's offset on the running build and reads through it.
//!
//! ```no_run
//! # fn demo(host: &fablex_sdk::HostApi, player: *mut u8) -> Result<(), fablex_sdk::SdkError> {
//! let health = host.resolve_field("character.health")?;
//! // SAFETY: `player` points at a live character object (from a hook argument).
//! let hp: f32 = unsafe { health.read(player)? };
//! unsafe { health.write(player, hp.max(50.0))? };
//! # Ok(()) }
//! ```

use fablex_abi::{
    FABLEX_VALUE_BOOL, FABLEX_VALUE_F32, FABLEX_VALUE_F64, FABLEX_VALUE_I16, FABLEX_VALUE_I32,
    FABLEX_VALUE_I64, FABLEX_VALUE_I8, FABLEX_VALUE_PTR, FABLEX_VALUE_U16, FABLEX_VALUE_U32,
    FABLEX_VALUE_U64, FABLEX_VALUE_U8,
};

use crate::error::SdkError;

/// A resolved field: offset inside the object and the `FABLEX_VALUE_*` type code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldOffset {
    /// ID the offset came from, for error messages.
    pub id: &'static str,
    /// Byte offset inside the object on the running build.
    pub offset: u32,
    /// `FABLEX_VALUE_*` code (0 when the host did not say).
    pub value_type: u32,
}

/// Rust types a field can be read as, with the `FABLEX_VALUE_*` codes they match.
pub trait FieldScalar: Copy {
    /// Type codes this Rust type may read or write.
    const CODES: &'static [u32];
}

macro_rules! scalar {
    ($t:ty, $($code:expr),+) => {
        impl FieldScalar for $t {
            const CODES: &'static [u32] = &[$($code),+];
        }
    };
}
scalar!(i8, FABLEX_VALUE_I8);
scalar!(u8, FABLEX_VALUE_U8);
scalar!(i16, FABLEX_VALUE_I16);
scalar!(u16, FABLEX_VALUE_U16);
scalar!(i32, FABLEX_VALUE_I32);
scalar!(u32, FABLEX_VALUE_U32);
scalar!(i64, FABLEX_VALUE_I64);
scalar!(u64, FABLEX_VALUE_U64, FABLEX_VALUE_PTR);
scalar!(usize, FABLEX_VALUE_PTR, FABLEX_VALUE_U64);
scalar!(f32, FABLEX_VALUE_F32);
scalar!(f64, FABLEX_VALUE_F64);
scalar!(bool, FABLEX_VALUE_BOOL);

impl FieldOffset {
    fn check<T: FieldScalar>(&self, object: *const u8) -> Result<(), SdkError> {
        if object.is_null() {
            return Err(SdkError::InvalidArgument {
                context: "FieldOffset",
                detail: format!("null object for field '{}'", self.id),
            });
        }
        if self.value_type != 0 && !T::CODES.contains(&self.value_type) {
            return Err(SdkError::InvalidArgument {
                context: "FieldOffset",
                detail: format!(
                    "field '{}' has type code {}, not {}",
                    self.id,
                    self.value_type,
                    core::any::type_name::<T>()
                ),
            });
        }
        Ok(())
    }

    /// Reads the field of `object`.
    ///
    /// # Safety
    ///
    /// `object` must point to a live object of the field's owner type (or a subclass).
    /// Errors only cover a null object and a type mismatch; a wrong pointer is undefined
    /// behavior, as with any native pointer.
    #[allow(unsafe_code)]
    pub unsafe fn read<T: FieldScalar>(&self, object: *const u8) -> Result<T, SdkError> {
        self.check::<T>(object)?;
        // SAFETY: Caller guarantees `object` is a live object containing this field.
        Ok(unsafe {
            object
                .add(self.offset as usize)
                .cast::<T>()
                .read_unaligned()
        })
    }

    /// Writes the field of `object`.
    ///
    /// # Safety
    ///
    /// As [`Self::read`], and the game must tolerate the field changing at this point.
    #[allow(unsafe_code)]
    pub unsafe fn write<T: FieldScalar>(&self, object: *mut u8, value: T) -> Result<(), SdkError> {
        self.check::<T>(object)?;
        // SAFETY: Caller guarantees `object` is a live object containing this field.
        unsafe {
            object
                .add(self.offset as usize)
                .cast::<T>()
                .write_unaligned(value);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;

    #[repr(C)]
    struct Obj {
        vtable: u64,
        hp: f32,
        gold: i32,
    }

    #[test]
    fn reads_writes_and_checks_types() {
        let mut o = Obj {
            vtable: 0,
            hp: 10.0,
            gold: 5,
        };
        let p = core::ptr::addr_of_mut!(o).cast::<u8>();
        let hp = FieldOffset {
            id: "character.health",
            offset: 8,
            value_type: FABLEX_VALUE_F32,
        };
        assert_eq!(unsafe { hp.read::<f32>(p) }.unwrap(), 10.0);
        unsafe { hp.write(p, 99.0f32) }.unwrap();
        assert_eq!(o.hp, 99.0);
        assert!(unsafe { hp.read::<i32>(p) }.is_err());
        assert!(unsafe { hp.read::<f32>(core::ptr::null()) }.is_err());
        let gold = FieldOffset {
            id: "player.gold",
            offset: 12,
            value_type: 0,
        };
        assert_eq!(unsafe { gold.read::<i32>(p) }.unwrap(), 5);
        assert_eq!(o.vtable, 0);
    }
}
