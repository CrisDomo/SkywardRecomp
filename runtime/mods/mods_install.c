// Staging -> installed mod mapper. A mod is an Eden/yuzu pack at <data>/load/01002DA013484000/<name>/romfs (texture packs go to <data>/textures); this file
// only places files there, records what it placed in a manifest, and can undo or disable that placement.
#include "mods_install.h"
#include "linkle_repair.h"  // install-time character model repair (no-op for a sound mod)

#include "../codemods.h"
#include "../nvn/texpack_packs.h"  // png_dims: the VRAM estimate reads IHDRs, never decodes
#include "platform.h"

#include <dirent.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>  // strcasecmp (the romfs folder name is matched case-insensitively)
#include <sys/stat.h>
#include <time.h>

#define P 1024
#define MAX_DEPTH 16
#define MAX_COPY_BYTES (8ull << 30)
#define MAX_COPY_FILES 100000
#define MAX_TEXTURES 4096

static bool is_file(const char *p);
static bool is_dir(const char *p);
static bool has_code(const char *root, const ModsInstalled *m);
static bool code_exefs_dir(const char *root, const char *name, char *out, size_t n);
bool mods_order_move(const char *root, const char *name, int dir);

#define MOD_LOAD_DIR "load/01002DA013484000"
#define MOD_ORDER_MAX 128

static void mod_dir(const char *root, const char *name, int off, char *out, size_t n) {
    snprintf(out, n, "%s/" MOD_LOAD_DIR "/%s%s", root, off ? "off_" : "", name);
}

static void walk_paths(const char *base, const char *rel, FILE *f, int depth, int *count) {
    if (depth > 16 || *count >= 4096) return;
    char dir[P];
    snprintf(dir, sizeof dir, "%s/%s", base, rel);
    DIR *d = opendir(dir);
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d)) && *count < 4096) {
        if (e->d_name[0] == '.') continue;
        char child[P], next[P];
        snprintf(child, sizeof child, "%s/%s", dir, e->d_name);
        snprintf(next, sizeof next, "%s%s%s", rel, *rel ? "/" : "", e->d_name);
        struct stat sb;
        if (stat(child, &sb)) continue;
        if (S_ISDIR(sb.st_mode)) walk_paths(base, next, f, depth + 1, count);
        else if (S_ISREG(sb.st_mode)) fprintf(f, "%s\n", next), (*count)++;
    }
    closedir(d);
}

static void record_files(const char *root, const char *name) {
    char side[P], dir[P], romfs[P];
    snprintf(side, sizeof side, "%s/mods/manifests/%s.files", root, name);
    mod_dir(root, name, 0, dir, sizeof dir);
    snprintf(romfs, sizeof romfs, "%s/romfs", dir);
    if (!is_dir(romfs)) {  // a turned-off mod sits in off_<name>: list it from there, not as an empty mod
        mod_dir(root, name, 1, dir, sizeof dir);
        snprintf(romfs, sizeof romfs, "%s/romfs", dir);
    }
    FILE *f = fopen(side, "wb");
    if (!f) return;
    int count = 0;
    walk_paths(romfs, "", f, 0, &count);
    fclose(f);
}

static bool has_files_sidecar(const char *root, const char *name) {
    char side[P];
    snprintf(side, sizeof side, "%s/mods/manifests/%s.files", root, name);
    struct stat st;  // an empty list is one written before the files were there: list again
    return is_file(side) && !stat(side, &st) && st.st_size > 0;
}


#ifdef _WIN32
#define MKDIR(path) mkdir(path, 0755)  // platform/win_compat.h maps this to _mkdir
#else
#define MKDIR(path) mkdir(path, 0755)
#endif

static char *dupstr(const char *s) {
    size_t n = strlen(s) + 1;
    char *d = (char *)malloc(n);
    if (d) memcpy(d, s, n);
    return d;
}

// One line of a newline list (LF, CRLF tolerated), NULL at the end.
static char *next_line(char **p) {
    char *s = *p;
    if (!s || !*s) return NULL;
    char *nl = strpbrk(s, "\r\n");
    if (nl) {
        *nl = 0;
        *p = nl + 1;
    } else {
        *p = s + strlen(s);
    }
    return s;
}

// The texture files found in a staging tree: basename (what lands in textures/) and where it was found.
typedef struct {
    char **names;
    char **paths;
    int n, cap;
    bool overflow;  // more than MAX_TEXTURES matching files
} Names;

static bool names_have(const Names *names, const char *base) {
    for (int i = 0; i < names->n; i++)
        if (!strcmp(names->names[i], base)) return true;
    return false;
}

static void names_free(Names *names) {
    for (int i = 0; i < names->n; i++) free(names->names[i]), free(names->paths[i]);
    free(names->names), free(names->paths);
    memset(names, 0, sizeof *names);
}

static bool names_add(Names *names, const char *base, const char *path) {
    if (names->n >= MAX_TEXTURES) {
        names->overflow = true;
        return true;
    }
    if (names->n == names->cap) {
        int cap = names->cap ? names->cap * 2 : 64;
        char **nn = (char **)realloc(names->names, (size_t)cap * sizeof *nn);
        if (!nn) return false;
        names->names = nn;
        char **pp = (char **)realloc(names->paths, (size_t)cap * sizeof *pp);
        if (!pp) return false;
        names->paths = pp;
        names->cap = cap;
    }
    char *n = dupstr(base);
    if (!n) return false;
    char *p = dupstr(path);
    if (!p) {
        free(n);
        return false;
    }
    names->names[names->n] = n, names->paths[names->n] = p, names->n++;
    return true;
}

// The .files sidecar is the one file list for every mod type: one path per line.
static char *read_file_list(const char *root, const char *name) {
    char side[P];
    snprintf(side, sizeof side, "%s/mods/manifests/%s.files", root, name);
    FILE *f = fopen(side, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END)) {
        fclose(f);
        return NULL;
    }
    long size = ftell(f);
    if (size < 0) {
        fclose(f);
        return NULL;
    }
    rewind(f);
    char *buf = (char *)malloc((size_t)size + 1);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    size_t got = fread(buf, 1, (size_t)size, f);
    fclose(f);
    buf[got] = 0;
    return buf;
}

static bool write_file_list(const char *root, const char *name, const char *data) {
    char side[P], tmp[P + 8];
    snprintf(side, sizeof side, "%s/mods/manifests/%s.files", root, name);
    snprintf(tmp, sizeof tmp, "%s.tmp", side);
    FILE *f = fopen(tmp, "wb");
    if (!f) return false;
    bool ok = fputs(data, f) >= 0 && !ferror(f);
    if (fclose(f)) ok = false;
    if (!ok) {
        remove(tmp);
        return false;
    }
    remove(side);  // Windows' rename won't replace a file that exists
    if (rename(tmp, side)) {
        remove(tmp);
        return false;
    }
    return true;
}

static void remove_file_list(const char *root, const char *name) {
    char side[P];
    snprintf(side, sizeof side, "%s/mods/manifests/%s.files", root, name);
    remove(side);
}

// Old manifests kept the texture basenames inline, joined by ';'. The sidecar replaces that list.
static void migrate_inline_files(const char *root, const char *name, const char *legacy) {
    if (!legacy || !*legacy || has_files_sidecar(root, name)) return;
    size_t n = strlen(legacy);
    char *lines = (char *)malloc(n + 2);
    if (!lines) return;
    for (size_t i = 0; i < n; i++) lines[i] = legacy[i] == ';' ? '\n' : legacy[i];
    lines[n] = 0;
    write_file_list(root, name, lines);
    free(lines);
}

static bool list_has(const char *list, const char *name) {
    if (!list) return false;
    const char *p = list;
    while (*p) {
        const char *end = strchr(p, '\n');
        size_t n = end ? (size_t)(end - p) : strlen(p);
        if (n && p[n - 1] == '\r') n--;
        if (n == strlen(name) && !strncmp(p, name, n)) return true;
        if (!end) break;
        p = end + 1;
    }
    return false;
}

// A set of basenames another texture mod owns; a reinstall never touches those.
typedef struct {
    char **v;
    int n, cap;
} NameSet;

static bool nameset_add(NameSet *set, const char *name) {
    if (!*name) return true;
    if (set->n == set->cap) {
        int cap = set->cap ? set->cap * 2 : 128;
        char **v = (char **)realloc(set->v, (size_t)cap * sizeof *v);
        if (!v) return false;
        set->v = v, set->cap = cap;
    }
    char *d = dupstr(name);
    if (!d) return false;
    set->v[set->n++] = d;
    return true;
}

static bool nameset_has(const NameSet *set, const char *name) {
    for (int i = 0; i < set->n; i++)
        if (!strcmp(set->v[i], name)) return true;
    return false;
}

static void nameset_free(NameSet *set) {
    for (int i = 0; i < set->n; i++) free(set->v[i]);
    free(set->v);
    memset(set, 0, sizeof *set);
}

// One stat per listed file (one IHDR read per .png too). files_n/bytes feed the installed list; disk/vram feed the
// Textures page's size line. The listed name is a basename for texture mods and a path for romfs mods.
static void pack_files_walk(const char *root, const char *name, bool enabled, int *files_n, uint64_t *disk,
                            uint64_t *vram) {
    char *list = read_file_list(root, name);
    if (!list) return;
    char dir[P];
    if (enabled) snprintf(dir, sizeof dir, "%s/textures", root);
    else snprintf(dir, sizeof dir, "%s/mods/off_%s", root, name);
    char *p = list, *line;
    while ((line = next_line(&p))) {
        if (!*line) continue;
        char file[P];
        struct stat sb;
        snprintf(file, sizeof file, "%s/%s", dir, line);
        if (stat(file, &sb) || !S_ISREG(sb.st_mode)) continue;
        if (files_n) (*files_n)++;
        if (disk) *disk += (uint64_t)sb.st_size;
        if (vram) {
            size_t n = strlen(line);
            if (n > 4 && !strcasecmp(line + n - 4, ".png")) {
                uint32_t w = 0, h = 0;
                if (texpack_packs_png_dims(file, &w, &h)) *vram += (uint64_t)w * h * 4;
            }
        }
    }
    free(list);
}

// files_n and bytes for a texture pack: one stat per listed file, in the folder its on/off state keeps it.
static void texture_stats(const char *root, ModsInstalled *m) {
    if (m->type != MODS_TYPE_TEXTURES) return;
    pack_files_walk(root, m->name, m->enabled, &m->files_n, &m->bytes, NULL);
}

bool mods_name_disabled(const char *name) { return name && !strncmp(name, "off_", 4); }

static void join(char *out, size_t n, const char *a, const char *b) {
    snprintf(out, n, "%s/%s", a, b);
}

static int mkdirs(const char *path) {
    char p[P];
    snprintf(p, sizeof p, "%s", path);
    for (char *c = p + 1; *c; c++) {
        if (*c != '/' && *c != '\\') continue;
        if (c > p && (c[-1] == ':' || c[-1] == '/' || c[-1] == '\\')) continue;
        char was = *c;
        *c = 0;
        int bad = MKDIR(p) && errno != EEXIST;
        *c = was;
        if (bad) return -1;
    }
    size_t n = strlen(p);
    while (n > 1 && (p[n - 1] == '/' || p[n - 1] == '\\')) p[--n] = 0;
    return MKDIR(p) && errno != EEXIST ? -1 : 0;
}

static bool is_dir(const char *p) {
    struct stat st;
    return stat(p, &st) == 0 && S_ISDIR(st.st_mode);
}
static bool is_file(const char *p) {
    struct stat st;
    return stat(p, &st) == 0 && S_ISREG(st.st_mode);
}

static void safe_name(const char *title, int source_id, char *out, size_t n) {
    char part[80];
    size_t k = 0;
    for (const char *c = title; *c && k < sizeof part - 1; c++) {
        char ch = *c;
        if (ch >= 'A' && ch <= 'Z') ch += 32;
        if ((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9')) part[k++] = ch;
        else if (ch && k && part[k - 1] != '-' && k < sizeof part - 2) part[k++] = '-';
    }
    while (k && part[k - 1] == '-') k--;
    part[k] = 0;
    if (!*part) snprintf(part, sizeof part, "mod");
    snprintf(out, n, "%d-%s", source_id, part);
}

static bool copy_file(const char *src, const char *dst, uint64_t *total) {
    FILE *in = fopen(src, "rb"), *out = NULL;
    char buf[65536];
    bool ok = false;
    if (!in) goto done;
    out = fopen(dst, "wb");
    if (!out) goto done;
    size_t got;
    while ((got = fread(buf, 1, sizeof buf, in)) > 0) {
        if (*total + got > MAX_COPY_BYTES) goto done;
        if (fwrite(buf, 1, got, out) != got) goto done;
        *total += got;
    }
    ok = !ferror(in);
done:
    if (in) fclose(in);
    if (out) fclose(out);
    if (!ok) remove(dst);
    return ok;
}

// copy_tree's file count includes folders, so a romfs of empty folders (a mod whose real file is a separate download)
// would pass for a mod; this asks for a real file.
static bool has_any_file(const char *dir, int depth) {
    DIR *d = depth > MAX_DEPTH ? NULL : opendir(dir);
    if (!d) return false;
    struct dirent *e;
    bool found = false;
    while (!found && (e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char s[P];
        join(s, sizeof s, dir, e->d_name);
        found = is_dir(s) ? has_any_file(s, depth + 1) : is_file(s);
    }
    closedir(d);
    return found;
}

static bool copy_tree(const char *src, const char *dst, uint64_t *total, int *files, int depth, char *err,
                      size_t err_size) {
    if (depth > MAX_DEPTH || ++*files > MAX_COPY_FILES) {
        snprintf(err, err_size, "this mod has too many files");
        return false;
    }
    if (mkdirs(dst)) {
        snprintf(err, err_size, "the mod files couldn't be written");
        return false;
    }
    DIR *d = opendir(src);
    if (!d) {
        snprintf(err, err_size, "this mod's files couldn't be read");
        return false;
    }
    struct dirent *e;
    bool ok = true;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char s[P], t[P];
        join(s, sizeof s, src, e->d_name);
        join(t, sizeof t, dst, e->d_name);
        if (is_dir(s)) ok = copy_tree(s, t, total, files, depth + 1, err, err_size);
        else if (is_file(s)) ok = copy_file(s, t, total);
        else continue;  // links and special files are not mod files
        if (!ok) {
            if (!err[0]) snprintf(err, err_size, "the mod files couldn't be written");
            break;
        }
    }
    closedir(d);
    return ok;
}

// The last resort: a zip that wraps its files in folders of its own (<Mod>/<Sub>/romfs, seen on GameBanana). Find the
// romfs folder by name, the way the emulators do (yuzu's FindSubdirectoryCaseless), up to four folders deep (a yuzu
// package is yuzu/load/<title id>/<Mod>/romfs).
static bool find_romfs_dir(const char *dir, int depth, char *out, size_t n) {
    if (depth > 4) return false;
    DIR *d = opendir(dir);
    if (!d) return false;
    bool found = false;
    struct dirent *e;
    while (!found && (e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char p[P];
        join(p, sizeof p, dir, e->d_name);
        if (!is_dir(p)) continue;
        if (strlen(e->d_name) == 16 && strspn(e->d_name, "0123456789abcdefABCDEF") == 16 &&
            strcasecmp(e->d_name, "01002DA013484000"))
            continue;  // another game's title id folder (atmosphere/contents/<id>, yuzu/load/<id>)
        if (!strcasecmp(e->d_name, "romfs")) { snprintf(out, n, "%s", p); found = true; }
        else found = find_romfs_dir(p, depth + 1, out, n);
    }
    closedir(d);
    return found;
}

static bool romfs_source(const char *staging, char *out, size_t n) {
    static const char *const tails[] = {
        "romfs",
        "mods",
        "atmosphere/contents/01002DA013484000/romfs",
        "contents/01002DA013484000/romfs",
    };
    for (size_t i = 0; i < sizeof tails / sizeof *tails; i++) {
        char p[P];
        join(p, sizeof p, staging, tails[i]);
        if (!is_dir(p)) continue;
        if (i == 1) {  // a mod pack with one mod folder inside: mods/<name>/romfs
            DIR *d = opendir(p);
            if (d) {
                struct dirent *e;
                while ((e = readdir(d))) {
                    char q[P];
                    join(q, sizeof q, p, e->d_name);
                    char r[P];
                    join(r, sizeof r, q, "romfs");
                    if (strcmp(e->d_name, ".") && strcmp(e->d_name, "..") && is_dir(r)) {
                        snprintf(out, n, "%s", r);
                        closedir(d);
                        return true;
                    }
                }
                closedir(d);
            }
            continue;
        }
        snprintf(out, n, "%s", p);
        return true;
    }
    return find_romfs_dir(staging, 0, out, n);
}

static bool texture_name(const char *name) {
    size_t n = strlen(name);
    if (n < 40) return false;
    bool dds = n > 4 && (!strcmp(name + n - 4, ".dds") || !strcmp(name + n - 4, ".png"));
    if (!dds) return false;
    int hex = 0;
    for (size_t i = 0; i + 4 <= n; i++) {
        char c = name[i];
        bool h = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
        hex = h ? hex + 1 : 0;
        if (hex == 32) return true;  // Kenji-NX hash in the file name
    }
    return false;
}

static bool collect_textures(const char *dir, Names *names, int depth) {
    if (depth > MAX_DEPTH) return false;
    DIR *d = opendir(dir);
    if (!d) return false;
    struct dirent *e;
    bool ok = true;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char p[P];
        join(p, sizeof p, dir, e->d_name);
        if (is_dir(p)) ok = collect_textures(p, names, depth + 1);
        else if (is_file(p) && texture_name(e->d_name) && !names_have(names, e->d_name))
            ok = names_add(names, e->d_name, p);
        if (!ok) break;
    }
    closedir(d);
    return ok;
}

static bool write_manifest(const char *root, const ModsInstalled *m) {
    char path[P];
    snprintf(path, sizeof path, "%s/mods/manifests/%s.txt", root, m->name);
    FILE *f = fopen(path, "wb");
    if (!f) return false;
    fprintf(f, "name=%s\ntitle=%s\nsource=%d\nfile=%d\ntype=%d\nenabled=%d\n", m->name, m->title,
            m->source_id, m->file_id, m->type, m->enabled ? 1 : 0);
    bool ok = !ferror(f);
    fclose(f);
    return ok;
}

static bool push(ModsInstalledList *l, const ModsInstalled *m) {
    if (l->n == l->cap) {
        int cap = l->cap ? l->cap * 2 : 8;
        ModsInstalled *items = (ModsInstalled *)realloc(l->items, (size_t)cap * sizeof *items);
        if (!items) return false;
        l->items = items, l->cap = cap;
    }
    l->items[l->n++] = *m;
    return true;
}

static bool split_kv(const char *line, char *key, size_t kn, char *val, size_t vn) {
    const char *eq = strchr(line, '=');
    if (!eq) return false;
    size_t k = (size_t)(eq - line);
    if (!k || k >= kn) return false;
    memcpy(key, line, k), key[k] = 0;
    snprintf(val, vn, "%s", eq + 1);
    return true;
}

// legacy: an old manifest's inline files= list (texture packs only), handed back for migration to the sidecar.
static bool load_one(const char *path, ModsInstalledList *out, char **legacy) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    ModsInstalled m;
    memset(&m, 0, sizeof m);
    char line[32768];
    while (fgets(line, sizeof line, f)) {
        size_t n = strlen(line);
        if (n && line[n - 1] == '\n') line[n - 1] = 0;
        n = strlen(line);
        if (n && line[n - 1] == '\r') line[n - 1] = 0;
        char key[32], val[32768];
        if (!split_kv(line, key, sizeof key, val, sizeof val)) continue;
        if (!strcmp(key, "name")) snprintf(m.name, sizeof m.name, "%s", val);
        else if (!strcmp(key, "title")) snprintf(m.title, sizeof m.title, "%s", val);
        else if (!strcmp(key, "source")) m.source_id = atoi(val);
        else if (!strcmp(key, "file")) m.file_id = atoi(val);
        else if (!strcmp(key, "type")) m.type = atoi(val);
        else if (!strcmp(key, "enabled")) m.enabled = atoi(val) != 0;
        else if (!strcmp(key, "files") && legacy) {
            free(*legacy);
            *legacy = dupstr(val);
        }
    }
    fclose(f);
    return *m.name && (m.type == MODS_TYPE_ROMFS || m.type == MODS_TYPE_TEXTURES) && push(out, &m);
}

// readdir gives the manifests in an order that differs by filesystem and OS; name order makes the list (and every
// order.txt it feeds) the same everywhere.
static int by_name(const void *a, const void *b) {
    return strcmp(((const ModsInstalled *)a)->name, ((const ModsInstalled *)b)->name);
}

// A mod folder with no install record is still the player's mod: an install that stopped between copying the files
// and writing the record, or one made by an older launcher, leaves the files without a manifest. Read it from disk,
// so it is listed and can be switched; the record is written the next time it is switched.
static bool mod_from_dir(const char *root, const char *dir_name, const char *dir_path, ModsInstalled *m) {
    bool off = !strncmp(dir_name, "off_", 4);
    const char *name = off ? dir_name + 4 : dir_name;
    if (!*name || !strcmp(name, "manifests")) return false;
    size_t nl = strlen(name);
    if (nl > 11 && !strcmp(name + nl - 11, ".installing")) return false;  // an install cut short (mods_install_sweep)
    char romfs[P], mp[P];
    join(romfs, sizeof romfs, dir_path, "romfs");
    if (!is_dir(romfs)) return false;  // only romfs mods: a texture pack's files sit loose in textures/, unattributable
    snprintf(mp, sizeof mp, "%s/mods/manifests/%s.txt", root, name);
    if (is_file(mp)) return false;  // recorded already
    memset(m, 0, sizeof *m);
    snprintf(m->name, sizeof m->name, "%s", name);
    snprintf(m->title, sizeof m->title, "%s", name);
    char *end;
    long id = strtol(name, &end, 10);  // "<GameBanana id>-<title>", as safe_name writes it
    if (end != name && *end == '-' && id > 0) m->source_id = (int)id;
    m->type = MODS_TYPE_ROMFS;
    m->enabled = !off;
    return true;
}

// What the disk holds for a listed mod (MODS_HEALTH_*). A romfs mod needs a file under its folder (on or off); a texture
// pack needs one of its listed files; a texture pack whose file list is unreadable is corrupt.
static int health_of(const char *root, const ModsInstalled *m) {
    if (m->type == MODS_TYPE_ROMFS) {
        char romfs[P];
        for (int off = 0; off < 2; off++) {
            mod_dir(root, m->name, off, romfs, sizeof romfs);
            strncat(romfs, "/romfs", sizeof romfs - strlen(romfs) - 1);
            if (has_any_file(romfs, 0)) return MODS_HEALTH_OK;
            char exefs_dir[P];
            if (code_exefs_dir(root, m->name, exefs_dir, sizeof exefs_dir)) return MODS_HEALTH_OK;  // (a code mod with no romfs)
        }
        return MODS_HEALTH_MISSING;
    }
    char *list = read_file_list(root, m->name);
    if (!list) return MODS_HEALTH_CORRUPT;
    bool any = false;
    char *p = list, *line;
    while (!any && (line = next_line(&p))) {
        if (!*line) continue;
        char f[P];
        snprintf(f, sizeof f, "%s/textures/%s", root, line);
        if (is_file(f)) any = true;
        snprintf(f, sizeof f, "%s/mods/off_%s/%s", root, m->name, line);
        if (is_file(f)) any = true;
    }
    free(list);
    return any ? MODS_HEALTH_OK : MODS_HEALTH_MISSING;
}

void mods_install_sweep(const char *root) {
    if (!root || !*root) return;
    char staging[P], dir[P];
    join(staging, sizeof staging, root, "mods/.staging");
    plat_remove_tree(staging);
    join(dir, sizeof dir, root, MOD_LOAD_DIR);
    DIR *d = opendir(dir);
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d))) {
        size_t n = strlen(e->d_name);
        if (n <= 11 || strcmp(e->d_name + n - 11, ".installing")) continue;
        char p[P];
        join(p, sizeof p, dir, e->d_name);
        plat_remove_tree(p);
    }
    closedir(d);
}

bool mods_installed_load(const char *root, ModsInstalledList *out) {
    if (!out) return false;
    out->items = NULL, out->n = out->cap = 0;
    if (!root) return false;
    char dir[P];
    snprintf(dir, sizeof dir, "%s/mods/manifests", root);
    DIR *d = opendir(dir);
    if (!d) return true;  // a fresh install: nothing to list
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char path[P];
        join(path, sizeof path, dir, e->d_name);
        if (!is_file(path)) continue;
        char *legacy = NULL;
        if (load_one(path, out, &legacy)) {
            ModsInstalled *m = &out->items[out->n - 1];
            if (legacy) migrate_inline_files(root, m->name, legacy);
            if (m->type == MODS_TYPE_ROMFS && !has_files_sidecar(root, m->name)) record_files(root, m->name);
            texture_stats(root, m);
        }
        free(legacy);
    }
    closedir(d);
    // folders with no record (an interrupted install, an older launcher): the player still has them, so list them
    for (int r = 0; r < 2; r++) {
        char rd[P];
        snprintf(rd, sizeof rd, "%s/%s", root, r ? "mods" : MOD_LOAD_DIR);
        DIR *md = opendir(rd);
        if (!md) continue;
        while ((e = readdir(md))) {
            if (e->d_name[0] == '.') continue;
            char dp[P];
            join(dp, sizeof dp, rd, e->d_name);
            ModsInstalled m;
            if (mod_from_dir(root, e->d_name, dp, &m)) push(out, &m);
        }
        closedir(md);
    }
    if (out->n > 1) qsort(out->items, (size_t)out->n, sizeof *out->items, by_name);
    for (int i = 0; i < out->n; i++) {
        out->items[i].health = health_of(root, &out->items[i]);
        out->items[i].code = has_code(root, &out->items[i]);
    }
    return true;
}

void mods_installed_free(ModsInstalledList *l) {
    if (!l) return;
    free(l->items);
    l->items = NULL, l->n = l->cap = 0;
}

static bool find_named_dir(const char *dir, const char *want, int depth, char *out, size_t n) {
    if (depth > 16) return false;
    DIR *d = opendir(dir);
    if (!d) return false;
    bool found = false;
    struct dirent *e;
    while (!found && (e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char p[P];
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        struct stat sb;
        if (stat(p, &sb) || !S_ISDIR(sb.st_mode)) continue;
        if (!strcasecmp(e->d_name, want)) { snprintf(out, n, "%s", p); found = true; }
        else found = find_named_dir(p, want, depth + 1, out, n);
    }
    closedir(d);
    return found;
}

// Every other texture mod's basenames: a reinstall may overwrite only its own files.
static bool other_texture_names(const char *root, const char *self, NameSet *set) {
    ModsInstalledList list = {0};
    mods_installed_load(root, &list);
    bool ok = true;
    for (int i = 0; ok && i < list.n; i++) {
        if (list.items[i].type != MODS_TYPE_TEXTURES || !strcmp(list.items[i].name, self)) continue;
        char *buf = read_file_list(root, list.items[i].name);
        if (!buf) continue;
        char *p = buf, *line;
        while (ok && (line = next_line(&p))) ok = nameset_add(set, line);
        free(buf);
    }
    mods_installed_free(&list);
    return ok;
}

static char *names_to_lines(const Names *names) {
    size_t total = 0;
    for (int i = 0; i < names->n; i++) total += strlen(names->names[i]) + 1;
    char *buf = (char *)malloc(total + 1);
    if (!buf) return NULL;
    char *p = buf;
    for (int i = 0; i < names->n; i++) {
        size_t n = strlen(names->names[i]);
        memcpy(p, names->names[i], n), p[n] = '\n', p += n + 1;
    }
    *p = 0;
    return buf;
}

// Place a pack in textures/ (or off_<name>/ while it is disabled) and keep its sidecar as the file list.
// replace: overwrite this mod's own listed files and remove its orphans; a basename another texture mod lists still
// refuses, so a second pack never takes a name the first one owns.
static bool install_textures(const char *root, ModsInstalled *m, const Names *names, const char *old_files, bool replacing,
                             char *err, size_t err_size) {
    char target[P];
    if (m->enabled) snprintf(target, sizeof target, "%s/textures", root);
    else snprintf(target, sizeof target, "%s/mods/off_%s", root, m->name);
    if (mkdirs(target)) {
        if (err && err_size) snprintf(err, err_size, "the texture folder couldn't be created");
        return false;
    }
    NameSet others = {0};
    if (!other_texture_names(root, m->name, &others)) {
        nameset_free(&others);
        if (err && err_size) snprintf(err, err_size, "the mod files couldn't be written");
        return false;
    }
    // Check every name before copying, so a refusal leaves the installed pack untouched.
    bool ok = true;
    for (int i = 0; ok && i < names->n; i++) {
        const char *base = names->names[i];
        char dst[P];
        join(dst, sizeof dst, target, base);
        bool mine = replacing && list_has(old_files, base);
        if ((!mine && is_file(dst)) || (nameset_has(&others, base) && !mine)) {
            if (err && err_size) snprintf(err, err_size, "a texture with that name is already installed");
            ok = false;
        }
    }
    uint64_t total = 0;
    int wrote = 0;
    for (int i = 0; ok && i < names->n; i++) {
        const char *base = names->names[i];
        char dst[P], other[P];
        join(dst, sizeof dst, target, base);
        if (!copy_file(names->paths[i], dst, &total)) {
            if (err && err_size) snprintf(err, err_size, "the mod files couldn't be written");
            ok = false;
            break;
        }
        wrote++;
        // a switch that stopped half way may leave this pack's copy in the other place
        if (m->enabled) {
            snprintf(other, sizeof other, "%s/mods/off_%s/%s", root, m->name, base);
            remove(other);
        } else if (replacing && list_has(old_files, base)) {
            snprintf(other, sizeof other, "%s/textures/%s", root, base);
            remove(other);
        }
    }
    if (ok && replacing && old_files) {  // orphans: in the old list, not the new one, and not another texture mod's
        char *old = dupstr(old_files);
        char *p = old, *line;
        while (old && (line = next_line(&p))) {
            if (!*line || names_have(names, line) || nameset_has(&others, line)) continue;
            char f[P];
            snprintf(f, sizeof f, "%s/textures/%s", root, line);
            remove(f);
            snprintf(f, sizeof f, "%s/mods/off_%s/%s", root, m->name, line);
            remove(f);
        }
        free(old);
    }
    nameset_free(&others);
    char *lines = ok ? names_to_lines(names) : NULL;
    if (ok) {
        if (!lines || !write_file_list(root, m->name, lines)) {
            if (err && err_size) snprintf(err, err_size, "the mod's install record couldn't be written");
            ok = false;
        }
    }
    if (ok && !write_manifest(root, m)) {
        if (err && err_size) snprintf(err, err_size, "the mod's install record couldn't be written");
        ok = false;
    }
    free(lines);
    if (!ok) {
        for (int i = 0; i < wrote; i++) {  // the copies this attempt made
            char dst[P];
            join(dst, sizeof dst, target, names->names[i]);
            remove(dst);
        }
        // the record goes back to what it listed before (a fresh install had no sidecar)
        if (replacing && old_files) write_file_list(root, m->name, old_files);
        else remove_file_list(root, m->name);
    }
    return ok;
}

// ---- code mods (SKY-92, SKY-90): game code in a mod's exefs/ (a patched main, a patched sdk, a module of its own)
// The modules a mod's exefs/ may carry: main, sdk, and one subsdkN (N 2..9) of its own.
static bool exefs_module_ok(const char *name) {
    int n = codemods_subsdk_index(name);
    return !strcmp(name, "main") || !strcmp(name, "sdk") || n >= 2;
}

// A mod's exefs folder (on or off), if it carries any module.
static bool code_exefs_dir(const char *root, const char *name, char *out, size_t n) {
    for (int off = 0; off < 2; off++) {
        char dir[P];
        mod_dir(root, name, off, dir, sizeof dir);
        strncat(dir, "/exefs", sizeof dir - strlen(dir) - 1);
        DIR *d = opendir(dir);
        bool any = false;
        struct dirent *e;
        while (d && !any && (e = readdir(d))) any = exefs_module_ok(e->d_name);
        if (d) closedir(d);
        if (any) {
            snprintf(out, n, "%s", dir);
            return true;
        }
    }
    return false;
}

static bool has_code(const char *root, const ModsInstalled *m) {
    char p[P];
    return m->type == MODS_TYPE_ROMFS && code_exefs_dir(root, m->name, p, sizeof p);
}

// The name of another mod that is on and carries game code (two can't both replace it); false when none.
static bool other_code_mod(const char *root, const char *self, char *out, size_t n) {
    ModsInstalledList list = {0};
    bool found = false;
    mods_installed_load(root, &list);
    for (int i = 0; !found && i < list.n; i++)
        if (list.items[i].code && list.items[i].enabled && strcmp(list.items[i].name, self))
            snprintf(out, n, "%s", list.items[i].title), found = true;
    mods_installed_free(&list);
    return found;
}

static bool nso_build_id(const char *path, unsigned char id[0x20]) {
    unsigned char h[0x60];
    FILE *f = fopen(path, "rb");
    bool ok = f && fread(h, 1, sizeof h, f) == sizeof h && !memcmp(h, "NSO0", 4);
    if (f) fclose(f);
    if (ok) memcpy(id, h + 0x40, 0x20);
    return ok;
}

// What an exefs/ folder may hold: the game's main and sdk patched, and one module of its own (subsdkN, N 2..9). Each must be
// an NSO; a main or sdk must be of the same game build as the installed game. rtld, subsdk0 / subsdk1 (the game's own) and a
// second module of its own are refused.
static bool check_exefs(const char *root, const char *exefs, char *err, size_t err_size) {
    DIR *d = opendir(exefs);
    char names[16][32];
    int n = 0, extra = 0;
    struct dirent *e;
    while (d && (e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        if (!strcmp(e->d_name, "rtld") || !strcmp(e->d_name, "subsdk0") || !strcmp(e->d_name, "subsdk1")) {
            if (err && err_size) snprintf(err, err_size, "this mod replaces the game's %s; SkywardRecomp can't use that", e->d_name);
            closedir(d);
            return false;
        }
        if (!exefs_module_ok(e->d_name) || n >= 16) continue;  // (main.npdm and the like: not needed, ignored)
        snprintf(names[n++], sizeof names[0], "%s", e->d_name);
        if (codemods_subsdk_index(e->d_name) >= 2 && ++extra > 1) {
            if (err && err_size) snprintf(err, err_size, "this mod adds more than one code module; SkywardRecomp can load one");
            closedir(d);
            return false;
        }
    }
    if (d) closedir(d);
    if (!n) {
        if (err && err_size) snprintf(err, err_size, "this mod's exefs has no game code SkywardRecomp can use (no main, sdk or subsdk)");
        return false;
    }
    for (int i = 0; i < n; i++) {
        char path[P], game[P];
        unsigned char a[0x20], b[0x20];
        snprintf(path, sizeof path, "%s/%s", exefs, names[i]);
        if (!nso_build_id(path, a)) {
            if (err && err_size) snprintf(err, err_size, "this mod's %s isn't game code SkywardRecomp can use (not an NSO)", names[i]);
            return false;
        }
        if (codemods_subsdk_index(names[i]) >= 2) continue;  // (a module of its own: nothing of the game's to compare with)
        snprintf(game, sizeof game, "%s/extracted/exefs/%s", root, names[i]);
        if (nso_build_id(game, b) && memcmp(a, b, sizeof a)) {  // (no game set up yet: nothing to compare with)
            if (err && err_size) snprintf(err, err_size, "this mod's %s is for another game version than yours", names[i]);
            return false;
        }
    }
    return true;
}

void mods_code_sync(const char *root) {
    char gd[P], file[P], tmp[P];
    snprintf(gd, sizeof gd, "%s/extracted", root);
    if (!is_dir(gd)) return;  // (no game set up: there is no library to build)
    snprintf(file, sizeof file, "%s/" CODEMODS_FILE, gd);
    snprintf(tmp, sizeof tmp, "%s.tmp", file);
    ModsInstalledList list = {0};
    char dir[P] = "";
    mods_installed_load(root, &list);
    for (int i = 0; i < list.n && !dir[0]; i++) {
        if (!list.items[i].code || !list.items[i].enabled) continue;
        char d[P];
        mod_dir(root, list.items[i].name, 0, d, sizeof d);
        strncat(d, "/exefs", sizeof d - strlen(d) - 1);
        if (is_dir(d)) snprintf(dir, sizeof dir, "%s", d);
    }
    mods_installed_free(&list);
    CodeMods cm;
    memset(&cm, 0, sizeof cm);
    if (dir[0]) {
        DIR *d = opendir(dir);
        struct dirent *e;
        while (d && (e = readdir(d))) {
            char p[P];
            snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
            if (!is_file(p) || !exefs_module_ok(e->d_name)) continue;
            if (!strcmp(e->d_name, "main")) snprintf(cm.main_path, sizeof cm.main_path, "%s", p);
            else if (!strcmp(e->d_name, "sdk")) snprintf(cm.sdk_path, sizeof cm.sdk_path, "%s", p);
            else snprintf(cm.mod_name, sizeof cm.mod_name, "%s", e->d_name), snprintf(cm.mod_path, sizeof cm.mod_path, "%s", p);
        }
        if (d) closedir(d);
    }
    // the module of its own goes where the patched main expects it (the real loader's layout, runtime/codemods.h)
    if (cm.mod_name[0] && !codemods_module_base(gd, cm.main_path, cm.mod_name, &cm.mod_base)) cm.mod_name[0] = 0;
    CodeHash h;
    codehash_init(&h);
    bool ok = cm.main_path[0] || cm.sdk_path[0] || cm.mod_name[0];
    if (ok && cm.main_path[0]) codehash_text(&h, "main"), ok = codehash_file(&h, cm.main_path);
    if (ok && cm.sdk_path[0]) codehash_text(&h, "sdk"), ok = codehash_file(&h, cm.sdk_path);
    if (ok && cm.mod_name[0]) codehash_text(&h, cm.mod_name), ok = codehash_file(&h, cm.mod_path);
    if (!ok) {
        remove(file);  // the game's own code
        return;
    }
    codehash_hex(&h, cm.key);
    FILE *f = fopen(tmp, "wb");
    if (!f) return;
    fprintf(f, "LASCODE2\nkey %s\n", cm.key);
    if (cm.main_path[0]) fprintf(f, "main %s\n", cm.main_path);
    if (cm.sdk_path[0]) fprintf(f, "sdk %s\n", cm.sdk_path);
    if (cm.mod_name[0]) fprintf(f, "module %s %llx %s\n", cm.mod_name, (unsigned long long)cm.mod_base, cm.mod_path);
    if (fclose(f) == 0) rename(tmp, file);
    else remove(tmp);
}

bool mods_install_from_staging(const char *root, const char *staging, const char *title, int source_id, int file_id,
                               int replace, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    if (!root || !staging || !*root || !*staging) {
        if (err && err_size) snprintf(err, err_size, "the mod couldn't be installed");
        return false;
    }
    char manifest_dir[P];
    snprintf(manifest_dir, sizeof manifest_dir, "%s/mods/manifests", root);
    if (mkdirs(manifest_dir)) {
        if (err && err_size) snprintf(err, err_size, "the mod folder couldn't be created");
        return false;
    }
    ModsInstalled m;
    memset(&m, 0, sizeof m);
    m.source_id = source_id, m.file_id = file_id, m.enabled = true;
    snprintf(m.title, sizeof m.title, "%s", title ? title : "Mod");
    safe_name(m.title, source_id, m.name, sizeof m.name);
    char mpath[P];
    snprintf(mpath, sizeof mpath, "%s/mods/manifests/%s.txt", root, m.name);

    char src[P], exefs[P];
    bool is_romfs = romfs_source(staging, src, sizeof src);
    bool has_exefs = find_named_dir(staging, "exefs", 0, exefs, sizeof exefs);
    Names names = {0};
    if (has_exefs) {  // a mod with game code (SKY-92): checked first, and only one can be on
        char other[160];
        if (!check_exefs(root, exefs, err, err_size)) return false;
        if (other_code_mod(root, m.name, other, sizeof other)) {
            if (err && err_size)
                snprintf(err, err_size, "%s already replaces the game's code: switch it off or remove it first", other);
            return false;
        }
    }
    if (!is_romfs && !has_exefs) {
        if (!collect_textures(staging, &names, 0)) {
            names_free(&names);
            if (err && err_size) snprintf(err, err_size, "this mod isn't a romfs mod or a texture pack");
            return false;
        }
        if (names.overflow) {
            names_free(&names);
            if (err && err_size) snprintf(err, err_size, "this texture pack has too many files");
            return false;
        }
        if (!names.n) {
            names_free(&names);
            if (err && err_size) snprintf(err, err_size, "this mod isn't a romfs mod or a texture pack");
            return false;
        }
    }

    bool replacing = false;
    char *old_files = NULL;
    if (is_file(mpath)) {
        ModsInstalledList old = {0};
        char *legacy = NULL;
        bool loaded = load_one(mpath, &old, &legacy) && old.n == 1;
        if (loaded) migrate_inline_files(root, old.items[0].name, legacy);
        free(legacy);
        int staged_type = is_romfs || has_exefs ? MODS_TYPE_ROMFS : MODS_TYPE_TEXTURES;
        // Replace is the pack update path only; a romfs mod still refuses a second install under the same name.
        if (!loaded || !replace || staged_type == MODS_TYPE_ROMFS || old.items[0].type != staged_type) {
            mods_installed_free(&old);
            names_free(&names);
            if (err && err_size) snprintf(err, err_size, "this mod is already installed");
            return false;
        }
        replacing = true;
        m.enabled = old.items[0].enabled;
        old_files = read_file_list(root, m.name);
        mods_installed_free(&old);
    }

    char target[P];
    uint64_t total = 0;
    int files = 0;
    if (is_romfs || has_exefs) {
        m.type = MODS_TYPE_ROMFS;
        // Copy into <name>.installing and rename it into place: the mod's folder appears whole or not at all.
        char parent[P], tmp[P];
        mod_dir(root, m.name, 0, parent, sizeof parent);
        snprintf(tmp, sizeof tmp, "%s.installing", parent);
        plat_remove_tree(tmp);
        snprintf(target, sizeof target, "%s/romfs", tmp);
        if (is_romfs) {  // (a mod that is only game code has no romfs)
            if (!has_any_file(src, 0)) {
                if (err && err_size) snprintf(err, err_size, "this mod has no files in it (its real files may be a separate download)");
                return false;
            }
            if (!copy_tree(src, target, &total, &files, 0, err, err_size) || !files) {
                plat_remove_tree(tmp);
                if (err && err_size && !err[0]) snprintf(err, err_size, "this mod has no files the launcher can use");
                return false;
            }
        }
        if (has_exefs) {  // the patched main, beside the romfs
            char ex[P];
            snprintf(ex, sizeof ex, "%s/exefs", tmp);
            int ex_files = 0;
            uint64_t ex_bytes = 0;
            if (!copy_tree(exefs, ex, &ex_bytes, &ex_files, 0, err, err_size) || !ex_files) {
                plat_remove_tree(tmp);
                if (err && err_size && !err[0]) snprintf(err, err_size, "the mod's game code couldn't be copied");
                return false;
            }
            total += ex_bytes, files += ex_files;
        }
        plat_remove_tree(parent);  // an orphan folder of the same name (no record) gives way
        if (rename(tmp, parent)) {
            plat_remove_tree(tmp);
            if (err && err_size) snprintf(err, err_size, "the mod files couldn't be written");
            return false;
        }
        if (!write_manifest(root, &m)) {
            plat_remove_tree(parent);
            if (err && err_size) snprintf(err, err_size, "the mod's config couldn't be written (the mods folder may be read-only)");
            return false;
        }
        mods_order_move(root, m.name, -2);  // the mod just installed wins over older ones, as a player expects
        {  // character mods (Linkle, Pipit) ship vertex layouts the game draws wrong or not at all; repair in place so a
           // download lands fixed. Signature-gated and idempotent: anything else is left untouched,
           // and a repair failure never fails the install (the audit still flags the broken mod).
            for (int unpacked = 0; unpacked < 2; unpacked++) {
                char arp[P];
                if (mods_find_file(parent, unpacked ? "romfs/Object/NX/ObjectPack.arc" : "romfs/Object/NX/ObjectPack.arc.LZ", arp, sizeof arp) &&
                    mods_linkle_repair_file(arp) > 0) fprintf(stderr, "[mods] repaired character model layouts in %s\n", m.name);
            }
        }
        if (has_exefs) mods_code_sync(root);  // (the game code library is now another one: SKY-92)
        if (source_id) {  // variants of one mod (the Linkle models) land in separate folders but share romfs paths:
                          // switch the other enabled copies off so only the new variant loads
            ModsInstalledList list = {0};
            if (mods_installed_load(root, &list)) {
                for (int i = 0; i < list.n; i++)
                    if (list.items[i].source_id == source_id && strcmp(list.items[i].name, m.name) &&
                        list.items[i].type == MODS_TYPE_ROMFS && list.items[i].enabled)
                        mods_install_set_enabled(root, list.items[i].name, false, NULL, 0);
            }
            mods_installed_free(&list);
        }
        return true;
    }
    m.type = MODS_TYPE_TEXTURES;
    bool ok = install_textures(root, &m, &names, old_files, replacing, err, err_size);
    free(old_files);
    names_free(&names);
    return ok;
}

static bool find_manifest(const char *root, const char *name, char *path, size_t n, ModsInstalled *m) {
    if (!name || !*name || strchr(name, '/') || strchr(name, '\\') || strstr(name, "..")) return false;
    char safe[128];
    size_t i = 0;
    for (; i < sizeof safe - 1 && name[i]; i++) {
        char c = name[i];
        safe[i] = ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-') ? c : 0;
        if (!safe[i]) return false;
    }
    safe[i] = 0;
    snprintf(path, n, "%s/mods/manifests/%s.txt", root, safe);
    if (!is_file(path)) {
        // no record: adopt the folder if it is on disk (mod_from_dir), so it can still be switched and removed
        for (int r = 0; r < 2; r++)
            for (int p = 0; p < 2; p++) {
                char dir[P], nm[160];
                snprintf(nm, sizeof nm, "%s%s", p ? "off_" : "", safe);
                snprintf(dir, sizeof dir, "%s/%s/%s", root, r ? "mods" : MOD_LOAD_DIR, nm);
                if (mod_from_dir(root, nm, dir, m)) return true;
            }
        return false;
    }
    ModsInstalledList list = {0};
    char *legacy = NULL;
    bool ok = load_one(path, &list, &legacy) && list.n == 1;
    if (ok) {
        *m = list.items[0];
        migrate_inline_files(root, m->name, legacy);
    }
    free(legacy);
    mods_installed_free(&list);
    return ok;
}

bool mods_texture_pack_bytes(const char *root, const char *name, uint64_t *disk, uint64_t *vram) {
    if (!root || !name || !*name || !disk || !vram) return false;
    char manifest[P];
    ModsInstalled m;
    if (!find_manifest(root, name, manifest, sizeof manifest, &m) || m.type != MODS_TYPE_TEXTURES) return false;
    *disk = 0, *vram = 0;
    pack_files_walk(root, m.name, m.enabled, NULL, disk, vram);
    return true;
}

// Each texture file lives in textures/ when enabled and in mods/off_<name>/ when disabled.
static bool move_textures(const char *root, const ModsInstalled *m, bool enabled, int *why) {
    char *list = read_file_list(root, m->name);
    if (!list) return true;  // nothing recorded: nothing to move
    char off[P], src[P], dst[P];
    snprintf(off, sizeof off, "%s/mods/off_%s", root, m->name);
    if (!enabled && mkdirs(off)) {
        free(list);
        *why = errno;
        return false;
    }
    bool ok = true;
    char *p = list, *line;
    while (ok && (line = next_line(&p))) {
        if (!*line) continue;
        if (enabled) {
            snprintf(src, sizeof src, "%s/mods/off_%s/%s", root, m->name, line);
            snprintf(dst, sizeof dst, "%s/textures/%s", root, line);
        } else {
            snprintf(src, sizeof src, "%s/textures/%s", root, line);
            snprintf(dst, sizeof dst, "%s/%s", off, line);
        }
        if (!is_file(src)) continue;
        // turning off: a half-finished earlier switch left a copy in off_<mod>, and Windows' rename won't overwrite it
        if (!enabled && is_file(dst)) remove(dst);
        if (rename(src, dst)) ok = false, *why = errno;
    }
    free(list);
    return ok;
}

// Why a file move failed, in the player's words: a file the running game holds is the usual cause.
static void switch_error(int why, char *err, size_t n) {
    if (why == EACCES || why == EBUSY || why == EPERM || why == ENOTEMPTY || why == EEXIST)
        snprintf(err, n, "the game has this mod's files open: close the game, then switch it again");
    else
        snprintf(err, n, "the mod's files couldn't be moved");
}

bool mods_install_set_enabled(const char *root, const char *name, bool enabled, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    char path[P];
    ModsInstalled m;
    if (!root || !find_manifest(root, name, path, sizeof path, &m)) {
        if (err && err_size) snprintf(err, err_size, "that mod isn't installed");
        return false;
    }
    if (m.enabled == enabled) return true;
    bool ok;
    int why = 0;
    bool code = has_code(root, &m);
    if (enabled && code) {  // only one mod can replace the game's code
        char other[160];
        if (other_code_mod(root, m.name, other, sizeof other)) {
            if (err && err_size) snprintf(err, err_size, "%s already replaces the game's code: switch it off first", other);
            return false;
        }
    }
    if (m.type == MODS_TYPE_ROMFS) {
        char on[P], off[P];
        mod_dir(root, m.name, 0, on, sizeof on);
        mod_dir(root, m.name, 1, off, sizeof off);
        char *src = enabled ? off : on, *dst = enabled ? on : off;
        char legacy[P];  // a mod installed before the load/<title id> layout sits in <root>/mods/[off_]<name>: move it over
        if (!is_dir(src)) {
            snprintf(legacy, sizeof legacy, "%s/mods/%s%s", root, enabled ? "off_" : "", m.name);
            if (is_dir(legacy)) src = legacy;
        }
        // A record whose folder is gone from disk (in neither place): turning it off changes only the record; turning
        // it on can't work, so the player is told to install it again.
        bool no_files = !is_dir(src) && !is_dir(dst);
        if (no_files && enabled) {
            if (err && err_size) snprintf(err, err_size, "its files are missing from disk: remove it and install it again");
            return false;
        }
        char parent[P];
        snprintf(parent, sizeof parent, "%s", dst);
        char *sl = strrchr(parent, '/');
        if (sl) *sl = 0, mkdirs(parent);
        ok = no_files || rename(src, dst) == 0;
        if (!ok) why = errno;
    } else ok = move_textures(root, &m, enabled, &why);
    if (!ok) {
        if (err && err_size) switch_error(why, err, err_size);
        return false;
    }
    m.enabled = enabled;
    if (!write_manifest(root, &m)) {
        if (err && err_size) snprintf(err, err_size, "the mod's config couldn't be written (the mods folder may be read-only)");
        return false;
    }
    if (enabled && m.type == MODS_TYPE_ROMFS) mods_order_move(root, m.name, -2);  // turned on last: wins
    if (code) mods_code_sync(root);
    return true;
}

// A removed mod's folder is moved under cache/removed, named so nothing already there is overwritten: it is kept, never
// deleted, unless the player asks for that.
static bool keep_aside(const char *root, const char *name, const char *dir, const char *tag, int *why) {
    char parent[P], dst[P];
    snprintf(parent, sizeof parent, "%s/cache/removed", root);
    mkdirs(parent);
    snprintf(dst, sizeof dst, "%s/%s-%s-%ld", parent, name, tag, (long)time(NULL));
    if (rename(dir, dst) == 0) return true;
    if (why) *why = errno;
    return false;
}

// The downloaded archive of a catalog install, kept by the manager under cache/downloads/mods/<source>-<file>.
static void remove_archive(const char *root, const ModsInstalled *m) {
    if (m->source_id <= 0) return;  // a local file or folder: there is no download to remove
    char dir[P];
    snprintf(dir, sizeof dir, "%s/cache/downloads/mods/%d-%d", root, m->source_id, m->file_id);
    plat_remove_tree(dir);
}

void mods_note_kept_archive(char *err, size_t err_size, int source_id, int file_id) {
    if (!err || !err_size || source_id <= 0) return;
    size_t l = strlen(err);
    if (l >= err_size) return;
    snprintf(err + l, err_size - l, " (the download is kept in cache/downloads/mods/%d-%d)", source_id, file_id);
}

bool mods_install_remove(const char *root, const char *name, bool delete_files, char *err, size_t err_size) {
    if (err && err_size) err[0] = 0;
    char path[P];
    ModsInstalled m;
    if (!root || !find_manifest(root, name, path, sizeof path, &m)) {
        if (err && err_size) snprintf(err, err_size, "that mod isn't installed");
        return false;
    }
    int why = 0;
    if (m.type == MODS_TYPE_ROMFS) {
        for (int off = 0; off < 2; off++) {
            char p[P];
            mod_dir(root, m.name, off, p, sizeof p);
            if (!is_dir(p)) continue;
            if (delete_files) plat_remove_tree(p);
            else if (!keep_aside(root, m.name, p, off ? "off" : "on", &why)) {
                if (err && err_size) switch_error(why, err, err_size);
                return false;
            }
        }
    } else {
        // A texture pack's files are gathered in mods/off_<name> (as when it is off), then kept there or removed
        int why_tex = 0;
        if (m.enabled && !move_textures(root, &m, false, &why_tex)) {
            if (err && err_size) switch_error(why_tex, err, err_size);
            return false;
        }
        char off[P];
        snprintf(off, sizeof off, "%s/mods/off_%s", root, m.name);
        if (is_dir(off)) {
            if (delete_files) plat_remove_tree(off);
            else if (!keep_aside(root, m.name, off, "tex", &why)) {
                if (err && err_size) switch_error(why, err, err_size);
                return false;
            }
        }
    }
    if (is_file(path) && remove(path)) {
        if (err && err_size) snprintf(err, err_size, "the mod's install record couldn't be removed");
        return false;
    }
    remove_file_list(root, m.name);
    if (delete_files) remove_archive(root, &m);
    mods_code_sync(root);  // (a removed code mod: the game's own main again)
    return true;
}

void mods_installed_dir(const char *root, const char *name, char *out, size_t n) {
    if (out && n) mod_dir(root && *root ? root : ".", name, 0, out, n);
}

static int order_index(char names[][128], int n, const char *name);

// One more file the winner takes from the loser: the pair's count (the detail panel's "17 files").
static void count_pair(ModsConflicts *c, const char *winner, const char *loser) {
    for (int p = 0; p < c->pairs_n; p++)
        if (!strcmp(c->pairs[p].winner, winner) && !strcmp(c->pairs[p].loser, loser)) {
            c->pairs[p].files++;
            return;
        }
    if (c->pairs_n >= 64) return;
    ModsConflictPair *pr = &c->pairs[c->pairs_n++];
    snprintf(pr->winner, sizeof pr->winner, "%s", winner);
    snprintf(pr->loser, sizeof pr->loser, "%s", loser);
    pr->files = 1;
}

// One file to the game: an archive packed ("x.arc.LZ") by one mod and unpacked ("x.arc") by another is the same one.
static bool same_file(const char *a, const char *b) {
    size_t n = strlen(a), m = strlen(b);
    if (n > 3 && !strcmp(a + n - 3, ".LZ")) n -= 3;
    if (m > 3 && !strcmp(b + m - 3, ".LZ")) m -= 3;
    return n == m && !strncasecmp(a, b, n);  // (any letter case: linkle_repair.h mods_find_file)
}

bool mods_conflicts(const char *root, ModsConflicts *out) {
    if (!out) return false;
    memset(out, 0, sizeof *out);
    ModsInstalledList list = {0};
    mods_installed_load(root, &list);
    int n = list.n < MODS_CONFLICT_MAX_MODS ? list.n : MODS_CONFLICT_MAX_MODS;
    char order[MOD_ORDER_MAX][128];
    int on = 0;
    char order_path[P], line[256];
    snprintf(order_path, sizeof order_path, "%s/mods/order.txt", root);
    FILE *of = fopen(order_path, "rb");
    if (of) {
        while (fgets(line, sizeof line, of) && on < MOD_ORDER_MAX) {
            line[strcspn(line, "\r\n")] = 0;
            if (*line) snprintf(order[on++], 128, "%s", line);
        }
        fclose(of);
    }
    int idx[MODS_CONFLICT_MAX_MODS];
    for (int i = 0; i < n; i++) idx[i] = i;
    for (int i = 0; i < n; i++)
        for (int j = i + 1; j < n; j++) {
            int ri = order_index(order, on, list.items[idx[i]].name);
            int rj = order_index(order, on, list.items[idx[j]].name);
            if (ri < 0) ri = on;
            if (rj < 0) rj = on;
            if (rj < ri || (rj == ri && strcmp(list.items[idx[j]].name, list.items[idx[i]].name) < 0)) {
                int tmp = idx[i];
                idx[i] = idx[j];
                idx[j] = tmp;
            }
        }
    out->mods_n = n;
    for (int k = 0; k < n; k++) {
        int i = idx[k];
        snprintf(out->mods[k].name, sizeof out->mods[k].name, "%s", list.items[i].name);
        if (!list.items[i].enabled) continue;
        char *buf = read_file_list(root, list.items[i].name);
        if (!buf) continue;
        char *bufp = buf, *path;
        while ((path = next_line(&bufp))) {
            if (!*path) continue;
            int owner = -1;
            for (int q = 0; q < out->paths_n; q++)
                if (same_file(out->paths[q].path, path)) { owner = q; break; }
            if (owner < 0) {
                if (out->paths_n < 64) {
                    ModsConflictPath *pp = &out->paths[out->paths_n];
                    snprintf(pp->path, sizeof pp->path, "%s", path);
                    snprintf(pp->winner, sizeof pp->winner, "%s", list.items[i].name);
                    pp->loser[0] = 0;
                    out->paths_n++;
                }
            } else {
                ModsConflictPath *pp = &out->paths[owner];
                out->mods[k].loses++;
                for (int w = 0; w < n; w++)
                    if (!strcmp(out->mods[w].name, pp->winner)) out->mods[w].wins++;
                if (!pp->loser[0]) snprintf(pp->loser, sizeof pp->loser, "%s", list.items[i].name);
                count_pair(out, pp->winner, list.items[i].name);
            }
        }
        free(buf);
    }
    mods_installed_free(&list);
    return true;
}

static int order_index(char names[][128], int n, const char *name) {
    for (int i = 0; i < n; i++)
        if (!strcmp(names[i], name)) return i;
    return -1;
}

bool mods_order_move(const char *root, const char *name, int dir) {
    ModsInstalledList list = {0};
    mods_installed_load(root, &list);
    int n = list.n < MOD_ORDER_MAX ? list.n : MOD_ORDER_MAX;
    char names[MOD_ORDER_MAX][128];
    int have = 0;
    char order_path[P], line[256];
    snprintf(order_path, sizeof order_path, "%s/mods/order.txt", root);
    FILE *f = fopen(order_path, "rb");
    if (f) {
        while (fgets(line, sizeof line, f) && have < n) {
            line[strcspn(line, "\r\n")] = 0;
            if (*line) snprintf(names[have++], 128, "%s", line);
        }
        fclose(f);
    }
    for (int i = 0; i < n; i++)
        if (order_index(names, have, list.items[i].name) < 0 && have < n)
            snprintf(names[have++], 128, "%s", list.items[i].name);
    int at = order_index(names, have, name);
    int to = dir < -1 ? 0 : at + (dir < 0 ? -1 : 1);  // dir -2: to the top (first in order wins)
    if (at < 0 || to < 0 || to >= have) { mods_installed_free(&list); return false; }
    char tmp[128];
    snprintf(tmp, sizeof tmp, "%s", names[at]);
    if (dir < -1) {
        for (int i = at; i > 0; i--) snprintf(names[i], sizeof names[i], "%s", names[i - 1]);
        snprintf(names[0], sizeof names[0], "%s", tmp);
    } else {
        snprintf(names[at], sizeof names[at], "%s", names[to]);
        snprintf(names[to], sizeof names[to], "%s", tmp);
    }
    f = fopen(order_path, "wb");
    bool ok = f != NULL;
    if (f) {
        for (int i = 0; i < have; i++) fprintf(f, "%s\n", names[i]);
        fclose(f);
    }
    mods_installed_free(&list);
    return ok;
}
