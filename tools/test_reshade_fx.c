// Runner for builder/crates/repotests/tests/reshade_fx.rs: scan and stage against a synthetic data root (no game or pack files).
#include "reshade_import.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    char err[256] = {0};
    if (argc == 3 && !strcmp(argv[1], "scan")) {
        ReshadeImportScan s;
        if (!reshade_import_scan(argv[2], &s)) return 1;
        for (int i = 0; i < s.presets_n; i++) printf("preset|%s\n", s.presets[i]);
        printf("shaders|%d\ntextures|%d\n", s.shaders, s.textures);
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "stage")) {
        int n = -1;
        bool ok = reshade_import_stage(argv[2], argv[3], &n, err, sizeof err);
        if (ok) printf("OK|%d", n);
        else printf("%s", err);
        return ok ? 0 : 1;
    }
    if (argc == 4 && !strcmp(argv[1], "remember"))
        return reshade_import_remember(argv[2], atoi(argv[3]) != 0) ? 0 : 1;
    if (argc == 3 && !strcmp(argv[1], "wanted")) {
        printf("wanted|%d\n", reshade_import_wanted(argv[2]) ? 1 : 0);
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "seed")) {
        int n = -1;
        bool ok = reshade_import_seed(argv[2], argv[3], &n);
        printf("seed|%d|%d\n", ok ? 1 : 0, n);
        return ok ? 0 : 1;
    }
    return 2;
}
