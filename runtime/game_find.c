// Finds the user's game in a folder they picked (runtime/game_find.h): the extracted files, or a base-game .nsp / .xci / .nup package.
#include "game_find.h"

#include <dirent.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#ifdef _WIN32
#define FSEEK64 _fseeki64
#define FTELL64 _ftelli64
#else
#define FSEEK64 fseeko
#define FTELL64 ftello
#endif

// Skyward Sword HD (builder/crates/extractor: GAME_TITLE_ID / UPDATE_TITLE_ID).
#define TITLE_BASE   0x01002DA013484000ull
#define TITLE_UPDATE 0x01002DA013484800ull
#define MAX_DEPTH 4
#define MAX_DIRS 4000  // directory reads: a drive's root can't stall the launcher

static int ieq(const char *a, const char *b) {
    for (; *a && *b; a++, b++) {
        int x = *a, y = *b;
        if (x >= 'A' && x <= 'Z') x += 32;
        if (y >= 'A' && y <= 'Z') y += 32;
        if (x != y) return 0;
    }
    return *a == *b;
}

static int has_ext(const char *name, const char *ext) {
    size_t n = strlen(name), e = strlen(ext);
    return n > e && ieq(name + n - e, ext);
}

// The package formats: .nsp / .dnsp (PFS0; .dnsp is decrypted, so it needs no prod.keys), .xci / .dxci (cartridge images) and
// .nup (the NX Package format, https://github.com/a55uka/nup: unencrypted ExeFS / RomFS trees, so no keys either).
static int is_xci_ext(const char *name) { return has_ext(name, ".xci") || has_ext(name, ".dxci"); }
static int is_nup_ext(const char *name) { return has_ext(name, ".nup"); }
static int is_package_ext(const char *name) {
    return has_ext(name, ".nsp") || has_ext(name, ".dnsp") || is_xci_ext(name) || is_nup_ext(name);
}

int game_package_needs_keys(const char *path) {
    return !(has_ext(path, ".dnsp") || has_ext(path, ".dxci") || is_nup_ext(path));
}

static int is_dir(const char *p) {
    struct stat st;
    return stat(p, &st) == 0 && S_ISDIR(st.st_mode);
}

static int is_file(const char *p) {
    struct stat st;
    return stat(p, &st) == 0 && S_ISREG(st.st_mode);
}

static void note(GameFind *g, const char *path, const char *why) {
    if (g->nnotes >= GAME_FIND_NOTES) { g->nmore++; return; }
    snprintf(g->notes[g->nnotes].path, sizeof g->notes[0].path, "%s", path);
    snprintf(g->notes[g->nnotes].why, sizeof g->notes[0].why, "%s", why);
    g->nnotes++;
}

static uint32_t le32(const unsigned char *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }
static uint64_t le64(const unsigned char *p) { return le32(p) | (uint64_t)le32(p + 4) << 32; }

static int hex_run(const char *s, size_t n) {
    for (size_t i = 0; i < n; i++)
        if (!((s[i] >= '0' && s[i] <= '9') || (s[i] >= 'a' && s[i] <= 'f') || (s[i] >= 'A' && s[i] <= 'F'))) return 0;
    return 1;
}

// A .nup: a superblock ("NUP" and its major version, sizes, package count) and a table of contents that starts with one 0x40-byte
// record per package (title id, ExeFS / RomFS directories, version, kind, flags). Only those are read here, a few hundred bytes
// of a multi-GB file; the extractor checks the table's SHA-256 and every file's when it opens the package.
// has_update (may be NULL): set when the file holds an update package for the game besides the base.
#define NUP_KIND_BASE 0
#define NUP_KIND_UPDATE 1
#define NUP_NO_DIR 0xFFFFFFFFu
static int nup_classify(const char *path, char *why, size_t why_size, int *has_update) {
#define NBAD(...) do { snprintf(why, why_size, __VA_ARGS__); fclose(f); return GAME_NSP_BAD; } while (0)
    if (has_update) *has_update = 0;
    FILE *f = fopen(path, "rb");
    if (!f) { snprintf(why, why_size, "can't be opened (permissions, or the file is in use)"); return GAME_NSP_BAD; }
    if (FSEEK64(f, 0, SEEK_END) != 0) NBAD("can't be read");
    long long size = (long long)FTELL64(f);
    unsigned char sb[0x80];
    if (FSEEK64(f, 0, SEEK_SET) != 0 || size < 0x80 || fread(sb, 1, sizeof sb, f) != sizeof sb)
        NBAD("too small to be a game package (%lld bytes): an incomplete download or copy?", size);
    if (memcmp(sb, "NUP", 3) || sb[3] != 1) NBAD("not a version 1 NUP package: it doesn't start with a NUP header (wrong file type, or damaged)");
    uint64_t toc_offset = le64(sb + 8), toc_size = le64(sb + 0x10), file_size = le64(sb + 0x40);
    uint32_t count = le32(sb + 0x48);
    if (file_size != (uint64_t)size) NBAD("cut short: the file is %lld bytes but its header says %llu (an incomplete download or copy?)", size, (unsigned long long)file_size);
    if (count == 0 || count > 64 || toc_offset != (uint64_t)(sb[4] | sb[5] << 8) || toc_size < 0x30 + 0x40ull * count ||
        toc_offset > (uint64_t)size || toc_size > (uint64_t)size - toc_offset)
        NBAD("damaged: the package's table of contents is out of range");
    unsigned char head[0x30 + 0x40 * 64];
    size_t want = 0x30 + 0x40 * (size_t)count;
    if (FSEEK64(f, (long long)toc_offset, SEEK_SET) != 0 || fread(head, 1, want, f) != want) NBAD("can't be read");
    fclose(f);
    if (memcmp(head, "TOC", 3) || head[3] != 1) { snprintf(why, why_size, "damaged: the package's table of contents is not valid"); return GAME_NSP_BAD; }
    int base = 0, base_files = 0, update = 0, addon = 0, other = 0;
    uint64_t first_other = 0;
    for (uint32_t i = 0; i < count; i++) {
        const unsigned char *r = head + 0x30 + 0x40 * i;
        uint64_t title = le64(r);
        uint32_t exefs = le32(r + 0xC), romfs = le32(r + 0x10);
        unsigned kind = r[0x18];
        int ours = title == TITLE_BASE || title == TITLE_UPDATE;
        if (ours && kind == NUP_KIND_BASE) { base = 1; if (exefs != NUP_NO_DIR && romfs != NUP_NO_DIR) base_files = 1; }
        else if (ours && kind == NUP_KIND_UPDATE) update = 1;
        else { if (kind == 2) addon = 1; if (!other) first_other = title; other = 1; }
    }
    if (base) {
        if (!base_files) { snprintf(why, why_size, "the package holds the game's base program but not both its ExeFS and RomFS"); return GAME_NSP_BAD; }
        if (has_update) *has_update = update;
        why[0] = 0;
        return GAME_NSP_BASE;
    }
    if (update) {
        snprintf(why, why_size, "an update-only package (title id %016llX): the base game's package is needed", (unsigned long long)TITLE_UPDATE);
        return GAME_NSP_UPDATE;
    }
    snprintf(why, why_size, addon || first_other >> 12 == (TITLE_BASE >> 12) + 1
                 ? "DLC or an add-on (title id %016llX), not the game itself"
                 : "another game (title id %016llX), not Skyward Sword HD (01002DA013484000)", (unsigned long long)first_other);
    return GAME_NSP_OTHER;
#undef NBAD
}

int game_nup_has_update(const char *path) {
    char why[200];
    int has = 0;
    return is_nup_ext(path) && nup_classify(path, why, sizeof why, &has) == GAME_NSP_BASE && has;
}

// A .nsp is a PFS0 container: "PFS0", file count, string table size, then 24-byte entries (offset, size, name offset), the names, the data.
// Only the table is read (a few KB of a multi-GB file), and it has to fit the file. Its ticket's name is the rights id, whose first 16 hex
// digits are the title id: that tells base game from update, DLC and other games without any key.
// A .xci (a cartridge image) has no readable title id at all: its NCAs are encrypted, so only its gamecard header's magic
// is checked here, and the game it holds is confirmed when it is opened for extraction.
int game_nsp_classify(const char *path, char *why, size_t why_size) {
#define BAD(...) do { snprintf(why, why_size, __VA_ARGS__); fclose(f); return GAME_NSP_BAD; } while (0)
    if (is_nup_ext(path)) return nup_classify(path, why, why_size, NULL);
    if (is_xci_ext(path)) {
        FILE *f = fopen(path, "rb");
        if (!f) { snprintf(why, why_size, "can't be opened (permissions, or the file is in use)"); return GAME_NSP_BAD; }
        unsigned char h[4];
        // "HEAD" sits at 0x100 in the usual image, or at 0x1100 behind a 0x1000-byte key area (the extractor takes both)
        int ok = 0;
        for (int i = 0; i < 2 && !ok; i++)
            ok = FSEEK64(f, i ? 0x1100 : 0x100, SEEK_SET) == 0 && fread(h, 1, 4, f) == 4 && !memcmp(h, "HEAD", 4);
        fclose(f);
        if (!ok) { snprintf(why, why_size, "not a cartridge image: it has no gamecard header (wrong file type, or damaged)"); return GAME_NSP_BAD; }
        why[0] = 0;
        return GAME_NSP_UNKNOWN;
    }
    FILE *f = fopen(path, "rb");
    if (!f) { snprintf(why, why_size, "can't be opened (permissions, or the file is in use)"); return GAME_NSP_BAD; }
    if (FSEEK64(f, 0, SEEK_END) != 0) BAD("can't be read");
    long long size = (long long)FTELL64(f);
    unsigned char h[16];
    if (FSEEK64(f, 0, SEEK_SET) != 0 || size < 16 || fread(h, 1, 16, f) != 16) BAD("too small to be a game package (%lld bytes): an incomplete download or copy?", size);
    if (memcmp(h, "PFS0", 4)) BAD("not a game package: it doesn't start with a PFS0 header (wrong file type, or damaged)");
    uint32_t count = le32(h + 4), strsz = le32(h + 8);
    if (count == 0) BAD("an empty game package");
    if (count > 4096 || strsz > (1u << 20)) BAD("damaged: the package's file table is out of range");
    long long head = 16 + 24ll * count + strsz;
    if (head > size) BAD("cut short: the file ends inside the package's file table (an incomplete download or copy?)");
    unsigned char *tab = (unsigned char *)malloc((size_t)(head - 16));
    if (!tab) BAD("out of memory");
    if (fread(tab, 1, (size_t)(head - 16), f) != (size_t)(head - 16)) { free(tab); BAD("can't be read"); }
    fclose(f);
    const unsigned char *names = tab + 24ll * count;
    int result = GAME_NSP_UNKNOWN, ncas = 0, ntik = 0;
    uint64_t title = 0;
    for (uint32_t i = 0; i < count; i++) {
        const unsigned char *e = tab + 24ll * i;
        uint64_t off = le64(e), sz = le64(e + 8);
        uint32_t no = le32(e + 16);
        if (no >= strsz || off > (uint64_t)(size - head) || sz > (uint64_t)(size - head) - off) {
            free(tab);
            snprintf(why, why_size, "cut short: the file is smaller than its contents say (an incomplete download or copy?)");
            return GAME_NSP_BAD;
        }
        char name[260];
        size_t n = 0;
        while (no + n < strsz && names[no + n] && n < sizeof name - 1) { name[n] = (char)names[no + n]; n++; }
        name[n] = 0;
        if (has_ext(name, ".nca")) ncas++;
        if (has_ext(name, ".tik") && n >= 36 && hex_run(name, 32)) {
            char id[17];
            memcpy(id, name, 16);
            id[16] = 0;
            title = strtoull(id, NULL, 16);
            ntik++;
        }
    }
    free(tab);
    if (!ncas) { snprintf(why, why_size, "has no game data (no .nca files inside)"); return GAME_NSP_BAD; }
    if (!ntik) {  // (no ticket: the title id in the file name, "[0100...]", is all there is; extraction checks the real one)
        const char *base = strrchr(path, '/'), *bs = strrchr(path, '\\');
        base = base > bs ? base + 1 : bs ? bs + 1 : path;
        for (const char *b = strchr(base, '['); b; b = strchr(b + 1, '['))
            if (hex_run(b + 1, 16) && b[17] == ']') {
                char id[17];
                memcpy(id, b + 1, 16);
                id[16] = 0;
                title = strtoull(id, NULL, 16);
                ntik = -1;  // (from the name)
                result = title == TITLE_BASE ? GAME_NSP_NAMED : result;
                break;
            }
    }
    if (ntik) {
        if (title == TITLE_BASE) { if (ntik > 0) result = GAME_NSP_BASE; }
        else if (title == TITLE_UPDATE) {
            snprintf(why, why_size, "an update package (title id %016llX%s): the base game's package is needed", (unsigned long long)title,
                     ntik < 0 ? ", from its file name" : "");
            return GAME_NSP_UPDATE;
        } else {
            snprintf(why, why_size, title >> 12 == (TITLE_BASE >> 12) + 1
                         ? "DLC for the game (title id %016llX%s), not the game itself"
                         : "another game or add-on (title id %016llX%s), not Skyward Sword HD (01002DA013484000)",
                     (unsigned long long)title, ntik < 0 ? ", from its file name" : "");
            return GAME_NSP_OTHER;
        }
    }
    why[0] = 0;
    return result;
}

typedef struct {
    char path[GAME_FIND_PATH];
    int kind, depth;
} Cand;

typedef struct {
    GameFind *g;
    Cand c[256];
    int n, full;
    char exefs[16][GAME_FIND_PATH], romfs[16][GAME_FIND_PATH];  // every exefs / romfs folder seen, in search order
    int nexefs, nromfs;
    Cand u[16];  // the update packages seen: used only together with a base game package
    char uwhy[16][200];
    int nu;
} Walk;

static int cmp_str(const void *a, const void *b) { return strcmp(*(char *const *)a, *(char *const *)b); }

// A package format the game can't be set up from: flagged, and the reason noted
static void note_unusable(GameFind *g, const char *p) {
    if (!(has_ext(p, ".nca") || has_ext(p, ".nsz") || has_ext(p, ".xcz"))) return;
    g->unusable = 1;
    note(g, p, has_ext(p, ".nsz") || has_ext(p, ".xcz") ? "a compressed package (.nsz/.xcz): not supported, use the .nsp, the .xci or the .nup"
                                   : "a single .nca: not the whole package");
}

// A romfs folder: the game's own region_common folder, or — when the unpacker never created that folder (issues #94, #73) —
// the game's sound bank at its fixed spot in the romfs root (2 GB, nothing else is called that).
int game_is_romfs_dir(const char *dir) {
    char p[GAME_FIND_PATH];
    snprintf(p, sizeof p, "%s/region_common", dir);
    if (is_dir(p)) return 1;
    snprintf(p, sizeof p, "%s/Sound/WZSound.brsar", dir);
    return is_file(p);
}

static void walk(Walk *w, const char *dir, int depth) {
    GameFind *g = w->g;
    if (depth > MAX_DEPTH) return;
    if (g->dirs >= MAX_DIRS) { g->budget_hit = 1; return; }
    char p[GAME_FIND_PATH];
    snprintf(p, sizeof p, "%s/main", dir);
    char q[GAME_FIND_PATH];
    snprintf(q, sizeof q, "%s/main.npdm", dir);
    int is_game_dir = 0;  // (an exefs or romfs folder holds nothing else to look at)
    if (is_file(p) && is_file(q)) {
        if (w->nexefs < 16) snprintf(w->exefs[w->nexefs++], GAME_FIND_PATH, "%s", dir);
        is_game_dir = 1;
    }
    if (game_is_romfs_dir(dir)) {
        if (w->nromfs < 16) snprintf(w->romfs[w->nromfs++], GAME_FIND_PATH, "%s", dir);
        is_game_dir = 1;
    }
    // an earlier .nsp setup's extracted/ folder: romfs.bin with its index.json is the romfs (issue #30); its exefs is below
    snprintf(p, sizeof p, "%s/romfs.bin", dir);
    snprintf(q, sizeof q, "%s/index.json", dir);
    if (is_file(p) && is_file(q) && w->nromfs < 16) snprintf(w->romfs[w->nromfs++], GAME_FIND_PATH, "%s", p);
    if (is_game_dir) return;
    DIR *d = opendir(dir);
    if (!d) return;
    g->dirs++;
    char **sub = NULL;
    int nsub = 0, cap = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        const char *n = e->d_name;
        if (n[0] == '.') continue;
        snprintf(p, sizeof p, "%s/%s", dir, n);
        g->files++;
        if (is_package_ext(n)) {
            if (!is_file(p)) continue;
            g->nsp_seen++;
            char why[200];
            int k = game_nsp_classify(p, why, sizeof why);
            if (k == GAME_NSP_UPDATE && w->nu < 16) {
                snprintf(w->u[w->nu].path, sizeof w->u[0].path, "%s", p);
                w->u[w->nu].depth = depth;
                snprintf(w->uwhy[w->nu++], sizeof w->uwhy[0], "%s", why);
            } else if (k < 0) note(g, p, why);
            else if (w->n < 256) { snprintf(w->c[w->n].path, sizeof w->c[0].path, "%s", p); w->c[w->n].kind = k; w->c[w->n].depth = depth; w->n++; }
            else w->full = 1;
            continue;
        }
        note_unusable(g, p);
        if (strcmp(n, "region_common") && is_dir(p)) {
            if (nsub == cap) { cap = cap ? cap * 2 : 16; sub = (char **)realloc(sub, cap * sizeof *sub); }
            sub[nsub++] = strdup(p);
        }
    }
    closedir(d);
    if (nsub) qsort(sub, nsub, sizeof *sub, cmp_str);  // (the same order on every file system)
    for (int i = 0; i < nsub; i++) {
        walk(w, sub[i], depth + 1);
        free(sub[i]);
    }
    free(sub);
}

static int better(const Cand *a, const Cand *b) {  // a is chosen over b
    if (a->kind != b->kind) return a->kind < b->kind;  // BASE (1) before UNKNOWN (2)
    if (a->depth != b->depth) return a->depth < b->depth;
    return strcmp(a->path, b->path) < 0;
}

static size_t common_prefix(const char *a, const char *b) {
    size_t i = 0, last = 0;
    for (; a[i] && a[i] == b[i]; i++)
        if (a[i] == '/') last = i;
    return a[i] == b[i] ? i : last;  // (up to the last whole folder name)
}

// The game's dump: the exefs folder the check accepts, with the romfs folder closest to it in the tree.
static void pick_dump(Walk *w, GameFindExefsCheck check, GameFind *g) {
    for (int i = 0; i < w->nexefs; i++) {
        char why[200] = "";
        if (check && !check(w->exefs[i], why, sizeof why)) {
            note(g, w->exefs[i], why[0] ? why : "not a supported version of the game");
            continue;
        }
        int best = -1;
        size_t bp = 0;
        for (int j = 0; j < w->nromfs; j++) {
            size_t pre = common_prefix(w->exefs[i], w->romfs[j]);
            if (best < 0 || pre > bp) best = j, bp = pre;
        }
        if (best < 0) {
            if (!g->exefs[0]) snprintf(g->exefs, sizeof g->exefs, "%s", w->exefs[i]);  // (exefs without romfs: reported)
            continue;
        }
        snprintf(g->exefs, sizeof g->exefs, "%s", w->exefs[i]);
        snprintf(g->romfs, sizeof g->romfs, "%s", w->romfs[best]);
        return;
    }
}

static void find_in(const char *dir, GameFindExefsCheck check, GameFind *g) {
    memset(g, 0, sizeof *g);
    Walk *w = (Walk *)calloc(1, sizeof *w);
    if (!w) return;
    w->g = g;
    if (is_file(dir) && is_package_ext(dir)) {  // (the package itself was picked)
        char why[200];
        g->nsp_seen = 1;
        int k = game_nsp_classify(dir, why, sizeof why);
        if (k == GAME_NSP_UPDATE) {
            snprintf(w->u[0].path, sizeof w->u[0].path, "%s", dir);
            snprintf(w->uwhy[w->nu++], sizeof w->uwhy[0], "%s", why);
        } else if (k < 0) note(g, dir, why);
        else { snprintf(w->c[0].path, sizeof w->c[0].path, "%s", dir); w->c[0].kind = k; w->n = 1; }
    } else if (is_file(dir)) {  // (another package picked: --prepare --game=<file>)
        note_unusable(g, dir);
    } else {
        walk(w, dir, 0);
    }
    pick_dump(w, check, g);
    if (g->exefs[0] && g->romfs[0]) {  // (the extracted files are used as they are: any packages next to them are left alone)
        free(w);
        return;
    }
    int best = -1;
    for (int i = 0; i < w->n; i++)
        if (best < 0 || better(&w->c[i], &w->c[best])) best = i;
    for (int i = 0; i < w->n; i++) {
        if (i == best) continue;
        char why[GAME_FIND_PATH + 80];
        snprintf(why, sizeof why, "also a game package, but %s is used instead", w->c[best].path);
        note(g, w->c[i].path, why);
    }
    int ubest = -1;  // (the update to apply: shallowest, then name, like the base)
    int nup_base = best >= 0 && is_nup_ext(w->c[best].path);  // (a .nup game takes a .nup update, any other package an .nsp one)
    for (int i = 0; i < w->nu && best >= 0; i++)
        if (is_nup_ext(w->u[i].path) == nup_base &&
            (ubest < 0 || w->u[i].depth < w->u[ubest].depth ||
             (w->u[i].depth == w->u[ubest].depth && strcmp(w->u[i].path, w->u[ubest].path) < 0))) ubest = i;
    for (int i = 0; i < w->nu; i++) {
        if (i == ubest) continue;
        char why[GAME_FIND_PATH + 80];
        if (ubest >= 0 && is_nup_ext(w->u[i].path) == nup_base) snprintf(why, sizeof why, "also an update package, but %s is used instead", w->u[ubest].path);
        else if (best >= 0 && is_nup_ext(w->u[i].path) != nup_base)
            snprintf(why, sizeof why, "an update package of another format than the game's (%s): a .nup game takes a .nup update, an .nsp or .xci game an .nsp one", w->c[best].path);
        else snprintf(why, sizeof why, "%s", w->uwhy[i]);
        note(g, w->u[i].path, why);
    }
    if (ubest >= 0) snprintf(g->update, sizeof g->update, "%s", w->u[ubest].path);
    else if (nup_base && game_nup_has_update(w->c[best].path)) snprintf(g->update, sizeof g->update, "%s", w->c[best].path);  // (it holds its own update)
    if (best >= 0) {
        snprintf(g->nsp, sizeof g->nsp, "%s", w->c[best].path);
        int others = w->n - 1;
        snprintf(g->nsp_why, sizeof g->nsp_why, "%s%s",
                 w->c[best].kind == GAME_NSP_BASE ? "the base game's package (title id 01002DA013484000)"
                 : w->c[best].kind == GAME_NSP_NAMED ? "a valid package whose file name has the base game's title id"
                                                     : "a valid package that doesn't say which game it is, so that is only confirmed when it is opened",
                 others > 0 ? "; the first of several by folder depth, then name" : "");
    }
    free(w);
}

// The folder above dir ("" if there is none worth looking at: a drive root or the file system root is never searched).
static int parent_dir(const char *dir, char *out, size_t n) {
    snprintf(out, n, "%s", dir);
    size_t len = strlen(out);
    while (len > 1 && (out[len - 1] == '/' || out[len - 1] == '\\')) out[--len] = 0;
    while (len > 0 && out[len - 1] != '/' && out[len - 1] != '\\') len--;
    while (len > 1 && (out[len - 1] == '/' || out[len - 1] == '\\')) len--;
    out[len] = 0;
    return len > 0 && out[len - 1] != ':';
}

void game_find(const char *dir, GameFindExefsCheck check, GameFind *g) {
    find_in(dir, check, g);
    if (!g->exefs[0] || g->romfs[0] || g->nsp[0]) return;
    // Only an exefs folder, nothing to go with it: the player probably picked the exefs's own folder (or a sibling of the
    // romfs), so the romfs may sit next to it. Look one level up, bounded like the first search; an unrelated parent changes nothing.
    char up[GAME_FIND_PATH];
    if (!parent_dir(dir, up, sizeof up)) return;
    GameFind *u = (GameFind *)calloc(1, sizeof *u);
    if (!u) return;
    find_in(up, check, u);
    // shortcut: only when the parent search settles on the same exefs, so a neighbour's dump is never taken, if the parent holds several dumps pick_dump decides and this may miss, then refine pick_dump to pair by exefs.
    if (u->romfs[0] && !strcmp(u->exefs, g->exefs)) {
        *g = *u;
        g->from_parent = 1;
    }
    free(u);
}

static void put(char *out, size_t n, size_t *len, const char *fmt, const char *a, const char *b) {
    if (*len >= n) return;
    int r = snprintf(out + *len, n - *len, fmt, a, b);
    if (r > 0) *len += (size_t)r < n - *len ? (size_t)r : n - *len - 1;
}

void game_find_describe(const GameFind *g, char *out, size_t n) {
    size_t len = 0;
    if (n) out[0] = 0;
    char num[96];
    if (g->exefs[0] && g->romfs[0]) {
        put(out, n, &len, "Using the extracted game files in %s%s.\n", g->exefs,
            g->from_parent ? " (the folder you picked had no romfs, so the folder above it was searched too)" : "");
    } else if (g->exefs[0] && !g->nsp[0]) {
        put(out, n, &len, "Found an exefs folder (%s) but no romfs folder next to it (a romfs folder holds region_common, or Sound/WZSound.brsar when it was extracted without that folder).\n", g->exefs, "");
    } else if (g->nsp[0]) {
        put(out, n, &len, "Using the package %s (%s).\n", g->nsp, g->nsp_why);
        if (g->update[0] && !strcmp(g->update, g->nsp)) put(out, n, &len, "It also holds the update (version 1.0.1), applied over the base game.\n", "", "");
        else if (g->update[0]) put(out, n, &len, "With the update package %s (version 1.0.1), applied over the base game.\n", g->update, "");
    } else {
        snprintf(num, sizeof num, "%d folder%s and %d file%s", g->dirs, g->dirs == 1 ? "" : "s", g->files, g->files == 1 ? "" : "s");
        put(out, n, &len, "Looked through %s: ", num, "");
        put(out, n, &len, "no exefs + romfs folders and no usable .nsp, .xci or .nup.%s\n",
            g->budget_hit ? " (The search stopped early because the folder is very large: choose a more specific one.)" : "", "");
    }
    for (int i = 0; i < g->nnotes; i++) {
        const char *base = strrchr(g->notes[i].path, '/');
        put(out, n, &len, "- skipped %s: ", base ? base + 1 : g->notes[i].path, "");
        put(out, n, &len, "%s\n", g->notes[i].why, "");
    }
    if (g->nmore) {
        snprintf(num, sizeof num, "%d", g->nmore);
        put(out, n, &len, "- and %s more\n", num, "");
    }
}
