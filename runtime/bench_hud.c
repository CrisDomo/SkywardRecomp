// The benchmark overlay's numbers (runtime/bench_hud.h): fps from the frames themselves, this process's CPU share from
// its own CPU time against the wall clock the caller passes, GPU load and VRAM from the driver's sysfs counters (Linux
// amdgpu: the only vendor exposing a plain busy percent), memory from perfstat_mem, total RAM from the OS.
#include "bench_hud.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "perfstat.h"

#ifdef _WIN32
#include <windows.h>
#else
#include <sys/resource.h>
#ifdef __APPLE__
#include <sys/sysctl.h>
#endif
#endif

uint64_t renderer_vram_own(void);  // device.c (Vulkan/VMA), 0 where the backend does not track it

static struct {
    float dt[60];
    int n, i;
    double win_ns;       // the fps window (the last 60 frames, so it rolls)
    double clock_ns;     // everything since the first frame (the CPU sample's wall clock: it only grows)
    double last_wall_ns;
    double last_cpu_ns;
    double next_sample_ns;
    BenchHud hud;
    char gpu_busy[256], vram_used[256];  // (the sysfs files found once; empty: not on this machine)
    int sysfs_scanned;
} g;

// This process's CPU time (user + system), nanoseconds, or -1 when the platform will not say.
static double cpu_time_ns(void) {
#ifdef _WIN32
    FILETIME created, exited, kernel, user;
    if (!GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel, &user)) return -1.0;
    const uint64_t k = ((uint64_t)kernel.dwHighDateTime << 32) | kernel.dwLowDateTime;
    const uint64_t u = ((uint64_t)user.dwHighDateTime << 32) | user.dwLowDateTime;
    return (double)(k + u) * 100.0;  // (100 ns units)
#else
    struct rusage r;
    if (getrusage(RUSAGE_SELF, &r) != 0) return -1.0;
    return ((double)r.ru_utime.tv_sec + (double)r.ru_utime.tv_usec * 1e-6 +
            (double)r.ru_stime.tv_sec + (double)r.ru_stime.tv_usec * 1e-6) *
           1e9;
#endif
}

static uint64_t ram_total_bytes(void) {
#ifdef _WIN32
    MEMORYSTATUSEX m;
    m.dwLength = sizeof m;
    return GlobalMemoryStatusEx(&m) ? (uint64_t)m.ullTotalPhys : 0;
#elif defined(__APPLE__)
    uint64_t v = 0;
    size_t n = sizeof v;
    return sysctlbyname("hw.memsize", &v, &n, NULL, 0) == 0 ? v : 0;
#else
    FILE *f = fopen("/proc/meminfo", "r");
    if (!f) return 0;
    char line[256];
    unsigned long long kb = 0;
    while (fgets(line, sizeof line, f))
        if (sscanf(line, "MemTotal: %llu kB", &kb) == 1) break;
    fclose(f);
    return kb * 1024ull;
#endif
}

// A sysfs counter as a number; 0 when it cannot be read (the file then counts as absent).
static uint64_t read_number(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return 0;
    unsigned long long v = 0;
    const int got = fscanf(f, "%llu", &v);
    fclose(f);
    return got == 1 ? (uint64_t)v : 0;
}

// The first card with a busy percent (amdgpu). Cached: the paths do not change while the app runs.
static void find_gpu_counters(void) {
    if (g.sysfs_scanned) return;
    g.sysfs_scanned = 1;
    for (int card = 0; card < 8; card++) {
        char busy[256], vram[256];
        snprintf(busy, sizeof busy, "/sys/class/drm/card%d/device/gpu_busy_percent", card);
        if (!read_number(busy)) continue;  // (no such file, or a driver that does not report it)
        snprintf(vram, sizeof vram, "/sys/class/drm/card%d/device/mem_info_vram_used", card);
        snprintf(g.gpu_busy, sizeof g.gpu_busy, "%s", busy);
        if (read_number(vram)) snprintf(g.vram_used, sizeof g.vram_used, "%s", vram);
        return;
    }
}

void bench_hud_frame(float dt) {
    if (!(dt > 0.0f) || dt > 1.0f) return;  // (a stall or a breakpoint is not a frame rate)
    if (g.n == 60) g.win_ns -= g.dt[g.i] * 1e9;
    else g.n++;
    g.dt[g.i] = dt;
    g.win_ns += (double)dt * 1e9;
    g.clock_ns += (double)dt * 1e9;
    g.i = (g.i + 1) % 60;
    const double frames_ns = g.win_ns > 0.0 ? g.win_ns : 1.0;
    g.hud.fps = (float)((double)g.n * 1e9 / frames_ns);
    g.hud.frame_ms = g.n ? (float)(frames_ns / ((double)g.n * 1e6)) : 0.0f;
}

void bench_hud_read(BenchHud *out) {
    const bool due = g.clock_ns >= g.next_sample_ns;
    if (due) {
        g.next_sample_ns = g.clock_ns + 0.5e9;  // (twice a second: a moving number, not one frame)
        const double wall = g.clock_ns - g.last_wall_ns;
        const double cpu = cpu_time_ns();
        g.hud.cpu_pct = cpu >= 0.0 && g.last_cpu_ns >= 0.0 ? bench_cpu_pct(cpu - g.last_cpu_ns, wall)
                                                           : (cpu >= 0.0 ? 0.0f : -1.0f);
        if (cpu >= 0.0) g.last_cpu_ns = cpu;
        g.last_wall_ns = g.clock_ns;
        g.hud.cpu_ready = g.hud.cpu_pct >= 0.0f;

        find_gpu_counters();
        if (g.gpu_busy[0]) {
            g.hud.gpu_pct = (float)read_number(g.gpu_busy);
            g.hud.gpu_ready = g.hud.gpu_pct >= 0.0f;
            // Our own allocations first (device.c renderer_vram_own: what this app holds), the card-wide counter only
            // as a fallback: sysfs' mem_info_vram_used counts every program on the GPU, which made a benchmark reading
            // look like the app's own.
            g.hud.vram = renderer_vram_own();
            if (!g.hud.vram && g.vram_used[0]) g.hud.vram = read_number(g.vram_used);
            g.hud.vram_ready = g.hud.vram > 0;
        }
        uint64_t ws = 0, priv = 0, priv_ws = 0;
        if (perfstat_mem(&ws, &priv, &priv_ws)) g.hud.rss = ws;
        if (!g.hud.ram_total) g.hud.ram_total = ram_total_bytes();
        g.hud.ram_total_ready = g.hud.ram_total > 0;
    }
    *out = g.hud;
}
