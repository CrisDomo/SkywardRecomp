// Runner for builder/crates/repotests/tests/mods_install.rs: install/list/toggle/remove against a synthetic data root (no game files).
#include "mods/mods_install.h"
#include "platform.h"

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>  // rmdir

static int rm_tree(const char *path) {
    struct stat st;
    if (stat(path, &st)) return 0;
    if (!S_ISDIR(st.st_mode)) return remove(path);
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

// Stub for the unit test: the pack code linked in for the VRAM estimate reads it in its scan (never called here).
const char *rt_data_root(void) { return NULL; }

int main(int argc, char **argv) {
    char err[256] = {0};
    if (argc < 3) return 2;
    if (!strcmp(argv[1], "install") && (argc == 7 || argc == 8)) {
        int replace = argc == 8 ? atoi(argv[7]) : 0;
        bool ok = mods_install_from_staging(argv[2], argv[3], argv[4], atoi(argv[5]), atoi(argv[6]), replace, err,
                                            sizeof err);
        printf("%s", ok ? "OK" : err);
        return ok ? 0 : 1;
    }
    if (!strcmp(argv[1], "kept") && argc == 5) {  // kept <reason> <source> <file>
        snprintf(err, sizeof err, "%s", argv[2]);
        mods_note_kept_archive(err, sizeof err, atoi(argv[3]), atoi(argv[4]));
        printf("%s", err);
        return 0;
    }
    if (!strcmp(argv[1], "code") && argc == 3) {  // SKY-92: the mods that carry their own main, and what is in effect
        ModsInstalledList list = {0};
        mods_installed_load(argv[2], &list);
        for (int i = 0; i < list.n; i++)
            if (list.items[i].code) printf("%s|%s|health %d\n", list.items[i].name, list.items[i].enabled ? "on" : "off", list.items[i].health);
        mods_installed_free(&list);
        return 0;
    }
    if (!strcmp(argv[1], "list") && argc == 3) {
        ModsInstalledList list = {0};
        mods_installed_load(argv[2], &list);
        for (int i = 0; i < list.n; i++)
            printf("%s|%s|%d|%d|%d|%s\n", list.items[i].name, list.items[i].title, list.items[i].source_id,
                   list.items[i].file_id, list.items[i].type, list.items[i].enabled ? "on" : "off");
        mods_installed_free(&list);
        return 0;
    }
    if (!strcmp(argv[1], "toggle") && argc == 5) {
        bool ok = mods_install_set_enabled(argv[2], argv[3], atoi(argv[4]) != 0, err, sizeof err);
        printf("%s", ok ? "OK" : err);
        return ok ? 0 : 1;
    }
    if (!strcmp(argv[1], "skip") && argc == 3) {
        printf("%s", mods_name_disabled(argv[2]) ? "skip" : "load");
        return 0;
    }
    if (!strcmp(argv[1], "remove") && argc == 4) {
        bool ok = mods_install_remove(argv[2], argv[3], false, err, sizeof err);
        printf("%s", ok ? "OK" : err);
        return ok ? 0 : 1;
    }
    if (!strcmp(argv[1], "stats") && argc == 4) {
        ModsInstalledList list = {0};
        mods_installed_load(argv[2], &list);
        int found = 0;
        for (int i = 0; i < list.n; i++)
            if (!strcmp(list.items[i].name, argv[3])) {
                printf("%d|%llu", list.items[i].files_n, (unsigned long long)list.items[i].bytes);
                found = 1;
            }
        mods_installed_free(&list);
        return found ? 0 : 1;
    }
    if (!strcmp(argv[1], "bytes") && argc == 4) {
        uint64_t disk = 0, vram = 0;
        if (!mods_texture_pack_bytes(argv[2], argv[3], &disk, &vram)) return 1;
        printf("%llu|%llu", (unsigned long long)disk, (unsigned long long)vram);
        return 0;
    }
    if (!strcmp(argv[1], "files") && argc == 4) {
        char side[2048];
        snprintf(side, sizeof side, "%s/mods/manifests/%s.files", argv[2], argv[3]);
        FILE *f = fopen(side, "rb");
        if (!f) return 1;
        char line[512];
        while (fgets(line, sizeof line, f)) printf("%s", line);
        fclose(f);
        return 0;
    }
    if (!strcmp(argv[1], "conflicts") && argc == 3) {
        ModsConflicts c;
        if (!mods_conflicts(argv[2], &c)) return 1;
        for (int i = 0; i < c.paths_n; i++)
            if (c.paths[i].loser[0]) printf("%s|%s|%s\n", c.paths[i].path, c.paths[i].winner, c.paths[i].loser);
        for (int i = 0; i < c.mods_n; i++) printf("mod|%s|%d|%d\n", c.mods[i].name, c.mods[i].wins, c.mods[i].loses);
        return 0;
    }
    if (!strcmp(argv[1], "order") && argc == 5) {
        bool ok = mods_order_move(argv[2], argv[3], atoi(argv[4]));
        printf("%s", ok ? "OK" : "cannot move");
        return ok ? 0 : 1;
    }
    return 2;
}
