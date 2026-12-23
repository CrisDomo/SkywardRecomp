// NSO loading, relocation, and symbol resolution.
#include <stdlib.h>
#include <string.h>

#include "rt.h"
#include "gamelib.h"

#include "codemods.h"  // codemods_nso_total (the subsdk pre-load gate below)

Module g_modules[6];
int g_nmodules;

enum { DT_NULL = 0, DT_PLTRELSZ = 2, DT_HASH = 4, DT_STRTAB = 5, DT_SYMTAB = 6, DT_RELA = 7, DT_RELASZ = 8,
       DT_JMPREL = 23, DT_INIT_ARRAY = 25, DT_FINI_ARRAY = 26, DT_INIT_ARRAYSZ = 27, DT_FINI_ARRAYSZ = 28 };
enum { R_ABS64 = 257, R_GLOB_DAT = 1025, R_JUMP_SLOT = 1026, R_RELATIVE = 1027 };

typedef struct { uint32_t name; uint8_t info, other; uint16_t shndx; uint64_t value, size; } Elf64Sym;
typedef struct { uint64_t off, info; int64_t addend; } Elf64Rela;

size_t rt_lz4_decompress(const uint8_t *src, size_t srclen, uint8_t *dst, size_t dstlen) {  // (LZ4 block; also shader_prep.c)
    const uint8_t *s = src, *se = src + srclen;
    uint8_t *d = dst, *de = dst + dstlen;
    while (s < se) {
        uint8_t tok = *s++;
        size_t lit = tok >> 4;
        if (lit == 15) { uint8_t b; do { b = *s++; lit += b; } while (b == 255); }
        if (d + lit > de || s + lit > se) break;
        memcpy(d, s, lit);
        d += lit; s += lit;
        if (s >= se) break;
        size_t off = s[0] | (s[1] << 8);
        s += 2;
        size_t ml = tok & 15;
        if (ml == 15) { uint8_t b; do { b = *s++; ml += b; } while (b == 255); }
        ml += 4;
        uint8_t *m = d - off;
        if (m < dst || d + ml > de) break;
        while (ml--) *d++ = *m++;
    }
    return d - dst;
}

static uint8_t *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    *len = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *p = malloc(*len);
    fread(p, 1, *len, f);
    fclose(f);
    return p;
}

static void load_nso(Module *m, const char *path, uint64_t base) {
    size_t len;
    uint8_t *raw = read_file(path, &len);
    if (!raw || memcmp(raw, "NSO0", 4)) FATAL("cannot load %s\n", path);
    uint32_t flags = *(uint32_t *)(raw + 0xC);
    uint32_t seg[3][3];  // file_off, mem_off, size
    for (int i = 0; i < 3; i++) memcpy(seg[i], raw + 0x10 + i * 0x10, 12);
    uint32_t bss = *(uint32_t *)(raw + 0x3C);
    uint64_t size = (seg[2][1] + seg[2][2] + bss + 0x3FFF) & ~0x3FFFull;
    plat_commit(base, size);  // inside the guest window: zero-filled, read/write
    for (int i = 0; i < 3; i++) {
        uint32_t csize = *(uint32_t *)(raw + 0x60 + i * 4);
        uint8_t *dst = (uint8_t *)base + seg[i][1];
        if (flags & (1 << i)) {
            size_t got = rt_lz4_decompress(raw + seg[i][0], csize, dst, seg[i][2]);
            if (got != seg[i][2]) FATAL("lz4 %s seg %d: %zu != %u\n", path, i, got, seg[i][2]);
        } else {
            memcpy(dst, raw + seg[i][0], seg[i][2]);
        }
    }
    free(raw);
    m->base = base;
    m->size = size;
    m->total = (seg[2][1] + seg[2][2] + bss + 0xFFF) & ~0xFFFull;  // (4 KiB-rounded, the console loader's back-to-back layout)
    m->text_off = seg[0][1]; m->text_size = seg[0][2];
    m->ro_off = seg[1][1];   m->ro_size = seg[1][2];
    m->data_off = seg[2][1]; m->data_size = seg[2][2] + bss;

    uint32_t mod0 = *(uint32_t *)(base + 4);
    uint64_t mod = base + mod0;
    m->dynamic = mod + *(int32_t *)(mod + 4);
    for (uint64_t *d = (uint64_t *)m->dynamic; d[0] != DT_NULL; d += 2) {
        switch (d[0]) {
        case DT_SYMTAB: m->symtab = base + d[1]; break;
        case DT_STRTAB: m->strtab = base + d[1]; break;
        case DT_HASH: m->nsyms = *(uint32_t *)(base + d[1] + 4); break;
        case 12: m->init = base + d[1]; break;  // DT_INIT
        case 13: m->fini = base + d[1]; break;  // DT_FINI
        case DT_INIT_ARRAY: m->init_array = base + d[1]; break;
        case DT_INIT_ARRAYSZ: m->init_array_sz = d[1]; break;
        case DT_FINI_ARRAY: m->fini_array = base + d[1]; break;
        case DT_FINI_ARRAYSZ: m->fini_array_sz = d[1]; break;
        }
    }
    LOG("loaded %-5s at %llx size %llx syms %llu\n", m->name, base, size, m->nsyms);
}

// Do two modules' console-loader footprints (4 KiB-rounded totals) collide? The commit size is rounded to
// 16 KiB, so on the back-to-back layout (main's total ends exactly at SUBSDK0_BASE) a size-based check would
// fatal on the overhanging page — totals are the basis (runtime/codemods.h codemods_nso_total).
static bool modules_overlap(const Module *a, const Module *b) {
    return a->base < b->base + b->total && b->base < a->base + a->total;
}

// Whether the game's own subsdk0/subsdk1 at `path` may be loaded at `base` — checked BEFORE load_nso
// commits any memory. These two modules are optional (an extract may lack them, and the HLE fallback
// carries their functions when they are skipped), so a corrupt/truncated file or a total that reaches
// an already-loaded module (a build whose 4 KiB totals exceed the fixed offsets) warns and skips
// instead of reaching load_nso's FATALs and bricking startup. The header check is codemods_nso_total
// (NSO0 magic plus the 4 KiB-rounded total); the segment extents must also fit the file (a compressed
// segment occupies its 0x60 compressed size in the file, an uncompressed one its memory size — the
// same extents load_nso copies), so a header-only/truncated file is caught here, not inside load_nso.
// The extra-module placement after this loop keeps its FATAL: a mod's main reaching its module is
// contractual, not optional.
static bool subsdk_loadable(const char *path, const char *name, uint64_t base) {
    uint64_t total;
    if (!codemods_nso_total(path, &total) || !total) {
        LOG("[loader] warning: skipping %s at %s: corrupt or truncated NSO (no usable header); its functions fall back to HLE\n", name, path);
        return false;
    }
    FILE *f = fopen(path, "rb");
    if (!f) return false;  // (gone since the probe: absence is a valid state, as if never there)
    unsigned char hdr[0x6C];
    bool header_ok = fread(hdr, 1, sizeof hdr, f) == sizeof hdr;
    fseek(f, 0, SEEK_END);
    long len = ftell(f);
    fclose(f);
    uint32_t flags = 0;
    if (header_ok) memcpy(&flags, hdr + 0xC, 4);
    for (int i = 0; header_ok && i < 3; i++) {
        uint32_t file_off, mem_size, comp_size;
        memcpy(&file_off, hdr + 0x10 + i * 0x10, 4);
        memcpy(&mem_size, hdr + 0x10 + i * 0x10 + 8, 4);
        memcpy(&comp_size, hdr + 0x60 + i * 4, 4);
        uint64_t need = flags & (1u << i) ? comp_size : mem_size;
        if (len < 0 || (uint64_t)file_off > (uint64_t)len || need > (uint64_t)len - file_off) header_ok = false;
    }
    if (!header_ok) {
        LOG("[loader] warning: skipping %s at %s: corrupt or truncated NSO (segment outside the file); its functions fall back to HLE\n", name, path);
        return false;
    }
    Module cand = {.name = name, .base = base, .total = total};
    for (int j = 0; j < g_nmodules; j++)
        if (modules_overlap(&cand, &g_modules[j])) {
            LOG("[loader] warning: skipping %s at %llx..%llx: overlaps %s (%llx..%llx); its functions fall back to HLE\n", name,
                (unsigned long long)cand.base, (unsigned long long)(cand.base + cand.total), g_modules[j].name,
                (unsigned long long)g_modules[j].base, (unsigned long long)(g_modules[j].base + g_modules[j].total));
            return false;
        }
    return true;
}

static Elf64Sym *sym(Module *m, uint64_t i) { return (Elf64Sym *)m->symtab + i; }
static const char *symname(Module *m, Elf64Sym *s) { return (const char *)(m->strtab + s->name); }

uint64_t loader_find_symbol(const char *name) {
    for (int mi = 0; mi < g_nmodules; mi++) {
        Module *m = &g_modules[mi];
        for (uint64_t i = 1; i < m->nsyms; i++) {
            Elf64Sym *s = sym(m, i);
            if (s->shndx && !strcmp(symname(m, s), name)) return m->base + s->value;
        }
    }
    return 0;
}

const char *loader_symbol_at(uint64_t addr, uint64_t *offset) {
    const char *best = NULL;
    uint64_t best_addr = 0;
    for (int mi = 0; mi < g_nmodules; mi++) {
        Module *m = &g_modules[mi];
        if (addr < m->base || addr >= m->base + m->size) continue;
        for (uint64_t i = 1; i < m->nsyms; i++) {
            Elf64Sym *s = sym(m, i);
            uint64_t a = m->base + s->value;
            if (s->shndx && (s->info & 0xF) == 2 && a <= addr && a > best_addr) {
                best = symname(m, s);
                best_addr = a;
            }
        }
    }
    if (offset) *offset = addr - best_addr;
    return best;
}

static uint64_t resolve(Module *m, uint32_t symidx) {
    Elf64Sym *s = sym(m, symidx);
    const char *name = symname(m, s);
    if (s->shndx) return m->base + s->value;
    HostFn impl = hle_lookup_impl(name);
    if (impl && !strncmp(name, "glslc", 5)) {  // the game's shader compiler: its own, when its code is there (runtime/hle/glslc.c)
        const GameLibTables *t = gamelib_tables();
        uint64_t guest = t && t->subsdk0_count && *t->subsdk0_count ? loader_find_symbol(name) : 0;
        if (guest) return guest;
    }
    if (impl) return hle_register(name, impl);  // host implementation wins over the guest SDK's
    uint64_t a = loader_find_symbol(name);
    if (a) return a;
    if ((s->info >> 4) == 2) return 0;  // weak undefined
    return hle_register(name, NULL);
}

static void relocate(Module *m) {
    uint64_t rela = 0, relasz = 0, jmprel = 0, pltsz = 0;
    for (uint64_t *d = (uint64_t *)m->dynamic; d[0] != DT_NULL; d += 2) {
        if (d[0] == DT_RELA) rela = m->base + d[1];
        if (d[0] == DT_RELASZ) relasz = d[1];
        if (d[0] == DT_JMPREL) jmprel = m->base + d[1];
        if (d[0] == DT_PLTRELSZ) pltsz = d[1];
    }
    int unresolved = 0;
    for (int pass = 0; pass < 2; pass++) {
        Elf64Rela *r = (Elf64Rela *)(pass ? jmprel : rela);
        uint64_t n = (pass ? pltsz : relasz) / sizeof(Elf64Rela);
        for (uint64_t i = 0; i < n; i++) {
            uint64_t *where = (uint64_t *)(m->base + r[i].off);
            uint32_t type = (uint32_t)r[i].info, si = r[i].info >> 32;
            switch (type) {
            case R_RELATIVE: *where = m->base + r[i].addend; break;
            case R_ABS64:
            case R_GLOB_DAT:
            case R_JUMP_SLOT: {
                uint64_t s = resolve(m, si);
                *where = s ? s + r[i].addend : 0;
                if (s >= HLE_BASE && s < HLE_BASE + HLE_SIZE) unresolved++;
                break;
            }
            default: FATAL("%s: reloc type %u\n", m->name, type);
            }
        }
    }
    LOG("relocated %-5s (%d imports bound to host stubs)\n", m->name, unresolved);
}

void loader_load(const char *exefs, const char *main_nso, const char *sdk_nso, const char *extra_name, const char *extra_nso,
                 uint64_t extra_base) {
    char path[1024];
    static const struct { const char *name; uint64_t base; } mods[] = {{"main", MAIN_BASE}, {"sdk", SDK_BASE}};
    for (unsigned i = 0; i < 2; i++) {
        Module *m = &g_modules[g_nmodules++];
        m->name = mods[i].name;
        snprintf(path, sizeof path, "%s/%s", exefs, m->name);
        if (main_nso && i == 0) snprintf(path, sizeof path, "%s", main_nso);  // (SKY-92: the mod's main, not the game's)
        if (sdk_nso && i == 1) snprintf(path, sizeof path, "%s", sdk_nso);
        load_nso(m, path, mods[i].base);
    }
    // The game's own subsdk0/subsdk1 (rt.h bases, docs/rust-llvm-builder-phase2-subsdk-bases.md): loaded only
    // when the player's extract carries the file — some extracts lack subsdk1, and absence is a valid state
    // (the dispatch tables then stay empty). A present but corrupt/truncated file, or one whose total
    // overlaps an already loaded module, warns and skips (subsdk_loadable, checked before load_nso
    // commits anything; g_nmodules not advanced) so the HLE fallback carries the game instead of a
    // FATAL bricking startup. Only the extra module below keeps the fatal overlap.
    static const struct { const char *name; uint64_t base; } subs[] = {{"subsdk0", SUBSDK0_BASE}, {"subsdk1", SUBSDK1_BASE}};
    for (unsigned i = 0; i < 2; i++) {
        snprintf(path, sizeof path, "%s/%s", exefs, subs[i].name);
        FILE *probe = fopen(path, "rb");
        if (!probe) continue;
        fclose(probe);
        if (!subsdk_loadable(path, subs[i].name, subs[i].base)) continue;
        Module *m = &g_modules[g_nmodules++];
        m->name = subs[i].name;
        load_nso(m, path, subs[i].base);
    }
    if (extra_name && extra_nso) {  // a code mod's own module (SKY-90): where the patched main reaches it, never over main or sdk
        Module *m = &g_modules[g_nmodules++];
        m->name = strdup(extra_name);
        load_nso(m, extra_nso, extra_base);
        for (int i = 0; i < g_nmodules - 1; i++)
            if (modules_overlap(m, &g_modules[i]))
                FATAL("%s at %llx..%llx overlaps %s (%llx..%llx): the mod's module can't be placed\n", m->name,
                      (unsigned long long)m->base, (unsigned long long)(m->base + m->total), g_modules[i].name,
                      (unsigned long long)g_modules[i].base, (unsigned long long)(g_modules[i].base + g_modules[i].total));
    }
    for (int i = 0; i < g_nmodules; i++) relocate(&g_modules[i]);
}
