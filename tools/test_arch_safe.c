// Runner for builder/crates/repotests/tests/archives_bridge.rs: one 7z/rar/zip extraction per call, prints OK or the refusal reason (no game
// data). The archives are synthetic fixtures made for this test.
#include "mods/arch_safe.h"
#include "platform.h"

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>  // unlink, rmdir

static int rm_tree(const char *path) {
    struct stat st;
    if (stat(path, &st)) return 0;
    if (!S_ISDIR(st.st_mode)) return unlink(path);
    DIR *d = opendir(path);
    if (!d) return -1;
    int bad = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char child[2048];
        snprintf(child, sizeof child, "%s/%s", path, e->d_name);
        bad |= rm_tree(child);
    }
    closedir(d);
    return bad ? -1 : rmdir(path);
}

bool plat_remove_tree(const char *dir) { return rm_tree(dir) == 0; }

int main(int argc, char **argv) {
    if (argc >= 4 && !strcmp(argv[1], "join")) {  // the manager's multi-part join: join <out> <part>...
        char err[256] = {0};
        if (arch_join_files(argv[2], (const char *const *)&argv[3], argc - 3, err, sizeof err)) {
            printf("OK\n");
            return 0;
        }
        printf("%s\n", err);
        return 1;
    }
    if (argc != 5) {
        fprintf(stderr, "usage: test_arch_safe <archive> <staging> <max_bytes> <max_files> | join <out> <part>...\n");
        return 2;
    }
    ZipSafeLimits limits;
    limits.max_bytes = strtoull(argv[3], NULL, 10);
    limits.max_files = (uint32_t)strtoul(argv[4], NULL, 10);
    char err[256];
    if (mods_unpack(argv[1], argv[2], &limits, err, sizeof err)) {
        printf("OK\n");
        return 0;
    }
    printf("%s\n", err);
    return 1;
}
