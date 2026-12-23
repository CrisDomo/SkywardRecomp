// Builds the game code library on the player's machine (runtime/gamebuild.h).
#include "gamebuild.h"
#include "build_cache.h"
#include "compile_pool.h"

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#ifndef _WIN32
#include <signal.h>
#include <sys/statvfs.h>
#else
#include <windows.h>
#endif

#include "gamelib.h"
#include "settings.h"
#include "paths.h"
#include "platform.h"
#include "rt.h"
#include "zig_bundle.h"

// From the Makefile: the flags the game code is compiled and linked with (as `make` builds it in a source checkout)
#ifndef GAMELIB_CFLAGS
#define GAMELIB_CFLAGS "-O2 -fwrapv -ffp-contract=off -fno-strict-aliasing -fvisibility=hidden"
#endif
#ifndef GAMELIB_SHARED
#define GAMELIB_SHARED "-shared"
#endif
#ifndef GAMELIB_BASE_ID
#define GAMELIB_BASE_ID "dev"
#endif

#ifdef _WIN32
#define SEP "\\"
#else
#define SEP "/"
#endif

// ------------------------------------------------------------------ child processes
// Every one running, so that quitting mid-build ends them too (atexit) instead of leaving compilers behind.
#define MAX_PROCS 80
static pthread_mutex_t g_plock = PTHREAD_MUTEX_INITIALIZER;
static PlatProc g_procs[MAX_PROCS];
static int g_nprocs;
static bool g_quitting;

static void end_all(void) {
    pthread_mutex_lock(&g_plock);
    g_quitting = true;
    for (int i = 0; i < g_nprocs; i++) plat_proc_kill(g_procs[i]);
    g_nprocs = 0;
    pthread_mutex_unlock(&g_plock);
}

static PlatProc spawn_proc(char **argv, const char *log, bool generator) {
    pthread_mutex_lock(&g_plock);
    PlatProc p = 0;
    if (!g_quitting) {
#ifdef _WIN32
        // The generator runs with Control Flow Guard off even when Windows forces it on for every program (#337)
        if (generator) {
            unsigned long error = 0;
            p = plat_spawn_no_cfg((const char *const *)argv, log, false, &error);
            static bool told;
            if (p && !told) {
                told = true;
                if (!error) LOG("[gamebuild] generator started with Control Flow Guard off\n");
                else LOG("[gamebuild] generator started normally: Control Flow Guard could not be turned off for it (error %lu)\n", error);
            }
        } else
#endif
        p = plat_spawn((const char *const *)argv, log, false);
    }
    (void)generator;
    if (p && g_nprocs < MAX_PROCS) g_procs[g_nprocs++] = p;
    pthread_mutex_unlock(&g_plock);
    return p;
}
static PlatProc spawn(char **argv, const char *log) { return spawn_proc(argv, log, false); }
static PlatProc spawn_stdin(char **argv, const char *log, const char *input) {
    pthread_mutex_lock(&g_plock);
    PlatProc p = 0;
    if (!g_quitting) p = plat_spawn_stdin((const char *const *)argv, log, false, input);
    if (p && g_nprocs < MAX_PROCS) g_procs[g_nprocs++] = p;
    pthread_mutex_unlock(&g_plock);
    return p;
}

// plat_proc_wait without blocking, then forgotten once it has ended
static int finished(PlatProc p) {
    pthread_mutex_lock(&g_plock);
    int r = plat_proc_wait(p, false);
    if (r >= 0)
        for (int i = 0; i < g_nprocs; i++)
            if (g_procs[i] == p) { g_procs[i] = g_procs[--g_nprocs]; break; }
    pthread_mutex_unlock(&g_plock);
    return r;
}

static void stop(PlatProc p) {  // ends one that is still running, then forgotten
    pthread_mutex_lock(&g_plock);
    bool ours = false;
    for (int i = 0; i < g_nprocs; i++)
        if (g_procs[i] == p) { g_procs[i] = g_procs[--g_nprocs]; ours = true; break; }
    pthread_mutex_unlock(&g_plock);
    if (ours) plat_proc_kill(p);
}

static void sleep_ms(int ms) { plat_sleep_until_ns(plat_now_ns() + (uint64_t)ms * 1000000ull); }

// ------------------------------------------------------------------ argument lists
typedef struct { char **v; int n, cap; } Args;
static void add(Args *a, const char *s) {
    if (a->n + 2 > a->cap) {
        a->cap = a->cap ? a->cap * 2 : 32;
        a->v = (char **)realloc(a->v, sizeof *a->v * a->cap);
    }
    a->v[a->n++] = strdup(s);
    a->v[a->n] = NULL;
}
static void add_split(Args *a, const char *flags) {  // (space-separated, no quoting)
    char buf[1024];
    snprintf(buf, sizeof buf, "%s", flags);
    for (char *t = strtok(buf, " "); t; t = strtok(NULL, " ")) add(a, t);
}
static void args_free(Args *a) {
    for (int i = 0; i < a->n; i++) free(a->v[i]);
    free(a->v);
    memset(a, 0, sizeof *a);
}

// ------------------------------------------------------------------ the tools
typedef struct {
    char gen[1100];                    // generator: skywardgen (shipped, or a source checkout's cargo build)
    char cc[1100];                     // compiler: zig (as `zig cc`), or LARECOMP_CC / clang
    bool zig;
    bool dev_src;                      // the tools resolve from a source checkout (dev_rel paths: runtime/, build/helper)
    char llcc[1100];                   // clang for .ll units: LARECOMP_LL, else the toolchain ensure result, else cc
    char shim[1100], shim_hdr[1100];   // runtime/simd_ffi.c/.h (Task 10), "" = not shipped/found here
    char excl[1100], excl_hdr[1100];   // runtime/excl_ffi.c/.h (Phase-2 Task 8), "" = not shipped/found here
    char inc[1100], entry[1100], hle[1100];  // headers the game code includes, tools/gamelib_entry.c, HLE names
    char zig_archive[1100];            // zig.7z (the release bundle): extracted only when a build really needs it
#ifdef _WIN32
    char implib[1100];  // the .exe's import library (the runtime functions the game code calls)
    char zig_rt[1100];  // the release's zig: its runtime built ahead of time (zig/rt, tools/zig_slim.sh), "" = none
#endif
} Tools;

static bool file_exists(const char *p) {
    struct stat st;
    return stat(p, &st) == 0;
}



#ifdef _WIN32
// The bundled zig's prebuilt runtime (tools/zig_slim.sh): rt/link.rsp beside the compiler, when it exists.
static void zig_configure_rt(Tools *t) {
    t->zig_rt[0] = 0;
    if (!t->zig) return;
    char dir[1100], rsp_rt[1200], probe[1250];
    snprintf(dir, sizeof dir, "%s", t->cc);
    char *s1 = strrchr(dir, '/'), *s2 = strrchr(dir, '\\');
    char *s = s2 > s1 ? s2 : s1;
    if (s) {
        *s = 0;
        snprintf(rsp_rt, sizeof rsp_rt, "%s" SEP "rt", dir);
        snprintf(probe, sizeof probe, "%s" SEP "link.rsp", rsp_rt);
        if (file_exists(probe)) snprintf(t->zig_rt, sizeof t->zig_rt, "%s", rsp_rt);
    }
}
#endif

static bool find_tools(Tools *t) {
    memset(t, 0, sizeof *t);
    {   // a source checkout (its own runtime/cpu.h beside the exe or in the start folder): no pinned toolchain or zig
        char probe[1100];
        t->dev_src = rt_resource(NULL, "runtime" SEP "cpu.h", probe, sizeof probe);
    }
    const char *e = getenv("LARECOMP_GEN");
    if (e && *e) snprintf(t->gen, sizeof t->gen, "%s", e);
    else if (!rt_resource("skywardgen" SEP "skywardgen" PLAT_EXE_SUFFIX, NULL, t->gen, sizeof t->gen) &&  // (shipped)
             !rt_resource(NULL, "build/helper/skywardgen/skywardgen" PLAT_EXE_SUFFIX, t->gen, sizeof t->gen) &&  // (make gen-helper)
             !rt_resource(NULL, "builder/target/release/skywardgen" PLAT_EXE_SUFFIX, t->gen, sizeof t->gen))  // (cargo build --release)
        return false;
    e = getenv("LARECOMP_CC");
    if (e && *e) snprintf(t->cc, sizeof t->cc, "%s", e);
    else if (rt_resource("zig.7z", NULL, t->zig_archive, sizeof t->zig_archive)) {
        // (do not unpack yet: only a build that actually falls back to zig needs the compiler; a pinned clang toolchain
        // or a dev clang replaces it before then)
        t->zig = true;
        snprintf(t->cc, sizeof t->cc, "%s", t->zig_archive);
    }
    // (after the archive: the 0.9.0 updater copies a new version over the old folder, whose zig/ lacks headers this
    // version's game code includes - "'stdlib.h' file not found", no game code at all)
    else if (rt_resource("zig" SEP "zig" PLAT_EXE_SUFFIX, NULL, t->cc, sizeof t->cc)) t->zig = true;
    // A source checkout ships no zig: use the clang it was built with (MSYS2 UCRT64 on Windows), so a dev build's
    // start screen can build the game code without LARECOMP_CC.
#ifdef _WIN32
    else if (t->dev_src &&
             (SearchPathA(NULL, "clang.exe", NULL, sizeof t->cc, t->cc, NULL) ||
              (file_exists("C:\\msys64\\ucrt64\\bin\\clang.exe") &&
               snprintf(t->cc, sizeof t->cc, "C:\\msys64\\ucrt64\\bin\\clang.exe"))))
        ;
#else
    else if (t->dev_src && file_exists("/usr/bin/clang"))
        snprintf(t->cc, sizeof t->cc, "/usr/bin/clang");
#endif
    else return false;
    // The .ll compiler: LARECOMP_LL (a clang binary, or a toolchain dir holding bin/clang),
    // else the same driver as the C units (toolchain ensure replaces it in gamebuild_run).
    snprintf(t->llcc, sizeof t->llcc, "%s", t->cc);
    e = getenv("LARECOMP_LL");
    if (e && *e) {
        char cand[1200];
        snprintf(cand, sizeof cand, "%s" SEP "bin" SEP "clang" PLAT_EXE_SUFFIX, e);
        if (file_exists(cand)) snprintf(t->llcc, sizeof t->llcc, "%s", cand);
        else if (file_exists(e)) snprintf(t->llcc, sizeof t->llcc, "%s", e);
        else LOG("[gamebuild] warning: LARECOMP_LL %s is neither a clang binary nor a toolchain dir; "
                 "using %s for .ll units\n", e, t->llcc);
    }
    if (!rt_resource("gamelib-src" SEP "cpu.h", "runtime/cpu.h", t->inc, sizeof t->inc) ||
        !rt_resource("gamelib-src" SEP "gamelib_entry.c", "tools/gamelib_entry.c", t->entry, sizeof t->entry) ||
        !rt_resource("gamelib-src" SEP "hle_symbols.txt", "runtime/hle/hle_symbols.txt", t->hle, sizeof t->hle))
        return false;
    // The FP/SIMD shim TU the .ll units call into (runtime/simd_ffi.c, Task 10): it sits beside
    // the headers in both layouts. Optional at discovery: a build with no .ll units never needs
    // it; gamebuild_run refuses only when .ll units actually appear.
    rt_resource("gamelib-src" SEP "simd_ffi.c", "runtime/simd_ffi.c", t->shim, sizeof t->shim);
    rt_resource("gamelib-src" SEP "simd_ffi.h", "runtime/simd_ffi.h", t->shim_hdr, sizeof t->shim_hdr);
    // The exclusives shim TU (runtime/excl_ffi.c, Phase-2 Task 8) rides beside it, same
    // optional-at-discovery rule: needed only when .ll units appear.
    rt_resource("gamelib-src" SEP "excl_ffi.c", "runtime/excl_ffi.c", t->excl, sizeof t->excl);
    rt_resource("gamelib-src" SEP "excl_ffi.h", "runtime/excl_ffi.h", t->excl_hdr, sizeof t->excl_hdr);
    char *s = strrchr(t->inc, '/'), *b = strrchr(t->inc, '\\');
    if (b > s) s = b;
    if (s) *s = 0;
#ifdef _WIN32
    if (!rt_resource("skywardrecomp.dll.a", "build/skywardrecomp.dll.a", t->implib, sizeof t->implib)) return false;
    if (!t->zig_archive[0]) zig_configure_rt(t);
#endif
    return true;
}

bool gamebuild_available(void) {
    Tools t;
    return find_tools(&t);
}

// zig cc needs an explicit target where its own headers/libc differ from the host's (SteamOS and systems without
// development packages have none, #181). Windows x64 uses the host's MinGW sysroot; Windows ARM64 uses zig's mingw
// headers so a player's helper can build game code without an ARM64 toolchain installed.
#if defined(__linux__) && defined(__x86_64__)
#define ZIG_TARGET "x86_64-linux-gnu"
#elif defined(__linux__) && defined(__aarch64__)
#define ZIG_TARGET "aarch64-linux-gnu"
#elif defined(_WIN32) && (defined(__aarch64__) || defined(_M_ARM64))
#define ZIG_TARGET "aarch64-windows-gnu"
#else
#define ZIG_TARGET ""
#endif

// The host triple the pinned toolchain serves (builder/tools.lock `system` values, Task 9):
// player installs are host = target (C5); an empty value means ensure is skipped.
#if defined(__linux__) && defined(__x86_64__)
#define HOST_TRIPLE "x86_64-pc-linux-gnu"
#elif defined(__linux__) && defined(__aarch64__)
#define HOST_TRIPLE "aarch64-pc-linux-gnu"
#elif defined(_WIN32) && (defined(__aarch64__) || defined(_M_ARM64))
#define HOST_TRIPLE "aarch64-pc-windows-msvc"
#elif defined(_WIN32)
#define HOST_TRIPLE "x86_64-pc-windows-msvc"
#elif defined(__APPLE__) && defined(__aarch64__)
#define HOST_TRIPLE "aarch64-apple-darwin"
#elif defined(__APPLE__)
#define HOST_TRIPLE "x86_64-apple-darwin"
#else
#define HOST_TRIPLE ""
#endif

static void compiler(Args *a, const Tools *t) {
    add(a, t->cc);
    if (t->zig) add(a, "cc");
    if (t->zig && ZIG_TARGET[0]) add(a, "-target"), add(a, ZIG_TARGET);
}

// ------------------------------------------------------------------ generator progress (its log)
typedef struct {
    const char *name;
    char log[1100], out[1100];
    PlatProc p;
    int exit;                // -1 while running
    int files;               // cold .c chunk files written so far (complete)
    int llfiles;             // .ll unit files written so far (Task 10 progress `ll` field)
    unsigned long long ci, n;  // functions written / all
} Gen;

static void read_gen_log(Gen *g) {
    FILE *f = fopen(g->log, "rb");
    if (!f) return;
    static char buf[1 << 16];
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    long from = size > (long)sizeof buf - 1 ? size - (long)sizeof buf + 1 : 0;
    fseek(f, from, SEEK_SET);
    size_t n = fread(buf, 1, sizeof buf - 1, f);
    fclose(f);
    buf[n] = 0;
    const char *last = NULL;
    for (const char *p = strstr(buf, ": progress "); p; p = strstr(p + 1, ": progress ")) last = p;
    unsigned long long ci, all;
    int files, llfiles;
    // skywardgen's lines carry the `ll` field (Task 10); a line without it means no .ll
    // units. `files` is always the cold .c chunk count — never an .ll count.
    if (last && sscanf(last, ": progress %llu/%llu files %d ll %d", &ci, &all, &files, &llfiles) == 4) {
        g->ci = ci, g->n = all;
        if (files > g->files) g->files = files;
        if (llfiles > g->llfiles) g->llfiles = llfiles;
    } else if (last && sscanf(last, ": progress %llu/%llu files %d", &ci, &all, &files) == 3) {
        g->ci = ci, g->n = all;
        if (files > g->files) g->files = files;
    }
}

static void log_tail(const char *path, char *out, size_t n) {  // the last line of a log (an error message)
    out[0] = 0;
    FILE *f = fopen(path, "rb");
    if (!f) return;
    char buf[4096];
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    fseek(f, size > (long)sizeof buf - 1 ? size - (long)sizeof buf + 1 : 0, SEEK_SET);
    size_t k = fread(buf, 1, sizeof buf - 1, f);
    fclose(f);
    buf[k] = 0;
    while (k && (buf[k - 1] == '\n' || buf[k - 1] == '\r')) buf[--k] = 0;
    char *nl = strrchr(buf, '\n');
    snprintf(out, n, "%s", nl ? nl + 1 : buf);
}

// The first line of a build log that says what went wrong: a compiler's last line is usually just "1 error generated.", and
// every later error follows from the first. "" if it names none (the caller falls back to the last line).
static void log_first_error(const char *path, char *out, size_t n) {
    out[0] = 0;
    FILE *f = fopen(path, "rb");
    if (!f) return;
    char buf[1 << 16];
    size_t k = fread(buf, 1, sizeof buf - 1, f);
    fclose(f);
    buf[k] = 0;
    for (char *s = buf, *e = NULL; s && *s; s = e ? e + 1 : NULL) {
        e = strchr(s, '\n');
        if (e) *e = 0;
        if (strstr(s, "error:") || strstr(s, "fatal error") || strstr(s, "LLVM ERROR") || strstr(s, "undefined symbol") ||
            strstr(s, "OutOfMemory") || strstr(s, "out of memory") || strstr(s, "Cannot allocate memory")) {
            size_t l = strlen(s);
            while (l && (s[l - 1] == '\r' || s[l - 1] == ' ')) s[--l] = 0;
            snprintf(out, n, "%s", s);
            return;
        }
    }
}

// Did the build step die for lack of memory? On Linux the kernel's OOM killer sends SIGKILL and writes nothing; elsewhere
// the compiler says so in its log.
static bool ran_out_of_memory(int r, const char *log) {
#ifndef _WIN32
    if (r == PLAT_PROC_SIGNALED + SIGKILL) return true;
#else
    (void)r;
#endif
    char first[300];
    log_first_error(log, first, sizeof first);
    return strstr(first, "OutOfMemory") || strstr(first, "out of memory") || strstr(first, "Cannot allocate memory") ||
           strstr(first, "bad_alloc");
}

// A helper that failed (plat_proc_wait's r != 0): its log's last line for our log, and how it ended when that says
// nothing or a signal ended it (the system killing it for memory writes nothing). A signal also gives the player why.
static bool g_killed, g_cfg_stopped;
static void helper_failed(const char *what, int r, const char *log, char *why, size_t why_size) {
    char last[300], how[120] = "";
    log_first_error(log, last, sizeof last);
    if (!last[0]) log_tail(log, last, sizeof last);
#ifndef _WIN32
    if (r > PLAT_PROC_SIGNALED) {
        int sig = r - PLAT_PROC_SIGNALED;
        if (sig == SIGKILL) {
            snprintf(how, sizeof how, "killed by signal %d (SIGKILL: likely out of memory)", sig);
            snprintf(why, why_size, "A build helper was killed by the system, likely out of memory.");
        } else {
            snprintf(how, sizeof how, "killed by signal %d (%s)", sig, strsignal(sig));
            snprintf(why, why_size, "A build helper crashed (signal %d).", sig);
        }
        g_killed = true;
    } else
#endif
#ifdef _WIN32
    if (r == PLAT_PROC_FAST_FAIL) {
        snprintf(how, sizeof how, "exit status 0xC0000409 (a security check stopped it)");
    } else
#endif
    if (!last[0]) {
        snprintf(how, sizeof how, "exit status %d", r);
    }
    LOG("[gamebuild] %s failed: %s%s%s\n", what, how, how[0] && last[0] ? ": " : "", last);
    // what the player reads: the step, then the compiler's own first error (the full log stays in the build folder)
    if (last[0] && !g_killed) {
        size_t l = strlen(why);
        snprintf(why + l, why_size - l, ": %s", last);
    }
}

bool gamebuild_killed(void) { return g_killed; }

// Provisions the pinned toolchain via `skywardgen toolchain ensure --target <host triple>`
// (Tasks 9/10, C2): the primary compiler for both unit kinds, into <data>/toolchains. The
// child's stdout and stderr share the log, so on success the clang path is its last line
// (skywardgen's stdout contract); on failure the exit status is != 0 and the why-lines are
// the tail. Either way the why rides the existing channel before anything compiles.
static bool ensure_toolchain(Tools *t, const char *game_dir, const char *work, const GameBuildOpts *o,
                             char *why, size_t why_size) {
    char log[1200], cache[1200];
    snprintf(log, sizeof log, "%s" SEP "toolchain-ensure.log", work);
    snprintf(cache, sizeof cache, "%s" SEP ".." SEP "toolchains", game_dir);
    Args a = {0};
    add(&a, t->gen);
    add(&a, "toolchain");
    add(&a, "ensure");
    add(&a, "--target");
    add(&a, HOST_TRIPLE);
    add(&a, "--cache");
    add(&a, cache);
    PlatProc p = spawn_proc(a.v, log, true);
    args_free(&a);
    if (!p) {
        snprintf(why, why_size, "the pinned compiler toolchain couldn't be prepared: the builder didn't start");
        return false;
    }
    int r = -1;
    while ((r = finished(p)) < 0) {
        if (o->cancelled && o->cancelled()) {
            stop(p);
            snprintf(why, why_size, "Compilation cancelled. Completed files are kept for Resume.");
            return false;
        }
        sleep_ms(50);
    }
    if (r != 0) {
        snprintf(why, why_size, "the pinned compiler toolchain couldn't be prepared");
        helper_failed("toolchain ensure", r, log, why, why_size);
        return false;
    }
    char clang_path[1100];
    log_tail(log, clang_path, sizeof clang_path);
    const char *base = strrchr(clang_path, '/'), *b = strrchr(clang_path, '\\');
    if (b > base) base = b;
    base = base ? base + 1 : clang_path;
    if (!file_exists(clang_path) || (strcmp(base, "clang") && strcmp(base, "clang.exe"))) {
        snprintf(why, why_size, "the pinned compiler toolchain couldn't be prepared: the builder reported no compiler");
        LOG("[gamebuild] toolchain ensure reported no compiler (last line: %s)\n", clang_path);
        return false;
    }
    snprintf(t->cc, sizeof t->cc, "%s", clang_path);
    t->zig = false;
    snprintf(t->llcc, sizeof t->llcc, "%s", clang_path);
    LOG("[gamebuild] pinned toolchain clang %s\n", clang_path);
    return true;
}

// Free bytes on the volume of dir; 0 when it can't be asked (then nothing is refused).
static unsigned long long free_bytes(const char *dir) {
#ifdef _WIN32
    ULARGE_INTEGER a;
    return GetDiskFreeSpaceExA(dir, &a, NULL, NULL) ? a.QuadPart : 0;
#else
    struct statvfs v;
    return statvfs(dir, &v) == 0 ? (unsigned long long)v.f_bavail * v.f_frsize : 0;
#endif
}
// Measured on the game's chunks: about 100 MB per compiler process plus ~350 MB per MB of C (the largest chunk, 3.8 MB: 1.4 GB).
// A lifted .ll unit is denser: 1.2 GB for 71 MB of IR (~16 MB per MB, plus ~300 MB), so the C estimate would let
// only one unit compile at a time under the budget.
#define BUILD_DISK_NEED (3ull << 30)  // generated C, objects and the compiler's cache
static unsigned long long compile_mem_estimate(bool ll, unsigned long long bytes) {
    return ll ? (300ull << 20) + bytes * 16 : (100ull << 20) + bytes * 350;
}
bool gamebuild_cfg_stopped(void) { return g_cfg_stopped; }

// ------------------------------------------------------------------ compiling
#define LL_LEVELS " ll-O2=O2 ll-huge=O1 ll-rest=O0,no-passes"  // part of the build identity: see ll_level
typedef struct {
    char src[1100], obj[1100], tmp[1100], log[1100], stem[64], source_hash[65];
    unsigned long long bytes;
    bool ll;        // a Rust-builder .ll unit (compiled with llcc: ll_level)
    char opt[8];    // "-O0"/"-O1"/"-O2" for .ll units: the generator's mark in the unit header comment (ll_level)
    bool published; // the last build's object, already checked; there is no source for it
} Unit;

typedef struct {
    Unit **u;  // (each its own block: the compile pool's threads use them while more are added)
    int n, cap;
} Units;

typedef struct {  // the compiles of one build
    const Tools *t;
    BuildCache *cache;
    pthread_mutex_t lock;  // over `units` growing
    Units units;
} Compiles;

static Unit *add_unit(Compiles *c, const char *src, const char *work, const char *stem) {
    Units *us = &c->units;
    pthread_mutex_lock(&c->lock);
    if (us->n == us->cap) {
        us->cap = us->cap ? us->cap * 2 : 64;
        us->u = (Unit **)realloc(us->u, sizeof *us->u * us->cap);
    }
    Unit *u = us->u[us->n++] = (Unit *)calloc(1, sizeof *u);
    pthread_mutex_unlock(&c->lock);
    snprintf(u->src, sizeof u->src, "%s", src);
    snprintf(u->obj, sizeof u->obj, "%s" SEP "%s.o", work, stem);
    snprintf(u->tmp, sizeof u->tmp, "%s" SEP "%s.o.tmp", work, stem);
    snprintf(u->stem, sizeof u->stem, "%s", stem);
    snprintf(u->log, sizeof u->log, "%s" SEP "%s.log", work, stem);
    struct stat st;
    u->bytes = stat(src, &st) == 0 ? (unsigned long long)st.st_size : 0;
    return u;
}

// The unit's opt level is the trailing token of its header comment (`; lifted_<m>_NNN.ll O1`,
// written by the LLVM writer from UnitMeta.opt): the level is a build flag, not IR, so the
// header is its only channel to this compile loop. Unreadable/absent header: -O2 (the
// GAMELIB_CFLAGS level the C units build at).
static void ll_opt_of(const char *src, char *out, size_t n) {
    snprintf(out, n, "-O2");
    FILE *f = fopen(src, "rb");
    if (!f) return;
    char line[256] = "";
    bool got = fgets(line, sizeof line, f) != NULL;
    fclose(f);
    if (!got) return;
    size_t len = strlen(line);
    while (len && (line[len - 1] == '\n' || line[len - 1] == '\r' || line[len - 1] == ' ')) line[--len] = 0;
    if (len >= 2 && (!strcmp(line + len - 2, "O0") || !strcmp(line + len - 2, "O1") ||
                     !strcmp(line + len - 2, "O2")))
        snprintf(out, n, "-%s", line + len - 2);
}

static void add_ll_unit(Compiles *c, const char *src, const char *work, const char *stem) {
    Unit *u = add_unit(c, src, work, stem);
    u->ll = true;
    ll_opt_of(src, u->opt, sizeof u->opt);
}

static char g_build_cflags[1024];  // GAMELIB_CFLAGS with the -march of the selected CPU baseline ("game_isa")

// The flags the game code was built with (GAMELIB_CFLAGS, part of its id). zig cc reads -march=<cpu> with its own CPU
// names (x86_64_v3) and takes "-<feature>" off the end, so x86-64-v3 would be CPU "x86": the same CPU as -mcpu there.
// force_opt (.ll units): the unit's -O<level> replaces GAMELIB_CFLAGS' own -O token, the rest
// (-fwrapv, -ffp-contract=off, -fno-strict-aliasing, ...) carries over unchanged (§5.5 mapping).
static void build_cflags(void) {
    char tmp[1024], out[1024] = "";
    size_t o = 0;
    snprintf(tmp, sizeof tmp, "%s", GAMELIB_CFLAGS);
    for (char *t = strtok(tmp, " "); t; t = strtok(NULL, " ")) {
        const char *a = !strncmp(t, "-march=", 7) ? settings_isa_march() : t;
        size_t n = strlen(a);
        if (o + n + 2 > sizeof out) break;
        if (o) out[o++] = ' ';
        memcpy(out + o, a, n), o += n;
    }
    out[o] = 0;
    snprintf(g_build_cflags, sizeof g_build_cflags, "%s", out);
}

static void add_cflags(Args *a, bool zig_cc, const char *force_opt) {
    if (!g_build_cflags[0]) build_cflags();
    char buf[1024];
    snprintf(buf, sizeof buf, "%s", g_build_cflags);
    bool saw_opt = false;
    for (char *f = strtok(buf, " "); f; f = strtok(NULL, " ")) {
        if (force_opt && f[0] == '-' && f[1] == 'O') {
            if (!saw_opt) add(a, force_opt);
            saw_opt = true;
        } else if (zig_cc && !strncmp(f, "-march=", 7)) {
            char cpu[128];
            snprintf(cpu, sizeof cpu, "-mcpu=%s", f + 7);
            for (char *c = cpu + 6; *c; c++) if (*c == '-') *c = '_';
            add(a, cpu);
        } else {
            add(a, f);
        }
    }
    if (force_opt && !saw_opt) add(a, force_opt);
}

static char g_full_id[GAMELIB_FULL_ID_SIZE];  // this build's library id (gamelib_full_id): GAMELIB_ID-<build ID>
static bool g_extra;  // this build has a code mod's own module (its tables are linked into the entry)
static bool g_subsdk0, g_subsdk1;  // this build generated the game's subsdk0/subsdk1 (their exefs files were present)

// The .ll compiler invocation: llcc is the pinned toolchain clang (after ensure), a
// LARECOMP_LL override, or cc itself.
static bool ll_with_zig(const Tools *t) { return t->zig && !strcmp(t->llcc, t->cc); }
// The bundled zig as plain clang: `zig cc` knows no `-x ir` ("language not recognized"), and would keep a copy of every
// unit in its cache. A unit needs no headers, only the target.
#if defined(_WIN32) && (defined(__aarch64__) || defined(_M_ARM64))
#define ZIG_CLANG_TARGET "--target=aarch64-w64-windows-gnu"
#elif defined(_WIN32)
#define ZIG_CLANG_TARGET "--target=x86_64-w64-windows-gnu"
#elif defined(__APPLE__) && defined(__aarch64__)
#define ZIG_CLANG_TARGET "--target=arm64-apple-macosx15.0"
#elif defined(__APPLE__)
#define ZIG_CLANG_TARGET "--target=x86_64-apple-macosx15.0"
#else
#define ZIG_CLANG_TARGET "--target=" ZIG_TARGET
#endif
#ifdef _WIN32
// The C units with the bundled zig: as plain clang too. `zig cc` goes through its compile cache, which Wine can't lock
// ("checking cache failed: manifest_create Unexpected": no game code there at all). The headers are the ones `zig cc`
// would take, from the lib folder beside it (tools/zig_slim.sh keeps what the units include).
static void c_compiler_plain(Args *a, const Tools *t) {
    char dir[1100], inc[1200];
    snprintf(dir, sizeof dir, "%s", t->cc);
    char *s1 = strrchr(dir, '/'), *s2 = strrchr(dir, '\\'), *s = s2 > s1 ? s2 : s1;
    if (s) *s = 0;
    else snprintf(dir, sizeof dir, ".");
    add(a, t->cc), add(a, "clang"), add(a, ZIG_CLANG_TARGET), add(a, "-nostdinc");
    snprintf(inc, sizeof inc, "%s" SEP "lib" SEP "include", dir);
    add(a, "-isystem"), add(a, inc);
    snprintf(inc, sizeof inc, "%s" SEP "lib" SEP "libc" SEP "include" SEP "any-windows-any", dir);
    add(a, "-isystem"), add(a, inc);
}
#endif
static void ll_compiler(Args *a, const Tools *t) {
    add(a, t->llcc);
    if (ll_with_zig(t)) add(a, "clang"), add(a, ZIG_CLANG_TARGET);
}

// How a unit of the game code is compiled. The generator put the functions that hold nearly all of the game's time in -O2
// units. The rest (-O1, -O0) is two thirds of the compile time and a tenth of the play time: it goes straight to LLVM's
// quickest code generation, the generator having folded what the passes would. Measured on 16 threads: the whole build
// 61 s -> 47 s, for 3.5% more instructions a frame in the field (2-7% of the frame rate without a limit). That cost is
// spread thin (9% of the time over 900 functions): no short list of them wins it back. The -O2 units at -O0 too would
// halve the frame rate.
// One hot function is so big that the build waited for it alone at the end: -O1 takes 60% of the time there.
#define LL_HUGE (5ull << 20)
static bool hot_unit(const Unit *u) { return !strcmp(u->opt, "-O2"); }
static const char *ll_level(const Unit *u) { return !hot_unit(u) ? "-O0" : u->bytes > LL_HUGE ? "-O1" : "-O2"; }

// How long a unit is likely to take, against the others: the pool starts the costliest first, so that a big one never
// starts last and keeps one processor busy while the others wait. (The order of the units, the link's, doesn't change.)
static unsigned long long unit_cost(const Unit *u) { return u->bytes * (u->ll && hot_unit(u) ? 12 : 1) + 1; }
static PlatProc start_compile(const Tools *t, const Unit *u) {
    Args a = {0};
    if (u->ll) ll_compiler(&a, t);
#ifdef _WIN32
    else if (t->zig) c_compiler_plain(&a, t);
#endif
    else compiler(&a, t);
#ifdef _WIN32
    const bool zig_names = false;  // (clang's own CPU names)
#else
    const bool zig_names = t->zig && !u->ll;
#endif
    add_cflags(&a, zig_names, u->ll ? ll_level(u) : NULL);
    char inc[1200];
    snprintf(inc, sizeof inc, "-I%s", t->inc);
    add(&a, inc);
    char id[GAMELIB_FULL_ID_SIZE + 32];
    snprintf(id, sizeof id, "-DGAMELIB_ID=\"%s\"", g_full_id);
    add(&a, id);
    if (g_extra && !strcmp(u->stem, "gamelib_entry")) add(&a, "-DGAMELIB_EXTRA");  // (SKY-90)
    if (g_subsdk0 && !strcmp(u->stem, "gamelib_entry")) add(&a, "-DGAMELIB_SUBSDK0");
    if (g_subsdk1 && !strcmp(u->stem, "gamelib_entry")) add(&a, "-DGAMELIB_SUBSDK1");
    if (u->ll) {
        if (!hot_unit(u)) add(&a, "-Xclang"), add(&a, "-disable-llvm-passes");
        add(&a, "-x");
        add(&a, "ir");
    }
    add(&a, "-c");
    add(&a, u->ll ? "-" : u->src);
    add(&a, "-o");
    add(&a, u->tmp);
    PlatProc p = u->ll ? spawn_stdin(a.v, u->log, u->src) : spawn(a.v, u->log);
    args_free(&a);
    return p;
}

// ------------------------------------------------------------------ what the compile pool asks (compile_pool.h; its threads)
static Unit *pool_unit(void *ctx, int i) {
    Compiles *c = (Compiles *)ctx;
    pthread_mutex_lock(&c->lock);
    Unit *u = c->units.u[i];
    pthread_mutex_unlock(&c->lock);
    return u;
}
static int pool_check(void *ctx, int i) {
    Unit *u = pool_unit(ctx, i);
    return build_cache_object(((Compiles *)ctx)->cache, u->stem, u->src, u->source_hash);
}
static intptr_t pool_start(void *ctx, int i) { return start_compile(((Compiles *)ctx)->t, pool_unit(ctx, i)); }
static int pool_poll(intptr_t p) { return finished(p); }
static void pool_stop(intptr_t p) { stop(p); }
static bool pool_keep(void *ctx, int i, char *why, int why_size) {
    const Unit *u = pool_unit(ctx, i);
    return build_cache_save_object(((Compiles *)ctx)->cache, u->stem, u->src, u->source_hash, why, (size_t)why_size);
}
static bool pool_no_memory(void *ctx, int i, int code) { return ran_out_of_memory(code, pool_unit(ctx, i)->log); }
static void pool_fewer(void *ctx, int i, int jobs) {
    LOG("[gamebuild] a compiler ran out of memory (%s): continuing with %d at a time\n", pool_unit(ctx, i)->src, jobs);
}

// ------------------------------------------------------------------ the build
bool gamebuild_run(const char *game_dir, const GameBuildOpts *o, char *why, size_t why_size) {
    uint64_t t0 = plat_now_ns();
    static bool registered;
    if (!registered) registered = true, atexit(end_all);
    g_killed = false, g_cfg_stopped = false;
    if (!gamelib_full_id(game_dir, g_full_id, sizeof g_full_id)) {
        snprintf(why, why_size, "the game files' exefs/main is missing or unreadable");
        return false;
    }
    Tools t;
    if (!find_tools(&t)) {
        snprintf(why, why_size, "the game code builder is missing from this copy of SkywardRecomp");
        return false;
    }
    char work[1100], tmp[1100];
    snprintf(work, sizeof work, "%s" SEP ".gamebuild", game_dir);
    snprintf(tmp, sizeof tmp, "%s" SEP "%s.tmp", work, GAMELIB_NAME);
    // The pinned toolchain (Task 10): unless a dev compiler override is set, skywardgen
    // provisions it now, before the cache identity is computed (its clang is an identity
    // input) and before anything compiles. A source checkout uses its system clang instead.
    {
        const char *e_cc = getenv("LARECOMP_CC"), *e_ll = getenv("LARECOMP_LL");
        bool have_triple = HOST_TRIPLE[0] != 0;
        if ((!e_cc || !*e_cc) && (!e_ll || !*e_ll) && have_triple && !t.dev_src) {  // (a source checkout: find_tools picked its system clang)
            mkdir(work, 0755);
            char ewhy[512] = "";
            if (!ensure_toolchain(&t, game_dir, work, o, ewhy, sizeof ewhy)) {
                // no pinned toolchain yet / offline: keep going with the bundled zig rather than fail the build
                LOG("[gamebuild] pinned toolchain unavailable (%s); using the bundled compiler instead\n", ewhy);
                t.zig = true;
            }
        }
    }
    if (t.zig && t.zig_archive[0]) {  // no pinned clang took over: unpack the bundled zig now, once
        char zc[1200];
        bool ll_was_cc = !strcmp(t.llcc, t.cc);
        if (!zig_bundle_ensure(t.zig_archive, rt_data_root(), zc, sizeof zc)) {
            snprintf(why, why_size, "the bundled compiler archive couldn't be unpacked (%s)", t.zig_archive);
            return false;
        }
        snprintf(t.cc, sizeof t.cc, "%s", zc);
        if (ll_was_cc) snprintf(t.llcc, sizeof t.llcc, "%s", zc);
        LOG("[gamebuild] zig bundle unpacked: %s\n", t.cc);
#ifdef _WIN32
        zig_configure_rt(&t);
#endif
    }
    char input_paths[8][1100], spec[4096];
    CodeMods mod;  // a mod that carries its own main (SKY-92): the generator reads that one, told it is not the game's own
    const bool modded = codemods_read(game_dir, &mod);
    if (modded && mod.main_path[0]) snprintf(input_paths[0], sizeof input_paths[0], "%s", mod.main_path);
    else snprintf(input_paths[0], sizeof input_paths[0], "%s" SEP "exefs" SEP "main", game_dir);
    if (modded)
        LOG("[gamebuild] game code from a mod (key %.8s): main %s, sdk %s, module %s\n", mod.key,
            mod.main_path[0] ? "patched" : "the game's", mod.sdk_path[0] ? "patched" : "the game's",
            mod.mod_name[0] ? mod.mod_name : "none");
    if (modded && mod.sdk_path[0]) snprintf(input_paths[1], sizeof input_paths[1], "%s", mod.sdk_path);
    else snprintf(input_paths[1], sizeof input_paths[1], "%s" SEP "exefs" SEP "sdk", game_dir);
    snprintf(input_paths[6], sizeof input_paths[6], "%s" SEP "exefs" SEP "subsdk0", game_dir);
    snprintf(input_paths[7], sizeof input_paths[7], "%s" SEP "exefs" SEP "subsdk1", game_dir);
    const bool has_subsdk0 = file_exists(input_paths[6]), has_subsdk1 = file_exists(input_paths[7]);  // (the game's own subsdks: generated only when the extract carries the file; absence is a valid state)
    const bool has_extra = modded && mod.mod_name[0];  // a module of the mod's own (subsdk8): generated as "extra", at the base its main expects
    g_extra = has_extra;
    g_subsdk0 = has_subsdk0, g_subsdk1 = has_subsdk1;
    int gen_idx[5] = {0, 1, 2, 3, 4};  // (generator slots: main, sdk, subsdk0, subsdk1, extra — only the present ones run)
    int NG = 2;
    if (has_subsdk0) gen_idx[NG++] = 2;
    if (has_subsdk1) gen_idx[NG++] = 3;
    if (has_extra) gen_idx[NG++] = 4;
    const char *headers[] = {"cpu.h", "simd.h", "simd_fp.h", "gamelib.h"};
    for (int i = 0; i < 4; ++i) snprintf(input_paths[i+2], sizeof input_paths[i+2], "%s" SEP "%s", t.inc, headers[i]);
    // Generator changes should rebuild only chunks whose C changed, as in the existing incremental builder.
    // Compiler/header/flag changes invalidate every object; entry always rebuilds because it embeds the library id.
    // LASBUILD4 (Task 10): .ll units and the shim join the key inputs —
    // the shim implementation version (§6 item 4) is the simd_ffi.c/.h digests
    // (plus the excl_ffi.c/.h digests since Phase-2 Task 8).
    // LASBUILD5 (Phase-2 Task 11): subsdk0/subsdk1 generation — a build that
    // gains or loses a subsdk input must not reuse the other one's objects.
    // The build identity is the compilers and the flags (spec). Headers and shim sources are not part of it any more:
    // the C units' source hash carries the header digests (build_cache_c_headers below) and the .ll units embed their
    // own layout, so editing cpu.h or a shim recompiles only the C units instead of throwing every object away.
    const char *inputs[4];
    int ninputs = 0;
    inputs[ninputs++] = t.cc;
    if (t.llcc[0] && strcmp(t.llcc, t.cc)) inputs[ninputs++] = t.llcc;
    // The compiler's contents identify it, so relocating the app does not discard reusable objects.
    if (!g_build_cflags[0]) build_cflags();
    snprintf(spec, sizeof spec, "LASBUILD5\n%s\n%s\n%s\nzig=%d pointer=%d%s%s triple=%s" LL_LEVELS "\n", GAMELIB_BASE_ID,
             g_build_cflags, GAMELIB_SHARED, t.zig, (int)sizeof(void *),  // (+ the Linux zig target: objects from
             t.zig && ZIG_TARGET[0] ? " target=" : "", t.zig ? ZIG_TARGET : "",  // before it are rebuilt once)
             HOST_TRIPLE);
    if (o->progress) o->progress(0, "Checking completed build files...");
    bool resuming = build_cache_resumable(game_dir);  // (a cancelled or interrupted build; read before open marks this one)
    if (!resuming) {  // (a resumed build already has most of its files)
        const char *e = getenv("LARECOMP_BUILD_MIN_FREE");  // bytes; a different floor, or 1 to skip the check
        unsigned long long need = e && *e ? strtoull(e, NULL, 10) : BUILD_DISK_NEED, have = free_bytes(game_dir);
        if (have && have < need) {
            snprintf(why, why_size, "There isn't enough free disk space to build the game code: %.1f GB free, about %.1f GB needed "
                     "on the drive that holds the game's data folder. Free some space (or move the data folder with "
                     "LARECOMP_DATA_ROOT) and try again.", (double)have / (1 << 30), (double)need / (1 << 30));
            return false;
        }
    }
    BuildCache *cache = build_cache_open(game_dir, spec, inputs, ninputs, why, why_size);
    if (!cache) return false;
    {
        const char *chdr[6] = {input_paths[2], input_paths[3], input_paths[4], input_paths[5], t.shim_hdr, t.excl_hdr};
        build_cache_c_headers(cache, chdr, 6);
    }
    // an update keeps the last good build's objects (open drops them when compiler, headers or flags changed)
    bool update = false;
    if (!resuming) {
        char rp[1200];
        struct stat st;
        snprintf(rp, sizeof rp, "%s" SEP "gamelib_entry.receipt", work);
        update = stat(rp, &st) == 0;
    }
    const char *gen_inputs[10] = {input_paths[0], input_paths[1], t.gen, t.hle};
    int ngen = 4;
    if (has_subsdk0) gen_inputs[ngen++] = input_paths[6];
    if (has_subsdk1) gen_inputs[ngen++] = input_paths[7];
    if (has_extra) gen_inputs[ngen++] = mod.mod_path;
    // What the generator makes depends on the generator, these files and how it is started - not on GAMELIB_ID, which
    // also changes with its comments and tests.
    char gen_spec[256];
    snprintf(gen_spec, sizeof gen_spec, "LASGEN2 main=7000000000 sdk=7040000000 subsdk0=%llx subsdk1=%llx extra=%llx modded=%d files=%d%d%d",
             (unsigned long long)SUBSDK0_BASE, (unsigned long long)SUBSDK1_BASE,
             has_extra ? (unsigned long long)mod.mod_base : 0, modded && mod.main_path[0], has_subsdk0, has_subsdk1, has_extra);
    if (!build_cache_prepare_generation(cache, gen_spec, gen_inputs, ngen, why, why_size)) {
        build_cache_failed(cache);
        build_cache_close(cache);
        return false;
    }
    if (t.zig) {  // keep its caches with this installation; the explicit Clear action removes them too
        char zc[1200];
        snprintf(zc, sizeof zc, "%s" SEP "zig-cache", work);
#ifdef _WIN32
        _putenv_s("ZIG_GLOBAL_CACHE_DIR", zc);
        _putenv_s("ZIG_LOCAL_CACHE_DIR", zc);
#else
        setenv("ZIG_GLOBAL_CACHE_DIR", zc, 1);
        setenv("ZIG_LOCAL_CACHE_DIR", zc, 1);
#endif
    }
    LOG("[gamebuild] generator %s, compiler %s%s, .ll compiler %s, %d jobs\n", t.gen, t.cc, t.zig ? " cc" : "", t.llcc, o->jobs);

    // 1. the generators, all present modules at once; their finished files are compiled while they go on
    Gen gens[5] = {{.name = "main"}, {.name = "sdk"}, {.name = "subsdk0"}, {.name = "subsdk1"}, {.name = "extra"}};
    char extra_base[24], sub0_base[24], sub1_base[24];
    snprintf(extra_base, sizeof extra_base, "0x%llx", (unsigned long long)mod.mod_base);
    snprintf(sub0_base, sizeof sub0_base, "0x%llx", (unsigned long long)SUBSDK0_BASE);
    snprintf(sub1_base, sizeof sub1_base, "0x%llx", (unsigned long long)SUBSDK1_BASE);
    const char *const base[5] = {"0x7000000000", "0x7040000000", sub0_base, sub1_base, extra_base};  // (= MAIN_BASE, SDK_BASE, SUBSDK0_BASE, SUBSDK1_BASE, the mod's module)
    bool ok = true;
    char (*published)[64] = NULL;  // the last build's generated units, when this one's would be the same
    const int npublished = build_cache_published_units(cache, &published);
    if (npublished) LOG("[gamebuild] the generated code is the last build's: %d objects are linked again\n", npublished);
    for (int k = 0; k < NG && ok; k++) {
        int i = gen_idx[k];
        Gen *g = &gens[i];
        g->exit = npublished ? 0 : -1;
        if (npublished) continue;
        snprintf(g->log, sizeof g->log, "%s" SEP "gen_%s.log", work, g->name);
        snprintf(g->out, sizeof g->out, "%s" SEP "%s", work, g->name);
        if (build_cache_generation(cache, g->name, &g->files)) {
            g->exit = 0;
            build_cache_generation_ll(cache, g->name, &g->llfiles);  // 0 when the receipt has no .ll lines
            LOG("[gamebuild] reused generated %s: %d chunks\n", g->name, g->files);
            continue;
        }
        char nso[1100];
        snprintf(nso, sizeof nso, "%s" SEP "exefs" SEP "%s", game_dir, g->name);
        if (modded && i == 0 && mod.main_path[0]) snprintf(nso, sizeof nso, "%s", mod.main_path);
        if (modded && i == 1 && mod.sdk_path[0]) snprintf(nso, sizeof nso, "%s", mod.sdk_path);
        if (has_extra && i == 4) snprintf(nso, sizeof nso, "%s", mod.mod_path);
        Args a = {0};
        add(&a, t.gen);
        add(&a, g->name);
        add(&a, nso);
        add(&a, base[i]);
        add(&a, g->out);
        if (i == 1) { add(&a, "--hle"); add(&a, t.hle); }
        if (modded && i == 0 && mod.main_path[0]) add(&a, "--modded-main");  // (a hook whose instruction a mod changed is skipped: tools/gen.py)
        g->p = spawn_proc(a.v, g->log, true);
        args_free(&a);
        if (!g->p) { snprintf(why, why_size, "the game code builder didn't start"); ok = false; }
    }

    Compiles comp = {.t = &t, .cache = cache, .lock = PTHREAD_MUTEX_INITIALIZER};
    int queued[5] = {0};             // cold .c chunk files of each module slot put in units so far
    int queued_ll[5] = {0};          // .ll unit files of each module slot put in units so far (Task 10)
    bool shim_queued = false;        // the simd_ffi/excl_ffi support units join with the first .ll unit
    bool tables[5] = {false};
    int in_pool = 0;                 // units handed to the pool so far
    unsigned long long mem_budget = 0;
    {   // the compilers running at once must fit in most of the RAM (the generator and the system need the rest)
        PlatSysInfo si = {0};
        plat_system_info(&si);
        mem_budget = si.ram / 10 * 6;
    }
    if (mem_budget) LOG("[gamebuild] compilers share a memory budget of %llu MB\n", mem_budget >> 20);
    const CompilePoolOps ops = {&comp, pool_check, pool_start, pool_poll, pool_stop, pool_keep, pool_no_memory, pool_fewer};
    CompilePool *pool = ok ? compile_pool_new(&ops, o->jobs, mem_budget) : NULL;
    if (ok && !pool) { snprintf(why, why_size, "the compiler didn't start"); ok = false; }
    CompilePoolStatus st = {0};
    uint64_t t_gen = 0, t_units = 0, t_link = 0;  // when the generators, the compilers and the linker were done
    double shown = 0;
    {
        add_unit(&comp, t.entry, work, "gamelib_entry");
        for (int i = 0; i < npublished; i++) {
            add_unit(&comp, "", work, published[i])->published = true;
            if (shim_queued || strncmp(published[i], "lifted_", 7)) continue;
            shim_queued = true;  // (the same place in the link as below; the app's own sources, checked like any unit's)
            if (t.shim[0]) add_unit(&comp, t.shim, work, "simd_ffi");
            if (t.excl[0]) add_unit(&comp, t.excl, work, "excl_ffi");
        }
        free(published);
        for (int i = 0; npublished && i < 5; i++) tables[i] = true;
    }
    while (ok) {
        if (o->cancelled && o->cancelled()) {
            snprintf(why, why_size, "Compilation cancelled. Completed files are kept for Resume."); ok = false; break;
        }
        // generator progress, newly finished files
        bool gens_done = true;
        double gen_frac = 0;
        unsigned long long written = 0;
        for (int k = 0; k < NG; k++) {
            int i = gen_idx[k];
            Gen *g = &gens[i];
            if (g->exit < 0) {
                read_gen_log(g);
                int r = finished(g->p);
                if (r >= 0) {
                    g->exit = r;
                    read_gen_log(g);
                    if (r != 0) {
                        char what[64];
                        snprintf(what, sizeof what, "generator (%s)", g->name);
                        snprintf(why, why_size, "the game code couldn't be prepared");
                        helper_failed(what, r, g->log, why, why_size);
#ifdef _WIN32
                        if (r == PLAT_PROC_FAST_FAIL) g_cfg_stopped = true;  // (#337)
#endif
                        ok = false;
                    } else if (!build_cache_save_generation(cache, g->name, g->files, why, why_size)) {
                        ok = false;
                    }
                }
            }
            if (g->exit != 0) gens_done = false;
            for (; queued[i] < g->files; queued[i]++) {
                char src[1100], stem[64];
                snprintf(stem, sizeof stem, "%s_%03d", g->name, queued[i]);
                snprintf(src, sizeof src, "%s" SEP "%s.c", g->out, stem);
                add_unit(&comp, src, work, stem);
            }
            for (; queued_ll[i] < g->llfiles; queued_ll[i]++) {
                char src[1100], stem[64];
                snprintf(stem, sizeof stem, "lifted_%s_%03d", g->name, queued_ll[i]);
                snprintf(src, sizeof src, "%s" SEP "%s.ll", g->out, stem);
                add_ll_unit(&comp, src, work, stem);
                if (!shim_queued) {  // (the shim support object joins whenever any .ll unit is present)
                    shim_queued = true;
                    if (!t.shim[0]) {
                        snprintf(why, why_size, "the game code builder is incomplete: the FP/SIMD shim "
                                 "(simd_ffi.c) it needs for .ll units is missing from this copy of SkywardRecomp");
                        ok = false;
                        break;
                    }
                    add_unit(&comp, t.shim, work, "simd_ffi");
                    LOG("[gamebuild] FP/SIMD shim %s joins the link (.ll units present)\n", t.shim);
                    if (!t.excl[0]) {
                        snprintf(why, why_size, "the game code builder is incomplete: the exclusives shim "
                                 "(excl_ffi.c) it needs for .ll units is missing from this copy of SkywardRecomp");
                        ok = false;
                        break;
                    }
                    add_unit(&comp, t.excl, work, "excl_ffi");
                    LOG("[gamebuild] exclusives shim %s joins the link (.ll units present)\n", t.excl);
                }
            }
            if (g->exit == 0 && !tables[i]) {
                char src[1100], stem[64];
                snprintf(stem, sizeof stem, "%s_table", g->name);
                snprintf(src, sizeof src, "%s" SEP "%s.c", g->out, stem);
                add_unit(&comp, src, work, stem);
                tables[i] = true;
            }
            gen_frac += (g->exit == 0 ? 1.0 : g->n ? (double)g->ci / (double)g->n : 0) / NG;
        }
        if (!ok) break;
        for (int k = 0; k < comp.units.n; k++) written += comp.units.u[k]->bytes;

        // compiles
        for (; in_pool < comp.units.n; in_pool++) {  // (the entry embeds the library's id: compiled every time)
            const Unit *u = comp.units.u[in_pool];
            compile_pool_add(pool, in_pool == 0 ? POOL_ALWAYS : u->published ? POOL_REUSE : POOL_COMPILE, unit_cost(u),
                             compile_mem_estimate(u->ll, u->bytes), u->bytes);
        }
        compile_pool_wait(pool, 20, &st);
        if (st.error) {
            const Unit *u = comp.units.u[st.unit];
            if (st.error == POOL_NO_SOURCE) snprintf(why, why_size, "A generated source file is missing or unreadable.");
            else if (st.error == POOL_NO_START) snprintf(why, why_size, "the compiler didn't start");
            else if (st.error == POOL_NOT_KEPT) snprintf(why, why_size, "%s", st.why);
            else {
                char what[1200];
                snprintf(what, sizeof what, "compiling %s", u->src);
                snprintf(why, why_size, "the game code didn't compile");
                helper_failed(what, st.code, u->log, why, why_size);
                if (ran_out_of_memory(st.code, u->log)) {
                    size_t l = strlen(why);
                    snprintf(why + l, why_size - l, " (not enough memory for this file even on its own: needs about %.1f GB. "
                             "Close other programs, or add swap, and try again; finished files are kept.)",
                             (double)compile_mem_estimate(u->ll, u->bytes) / (1 << 30));
                }
            }
            ok = false;
        }
        if (!ok) break;
        if (gens_done && !t_gen) t_gen = plat_now_ns();
        if (gens_done && st.left == 0) break;

        // progress: the generator's share (its functions written), the compiler's (bytes of C compiled, of an
        // estimate of all of it while the generator still writes)
        double est_total = gens_done ? (double)written : gen_frac > 0.02 ? (double)written / gen_frac : 0;
        double comp_frac = est_total > 0 ? (double)st.done_bytes / est_total : 0;
        if (comp_frac > 1) comp_frac = 1;
        // (an update that keeps the last build's pieces compiles little: generating the C is most of its time)
        double f = update ? 0.85 * gen_frac + 0.1 * comp_frac : 0.2 * gen_frac + 0.75 * comp_frac;
        double secs = (double)(plat_now_ns() - t0) / 1e9;
        if (gen_frac == 0) f = 0.05 * (secs / (secs + 20));  // (the generator's first pass: no count yet)
        if (f > shown) shown = f;
        if (o->progress) o->progress(shown, gen_frac < 1 && !gens_done ? "Reading the game code..." : resuming ? "Resuming compilation..." : "Recompiling...");
    }
    compile_pool_free(pool);  // (a failure: the rest is of no use - the failure shows at once)
    for (int k = 0; k < NG; k++)
        if (gens[gen_idx[k]].p && gens[gen_idx[k]].exit < 0) stop(gens[gen_idx[k]].p);

    // 2. link
    t_units = plat_now_ns();
    if (ok) {
        if (o->progress) o->progress(shown > 0.95 ? shown : 0.95, "Finishing...");
        char rsp[1100], log[1100];
        snprintf(rsp, sizeof rsp, "%s" SEP "link.rsp", work);
        snprintf(log, sizeof log, "%s" SEP "link.log", work);
        FILE *f = fopen(rsp, "wb");
        if (f) {
            for (int k = 0; k < comp.units.n; k++) {  // (forward slashes: the response file's backslashes are escapes)
                fputc('"', f);
                for (const char *c = comp.units.u[k]->obj; *c; c++) fputc(*c == '\\' ? '/' : *c, f);
                fputs("\"\n", f);
            }
            fclose(f);
        }
        Args a = {0};
        char at[1200];
        snprintf(at, sizeof at, "@%s", rsp);
#ifdef _WIN32
        if (t.zig_rt[0]) {  // the linker itself, with the runtime built ahead of time (its flags and libraries: link.rsp)
            char opt[1200];
            add(&a, t.cc);
            add(&a, "lld-link");
            add(&a, "-filealign:4096");  // (sections on page boundaries: see below)
            snprintf(opt, sizeof opt, "@%s" SEP "link.rsp", t.zig_rt);
            add(&a, opt);
            snprintf(opt, sizeof opt, "-LIBPATH:%s", t.zig_rt);
            add(&a, opt);
            snprintf(opt, sizeof opt, "-OUT:%s", tmp);
            add(&a, opt);
            add(&a, at);
            add(&a, t.implib);
        } else
#endif
        {
            compiler(&a, &t);
            add_split(&a, GAMELIB_SHARED);
            add(&a, "-o");
            add(&a, tmp);
            add(&a, at);
#ifdef _WIN32
            add(&a, t.implib);
            // Wine maps a section from the file only when it starts on a page; else it copies the whole DLL (285 MB)
            // into memory, while Windows and Linux read just the pages the game runs.
            if (!t.zig) add(&a, "-Wl,--file-alignment=4096");
#endif
        }
        PlatProc p = f ? spawn(a.v, log) : 0;
        args_free(&a);
        int r = p ? -1 : 255;
        while (p && (r = finished(p)) < 0) {
            if (o->cancelled && o->cancelled()) { stop(p); r = 130; break; }
            sleep_ms(50);
        }
        if (r == 130) {
            LOG("[gamebuild] linking cancelled\n");
            snprintf(why, why_size, "Compilation cancelled. Completed files are kept for Resume.");
            ok = false;
        } else if (!p) {
            LOG("[gamebuild] linking failed: the linker didn't start\n");
            snprintf(why, why_size, "the game code didn't link");
            ok = false;
        } else if (r != 0) {
            snprintf(why, why_size, "the game code didn't link");
            helper_failed("linking", r, log, why, why_size);
            ok = false;
        }
    }
    t_link = plat_now_ns();
    if (ok) ok = build_cache_publish(cache, GAMELIB_NAME, g_full_id, why, why_size);
    if (ok && !npublished) {
        char (*stems)[64] = (char (*)[64])calloc((size_t)comp.units.n, sizeof *stems);
        int n = 0;
        for (int k = 0; stems && k < comp.units.n; k++) {
            const char *s = comp.units.u[k]->stem;
            if (strcmp(s, "gamelib_entry") && strcmp(s, "simd_ffi") && strcmp(s, "excl_ffi")) snprintf(stems[n++], sizeof *stems, "%s", s);
        }
        if (stems) build_cache_record_units(cache, stems, n);
        free(stems);
    }
    bool cancelled = !ok && o->cancelled && o->cancelled();
    if (!ok && !cancelled) build_cache_failed(cache);
    for (int k = 0; k < comp.units.n; k++) free(comp.units.u[k]);
    free(comp.units.u);
    pthread_mutex_destroy(&comp.lock);
    build_cache_close(cache);
    LOG("[gamebuild] reused %d objects, compiled %d objects\n", st.reused, st.compiled);
    if (ok) {
        uint64_t t = plat_now_ns();
        if (!t_gen) t_gen = t0;
        LOG("[gamebuild] seconds: generate %.1f, compile %.1f, link %.1f, install %.1f\n", (double)(t_gen - t0) / 1e9,
            (double)(t_units - t_gen) / 1e9, (double)(t_link - t_units) / 1e9, (double)(t - t_link) / 1e9);
    }
    LOG("[gamebuild] %s in %.0fs\n", ok ? "done" : cancelled ? "cancelled" : "failed", (double)(plat_now_ns() - t0) / 1e9);
    if (ok && o->progress) o->progress(1, "Finishing...");
    return ok;
}
