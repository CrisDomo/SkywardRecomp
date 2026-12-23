// Runner for builder/crates/repotests/tests/archives_bridge.rs: one extraction per call, prints OK or the refusal reason (no game data).
#include "zip_safe.h"
#include "platform.h"  // (Windows: POSIX names through win_compat.h)

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>  // unlink, rmdir

// The production binary links runtime/platform/*.c for this; the test only needs the tree gone afterwards so it
// can assert that a refused extraction left nothing behind.
static int rm_tree(const char *path) {
    struct stat st;
    if (stat(path, &st)) return 0;  // already gone counts as gone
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
    if (argc != 5) {
        fprintf(stderr, "usage: test_zip_safe <zip> <staging> <max_bytes> <max_files>\n");
        return 2;
    }
    ZipSafeLimits limits;
    limits.max_bytes = strtoull(argv[3], NULL, 10);
    limits.max_files = (uint32_t)strtoul(argv[4], NULL, 10);
    char err[256];
    if (zip_safe_extract(argv[1], argv[2], &limits, err, sizeof err)) {
        printf("OK\n");
        return 0;
    }
    printf("%s\n", err);
    return 1;
}
