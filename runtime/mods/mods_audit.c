// Static health audit for an installed mod: structural checks that catch a broken mod without running the game,
// plus a player-set "Tested" flag (a marker file beside the manifest). The launcher's Mods page shows the verdict
// and the tested flag; a broken mod is red, a warning yellow, OK green.
#include "mods_audit.h"

#include <dirent.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <unistd.h>

#ifdef _WIN32
#include <direct.h>
#define MKDIR(p) _mkdir(p)
#else
#define MKDIR(p) mkdir(p, 0755)
#endif

#define TITLE_ID "01002DA013484000"
#define MAX_DEPTH 10
#define TINY_ARCHIVE_BYTES 128

static bool is_dir(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISDIR(st.st_mode); }
static bool is_file(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISREG(st.st_mode); }

// The first directory of a mod's files: <root>/mods/<name>/romfs (or the Atmosphere layout inside it), or a code mod's
// exefs under <root>/mods/<name>/ or <root>/load/<title_id>/<name>/.
static bool mod_roots(const char *root, const char *name, char roots[8][1100], int *n) {
    *n = 0;
    char base[1100];
    // an installed-but-disabled mod's folder is prefixed off_ (mods_name_disabled)
    char name2[192];
    snprintf(name2, sizeof name2, "off_%s", name);
    for (int v = 0; v < 3; v++) {
        const char *nm;
        if (v == 0) nm = name;
        else if (v == 1) nm = name2;
        else {
            snprintf(name2, sizeof name2, "%s.disabled", name);  // legacy/manual disabled install
            nm = name2;
        }
        snprintf(base, sizeof base, "%s/mods/%s", root, nm);
        char p[1200];
        snprintf(p, sizeof p, "%s/romfs", base);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        snprintf(p, sizeof p, "%s/atmosphere/contents/%s/romfs", base, TITLE_ID);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        snprintf(p, sizeof p, "%s/exefs", base);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        snprintf(base, sizeof base, "%s/load/%s/%s", root, TITLE_ID, nm);
        snprintf(p, sizeof p, "%s/romfs", base);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        snprintf(p, sizeof p, "%s/atmosphere/contents/%s/romfs", base, TITLE_ID);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        snprintf(p, sizeof p, "%s/exefs", base);
        if (is_dir(p)) snprintf(roots[(*n)++], 1100, "%s", p);
        if (*n) return true;
    }
    return false;
}

typedef struct { int files, empty, tiny, archives, repaired; uint64_t bytes; } Stats;
static void walk(const char *dir, int depth, Stats *st) {
    if (depth > MAX_DEPTH) return;
    DIR *d = opendir(dir);
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char p[1400];
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        struct stat sb;
        if (stat(p, &sb)) continue;
        if (S_ISDIR(sb.st_mode)) { walk(p, depth + 1, st); continue; }
        if (!S_ISREG(sb.st_mode)) continue;
        const char *ext = strrchr(e->d_name, '.');
        if (ext && !strcmp(ext, ".bak-linkle")) { st->repaired++; continue; }  // the model repair's backup (linkle_repair.c)
        st->files++;
        st->bytes += (uint64_t)sb.st_size;
        if (sb.st_size == 0) st->empty++;
        {
            size_t n = strlen(e->d_name);
            if ((n > 7 && !strcmp(e->d_name + n - 7, ".arc.LZ")) || (n > 4 && !strcmp(e->d_name + n - 4, ".arc")))
                st->archives++;
        }
        if (sb.st_size < TINY_ARCHIVE_BYTES) {
            size_t n = strlen(e->d_name);
            if (n > 7 && !strcmp(e->d_name + n - 7, ".arc.LZ")) st->tiny++;
            else if (n > 4 && !strcmp(e->d_name + n - 4, ".arc")) st->tiny++;
        }
    }
    closedir(d);
}

static void ensure_parent_dir(const char *path);  // defined with the tested-flag helpers below

// ---- curator layer -------------------------------------------------------
// Cheap checks in C (structure/conflicts) plus the deep verdict written by `skytools mods-audit` (entry-level/TEX0 evidence,
// kept in Rust). `manifests/<name>.audit` starts with "BROKEN <reason>" / "WARN <reason>" / "OK ...". Deep sidecars carry
// the archive fingerprint and audit time; this UI reader stays cheap and never hashes large texture packs on the render thread.
static void manifest_path(const char *root, const char *name, const char *ext, char *out, size_t n) {
    snprintf(out, n, "%s/mods/manifests/%s.%s", root, name, ext);
}

// Up to max_paths relative paths from a manifest .files list into buf (rows of 512). -1: no list.
static int load_file_list(const char *path, char *buf, int max_paths) {
    FILE *f = fopen(path, "rb");
    if (!f) return -1;
    int count = 0;
    char line[1024];
    while (count < max_paths && fgets(line, sizeof line, f)) {
        size_t l = strlen(line);
        while (l && (line[l - 1] == '\n' || line[l - 1] == '\r' || line[l - 1] == ' ')) line[--l] = 0;
        if (!l) continue;
        snprintf(buf + (size_t)count * 512, 512, "%s", line);
        count++;
    }
    fclose(f);
    return count;
}

static bool mod_enabled(const char *root, const char *name) {
    char p[1400];
    manifest_path(root, name, "txt", p, sizeof p);
    FILE *f = fopen(p, "rb");
    if (!f) return false;
    char line[256];
    bool on = false;
    while (fgets(line, sizeof line, f))
        if (!strncmp(line, "enabled=1", 9)) { on = true; break; }
    fclose(f);
    return on;
}

// (as mods_install.c same_file: a packed and an unpacked copy of one archive are the same file to the game)
static bool same_file(const char *a, const char *b) {
    size_t n = strlen(a), m = strlen(b);
    if (n > 3 && !strcmp(a + n - 3, ".LZ")) n -= 3;
    if (m > 3 && !strcmp(b + m - 3, ".LZ")) m -= 3;
    return n == m && !strncasecmp(a, b, n);
}

// Another enabled mod replacing the same file(s): only load order decides whose copy the game reads.
static bool find_conflict(const char *root, const char *name, const char *mine, int n_mine, char *other, size_t other_n) {
    char dir[1400];
    snprintf(dir, sizeof dir, "%s/mods/manifests", root);
    DIR *d = opendir(dir);
    if (!d) return false;
    char *theirs = (char *)malloc(2048 * 512);
    if (!theirs) { closedir(d); return false; }
    bool hit = false;
    struct dirent *e;
    while (!hit && (e = readdir(d))) {
        size_t l = strlen(e->d_name);
        if (l < 5 || strcmp(e->d_name + l - 4, ".txt")) continue;
        char other_name[256];
        size_t k = l - 4;
        if (k >= sizeof other_name) continue;
        memcpy(other_name, e->d_name, k);
        other_name[k] = 0;
        if (!strcmp(other_name, name) || !mod_enabled(root, other_name)) continue;
        char p[1400];
        manifest_path(root, other_name, "files", p, sizeof p);
        int n_theirs = load_file_list(p, theirs, 2048);
        for (int i = 0; i < n_mine && !hit; i++)
            for (int j = 0; j < n_theirs; j++)
                if (same_file(mine + (size_t)i * 512, theirs + (size_t)j * 512)) {
                    snprintf(other, other_n, "%s", other_name);
                    hit = true;
                    break;
                }
    }
    free(theirs);
    closedir(d);
    return hit;
}

// The deep-audit sidecar verdict, or -1 when there is none. note receives the reason text.
static int curator_verdict(const char *root, const char *name, char *note, size_t note_n) {
    char p[1400];
    manifest_path(root, name, "audit", p, sizeof p);
    FILE *f = fopen(p, "rb");
    if (!f) return -1;
    char line[512];
    bool got = fgets(line, sizeof line, f) != NULL;
    fclose(f);
    if (!got) return -1;
    size_t l = strlen(line);
    while (l && (line[l - 1] == '\n' || line[l - 1] == '\r')) line[--l] = 0;
    int v = -1;
    const char *rest = line;
    if (!strncmp(line, "BROKEN ", 7)) { v = MODS_AUDIT_BROKEN; rest = line + 7; }
    else if (!strncmp(line, "WARN ", 5)) { v = MODS_AUDIT_WARN; rest = line + 5; }
    else if (!strcmp(line, "OK") || !strncmp(line, "OK ", 3)) { v = MODS_AUDIT_OK; rest = line + 2; if (*rest == ' ') rest++; }
    if (v < 0) return -1;
    // "<archive>: <finding>": void once the model repair rewrote that archive (its backup is beside it) after the audit
    const char *colon = strstr(rest, ": ");
    struct stat audited, now;
    if (colon && !stat(p, &audited)) {
        char roots[8][1100], file[1700];
        int n = 0;
        mod_roots(root, name, roots, &n);
        for (int i = 0; i < n; i++) {
            snprintf(file, sizeof file, "%s/%.*s", roots[i], (int)(colon - rest), rest);
            bool newer = !stat(file, &now) && now.st_mtime > audited.st_mtime;
            snprintf(file + strlen(file), sizeof file - strlen(file), ".bak-linkle");
            if (newer && is_file(file)) return -1;
        }
    }
    snprintf(note, note_n, "%s", rest);
    return v;
}

int mods_audit_mod(const char *root, const char *name, char *note, size_t note_n) {
    if (note_n) note[0] = 0;
    char roots[8][1100];
    int n = 0;
    if (!mod_roots(root, name, roots, &n)) {
        snprintf(note, note_n, "no romfs or exefs folder found");
        return MODS_AUDIT_BROKEN;
    }
    Stats st = {0};
    char exefs[1100] = "";
    for (int i = 0; i < n; i++) {
        walk(roots[i], 0, &st);
        size_t l = strlen(roots[i]);
        if (l >= 7 && !strcmp(roots[i] + l - 7, "/exefs")) snprintf(exefs, sizeof exefs, "%s", roots[i]);
    }
    if (!st.files) { snprintf(note, note_n, "empty mod folder"); return MODS_AUDIT_BROKEN; }
    if (st.empty) { snprintf(note, note_n, "%d empty file(s): the game reads zeros there", st.empty); return MODS_AUDIT_BROKEN; }
    // Deep verdict from skytools mods-audit: entry-level proof (a texture entry the mod's archive lacks,
    // an unreadable TEX0) outranks every structural warning below.
    char cnote[200] = "";
    int cv = curator_verdict(root, name, cnote, sizeof cnote);
    if (cv == MODS_AUDIT_BROKEN) { snprintf(note, note_n, "%s", cnote); return MODS_AUDIT_BROKEN; }
    char best[200] = "";
    int verdict = MODS_AUDIT_OK;
    if (st.tiny) {
        verdict = MODS_AUDIT_WARN;
        snprintf(best, sizeof best, "%d archive file(s) unusually small (under %d bytes): check the mod",
                 st.tiny, (int)TINY_ARCHIVE_BYTES);
    }
    // Manifest-based curator checks: conflict with another enabled mod, and files changed since last audit.
    char *mine = (char *)malloc(2048 * 512);
    if (mine) {
        char p[1400];
        manifest_path(root, name, "files", p, sizeof p);
        int n_mine = load_file_list(p, mine, 2048);
        if (n_mine >= 0) {
            if (verdict == MODS_AUDIT_OK) {
                char other[256] = "";
                if (find_conflict(root, name, mine, n_mine, other, sizeof other)) {
                    verdict = MODS_AUDIT_WARN;
                    snprintf(best, sizeof best, "conflicts with %s: both replace the same file(s) (load order decides)", other);
                }
            }

        }
        free(mine);
    }
    // A whole-archive replacement can be structurally sound and still need a visual check for
    // game-version compatibility. Pipit's missing head texture is a reported case, but archive-size
    // changes alone do not establish its cause. Not said of a mod the model repair has fixed for this game.
    if (verdict == MODS_AUDIT_OK && !st.repaired && st.archives == st.files && st.files <= 3 && st.bytes >= (1u << 20)) {
        verdict = MODS_AUDIT_WARN;
        snprintf(best, sizeof best, "whole-archive replacement (%d file%s, %.1f MB): may not match this game version - visual check / skytools mods-audit",
                 st.files, st.files == 1 ? "" : "s", (double)st.bytes / (1 << 20));
    }
    if (exefs[0]) {
        char p[1200];
        int missing = 0;
        const char *need[] = {"main", "sdk", NULL};
        for (int i = 0; i < 2; i++) {
            snprintf(p, sizeof p, "%s/%s", exefs, need[i]);
            if (!is_file(p)) missing++;
        }
        if (missing) { snprintf(note, note_n, "code mod missing %d of main/sdk", missing); return MODS_AUDIT_BROKEN; }
    }
    if (cv == MODS_AUDIT_WARN) {
        if (verdict == MODS_AUDIT_OK) verdict = MODS_AUDIT_WARN;
        if (cnote[0]) {
            if (best[0]) {
                size_t used = strlen(best);
                snprintf(best + used, sizeof best - used, "; %.160s", cnote);
            } else snprintf(best, sizeof best, "%s", cnote);
        }
    }
    if (verdict == MODS_AUDIT_OK && st.repaired) snprintf(best, sizeof best, "Model fixed for this game");
    snprintf(note, note_n, "%s", best);
    return verdict;
}
