#include "zig_bundle.h"

#include "mods/arch_safe.h"
#include "platform.h"

#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

static bool exists(const char *p) {
    struct stat st;
    return stat(p, &st) == 0;
}

bool zig_bundle_ensure(const char *archive, const char *data_root, char *exe_out, size_t n) {
    if (!archive || !*archive || !data_root || !*data_root || !exe_out || n == 0) return false;
    struct stat sa;
    if (stat(archive, &sa) != 0) return false;
    char base[1100], exe[1200], mark[1200], want[96], got[96];
    if (snprintf(base, sizeof base, "%s/cache/zig-tools", data_root) >= (int)sizeof base) return false;
    if (snprintf(exe, sizeof exe, "%s/zig-slim/zig" PLAT_EXE_SUFFIX, base) >= (int)sizeof exe) return false;
    if (snprintf(mark, sizeof mark, "%s/.zig-archive", base) >= (int)sizeof mark) return false;
    snprintf(want, sizeof want, "%llu %lld", (unsigned long long)sa.st_size, (long long)sa.st_mtime);
    if (exists(exe)) {
        got[0] = 0;
        FILE *f = fopen(mark, "rb");
        if (f) {
            size_t len = fread(got, 1, sizeof got - 1, f);
            fclose(f);
            got[len] = 0;
        }
        if (!strcmp(got, want)) {
            if ((size_t)snprintf(exe_out, n, "%s", exe) >= n) return false;
            return true;
        }
    }
    plat_remove_tree(base);
    ZipSafeLimits lim;
    zip_safe_default_limits(&lim);
    lim.max_bytes = 1ull << 30;  // (the slim compiler expands to ~200 MB)
    char err[256];
    if (!arch_safe_extract(archive, base, &lim, err, sizeof err)) return false;
    if (!exists(exe)) {
        plat_remove_tree(base);
        return false;
    }
    FILE *f = fopen(mark, "wb");
    if (f) {
        fputs(want, f);
        fclose(f);
    }
    if ((size_t)snprintf(exe_out, n, "%s", exe) >= n) return false;
    return true;
}
