/* A restart inside the process reads the mods again (runtime/services/fs.c fs_reset): the mod switched off is gone, the
   one switched on is there, and a changed order counts. argv: the game's RomFS image, the data folder.
   Run: cargo test -p skyward-repotests --test mods_tests mods_reboot */
#include "test_host_fs.h"
void romfs_layout_free(RomfsLayout *l) { (void)l; }

static void boot(const char *image) {  // what the game's next boot does: the image opened, the index built
    fs_reset();
    g_base_fd = open(image, O_RDONLY);
    assert(g_base_fd >= 0);
    g_base_open = true;
    rom_index();
}
static const char *source_of(const char *path) {  // the mod folder a file is served from ("game": the game's own)
    static char name[128];
    for (int i = 0; i < rom_nfiles; i++) {
        if (strcmp(rom_files[i].path, path)) continue;
        char host[1500];
        if (!mods_romfs_override(path, host, sizeof host)) return "game";
        const char *p = strstr(host, "01002DA013484000/") + 17;
        snprintf(name, sizeof name, "%.*s", (int)strcspn(p, "/"), p);
        return name;
    }
    return "?";
}
static void move(const char *from, const char *to) {
    char a[1200], b[1200];
    snprintf(a, sizeof a, "%s/load/01002DA013484000/%s", test_root, from);
    snprintf(b, sizeof b, "%s/load/01002DA013484000/%s", test_root, to);
    assert(!rename(a, b));
}
static void order(const char *text) {
    char p[1200];
    snprintf(p, sizeof p, "%s/mods/order.txt", test_root);
    FILE *f = fopen(p, "wb");
    assert(f);
    fputs(text, f), fclose(f);
}
#define WANT(want) do { const char *got = source_of("Stage/a.arc"); if (strcmp(got, want)) { fprintf(stderr, "line %d: Stage/a.arc from %s, want %s\n", __LINE__, got, want); return 1; } } while (0)

int main(int argc, char **argv) {
    assert(argc == 3);
    test_root = argv[2];
    order("");
    boot(argv[1]);
    WANT("one");
    move("one", "off_one"), move("off_two", "two");  // switched while the game runs
    boot(argv[1]);
    WANT("two");
    move("off_one", "one"), order("two\none\n");
    boot(argv[1]);
    WANT("two");
    order("one\ntwo\n");
    boot(argv[1]);
    WANT("one");
    move("one", "off_one"), move("two", "off_two");
    boot(argv[1]);
    WANT("game");
    puts("mods reboot: ok");
    return 0;
}
