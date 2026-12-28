#include "seh_guard.h"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

void af_disable_crash_dialogs(void)
{
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
}

int af_run_with_seh_guard(void (*fn)(void*), void* ctx, unsigned long* out_code)
{
    unsigned long code = 0;
    if (out_code)
        *out_code = 0;

    if (!fn)
        return 1;

    __try
    {
        fn(ctx);
        return 1;
    }
    __except (code = GetExceptionCode(), EXCEPTION_EXECUTE_HANDLER)
    {
        if (out_code)
            *out_code = code;
        return 0;
    }
}
#else

void af_disable_crash_dialogs(void)
{
}

int af_run_with_seh_guard(void (*fn)(void*), void* ctx, unsigned long* out_code)
{
    if (out_code)
        *out_code = 0;
    if (fn)
        fn(ctx);
    return 1;
}

#endif
