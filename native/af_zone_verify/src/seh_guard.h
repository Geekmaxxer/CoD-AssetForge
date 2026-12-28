#ifndef AF_ZONE_VERIFY_SEH_GUARD_H
#define AF_ZONE_VERIFY_SEH_GUARD_H

#ifdef __cplusplus
extern "C" {
#endif

/*
 * Disable Windows crash / WER error dialogs for this process so automated
 * verification and fuzz runs never block on UI dialogs.
 */
void af_disable_crash_dialogs(void);

/*
 * Execute fn(ctx) inside a Win32 SEH __try / __except(EXCEPTION_EXECUTE_HANDLER)
 * frame (no-op passthrough on non-Windows hosts).
 *
 * Returns 1 if fn(ctx) returned normally, or 0 if a Win32 SEH exception was
 * caught (in which case *out_code receives GetExceptionCode() when non-NULL).
 */
int af_run_with_seh_guard(void (*fn)(void*), void* ctx, unsigned long* out_code);

#ifdef __cplusplus
}
#endif

#endif /* AF_ZONE_VERIFY_SEH_GUARD_H */
