#ifndef SKYWARD_DLSS_GUARD_H
#define SKYWARD_DLSS_GUARD_H

// A crash guard for NVIDIA's NGX (DLSS). NGX is NVIDIA's code: a call into it can take the whole process down (one
// player's log ended inside its init), and nothing in-process can survive that. So each NGX call is bracketed by a file in
// the data folder: written before the call, removed after it returns. A start that finds the file left behind knows the
// last run died inside NGX, and keeps NGX off, instead of crashing the same way on every start.
//
// The note names what the crash happened under (NGX's identity: the driver's core). A different identity - a driver update -
// is a different NGX: it is tried again. Header-only C with no game or Vulkan types (builder/crates/repotests/tests/ctests.rs runs it).
// Every file operation fails open: a data folder that cannot be written leaves NGX unguarded, never blocked.

#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#ifdef _WIN32
#include <io.h>
#include <windows.h>
#else
#include <unistd.h>
#endif

#define DLSS_GUARD_PENDING "dlss_ngx.pending"  // an NGX call is running (or never returned)
#define DLSS_GUARD_CRASHED "dlss_ngx.crashed"  // one never returned: NGX stays off under this identity

typedef enum { DLSS_GUARD_CLEAR = 0, DLSS_GUARD_CRASHED_BEFORE } DlssGuardState;

// <dir>/<name>, the way the OS takes it: Windows converts the UTF-8 folder to wide (a non-ASCII data folder is common)
static inline bool dlss_guard_path(const char *dir, const char *name, char *utf8, size_t n)
{
    int w = snprintf(utf8, n, "%s/%s", dir, name);
    return w > 0 && (size_t)w < n;
}

static inline FILE *dlss_guard_fopen(const char *utf8, const char *mode)
{
#ifdef _WIN32
    wchar_t wp[1200], wm[8];
    if (MultiByteToWideChar(CP_UTF8, 0, utf8, -1, wp, 1200) <= 0 || MultiByteToWideChar(CP_UTF8, 0, mode, -1, wm, 8) <= 0)
        return NULL;
    return _wfopen(wp, wm);
#else
    return fopen(utf8, mode);
#endif
}

static inline void dlss_guard_remove(const char *dir, const char *name)
{
    char p[1200];
    if (!dlss_guard_path(dir, name, p, sizeof p)) return;
#ifdef _WIN32
    wchar_t wp[1200];
    if (MultiByteToWideChar(CP_UTF8, 0, p, -1, wp, 1200) > 0) _wunlink(wp);
#else
    unlink(p);
#endif
}

// The first line of the file, without its line end; false when there is no such file
static inline bool dlss_guard_read(const char *dir, const char *name, char *out, size_t n)
{
    char p[1200];
    if (!n || !dlss_guard_path(dir, name, p, sizeof p)) return false;
    FILE *f = dlss_guard_fopen(p, "rb");
    if (!f) return false;
    out[0] = 0;
    if (fgets(out, (int)n, f)) out[strcspn(out, "\r\n")] = 0;
    fclose(f);
    return true;
}

static inline bool dlss_guard_write(const char *dir, const char *name, const char *text)
{
    char p[1200];
    if (!dlss_guard_path(dir, name, p, sizeof p)) return false;
    FILE *f = dlss_guard_fopen(p, "wb");
    if (!f) return false;
    bool ok = fprintf(f, "%s\n", text) > 0;
    if (fclose(f)) ok = false;
    return ok;
}

// Before a run's first NGX call. A pending note is an NGX call that never returned: it becomes a crashed note (under the
// identity it was written with). A crashed note under this identity says NGX stays off; under another one it is dropped.
static inline DlssGuardState dlss_guard_check(const char *dir, const char *identity)
{
    char seen[512];
    if (dlss_guard_read(dir, DLSS_GUARD_PENDING, seen, sizeof seen)) {
        dlss_guard_write(dir, DLSS_GUARD_CRASHED, seen);
        dlss_guard_remove(dir, DLSS_GUARD_PENDING);
    }
    if (!dlss_guard_read(dir, DLSS_GUARD_CRASHED, seen, sizeof seen)) return DLSS_GUARD_CLEAR;
    if (!strcmp(seen, identity)) return DLSS_GUARD_CRASHED_BEFORE;
    dlss_guard_remove(dir, DLSS_GUARD_CRASHED);
    return DLSS_GUARD_CLEAR;
}

// Around one NGX call (never nested): enter before it, leave once it has returned
static inline void dlss_guard_enter(const char *dir, const char *identity) { dlss_guard_write(dir, DLSS_GUARD_PENDING, identity); }
static inline void dlss_guard_leave(const char *dir) { dlss_guard_remove(dir, DLSS_GUARD_PENDING); }

#endif
