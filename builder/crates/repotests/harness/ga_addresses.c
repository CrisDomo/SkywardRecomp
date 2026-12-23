#include "game_addresses.h"
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
void rt_log(const char *fmt, ...) { va_list a; va_start(a, fmt); vfprintf(stderr, fmt, a); va_end(a); }
static int hex(const char *s, uint8_t *id) {
for (int k = 0; k < 20; k++) { unsigned b; if (sscanf(s + 2 * k, "%2x", &b) != 1) return 0; id[k] = (uint8_t)b; }
return 1;
}
int main(int argc, char **argv) {
if (argc == 3 && !strcmp(argv[1], "id")) {  // id <40 hex>: the version's table, one address a line
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    if (!v) { puts("none"); return 0; }
    printf("%s\n", v->key);
    for (size_t i = 0; i < sizeof(GameAddrs) / 8; i++) printf("%llx\n", (unsigned long long)((const uint64_t *)v->addrs)[i]);
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "totals")) {  // totals <40 hex>: the version's RomFS file count and bytes
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    printf("%d %llu\n", game_romfs_files(v), (unsigned long long)game_romfs_bytes(v));
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "label")) {  // label <exefs folder>
    char b[32];
    const char *l = game_release_label(argv[2], b, sizeof b);
    puts(l ? l : "none");
    return 0;
}
if (argc == 3 && !strcmp(argv[1], "select")) {  // select <game folder>
    char why[256] = "";
    int ok = game_version_select(argv[2], why, sizeof why);
    printf("%d %s %s\n", ok, ok ? game_version()->key : "-", why);
    if (ok && GA(FRAME_CTRL_INTERVAL_SITE) != g_ga->FRAME_CTRL_INTERVAL_SITE) return 1;
    return 0;
}
if ((argc == 3 || argc == 4) && !strcmp(argv[1], "romfs")) {
    // romfs <build ID, "-": none> [game folder: copies of the game code at its romfs root are skipped], then
    // "<size> <path>" lines on stdin
    uint8_t id[20];
    const GameVersion *v = hex(argv[2], id) ? game_version_by_build_id(id) : NULL;
    GameRomfsCheck *c = game_romfs_check_begin(v);
    char line[1100], path[1024];
    unsigned long long size;
    while (fgets(line, sizeof line, stdin)) {
        if (sscanf(line, "%llu %1023[^\n]", &size, path) != 2) continue;
        if (argc == 4 && game_romfs_exefs_copy(argv[3], path, size)) printf("copy %s\n", path);
        else if (!game_romfs_check_file(c, path, size)) printf("odd %s %llu\n", path, size);
    }
    printf("missing %d\n", game_romfs_check_end(c));
    return 0;
}
if (argc == 4 && !strcmp(argv[1], "hash")) {  // hash <path> <size>
    printf("%016llx\n", (unsigned long long)game_romfs_hash(argv[2], strtoull(argv[3], NULL, 10)));
    return 0;
}
return 2;
}
