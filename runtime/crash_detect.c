#include "crash_detect.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <signal.h>
#ifdef __linux__
#include <sys/prctl.h>
#endif
#include <unistd.h>
#endif

#include "crash_watch.h"
#include "paths.h"
#include "platform.h"

static CrashWatch g_watch = {-1, -1, 0};
static volatile bool g_crashed;

static bool put(intptr_t to, const char *s, size_t n) {
    if (to == -1) return false;
#ifdef _WIN32
    DWORD done = 0;
    return WriteFile((HANDLE)to, s, (DWORD)n, &done, NULL) && done == n;
#else
    return write((int)to, s, n) == (ssize_t)n;
#endif
}

typedef struct { char b[512]; size_t n; } Line;
static void add(Line *l, const char *s) {
    while (*s && l->n < sizeof l->b - 1) l->b[l->n++] = *s == '\n' || *s == '\r' ? ' ' : *s, s++;
}
static void add_hex(Line *l, const char *name, uint64_t v) {
    char d[19] = "0x";
    int k = 2, top = 60;
    while (top && !(v >> top & 15)) top -= 4;
    for (; top >= 0; top -= 4) d[k++] = "0123456789abcdef"[v >> top & 15];
    d[k] = 0;
    add(l, name), add(l, d);
}
static bool end(Line *l) {
    l->b[l->n++] = '\n';
    return put(g_watch.journal, l->b, l->n);
}
static void line(const char *key, const char *value) {
    Line l = {.n = 0};
    add(&l, key), add(&l, " "), add(&l, value);
    end(&l);
}

void crash_detect_start(void) {
    extern const char *larecomp_version(void);  // runtime/ui/launcher.mm
    const char *log = plat_log_path(), *e = getenv("LARECOMP_CRASH_HELPER");
    char previous[1024];
    // (no log file: a run in a terminal, whose output says it all. LARECOMP_CRASH_HELPER=0 / 1 decides otherwise)
    crash_watch_begin(rt_data_root(), larecomp_version(), log, e && *e ? atoi(e) != 0 : log[0] != 0, &g_watch, previous,
                      sizeof previous);
    if (previous[0]) fprintf(stderr, "[crash] the last run did not end normally: %s\n", previous);
    atexit(crash_detect_clean_exit);
#ifndef _WIN32
    signal(SIGPIPE, SIG_IGN);  // (a helper that was killed must not take the app with it)
#endif
}

int crash_detect_failed_starts(void) { return g_watch.failed_starts; }

void crash_detect_clean_exit(void) {
    if (!g_crashed) crash_watch_end();
}

void crash_detect_stage(const char *s) { line("stage", s); }
void crash_detect_step(const char *s) { line("step", s); }
void crash_detect_cheats(const char *s) {
    static char last[16];
    if (!strcmp(s, last)) return;
    snprintf(last, sizeof last, "%s", s);
    line("cheats", s);
}

void crash_detect_crash(const char *what, uint64_t fa, uint64_t pc, uint64_t lr) {
    g_crashed = true;
    Line l = {.n = 0};
    add(&l, "crash "), add(&l, what);
    if (pc) add_hex(&l, " fa=", fa), add_hex(&l, " pc=", pc), add_hex(&l, " lr=", lr);
    end(&l);
}
void crash_detect_at(const char *where) { line("at", where); }

bool crash_detect_say(const char *text) {
    if (g_watch.helper == -1 || g_watch.journal == -1) return false;
    bool ok = true;
    while (ok && *text) {
        Line l = {.n = 0};
        add(&l, "say ");
        while (*text && *text != '\n' && l.n < sizeof l.b - 1) l.b[l.n++] = *text++;
        if (*text == '\n') text++;
        ok = end(&l);
    }
    if (!ok || !put(g_watch.helper, "!", 1)) return false;
#ifdef __linux__
    // No core dump: writing one of a process this size (the guest's memory, the GPU's) kept the dead game's frozen window
    // on the screen for 24-33 s. A run without the helper (a terminal) still leaves one for a debugger.
    if (!getenv("LARECOMP_CORE_DUMP")) prctl(PR_SET_DUMPABLE, 0, 0, 0, 0);
#endif
    return true;
}
