/* Which prompt glyphs the game's own Layout archives hold, and what runtime/nvn/texpatch.c makes of them
 * (runtime/nvn/glyph_roles.h: relabelled / deliberately left alone / not known). Prints one line per glyph texture and
 * a summary; exit 1 when a button-like glyph texture has no entry in the table, so one the game draws in the Wii's
 * words is noticed instead of shipped. Decorative textures (tr_pattern_09, tr_bugIcon_00, ...) are not glyphs and are
 * not listed. Nothing is written; the game's files are only read.
 *
 * Usage: glyph_coverage [data root]   (default: $LARECOMP_DATA_ROOT, else ~/.local/share/skywardrecomp) */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../runtime/nvn/glyph_roles.h"
#include "../runtime/nvn/ss_tpl.h"

#define MAX_SEEN 1024

static char *slurp(const char *p, size_t *n) {
    FILE *f = fopen(p, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END) || (*n = (size_t)ftell(f), fseek(f, 0, SEEK_SET))) {
        fclose(f);
        return NULL;
    }
    char *d = malloc(*n + 1);
    if (!d || fread(d, 1, *n, f) != *n) free(d), d = NULL;
    else d[*n] = 0;
    fclose(f);
    return d;
}

// The image's bytes at [off, off+size): one archive, read straight out of romfs.bin.
static uint8_t *image_at(FILE *img, long long off, long long size) {
    if (size <= 0 || size > (256 << 20)) return NULL;
    uint8_t *d = malloc((size_t)size);
    if (!d) return NULL;
    if (fseeko(img, (off_t)off, SEEK_SET) || fread(d, 1, (size_t)size, img) != (size_t)size) free(d), d = NULL;
    return d;
}

// A name that looks like a button or stick glyph: the ones a patch is expected to know. Decorative texture names
// (tr_<purpose>_) are not.
static int button_like(const char *n) {
    char low[96];
    snprintf(low, sizeof low, "%s", n);
    for (char *p = low; *p; p++)
        if (*p >= 'A' && *p <= 'Z') *p = (char)(*p - 'A' + 'a');
    return strstr(low, "btn") || strstr(low, "stick");
}

static const char *g_archive;
static int g_glyphs, g_ignored, g_unknown;
static char g_seen[MAX_SEEN][80];
static int g_nseen;

static int seen(const char *name) {
    for (int i = 0; i < g_nseen; i++)
        if (!strcmp(g_seen[i], name)) return 1;
    if (g_nseen < MAX_SEEN) snprintf(g_seen[g_nseen++], sizeof g_seen[0], "%s", name);
    return 0;
}

static void on_file(const char *path, const uint8_t *b, uint32_t size, void *u) {
    (void)b, (void)size, (void)u;
    if (strncmp(path, "timg/", 5) || strncmp(path + 5, "tr_", 3)) return;
    char name[80], low[96];
    snprintf(name, sizeof name, "%.*s", (int)strcspn(path + 5, "."), path + 5);
    if (seen(name)) return;
    const int role = glyph_role_of(name);
    const char *why = glyph_ignored_why(name);
    snprintf(low, sizeof low, "%s", name);
    for (char *p = low; *p; p++)
        if (*p >= 'A' && *p <= 'Z') *p = (char)(*p - 'A' + 'a');
    if (!role && !why && !button_like(low)) return;  // (a decorative texture: not a prompt glyph)
    g_glyphs++;
    if (role) printf("ok         %-24s %-7s %s\n", name, glyph_role_name(role), g_archive);
    else if (why) g_ignored++, printf("left alone %-24s %-7s %s  (%s)\n", name, "-", g_archive, why);
    else g_unknown++, printf("UNKNOWN    %-24s %-7s %s\n", name, "-", g_archive);
}

int main(int argc, char **argv) {
    const char *root = argc > 1 ? argv[1] : getenv("LARECOMP_DATA_ROOT");
    char fallback[1100];
    if (!root || !*root) {
        const char *home = getenv("HOME");
        snprintf(fallback, sizeof fallback, "%s/.local/share/skywardrecomp", home ? home : "");
        root = fallback;
    }
    char index_path[1200], image_path[1200];
    snprintf(index_path, sizeof index_path, "%s/extracted/index.json", root);
    snprintf(image_path, sizeof image_path, "%s/extracted/romfs.bin", root);
    size_t jn = 0;
    char *json = slurp(index_path, &jn);
    if (!json) {
        fprintf(stderr, "glyph_coverage: no %s\n", index_path);
        return 2;
    }
    FILE *img = fopen(image_path, "rb");
    if (!img) {
        fprintf(stderr, "glyph_coverage: no %s\n", image_path);
        free(json);
        return 2;
    }
    int archives = 0;
    for (char *e = strstr(json, "\"path\""); e; e = strstr(e + 6, "\"path\"")) {
        char *colon = strchr(e, ':'), *q = colon ? strchr(colon, '\"') : NULL;
        if (!q) break;
        char *name = ++q, *end = strchr(name, '\"');
        if (!end) break;
        char path[600];
        snprintf(path, sizeof path, "%.*s", (int)(end - name), name);
        char *o = strstr(end, "\"offset\":"), *s = strstr(end, "\"size\":");
        if (!o || !s) continue;
        const long long off = strtoll(o + 9, NULL, 10), size = strtoll(s + 7, NULL, 10);
        if (strncmp(path, "Layout/", 7) || strcmp(path + strlen(path) - 4, ".arc")) continue;
        uint8_t *d = image_at(img, off, size);
        if (!d) continue;
        g_archive = path;
        archives++;
        if (ss_u8_walk(d, (size_t)size, on_file, NULL) < 0) fprintf(stderr, "glyph_coverage: %s: not a U8 archive\n", path);
        free(d);
    }
    fclose(img);
    free(json);
    printf("\nglyph_coverage: %d Layout archives, %d button/stick glyph textures: %d relabelled, %d left alone, %d unknown\n",
           archives, g_glyphs, g_glyphs - g_ignored - g_unknown, g_ignored, g_unknown);
    if (!archives) {
        fprintf(stderr, "glyph_coverage: no Layout/*.arc in the index (is the data root extracted?)\n");
        return 2;
    }
    return g_unknown ? 1 : 0;
}
