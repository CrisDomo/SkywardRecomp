/* Exclusives oracle harness for tests/excl_oracle.rs (formerly embedded in a Python driver): each scenario
   runs on identical Cpu state through the runtime/cpu.h EXCL macros (oracle) and through the lifted guest functions
   f_<sdk 0x7040000000 + offset> (candidate, via runtime/excl_ffi.c), then compares x0/x2, the monitor and the buffer. */

#include <stdio.h>
#include <string.h>
#include "cpu.h"
/* candidate side: the LLVM-emitted guest functions */
void f_7040000100(Cpu *);
void f_7040000110(Cpu *);
void f_7040000120(Cpu *);
void f_7040000130(Cpu *);
void f_7040000140(Cpu *);
void f_7040000150(Cpu *);
void f_7040000160(Cpu *);
void f_7040000170(Cpu *);
void f_7040000180(Cpu *);
void f_7040000190(Cpu *);
void f_70400001a0(Cpu *);
void f_70400001b0(Cpu *);
void f_70400001c0(Cpu *);
void f_70400001d0(Cpu *);

/* emitted units carry the entry-profiler hook (off here) */
volatile int g_fnprof;
void fnprof_hit(uint64_t addr, uint64_t lr, uint64_t x0) { (void)addr; (void)lr; (void)x0; }

static uint8_t buf[64];
/* DC ZVA playground: a 64B-aligned region inside a larger buffer so
   the aligned-down block (and the bytes around it) are checkable. */
static uint8_t bigbuf[256] __attribute__((aligned(64)));
static int fails = 0;

static void reset_mem64(uint64_t v) {
    memset(buf, 0, sizeof buf);
    memcpy(buf, &v, 8);
}
static void reset_membytes(void) {
    for (int i = 0; i < 64; i++) buf[i] = (uint8_t)(0xA0 + i);
}
static void setup(Cpu *c) {
    memset(c, 0, sizeof *c);
    c->x[1] = (uint64_t)(uintptr_t)buf;
}

typedef struct { uint64_t x0, x2, ea, ev, mem[2]; } Snap;
static void snap(const Cpu *c, Snap *s) {
    s->x0 = c->x[0]; s->x2 = c->x[2];
    s->ea = c->excl_addr; s->ev = c->excl_val;
    memcpy(s->mem, buf, 16);
}
static void expect(const char *what, const Snap *o, const Snap *c) {
    if (memcmp(o, c, sizeof(Snap)) == 0) { printf("PASS %s\n", what); return; }
    fails++;
    printf("FAIL %s\n  oracle x0=%llx x2=%llx excl=%llx/%llx mem=%016llx%016llx\n"
           "  cand   x0=%llx x2=%llx excl=%llx/%llx mem=%016llx%016llx\n", what,
           (unsigned long long)o->x0, (unsigned long long)o->x2,
           (unsigned long long)o->ea, (unsigned long long)o->ev,
           (unsigned long long)o->mem[1], (unsigned long long)o->mem[0],
           (unsigned long long)c->x0, (unsigned long long)c->x2,
           (unsigned long long)c->ea, (unsigned long long)c->ev,
           (unsigned long long)c->mem[1], (unsigned long long)c->mem[0]);
}
/* run one scenario on a fresh Cpu both ways; do_* dispatch oracle vs guest */
static uint64_t do_ldx(Cpu *c, int cand, int sz, uint64_t a) {
    if (!cand) {
        uint64_t v = sz == 64 ? ldx64(c, a) : sz == 32 ? ldx32(c, a) :
                     sz == 16 ? ldx16(c, a) : ldx8(c, a);
        c->x[0] = v; return v;
    }
    c->x[1] = a;
    switch (sz) {
    case 64: f_7040000100(c); break;
    case 32: f_7040000120(c); break;
    case 16: f_7040000140(c); break;
    default: f_7040000160(c); break;
    }
    return c->x[0];
}
static uint32_t do_stx(Cpu *c, int cand, int sz, uint64_t a, uint64_t v) {
    if (!cand) {
        /* mirror the guest register file: Rt (x0) holds v, Rn (x1) holds a */
        c->x[1] = a; c->x[0] = v;
        uint32_t st = sz == 64 ? stx64(c, a, v) : sz == 32 ? stx32(c, a, v) :
                      sz == 16 ? stx16(c, a, v) : stx8(c, a, v);
        c->x[2] = st; return st;
    }
    c->x[1] = a; c->x[0] = v; c->x[2] = ~0ull;
    switch (sz) {
    case 64: f_7040000110(c); break;
    case 32: f_7040000130(c); break;
    case 16: f_7040000150(c); break;
    default: f_7040000170(c); break;
    }
    return (uint32_t)c->x[2];
}
static uint64_t do_lda(Cpu *c, int cand, int sz, uint64_t a) {
    if (!cand) {
        uint64_t v = sz == 64 ? lda64(a) : lda8(a);
        c->x[0] = v; return v;
    }
    c->x[1] = a;
    if (sz == 64) f_7040000180(c); else f_70400001a0(c);
    return c->x[0];
}
static void do_stl(Cpu *c, int cand, int sz, uint64_t a, uint64_t v) {
    if (!cand) {
        c->x[1] = a; c->x[0] = v; /* guest register file, as above */
        if (sz == 64) stl64(a, v); else stl8(a, v);
        return;
    }
    c->x[1] = a; c->x[0] = v;
    if (sz == 64) f_7040000190(c); else f_70400001b0(c);
}
/* Task 9: clrex then stx -- the guest sequence function clears the
   monitor (c->excl_addr = ~0) before its stxr, so the stx fails. */
static uint32_t do_clrex_stx(Cpu *c, int cand, uint64_t a, uint64_t v) {
    if (!cand) {
        c->x[1] = a; c->x[0] = v;
        c->excl_addr = ~0ull;                 /* clrex (lifter op) */
        uint32_t st = stx64(c, a, v);
        c->x[2] = st; return st;
    }
    c->x[1] = a; c->x[0] = v; c->x[2] = ~0ull;
    f_70400001c0(c);
    return (uint32_t)c->x[2];
}
/* Task 9: dc zva,x1 -- oracle zeroes 64 B at (a & ~63) (memset op). */
static void do_dc_zva(Cpu *c, int cand, uint64_t a) {
    if (!cand) {
        c->x[1] = a;
        memset((void *)(uintptr_t)(a & ~63ull), 0, 64);
        return;
    }
    c->x[1] = a;
    f_70400001d0(c);
}

#define RUN1(what, setup_mem, body) do { \
    Snap so, sc; Cpu c; \
    setup_mem; setup(&c); body(0, &c); snap(&c, &so); \
    setup_mem; setup(&c); body(1, &c); snap(&c, &sc); \
    expect(what, &so, &sc); } while (0)

static void scn_ldx(int cand, Cpu *c) { do_ldx(c, cand, 64, (uint64_t)(uintptr_t)buf); }
static void scn_stx_ok_fail_twice(int cand, Cpu *c) {
    uint64_t a = (uint64_t)(uintptr_t)buf;
    do_ldx(c, cand, 64, a);
    do_stx(c, cand, 64, a, 0xBBCCDDEEFF001122ull);   /* succeeds, clears monitor */
    do_stx(c, cand, 64, a, 0x1122334455667788ull);   /* monitor gone: fails */
}
static void scn_stx_wrong_addr(int cand, Cpu *c) {
    do_ldx(c, cand, 64, (uint64_t)(uintptr_t)buf);
    do_stx(c, cand, 64, (uint64_t)(uintptr_t)(buf + 8), 0xDEADull);
}
static void scn_lda_no_monitor(int cand, Cpu *c) {
    c->excl_addr = 0xDEADBEEFull; c->excl_val = 0x1234ull;
    do_lda(c, cand, 64, (uint64_t)(uintptr_t)buf);
    do_lda(c, cand, 8, (uint64_t)(uintptr_t)buf);
}
static void scn_stl_unconditional(int cand, Cpu *c) {
    c->excl_addr = (uint64_t)(uintptr_t)(buf + 16); c->excl_val = 0x9999ull; /* wrong monitor */
    do_stl(c, cand, 64, (uint64_t)(uintptr_t)buf, 0xFEEDFACE99887766ull);
    do_stl(c, cand, 8, (uint64_t)(uintptr_t)(buf + 3), 0x5Aull);
}
static void scn_ldx8_stx8(int cand, Cpu *c) {
    uint64_t a = (uint64_t)(uintptr_t)buf;
    do_ldx(c, cand, 8, a);
    do_stx(c, cand, 8, a, 0x77ull);
}
static void scn_ldx16_stx16(int cand, Cpu *c) {
    uint64_t a = (uint64_t)(uintptr_t)buf;
    do_ldx(c, cand, 16, a);
    do_stx(c, cand, 16, a, 0xBEEFull);
}
static void scn_ldx32_stx32(int cand, Cpu *c) {
    uint64_t a = (uint64_t)(uintptr_t)buf;
    do_ldx(c, cand, 32, a);
    do_stx(c, cand, 32, a, 0xCAFEBABEull);
}
static void scn_clrex_stx(int cand, Cpu *c) {
    uint64_t a = (uint64_t)(uintptr_t)buf;
    do_ldx(c, cand, 64, a);                                   /* sets monitor */
    do_clrex_stx(c, cand, a, 0xDEADBEEFCAFEBABEull);          /* clrex + stx: fails */
}

int main(void) {
    RUN1("monitor set by ldx64", reset_mem64(0x1122334455667788ull), scn_ldx);
    RUN1("stx success clears monitor, second stx fails",
         reset_mem64(0xAAAAAAAAAAAAAAAAull), scn_stx_ok_fail_twice);
    RUN1("stx wrong address fails, monitor unchanged",
         reset_mem64(0x1111111122222222ull), scn_stx_wrong_addr);
    RUN1("lda does not set monitor", reset_mem64(0x0123456789ABCDEFull), scn_lda_no_monitor);
    RUN1("stl stores unconditionally", reset_membytes(), scn_stl_unconditional);
    RUN1("ldx8/stx8", reset_membytes(), scn_ldx8_stx8);
    RUN1("ldx16/stx16", reset_membytes(), scn_ldx16_stx16);
    RUN1("ldx32/stx32", reset_membytes(), scn_ldx32_stx32);
    RUN1("clrex then stx fails", reset_mem64(0xABCDEFF012345678ull), scn_clrex_stx);

    /* dc zva: x1 misaligned inside a 64B-aligned block; the whole
       aligned 64 B block zeroes, bytes outside it are untouched. */
    {
        static uint8_t oracle[256];
        uint8_t *base = bigbuf + 64; /* 64B-aligned block start */
        for (int cand = 0; cand <= 1; cand++) {
            Cpu c;
            for (int i = 0; i < 256; i++) bigbuf[i] = (uint8_t)(0xA0 + i);
            setup(&c);
            do_dc_zva(&c, cand, (uint64_t)(uintptr_t)(base + 13));
            if (!cand) memcpy(oracle, bigbuf, sizeof oracle);
            else {
                int ok = memcmp(oracle, bigbuf, sizeof oracle) == 0;
                for (int i = 0; i < 64 && ok; i++) ok = bigbuf[64 + i] == 0;
                for (int i = 0; i < 64 && ok; i++) ok = bigbuf[i] == (uint8_t)(0xA0 + i);
                for (int i = 128; i < 192 && ok; i++) ok = bigbuf[i] == (uint8_t)(0xA0 + i);
                if (ok) printf("PASS dc zva zeroes 64B aligned down\n");
                else { printf("FAIL dc zva zeroes 64B aligned down\n"); fails++; }
            }
        }
    }

    /* contention: two Cpus, one address (shared buffer). */
    Snap soA, soB, scA, scB;
    for (int cand = 0; cand <= 1; cand++) {
        Cpu A, B;
        reset_mem64(0xC0FFEE00C0FFEEull);
        setup(&A); setup(&B);
        uint64_t a = (uint64_t)(uintptr_t)buf;
        do_ldx(&A, cand, 64, a);
        uint32_t stb = do_stx(&B, cand, 64, a, 0x0B0B0B0B0B0B0B0Bull); /* B never ldx: fails */
        (void)stb;
        uint32_t sta = do_stx(&A, cand, 64, a, 0xA0A0A0A0A0A0A0A0ull); /* A succeeds */
        (void)sta;
        Snap *sa = cand ? &scA : &soA, *sb = cand ? &scB : &soB;
        snap(&A, sa); snap(&B, sb);
        if (!cand) {
            if (stb != 1 || sta != 0) { printf("FAIL contention oracle statuses stb=%u sta=%u\n", stb, sta); fails++; }
        } else {
            if (stb != 1 || sta != 0) { printf("FAIL contention candidate statuses stb=%u sta=%u\n", stb, sta); fails++; }
        }
    }
    expect("contention A", &soA, &scA);
    expect("contention B", &soB, &scB);

    if (fails) { printf("%d exclusives scenario(s) FAILED\n", fails); return 1; }
    printf("all exclusives scenarios PASS (oracle macros vs excl_ffi guest fns)\n");
    return 0;
}
