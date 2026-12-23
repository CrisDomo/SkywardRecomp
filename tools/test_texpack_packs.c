// Unit test for the texture-pack filename builder, DDS/PNG readers and the pack-size plan (no game data).
// The pack-size and PNG-dimension subcommands are driven by builder/crates/repotests/tests/mods_tests.rs.
#include "runtime/nvn/texpack_packs.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

#ifdef _WIN32
#include <direct.h>
static int mk_dir(const char *p) { return _mkdir(p); }
#else
#include <sys/stat.h>
static int mk_dir(const char *p) { return mkdir(p, 0755); }
#endif

// Stub for the unit test: the production binary links runtime/paths.c. The pack tree lives under build/.
#define TEST_ROOT "build/texpack-test"
const char *rt_data_root(void) { return TEST_ROOT; }

static bool put_file(const char *path) {
    FILE *f = fopen(path, "wb");
    if (!f) return false;
    fputs("x", f);  // the scan and lookup tests never parse the contents
    bool ok = !ferror(f);
    fclose(f);
    return ok;
}

static bool put_in(const char *dir, const char *name) {
    char path[600];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    return put_file(path);
}

static void rm_in(const char *dir, const char *name) {
    char path[600];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    remove(path);
}

static void pack_name(char *out, size_t n, const uint64_t hash[2], const char *size, const char *ext) {
    snprintf(out, n, "tex2d_%016llx%016llx_%s%s", (unsigned long long)hash[0],
             (unsigned long long)hash[1], size, ext);
}

static void put32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); p[2] = (uint8_t)(v >> 16); p[3] = (uint8_t)(v >> 24);
}

static bool write_test_dds(const char *path) {
    uint8_t h[136];
    memset(h, 0, sizeof h);
    memcpy(h, "DDS ", 4);
    put32(h + 4, 124);
    put32(h + 4, 124);                 // dwSize (after the 4-byte magic)
    put32(h + 8, 0x1000 | 0x20000);  // dwFlags: pixel format + mip count
    put32(h + 12, 4); put32(h + 16, 4);  // dwHeight, dwWidth
    put32(h + 28, 1);  // dwMipMapCount
    put32(h + 76, 32);
    memcpy(h + 84, "DXT1", 4);
    put32(h + 108, 0x1000);  // DDSCAPS_TEXTURE
    memset(h + 128, 0x11, 8);
    FILE *f = fopen(path, "wb");
    if (!f) return false;
    bool ok = fwrite(h, 1, sizeof h, f) == sizeof h;
    fclose(f);
    return ok;
}

static void putbe32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v;
}
static void append_chunk(uint8_t *out, size_t *n, const char *type, const uint8_t *data, uint32_t len) {
    putbe32(out + *n, len);
    memcpy(out + *n + 4, type, 4);
    if (len) memcpy(out + *n + 8, data, len);
    putbe32(out + *n + 8 + len, 0);  // CRC not checked by our reader
    *n += (size_t)len + 12;
}
static uint8_t paeth_ref(uint8_t a, uint8_t b, uint8_t c) {
    int p = (int)a + b - c, pa = abs(p - a), pb = abs(p - b), pc = abs(p - c);
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}
// Write a 3x2 RGBA PNG encoded with PNG filter type ft (0=None, 1=Sub, 2=Up, 3=Avg, 4=Paeth).
static bool write_test_png_filtered(const char *path, int ft, const uint8_t px[2 * 3 * 4]) {
    const uint8_t ihdr[13] = {0,0,0,3, 0,0,0,2, 8,6, 0,0,0};
    uint8_t raw[2 * (1 + 3 * 4)];
    const int stride = 3 * 4, bpp = 4;
    for (int y = 0; y < 2; y++) {
        uint8_t *dst = raw + y * (stride + 1);
        dst[0] = (uint8_t)ft;
        for (int x = 0; x < stride; x++) {
            uint8_t cur = px[y * stride + x];
            uint8_t a = x >= bpp ? px[y * stride + x - bpp] : 0;
            uint8_t b = y ? px[(y - 1) * stride + x] : 0;
            uint8_t c = (y && x >= bpp) ? px[(y - 1) * stride + x - bpp] : 0;
            uint8_t pred = ft == 1 ? a : ft == 2 ? b : ft == 3 ? (uint8_t)((a + b) >> 1) : ft == 4 ? paeth_ref(a, b, c) : 0;
            dst[1 + x] = (uint8_t)(cur - pred);
        }
    }
    uLongf zcap = compressBound(sizeof raw);
    uint8_t *z = (uint8_t *)malloc(zcap);
    if (compress2(z, &zcap, raw, sizeof raw, 6) != Z_OK) { free(z); return false; }
    uint8_t out[512];
    size_t n = 0;
    memcpy(out, "\x89PNG\r\n\x1a\n", 8); n = 8;
    append_chunk(out, &n, "IHDR", ihdr, 13);
    append_chunk(out, &n, "IDAT", z, (uint32_t)zcap);
    append_chunk(out, &n, "IEND", NULL, 0);
    free(z);
    FILE *f = fopen(path, "wb");
    if (!f) return false;
    bool ok = fwrite(out, 1, n, f) == n;
    fclose(f);
    return ok;
}

static int self_test(void) {
    int fail = 0;
    char name[256];
    uint64_t hash[2] = {0x0123456789abcdefull, 0xfedcba9876543210ull};
    texpack_packs_name(name, sizeof name, 1, hash, 4, 4, 1);
    const char *want = "tex2d_0123456789abcdeffedcba9876543210_4x4x1.dds";
    if (strcmp(name, want)) { printf("FAIL name: %s\n", name); fail++; }
    texpack_packs_name(name, sizeof name, 4, hash, 8, 8, 2);
    if (strncmp(name, "texa2d_", 7)) { printf("FAIL array prefix: %s\n", name); fail++; }

    const char *path = "texpack_packs_test.dds";
    if (!write_test_dds(path)) { printf("FAIL write dds\n"); return 1; }
    TexPackDds p;
    if (!texpack_packs_dds_load(path, &p)) { printf("FAIL load dds\n"); fail++; }
    else {
        if (p.w != 4 || p.h != 4 || p.d != 1 || p.levels != 1 || p.bpb != 8 || p.bc != 1 || p.size != 8) {
            printf("FAIL dds fields: %ux%ux%u lv=%u bpb=%u bc=%u size=%zu\n",
                   p.w, p.h, p.d, p.levels, p.bpb, p.bc, p.size);
            fail++;
        }
        const uint8_t *lv = NULL; size_t bytes = 0; uint32_t lw = 0, lh = 0;
        if (!texpack_packs_dds_level(&p, 0, &lv, &bytes, &lw, &lh) || bytes != 8 || lw != 4 || lh != 4 || lv[0] != 0x11) {
            printf("FAIL dds level\n"); fail++;
        }
        if (texpack_packs_dds_level(&p, 1, &lv, &bytes, &lw, &lh)) { printf("FAIL missing level accepted\n"); fail++; }
        texpack_packs_dds_free(&p);
    }
    const char *ppath = "texpack_packs_test.png";
    const uint8_t want_px[2 * 3 * 4] = {
        10,  20,  30, 255,   50,  65,  80, 200,  110, 140, 175, 128,
        15,  70,  31, 255,   90, 120, 160, 220,  200,  40,  95, 255,
    };
    for (int ft = 0; ft <= 4; ft++) {
        if (!write_test_png_filtered(ppath, ft, want_px)) { printf("FAIL write png ft=%d\n", ft); fail++; continue; }
        TexPackPng png;
        if (!texpack_packs_png_load(ppath, &png)) { printf("FAIL load png ft=%d\n", ft); fail++; }
        else {
            if (png.w != 3 || png.h != 2 || memcmp(png.rgba, want_px, sizeof want_px) != 0) {
                printf("FAIL png decode ft=%d: %ux%u px[0]=%u,%u,%u,%u px[1]=%u,%u,%u,%u\n", ft, png.w, png.h,
                       png.rgba[0], png.rgba[1], png.rgba[2], png.rgba[3],
                       png.rgba[4], png.rgba[5], png.rgba[6], png.rgba[7]);
                fail++;
            }
            const uint8_t *s = texpack_packs_png_sample(&png, 1, 1);
            if (!s || s[0] != 10 || s[1] != 20) { printf("FAIL png sample ft=%d\n", ft); fail++; }
            const uint8_t *same = texpack_packs_png_sample(&png, 3, 2);
            if (same != png.rgba) { printf("FAIL png same-size zero-copy\n"); fail++; }
            texpack_packs_png_free(&png);
        }
        remove(ppath);
    }
    remove(path);

    // Pack scan and lookup (issue #21): the tree must exist before the one-time scan runs.
    const uint64_t h_exact[2] = {0x0123456789abcdefull, 0xfedcba9876543210ull};
    const uint64_t h_up[2] = {0x1111111111111111ull, 0x2222222222222222ull};
    const uint64_t h_sub[2] = {0x3333333333333333ull, 0x4444444444444444ull};
    const uint64_t h_none[2] = {0x5555555555555555ull, 0x6666666666666666ull};
    const uint64_t h_sf[2] = {0x7777777777777777ull, 0x8888888888888888ull};
    char n_exact[256], n_up[256], n_sub[256], n_none[256], n_sf[256];
    texpack_packs_name(n_exact, sizeof n_exact, 1, h_exact, 4, 4, 1);
    texpack_packs_name(n_up, sizeof n_up, 1, h_up, 4, 4, 1);
    texpack_packs_name(n_sub, sizeof n_sub, 1, h_sub, 4, 4, 1);
    texpack_packs_name(n_none, sizeof n_none, 1, h_none, 4, 4, 1);
    texpack_packs_name(n_sf, sizeof n_sf, 1, h_sf, 4, 4, 1);

    char root_textures[300], root_sub[300];
    snprintf(root_textures, sizeof root_textures, "%s/textures", TEST_ROOT);
    snprintf(root_sub, sizeof root_sub, "%s/sub", root_textures);
    mk_dir(TEST_ROOT);
    mk_dir(root_textures);
    mk_dir(root_sub);

    char pack_exact[256], pack_exact_big[256], pack_up[256], pack_sub[256], pack_sf[256];
    pack_name(pack_exact, sizeof pack_exact, h_exact, "4x4x1", ".dds");        // exact guest name
    pack_name(pack_exact_big, sizeof pack_exact_big, h_exact, "1024x1024x1", ".png");  // same hash, other size
    pack_name(pack_up, sizeof pack_up, h_up, "1024x1024x1", ".dds");           // upscaled only
    pack_name(pack_sub, sizeof pack_sub, h_sub, "4096x4096x1", ".png");        // upscaled, in a subfolder
    pack_name(pack_sf, sizeof pack_sf, h_sf, "4x4x1", ".dds");                 // exact name, subfolder
    if (!put_in(root_textures, pack_exact) || !put_in(root_textures, pack_exact_big) ||
        !put_in(root_textures, pack_up) || !put_in(root_sub, pack_sub) || !put_in(root_sub, pack_sf) ||
        !put_in(root_textures, "stray.png")) {  // a non-Kenji name must not break the scan
        printf("FAIL write pack tree\n");
        fail++;
    }

    const char *got = texpack_packs_find(n_exact);  // exact name wins over another file with the same hash
    if (!got || !strstr(got, pack_exact)) { printf("FAIL exact match: %s\n", got ? got : "(null)"); fail++; }
    if (texpack_packs_find(n_up)) { printf("FAIL exact lookup on an upscaled-only name\n"); fail++; }
    got = texpack_packs_find_hash(n_up, true);
    if (!got || !strstr(got, pack_up)) { printf("FAIL same hash, other size: %s\n", got ? got : "(null)"); fail++; }
    if (texpack_packs_find_hash(n_up, false)) { printf("FAIL hash lookup returned a nonexistent PNG\n"); fail++; }
    got = texpack_packs_find(n_sf);  // a subfolder file matches by exact name
    if (!got || !strstr(got, root_sub) || !strstr(got, pack_sf)) {
        printf("FAIL subfolder exact: %s\n", got ? got : "(null)");
        fail++;
    }
    got = texpack_packs_find_hash(n_sub, false);  // ...and is hash-matched at another size
    if (!got || !strstr(got, root_sub) || !strstr(got, pack_sub)) {
        printf("FAIL subfolder hash: %s\n", got ? got : "(null)");
        fail++;
    }
    if (texpack_packs_find(n_none) || texpack_packs_find_hash(n_none, true) || texpack_packs_find_hash(n_none, false)) {
        printf("FAIL missing hash matched\n");
        fail++;
    }
    rm_in(root_textures, pack_exact);
    rm_in(root_textures, pack_exact_big);
    rm_in(root_textures, pack_up);
    rm_in(root_textures, "stray.png");
    rm_in(root_sub, pack_sub);
    rm_in(root_sub, pack_sf);

    printf(fail ? "FAIL (%d)\n" : "PASS\n", fail);
    return fail ? 1 : 0;
}

static int cmd_plan(int argc, char **argv) {
    if (argc != 9) return 2;
    TexPackPlan out = {0};
    bool ok = texpack_packs_plan_dimensions((uint32_t)strtoul(argv[2], NULL, 10),
                                            (uint32_t)strtoul(argv[3], NULL, 10),
                                            (uint32_t)strtoul(argv[4], NULL, 10),
                                            (uint32_t)strtoul(argv[5], NULL, 10),
                                            (uint32_t)strtoul(argv[6], NULL, 10),
                                            (uint32_t)strtoul(argv[7], NULL, 10),
                                            (uint32_t)strtoul(argv[8], NULL, 10), &out);
    if (!ok) { printf("refuse"); return 1; }
    printf("plan|%u|%u|%u", out.w, out.h, out.levels);
    return 0;
}

static int cmd_png_dims(int argc, char **argv) {
    if (argc != 3) return 2;
    uint32_t w = 0, h = 0;
    if (!texpack_packs_png_dims(argv[2], &w, &h)) { printf("refuse"); return 1; }
    printf("png|%u|%u", w, h);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) return self_test();
    if (!strcmp(argv[1], "plan")) return cmd_plan(argc, argv);
    if (!strcmp(argv[1], "pngdims")) return cmd_png_dims(argc, argv);
    return 2;
}
