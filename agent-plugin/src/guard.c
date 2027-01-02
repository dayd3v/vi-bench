/* Calls fn(user) and survives a crash in it: Rust has no __try of its own. Returns the exception's code, 0 when all
   went well. Breakpoints and single steps are a debugger's. */
#include <windows.h>

static int filter(unsigned long code) {
    return code == EXCEPTION_BREAKPOINT || code == EXCEPTION_SINGLE_STEP ? EXCEPTION_CONTINUE_SEARCH : EXCEPTION_EXECUTE_HANDLER;
}

unsigned long vibench_guard(void (*fn)(void *), void *user) {
    __try {
        fn(user);
        return 0;
    } __except (filter(GetExceptionCode())) {
        return GetExceptionCode();
    }
}
