// Runner for builder/crates/repotests/tests/mods_tests.rs: parse a JSON file, print one flattened path, or dump every
// item (--dump) to compare the C and Rust readers (no network, no game files).
#include "mods/mods_json.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// --dump FILE: every item straight from the struct (path NUL kind value NUL, kind s/n), then for each item what
// mods_json_get / mods_json_has answer for its path (the first item with it), or `!` and the error. The bytes are the
// same whichever implementation is linked (runtime/mods/mods_json.c or the Rust libskyward_runtime.a).
static int dump(const char *text, size_t n) {
    ModsJson j;
    char err[256];
    memset(err, 'x', sizeof err);
    if (!mods_json_parse(text, n, &j, err, sizeof err)) {
        printf("!%s", err);
        return j.items == NULL && j.n == 0 ? 0 : 3;
    }
    for (int i = 0; i < j.n; i++) {
        fwrite(j.items[i].path, 1, strlen(j.items[i].path) + 1, stdout);
        fputc(j.items[i].is_string ? 's' : 'n', stdout);
        fwrite(j.items[i].value, 1, strlen(j.items[i].value) + 1, stdout);
    }
    for (int i = 0; i < j.n; i++) {
        const char *v = mods_json_get(&j, j.items[i].path);
        fputc(!v ? '-' : mods_json_has(&j, j.items[i].path) ? '+' : '?', stdout);
        if (v) fwrite(v, 1, strlen(v) + 1, stdout);
    }
    fputc(mods_json_get(&j, "\x01no such path") ? '?' : '.', stdout);
    mods_json_free(&j);
    mods_json_free(&j);
    return j.items == NULL && j.n == 0 ? 0 : 3;
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "--dump")) {
        FILE *f = fopen(argv[2], "rb");
        if (!f) return 2;
        static char text[1 << 20];
        size_t n = fread(text, 1, sizeof text, f);
        fclose(f);
        return dump(text, n);
    }
    if (argc != 3) return 2;
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 2;
    static char text[1 << 20];
    size_t n = fread(text, 1, sizeof text, f);
    fclose(f);
    ModsJson j;
    char err[256];
    if (!mods_json_parse(text, n, &j, err, sizeof err)) { printf("ERR %s\n", err); return 1; }
    const char *v = mods_json_get(&j, argv[2]);
    printf("%s\n", v ? v : "MISSING");
    mods_json_free(&j);
    return 0;
}
