/* Game-free check of the benchmark overlay's arithmetic (runtime/bench_hud.h): the CPU share and how sizes print. */
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#include "../runtime/bench_hud.h"

int main(void) {
    // CPU: this process's CPU time against the wall time, so a busy core is 100% and all cores can pass it.
    assert(bench_cpu_pct(0.0, 1e9) == 0.0f);
    assert(fabsf(bench_cpu_pct(5e8, 1e9) - 50.0f) < 0.01f);
    assert(fabsf(bench_cpu_pct(2e9, 1e9) - 200.0f) < 0.01f);  // (two cores busy)
    assert(bench_cpu_pct(1e6, 0.0) == -1.0f);                 // (no wall time: nothing to divide by)
    assert(bench_cpu_pct(-1.0, 1e9) == -1.0f);                // (the platform would not say)

    // Sizes as the overlay prints them; 0 is "unknown", not "0M".
    char b[16];
    bench_size(0, b, sizeof b), assert(!strcmp(b, "-"));
    bench_size(1ull << 20, b, sizeof b), assert(!strcmp(b, "1M"));
    bench_size(900ull << 20, b, sizeof b), assert(!strcmp(b, "900M"));
    bench_size(1536ull << 20, b, sizeof b), assert(!strcmp(b, "1.5G"));
    bench_size(31ull << 30, b, sizeof b), assert(!strcmp(b, "31G"));
    bench_size(4242ull << 20, b, sizeof b), assert(!strcmp(b, "4.1G"));

    printf("bench hud: ok\n");
    return 0;
}
