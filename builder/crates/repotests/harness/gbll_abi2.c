
#include <stdint.h>
typedef void (*GuestFn2)(void *);
typedef struct {
    uint32_t abi; const char *id;
    const uint64_t *main_addrs, *sdk_addrs;
    const GuestFn2 *main_fns, *sdk_fns;
    const uint64_t *main_count, *sdk_count;
    const uint64_t *extra_addrs;
    const GuestFn2 *extra_fns;
    const uint64_t *extra_count;
} Tables2;
static const uint64_t a[1] = {0x7000000100ull};
static const GuestFn2 f[1] = {(GuestFn2)0};
static const uint64_t n = 1;
__attribute__((visibility("default"))) const Tables2 *skywardgame_tables(void) {
    static const Tables2 t = {2, "harness-id-D824D4B1BBD45D03", a, a, f, f, &n, &n, a, f, &n};
    return &t;
}
