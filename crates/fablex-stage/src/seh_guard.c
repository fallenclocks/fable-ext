#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <stdint.h>

typedef int32_t (*fablex_fn_ptr1_t)(void* ctx);
typedef int32_t (*fablex_fn_ptr2_t)(void* arg0, void* arg1);
typedef int32_t (*fablex_fn_tick_t)(void* ctx, float dt_seconds);

/* Defined in Rust (`crates/fablex-stage/src/crash_protocol.rs`). Both are
 * allocation-free and lock-free. */
extern void fablex_clear_seh_fault(void);

extern void fablex_record_seh_fault(
    const char* mod_id,
    const char* site,
    uint32_t exception_code,
    uintptr_t exception_address,
    void* exception_pointers);

static LONG fablex_seh_filter(
    PEXCEPTION_POINTERS ep,
    const char* mod_id,
    const char* site)
{
    if (ep != NULL && ep->ExceptionRecord != NULL) {
        fablex_record_seh_fault(
            mod_id,
            site,
            (uint32_t)ep->ExceptionRecord->ExceptionCode,
            (uintptr_t)ep->ExceptionRecord->ExceptionAddress,
            (void*)ep);
    }
    /* Always propagate hardware faults; never mask or recover from UB. */
    return EXCEPTION_CONTINUE_SEARCH;
}

int32_t fablex_seh_call_ptr1(
    const char* mod_id,
    const char* site,
    fablex_fn_ptr1_t fn,
    void* ctx)
{
    int32_t status = -1;
    __try {
        __try {
            if (fn != NULL) {
                status = fn(ctx);
            }
        } __except (fablex_seh_filter(GetExceptionInformation(), mod_id, site)) {
        }
    } __finally {
        /* Runs on normal return and when an outer handler (e.g. the game's own SEH)
         * unwinds through this frame after catching the fault. Either way the mod's
         * fault did not crash the process, so drop its attribution. A truly
         * unhandled crash reaches the top-level filter before any unwind, so the
         * attribution is still live there. */
        fablex_clear_seh_fault();
    }
    return status;
}

int32_t fablex_seh_call_ptr2(
    const char* mod_id,
    const char* site,
    fablex_fn_ptr2_t fn,
    void* arg0,
    void* arg1)
{
    int32_t status = -1;
    __try {
        __try {
            if (fn != NULL) {
                status = fn(arg0, arg1);
            }
        } __except (fablex_seh_filter(GetExceptionInformation(), mod_id, site)) {
        }
    } __finally {
        /* Runs on normal return and when an outer handler (e.g. the game's own SEH)
         * unwinds through this frame after catching the fault. Either way the mod's
         * fault did not crash the process, so drop its attribution. A truly
         * unhandled crash reaches the top-level filter before any unwind, so the
         * attribution is still live there. */
        fablex_clear_seh_fault();
    }
    return status;
}

int32_t fablex_seh_call_tick(
    const char* mod_id,
    const char* site,
    fablex_fn_tick_t fn,
    void* ctx,
    float dt_seconds)
{
    int32_t status = -1;
    __try {
        __try {
            if (fn != NULL) {
                status = fn(ctx, dt_seconds);
            }
        } __except (fablex_seh_filter(GetExceptionInformation(), mod_id, site)) {
        }
    } __finally {
        /* Runs on normal return and when an outer handler (e.g. the game's own SEH)
         * unwinds through this frame after catching the fault. Either way the mod's
         * fault did not crash the process, so drop its attribution. A truly
         * unhandled crash reaches the top-level filter before any unwind, so the
         * attribution is still live there. */
        fablex_clear_seh_fault();
    }
    return status;
}
