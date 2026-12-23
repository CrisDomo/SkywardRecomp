// Open files stay bounded: a seed's replacement RomFS files are served through a small cache of open files (it used
// to keep every one open until reboot and ran out of descriptors mid-play: saves then failed and seed-file reads came
// back as zeros). Also: a file that can't be opened reads as zeros at once (logged, never a hang), and a save whose
// working copy and scratch copy both can't be made (out of descriptors) is dropped without an error for the game.
// A mod's file also replaces the game's when it is named without the extension or sits under a region folder.
#include "test_host_fs.h"
#ifndef _WIN32
#include <sys/resource.h>
#endif

#define NFILES 300  // several times the cache

static int open_fds(void) {  // descriptors open in this process
    int n = 0;
#ifndef _WIN32
    for (int fd = 0; fd < 4096; fd++) n += fcntl(fd, F_GETFD) != -1;
#endif
    return n;
}

#ifndef _WIN32
static rlim_t first_free_fd(void) {  // (the limit is on the number, not the count: a parent can leave a high one open)
    int fd = 0;
    while (fcntl(fd, F_GETFD) != -1) fd++;
    return (rlim_t)fd;
}
#endif

static void read_all(void) {
    uint8_t buf[100];
    for (int i = 0; i < NFILES; i++) {
        memset(buf, 0xEE, sizeof buf);
        assert(romfs_read(buf, sizeof buf, ov[i].start) == (ssize_t)sizeof buf);
        for (size_t k = 0; k < sizeof buf; k++) assert(buf[k] == (uint8_t)i);
        assert(fs_overlay_open_fds() <= OV_FDS);
    }
}

int main(int argc, char **argv) {
    assert(argc == 2);
#ifdef _WIN32
    _set_fmode(_O_BINARY);
#endif
    char dir[1200];
    snprintf(dir, sizeof dir, "%s/seed", argv[1]);
    assert(!mkdir(dir, 0755));
    ov_cap = ov_n = NFILES;
    ov = calloc(NFILES, sizeof *ov);
    for (int i = 0; i < NFILES; i++) {
        char p[1300];
        snprintf(p, sizeof p, "%s/f%03d.bin", dir, i);
        put_file(p, (unsigned)(uint8_t)i, 100);
        ov[i] = (Overlay){0x10000 + (uint64_t)i * 0x70, 100, strdup(p), false, NULL};
    }
    int before = open_fds();
    read_all();
    read_all();  // (again: every file reopened through the cache)
    assert(fs_overlay_open_fds() == OV_FDS && open_fds() - before <= OV_FDS);

#ifndef _WIN32
    // No descriptor to spare (the limit at what's open, the cache full): reads still work - the cache gives one back.
    struct rlimit old, low;
    assert(!getrlimit(RLIMIT_NOFILE, &old));
    low = old;
    low.rlim_cur = first_free_fd() + 1;
    assert(!setrlimit(RLIMIT_NOFILE, &low));
    read_all();

    // ...and a save then can't be staged or copied: dropped whole, the game is told it worked, the committed save
    // stays (no writes to a read-only file).
    char path[1300];
    snprintf(path, sizeof path, "%s/slot.bin", argv[1]);
    put_file(path, 0x11, 32);
    pthread_mutex_lock(&g_ov_lock);
    ov_fds_close();
    pthread_mutex_unlock(&g_ov_lock);
    low.rlim_cur = first_free_fd();
    assert(!setrlimit(RLIMIT_NOFILE, &low));
    HostFs fs = {.journaled=true}; strlcpy(fs.root, argv[1], sizeof fs.root);
    Service mount = {.state=&fs};
    IpcResp opened = open_file(&mount, "/slot.bin", 2); assert(!opened.result && opened.nobjects == 1);
    HostFile *f = opened.objects[0]->state;
    assert(f->dropped && f->fd < 0 && notices == 1);
    assert(!write_file(opened.objects[0], "zz", 2, 0));
    uint8_t got[8]; uint64_t args[3] = {0, 0, sizeof got};
    IpcReq read = {.cmd=0, .data=(const uint8_t *)args, .nb=1};
    read.b[0] = (IpcBuf){(uintptr_t)got, sizeof got}; IpcResp response = {0};
    file(opened.objects[0], &read, &response); assert(!response.result);
    close_file(opened.objects[0]);
    assert(!commit_mount(&mount));
    assert(!setrlimit(RLIMIT_NOFILE, &old));
    assert(first_byte(path) == 0x11 && !fs.npending);
#endif

    // A file that can't be opened: zeros straight away, logged once.
    free(ov[7].path);
    ov[7].path = strdup("/nonexistent/skywardrecomp-test.bin");
    uint8_t buf[100];
    memset(buf, 0xEE, sizeof buf);
    assert(romfs_read(buf, sizeof buf, ov[7].start) == (ssize_t)sizeof buf);
    for (size_t k = 0; k < sizeof buf; k++) assert(buf[k] == 0);
    assert(ov[7].warned);
    assert(romfs_read(buf, sizeof buf, ov[7].start) == (ssize_t)sizeof buf);

    pthread_mutex_lock(&g_ov_lock);
    ov_fds_close();
    pthread_mutex_unlock(&g_ov_lock);
    assert(fs_overlay_open_fds() == 0 && open_fds() <= before);

    // A mod's file for the game's: exact, without its extension (the voice mod's "Sound/WZSound" for
    // "Sound/WZSound.brsar"), or under a region folder the game doesn't have ("US/Layout/DoButton.arc").
    char mod[1200], p[1300], host[1500];
    snprintf(mod, sizeof mod, "%s/mod", argv[1]);
    const char *dirs[] = {"", "/Sound", "/US", "/US/Layout"};
    for (int i = 0; i < 4; i++) snprintf(p, sizeof p, "%s%s", mod, dirs[i]), assert(!mkdir(p, 0755));
    snprintf(p, sizeof p, "%s/Sound/WZSound", mod), put_file(p, 1, 4);
    snprintf(p, sizeof p, "%s/US/Layout/DoButton.arc", mod), put_file(p, 2, 4);
    g_mod_roots = malloc(sizeof *g_mod_roots);
    g_mod_roots[0] = strdup(mod);
    g_mod_n = 1;
    assert(mods_romfs_override("Sound/WZSound.brsar", host, sizeof host) && first_byte(host) == 1);
    assert(mods_romfs_override("Layout/DoButton.arc", host, sizeof host) && first_byte(host) == 2);
    assert(!mods_romfs_override("Sound/demo/Demo02_01.brsar", host, sizeof host));
    // An active language pack takes priority on exact matches only.
    test_root = argv[1];
    const char *pack_dirs[] = {"languages", "languages/ar", "languages/ar/romfs"};
    for (int i = 0; i < 3; i++) {
        snprintf(p, sizeof p, "%s/%s", test_root, pack_dirs[i]);
        assert(!mkdir(p, 0755));
    }
    g_settings.language = LANG_ARABIC_PACK;
    assert(!arabic_pack_ready());
    snprintf(p, sizeof p, "%s/languages/ar/ready", test_root);
    put_file(p, 1, 1);
    assert(!arabic_pack_ready());  // stale marker
    const char *font_dirs[] = {"US", "US/Font", "US/Font/en_US"};
    for (int i = 0; i < 3; i++) {
        snprintf(p, sizeof p, "%s/%s", arabic_root, font_dirs[i]);
        assert(!mkdir(p, 0755));
    }
    snprintf(p, sizeof p, "%s/US/Font/en_US/normal_00.brfnt", arabic_root);
    put_file(p, 1, 4);
    snprintf(p, sizeof p, "%s/Layout", arabic_root);
    assert(!mkdir(p, 0755));
    snprintf(p, sizeof p, "%s/Layout/DoButton.arc", arabic_root);
    put_file(p, 3, 4);
    for (int i = LANG_AUTO; i < LANG_ARABIC_PACK; i++) {
        g_settings.language = i;
        assert(!arabic_pack_ready());
    }
    g_settings.language = LANG_ARABIC_PACK;
    snprintf(p, sizeof p, "%s/languages/ar/ready", test_root);
    assert(!remove(p) && !arabic_pack_ready());
    put_file(p, 1, 1);
#ifdef _WIN32
    assert(!_putenv_s("LARECOMP_NO_MODS", "1"));
    assert(!arabic_pack_ready());
    assert(!_putenv_s("LARECOMP_NO_MODS", ""));
#else
    assert(!setenv("LARECOMP_NO_MODS", "1", 1));
    assert(!arabic_pack_ready());
    assert(!unsetenv("LARECOMP_NO_MODS"));
#endif
    g_arabic_active = arabic_pack_ready();
    assert(g_arabic_active);
    assert(mods_romfs_override("Layout/DoButton.arc", host, sizeof host) && first_byte(host) == 3);
    assert(mods_romfs_override("Sound/WZSound.brsar", host, sizeof host) && first_byte(host) == 1);
    g_arabic_active = false;
    assert(mods_romfs_override("Layout/DoButton.arc", host, sizeof host) && first_byte(host) == 2);
    puts("RomFS replacement files: open files bounded, reads correct, unopenable files read as zeros; a save with no "
         "descriptors left is dropped cleanly; mod files found without extension or under a region folder - passed");
}
