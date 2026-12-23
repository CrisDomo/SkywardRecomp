// The crash helper: `skywardrecomp --crash-helper <journal> <pid>`, a second process of the app that says so when the
// first one crashes, and starts it again (runtime/crash_watch.h). Before anything else of main() runs.
#pragma once
#define CRASH_HELPER_ENV "LARECOMP_CRASH_HELPER_PROCESS"  // set in it (crash_watch_ffi.rs)
int crash_helper_main(const char *journal, const char *pid);
