//! x64 MSVC tail-call forwarding stubs for `version.dll` and `winhttp.dll`.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::chain::{BootPath, ProxyVariant};
use crate::iat::{ensure_core_bootstrapped, resolve_upstream_export};

const MAX_PROXY_EXPORTS: usize = 70;

static PROXY_TARGETS: [AtomicUsize; MAX_PROXY_EXPORTS] =
    [const { AtomicUsize::new(0) }; MAX_PROXY_EXPORTS];

extern "C" fn resolve_stub_target(index: usize) -> usize {
    ensure_core_bootstrapped(BootPath::ExportStub);
    let names = ProxyVariant::active().export_names();
    let Some(&name) = names.get(index) else {
        return 0;
    };
    let cached = PROXY_TARGETS[index].load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let resolved = resolve_upstream_export(name);
    if resolved != 0 {
        let _ =
            PROXY_TARGETS[index].compare_exchange(0, resolved, Ordering::AcqRel, Ordering::Acquire);
    }
    resolved
}

#[cfg(not(test))]
core::arch::global_asm!(
    ".globl DllMain",
    "DllMain:",
    "    jmp {entry}",
    entry = sym crate::iat::dll_main_impl,
);

core::arch::global_asm!(
    "90:",
    "    mov r10d, eax",
    "    lea r11, [rip + {targets}]",
    "    mov rax, qword ptr [r11 + r10 * 8]",
    "    test rax, rax",
    "    jz 2f",
    "    jmp rax",
    "2:",
    "    sub rsp, 136",
    "    mov qword ptr [rsp + 32], rcx",
    "    mov qword ptr [rsp + 40], rdx",
    "    mov qword ptr [rsp + 48], r8",
    "    mov qword ptr [rsp + 56], r9",
    "    movdqu xmmword ptr [rsp + 64], xmm0",
    "    movdqu xmmword ptr [rsp + 80], xmm1",
    "    movdqu xmmword ptr [rsp + 96], xmm2",
    "    movdqu xmmword ptr [rsp + 112], xmm3",
    "    mov ecx, r10d",
    "    call {resolve}",
    "    movdqu xmm3, xmmword ptr [rsp + 112]",
    "    movdqu xmm2, xmmword ptr [rsp + 96]",
    "    movdqu xmm1, xmmword ptr [rsp + 80]",
    "    movdqu xmm0, xmmword ptr [rsp + 64]",
    "    mov r9, qword ptr [rsp + 56]",
    "    mov r8, qword ptr [rsp + 48]",
    "    mov rdx, qword ptr [rsp + 40]",
    "    mov rcx, qword ptr [rsp + 32]",
    "    add rsp, 136",
    "    test rax, rax",
    "    jz 3f",
    "    jmp rax",
    "3:",
    "    xor eax, eax",
    "    ret",
    ".globl fablex_stub_0",  "fablex_stub_0:",  "    mov eax, 0",  "    jmp 90b",
    ".globl fablex_stub_1",  "fablex_stub_1:",  "    mov eax, 1",  "    jmp 90b",
    ".globl fablex_stub_2",  "fablex_stub_2:",  "    mov eax, 2",  "    jmp 90b",
    ".globl fablex_stub_3",  "fablex_stub_3:",  "    mov eax, 3",  "    jmp 90b",
    ".globl fablex_stub_4",  "fablex_stub_4:",  "    mov eax, 4",  "    jmp 90b",
    ".globl fablex_stub_5",  "fablex_stub_5:",  "    mov eax, 5",  "    jmp 90b",
    ".globl fablex_stub_6",  "fablex_stub_6:",  "    mov eax, 6",  "    jmp 90b",
    ".globl fablex_stub_7",  "fablex_stub_7:",  "    mov eax, 7",  "    jmp 90b",
    ".globl fablex_stub_8",  "fablex_stub_8:",  "    mov eax, 8",  "    jmp 90b",
    ".globl fablex_stub_9",  "fablex_stub_9:",  "    mov eax, 9",  "    jmp 90b",
    ".globl fablex_stub_10", "fablex_stub_10:", "    mov eax, 10", "    jmp 90b",
    ".globl fablex_stub_11", "fablex_stub_11:", "    mov eax, 11", "    jmp 90b",
    ".globl fablex_stub_12", "fablex_stub_12:", "    mov eax, 12", "    jmp 90b",
    ".globl fablex_stub_13", "fablex_stub_13:", "    mov eax, 13", "    jmp 90b",
    ".globl fablex_stub_14", "fablex_stub_14:", "    mov eax, 14", "    jmp 90b",
    ".globl fablex_stub_15", "fablex_stub_15:", "    mov eax, 15", "    jmp 90b",
    ".globl fablex_stub_16", "fablex_stub_16:", "    mov eax, 16", "    jmp 90b",
    ".globl fablex_stub_17", "fablex_stub_17:", "    mov eax, 17", "    jmp 90b",
    ".globl fablex_stub_18", "fablex_stub_18:", "    mov eax, 18", "    jmp 90b",
    ".globl fablex_stub_19", "fablex_stub_19:", "    mov eax, 19", "    jmp 90b",
    ".globl fablex_stub_20", "fablex_stub_20:", "    mov eax, 20", "    jmp 90b",
    ".globl fablex_stub_21", "fablex_stub_21:", "    mov eax, 21", "    jmp 90b",
    ".globl fablex_stub_22", "fablex_stub_22:", "    mov eax, 22", "    jmp 90b",
    ".globl fablex_stub_23", "fablex_stub_23:", "    mov eax, 23", "    jmp 90b",
    ".globl fablex_stub_24", "fablex_stub_24:", "    mov eax, 24", "    jmp 90b",
    ".globl fablex_stub_25", "fablex_stub_25:", "    mov eax, 25", "    jmp 90b",
    ".globl fablex_stub_26", "fablex_stub_26:", "    mov eax, 26", "    jmp 90b",
    ".globl fablex_stub_27", "fablex_stub_27:", "    mov eax, 27", "    jmp 90b",
    ".globl fablex_stub_28", "fablex_stub_28:", "    mov eax, 28", "    jmp 90b",
    ".globl fablex_stub_29", "fablex_stub_29:", "    mov eax, 29", "    jmp 90b",
    ".globl fablex_stub_30", "fablex_stub_30:", "    mov eax, 30", "    jmp 90b",
    ".globl fablex_stub_31", "fablex_stub_31:", "    mov eax, 31", "    jmp 90b",
    ".globl fablex_stub_32", "fablex_stub_32:", "    mov eax, 32", "    jmp 90b",
    ".globl fablex_stub_33", "fablex_stub_33:", "    mov eax, 33", "    jmp 90b",
    ".globl fablex_stub_34", "fablex_stub_34:", "    mov eax, 34", "    jmp 90b",
    ".globl fablex_stub_35", "fablex_stub_35:", "    mov eax, 35", "    jmp 90b",
    ".globl fablex_stub_36", "fablex_stub_36:", "    mov eax, 36", "    jmp 90b",
    ".globl fablex_stub_37", "fablex_stub_37:", "    mov eax, 37", "    jmp 90b",
    ".globl fablex_stub_38", "fablex_stub_38:", "    mov eax, 38", "    jmp 90b",
    ".globl fablex_stub_39", "fablex_stub_39:", "    mov eax, 39", "    jmp 90b",
    ".globl fablex_stub_40", "fablex_stub_40:", "    mov eax, 40", "    jmp 90b",
    ".globl fablex_stub_41", "fablex_stub_41:", "    mov eax, 41", "    jmp 90b",
    ".globl fablex_stub_42", "fablex_stub_42:", "    mov eax, 42", "    jmp 90b",
    ".globl fablex_stub_43", "fablex_stub_43:", "    mov eax, 43", "    jmp 90b",
    ".globl fablex_stub_44", "fablex_stub_44:", "    mov eax, 44", "    jmp 90b",
    ".globl fablex_stub_45", "fablex_stub_45:", "    mov eax, 45", "    jmp 90b",
    ".globl fablex_stub_46", "fablex_stub_46:", "    mov eax, 46", "    jmp 90b",
    ".globl fablex_stub_47", "fablex_stub_47:", "    mov eax, 47", "    jmp 90b",
    ".globl fablex_stub_48", "fablex_stub_48:", "    mov eax, 48", "    jmp 90b",
    ".globl fablex_stub_49", "fablex_stub_49:", "    mov eax, 49", "    jmp 90b",
    ".globl fablex_stub_50", "fablex_stub_50:", "    mov eax, 50", "    jmp 90b",
    ".globl fablex_stub_51", "fablex_stub_51:", "    mov eax, 51", "    jmp 90b",
    ".globl fablex_stub_52", "fablex_stub_52:", "    mov eax, 52", "    jmp 90b",
    ".globl fablex_stub_53", "fablex_stub_53:", "    mov eax, 53", "    jmp 90b",
    ".globl fablex_stub_54", "fablex_stub_54:", "    mov eax, 54", "    jmp 90b",
    ".globl fablex_stub_55", "fablex_stub_55:", "    mov eax, 55", "    jmp 90b",
    ".globl fablex_stub_56", "fablex_stub_56:", "    mov eax, 56", "    jmp 90b",
    ".globl fablex_stub_57", "fablex_stub_57:", "    mov eax, 57", "    jmp 90b",
    ".globl fablex_stub_58", "fablex_stub_58:", "    mov eax, 58", "    jmp 90b",
    ".globl fablex_stub_59", "fablex_stub_59:", "    mov eax, 59", "    jmp 90b",
    ".globl fablex_stub_60", "fablex_stub_60:", "    mov eax, 60", "    jmp 90b",
    ".globl fablex_stub_61", "fablex_stub_61:", "    mov eax, 61", "    jmp 90b",
    ".globl fablex_stub_62", "fablex_stub_62:", "    mov eax, 62", "    jmp 90b",
    ".globl fablex_stub_63", "fablex_stub_63:", "    mov eax, 63", "    jmp 90b",
    ".globl fablex_stub_64", "fablex_stub_64:", "    mov eax, 64", "    jmp 90b",
    ".globl fablex_stub_65", "fablex_stub_65:", "    mov eax, 65", "    jmp 90b",
    ".globl fablex_stub_66", "fablex_stub_66:", "    mov eax, 66", "    jmp 90b",
    ".globl fablex_stub_67", "fablex_stub_67:", "    mov eax, 67", "    jmp 90b",
    ".globl fablex_stub_68", "fablex_stub_68:", "    mov eax, 68", "    jmp 90b",
    ".globl fablex_stub_69", "fablex_stub_69:", "    mov eax, 69", "    jmp 90b",
    targets = sym PROXY_TARGETS,
    resolve = sym resolve_stub_target,
);
