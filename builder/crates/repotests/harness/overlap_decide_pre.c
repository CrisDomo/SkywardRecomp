
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define HEAP_BASE 0x7240000000ull
#define LOG(...) fprintf(stderr, __VA_ARGS__)
static int tracking = 1;
static int pages_cpu_written(uint64_t addr, uint64_t size, uint32_t since, uint32_t *now) {
    assert(addr == HEAP_BASE && size == 4096 && !since); *now = 1; return tracking ? 0 : -1;
}
static const char *heap_tracking_reason(void) { return "the guest heap is driver memory (dma-buf), which the OS can't track"; }
