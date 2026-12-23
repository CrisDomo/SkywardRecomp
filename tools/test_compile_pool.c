// The compile scheduler (runtime/compile_pool.h) through its C interface, on any platform and with either implementation:
//   test_compile_pool        real child processes (this program again)
//   test_compile_pool timer  timers in their place (where a cross-built program can't start itself)
#include "compile_pool.h"

#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
static unsigned long long now_ms(void) { return GetTickCount64(); }
static void nap(int ms) { Sleep((DWORD)ms); }
#else
#include <errno.h>
#include <signal.h>
#include <spawn.h>
#include <sys/wait.h>
#include <time.h>
extern char **environ;
static unsigned long long now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (unsigned long long)t.tv_sec * 1000 + (unsigned long long)t.tv_nsec / 1000000;
}
static void nap(int ms) { nanosleep(&(struct timespec){ms / 1000, ms % 1000 * 1000000L}, NULL); }
#endif
#undef assert  // (also in a release build)
#define assert(x) ((x) ? (void)0 : (fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #x), exit(1)))

static const char *g_self;
static bool g_timer;
typedef struct { unsigned long long until; int code; } Timer;

static intptr_t begin(int ms, int code) {
    if (g_timer) {
        Timer *t = malloc(sizeof *t);
        *t = (Timer){now_ms() + (unsigned)ms, code};
        return (intptr_t)t;
    }
    char a[16], b[16];
    snprintf(a, sizeof a, "%d", ms), snprintf(b, sizeof b, "%d", code);
#ifdef _WIN32
    char cmd[1200];
    snprintf(cmd, sizeof cmd, "\"%s\" child %s %s", g_self, a, b);
    STARTUPINFOA si = {.cb = sizeof si};
    PROCESS_INFORMATION pi;
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi)) return 0;
    CloseHandle(pi.hThread);
    return (intptr_t)pi.hProcess;
#else
    char *argv[] = {(char *)g_self, "child", a, b, NULL};
    pid_t pid;
    return posix_spawn(&pid, g_self, NULL, NULL, argv, environ) ? 0 : (intptr_t)pid;
#endif
}
static int ended(intptr_t p) {
    if (g_timer) {
        Timer *t = (Timer *)p;
        if (now_ms() < t->until) return -1;
        const int code = t->code;
        free(t);
        return code;
    }
#ifdef _WIN32
    if (WaitForSingleObject((HANDLE)p, 0) == WAIT_TIMEOUT) return -1;
    DWORD code = 255;
    GetExitCodeProcess((HANDLE)p, &code);
    CloseHandle((HANDLE)p);
    return (int)code;
#else
    int st;
    const pid_t r = waitpid((pid_t)p, &st, WNOHANG);
    return r == 0 ? -1 : r > 0 && WIFEXITED(st) ? WEXITSTATUS(st) : 255;
#endif
}

enum { NO_MEMORY = 9 };
typedef struct {
    int ms, fail_unit, bad_object, no_source;
    atomic_int running, most, started, stopped, checked, hungry, fewer;
    atomic_int starts[256];
} Owner;
static Owner *g_owner;  // (poll and stop get no ctx)

static int check(void *ctx, int unit) {
    Owner *o = ctx;
    atomic_fetch_add(&o->checked, 1);
    return unit == o->no_source ? -1 : unit % 5 == 1;  // units 1, 6, 11 ... are there already
}
static intptr_t start(void *ctx, int unit) {
    Owner *o = ctx;
    atomic_fetch_add(&o->starts[unit], 1);
    atomic_fetch_add(&o->started, 1);
    const int n = atomic_fetch_add(&o->running, 1) + 1;
    for (int m = atomic_load(&o->most); n > m && !atomic_compare_exchange_weak(&o->most, &m, n);) {}
    int code = unit == o->fail_unit ? 7 : 0;
    if (atomic_load(&o->hungry) > 0 && atomic_fetch_sub(&o->hungry, 1) > 0) code = NO_MEMORY;
    return begin(o->ms, code);
}
static int poll_one(intptr_t p) {
    const int r = ended(p);
    if (r >= 0) atomic_fetch_sub(&g_owner->running, 1);
    return r;
}
static void stop_one(intptr_t p) {
    atomic_fetch_add(&g_owner->stopped, 1);
    atomic_fetch_sub(&g_owner->running, 1);
    if (g_timer) { free((void *)p); return; }
#ifdef _WIN32
    TerminateProcess((HANDLE)p, 1);
    CloseHandle((HANDLE)p);
#else
    kill((pid_t)p, SIGKILL);
    waitpid((pid_t)p, NULL, 0);
#endif
}
static bool keep(void *ctx, int unit, char *why, int why_size) {
    if (unit != ((Owner *)ctx)->bad_object) return true;
    snprintf(why, (size_t)why_size, "unit %d is empty", unit);
    return false;
}
static bool no_memory(void *ctx, int unit, int code) { (void)ctx, (void)unit; return code == NO_MEMORY; }
static void fewer(void *ctx, int unit, int jobs) { (void)unit; atomic_store(&((Owner *)ctx)->fewer, jobs); }

static CompilePoolStatus run(Owner *o, int jobs, int units, uint64_t budget) {
    g_owner = o;
    const CompilePoolOps ops = {o, check, start, poll_one, stop_one, keep, no_memory, fewer};
    CompilePool *p = compile_pool_new(&ops, jobs, budget);
    assert(p);
    for (int i = 0; i < units; i++)
        compile_pool_add(p, i == 0 ? POOL_ALWAYS : i == 2 ? POOL_REUSE : POOL_COMPILE, (uint64_t)(units - i), 10, 100);
    CompilePoolStatus s;
    const unsigned long long since = now_ms();
    do {
        compile_pool_wait(p, 20, &s);
        assert(now_ms() - since < 60000);
    } while (!s.error && s.left);
    compile_pool_free(p);
    assert(atomic_load(&o->running) == 0);  // nothing is left behind
    return s;
}
static Owner owner(int ms) { return (Owner){.ms = ms, .fail_unit = -1, .bad_object = -1, .no_source = -1}; }

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "child")) {
        nap(atoi(argv[2]));
        return atoi(argv[3]);
    }
    g_self = argv[0], g_timer = argc > 1 && !strcmp(argv[1], "timer");

    Owner o = owner(30);  // everything: units 1, 6 ... 56 and 2 are reused, 0 is compiled whatever its object
    CompilePoolStatus s = run(&o, 6, 60, 0);
    assert(!s.error && !s.left && s.reused == 13 && s.compiled == 47 && s.done_bytes == 6000);
    assert(atomic_load(&o.started) == 47 && atomic_load(&o.starts[0]) == 1 && atomic_load(&o.starts[2]) == 0);
    assert(atomic_load(&o.most) <= 6 && atomic_load(&o.most) > 1);
    const int most = atomic_load(&o.most);

    o = owner(10);  // room for two
    s = run(&o, 6, 30, 25);
    assert(!s.error && !s.left && atomic_load(&o.most) <= 2);

    o = owner(20);  // the system runs out of memory three times
    atomic_store(&o.hungry, 3);
    s = run(&o, 8, 40, 0);
    assert(!s.error && !s.left && atomic_load(&o.fewer) >= 1 && atomic_load(&o.fewer) < 8);
    assert(atomic_load(&o.started) == s.compiled + 3);

    o = owner(10), o.fail_unit = 10;
    s = run(&o, 4, 200, 0);
    assert(s.error == POOL_FAILED && s.unit == 10 && s.code == 7 && atomic_load(&o.started) < 100);
    o = owner(5), o.bad_object = 7;
    s = run(&o, 4, 200, 0);
    assert(s.error == POOL_NOT_KEPT && s.unit == 7 && !strcmp(s.why, "unit 7 is empty"));
    o = owner(5), o.no_source = 8;
    s = run(&o, 4, 200, 0);
    assert(s.error == POOL_NO_SOURCE && s.unit == 8);

    o = owner(30000);  // given up in the middle: ended at once
    g_owner = &o;
    const CompilePoolOps ops = {&o, check, start, poll_one, stop_one, keep, no_memory, fewer};
    CompilePool *p = compile_pool_new(&ops, 4, 0);
    for (int i = 0; i < 20; i++) compile_pool_add(p, POOL_COMPILE, 1, 0, 0);
    const unsigned long long since = now_ms();
    do compile_pool_wait(p, 20, &s);
    while (atomic_load(&o.running) < 4);
    compile_pool_free(p);
    assert(now_ms() - since < 10000 && atomic_load(&o.stopped) == 4 && atomic_load(&o.running) == 0);
    printf("compile_pool: ok (%s, up to %d at once)\n", g_timer ? "timers" : "processes", most);
    return 0;
}
