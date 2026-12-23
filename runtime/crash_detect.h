// The crash path's side of the journal (runtime/crash_watch.h): what the app was doing, in lines the next start and the
// crash helper read. Everything here may be called from a signal handler or an exception filter: only write() to a file
// that is open already, no allocation, no stdio, no locks.
#pragma once
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif
void crash_detect_start(void);           // at startup, once the data folder is known: opens the journal, starts the helper
int crash_detect_failed_starts(void);    // how many starts in a row before this one crashed (crash_plan.rs)
void crash_detect_clean_exit(void);      // an ordinary exit (also from exit(): atexit); nothing after a crash
void crash_detect_stage(const char *s);  // the current stage ("F000"), when it changes
void crash_detect_cheats(const char *s); // the RAM cheats that are on, as letters, when they change
void crash_detect_step(const char *s);   // what comes next ("starting NVIDIA DLSS"), before calls that may not return
void crash_detect_crash(const char *what, uint64_t fa, uint64_t pc, uint64_t lr);  // first thing in a crash
void crash_detect_at(const char *where);  // the same crash as "<game function>+<offset>": the same for every player
bool crash_detect_say(const char *text);  // the dialog's text. true: the helper shows it, this process needn't
#ifdef __cplusplus
}
#endif
