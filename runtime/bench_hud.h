// The benchmark overlay (Controls: "Performance overlay", the show_fps setting): frame rate, this process's CPU use,
// the GPU's busy share, this process's memory and the GPU's VRAM - one small line in the corner, sampled twice a second
// so a reading is not a single frame's noise. Whatever the platform cannot report stays unavailable (CPU -1, GPU -1,
// sizes 0) instead of a made-up number: NVIDIA has no busy-percent, macOS reports no GPU load.
//
// runtime/bench_hud.c. The CPU share's arithmetic is pure and tested by tools/test_bench_hud.c.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

typedef struct {
    float fps;         // frames per second over the last 60 frames
    float frame_ms;    // the same window, in milliseconds
    float cpu_pct;     // this process, as Task Manager shows it (100 = one core busy; can pass 100)
    float gpu_pct;     // the GPU's busy share (amdgpu's gpu_busy_percent); -1: not available here
    uint64_t rss;      // this process's working set, bytes (0: unknown)
    uint64_t vram;     // VRAM in use, bytes (0: unknown)
    uint64_t ram_total;  // the machine's RAM, bytes (0: unknown)
    bool cpu_ready, gpu_ready, vram_ready, ram_total_ready;
} BenchHud;

// CPU share in percent from the CPU time burned and the wall time it took, both in nanoseconds. -1: no wall time (the
// first sample after a stall has nothing to divide by).
static inline float bench_cpu_pct(double cpu_ns, double wall_ns) {
    if (!(wall_ns > 0.0) || !(cpu_ns >= 0.0)) return -1.0f;
    return (float)(cpu_ns / wall_ns * 100.0);
}

// Bytes as the overlay prints them: "1.4G", "850M", "0". Pure (tools/test_bench_hud.c).
static inline void bench_size(uint64_t bytes, char *out, size_t n) {
    const double g = (double)bytes / (1024.0 * 1024.0 * 1024.0), m = (double)bytes / (1024.0 * 1024.0);
    if (bytes == 0) snprintf(out, n, "-");
    else if (g >= 9.95) snprintf(out, n, "%.0fG", g);
    else if (g >= 1.0) snprintf(out, n, "%.1fG", g);
    else if (m >= 9.5) snprintf(out, n, "%.0fM", m);
    else snprintf(out, n, "%.0fM", m < 1.0 ? 1.0 : m);
}

void bench_hud_frame(float dt);      // once per presented frame (fps window)
void bench_hud_read(BenchHud *out);  // cheap to call every frame: CPU / GPU / memory are sampled twice a second
