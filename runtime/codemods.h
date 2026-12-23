// Code mods (SKY-92, SKY-90): a mod that carries game code in its exefs/ (randomizers): a patched main, a patched sdk, and
// one module of its own (sshd-rando's subsdk8). The game code library is built on the player's machine from the game's
// modules, so a mod's files mean a different library: <game dir>/codemods.txt names the files in effect, and the library's id
// (gamelib.h gamelib_full_id) gets a suffix from their key, so a library built for another set is never loaded and the
// launcher's "build the game code" step runs once for the new set. No file = the game's own code (the id as before).
// Header-only and pure: tools/test_codemods.c runs it headless.
//
//   LASCODE2
//   key <32 hex>                 a hash of the files' contents (change detection, not a security check)
//   main <path>                  a patched main (optional)
//   sdk <path>                   a patched sdk (optional)
//   module <name> <hex base> <path>   a module of the mod's own, e.g. subsdk8, at the base the patched main expects (optional)
//
// LASCODE1 (main only) is still read.
//
// Where the extra module goes. The patched main reaches it with a PC-relative adrp / bl, so it must sit where the real
// loader puts it: modules back to back in the order rtld, main, subsdk0..9, sdk, each as long as its text + rodata + data +
// bss rounded up to a page. So base(subsdkN) = base(main) + total(main) + the totals of the game's subsdk0..N-1.
// For sshd-rando's subsdk8 that is main + 0x2D033000 + 0x9C8000 (subsdk0) + 0x6A6000 (subsdk1) = +0x2E0A1000. The sdk
// comes after all of them on the console; a mod's sdk patches stay inside the sdk (checked on a real output), so it keeps
// its own base (SDK_BASE).
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CODEMODS_FILE "codemods.txt"
#define CODEMODS_PATH_MAX 1100
#define CODEMODS_MAIN_BASE 0x7000000000ull  // = MAIN_BASE in rt.h (tools/test_codemods.c checks)

typedef struct {
    char key[33];
    char main_path[CODEMODS_PATH_MAX];  // "" = the game's own
    char sdk_path[CODEMODS_PATH_MAX];   // "" = the game's own
    char mod_name[16];                  // "" = no module of its own
    char mod_path[CODEMODS_PATH_MAX];
    uint64_t mod_base;
} CodeMods;

// ---- a content hash over files: two FNV-1a 64-bit runs with different seeds, 32 lower-case hex digits.
typedef struct { uint64_t a, b; } CodeHash;
static inline void codehash_init(CodeHash *h) { h->a = 0xcbf29ce484222325ull, h->b = 0x84222325cbf29ce4ull; }
static inline void codehash_byte(CodeHash *h, unsigned char c) {
    h->a = (h->a ^ c) * 0x100000001b3ull;
    h->b = (h->b ^ c) * 0x100000001b3ull ^ (h->b >> 29);
}
static inline bool codehash_file(CodeHash *h, const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    unsigned char buf[65536];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0)
        for (size_t i = 0; i < n; i++) codehash_byte(h, buf[i]);
    bool ok = !ferror(f);
    fclose(f);
    return ok;
}
static inline void codehash_text(CodeHash *h, const char *s) {  // (a separator between files, so [ab][c] differs from [a][bc])
    for (; *s; s++) codehash_byte(h, (unsigned char)*s);
    codehash_byte(h, 0);
}
static inline void codehash_hex(const CodeHash *h, char out[33]) {
    snprintf(out, 33, "%016llx%016llx", (unsigned long long)h->a, (unsigned long long)h->b);
}

// A 128-bit hash of one file's contents.
static inline bool codemods_hash_file(const char *path, char out[33]) {
    CodeHash h;
    codehash_init(&h);
    if (!codehash_file(&h, path)) return false;
    codehash_hex(&h, out);
    return true;
}

// ---- NSO layout
// What an NSO takes in memory: its data segment's end plus bss, rounded up to a 4 KiB page.
static inline bool codemods_nso_total(const char *path, uint64_t *total) {
    unsigned char h[0x40];
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    bool ok = fread(h, 1, sizeof h, f) == sizeof h && !memcmp(h, "NSO0", 4);
    fclose(f);
    if (!ok) return false;
    uint32_t data_off, data_size, bss;
    memcpy(&data_off, h + 0x30 + 4, 4);   // the data segment's memory offset
    memcpy(&data_size, h + 0x30 + 8, 4);  // and size
    memcpy(&bss, h + 0x3C, 4);
    *total = ((uint64_t)data_off + data_size + bss + 0xFFF) & ~0xFFFull;
    return true;
}

// "subsdk8" -> 8; -1 for anything else.
static inline int codemods_subsdk_index(const char *name) {
    if (strncmp(name, "subsdk", 6) || name[6] < '0' || name[6] > '9' || name[7]) return -1;
    return name[6] - '0';
}

// Where a mod's module `name` (subsdkN) must be loaded: the real loader's back to back layout (see above). main_path: the
// main in effect ("" = the game's own, game_dir/exefs/main). False when a file the sum needs is missing.
static inline bool codemods_module_base(const char *game_dir, const char *main_path, const char *name, uint64_t *base) {
    int n = codemods_subsdk_index(name);
    if (n < 0) return false;
    char p[CODEMODS_PATH_MAX];
    uint64_t t, sum = CODEMODS_MAIN_BASE;
    if (main_path && *main_path) snprintf(p, sizeof p, "%s", main_path);
    else snprintf(p, sizeof p, "%s/exefs/main", game_dir);
    if (!codemods_nso_total(p, &t)) return false;
    sum += t;
    for (int k = 0; k < n; k++) {  // (the game's own subsdk0..N-1; one that doesn't exist takes no room)
        snprintf(p, sizeof p, "%s/exefs/subsdk%d", game_dir, k);
        if (codemods_nso_total(p, &t)) sum += t;
    }
    *base = sum;
    return true;
}

static inline bool codemods_file_exists(const char *path) {
    FILE *m = fopen(path, "rb");
    if (!m) return false;
    fclose(m);
    return true;
}

// The code mods in effect for game_dir; false when there is none (no file, a bad file, or a file of it is gone).
static inline bool codemods_read(const char *game_dir, CodeMods *out) {
    char path[CODEMODS_PATH_MAX];
    snprintf(path, sizeof path, "%s/" CODEMODS_FILE, game_dir);
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    char line[CODEMODS_PATH_MAX + 64];
    int version = 0;
    bool have_key = false;
    memset(out, 0, sizeof *out);
    while (fgets(line, sizeof line, f)) {
        size_t l = strlen(line);
        while (l && (line[l - 1] == '\n' || line[l - 1] == '\r')) line[--l] = 0;
        if (!version) {
            version = !strcmp(line, "LASCODE1") ? 1 : !strcmp(line, "LASCODE2") ? 2 : 0;
            if (!version) break;
        } else if (!strncmp(line, "key ", 4) && strlen(line + 4) == 32) {
            memcpy(out->key, line + 4, 33), have_key = true;
        } else if (!strncmp(line, "main ", 5) && l > 5) {
            snprintf(out->main_path, sizeof out->main_path, "%s", line + 5);
        } else if (version == 2 && !strncmp(line, "sdk ", 4) && l > 4) {
            snprintf(out->sdk_path, sizeof out->sdk_path, "%s", line + 4);
        } else if (version == 2 && !strncmp(line, "module ", 7)) {
            char name[16], base[24];
            const char *p = line + 7;
            int n = 0;
            while (p[n] && p[n] != ' ') n++;
            if (n && n < (int)sizeof name) {
                memcpy(name, p, (size_t)n), name[n] = 0;
                p += n;
                if (*p == ' ') p++;
                int m = 0;
                while (p[m] && p[m] != ' ') m++;
                if (m && m < (int)sizeof base && p[m] == ' ' && codemods_subsdk_index(name) >= 0) {
                    memcpy(base, p, (size_t)m), base[m] = 0;
                    snprintf(out->mod_name, sizeof out->mod_name, "%s", name);
                    snprintf(out->mod_path, sizeof out->mod_path, "%s", p + m + 1);
                    out->mod_base = strtoull(base, NULL, 16);
                }
            }
        }
    }
    fclose(f);
    if (!have_key || !(out->main_path[0] || out->sdk_path[0] || out->mod_name[0])) return false;
    if (out->mod_name[0] && (!out->mod_path[0] || !out->mod_base)) return false;
    // (a mod that was removed by hand: no code mods, the plain id, a rebuild)
    if ((out->main_path[0] && !codemods_file_exists(out->main_path)) || (out->sdk_path[0] && !codemods_file_exists(out->sdk_path)) ||
        (out->mod_name[0] && !codemods_file_exists(out->mod_path)))
        return false;
    return true;
}

// "" for the game's own code, else "-M" and the key's first 8 digits: appended to the library id.
static inline void codemods_id_suffix(const char *game_dir, char *out, size_t n) {
    CodeMods c;
    if (n) out[0] = 0;
    if (n > 11 && codemods_read(game_dir, &c)) snprintf(out, n, "-M%.8s", c.key);
}
