//! Stable C ABI definitions, host API vtable, and six `0.x-experimental` COM-style
//! domain vtables for FableExt Tier 3 native plugins.
//!
//! This crate has zero runtime dependencies and zero OS/engine imports. All exported
//! ABI structures use `#[repr(C)]` (or `#[repr(transparent)]` / fixed-width `#[repr]`)
//! and carry forward-compatible `struct_size` and version headers.

#![deny(missing_docs)]

mod constants;
mod domains;
mod types;
mod vtable;

pub use constants::*;
pub use domains::*;
pub use types::*;
pub use vtable::*;

/// Canonical workspace crate name for `fablex-abi`.
pub const CRATE_NAME: &str = "fablex-abi";

#[cfg(test)]
mod tests {
    use core::mem::size_of;

    use super::*;

    #[test]
    fn abi_compatibility_matrix() {
        assert!(is_abi_compatible(1, 0, 1, 0));
        assert!(is_abi_compatible(1, 0, 1, 5));
        assert!(is_abi_compatible(1, 3, 1, 3));
        assert!(!is_abi_compatible(1, 4, 1, 3));
        assert!(!is_abi_compatible(2, 0, 1, 9));
        assert!(!is_abi_compatible(0, 1, 1, 0));
        // 0.x: every minor is its own breaking epoch.
        assert!(is_abi_compatible(0, 1, 0, 1));
        assert!(!is_abi_compatible(0, 1, 0, 2));
        assert!(!is_abi_compatible(0, 2, 0, 1));
        assert!(!is_abi_compatible(1, 0, 0, 1));

        // Supported range check (including 0.x -> 1.0 transition without rebuilds).
        assert_eq!(
            check_abi_range(0, 3, 0, 3, 1, 0),
            AbiCompatibility::Compatible
        );
        assert_eq!(
            check_abi_range(1, 0, 0, 3, 1, 0),
            AbiCompatibility::Compatible
        );
        assert_eq!(
            check_abi_range(0, 2, 0, 3, 1, 0),
            AbiCompatibility::PluginTooOld
        );
        assert_eq!(
            check_abi_range(1, 1, 0, 3, 1, 0),
            AbiCompatibility::HostTooOld
        );
        assert_eq!(
            check_abi_for_host(FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR),
            AbiCompatibility::Compatible
        );
        assert!(is_abi_compatible_for_host(
            FABLEX_ABI_MAJOR,
            FABLEX_ABI_MINOR
        ));
    }

    #[test]
    fn struct_size_and_domain_version_checks() {
        assert!(has_valid_struct_size(88, 88));
        assert!(has_valid_struct_size(128, 88));
        assert!(!has_valid_struct_size(87, 88));
        assert!(!has_valid_struct_size(0, 4));
        assert!(has_valid_struct_size(0, 0));

        assert_eq!(
            pack_domain_version(0, 1),
            FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1
        );
        assert_eq!(
            unpack_domain_version(FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1),
            (0, 1)
        );
        assert_eq!(unpack_domain_version(pack_domain_version(2, 15)), (2, 15));

        assert!(is_domain_version_compatible(
            pack_domain_version(0, 1),
            pack_domain_version(0, 1)
        ));
        assert!(is_domain_version_compatible(
            pack_domain_version(0, 3),
            pack_domain_version(0, 1)
        ));
        assert!(!is_domain_version_compatible(
            pack_domain_version(0, 1),
            pack_domain_version(0, 2)
        ));
        assert!(!is_domain_version_compatible(
            pack_domain_version(1, 0),
            pack_domain_version(0, 1)
        ));
    }

    #[test]
    #[allow(unsafe_code)]
    fn fablex_str_and_bytes_safety_invariants() {
        let empty_str = FablexStr::empty();
        assert!(empty_str.is_empty());
        assert_eq!(empty_str, FablexStr::default());
        assert_eq!(FablexStr::from_str(""), empty_str);
        assert!(FablexStr::from_str("").ptr.is_null());
        // SAFETY: `len == 0` never dereferences `ptr`.
        assert_eq!(unsafe { empty_str.as_bytes() }, Ok(&[][..]));
        // SAFETY: `len == 0` never dereferences `ptr`.
        assert_eq!(unsafe { empty_str.as_str() }, Ok(""));

        let null_nonzero = FablexStr {
            ptr: core::ptr::null(),
            len: 5,
        };
        // SAFETY: Null pointer is rejected before slice construction.
        assert_eq!(
            unsafe { null_nonzero.as_bytes() },
            Err(FablexStatus::ErrInvalidArg)
        );
        // SAFETY: Null pointer is rejected before slice construction.
        assert_eq!(
            unsafe { null_nonzero.as_str() },
            Err(FablexStatus::ErrInvalidArg)
        );

        let oversized_str = FablexStr {
            ptr: b"a".as_ptr(),
            len: (isize::MAX as usize) + 1,
        };
        // SAFETY: Oversized length is rejected before slice construction.
        assert_eq!(
            unsafe { oversized_str.as_bytes() },
            Err(FablexStatus::ErrInvalidArg)
        );

        let valid_text = "albion_mod";
        let borrowed = FablexStr::from_str(valid_text);
        assert!(!borrowed.is_empty());
        // SAFETY: `valid_text` is alive and immutable for this call.
        assert_eq!(unsafe { borrowed.as_str() }, Ok("albion_mod"));

        let bad_utf8 = [0xFFu8, 0xFE, 0xFD];
        let invalid_str = FablexStr {
            ptr: bad_utf8.as_ptr(),
            len: bad_utf8.len(),
        };
        // SAFETY: `bad_utf8` is a valid initialized slice.
        assert_eq!(
            unsafe { invalid_str.as_str() },
            Err(FablexStatus::ErrInvalidArg)
        );

        let empty_bytes = FablexBytes::empty();
        assert!(empty_bytes.is_empty());
        assert_eq!(empty_bytes, FablexBytes::default());
        assert_eq!(FablexBytes::from_slice(&[]), empty_bytes);
        assert!(FablexBytes::from_slice(&[]).ptr.is_null());
        // SAFETY: `len == 0` never dereferences `ptr`.
        assert_eq!(unsafe { empty_bytes.as_slice() }, Ok(&[][..]));

        let null_bytes = FablexBytes {
            ptr: core::ptr::null(),
            len: 1,
        };
        // SAFETY: Null pointer is rejected before slice construction.
        assert_eq!(
            unsafe { null_bytes.as_slice() },
            Err(FablexStatus::ErrInvalidArg)
        );

        let oversized_bytes = FablexBytes {
            ptr: b"x".as_ptr(),
            len: (isize::MAX as usize) + 1,
        };
        // SAFETY: Oversized length is rejected before slice construction.
        assert_eq!(
            unsafe { oversized_bytes.as_slice() },
            Err(FablexStatus::ErrInvalidArg)
        );

        let raw_payload = [1u8, 2, 3, 4];
        let valid_bytes = FablexBytes::from_slice(&raw_payload);
        // SAFETY: `raw_payload` is alive and immutable for this call.
        assert_eq!(unsafe { valid_bytes.as_slice() }, Ok(&raw_payload[..]));
    }

    #[test]
    fn enum_discriminant_round_trips() {
        let statuses = [
            FablexStatus::Ok,
            FablexStatus::ErrInvalidArg,
            FablexStatus::ErrNotFound,
            FablexStatus::ErrAbiMismatch,
            FablexStatus::ErrDomainUnavailable,
            FablexStatus::ErrPermissionDenied,
            FablexStatus::ErrQuotaExceeded,
            FablexStatus::ErrConflict,
            FablexStatus::ErrBufferTooSmall,
            FablexStatus::ErrIo,
            FablexStatus::ErrInternal,
        ];
        for s in statuses {
            assert_eq!(FablexStatus::from_i32(s.as_i32()), Some(s));
            assert_eq!(s.is_ok(), s == FablexStatus::Ok);
            assert_eq!(s.is_err(), s != FablexStatus::Ok);
            assert!(!format!("{s}").is_empty());
        }
        assert_eq!(FablexStatus::from_i32(-999), None);

        for lvl in [
            FablexLogLevel::Trace,
            FablexLogLevel::Debug,
            FablexLogLevel::Info,
            FablexLogLevel::Warn,
            FablexLogLevel::Error,
        ] {
            assert_eq!(FablexLogLevel::from_u32(lvl.as_u32()), Some(lvl));
            assert!(!format!("{lvl}").is_empty());
        }
        assert_eq!(FablexLogLevel::from_u32(99), None);

        let domains = [
            (FablexDomainId::Character, "character"),
            (FablexDomainId::Ui, "ui"),
            (FablexDomainId::Economy, "economy"),
            (FablexDomainId::NpcSocial, "npc_social"),
            (FablexDomainId::Combat, "combat"),
            (FablexDomainId::World, "world"),
        ];
        for (dom, name) in domains {
            assert_eq!(FablexDomainId::from_u32(dom.as_u32()), Some(dom));
            assert_eq!(dom.as_str(), name);
            assert_eq!(format!("{dom}"), name);
        }
        assert_eq!(FablexDomainId::from_u32(0), None);
        assert_eq!(FablexDomainId::from_u32(7), None);

        for slot in [
            FablexCharacterSlot::Head,
            FablexCharacterSlot::Torso,
            FablexCharacterSlot::Hands,
            FablexCharacterSlot::Legs,
            FablexCharacterSlot::Hair,
            FablexCharacterSlot::Weapon,
        ] {
            assert_eq!(FablexCharacterSlot::from_u32(slot.as_u32()), Some(slot));
        }
        assert_eq!(FablexCharacterSlot::from_u32(6), None);

        assert_eq!(
            FablexMenuEventKind::from_u32(0),
            Some(FablexMenuEventKind::Opened)
        );
        assert_eq!(
            FablexMenuEventKind::from_u32(1),
            Some(FablexMenuEventKind::Closed)
        );
        assert_eq!(FablexMenuEventKind::from_u32(2), None);

        for dmg in [
            FablexDamageKind::Melee,
            FablexDamageKind::Ranged,
            FablexDamageKind::WillSpell,
            FablexDamageKind::Environmental,
        ] {
            assert_eq!(FablexDamageKind::from_u32(dmg.as_u32()), Some(dmg));
        }
        assert_eq!(FablexDamageKind::from_u32(4), None);
    }

    #[test]
    fn handles_vec3_and_vtable_defaults() {
        assert!(!FablexModHandle::INVALID.is_valid());
        assert_eq!(FablexModHandle(42).raw(), 42);
        assert!(FablexModHandle(42).is_valid());
        assert!(!FablexOverrideHandle::INVALID.is_valid());
        assert!(FablexOverrideHandle(7).is_valid());
        assert!(!FablexCallbackHandle::INVALID.is_valid());
        assert!(FablexCallbackHandle(8).is_valid());
        assert!(!FablexEntityHandle::INVALID.is_valid());
        assert!(FablexEntityHandle(9).is_valid());
        assert!(!FablexUiPanelHandle::INVALID.is_valid());
        assert!(FablexUiPanelHandle(10).is_valid());

        let v = FablexVec3::new(1.5, -2.0, 3.25);
        assert_eq!(FablexVec3::from_array(v.to_array()), v);

        let host = FablexHostApi::default();
        assert_eq!(host.struct_size, size_of::<FablexHostApi>() as u32);
        assert_eq!(host.abi_major, FABLEX_ABI_MAJOR);
        assert_eq!(host.abi_minor, FABLEX_ABI_MINOR);
        assert!(!format!("{host:?}").is_empty());

        let plugin = FablexPluginVTable::default();
        assert_eq!(plugin.struct_size, size_of::<FablexPluginVTable>() as u32);
        assert_eq!(plugin.abi_major, FABLEX_ABI_MAJOR);
        assert_eq!(plugin.abi_minor, FABLEX_ABI_MINOR);
        assert!(!format!("{plugin:?}").is_empty());

        let ch = FablexCharacterV0::default();
        assert_eq!(ch.struct_size, size_of::<FablexCharacterV0>() as u32);
        assert_eq!(ch.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{ch:?}").is_empty());

        let ui = FablexUiV0::default();
        assert_eq!(ui.struct_size, size_of::<FablexUiV0>() as u32);
        assert_eq!(ui.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{ui:?}").is_empty());

        let ec = FablexEconomyV0::default();
        assert_eq!(ec.struct_size, size_of::<FablexEconomyV0>() as u32);
        assert_eq!(ec.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{ec:?}").is_empty());

        let npc = FablexNpcSocialV0::default();
        assert_eq!(npc.struct_size, size_of::<FablexNpcSocialV0>() as u32);
        assert_eq!(npc.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{npc:?}").is_empty());

        let cb = FablexCombatV0::default();
        assert_eq!(cb.struct_size, size_of::<FablexCombatV0>() as u32);
        assert_eq!(cb.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{cb:?}").is_empty());

        let wd = FablexWorldV0::default();
        assert_eq!(wd.struct_size, size_of::<FablexWorldV0>() as u32);
        assert_eq!(wd.version, FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1);
        assert!(!format!("{wd:?}").is_empty());
    }
}
