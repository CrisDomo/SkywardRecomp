/* Game-free check of the fatal path's watchdog (runtime/fatal_timeout.c, issue #19): armed for 1 s, the process must be
 * ended by the OS during a 30 s block - what a crash dialog that cannot be dismissed does to the crashing thread.
 * builder/crates/repotests/tests/native_tests.rs asserts that the end was the watchdog's own kill and how fast it came. No game files. */
#include <stdio.h>

#include "../runtime/rt.h"

#ifdef _WIN32
#include <windows.h>
#else
#include <unistd.h>
#endif

int main(void) {
    puts("fatal timeout: armed for 1 s, now blocking for 30 s (as a modal crash dialog would)");
    fflush(stdout);  // (the kill below does not flush it)
    rt_fatal_timeout_arm(1);
#ifdef _WIN32
    Sleep(30 * 1000);
#else
    sleep(30);
#endif
    puts("fatal timeout: FAIL - outlived the watchdog");
    return 1;
}
