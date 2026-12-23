#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include "zig_bundle.h"
#include "platform.h"

bool plat_remove_tree(const char *dir) { (void)dir; return true; }

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *root = argv[1];
    char exe[1200];
    assert(!zig_bundle_ensure("tools/fixtures/missing.7z", root, exe, sizeof exe));
    assert(zig_bundle_ensure("tools/fixtures/zig_bundle.7z", root, exe, sizeof exe));
    struct stat st;
    assert(stat(exe, &st) == 0 && st.st_size > 0);
    assert(strstr(exe, "zig-slim"));
    char again[1200];
    assert(zig_bundle_ensure("tools/fixtures/zig_bundle.7z", root, again, sizeof again));
    assert(strcmp(exe, again) == 0);
    puts("zig bundle: ok");
    return 0;
}
