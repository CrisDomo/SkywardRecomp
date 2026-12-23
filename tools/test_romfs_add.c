// Files a mod adds to the game's RomFS (fs.c mods_add_files): the game walks the image's tables itself, so this test is the game:
// it finds each file by the tables' own hash chains, as nn::fs does, and reads its data. argv: the image, the mod folder.
#define HOST_FS_OWN_ROMFS_NAME_HASH
#include "test_host_fs.h"

static uint32_t hash(uint32_t parent, const char *name) {  // (the RomFS name hash, written out again here on purpose)
    uint32_t h = parent ^ 123456789u;
    for (const unsigned char *p = (const unsigned char *)name; *p; p++) h = ((h >> 5) | (h << 27)) ^ *p;
    return h;
}

uint32_t romfs_name_hash(uint32_t parent, const char *name) { return hash(parent, name); }  // (romfs_build.c's, checked by its own tests)

static uint64_t H[10];
static uint8_t *dmeta, *fhash, *fmeta, *dhash;
static uint8_t *table(uint64_t off, uint64_t size) {
    uint8_t *t = malloc(size);
    assert(romfs_read(t, size, off) == (ssize_t)size);
    return t;
}
static void load_tables(void) {  // (what a mount does: the header, then the four tables, read through the image)
    assert(romfs_read((uint8_t *)H, sizeof H, 0) == (ssize_t)sizeof H);
    free(dhash), free(dmeta), free(fhash), free(fmeta);
    dhash = table(H[1], H[2]), dmeta = table(H[3], H[4]), fhash = table(H[5], H[6]), fmeta = table(H[7], H[8]);
}
static uint32_t u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }

// directory offset of "a/b" (no trailing slash) via the directory hash chains; -1 if none
static int64_t find_dir(const char *path) {
    uint32_t cur = 0;
    char buf[512];
    snprintf(buf, sizeof buf, "%s", path);
    for (char *part = strtok(buf, "/"); part; part = strtok(NULL, "/")) {
        uint32_t o = u32(dhash + 4 * (hash(cur, part) % (H[2] / 4)));
        for (; o != 0xFFFFFFFFu; o = u32(dmeta + o + 0x10)) {
            uint32_t nl = u32(dmeta + o + 0x14);
            if (u32(dmeta + o) == cur && nl == strlen(part) && !memcmp(dmeta + o + 0x18, part, nl)) break;
        }
        if (o == 0xFFFFFFFFu) return -1;
        cur = o;
    }
    return cur;
}
// the file's data: found by the hash chains and, a second way, by the folder's own sibling list (both must agree)
static bool find_file(const char *path, uint64_t *size, uint8_t *out, size_t cap) {
    char dir[512], *slash;
    snprintf(dir, sizeof dir, "%s", path);
    const char *name = path;
    if ((slash = strrchr(dir, '/'))) *slash = 0, name = strrchr(path, '/') + 1;
    else dir[0] = 0;
    int64_t d = find_dir(dir);
    if (d < 0) return false;
    uint32_t o = u32(fhash + 4 * (hash((uint32_t)d, name) % (H[6] / 4))), by_hash = 0xFFFFFFFFu;
    for (; o != 0xFFFFFFFFu; o = u32(fmeta + o + 0x18)) {
        uint32_t nl = u32(fmeta + o + 0x1C);
        if (u32(fmeta + o) == (uint32_t)d && nl == strlen(name) && !memcmp(fmeta + o + 0x20, name, nl)) { by_hash = o; break; }
    }
    uint32_t by_list = 0xFFFFFFFFu;
    for (o = u32(dmeta + d + 0xC); o != 0xFFFFFFFFu; o = u32(fmeta + o + 4)) {
        uint32_t nl = u32(fmeta + o + 0x1C);
        if (nl == strlen(name) && !memcmp(fmeta + o + 0x20, name, nl)) { by_list = o; break; }
    }
    assert(by_hash == by_list);
    if (by_hash == 0xFFFFFFFFu) return false;
    *size = u64(fmeta + by_hash + 0x10);
    uint64_t n = *size < cap ? *size : cap;
    assert(romfs_read(out, n, H[9] + u64(fmeta + by_hash + 8)) == (ssize_t)n);
    return true;
}

static void want(const char *path, const char *content) {
    uint8_t buf[64] = {0};
    uint64_t size = 0;
    if (!find_file(path, &size, buf, sizeof buf - 1)) { fprintf(stderr, "missing: %s\n", path); abort(); }
    if (size != strlen(content) || memcmp(buf, content, size)) { fprintf(stderr, "wrong data: %s (%llu bytes)\n", path, (unsigned long long)size); abort(); }
}

#ifdef SHARED  // argv: the image, two mod folders in load order
int main(int argc, char **argv) {
    assert(argc == 4);
    g_base_fd = open(argv[1], O_RDONLY);
    assert(g_base_fd >= 0);
    g_base_open = true;
    g_mod_roots = malloc(2 * sizeof *g_mod_roots);
    g_mod_roots[0] = strdup(argv[2]), g_mod_roots[1] = strdup(argv[3]);
    g_mod_n = 2;
    rom_index();
    load_tables();
    want("Stage/a.arc", "first");
    want("Stage/both.arc", "first");  // (a file the game doesn't have, in both)
    want("Stage/f.arc", "first");
    want("Stage/s.arc", "second");
    want("r.bin", "root");
    uint8_t b[8];
    uint64_t sz;
    want("Stage/p.arc.LZ", "first");  // (the game asks for p.arc first: the later mod's must not be there)
    assert(!find_file("Stage/p.arc", &sz, b, sizeof b));
    want("Stage/q.arc", "first");
    puts("romfs shared: ok");
    return 0;
}
#else
int main(int argc, char **argv) {
    assert(argc == 3 || argc == 4);  // (4: a file of paths to check against the mod folder: a real seed, by hand)
    g_base_fd = open(argv[1], O_RDONLY);
    assert(g_base_fd >= 0);
    g_base_open = true;
    g_mod_roots = malloc(sizeof *g_mod_roots);
    g_mod_roots[0] = strdup(argv[2]);
    g_mod_n = 1;
    rom_index();
    assert(argc > 3 || rom_nfiles == 8);  // the game's own files, not the added ones
    load_tables();
    if (argc == 4) goto listed;
    want("Object/NX/Old.arc", "OLD REPLACED");  // a replacement
    want("Stage/a.arc", "stage a");             // the game's own, untouched
    want("r.bin", "root");
    want("Object/NX/New1.arc.LZ", "new one");  // added: the game's folder
    want("Object/NX/New2.arc.LZ", "new two, longer");
    want("Object/NX/New3.arc.LZ", "3");
    want("Object/NX/New4.arc.LZ", "four");  // (3 buckets: chains)
    want("Stage/b.arc", "stage b");
    want("extra.bin", "in the root");
    // an unpacked archive beside the game's packed one is a file of its own, as on the console: served in the packed
    // one's place, the game decompressed it and crashed (Twilight Princess Link)
    want("Object/NX/Pack.arc.LZ", "packed");
    want("Object/NX/Pack.arc", "unpacked");
    // folders and names in another case than the game's (Squidward Sword ships "object/NX/")
    want("Extra/Case.arc", "other case");
    want("Extra/Lower.arc.LZ", "packed too");
    want("Extra/Lower.arc", "lower case");
    want("Stage/Voice.brsar", "renamed");  // (a name with no extension left still means the game's file)
listed:
    if (argc == 4) {
        FILE *l = fopen(argv[3], "r");
        char line[600], host[1300];
        int n = 0;
        while (l && fgets(line, sizeof line, l)) {
            line[strcspn(line, "\r\n")] = 0;
            if (!*line) continue;
            struct stat sb;
            snprintf(host, sizeof host, "%s/%s", argv[2], line);
            assert(!stat(host, &sb));
            uint8_t got[16], exp[16] = {0};
            uint64_t size = 0;
            FILE *f = fopen(host, "rb");
            size_t k = fread(exp, 1, sizeof exp, f);
            fclose(f);
            assert(find_file(line, &size, got, sizeof got) && size == (uint64_t)sb.st_size && !memcmp(got, exp, k));
            n++;
        }
        printf("romfs add: %d listed files found with their size and first bytes\n", n);
        return 0;
    }
    uint8_t b[8];
    uint64_t sz;
    assert(!find_file("Newdir/x.bin", &sz, b, sizeof b));  // a folder the game doesn't have: not added
    assert(!find_file("Object/NX/Nope.arc", &sz, b, sizeof b));
    assert(find_dir("Object/NX") > 0 && find_dir("Stage") > 0 && find_dir("Newdir") < 0);
    assert(ov_end > H[7] && H[7] >= ov[0].start);  // the table was moved past the image, and GetSize covers it
    puts("romfs add: ok");
    return 0;
}
#endif
