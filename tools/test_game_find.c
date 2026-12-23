// Game-file detection (runtime/game_find.c): which folder/.nsp/.xci the start screen picks, and what it tells the user.
// Fixtures are built in the scratch folder given as argv[1]. GAME_FIND_LEGACY=1 runs the same checks against the first
// version's logic (the first .nsp in directory order, unchecked) to show the regression tests fail on it.
#include "game_find.h"

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <ctype.h>

#ifdef _WIN32
#include <direct.h>
#define MKDIR(p) _mkdir(p)
#else
#define MKDIR(p) mkdir(p, 0755)
#endif

static int g_fail, g_checks;
#define CHECK(c, ...) do { g_checks++; if (!(c)) { g_fail++; printf("FAIL %s:%d: %s -- ", __FILE__, __LINE__, #c); printf(__VA_ARGS__); printf("\n"); } } while (0)

static char g_root[900];
static int g_legacy;
static GameFindExefsCheck g_check;

static void mkdirs(const char *path) {
    char p[1000];
    snprintf(p, sizeof p, "%s", path);
    for (char *s = p + 1; *s; s++)
        if (*s == '/') { *s = 0; MKDIR(p); *s = '/'; }
    MKDIR(p);
}

static void write_file(const char *path, const void *data, size_t n) {
    char dir[1000];
    snprintf(dir, sizeof dir, "%s", path);
    char *sl = strrchr(dir, '/');
    if (sl) { *sl = 0; mkdirs(dir); }
    FILE *f = fopen(path, "wb");
    if (!f) { printf("can't write %s\n", path); exit(2); }
    fwrite(data, 1, n, f);
    fclose(f);
}

static void put32(unsigned char *p, unsigned v) { for (int i = 0; i < 4; i++) p[i] = (unsigned char)(v >> (8 * i)); }

// A PFS0 container holding the named files, each 8 bytes of data. cut > 0: the file is cut to that many bytes (a stopped copy).
static void pfs0(const char *path, const char *const *names, int n, long cut) {
    unsigned char buf[8192] = {0};
    unsigned strsz = 0;
    char strtab[2048];
    for (int i = 0; i < n; i++) { strcpy(strtab + strsz, names[i]); strsz += (unsigned)strlen(names[i]) + 1; }
    memcpy(buf, "PFS0", 4);
    put32(buf + 4, (unsigned)n);
    put32(buf + 8, strsz);
    unsigned so = 0;
    for (int i = 0; i < n; i++) {
        unsigned char *e = buf + 16 + 24 * i;
        put32(e, (unsigned)(8 * i));
        put32(e + 8, 8);
        put32(e + 16, so);
        so += (unsigned)strlen(names[i]) + 1;
    }
    size_t head = 16 + 24 * (size_t)n;
    memcpy(buf + head, strtab, strsz);
    head += strsz;
    for (int i = 0; i < 8 * n; i++) buf[head + i] = (unsigned char)(0xA0 + i);
    size_t total = head + 8 * (size_t)n;
    write_file(path, buf, cut > 0 && (size_t)cut < total ? (size_t)cut : total);
}

// A cartridge image (.xci): all the check can read is the gamecard header's magic, at 0x100 (usual) or 0x1100 (behind a key area)
static void xci(const char *path, int key_area) {
    unsigned char buf[0x1104] = {0};
    memcpy(buf + (key_area ? 0x1100 : 0x100), "HEAD", 4);
    write_file(path, buf, sizeof buf);
}

static void put64(unsigned char *p, unsigned long long v) { for (int i = 0; i < 8; i++) p[i] = (unsigned char)(v >> (8 * i)); }

// A .nup (NX Package, https://github.com/a55uka/nup): the superblock and a table of contents holding just the package records, which
// is all game_find.c reads. kinds[i] 0 base / 1 update / 2 add-on, titles[i] its title id, has_trees: the base has an ExeFS and a RomFS.
// cut > 0: the file is cut to that many bytes (a stopped copy), its header still names the full size.
static void nup(const char *path, int n, const int *kinds, const unsigned long long *titles, int has_trees, long cut) {
    unsigned char buf[0x80 + 0x30 + 0x40 * 8] = {0};
    size_t toc = 0x30 + 0x40 * (size_t)n, total = 0x80 + toc;
    memcpy(buf, "NUP\x01", 4);
    buf[4] = 0x80;  // header_size
    buf[6] = 1;     // header_version
    put64(buf + 8, 0x80), put64(buf + 0x10, toc);
    put64(buf + 0x38, (total + 15) / 16 * 16), put64(buf + 0x40, total);
    put32(buf + 0x48, (unsigned)n);
    memcpy(buf + 0x80, "TOC\x01", 4);
    put32(buf + 0x84, (unsigned)n);
    for (int i = 0; i < n; i++) {
        unsigned char *r = buf + 0x80 + 0x30 + 0x40 * i;
        put64(r, titles[i]);
        put32(r + 0xC, has_trees ? 1 : 0xFFFFFFFFu), put32(r + 0x10, has_trees ? 2 : 0xFFFFFFFFu);
        put32(r + 0x14, kinds[i] == 1 ? 65536u : 0);
        r[0x18] = (unsigned char)kinds[i];
    }
    write_file(path, buf, cut > 0 && (size_t)cut < total ? (size_t)cut : total);
}

#define T_BASE 0x01002DA013484000ull
static const int K_BASE[] = {0}, K_BASE_UPD[] = {0, 1}, K_UPD[] = {1}, K_ADDON[] = {2};
static const unsigned long long T_ONE[] = {T_BASE}, T_TWO[] = {T_BASE, T_BASE}, T_DLC[] = {0x01002DA013485001ull},
                                T_OTHER[] = {0x0100F43008C44000ull};

static const char *const BASE[] = {"01002da013484000000000000000000a.tik", "aaaa.nca", "bbbb.cnmt.nca", "01002da013484000000000000000000a.cert"};
static const char *const UPDATE[] = {"01002da013484800000000000000000a.tik", "cccc.nca", "dddd.cnmt.nca"};
static const char *const DLC[] = {"01002da013485000000000000000000a.tik", "eeee.nca"};
static const char *const OTHER[] = {"0100000000010000000000000000000b.tik", "ffff.nca"};
static const char *const NOTIK[] = {"aaaa.nca", "bbbb.cnmt.nca"};
static const char *const NOCA[] = {"01002da013484000000000000000000a.tik", "x.cert"};

static void path_of(char *out, size_t n, const char *scenario, const char *rel) {
    snprintf(out, n, "%s/%s%s%s", g_root, scenario, rel[0] ? "/" : "", rel);
}

static void dump_files(const char *scenario, const char *under) {
    char p[1000], rel[600];
    snprintf(rel, sizeof rel, "%s%sexefs/main", under, under[0] ? "/" : "");
    path_of(p, sizeof p, scenario, rel);
    write_file(p, "x", 1);
    snprintf(rel, sizeof rel, "%s%sexefs/main.npdm", under, under[0] ? "/" : "");
    path_of(p, sizeof p, scenario, rel);
    write_file(p, "x", 1);
    snprintf(rel, sizeof rel, "%s%sromfs/region_common/a.bin", under, under[0] ? "/" : "");
    path_of(p, sizeof p, scenario, rel);
    write_file(p, "x", 1);
}

static void junk(const char *scenario) {  // files that have nothing to do with the game
    char p[1000];
    const char *names[] = {"notes.txt", "cover.jpg", "setup.exe", "Lockpick_RCM.bin", "readme.nfo", "sub/readme.md", "sub/deeper/data.bin"};
    for (int i = 0; i < 7; i++) { path_of(p, sizeof p, scenario, names[i]); write_file(p, "junk", 4); }
}

// ---- the first version's logic (launcher.mm before this change), for GAME_FIND_LEGACY=1 -------------------------------------------
static int ends_ext(const char *n, const char *e) {
    size_t a = strlen(n), b = strlen(e);
    if (a <= b) return 0;
    for (size_t i = 0; i < b; i++) if (tolower((unsigned char)n[a - b + i]) != e[i]) return 0;
    return 1;
}
static int isdir_(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISDIR(st.st_mode); }
static int isfile_(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISREG(st.st_mode); }
static void legacy_walk(const char *dir, int depth, GameFind *g) {
    if (depth > 4 || (g->exefs[0] && g->romfs[0]) || g->nsp[0]) return;
    char p[1000], q[1000];
    snprintf(p, sizeof p, "%s/main", dir), snprintf(q, sizeof q, "%s/main.npdm", dir);
    if (!g->exefs[0] && isfile_(p) && isfile_(q)) snprintf(g->exefs, sizeof g->exefs, "%s", dir);
    snprintf(p, sizeof p, "%s/region_common", dir);
    if (!g->romfs[0] && isdir_(p)) snprintf(g->romfs, sizeof g->romfs, "%s", dir);
    DIR *d = opendir(dir);
    if (!d) return;
    char *sub[256]; int ns = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        if (ends_ext(e->d_name, ".nsp")) { if (!g->nsp[0]) snprintf(g->nsp, sizeof g->nsp, "%s", p); continue; }
        if (ends_ext(e->d_name, ".xci") || ends_ext(e->d_name, ".nca") || ends_ext(e->d_name, ".nsz") || ends_ext(e->d_name, ".xcz")) g->unusable = 1;
        if (strcmp(e->d_name, "region_common") && isdir_(p) && ns < 256) sub[ns++] = strdup(p);
    }
    closedir(d);
    for (int i = 0; i < ns; i++) { legacy_walk(sub[i], depth + 1, g); free(sub[i]); }
}
static void find(const char *dir, GameFind *g) {
    if (!g_legacy) { game_find(dir, g_check, g); return; }
    memset(g, 0, sizeof *g);
    legacy_walk(dir, 0, g);
}

static int reject_badgame(const char *exefs, char *why, size_t n) {  // stands in for the launcher's build id check
    if (!strstr(exefs, "badgame")) return 1;
    snprintf(why, n, "an unsupported build of the game");
    return 0;
}

static int ends_with(const char *s, const char *suffix) {
    size_t a = strlen(s), b = strlen(suffix);
    return a >= b && !strcmp(s + a - b, suffix);
}

int main(int argc, char **argv) {
    if (argc < 2) { printf("usage: test_game_find <scratch dir>\n"); return 2; }
    snprintf(g_root, sizeof g_root, "%s", argv[1]);
    for (char *s = g_root; *s; s++) if (*s == '\\') *s = '/';
    g_legacy = getenv("GAME_FIND_LEGACY") != NULL;
    char p[1000], q[1000], text[4000];
    GameFind g;

    // A: one valid base NSP next to prod.keys and unrelated files
    path_of(p, sizeof p, "A", "Zelda [01002DA013484000][v0].nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "A", "prod.keys"); write_file(p, "header_key = 00", 15);
    junk("A");
    path_of(p, sizeof p, "A", ""); find(p, &g);
    CHECK(g.nsp[0] && ends_with(g.nsp, "Zelda [01002DA013484000][v0].nsp"), "A: picked '%s'", g.nsp);
    CHECK(!g.exefs[0] && !g.romfs[0], "A: no dump expected");

    // B: an extracted dump (exefs + romfs) with unrelated files, no NSP
    dump_files("B", "Game");
    junk("B");
    path_of(p, sizeof p, "B", ""); find(p, &g);
    CHECK(g.exefs[0] && g.romfs[0] && !g.nsp[0], "B: exefs '%s' romfs '%s' nsp '%s'", g.exefs, g.romfs, g.nsp);
    CHECK(ends_with(g.exefs, "/B/Game/exefs") && ends_with(g.romfs, "/B/Game/romfs"), "B: the folders that hold them: '%s' '%s'", g.exefs, g.romfs);

    // B2: the player picked the exefs's own folder, the romfs is next to it (one level up): found, and said so
    dump_files("B2", "Game");
    path_of(p, sizeof p, "B2", "Game/exefs"); find(p, &g);
    if (!g_legacy) {
        CHECK(g.exefs[0] && g.romfs[0] && g.from_parent, "B2: picked the exefs folder itself: exefs '%s' romfs '%s' parent %d", g.exefs, g.romfs, g.from_parent);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "folder above"), "B2: says the parent was searched:\n%s", text);
    }

    // B3: an exefs with no romfs anywhere (also not above): still reported as such, no false match
    path_of(p, sizeof p, "B3", "Only/exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B3", "Only/exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B3", "Only"); find(p, &g);
    CHECK(g.exefs[0] && !g.romfs[0] && !g.nsp[0] && !g.from_parent, "B3: exefs '%s' romfs '%s'", g.exefs, g.romfs);

    // B4: an earlier setup's extracted/ folder (a .nsp setup: exefs + romfs.bin + index.json, no romfs folder), picked
    // again after an update of SkywardRecomp (issue #30): the image is the romfs
    path_of(p, sizeof p, "B4", "data/extracted/exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B4", "data/extracted/exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B4", "data/extracted/romfs.bin"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B4", "data/extracted/index.json"); write_file(p, "{}", 2);
    path_of(p, sizeof p, "B4", "data"); find(p, &g);
    if (!g_legacy)
        CHECK(ends_with(g.exefs, "/B4/data/extracted/exefs") && ends_with(g.romfs, "/B4/data/extracted/romfs.bin") && !g.nsp[0],
              "B4: exefs '%s' romfs '%s'", g.exefs, g.romfs);
    // B5: a romfs.bin without its index.json is not the game's image (an unrelated file of that name)
    path_of(p, sizeof p, "B5", "x/exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B5", "x/exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B5", "x/romfs.bin"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B5", "x"); find(p, &g);
    CHECK(g.exefs[0] && !g.romfs[0], "B5: romfs '%s'", g.romfs);

    // B6: a romfs extracted without region_common (issues #94/#73: some unpackers never create that folder): the game's
    // sound bank marks the romfs instead
    path_of(p, sizeof p, "B6", "x/exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B6", "x/exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B6", "x/romfs/Sound/WZSound.brsar"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B6", "x"); find(p, &g);
    CHECK(g.exefs[0] && g.romfs[0] && !g.nsp[0], "B6: exefs '%s' romfs '%s'", g.exefs, g.romfs);
    CHECK(ends_with(g.exefs, "/B6/x/exefs") && ends_with(g.romfs, "/B6/x/romfs"), "B6: the folders that hold them: '%s' '%s'", g.exefs, g.romfs);

    // B7: an exefs and a romfs with neither marker (neither region_common nor the sound bank): still no false match
    path_of(p, sizeof p, "B7", "x/exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B7", "x/exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B7", "x/romfs/a.bin"); write_file(p, "x", 1);
    path_of(p, sizeof p, "B7", "x"); find(p, &g);
    CHECK(g.exefs[0] && !g.romfs[0], "B7: romfs '%s'", g.romfs);

    // C: several packages: update, DLC, another game, damaged one, and the base (named so the wrong ones sort and list first)
    path_of(p, sizeof p, "C", "a_update.nsp"); pfs0(p, UPDATE, 3, 0);
    path_of(p, sizeof p, "C", "b_dlc.nsp"); pfs0(p, DLC, 2, 0);
    path_of(p, sizeof p, "C", "c_other game.nsp"); pfs0(p, OTHER, 2, 0);
    path_of(p, sizeof p, "C", "d_broken.nsp"); write_file(p, "this is not a switch package at all", 36);
    path_of(p, sizeof p, "C", "e_cut.nsp"); pfs0(p, BASE, 4, 200);
    path_of(p, sizeof p, "C", "z_skyward base.nsp"); pfs0(p, BASE, 4, 0);
    junk("C");
    path_of(p, sizeof p, "C", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/C/z_skyward base.nsp"), "C: picked '%s' (update/DLC/other game/damaged must be skipped)", g.nsp);
    if (!g_legacy) {
        CHECK(g.nnotes == 4, "C: 4 skipped candidates explained (the update is used, not skipped), got %d", g.nnotes);
        CHECK(ends_with(g.update, "/C/a_update.nsp"), "C: the update package is picked with the base: '%s'", g.update);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "a_update.nsp") && strstr(text, "update package") && strstr(text, "applied over"), "C: says the update is applied:\n%s", text);
        CHECK(strstr(text, "d_broken.nsp") && strstr(text, "PFS0"), "C: says the broken file isn't a package:\n%s", text);
        CHECK(strstr(text, "e_cut.nsp") && strstr(text, "cut short"), "C: says the truncated file is cut short:\n%s", text);
    }

    // D: several equal base packages: always the same one (shallowest, then by name), whatever the directory order
    path_of(p, sizeof p, "D", "zz/deep.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "D", "b.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "D", "a.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "D", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/D/a.nsp"), "D: picked '%s'", g.nsp);
    if (!g_legacy) CHECK(g.nnotes == 2, "D: the two others are listed, got %d", g.nnotes);

    // E: the package is in a folder named for the game (like a download manager makes), below the picked one, among other games
    path_of(p, sizeof p, "E", "Other Game/other.nsp"); pfs0(p, OTHER, 2, 0);
    path_of(p, sizeof p, "E", "Skyward Sword HD (NSP) (Base Game)/Skyward [01002DA013484000][v0].nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "E", "Another/another.nsp"); pfs0(p, OTHER, 2, 0);
    path_of(p, sizeof p, "E", ""); find(p, &g);
    CHECK(strstr(g.nsp, "Skyward [01002DA013484000][v0].nsp") != NULL, "E: picked '%s'", g.nsp);

    // F: only invalid packages: nothing is picked and the reasons say why
    path_of(p, sizeof p, "F", "update.nsp"); pfs0(p, UPDATE, 3, 0);
    path_of(p, sizeof p, "F", "garbage.nsp"); write_file(p, "", 0);
    path_of(p, sizeof p, "F", "nocontent.nsp"); pfs0(p, NOCA, 2, 0);
    path_of(p, sizeof p, "F", ""); find(p, &g);
    CHECK(!g.nsp[0] && !g.update[0], "F: nothing valid, picked '%s' + update '%s' (an update alone is no game)", g.nsp, g.update);
    if (!g_legacy) {
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "update.nsp") && strstr(text, "garbage.nsp") && strstr(text, "nocontent.nsp"), "F: every file explained:\n%s", text);
        CHECK(strstr(text, "no game data"), "F: package without data:\n%s", text);
    }

    // X: decrypted packages (.dnsp) and cartridge images (.dxci) are packages too (issue #36), found like a .nsp / .xci
    path_of(p, sizeof p, "X_dnsp", "game.dnsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "X_dnsp", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/X_dnsp/game.dnsp"), "X: picked '%s'", g.nsp);
    path_of(p, sizeof p, "X_dxci", "game.dxci"); xci(p, 0);
    path_of(p, sizeof p, "X_dxci", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/X_dxci/game.dxci"), "X2: picked '%s'", g.nsp);

    // K: which packages need prod.keys: a decrypted .dnsp / .dxci doesn't (issue #36)
    CHECK(!game_package_needs_keys("Zelda [01002DA013484000][v0].dnsp"), "K: a .dnsp needs no keys");
    CHECK(!game_package_needs_keys("/games/Zelda.dxci"), "K: a .dxci needs no keys");
    CHECK(!game_package_needs_keys("ZELDA.DNSP") && !game_package_needs_keys("Zelda.DxCi"), "K: the extension's case doesn't matter");
    CHECK(game_package_needs_keys("Zelda [01002DA013484000][v0].nsp") && game_package_needs_keys("/games/Zelda.xci"), "K: a .nsp / .xci still needs keys");
    CHECK(game_package_needs_keys("Zelda.nsz") && game_package_needs_keys("Zelda.nca") && game_package_needs_keys("Zelda") && game_package_needs_keys("Zelda.dnsp.bak"),
          "K: other or no extension is treated as encrypted (the safe default)");

    // U: .nup packages (the NX Package format): unencrypted, so no keys; a base holding its update names itself as the update;
    // an update-only .nup goes with a .nup game only
    if (!g_legacy) {
        CHECK(!game_package_needs_keys("Zelda.nup") && !game_package_needs_keys("ZELDA.NUP"), "U: a .nup needs no keys");
        path_of(p, sizeof p, "U_both", "Skyward.nup"); nup(p, 2, K_BASE_UPD, T_TWO, 1, 0);
        path_of(p, sizeof p, "U_both", ""); find(p, &g);
        CHECK(ends_with(g.nsp, "/U_both/Skyward.nup"), "U: picked '%s'", g.nsp);
        CHECK(!strcmp(g.update, g.nsp), "U: the update is the same file: '%s'", g.update);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "also holds the update"), "U: says the file holds the update:\n%s", text);
        CHECK(game_nup_has_update(g.nsp) && !game_nup_has_update("/nowhere.nup"), "U: has_update");

        path_of(p, sizeof p, "U_base", "Skyward.nup"); nup(p, 1, K_BASE, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_base", ""); find(p, &g);
        CHECK(ends_with(g.nsp, "/U_base/Skyward.nup") && !g.update[0], "U: a base-only .nup: '%s' + update '%s'", g.nsp, g.update);
        path_of(p, sizeof p, "U_base", "Skyward.nup"); game_find(p, NULL, &g);
        CHECK(ends_with(g.nsp, "/U_base/Skyward.nup"), "U: the .nup given directly: '%s'", g.nsp);

        path_of(p, sizeof p, "U_split", "game.nup"); nup(p, 1, K_BASE, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_split", "update.nup"); nup(p, 1, K_UPD, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_split", ""); find(p, &g);
        CHECK(ends_with(g.nsp, "/U_split/game.nup") && ends_with(g.update, "/U_split/update.nup"), "U: split game and update: '%s' + '%s'", g.nsp, g.update);

        // a .nup update does not go with an .nsp game, nor an .nsp update with a .nup game
        path_of(p, sizeof p, "U_mixed", "game.nsp"); pfs0(p, BASE, 4, 0);
        path_of(p, sizeof p, "U_mixed", "update.nup"); nup(p, 1, K_UPD, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_mixed", ""); find(p, &g);
        CHECK(ends_with(g.nsp, "/U_mixed/game.nsp") && !g.update[0], "U: no .nup update for an .nsp game: '%s' + '%s'", g.nsp, g.update);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "update.nup") && strstr(text, "another format"), "U: says why the update was left out:\n%s", text);
        path_of(p, sizeof p, "U_mixed2", "game.nup"); nup(p, 1, K_BASE, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_mixed2", "update.nsp"); pfs0(p, UPDATE, 3, 0);
        path_of(p, sizeof p, "U_mixed2", ""); find(p, &g);
        CHECK(ends_with(g.nsp, "/U_mixed2/game.nup") && !g.update[0], "U: no .nsp update for a .nup game: '%s' + '%s'", g.nsp, g.update);

        // nothing usable: add-on, another game, an update alone, a base without its trees, a cut copy, a file that is no NUP
        path_of(p, sizeof p, "U_none", "dlc.nup"); nup(p, 1, K_ADDON, T_DLC, 1, 0);
        path_of(p, sizeof p, "U_none", "other.nup"); nup(p, 1, K_BASE, T_OTHER, 1, 0);
        path_of(p, sizeof p, "U_none", "update_only.nup"); nup(p, 1, K_UPD, T_ONE, 1, 0);
        path_of(p, sizeof p, "U_none", "notrees.nup"); nup(p, 1, K_BASE, T_ONE, 0, 0);
        path_of(p, sizeof p, "U_none", "cut.nup"); nup(p, 1, K_BASE, T_ONE, 1, 0x90);
        path_of(p, sizeof p, "U_none", "garbage.nup"); write_file(p, "this is not a package at all, it is long enough for a header...........................................................................................", 200);
        path_of(p, sizeof p, "U_none", ""); find(p, &g);
        CHECK(!g.nsp[0] && !g.update[0], "U: nothing usable, picked '%s' + '%s'", g.nsp, g.update);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "dlc.nup") && strstr(text, "DLC or an add-on"), "U: the add-on is explained:\n%s", text);
        CHECK(strstr(text, "other.nup") && strstr(text, "another game"), "U: the other game is explained:\n%s", text);
        CHECK(strstr(text, "update_only.nup") && strstr(text, "base game's package is needed"), "U: the lone update is explained:\n%s", text);
        CHECK(strstr(text, "notrees.nup") && strstr(text, "ExeFS and RomFS"), "U: the base without trees is explained:\n%s", text);
        CHECK(strstr(text, "cut.nup") && strstr(text, "cut short"), "U: the cut copy is explained:\n%s", text);
        CHECK(strstr(text, "garbage.nup") && strstr(text, "NUP header"), "U: the non-package is explained:\n%s", text);
    }

    // G: empty folder, and a folder of unrelated files only
    path_of(p, sizeof p, "G_empty", ""); mkdirs(p); find(p, &g);
    CHECK(!g.nsp[0] && !g.exefs[0] && !g.romfs[0] && !g.unusable, "G: empty folder finds nothing");
    junk("G_wrong");
    path_of(p, sizeof p, "G_wrong", ""); find(p, &g);
    CHECK(!g.nsp[0] && !g.exefs[0] && !g.romfs[0], "G: unrelated files find nothing");
    if (!g_legacy) {
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "no exefs + romfs folders and no usable .nsp") && strstr(text, "folders and"), "G: says what was searched:\n%s", text);
    }

    // H: a package without a ticket (its game can't be told without keys) is the fallback, a ticketed base beats it
    path_of(p, sizeof p, "H", "noticket.nsp"); pfs0(p, NOTIK, 2, 0);
    path_of(p, sizeof p, "H", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/H/noticket.nsp"), "H: ticketless package is used when nothing better: '%s'", g.nsp);
    path_of(p, sizeof p, "H", "zbase.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "H", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/H/zbase.nsp"), "H: the ticketed base wins over the ticketless one: '%s'", g.nsp);

    // I: upper-case extension, and the package itself passed as the "folder"
    path_of(p, sizeof p, "I", "GAME.NSP"); pfs0(p, BASE, 4, 0);
    path_of(q, sizeof q, "I", ""); find(q, &g);
    CHECK(ends_with(g.nsp, "/I/GAME.NSP"), "I: .NSP in capitals: '%s'", g.nsp);
    if (!g_legacy) { game_find(p, NULL, &g); CHECK(ends_with(g.nsp, "/I/GAME.NSP"), "I: package given directly: '%s'", g.nsp); }

    // J: a dump wins over a package next to it
    dump_files("J", "");
    path_of(p, sizeof p, "J", "extra.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "J", ""); find(p, &g);
    CHECK(g.exefs[0] && g.romfs[0], "J: the extracted files are found");

    // K: unsupported formats are flagged; a cartridge image (.xci) is a package like a .nsp (its game is only told when
    // it is opened), a damaged one is explained, and .nca/.nsz stay unusable
    path_of(p, sizeof p, "K", "game.nca"); write_file(p, "nca", 3);
    path_of(p, sizeof p, "K", "game.nsz"); write_file(p, "nsz", 3);
    path_of(p, sizeof p, "K", "bad.xci"); write_file(p, "xci", 3);
    path_of(p, sizeof p, "K", "cartridge.xci"); xci(p, 0);
    path_of(p, sizeof p, "K", ""); find(p, &g);
    if (g_legacy) CHECK(g.unusable && !g.nsp[0], "K (legacy): everything is flagged, nothing picked");
    else {
        CHECK(g.unusable && ends_with(g.nsp, "/K/cartridge.xci"), "K: .nca/.nsz flagged, the .xci picked: '%s'", g.nsp);
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "bad.xci") && strstr(text, "not a cartridge image"), "K: a damaged .xci is explained:\n%s", text);
        path_of(p, sizeof p, "K", "cartridge.xci"); game_find(p, NULL, &g);  // (given directly, as the .nsp in I)
        CHECK(ends_with(g.nsp, "/K/cartridge.xci"), "K: the .xci given directly: '%s'", g.nsp);
        path_of(p, sizeof p, "K", "keyed.xci"); xci(p, 1); game_find(p, NULL, &g);  // (the key-area layout is a cartridge image too)
        CHECK(ends_with(g.nsp, "/K/keyed.xci"), "K: the .xci with a key area: '%s'", g.nsp);
    }

    // L: a package in a folder deeper than the search goes (5 levels) is not found, and a huge tree stops (no crash)
    path_of(p, sizeof p, "L", "1/2/3/4/5/6/deep.nsp"); pfs0(p, BASE, 4, 0);
    path_of(p, sizeof p, "L", ""); find(p, &g);
    CHECK(!g.nsp[0], "L: too deep is not searched: '%s'", g.nsp);

    // M: another game's (or an unsupported version's) dump sits next to the right package: the package is used, the dump is explained
    //    (this is how the real feedback folder looks: dumps of other games next to the .nsp)
    dump_files("M", "badgame");
    path_of(p, sizeof p, "M", "Skyward/skyward.nsp"); pfs0(p, BASE, 4, 0);
    g_check = reject_badgame;
    path_of(p, sizeof p, "M", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/M/Skyward/skyward.nsp") && !g.exefs[0], "M: nsp '%s' exefs '%s'", g.nsp, g.exefs);
    if (!g_legacy) {
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "unsupported build"), "M: says why the dump was skipped:\n%s", text);
    }
    // ... and a good dump beside the bad one is used, paired with the romfs next to it
    dump_files("M", "good");
    path_of(p, sizeof p, "M", ""); find(p, &g);
    CHECK(strstr(g.exefs, "/M/good/exefs") && strstr(g.romfs, "/M/good/romfs"), "M: good dump: '%s' '%s'", g.exefs, g.romfs);
    g_check = NULL;

    // N: no ticket: the file name's title id decides what it can (another game's is skipped, the base game's beats an unnamed one)
    path_of(p, sizeof p, "N", "a_unnamed.nsp"); pfs0(p, NOTIK, 2, 0);
    path_of(p, sizeof p, "N", "b_other [0100F43008C44800][v0].nsp"); pfs0(p, NOTIK, 2, 0);
    path_of(p, sizeof p, "N", "c_base [01002DA013484000][v0].nsp"); pfs0(p, NOTIK, 2, 0);
    path_of(p, sizeof p, "N", ""); find(p, &g);
    CHECK(ends_with(g.nsp, "/N/c_base [01002DA013484000][v0].nsp"), "N: picked '%s'", g.nsp);

    // O: exefs without romfs: nothing usable, and it says so
    path_of(p, sizeof p, "O", "exefs/main"); write_file(p, "x", 1);
    path_of(p, sizeof p, "O", "exefs/main.npdm"); write_file(p, "x", 1);
    path_of(p, sizeof p, "O", ""); find(p, &g);
    CHECK(g.exefs[0] && !g.romfs[0] && !g.nsp[0], "O: exefs only");
    if (!g_legacy) {
        game_find_describe(&g, text, sizeof text);
        CHECK(strstr(text, "no romfs folder"), "O: says romfs is missing:\n%s", text);
    }

    // P: seeded property test over randomized layouts (issues #94/#73 generalized). The hand-written B6/B7 cases
    // pin two layouts; this sweeps 128 layouts — exefs present or not, romfs marker none / region_common /
    // Sound/WZSound.brsar / both, plus random unrelated noise — and checks the invariants that must hold for
    // every layout: a marker pairs the dump, no marker never invents a romfs, and the pick is deterministic.
    if (!g_legacy) {
        unsigned rng = 0x2545F491u;
        for (int iter = 0; iter < 128; iter++) {
            rng = rng * 1664525u + 1013904223u; const int has_exefs = (rng >> 16) & 1;
            rng = rng * 1664525u + 1013904223u; const int marker = (rng >> 16) & 3;
            rng = rng * 1664525u + 1013904223u; const int noise = (rng >> 16) % 6;
            char scen[16];
            snprintf(scen, sizeof scen, "P%03d", iter);
            if (has_exefs) {
                path_of(p, sizeof p, scen, "exefs/main"); write_file(p, "x", 1);
                path_of(p, sizeof p, scen, "exefs/main.npdm"); write_file(p, "x", 1);
            }
            path_of(p, sizeof p, scen, "romfs/a.bin"); write_file(p, "x", 1);
            if (marker & 1) { path_of(p, sizeof p, scen, "romfs/region_common/a.bin"); write_file(p, "x", 1); }
            if (marker & 2) { path_of(p, sizeof p, scen, "romfs/Sound/WZSound.brsar"); write_file(p, "x", 1); }
            for (int k = 0; k < noise; k++) {
                char rel[64];
                snprintf(rel, sizeof rel, "noise%d/junk%d.txt", k, iter);
                path_of(p, sizeof p, scen, rel); write_file(p, "junk", 4);
            }
            path_of(p, sizeof p, scen, ""); find(p, &g);
            GameFind again;
            find(p, &again);
            CHECK(!strcmp(g.exefs, again.exefs) && !strcmp(g.romfs, again.romfs) && !strcmp(g.nsp, again.nsp),
                  "P%d: the pick is deterministic", iter);
            if (has_exefs && marker)
                CHECK(ends_with(g.exefs, "/exefs") && ends_with(g.romfs, "/romfs"),
                      "P%d: exefs+marker %d pair the dump (exefs '%s' romfs '%s')", iter, marker, g.exefs, g.romfs);
            else if (has_exefs)
                CHECK(ends_with(g.exefs, "/exefs") && !g.romfs[0], "P%d: no marker, no romfs invented (romfs '%s')", iter, g.romfs);
            else
                CHECK(!g.exefs[0] && !g.romfs[0], "P%d: a romfs marker alone is not a dump (exefs '%s' romfs '%s')", iter, g.exefs, g.romfs);
        }
    }

    printf("%d checks, %d failed\n", g_checks, g_fail);
    if (!g_fail) printf("all checks passed\n");
    return g_fail != 0;
}
