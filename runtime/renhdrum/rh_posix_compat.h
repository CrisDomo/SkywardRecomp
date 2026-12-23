/* The Win32 calls renhdrum_recomp_bridge.c uses, on POSIX (Linux): SRW locks on pthread rwlocks, Interlocked* on the
   compiler's atomics, threads and waitable timers on pthreads / clock_nanosleep, GetProcAddress on dlsym.
   SkywardRecomp's own file (MIT, like the rest of runtime/). Only what the bridge calls; not a general Win32 layer. */
#pragma once
#ifndef _WIN32
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef int32_t LONG;
typedef int64_t LONG64;
typedef uint32_t DWORD;
typedef int BOOL;
typedef void *HMODULE;
typedef void *FARPROC;
typedef union { int64_t QuadPart; } LARGE_INTEGER;
#define WINAPI
#define TRUE 1
#define FALSE 0
#define MAX_PATH 1024
#define INFINITE 0xFFFFFFFFu
#define WAIT_OBJECT_0 0u
#define WAIT_TIMEOUT 0x102u
#define CREATE_WAITABLE_TIMER_HIGH_RESOLUTION 0
#define TIMER_ALL_ACCESS 0

/* ---- locks: SRWLOCK is a (non-recursive) reader/writer lock; glibc's default rwlock prefers readers, so a thread that
   already holds one in shared mode can take it again, as the bridge's callers rely on ---- */
typedef pthread_rwlock_t SRWLOCK;
#define SRWLOCK_INIT PTHREAD_RWLOCK_INITIALIZER
static inline void AcquireSRWLockShared(SRWLOCK *l) { pthread_rwlock_rdlock(l); }
static inline void AcquireSRWLockExclusive(SRWLOCK *l) { pthread_rwlock_wrlock(l); }
static inline void ReleaseSRWLockShared(SRWLOCK *l) { pthread_rwlock_unlock(l); }
static inline void ReleaseSRWLockExclusive(SRWLOCK *l) { pthread_rwlock_unlock(l); }

/* ---- atomics (sequentially consistent, as the Win32 ones are). Compare-exchange returns the old value. ---- */
#define InterlockedExchange(p, v) __atomic_exchange_n((p), (v), __ATOMIC_SEQ_CST)
#define InterlockedExchange64(p, v) __atomic_exchange_n((p), (v), __ATOMIC_SEQ_CST)
#define InterlockedIncrement(p) __atomic_add_fetch((p), 1, __ATOMIC_SEQ_CST)
#define InterlockedCompareExchange(p, x, c)                                                          \
    ({ __typeof__(+*(p)) rh_expected_ = (c);                                                           \
       __atomic_compare_exchange_n((p), &rh_expected_, (x), 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);    \
       rh_expected_; })
#define InterlockedCompareExchange64 InterlockedCompareExchange

/* ---- handles: a thread or a (relative, one-shot) timer ---- */
typedef struct RhHandle {
    int is_timer;
    pthread_t thread;
    int joined;
    int64_t timer_ns;  /* the delay SetWaitableTimerEx set */
} *HANDLE;

typedef struct { DWORD (*fn)(void *); void *arg; } RhThreadStart;
static void *rh_thread_entry(void *p) {
    RhThreadStart st = *(RhThreadStart *)p;
    free(p);
    st.fn(st.arg);
    return NULL;
}
static inline HANDLE CreateThread(void *attr, size_t stack, DWORD (*fn)(void *), void *arg, DWORD flags, DWORD *id) {
    (void)attr; (void)stack; (void)flags; (void)id;
    HANDLE h = (HANDLE)calloc(1, sizeof *h);
    RhThreadStart *st = (RhThreadStart *)malloc(sizeof *st);
    if (!h || !st) { free(h); free(st); return NULL; }
    st->fn = fn, st->arg = arg;
    if (pthread_create(&h->thread, NULL, rh_thread_entry, st) != 0) { free(h); free(st); return NULL; }
    return h;
}
static inline HANDLE CreateWaitableTimerExW(void *attr, const void *name, DWORD flags, DWORD access) {
    (void)attr; (void)name; (void)flags; (void)access;
    HANDLE h = (HANDLE)calloc(1, sizeof *h);
    if (h) h->is_timer = 1;
    return h;
}
static inline BOOL SetWaitableTimerEx(HANDLE t, const LARGE_INTEGER *due, LONG period, void *fn, void *arg, void *ctx, DWORD tolerable) {
    (void)period; (void)fn; (void)arg; (void)ctx; (void)tolerable;
    int64_t hundred_ns = due->QuadPart < 0 ? -due->QuadPart : due->QuadPart;  /* negative: relative */
    t->timer_ns = hundred_ns * 100;
    return TRUE;
}
static inline DWORD WaitForSingleObject(HANDLE h, DWORD ms) {
    if (h->is_timer) {
        struct timespec ts = {(time_t)(h->timer_ns / 1000000000LL), (long)(h->timer_ns % 1000000000LL)};
        while (clock_nanosleep(CLOCK_MONOTONIC, 0, &ts, &ts) == EINTR) {}
        return WAIT_OBJECT_0;
    }
    if (h->joined) return WAIT_OBJECT_0;
    int r;
#ifdef __ANDROID__
    // Bionic has no pthread_timedjoin_np; Android joins this bridge thread synchronously.
    r = pthread_join(h->thread, NULL);
#else
    if (ms == INFINITE) {
        r = pthread_join(h->thread, NULL);
    } else {
        struct timespec at;
        clock_gettime(CLOCK_REALTIME, &at);
        at.tv_sec += ms / 1000;
        at.tv_nsec += (long)(ms % 1000) * 1000000L;
        if (at.tv_nsec >= 1000000000L) at.tv_sec++, at.tv_nsec -= 1000000000L;
        r = pthread_timedjoin_np(h->thread, NULL, &at);
    }
#endif
    if (r != 0) return WAIT_TIMEOUT;  /* (timed out, or joining itself: the bridge treats both as "did not stop") */
    h->joined = 1;
    return WAIT_OBJECT_0;
}
static inline BOOL CloseHandle(HANDLE h) {
    if (!h) return FALSE;
    if (!h->is_timer && !h->joined) pthread_detach(h->thread);  /* (a thread that did not stop keeps running) */
    free(h);
    return TRUE;
}
static inline void Sleep(DWORD ms) {
    struct timespec ts = {(time_t)(ms / 1000), (long)(ms % 1000) * 1000000L};
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}
static inline BOOL SwitchToThread(void) { return sched_yield() == 0; }

/* ---- libraries: the host's own global symbols (SDL is linked into it), and the RenHDrum library by full path ---- */
static inline HMODULE GetModuleHandleA(const char *name) { (void)name; return dlopen(NULL, RTLD_NOW); }
static inline FARPROC GetProcAddress(HMODULE m, const char *name) { return dlsym(m, name); }
static inline BOOL FreeLibrary(HMODULE m) { return dlclose(m) == 0; }
#endif
