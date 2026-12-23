// Game-free check of the install-time character model repair (runtime/mods/linkle_repair.c).
// Without arguments it runs malformed-input fixtures and a made-up head model with the two layouts the game never
// draws (no COLOR0: Linkle's hair; 1-byte matrix prefix: Pipit's cap). With <in.LZ> <out.LZ> it repairs a real
// packed archive (local verification only: the byte-compare against `skytools linkle-v2-fix
// fix` + `fix-neck` on the same archive is what proves the port), and asserts a second pass
// over the result is a no-op.
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "../runtime/mods/linkle_repair.h"

static unsigned char *read_all(const char *path, size_t *n_out) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END)) { fclose(f); return NULL; }
    long sz = ftell(f);
    if (sz <= 0 || fseek(f, 0, SEEK_SET)) { fclose(f); return NULL; }
    unsigned char *buf = (unsigned char *)malloc((size_t)sz);
    if (!buf) { fclose(f); return NULL; }
    if (fread(buf, 1, (size_t)sz, f) != (size_t)sz) { free(buf); fclose(f); return NULL; }
    fclose(f);
    *n_out = (size_t)sz;
    return buf;
}

static void fixtures(void) {
    unsigned char *out = NULL;
    size_t out_n = 0;
    // not LZ11 at all
    assert(mods_linkle_repair_packed((const unsigned char *)"junk", 4, &out, &out_n) == -1);
    assert(!out);
    // empty input
    assert(mods_linkle_repair_packed((const unsigned char *)"", 0, &out, &out_n) == -1);
    // LZ11 literal stream whose payload is not a U8 archive
    {
        unsigned char packed[64];
        size_t p = 0;
        const char *payload = "hello linkle repair";
        size_t plen = strlen(payload);
        packed[p++] = 0x11;
        packed[p++] = (unsigned char)plen;
        packed[p++] = 0;
        packed[p++] = 0;
        for (size_t i = 0; i < plen; i += 8) {
            size_t chunk = plen - i < 8 ? plen - i : 8;
            packed[p++] = 0;
            memcpy(packed + p, payload + i, chunk);
            p += chunk;
        }
        assert(mods_linkle_repair_packed(packed, p, &out, &out_n) == -1);
        assert(!out);
    }
    mods_linkle_repair_free(NULL);
    // missing file is a clean no-op, not an error
    assert(mods_linkle_repair_file("/tmp/linkle_repair_no_such_file_9z7x.arc.LZ") == 0);
}

// ---- a made-up archive: oarc/Alink.arc > g3d/model.brres > MDL0 "pl_head" with one triangle

static unsigned char g_buf[4096];
static void w16(size_t p, unsigned v) { g_buf[p] = (unsigned char)(v >> 8), g_buf[p + 1] = (unsigned char)v; }
static void w32(size_t p, unsigned v) { w16(p, v >> 16), w16(p + 2, v & 0xffff); }
static unsigned r32(const unsigned char *b, size_t p) {
    return (unsigned)b[p] << 24 | (unsigned)b[p + 1] << 16 | (unsigned)b[p + 2] << 8 | b[p + 3];
}
// A one-entry resource group at g: `name` is stored at name_at, its data is at data_at.
static void group1(size_t g, size_t name_at, const char *name, size_t data_at) {
    w32(g, 0x28), w32(g + 4, 1), w16(g + 8, 0xffff);
    w32(g + 0x18 + 8, (unsigned)(name_at - g)), w32(g + 0x18 + 12, (unsigned)(data_at - g));
    strcpy((char *)g_buf + name_at, name);
}
enum { MODEL = 0x80, OBJ = 0x200, DEFS = 0x280, PRIMS = 0x300, BRRES_N = 0x340 };
static void make_brres(unsigned cplo, unsigned specs, unsigned flags, const unsigned char *prim, size_t prim_n) {
    memset(g_buf, 0, sizeof g_buf);
    memcpy(g_buf, "bres\xfe\xff", 6);
    w32(8, BRRES_N), w16(12, 0x10);
    group1(0x18, 0x60, "3DModels(NW4R)", 0x140);
    group1(0x140, 0x70, "pl_head", MODEL);
    memcpy(g_buf + MODEL, "MDL0", 4), w32(MODEL + 4, BRRES_N - MODEL);
    w32(MODEL + 0x10 + 4 * 4, 0x170 - MODEL), w32(MODEL + 0x10 + 10 * 4, 0x1a0 - MODEL);
    group1(0x170, 0x78, "c", 0x1d0), group1(0x1a0, 0x7a, "o", OBJ);
    // colours: RGBA8, { black, white } at +0x20
    w32(0x1d0 + 8, 0x20), w32(0x1d0 + 0x18, 5), g_buf[0x1d0 + 0x1c] = 4, w16(0x1d0 + 0x1e, 2), w32(0x1d0 + 0x24, 0xffffffff);
    w32(OBJ + 0x0c, cplo), w32(OBJ + 0x10, 2), w32(OBJ + 0x14, specs);
    w32(OBJ + 0x1c, 0x40), w32(OBJ + 0x20, DEFS - (OBJ + 0x18));
    w32(OBJ + 0x24, 0x40), w32(OBJ + 0x28, 0x40), w32(OBJ + 0x2c, PRIMS - (OBJ + 0x24));
    w32(OBJ + 0x30, flags), w32(OBJ + 0x40, 3), w16(OBJ + 0x4c, specs & 1 ? 0 : 0xffff);
    w32(DEFS + 0x0c, cplo), w32(DEFS + 0x12, 2), w32(DEFS + 0x1b, specs);
    memcpy(g_buf + PRIMS, prim, prim_n);
}
// Wrap `n` bytes as the U8 archive `dir/file` into dst; returns its size.
static size_t u8_wrap(unsigned char *dst, const char *dir, const char *file, const unsigned char *data, size_t n) {
    unsigned char h[0x80] = {0x55, 0xaa, 0x38, 0x2d};
    size_t dl = strlen(dir) + 1, fl = strlen(file) + 1, hdr = 36 + 1 + dl + fl;
    assert(0x20 + hdr <= sizeof h);
    unsigned v[][2] = {{4, 0x20}, {8, (unsigned)hdr}, {12, 0x80}, {0x20, 1u << 24}, {0x28, 3},
                       {0x2c, 1u << 24 | 1}, {0x34, 3}, {0x38, (unsigned)(1 + dl)}, {0x3c, 0x80}, {0x40, (unsigned)n}};
    for (size_t i = 0; i < sizeof v / sizeof *v; i++)
        for (int k = 0; k < 4; k++) h[v[i][0] + k] = (unsigned char)(v[i][1] >> (24 - 8 * k));
    memcpy(h + 0x45, dir, dl), memcpy(h + 0x45 + dl, file, fl);
    memcpy(dst, h, sizeof h), memcpy(dst + sizeof h, data, n);
    return sizeof h + n;
}
static size_t lz_literal(unsigned char *dst, const unsigned char *d, size_t n) {
    size_t p = 0;
    dst[p++] = 0x11, dst[p++] = (unsigned char)n, dst[p++] = (unsigned char)(n >> 8), dst[p++] = 0;
    for (size_t i = 0; i < n; i++) {
        if (i % 8 == 0) dst[p++] = 0;
        dst[p++] = d[i];
    }
    return p;
}
// The model in g_buf as a packed ObjectPack.arc.LZ; returns its size.
static int g_plain;  // 1: not packed, as an ObjectPack.arc
static size_t pack_model(unsigned char *packed) {
    static unsigned char inner[8192], outer[8192];
    size_t n = u8_wrap(inner, "g3d", "model.brres", g_buf, BRRES_N);
    n = u8_wrap(outer, "oarc", "Alink.arc", inner, n);
    if (g_plain) return memcpy(packed, outer, n), n;
    return lz_literal(packed, outer, n);
}
// Repairs the model in g_buf; the repaired BRRES comes back in out (its size returned, 0: nothing to repair).
static size_t repair_model(unsigned char *out) {
    static unsigned char inner[16384], packed[16384];
    size_t n = pack_model(packed);
    unsigned char *res = NULL, *res2 = NULL;
    size_t rn = 0, rn2 = 0;
    int rc = mods_linkle_repair_packed(packed, n, &res, &rn);
    if (rc == 0) return 0;
    assert(rc == 1);
    assert(mods_linkle_repair_packed(res, rn, &res2, &rn2) == 0 && !res2);  // a second pass changes nothing
    size_t raw = 0;  // (the encoder writes literals only)
    if (g_plain) memcpy(inner, res, raw = rn);
    for (size_t p = 4; !g_plain && p < rn;) {
        p++;
        for (int k = 0; k < 8 && p < rn; k++) inner[raw++] = res[p++];
    }
    mods_linkle_repair_free(res);
    size_t at = 0;
    while (memcmp(inner + at, "bres", 4)) at++, assert(at < raw);
    size_t bn = r32(inner, at + 8);
    assert(at + bn <= raw);
    memcpy(out, inner + at, bn);
    return bn;
}
static void expect_object(const unsigned char *b, size_t bn, unsigned cplo, unsigned specs, unsigned flags,
                          const unsigned char *prim, size_t prim_n) {
    assert(r32(b, OBJ + 0x0c) == cplo && r32(b, DEFS + 0x0c) == cplo);
    assert(r32(b, OBJ + 0x14) == specs && r32(b, DEFS + 0x1b) == specs && r32(b, OBJ + 0x30) == flags);
    assert(b[OBJ + 0x4c] == 0 && b[OBJ + 0x4d] == 0);  // COLOR0: the model's first array
    size_t at = OBJ + 0x24 + r32(b, OBJ + 0x2c), n = r32(b, OBJ + 0x28);
    assert(n == r32(b, OBJ + 0x24) && at + n <= bn && n >= prim_n && !memcmp(b + at, prim, prim_n));
    for (size_t i = prim_n; i < n; i++) assert(!b[at + i]);
}
static void undrawable_objects(void) {
    static unsigned char out[8192];
    // no COLOR0 (prefix PN+TEX1+TEX2, 8-bit pos / nrm / tex): white, index 1, goes in before the texture coordinate
    const unsigned char hair[] = {0x90, 0, 3, 0, 30, 30, 1, 2, 3, 0, 30, 30, 4, 5, 6, 0, 30, 30, 7, 8, 9};
    const unsigned char hair_ok[] = {0x90, 0, 3, 0, 30, 30, 1, 2, 1, 3, 0, 30, 30, 4, 5, 1, 6, 0, 30, 30, 7, 8, 1, 9};
    make_brres(0x140d, 0x14, 0x260d, hair, sizeof hair);
    size_t n = repair_model(out);
    assert(n);
    expect_object(out, n, 0x540d, 0x15, 0x2e0d, hair_ok, sizeof hair_ok);
    // a 1-byte prefix: the texture matrix indices and their loads (row 0x0c -> 0x84) are added
    const unsigned char cap[] = {0x20, 0, 1, 0xb0, 0x0c, 0x90, 0, 3, 3, 1, 2, 0, 3, 3, 4, 5, 1, 6, 3, 7, 8, 0, 9};
    const unsigned char cap_ok[] = {0x30, 0, 1, 0xb0, 0x84, 0x20, 0, 1, 0xb0, 0x0c, 0x90, 0, 3,
                                    3, 33, 33, 1, 2, 0, 3, 3, 33, 33, 4, 5, 1, 6, 3, 33, 33, 7, 8, 0, 9};
    make_brres(0x5401, 0x15, 0x2e01, cap, sizeof cap);
    n = repair_model(out);
    assert(n);
    expect_object(out, n, 0x540d, 0x15, 0x2e0d, cap_ok, sizeof cap_ok);
    // the same hair from an exporter that writes white as RGB8 (Twilight Princess Link): the array becomes RGBA8
    make_brres(0x140d, 0x14, 0x260d, hair, sizeof hair);
    memcpy(g_buf + 0x1d0 + 0x20, "\x10\x20\x30\xff\xff\xff\0\0", 8);
    w32(0x1d0, 0x40), w32(0x1d0 + 0x18, 1), g_buf[0x1d0 + 0x1c] = 3;
    for (g_plain = 0; g_plain < 2; g_plain++) {  // (packed, and as the unpacked archive those mods ship)
        n = repair_model(out);
        assert(n);
        expect_object(out, n, 0x540d, 0x15, 0x2e0d, hair_ok, sizeof hair_ok);
        assert(r32(out, 0x1d0 + 0x18) == 5 && out[0x1d0 + 0x1c] == 4 && out[0x1d0 + 0x1f] == 2 && r32(out, 0x1d0 + 0x14) == 1);
        const size_t c = 0x1d0 + r32(out, 0x1d0 + 8);
        assert(r32(out, c) == 0x102030ff && r32(out, c + 4) == 0xffffffff);
    }
    g_plain = 0;
    // colours without a white: one is added after them, where there is room, else the array moves to the end
    for (int grow = 0; grow < 2; grow++) {
        make_brres(0x140d, 0x14, 0x260d, hair, sizeof hair);
        w32(0x1d0, grow ? 0x28 : 0x40), w32(0x1d0 + 0x24, 0x11223344);
        n = repair_model(out);
        const size_t c = 0x1d0 + r32(out, 0x1d0 + 8);
        assert(n && out[0x1d0 + 0x1f] == 3 && (c > 0x300) == grow && c + 12 <= n);
        assert(r32(out, c + 4) == 0x11223344 && r32(out, c + 8) == 0xffffffff);
        const size_t v = OBJ + 0x24 + r32(out, OBJ + 0x2c);
        assert(out[v + 8] == 2);  // (the vertices use it)
    }
    // no colour array in the model at all: it gets one, a white, named like the positions
    make_brres(0x140d, 0x14, 0x260d, hair, sizeof hair);
    w32(MODEL + 0x10 + 2 * 4, 0x170 - MODEL), w32(MODEL + 0x10 + 4 * 4, 0);
    n = repair_model(out);
    assert(n);
    size_t g = MODEL + r32(out, MODEL + 0x20), ce = g + r32(out, g + 0x24);
    assert(r32(out, g) == 0x28 && r32(out, g + 4) == 1 && !strcmp((char *)out + g + (int)r32(out, g + 0x20), "c"));
    assert(r32(out, ce + 0x18) == 5 && r32(out, ce + 0x1c) == 0x04000001 && r32(out, ce + r32(out, ce + 8)) == 0xffffffff);
    assert(ce + (int)r32(out, ce + 4) == MODEL && ce + 0x40 <= n);
    assert(out[OBJ + 0x24 + r32(out, OBJ + 0x2c) + 8] == 0);
    // the game's own layout is left alone
    make_brres(0x540d, 0x15, 0x2e0d, hair_ok, sizeof hair_ok);
    assert(!repair_model(out));
}

// The installed mods of a data folder: one switched on, one off, one whose model is sound.
static void installed_mods(void) {
    static const char *const mods[] = {"load/01002DA013484000/1-cap", "load/01002DA013484000/off_2-cap", "mods/3-sound", "load/01002DA013484000/4-case"};
    // (the last one as Squidward Sword ships it: folders in another letter case, the archive unpacked)
    static const char *const dirs[] = {"Object/NX", "Object/NX", "Object/NX", "object/nx"};
    static const char *const files[] = {"ObjectPack.arc.LZ", "ObjectPack.arc.LZ", "ObjectPack.arc.LZ", "objectpack.arc"};
    static unsigned char packed[16384];
    const unsigned char cap[] = {0x90, 0, 3, 3, 1, 2, 0, 3, 3, 4, 5, 1, 6, 3, 7, 8, 0, 9};
    const unsigned char sound[] = {0x90, 0, 3, 3, 33, 33, 1, 2, 0, 3, 3, 33, 33, 4, 5, 1, 6, 3, 33, 33, 7, 8, 0, 9};
    char root[] = "/tmp/model_repair_XXXXXX", p[512], cmd[600];
    assert(mkdtemp(root));
    for (int i = 0; i < 4; i++) {
        snprintf(cmd, sizeof cmd, "mkdir -p %s/%s/romfs/%s", root, mods[i], dirs[i]);
        assert(!system(cmd));
        if (i != 2) make_brres(0x5401, 0x15, 0x2e01, cap, sizeof cap);
        else make_brres(0x540d, 0x15, 0x2e0d, sound, sizeof sound);
        g_plain = i == 3;
        size_t n = pack_model(packed);
        g_plain = 0;
        snprintf(p, sizeof p, "%s/%s/romfs/%s/%s", root, mods[i], dirs[i], files[i]);
        FILE *f = fopen(p, "wb");
        assert(f && fwrite(packed, 1, n, f) == n && !fclose(f));
    }
    assert(mods_repair_installed(root) == 3);
    for (int i = 0; i < 4; i++) {  // the original is kept beside a repaired file only
        snprintf(p, sizeof p, "%s/%s/romfs/%s/%s.bak-linkle", root, mods[i], dirs[i], files[i]);
        assert(!access(p, F_OK) == (i != 2));
    }
    // known files are not read again, also after a mod is switched off (its folder is renamed)
    snprintf(cmd, sizeof cmd, "mv %s/%s %s/load/01002DA013484000/off_1-cap", root, mods[0], root);
    assert(!system(cmd));
    snprintf(p, sizeof p, "%s/mods/model_check.txt", root);
    struct stat a, b;
    assert(!stat(p, &a) && a.st_size > 0);
    assert(!chmod(p, 0444) && mods_repair_installed(root) == 0 && !stat(p, &b) && a.st_size == b.st_size);
    assert(mods_repair_installed("/tmp/model_repair_no_such_folder") == 0);
    snprintf(cmd, sizeof cmd, "rm -rf %s", root);
    assert(!system(cmd));
}

int main(int argc, char **argv) {
    if (argc == 1) {
        fixtures();
        undrawable_objects();
        installed_mods();
        puts("linkle_repair fixtures ok");
        return 0;
    }
    if (argc != 3) {
        fprintf(stderr, "usage: %s [<in.arc.LZ> <out.arc.LZ>]\n", argv[0]);
        return 2;
    }
    size_t n = 0;
    unsigned char *in = read_all(argv[1], &n);
    assert(in);
    unsigned char *out = NULL;
    size_t out_n = 0;
    int rc = mods_linkle_repair_packed(in, n, &out, &out_n);
    printf("repair(%s) -> %d\n", argv[1], rc);
    if (rc == 1) {
        FILE *f = fopen(argv[2], "wb");
        assert(f);
        assert(fwrite(out, 1, out_n, f) == out_n);
        assert(!fclose(f));
        // idempotent: repairing the result must be a no-op
        unsigned char *out2 = NULL;
        size_t out2_n = 0;
        int rc2 = mods_linkle_repair_packed(out, out_n, &out2, &out2_n);
        printf("second pass -> %d\n", rc2);
        assert(rc2 == 0);
        assert(!out2);
        mods_linkle_repair_free(out2);
    }
    mods_linkle_repair_free(out);
    free(in);
    return rc < 0 ? 1 : 0;
}
