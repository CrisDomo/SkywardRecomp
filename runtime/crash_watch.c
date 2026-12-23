// (Targets built with RUST_RT=1 use builder/crates/runtime/src/crash_watch.rs instead of this file: Makefile.)
#include "crash_watch.h"

void crash_watch_begin(const char *data_root, const char *version, const char *log_path, bool helper, CrashWatch *out,
                       char *previous, size_t n) {
    (void)data_root, (void)version, (void)log_path, (void)helper;
    out->journal = out->helper = -1, out->failed_starts = 0;
    if (n) previous[0] = 0;
}
void crash_watch_end(void) {}
bool crash_helper_wait(const char *journal, uint32_t pid, char *text, size_t n, int32_t *before) {
    (void)journal, (void)pid, (void)text, (void)n, (void)before;
    return false;
}
bool crash_helper_restart(bool safe) { (void)safe; return false; }
