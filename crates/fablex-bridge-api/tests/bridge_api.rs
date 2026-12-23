//! Comprehensive contract, edge-case, concurrency/deadlock, and dyn-compatibility
//! test suite for `fablex-bridge-api`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::thread;

use fablex_abi::{
    FablexCharacterSlot, FablexDamageKind, FablexDomainId, FablexMenuEventKind, FablexStatus,
};
use fablex_bridge_api::{
    BridgeError, BytePattern, CallbackHandle, CharacterSlot, CombatDamageEvent,
    CombatFinisherEvent, DamageKind, DemonDoorEvent, DomainId, EncounterSpawnEvent, EngineBridge,
    EntityHandle, FableCharacterBridge, FableCombatBridge, FableEconomyBridge,
    FableNpcSocialBridge, FableRpgBridge, FableUiBridge, FableWorldBridge, GameBuildInfo,
    HookContext, HookControl, HookPoint, HookValue, InputCaptureState, JobRewardEvent, MenuEvent,
    MenuEventKind, MockCharacterBridge, MockCombatBridge, MockEconomyBridge, MockEngineBridge,
    MockNpcSocialBridge, MockUiBridge, MockWorldBridge, NpcRelationshipEvent, NpcRoutineEvent,
    OverrideHandle, OverrideSource, PriceCalcEvent, PropertyRentEvent, QuestStageEvent,
    RegionStreamEvent, ShopPopulateEvent, ShopStockEntry, SpellUpgradeEvent, UiDrawContext,
    UiPanelHandle, VPath, WardrobeItem, ERROR_CODE_DEVICE_REMOVED, ERROR_CODE_OVERLAY_DISABLED,
    ERROR_CODE_SIGNATURE_AMBIGUOUS, ERROR_CODE_SIGNATURE_UNRESOLVED,
};
use fablex_sdk::{KeybindDescriptor, Modifiers};

// ============================================================================
// 1. Compile-time object safety, Send + Sync + Debug, and ABI conversion proofs
// ============================================================================

#[test]
fn compile_time_dyn_compatibility_and_send_sync_debug_proofs() {
    fn assert_send_sync_debug<T: Send + Sync + Debug>() {}
    fn assert_dyn_engine(_: &dyn EngineBridge) {}
    fn assert_dyn_rpg(_: &dyn FableRpgBridge) {}
    fn assert_dyn_char(_: &dyn FableCharacterBridge) {}
    fn assert_dyn_ui(_: &dyn FableUiBridge) {}
    fn assert_dyn_econ(_: &dyn FableEconomyBridge) {}
    fn assert_dyn_npc(_: &dyn FableNpcSocialBridge) {}
    fn assert_dyn_combat(_: &dyn FableCombatBridge) {}
    fn assert_dyn_world(_: &dyn FableWorldBridge) {}
    fn assert_dyn_persistence(_: &dyn fablex_bridge_api::PersistenceBridge) {}

    assert_send_sync_debug::<MockEngineBridge>();
    assert_send_sync_debug::<MockCharacterBridge>();
    assert_send_sync_debug::<MockUiBridge>();
    assert_send_sync_debug::<MockEconomyBridge>();
    assert_send_sync_debug::<MockNpcSocialBridge>();
    assert_send_sync_debug::<MockCombatBridge>();
    assert_send_sync_debug::<MockWorldBridge>();
    assert_send_sync_debug::<VPath>();
    assert_send_sync_debug::<BytePattern>();
    assert_send_sync_debug::<GameBuildInfo>();
    assert_send_sync_debug::<OverrideSource>();
    assert_send_sync_debug::<HookContext>();
    assert_send_sync_debug::<BridgeError>();

    let bridge = MockEngineBridge::new().with_all_mock_domains();
    assert_dyn_engine(&bridge);
    let rpg = bridge.query_rpg_domain().expect("rpg");
    assert_dyn_rpg(rpg);
    assert_dyn_char(rpg.character().expect("char"));
    assert_dyn_ui(rpg.ui().expect("ui"));
    assert_dyn_econ(rpg.economy().expect("econ"));
    assert_dyn_npc(rpg.npc_social().expect("npc"));
    assert_dyn_combat(rpg.combat().expect("combat"));
    assert_dyn_world(rpg.world().expect("world"));
    let iso = MockEngineBridge::new()
        .with_mock_gameplay()
        .with_cosave_isolation();
    assert_dyn_persistence(iso.query_persistence().expect("persistence enabled"));

    // Lossless DomainId <-> FablexDomainId & serde snake_case round-trip
    for domain in DomainId::ALL {
        let abi_id: FablexDomainId = domain.into();
        assert_eq!(DomainId::from(abi_id), domain);
        assert_eq!(domain.as_str(), abi_id.as_str());
        assert_eq!(DomainId::from_str(domain.as_str()).expect("parse"), domain);
        let json = serde_json::to_string(&domain).expect("ser");
        assert_eq!(json, format!("\"{}\"", domain.as_str()));
        assert_eq!(serde_json::from_str::<DomainId>(&json).expect("de"), domain);
    }

    // Lossless handle & sentinel conversions (matching fablex-abi INVALID = 0, PLAYER = 1)
    assert!(!OverrideHandle::INVALID.is_valid());
    assert_eq!(OverrideHandle::INVALID.raw(), 0);
    assert!(OverrideHandle(7).is_valid());
    assert_eq!(
        fablex_abi::FablexOverrideHandle::from(OverrideHandle::INVALID),
        fablex_abi::FablexOverrideHandle::INVALID
    );
    assert_eq!(
        OverrideHandle::from(fablex_abi::FablexOverrideHandle::from(OverrideHandle(7))),
        OverrideHandle(7)
    );

    assert!(!CallbackHandle::INVALID.is_valid());
    assert_eq!(CallbackHandle::INVALID.raw(), 0);
    assert!(CallbackHandle(9).is_valid());
    assert_eq!(
        fablex_abi::FablexCallbackHandle::from(CallbackHandle::INVALID),
        fablex_abi::FablexCallbackHandle::INVALID
    );
    assert_eq!(
        CallbackHandle::from(fablex_abi::FablexCallbackHandle::from(CallbackHandle(9))),
        CallbackHandle(9)
    );

    assert!(!EntityHandle::INVALID.is_valid());
    assert_eq!(EntityHandle::INVALID.raw(), 0);
    assert!(EntityHandle::PLAYER.is_valid());
    assert_eq!(EntityHandle::PLAYER, EntityHandle(1));
    assert!(fablex_abi::FablexEntityHandle::from(EntityHandle::PLAYER).is_valid());
    assert_eq!(
        fablex_abi::FablexEntityHandle::from(EntityHandle::INVALID),
        fablex_abi::FablexEntityHandle::INVALID
    );
    assert_eq!(
        EntityHandle::from(fablex_abi::FablexEntityHandle::INVALID),
        EntityHandle::INVALID
    );
    assert_ne!(
        EntityHandle::from(fablex_abi::FablexEntityHandle::INVALID),
        EntityHandle::PLAYER
    );
    assert_eq!(
        EntityHandle::from(fablex_abi::FablexEntityHandle::from(EntityHandle(11))),
        EntityHandle(11)
    );

    assert!(!UiPanelHandle::INVALID.is_valid());
    assert_eq!(UiPanelHandle::INVALID.raw(), 0);
    assert!(UiPanelHandle(13).is_valid());
    assert_eq!(
        fablex_abi::FablexUiPanelHandle::from(UiPanelHandle::INVALID),
        fablex_abi::FablexUiPanelHandle::INVALID
    );
    assert_eq!(
        UiPanelHandle::from(fablex_abi::FablexUiPanelHandle::from(UiPanelHandle(13))),
        UiPanelHandle(13)
    );
    for slot in [
        CharacterSlot::Head,
        CharacterSlot::Torso,
        CharacterSlot::Hands,
        CharacterSlot::Legs,
        CharacterSlot::Hair,
        CharacterSlot::Weapon,
    ] {
        let abi_slot: FablexCharacterSlot = slot.into();
        assert_eq!(CharacterSlot::from(abi_slot), slot);
        assert_eq!(
            CharacterSlot::try_from(slot as u32).expect("try_from"),
            slot
        );
    }
    assert!(CharacterSlot::try_from(99).is_err());

    assert_eq!(
        MenuEventKind::from(FablexMenuEventKind::from(MenuEventKind::Opened)),
        MenuEventKind::Opened
    );
    assert_eq!(
        MenuEventKind::from(FablexMenuEventKind::from(MenuEventKind::Closed)),
        MenuEventKind::Closed
    );

    for dk in [
        DamageKind::Melee,
        DamageKind::Ranged,
        DamageKind::WillSpell,
        DamageKind::Environmental,
    ] {
        let abi_dk = FablexDamageKind::try_from(dk).expect("abi dk");
        assert_eq!(DamageKind::from(abi_dk), dk);
    }
    assert!(FablexDamageKind::try_from(DamageKind::Other).is_err());

    // Error code & ABI status mapping
    let sig_err = BridgeError::SignatureUnresolved {
        pattern: "48 8B".into(),
    };
    assert_eq!(sig_err.error_code(), Some(ERROR_CODE_SIGNATURE_UNRESOLVED));
    assert_eq!(sig_err.to_abi_status(), FablexStatus::ErrNotFound);

    let ov_err = BridgeError::OverlayDisabled {
        reason: "safe".into(),
    };
    assert_eq!(ov_err.error_code(), Some(ERROR_CODE_OVERLAY_DISABLED));
    assert_eq!(ov_err.to_abi_status(), FablexStatus::ErrDomainUnavailable);

    let dev_err = BridgeError::DeviceRemoved {
        reason: "reset".into(),
    };
    assert_eq!(dev_err.error_code(), Some(ERROR_CODE_DEVICE_REMOVED));
    assert_eq!(dev_err.to_abi_status(), FablexStatus::ErrInternal);
}

// ============================================================================
// 2. VPath Exhaustive Matrix
// ============================================================================

#[test]
fn vpath_exhaustive_validation_normalization_and_case_insensitive_identity() {
    // Valid strict VPaths
    let max_1024 = "a".repeat(VPath::MAX_LEN);
    let valid_paths = [
        "Media/Data/Items.bxml",
        "items.bxml",
        ".hidden",
        "Media/.config",
        "Media/..weird",
        "Media/file..bxml",
        "Media/...test",
        "Media/console.bxml",
        "Media/nullify/aux_lines.bxml",
        "Media/com10.bxml",
        "Media/Ünïcödé/角色.bxml",
        max_1024.as_str(),
    ];
    for p in valid_paths {
        let vp = VPath::new(p).unwrap_or_else(|e| panic!("expected '{p}' valid: {e}"));
        assert_eq!(vp.as_str(), p);
        assert_eq!(VPath::from_str(p).expect("from_str"), vp);
        let json = serde_json::to_string(&vp).expect("ser");
        assert_eq!(
            serde_json::from_str::<VPath>(&json).expect("de").as_str(),
            p
        );
    }

    // Rejected strict VPaths (must fail new, FromStr, AND serde Deserialize)
    let too_long_1025 = "a".repeat(VPath::MAX_LEN + 1);
    let invalid_paths = [
        "",
        "/Media/Items.bxml",
        "Media/Items.bxml/",
        "Media//Items.bxml",
        ".",
        "..",
        "./a",
        "a/./b",
        "a/.",
        "../a",
        "a/../b",
        "a/..",
        "Media\\Data\\Items.bxml",
        "sub\\core_lib",
        "\\Media\\Items.bxml",
        "C:/Windows/System32",
        "C:\\Windows\\System32",
        "C:relative",
        "file.bxml:stream",
        "Media/bad\0nul",
        "Media/bad\rcr",
        "Media/bad\nlf",
        "Media/bad\ttab",
        "Media/bad\x7fdel",
        "Media/.../test",
        "Media/trailing./x",
        "Media/trailing space /x",
        "Media/file.bxml.",
        "CON",
        "Media/nul",
        "Media/NUL.bxml",
        "Media/con .bxml",
        "Media/Com1.dds",
        "lpt9/x",
        "Media/COM\u{b9}.bxml",
        "Media/conin$",
        "Media/what?.bxml",
        "Media/a*b",
        "Media/a<b",
        "Media/a|b",
        "Media/\"q\"",
        too_long_1025.as_str(),
    ];
    for bad in invalid_paths {
        assert!(
            matches!(VPath::new(bad), Err(BridgeError::InvalidVPath { .. })),
            "VPath::new should reject {bad:?}"
        );
        assert!(
            VPath::from_str(bad).is_err(),
            "FromStr should reject {bad:?}"
        );
        let json = serde_json::to_string(bad).expect("json str");
        assert!(
            serde_json::from_str::<VPath>(&json).is_err(),
            "Deserialize should reject {bad:?}"
        );
    }

    // Explicit backslash normalization
    assert_eq!(
        VPath::normalize("Media\\Data\\Items.bxml")
            .expect("normalize")
            .as_str(),
        "Media/Data/Items.bxml"
    );
    assert_eq!(VPath::normalize("a/b\\c").expect("mixed").as_str(), "a/b/c");
    for bad_norm in [
        "\\a",
        "\\\\server\\share\\a",
        "C:\\a",
        "a\\..\\b",
        "a\\.\\b",
        "a\\\\b",
        "a\\b\\",
    ] {
        assert!(
            VPath::normalize(bad_norm).is_err(),
            "VPath::normalize should reject {bad_norm:?}"
        );
    }

    // from_relative_path (strict parity with $defs/vpath; rejects embedded/trailing '.', '//', trailing '/')
    assert_eq!(
        VPath::from_relative_path(Path::new("Media/Data/Items.bxml"))
            .expect("rel path")
            .as_str(),
        "Media/Data/Items.bxml"
    );
    assert_eq!(
        VPath::from_relative_path(Path::new("items.bxml"))
            .expect("single segment rel path")
            .as_str(),
        "items.bxml"
    );
    for bad_rel in [
        "",
        ".",
        "..",
        "/a/b",
        "/abs/path",
        "../a",
        "../escape",
        "a/../b",
        "./a/b",
        "./cur",
        "a/./b",
        "a/.",
        "a//b",
        "a/b/",
    ] {
        assert!(
            matches!(
                VPath::from_relative_path(Path::new(bad_rel)),
                Err(BridgeError::InvalidVPath { .. })
            ),
            "VPath::from_relative_path should reject {bad_rel:?}"
        );
    }

    // Case-insensitive Eq/Hash/Ord while preserving original casing
    let mixed = VPath::new("Media/Data/Items.bxml").expect("mixed");
    let lower = VPath::new("media/data/items.bxml").expect("lower");
    let upper = VPath::new("MEDIA/DATA/ITEMS.BXML").expect("upper");
    assert_eq!(mixed, lower);
    assert_eq!(mixed, upper);
    assert_eq!(mixed.as_str(), "Media/Data/Items.bxml");
    assert_eq!(mixed.canonical_key(), "media/data/items.bxml");
    assert_eq!(mixed.file_name(), "Items.bxml");
    assert_eq!(mixed.extension(), Some("bxml"));
    assert_eq!(VPath::new(".hidden").expect("dotfile").extension(), None);
    assert_eq!(mixed.parent().expect("parent").as_str(), "Media/Data");
    assert_eq!(
        VPath::new("Media")
            .expect("root")
            .join("Data/Items.bxml")
            .expect("join"),
        lower
    );

    let mut hash_map = HashMap::new();
    hash_map.insert(mixed.clone(), 42);
    assert_eq!(hash_map.get(&lower), Some(&42));
    assert_eq!(hash_map.get(&upper), Some(&42));

    let mut btree = BTreeMap::new();
    btree.insert(mixed, 99);
    assert_eq!(btree.get(&lower), Some(&99));
}

// ============================================================================
// 3. BytePattern Edge Matrix
// ============================================================================

#[test]
fn byte_pattern_parsing_canonical_identity_and_panic_free_scanning() {
    let pat = BytePattern::parse("48 8B 05 ?? ?? ?? ?? 48 85 C0").expect("valid pat");
    assert_eq!(pat.len(), 10);
    assert!(!pat.is_empty());
    assert_eq!(pat.to_string(), "48 8B 05 ?? ?? ?? ?? 48 85 C0");

    // Canonical identity: single '?' and lowercase hex match '??' and uppercase
    let p1 = BytePattern::parse("  48\t? \n c0  ").expect("p1");
    let p2 = BytePattern::parse("48 ?? C0").expect("p2");
    assert_eq!(p1, p2);
    assert_eq!(p1.to_string(), "48 ?? C0");
    let json = serde_json::to_string(&p1).expect("ser");
    assert_eq!(serde_json::from_str::<BytePattern>(&json).expect("de"), p2);

    // Strict rejections
    for bad in [
        "", "   \t\n", "?", "?? ??", "4", "48B", "???", "0x48", "GG", "48\0", "48 8B ZZ",
    ] {
        assert!(
            matches!(
                BytePattern::parse(bad),
                Err(BridgeError::InvalidBytePattern { .. })
            ),
            "BytePattern::parse should reject {bad:?}"
        );
    }

    // Panic-free scanning edge cases
    assert!(p2.scan(&[]).is_empty());
    assert!(p2.scan(&[0x48, 0x01]).is_empty());
    assert_eq!(p2.scan(&[0x48, 0xFF, 0xC0]), vec![0]);
    assert_eq!(p2.scan_first(&[0x00, 0x48, 0x99, 0xC0]), Some(1));
    assert_eq!(p2.scan_first(&[0x00, 0x48, 0x99, 0xC1]), None);
    assert!(!p2.matches_at(&[0x48, 0x00, 0xC0], usize::MAX));

    // Leading wildcard anchor works accurately
    let lead_wc = BytePattern::parse("?? 90 CC").expect("lead_wc");
    assert_eq!(
        lead_wc.scan(&[0xAA, 0x90, 0xCC, 0xBB, 0x90, 0xCC]),
        vec![0, 3]
    );

    // Overlapping matches
    let overlap = BytePattern::parse("AA AA").expect("overlap");
    assert_eq!(overlap.scan(&[0xAA, 0xAA, 0xAA]), vec![0, 1]);
}

#[test]
fn byte_pattern_scan_unique_rejects_missing_and_ambiguous_matches() {
    let pat = BytePattern::parse("48 ?? C0").expect("pat");
    assert_eq!(
        pat.scan_unique(&[0x00, 0x48, 0x99, 0xC0]).expect("unique"),
        1
    );

    let missing = pat
        .scan_unique(&[0x00, 0x48, 0x99, 0xC1])
        .expect_err("missing");
    assert_eq!(missing.error_code(), Some(ERROR_CODE_SIGNATURE_UNRESOLVED));
    assert!(missing.to_string().contains("48 ?? C0"), "{missing}");

    let ambiguous = pat
        .scan_unique(&[0x48, 0x01, 0xC0, 0x90, 0x48, 0x02, 0xC0])
        .expect_err("ambiguous");
    assert_eq!(ambiguous.error_code(), Some(ERROR_CODE_SIGNATURE_AMBIGUOUS));
    assert_eq!(
        ambiguous.to_abi_status(),
        fablex_abi::FablexStatus::ErrNotFound
    );
    match &ambiguous {
        BridgeError::SignatureAmbiguous { offsets, .. } => assert_eq!(offsets, &vec![0, 4]),
        other => panic!("unexpected {other:?}"),
    }
    assert!(ambiguous.to_string().contains("FX-E303"), "{ambiguous}");

    // Reported offsets are capped so a one-byte pattern cannot allocate unboundedly.
    let tiny = BytePattern::parse("90").expect("tiny");
    match tiny.scan_unique(&[0x90; 64]).expect_err("many") {
        BridgeError::SignatureAmbiguous { offsets, .. } => {
            assert_eq!(
                offsets.len(),
                fablex_bridge_api::pattern::MAX_REPORTED_MATCHES
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

// ============================================================================
// 4. MockEngineBridge Core, Deadlock Immunity, Concurrency & All 6 Domains
// ============================================================================

#[test]
fn mock_engine_bridge_overrides_signatures_and_priority_hooks() {
    let custom_build = GameBuildInfo {
        steam_app_id: 2886520,
        steam_build_id: 14_200_001,
        exe_version: "1.0.2".to_owned(),
        exe_sha256: Some("deadbeef".to_owned()),
    };
    let build_json = serde_json::to_string(&custom_build).expect("ser build");
    assert_eq!(
        serde_json::from_str::<GameBuildInfo>(&build_json).expect("de build"),
        custom_build
    );

    let bridge = Arc::new(
        MockEngineBridge::new()
            .with_build_info(custom_build.clone())
            .with_signature_str("48 8B 05 ?? ?? ?? ??", 0x1400_5000)
            .expect("sig"),
    );
    assert_eq!(bridge.build_info(), custom_build);

    // Signature hit & miss (FX-E302)
    assert_eq!(
        bridge
            .resolve_signature(&BytePattern::parse("48 8b 05 ? ? ? ?").expect("pat"))
            .expect("resolve hit"),
        0x1400_5000
    );
    let miss = bridge
        .resolve_signature(&BytePattern::parse("CC CC CC").expect("miss pat"))
        .expect_err("miss");
    assert_eq!(miss.error_code(), Some(ERROR_CODE_SIGNATURE_UNRESOLVED));

    // Override stacking, ASCII case-insensitive resolution, unmount fallback, double-unmount error
    let vp_upper = VPath::new("Media/Data/Items.bxml").expect("vp");
    let vp_lower = VPath::new("media/data/items.bxml").expect("vp");
    let h1 = bridge
        .mount_virtual_override(&vp_upper, OverrideSource::in_memory(b"base".to_vec()))
        .expect("mount 1");
    let h2 = bridge
        .mount_virtual_override(&vp_lower, OverrideSource::in_memory(b"top".to_vec()))
        .expect("mount 2");
    assert_eq!(bridge.mounted_overrides().len(), 2);
    assert_eq!(
        bridge.resolve_override(&vp_lower),
        Some(OverrideSource::in_memory(b"top".to_vec()))
    );
    bridge.unmount_virtual_override(h2).expect("unmount top");
    assert_eq!(
        bridge.resolve_override(&vp_upper),
        Some(OverrideSource::in_memory(b"base".to_vec()))
    );
    assert!(matches!(
        bridge.unmount_virtual_override(h2),
        Err(BridgeError::UnknownHandle {
            kind: "override",
            ..
        })
    ));
    bridge.unmount_virtual_override(h1).expect("unmount base");
    assert_eq!(bridge.resolve_override(&vp_lower), None);

    // Fail-mounts simulation
    bridge.set_fail_mounts(true);
    assert!(matches!(
        bridge.mount_virtual_override(&vp_upper, OverrideSource::file_path("x.bxml")),
        Err(BridgeError::MountFailed { .. })
    ));
    bridge.set_fail_mounts(false);

    // Priority ordering (negative, zero, positive) + FIFO tie-break + StopPropagation + Cancel
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let o1 = Arc::clone(&order);
    let h_pos = bridge
        .register_callback(
            HookPoint::Tick,
            10,
            Arc::new(move |_| {
                o1.lock().expect("lock").push("p10");
                HookControl::Continue
            }),
        )
        .expect("reg");
    let o2 = Arc::clone(&order);
    let _h_zero_a = bridge
        .register_callback(
            HookPoint::Tick,
            0,
            Arc::new(move |_| {
                o2.lock().expect("lock").push("p0_first");
                HookControl::Continue
            }),
        )
        .expect("reg");
    let o3 = Arc::clone(&order);
    let _h_neg = bridge
        .register_callback(
            HookPoint::Tick,
            -5,
            Arc::new(move |_| {
                o3.lock().expect("lock").push("p-5");
                HookControl::Continue
            }),
        )
        .expect("reg");
    let o4 = Arc::clone(&order);
    let _h_zero_b = bridge
        .register_callback(
            HookPoint::Tick,
            0,
            Arc::new(move |_| {
                o4.lock().expect("lock").push("p0_second");
                HookControl::Continue
            }),
        )
        .expect("reg");

    let mut ctx = HookContext::tick(0.016).with_field("frame", 1i64);
    assert_eq!(ctx.get_i64("frame"), Some(1));
    assert_eq!(
        bridge.trigger_hook(HookPoint::Tick, &mut ctx),
        HookControl::Continue
    );
    assert_eq!(
        *order.lock().expect("lock"),
        vec!["p-5", "p0_first", "p0_second", "p10"]
    );
    assert!(!ctx.cancelled);
    bridge.unregister_callback(h_pos).expect("unreg");

    // StopPropagation & Cancel
    let cancel_bridge = MockEngineBridge::new();
    cancel_bridge
        .register_callback(
            HookPoint::AssetResolve,
            0,
            Arc::new(|ctx| {
                ctx.set("step", HookValue::Int(1));
                HookControl::StopPropagation
            }),
        )
        .expect("reg");
    cancel_bridge
        .register_callback(
            HookPoint::AssetResolve,
            1,
            Arc::new(|ctx| {
                ctx.set("step", HookValue::Int(2));
                HookControl::Continue
            }),
        )
        .expect("reg");
    let mut stop_ctx = HookContext::new(HookPoint::AssetResolve);
    assert_eq!(
        cancel_bridge.trigger_hook(HookPoint::AssetResolve, &mut stop_ctx),
        HookControl::StopPropagation
    );
    assert_eq!(stop_ctx.get_i64("step"), Some(1));
    assert!(!stop_ctx.cancelled);

    cancel_bridge
        .register_callback(
            HookPoint::AssetResolve,
            -10,
            Arc::new(|_| HookControl::Cancel),
        )
        .expect("reg");
    let mut cancel_ctx = HookContext::new(HookPoint::AssetResolve);
    assert_eq!(
        cancel_bridge.trigger_hook(HookPoint::AssetResolve, &mut cancel_ctx),
        HookControl::Cancel
    );
    assert!(cancel_ctx.cancelled);

    // Deadlock-free self-unregistration and re-registration inside trigger_hook!
    let reentrant = Arc::new(MockEngineBridge::new());
    let handle_slot: Arc<Mutex<Option<CallbackHandle>>> = Arc::new(Mutex::new(None));
    let b_clone = Arc::clone(&reentrant);
    let slot_clone = Arc::clone(&handle_slot);
    let self_handle = reentrant
        .register_callback(
            HookPoint::Custom("reentrant".into()),
            0,
            Arc::new(move |_| {
                if let Some(h) = *slot_clone.lock().expect("lock") {
                    b_clone.unregister_callback(h).expect("self unreg");
                }
                b_clone
                    .register_callback(
                        HookPoint::Custom("reentrant".into()),
                        5,
                        Arc::new(|_| HookControl::Continue),
                    )
                    .expect("nested reg");
                HookControl::Continue
            }),
        )
        .expect("reg reentrant");
    *handle_slot.lock().expect("lock") = Some(self_handle);

    let mut r_ctx = HookContext::new(HookPoint::Custom("reentrant".into()));
    assert_eq!(
        reentrant.trigger_hook(HookPoint::Custom("reentrant".into()), &mut r_ctx),
        HookControl::Continue
    );
    assert_eq!(
        reentrant.registered_callback_count(&HookPoint::Custom("reentrant".into())),
        1
    );

    // Multi-threaded stress test (concurrent register, trigger, mount, unmount)
    let shared = Arc::new(MockEngineBridge::new());
    let mut threads = Vec::new();
    for t in 0..4usize {
        let s = Arc::clone(&shared);
        threads.push(thread::spawn(move || {
            for i in 0..25usize {
                let vp = VPath::new(format!("Media/Thread{t}/Asset{i}.bxml")).expect("vp");
                let mh = s
                    .mount_virtual_override(&vp, OverrideSource::in_memory(vec![t as u8, i as u8]))
                    .expect("mount");
                let ch = s
                    .register_callback(
                        HookPoint::Tick,
                        i as i32,
                        Arc::new(|_| HookControl::Continue),
                    )
                    .expect("reg");
                let mut tc = HookContext::tick(0.016);
                let _ = s.trigger_hook(HookPoint::Tick, &mut tc);
                s.unregister_callback(ch).expect("unreg");
                s.unmount_virtual_override(mh).expect("unmount");
            }
        }));
    }
    for th in threads {
        th.join().expect("thread join");
    }
    assert_eq!(shared.mounted_overrides().len(), 0);
    assert_eq!(shared.total_callback_count(), 0);
}

#[test]
fn mock_engine_bridge_degraded_domains_safe_mode_ui_and_all_six_domains_round_trip() {
    // 1. Degraded domain configuration
    let degraded = MockEngineBridge::new()
        .with_all_mock_domains()
        .with_domain_enabled(FablexDomainId::Economy, false);
    let rpg = degraded.query_rpg_domain().expect("rpg");
    assert!(rpg.character().is_some());
    assert!(rpg.ui().is_some());
    assert!(rpg.economy().is_none());
    assert!(rpg.npc_social().is_some());
    assert!(rpg.combat().is_some());
    assert!(rpg.world().is_some());

    let matrix = rpg.availability_matrix();
    assert_eq!(matrix.get(&DomainId::Economy), Some(&false));
    assert_eq!(matrix.get(&DomainId::Ui), Some(&true));
    assert!(!rpg.is_domain_available(DomainId::Economy));
    assert!(rpg.is_domain_available(DomainId::World));

    // Entire RPG facade disabled
    let no_rpg = MockEngineBridge::new().with_rpg_bridge_available(false);
    assert!(no_rpg.query_rpg_domain().is_none());

    // 2. Safe-mode UI (FX-E310)
    let safe_mode = MockEngineBridge::new()
        .with_all_mock_domains()
        .with_overlay_enabled(false);
    let ui_safe = safe_mode.query_rpg_domain().expect("rpg").ui().expect("ui");
    assert!(!ui_safe.is_overlay_enabled());
    let err = ui_safe
        .register_panel("albion_ui", "Overlay", Arc::new(|_| {}))
        .expect_err("overlay disabled must error");
    assert_eq!(err.error_code(), Some(ERROR_CODE_OVERLAY_DISABLED));

    // 3. Full functional round-trip across ALL 6 mock domains
    let bridge = MockEngineBridge::new().with_all_mock_domains();
    let rpg = bridge.query_rpg_domain().expect("rpg");

    // Character
    let ch = rpg.character().expect("char");
    let crown = VPath::new("Media/Hero/Crown.modelbin").expect("vp");
    ch.set_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Head, &crown)
        .expect("set slot");
    assert_eq!(
        ch.get_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Head)
            .expect("get slot"),
        Some(crown.clone())
    );
    ch.clear_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Head)
        .expect("clear slot");
    assert_eq!(
        ch.get_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Head)
            .expect("get cleared"),
        None
    );
    assert_eq!(
        ch.get_morph_weight(EntityHandle::PLAYER, "tall")
            .expect("default morph"),
        0.0
    );
    ch.set_morph_weight(EntityHandle::PLAYER, "tall", 0.65)
        .expect("set morph");
    assert_eq!(
        ch.get_morph_weight(EntityHandle::PLAYER, "tall")
            .expect("get morph"),
        0.65
    );
    ch.register_wardrobe_item(WardrobeItem {
        namespaced_id: "albion_wardrobe:royal_cloak".to_owned(),
        slot: CharacterSlot::Torso,
        model_vpath: crown,
        material_vpath: None,
    })
    .expect("wardrobe");
    assert_eq!(ch.list_wardrobe_items().expect("list").len(), 1);

    // UI (panels, render_frame, input capture, menu events, KeybindDescriptor)
    let ui = rpg.ui().expect("ui");
    assert!(ui.is_overlay_enabled());
    let panel_h = ui
        .register_panel(
            "albion_hud",
            "Albion Stats",
            Arc::new(|ctx| ctx.commands.push("draw:Albion Stats".to_owned())),
        )
        .expect("panel");
    assert_eq!(bridge.mock_ui().panel_count(), 1);
    assert_eq!(bridge.mock_ui().panel_titles(), vec!["Albion Stats"]);
    let mut draw_ctx = UiDrawContext {
        frame_index: 1,
        viewport_width: 2560,
        viewport_height: 1440,
        hdr_active: true,
        commands: Vec::new(),
    };
    bridge.mock_ui().render_frame(&mut draw_ctx);
    assert_eq!(draw_ctx.commands, vec!["draw:Albion Stats"]);

    ui.set_input_capture(InputCaptureState {
        keyboard: true,
        mouse: true,
        gamepad: false,
    })
    .expect("capture");
    assert!(ui.input_capture().keyboard);
    assert!(!ui.input_capture().gamepad);

    let seen_menus = Arc::new(Mutex::new(Vec::<String>::new()));
    let sm = Arc::clone(&seen_menus);
    let mh = ui
        .subscribe_menu_event(Arc::new(move |ev| {
            sm.lock().expect("lock").push(ev.menu_id.clone());
        }))
        .expect("menu sub");
    bridge.mock_ui().emit_menu_event(&MenuEvent {
        menu_id: "pause_menu".to_owned(),
        kind: MenuEventKind::Opened,
    });
    assert_eq!(*seen_menus.lock().expect("lock"), vec!["pause_menu"]);
    ui.unsubscribe_menu_event(mh).expect("menu unsub");

    let kb = KeybindDescriptor {
        id: "open_stats".to_owned(),
        label: "Open Stats Panel".to_owned(),
        default_key: "F8".to_owned(),
        modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        allow_gamepad_chord: false,
    };
    ui.register_keybind("albion_hud", &kb).expect("keybind");
    assert_eq!(bridge.mock_ui().registered_keybinds().len(), 1);
    ui.unregister_panel(panel_h).expect("unreg panel");
    assert_eq!(bridge.mock_ui().panel_count(), 0);

    // Economy
    let econ = rpg.economy().expect("economy");
    let h_shop = econ
        .register_shop_populate_hook(
            0,
            Arc::new(|ev| {
                ev.entries.push(ShopStockEntry {
                    item_id: "healing_potion".into(),
                    quantity: 5,
                    base_price: 25,
                });
                HookControl::Continue
            }),
        )
        .expect("shop");
    let h_price = econ
        .register_price_calc_hook(
            0,
            Arc::new(|ev| {
                ev.final_price = ev.base_price / 2;
                HookControl::Continue
            }),
        )
        .expect("price");
    let h_rent = econ
        .register_property_rent_hook(
            0,
            Arc::new(|ev| {
                ev.adjusted_amount = ev.base_amount + 100;
                HookControl::Continue
            }),
        )
        .expect("rent");
    let h_job = econ
        .register_job_reward_hook(
            0,
            Arc::new(|ev| {
                ev.final_gold = ev.base_gold * 3;
                HookControl::Continue
            }),
        )
        .expect("job");

    let mut shop_ev = ShopPopulateEvent {
        shop_id: "bowerstone_market".into(),
        vendor_id: "merchant_01".into(),
        entries: Vec::new(),
    };
    bridge.mock_economy().trigger_shop_populate(&mut shop_ev);
    assert_eq!(shop_ev.entries.len(), 1);

    let mut price_ev = PriceCalcEvent {
        shop_id: "bowerstone_market".into(),
        item_id: "healing_potion".into(),
        is_buying: true,
        base_price: 100,
        final_price: 100,
        reputation_modifier: 1.0,
    };
    bridge.mock_economy().trigger_price_calc(&mut price_ev);
    assert_eq!(price_ev.final_price, 50);

    let mut rent_ev = PropertyRentEvent {
        property_id: "house_01".into(),
        settlement_id: "bowerstone".into(),
        base_amount: 200,
        adjusted_amount: 200,
        is_wage: false,
    };
    bridge.mock_economy().trigger_property_rent(&mut rent_ev);
    assert_eq!(rent_ev.adjusted_amount, 300);

    let mut job_ev = JobRewardEvent {
        job_id: "blacksmith".into(),
        quality_tier: 5,
        base_gold: 40,
        final_gold: 40,
    };
    bridge.mock_economy().trigger_job_reward(&mut job_ev);
    assert_eq!(job_ev.final_gold, 120);

    for h in [h_shop, h_price, h_rent, h_job] {
        econ.unregister_hook(h).expect("unreg econ");
    }
    assert_eq!(bridge.mock_economy().hook_count(), 0);

    // NPC Social
    let npc = rpg.npc_social().expect("npc");
    assert_eq!(npc.get_memory_flag("npc_1", "gift").expect("unset"), None);
    npc.set_memory_flag("npc_1", "gift", 7).expect("set flag");
    assert_eq!(npc.get_memory_flag("npc_1", "gift").expect("get"), Some(7));
    npc.set_settlement_reputation("oakvale", 0.85)
        .expect("set rep");
    assert_eq!(npc.get_settlement_reputation("oakvale").expect("rep"), 0.85);
    let h_rt = npc
        .register_routine_hook(
            0,
            Arc::new(|ev| {
                ev.next_routine = "tavern".into();
                HookControl::Continue
            }),
        )
        .expect("rt");
    let h_rl = npc
        .register_relationship_hook(
            0,
            Arc::new(|ev| {
                ev.current_affinity += 10.0;
                HookControl::Continue
            }),
        )
        .expect("rl");
    let mut rt_ev = NpcRoutineEvent {
        npc_id: "npc_1".into(),
        previous_routine: "work".into(),
        next_routine: "sleep".into(),
        employment_role: Some("smith".into()),
    };
    bridge.mock_npc_social().trigger_routine(&mut rt_ev);
    assert_eq!(rt_ev.next_routine, "tavern");

    let mut rl_ev = NpcRelationshipEvent {
        npc_id: "npc_1".into(),
        relation_kind: "friendship".into(),
        affinity_delta: 5.0,
        current_affinity: 20.0,
    };
    bridge.mock_npc_social().trigger_relationship(&mut rl_ev);
    assert_eq!(rl_ev.current_affinity, 30.0);
    npc.unregister_hook(h_rt).expect("unreg rt");
    npc.unregister_hook(h_rl).expect("unreg rl");
    assert_eq!(bridge.mock_npc_social().hook_count(), 0);

    // Combat
    let combat = rpg.combat().expect("combat");
    combat
        .override_weapon_stat("master_longsword", "crit_chance", 0.35)
        .expect("weapon stat");
    assert_eq!(
        combat
            .get_weapon_stat_override("master_longsword", "crit_chance")
            .expect("get stat"),
        Some(0.35)
    );
    let h_dmg = combat
        .register_damage_hook(
            0,
            Arc::new(|ev| {
                ev.final_damage *= 2.0;
                HookControl::Continue
            }),
        )
        .expect("dmg");
    let h_sp = combat
        .register_spell_upgrade_hook(
            0,
            Arc::new(|ev| {
                ev.mana_cost_multiplier = 0.75;
                HookControl::Continue
            }),
        )
        .expect("sp");
    let h_fin = combat
        .register_finisher_hook(
            0,
            Arc::new(|ev| {
                ev.finisher_id = "heroic_flourish".into();
                HookControl::Continue
            }),
        )
        .expect("fin");
    let h_enc = combat
        .register_encounter_spawn_hook(
            0,
            Arc::new(|ev| {
                ev.spawn_table.push("balverine".into());
                HookControl::Continue
            }),
        )
        .expect("enc");

    let mut dmg_ev = CombatDamageEvent {
        attacker: EntityHandle::PLAYER,
        defender: EntityHandle(2),
        damage_kind: DamageKind::Melee,
        base_damage: 30.0,
        final_damage: 30.0,
        is_critical: true,
    };
    bridge.mock_combat().trigger_damage(&mut dmg_ev);
    assert_eq!(dmg_ev.final_damage, 60.0);

    let mut sp_ev = SpellUpgradeEvent {
        caster: EntityHandle::PLAYER,
        spell_id: "fireball".into(),
        previous_level: 1,
        new_level: 2,
        mana_cost_multiplier: 1.0,
    };
    bridge.mock_combat().trigger_spell_upgrade(&mut sp_ev);
    assert_eq!(sp_ev.mana_cost_multiplier, 0.75);

    let mut fin_ev = CombatFinisherEvent {
        attacker: EntityHandle::PLAYER,
        target: EntityHandle(2),
        finisher_id: "default".into(),
        combo_count: 5,
    };
    bridge.mock_combat().trigger_finisher(&mut fin_ev);
    assert_eq!(fin_ev.finisher_id, "heroic_flourish");

    let mut enc_ev = EncounterSpawnEvent {
        encounter_id: "darkwood_ambush".into(),
        region_id: "darkwood".into(),
        spawn_table: vec!["hobbe".into()],
        difficulty_scale: 1.0,
    };
    bridge.mock_combat().trigger_encounter_spawn(&mut enc_ev);
    assert_eq!(enc_ev.spawn_table, vec!["hobbe", "balverine"]);

    for h in [h_dmg, h_sp, h_fin, h_enc] {
        combat.unregister_hook(h).expect("unreg combat");
    }
    assert_eq!(bridge.mock_combat().hook_count(), 0);

    // World (quest stage notification, Demon Doors, region stream, time bounds, weather, audio)
    let world = rpg.world().expect("world");
    let quest_log = Arc::new(Mutex::new(Vec::<(Option<i32>, i32)>::new()));
    let ql = Arc::clone(&quest_log);
    let h_q = world
        .register_quest_stage_hook(
            0,
            Arc::new(move |ev: &QuestStageEvent| {
                ql.lock()
                    .expect("lock")
                    .push((ev.previous_stage, ev.new_stage));
                HookControl::Continue
            }),
        )
        .expect("q hook");
    world.set_quest_stage("main_quest", 10).expect("set q1");
    world.set_quest_stage("main_quest", 20).expect("set q2");
    assert_eq!(
        world.get_quest_stage("main_quest").expect("get q"),
        Some(20)
    );
    assert_eq!(
        *quest_log.lock().expect("lock"),
        vec![(None, 10), (Some(10), 20)]
    );

    let h_dd = world
        .register_demon_door_hook(
            0,
            Arc::new(|ev: &mut DemonDoorEvent| {
                ev.unlocked = true;
                HookControl::Continue
            }),
        )
        .expect("dd hook");
    let mut dd_ev = DemonDoorEvent {
        door_id: "greatwood_door".into(),
        player: EntityHandle::PLAYER,
        unlocked: false,
    };
    bridge.mock_world().trigger_demon_door(&mut dd_ev);
    assert!(dd_ev.unlocked);

    let streamed = Arc::new(Mutex::new(Vec::<String>::new()));
    let sc = Arc::clone(&streamed);
    let h_rs = world
        .register_region_stream_hook(
            0,
            Arc::new(move |ev: &RegionStreamEvent| {
                sc.lock().expect("lock").push(ev.region_id.clone());
                HookControl::Continue
            }),
        )
        .expect("rs hook");
    bridge
        .mock_world()
        .trigger_region_stream(&RegionStreamEvent {
            region_id: "bowerstone_north".into(),
            loading: true,
            is_fast_travel: true,
        });
    assert_eq!(*streamed.lock().expect("lock"), vec!["bowerstone_north"]);

    world.set_time_of_day(18.5).expect("time");
    assert_eq!(world.time_of_day().expect("get time"), Some(18.5));
    assert!(world.set_time_of_day(-0.1).is_err());
    assert!(world.set_time_of_day(24.1).is_err());
    assert!(world.set_time_of_day(f32::INFINITY).is_err());

    world
        .set_weather_override(Some("foggy"))
        .expect("set weather");
    assert_eq!(
        world.weather_override().expect("get weather"),
        Some("foggy".to_owned())
    );
    world.set_weather_override(None).expect("clear weather");
    assert_eq!(world.weather_override().expect("cleared"), None);

    let cue = VPath::new("Audio/Bowerstone/Theme.bnk").expect("cue");
    let custom_cue = VPath::new("Audio/Custom/Theme.bnk").expect("ovr");
    let ah = world
        .mount_audio_override(&cue, &custom_cue)
        .expect("mount audio");
    assert_eq!(
        bridge.mock_world().resolve_audio_override(&cue),
        Some(custom_cue)
    );
    world.unmount_audio_override(ah).expect("unmount audio");
    assert_eq!(bridge.mock_world().resolve_audio_override(&cue), None);

    for h in [h_q, h_dd, h_rs] {
        world.unregister_hook(h).expect("unreg world");
    }
    assert_eq!(bridge.mock_world().hook_count(), 0);
}

#[test]
fn persistent_actor_id_is_opaque_and_json_safe() {
    use fablex_bridge_api::PersistentActorId;

    assert!(!PersistentActorId::INVALID.is_valid());
    assert!(PersistentActorId(7).is_valid());
    assert!(!PersistentActorId(7).is_core_issued());

    let issued = PersistentActorId::core_issued(3).unwrap();
    assert!(issued.is_core_issued());
    assert_eq!(issued.raw(), (1 << 63) | 3);
    assert_eq!(PersistentActorId::core_issued(0), None);
    assert_eq!(PersistentActorId::core_issued(1 << 63), None);

    // Always a string: no language loses precision, and Lua cannot mix it up with a handle.
    assert_eq!(
        serde_json::to_string(&PersistentActorId(42)).unwrap(),
        "\"42\""
    );
    assert_eq!(
        serde_json::to_string(&issued).unwrap(),
        format!("\"{}\"", issued.raw())
    );
    for id in [PersistentActorId(42), issued, PersistentActorId(u64::MAX)] {
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(
            serde_json::from_str::<PersistentActorId>(&json).unwrap(),
            id
        );
    }
    assert_eq!(
        serde_json::from_str::<PersistentActorId>("42").unwrap(),
        PersistentActorId(42)
    );
    assert!(serde_json::from_str::<PersistentActorId>("\"abc\"").is_err());
    assert!(serde_json::from_str::<PersistentActorId>("-1").is_err());

    assert_eq!(
        "12".parse::<PersistentActorId>().unwrap(),
        PersistentActorId(12)
    );
    assert_eq!(PersistentActorId(12).to_string(), "12");
    let mut ids = vec![PersistentActorId(3), PersistentActorId(1)];
    ids.sort();
    assert_eq!(ids, vec![PersistentActorId(1), PersistentActorId(3)]);
}

#[test]
fn capability_reference_table_lists_every_known_capability() {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/src/content/docs/reference/abi-sdk-lua.md");
    let text = std::fs::read_to_string(&page).expect("reference page readable");
    let section = text
        .split("## Capability flags")
        .nth(1)
        .and_then(|s| s.split("\n## ").next())
        .expect("capability section present");
    let documented: std::collections::BTreeSet<&str> = section
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .collect();
    let known: std::collections::BTreeSet<&str> = fablex_bridge_api::KNOWN_CAPABILITIES
        .iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(
        documented, known,
        "docs capability table out of sync with KNOWN_CAPABILITIES"
    );
}

#[test]
fn lease_reference_table_lists_every_builtin_kind() {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/src/content/docs/reference/leases.md");
    let text = std::fs::read_to_string(&page).expect("leases page readable");
    let section = text
        .split("## Kinds")
        .nth(1)
        .and_then(|s| s.split("\n## ").next())
        .expect("kinds section present");
    let documented: std::collections::BTreeSet<&str> = section
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .collect();
    let known: std::collections::BTreeSet<&str> = fablex_bridge_api::BUILTIN_LEASE_KINDS
        .iter()
        .map(|k| k.name)
        .collect();
    assert_eq!(
        documented, known,
        "docs lease kinds out of sync with BUILTIN_LEASE_KINDS"
    );
}

#[test]
fn persistence_bridge_isolates_mod_content_across_successful_failed_and_uninstalled_saves() {
    use std::collections::BTreeSet;

    use fablex_bridge_api::{
        restore_isolated_on_load, run_isolated_save, ItemRegistration, PersistedModItem,
        CAPABILITY_COSAVE_ISOLATION, PLACEHOLDER_CONTENT_RANGE,
    };
    use fablex_sdk::{CoSaveStore, SaveSweepPolicy};

    let bridge = MockEngineBridge::new()
        .with_mock_gameplay()
        .with_mock_content()
        .with_cosave_isolation();
    assert!(bridge.capabilities().has(CAPABILITY_COSAVE_ISOLATION));
    let content = bridge.query_content().expect("content");
    let persistence = bridge.query_persistence().expect("persistence");
    let gameplay = bridge.query_gameplay().expect("gameplay");

    let template_raw = content.item_raw_id("fable:iron_sword").unwrap();
    let blade_raw = PLACEHOLDER_CONTENT_RANGE.first + 1;
    let ring_raw = PLACEHOLDER_CONTENT_RANGE.first + 2;
    let res = content.register_items(&[
        ItemRegistration {
            id: "arms:blade".to_owned(),
            raw: blade_raw,
            template_id: "fable:iron_sword".to_owned(),
            template_raw,
            name: Some("Blade".to_owned()),
            assets: BTreeMap::new(),
        },
        ItemRegistration {
            id: "jewelry:ring".to_owned(),
            raw: ring_raw,
            template_id: "fable:iron_sword".to_owned(),
            template_raw,
            name: Some("Ring".to_owned()),
            assets: BTreeMap::new(),
        },
    ]);
    assert!(res.iter().all(Result::is_ok));

    gameplay.add_item("fable:gold", 100).unwrap();
    gameplay.add_item("arms:blade", 2).unwrap();
    gameplay.add_item("jewelry:ring", 1).unwrap();

    let mut store = CoSaveStore::new();
    let both: BTreeSet<String> = ["arms", "jewelry"].into_iter().map(str::to_owned).collect();

    // 1. Successful save: mock "save" sees base-game gold only (zero mod-range items), and
    //    both mod items are restored live immediately after the save finishes.
    let mut mock_save_snapshot = BTreeMap::new();
    let ok = run_isolated_save(persistence, &mut store, &both, || -> Result<(), &str> {
        mock_save_snapshot = bridge.mock_gameplay().unwrap().items_by_raw_id();
        assert_eq!(gameplay.item_count("fable:gold").unwrap(), 100);
        assert_eq!(gameplay.item_count("arms:blade").unwrap(), 0);
        assert_eq!(gameplay.item_count("jewelry:ring").unwrap(), 0);
        Ok(())
    })
    .unwrap();
    assert!(ok.is_ok());
    assert!(
        mock_save_snapshot
            .keys()
            .all(|raw| !PLACEHOLDER_CONTENT_RANGE.contains(*raw)),
        "mock save must hold zero mod-range raw IDs: {mock_save_snapshot:?}"
    );
    assert_eq!(gameplay.item_count("arms:blade").unwrap(), 2);
    assert_eq!(gameplay.item_count("jewelry:ring").unwrap(), 1);

    // 2. Failed save: mod items are stripped during the failed write and restored afterwards.
    let failed = run_isolated_save(persistence, &mut store, &both, || -> Result<(), &str> {
        assert_eq!(gameplay.item_count("arms:blade").unwrap(), 0);
        assert_eq!(gameplay.item_count("jewelry:ring").unwrap(), 0);
        Err("disk full")
    })
    .unwrap();
    assert_eq!(failed, Err("disk full"));
    assert_eq!(gameplay.item_count("arms:blade").unwrap(), 2);
    assert_eq!(gameplay.item_count("jewelry:ring").unwrap(), 1);

    // 3. Uninstall `jewelry`, keep only `arms` across 10 consecutive saves: `jewelry:ring`
    //    stays parked in the co-save untouched, and restores when `jewelry` returns.
    let bytes = store.to_bytes().unwrap();
    let mut store = CoSaveStore::from_bytes(&bytes).unwrap();
    content.unregister_all_items();
    let re = content.register_items(&[ItemRegistration {
        id: "arms:blade".to_owned(),
        raw: blade_raw,
        template_id: "fable:iron_sword".to_owned(),
        template_raw,
        name: Some("Blade".to_owned()),
        assets: BTreeMap::new(),
    }]);
    assert!(re[0].is_ok());
    let parked = restore_isolated_on_load(persistence, &store).unwrap();
    assert_eq!(
        parked,
        vec![PersistedModItem {
            id: "jewelry:ring".to_owned(),
            count: 1,
        }]
    );
    assert_eq!(gameplay.item_count("arms:blade").unwrap(), 2);

    let only_arms: BTreeSet<String> = ["arms".to_owned()].into_iter().collect();
    for _ in 0..10 {
        let r = run_isolated_save(persistence, &mut store, &only_arms, || -> Result<(), ()> {
            assert_eq!(gameplay.item_count("arms:blade").unwrap(), 0);
            Ok(())
        })
        .unwrap();
        assert!(r.is_ok());
        store.prepare_for_save_with_policy(&only_arms, None, SaveSweepPolicy::default());
        store = CoSaveStore::from_bytes(&store.to_bytes().unwrap()).unwrap();
    }
    assert_eq!(store.isolated_mod_items().get("jewelry:ring"), Some(&1));

    // Reinstall `jewelry` and reload: its item returns to live inventory!
    let rereg = content.register_items(&[ItemRegistration {
        id: "jewelry:ring".to_owned(),
        raw: ring_raw,
        template_id: "fable:iron_sword".to_owned(),
        template_raw,
        name: Some("Ring".to_owned()),
        assets: BTreeMap::new(),
    }]);
    assert!(rereg[0].is_ok());
    let still_parked = restore_isolated_on_load(persistence, &store).unwrap();
    assert!(still_parked.is_empty());
    assert_eq!(gameplay.item_count("arms:blade").unwrap(), 2);
    assert_eq!(gameplay.item_count("jewelry:ring").unwrap(), 1);
}
