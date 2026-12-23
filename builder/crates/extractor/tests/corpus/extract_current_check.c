#include <stdio.h>
#include <stdlib.h>
#include "ui/extract_current.h"
static char *read_all(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *buf = malloc(n + 1);
    if (!buf || fread(buf, 1, n, f) != (size_t)n) { fclose(f); return NULL; }
    buf[n] = 0;
    fclose(f);
    return buf;
}
int main(int argc, char **argv) {
    if (argc != 7) return 2;
    char *manifest = read_all(argv[1]), *index = read_all(argv[2]);
    unsigned long long romfs = strtoull(argv[3], NULL, 10), src = strtoull(argv[5], NULL, 10);
    int has_update = atoi(argv[6]);
    printf("%d %d\n", extraction_current(manifest, index, romfs, argv[4], src, has_update),
           extraction_current(manifest, index, romfs, argv[4], src + 1, has_update));
    return 0;
}
