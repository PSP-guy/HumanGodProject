#include <windows.h>

/* Only hardware faults are handled here. C++ exceptions (Rust panics, IL2CPP managed
 * exceptions) and stack overflow keep propagating to their own handlers. */
static int fault_filter(EXCEPTION_POINTERS *info, unsigned long *code, void **addr) {
    *code = info->ExceptionRecord->ExceptionCode;
    *addr = info->ExceptionRecord->ExceptionAddress;
    switch (*code) {
    case EXCEPTION_ACCESS_VIOLATION:
    case EXCEPTION_IN_PAGE_ERROR:
    case EXCEPTION_ILLEGAL_INSTRUCTION:
    case EXCEPTION_PRIV_INSTRUCTION:
        return EXCEPTION_EXECUTE_HANDLER;
    default:
        return EXCEPTION_CONTINUE_SEARCH;
    }
}

int hw_seh_call(void (*body)(void *), void *ctx, unsigned long *code, void **addr) {
    __try {
        body(ctx);
        return 1;
    } __except (fault_filter(GetExceptionInformation(), code, addr)) {
        return 0;
    }
}
