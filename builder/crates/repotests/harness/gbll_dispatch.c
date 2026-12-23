
#include "gamelib.h"
#include "rt.h"
#include <stddef.h>
// --- stubs for the host symbols dispatch.c references off the tested path
uint64_t loader_find_symbol(const char *n) { (void)n; return 0; }
const char *loader_symbol_at(uint64_t a, uint64_t *o) { (void)a; if (o) *o = 0; return NULL; }
Cpu *kernel_current_cpu(void) { return NULL; }
int kernel_data_regions(uint64_t *a, uint64_t *b, int n) { (void)a; (void)b; (void)n; return 0; }
void kernel_dump_threads(const char *p) { (void)p; }
void rt_fatal_timeout_arm(int s) { (void)s; }
void rt_unwind_point(void) {}
void rt_fatal_msg(const char *fmt, ...) { (void)fmt; }
void rt_crash_fault(const char *w, uint64_t fa, uint64_t pc) { (void)w; (void)fa; (void)pc; }
void rt_crash_explain(char *out, size_t n, const char *log_path) { (void)out; (void)n; (void)log_path; }
void crash_detect_crash(const char *w, uint64_t fa, uint64_t pc, uint64_t lr) { (void)w; (void)fa; (void)pc; (void)lr; }
void crash_detect_at(const char *w) { (void)w; }
void rt_crash_regs(const uint64_t *x) { (void)x; }
const char *rt_crash_line(void) { return ""; }
uint64_t renderer_present_count(void) { return 0; }
void plat_commit(uint64_t a, uint64_t s) { (void)a; (void)s; }
int plat_protect(uint64_t a, uint64_t s, int p) { (void)a; (void)s; (void)p; return 0; }
const char *plat_symbol(uint64_t pc, uint64_t *off) { (void)pc; if (off) *off = 0; return NULL; }
bool plat_module_name(uint64_t pc, char *out, size_t n) { (void)pc; (void)out; (void)n; return false; }
void plat_print_backtrace(void) {}
void plat_fatal_notice(void) {}
void plat_crash_handler_install(void) {}
// (ELF: the exe's linker defines the hle_impls section bounds; empty table here)
typedef struct { const char *name; void *fn; } HleImplStub;
__attribute__((used)) const HleImplStub hle_impls_empty[1] = {{0, 0}};
__asm__(".globl __start_hle_impls\n\t.set __start_hle_impls, hle_impls_empty\n");
__asm__(".globl __stop_hle_impls\n\t.set __stop_hle_impls, hle_impls_empty\n");
// --- synthetic tables: one function per module, sentinels compared by identity
static void fn_main(Cpu *c) { (void)c; }
static void fn_sdk(Cpu *c) { (void)c; }
static void fn_sub0(Cpu *c) { (void)c; }
static const uint64_t t_main_addrs[] = {0x7000000100ull};
static const GuestFn t_main_fns[] = {fn_main};
static const uint64_t t_main_count = 1;
static const uint64_t t_sdk_addrs[] = {0x7040000100ull};
static const GuestFn t_sdk_fns[] = {fn_sdk};
static const uint64_t t_sdk_count = 1;
static const uint64_t t_extra_addrs[1];
static const GuestFn t_extra_fns[1];
static const uint64_t t_extra_count;
#if GAMELIB_ABI >= 3
static const uint64_t t_sub0_addrs[] = {0x702D033100ull};
static const GuestFn t_sub0_fns[] = {fn_sub0};
static const uint64_t t_sub0_count = 1;
static const uint64_t t_sub1_addrs[1];
static const GuestFn t_sub1_fns[1];
static const uint64_t t_sub1_count;
static const GameLibTables harness_tables = {
    GAMELIB_ABI, "harness", t_main_addrs, t_sdk_addrs, t_main_fns, t_sdk_fns,
    &t_main_count, &t_sdk_count, t_extra_addrs, t_extra_fns, &t_extra_count,
    t_sub0_addrs, t_sub1_addrs, t_sub0_fns, t_sub1_fns, &t_sub0_count, &t_sub1_count};
#else
static const GameLibTables harness_tables = {
    GAMELIB_ABI, "harness", t_main_addrs, t_sdk_addrs, t_main_fns, t_sdk_fns,
    &t_main_count, &t_sdk_count, t_extra_addrs, t_extra_fns, &t_extra_count};
#endif
const GameLibTables *gamelib_tables(void) { return &harness_tables; }
void *test_fn_main(void) { return (void *)fn_main; }
void *test_fn_sdk(void) { return (void *)fn_sdk; }
void *test_fn_sub0(void) { return (void *)fn_sub0; }
