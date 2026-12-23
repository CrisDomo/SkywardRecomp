// The app's journal and its crash helper process: builder/crates/runtime/src/crash_watch.rs (what they are for).
// runtime/crash_watch.c, without either, for a build without the Rust library (make RUST_RT=0).
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    intptr_t journal;  // open for appending: a file descriptor (Windows: a HANDLE); -1: none
    intptr_t helper;   // a byte written here wakes the helper before this process has ended; -1: no helper
    int32_t failed_starts;  // how many starts of this version in a row crashed before the game showed anything
} CrashWatch;

// Once, at startup. previous: the last run that ended without a clean exit, in one line ("" if none). helper: start one.
void crash_watch_begin(const char *data_root, const char *version, const char *log_path, bool helper, CrashWatch *out,
                       char *previous, size_t n);
void crash_watch_end(void);  // an ordinary exit: the journal goes, the helper ends without a word

// In the helper process. Waits until the app has ended (or woke it); true: text is what to tell the player,
// and *before how often the app crashed the same way already.
bool crash_helper_wait(const char *journal, uint32_t pid, char *text, size_t n, int32_t *before);
// Starts the app again, once the crashed one is gone. safe: without file mods, cheats and DLSS (LARECOMP_SAFE_START).
bool crash_helper_restart(bool safe);

#ifdef __cplusplus
}
#endif
