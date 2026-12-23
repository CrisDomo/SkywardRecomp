// See rando_run.h.
#include "rando_run.h"

#include <dirent.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "../platform.h"
#include "arch_safe.h"
#include "mods_http.h"
#include "mods_json.h"
#include "../romfs_build.h"
#ifdef _WIN32
#include <direct.h>
#include <windows.h>
#define MKDIR(p) _mkdir(p)
#else
#include <sys/statvfs.h>
#define MKDIR(p) mkdir(p, 0755)
#endif

#define P 1100
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static RandoStatus g_st;
static bool g_cancel;
static char g_root[P], g_seed_name[96], g_config[160 * 1024];

static bool is_dir(const char *p) {
    struct stat sb;
    return !stat(p, &sb) && S_ISDIR(sb.st_mode);
}
static bool is_file(const char *p) {
    struct stat sb;
    return !stat(p, &sb) && S_ISREG(sb.st_mode);
}
static void mkdirs(const char *path) {
    char p[P];
    snprintf(p, sizeof p, "%s", path);
    for (char *c = p + 1; *c; c++)
        if (*c == '/' || *c == '\\') {
            char s = *c;
            *c = 0;
            MKDIR(p);
            *c = s;
        }
    MKDIR(p);
}

static void set_step(const char *step, float progress) {
    pthread_mutex_lock(&g_lock);
    snprintf(g_st.step, sizeof g_st.step, "%s", step);
    g_st.progress = progress;
    pthread_mutex_unlock(&g_lock);
}
static void fail_as(RandoErr kind, const char *why, const char *detail) {
    pthread_mutex_lock(&g_lock);
    g_st.kind = g_cancel ? RANDO_ERR_CANCELLED : kind;
    snprintf(g_st.error, sizeof g_st.error, "%s", why);
    snprintf(g_st.detail, sizeof g_st.detail, "%s", detail ? detail : "");
    g_st.state = RANDO_FAILED;
    pthread_mutex_unlock(&g_lock);
}
static void fail(const char *why) { fail_as(RANDO_ERR_OTHER, why, NULL); }

// Free bytes on the disk of dir; 0 = unknown.
static uint64_t disk_free(const char *dir) {
#ifdef _WIN32
    ULARGE_INTEGER n;
    return GetDiskFreeSpaceExA(dir, &n, NULL, NULL) ? n.QuadPart : 0;
#else
    struct statvfs v;
    return statvfs(dir, &v) ? 0 : (uint64_t)v.f_bavail * v.f_frsize;
#endif
}

bool rando_app_find(const char *root, char *app_dir, size_t app_size, char *exe_path, size_t exe_size) {
    char dir[P];
    snprintf(dir, sizeof dir, "%s/randomizer/app", root);
    DIR *d = opendir(dir);
    if (!d) return false;
    struct dirent *e;
    bool found = false;
    while (!found && (e = readdir(d))) {
        char p[P];
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        bool name = !strncmp(e->d_name, "Skyward Sword HD Randomizer", 27) || !strncasecmp(e->d_name, "sshdrando", 9);
        if (!name || !is_file(p) || !strncmp(e->d_name + strlen(e->d_name) - 4, ".txt", 4)) continue;
#ifdef _WIN32
        if (strlen(e->d_name) < 4 || strcasecmp(e->d_name + strlen(e->d_name) - 4, ".exe")) continue;
#else
        if (access(p, X_OK)) continue;
#endif
        snprintf(exe_path, exe_size, "%s", p);
        found = true;
    }
    closedir(d);
    if (found) snprintf(app_dir, app_size, "%s", dir);
    return found;
}

bool rando_schema_path(const char *root, char *out, size_t size) {
    char p[P];
    snprintf(out, size, "%s/randomizer/settings_list.yaml", root);
    if (is_file(out)) return true;
    snprintf(p, sizeof p, "%s/randomizer/app/data/settings_list.yaml", root);
    if (is_file(p)) return snprintf(out, size, "%s", p), true;
    return false;  // (out keeps the first place: where to put it)
}

static int cmp_names_desc(const void *a, const void *b) { return strcmp((const char *)b, (const char *)a); }
int rando_seed_list(const char *root, char names[][96], int max) {
    char dir[P];
    snprintf(dir, sizeof dir, "%s/randomizer/seeds", root);
    DIR *d = opendir(dir);
    int n = 0;
    struct dirent *e;
    while (d && (e = readdir(d)) && n < max) {
        char p[P];
        if (e->d_name[0] == '.' || strlen(e->d_name) >= 96) continue;
        snprintf(p, sizeof p, "%s/%s/exefs", dir, e->d_name);
        if (is_dir(p)) snprintf(names[n++], 96, "%s", e->d_name);
    }
    if (d) closedir(d);
    qsort(names, (size_t)n, 96, cmp_names_desc);  // (names start with the date: newest first)
    return n;
}

bool rando_seed_delete(const char *root, const char *name) {
    char dir[P], ex[P];
    if (!name || !*name || name[0] == '.' || strchr(name, '/') || strchr(name, '\\')) return false;
    snprintf(dir, sizeof dir, "%s/randomizer/seeds/%s", root, name);
    snprintf(ex, sizeof ex, "%s/exefs", dir);
    return is_dir(ex) && plat_remove_tree(dir);
}

// ---- the game files for the generator
static void copy_progress(uint64_t done, uint64_t total) {
    if (g_cancel) return;
    char s[160];
    snprintf(s, sizeof s, "Preparing your game files (first time only): %d%%", total ? (int)(done * 100 / total) : 0);
    set_step(s, total ? 0.02f + 0.38f * (float)((double)done / (double)total) : 0.02f);
}
static int g_part, g_parts;  // (a folder tree is copied one top folder at a time)
static void part_progress(uint64_t done, uint64_t total) {
    copy_progress((uint64_t)g_part * 1000 + (total ? done * 1000 / total : 0), (uint64_t)g_parts * 1000);
}

static bool copy_small(const char *src, const char *dst) {
    FILE *a = fopen(src, "rb"), *b = a ? fopen(dst, "wb") : NULL;
    if (!a || !b) {
        if (a) fclose(a);
        return false;
    }
    char buf[65536];
    size_t n;
    bool ok = true;
    while (ok && (n = fread(buf, 1, sizeof buf, a)) > 0) ok = fwrite(buf, 1, n, b) == n;
    fclose(a);
    return fclose(b) == 0 && ok;
}

// The generator patches stages, layouts, texts and code. The music and the films (two thirds of the game's size) it never opens.
static bool unneeded(const char *top) { return !strcmp(top, "Sound") || !strcmp(top, "THP"); }

// A game image (romfs.bin of an earlier setup) written out as a folder tree: the generator reads files, not an image.
static bool extract_image(const char *image, const char *dst, char *why, size_t why_size) {
    FILE *f = fopen(image, "rb");
    if (!f) return snprintf(why, why_size, "can't read %s", image), false;
    uint64_t h[10];
    bool ok = fread(h, sizeof h, 1, f) == 1;
    uint64_t doff = h[3], dsz = h[4], foff = h[7], fsz = h[8], data = h[9];
    uint8_t *dm = ok ? malloc(dsz) : NULL, *fm = ok ? malloc(fsz) : NULL;
    ok = ok && dm && fm && !fseeko(f, (off_t)doff, SEEK_SET) && fread(dm, 1, dsz, f) == dsz && !fseeko(f, (off_t)foff, SEEK_SET) &&
         fread(fm, 1, fsz, f) == fsz;
    if (!ok) {
        snprintf(why, why_size, "%s isn't a game image", image);
        free(dm), free(fm), fclose(f);
        return false;
    }
    uint64_t total = 0, done = 0;  // (the total includes what is skipped: skipping moves the bar on)
    for (uint64_t o = 0; o + 0x20 <= fsz;) {
        uint32_t nl;
        uint64_t size;
        memcpy(&size, fm + o + 0x10, 8);
        memcpy(&nl, fm + o + 0x1C, 4);
        total += size;
        o += 0x20 + ((nl + 3) & ~3u);
    }
    char *buf = malloc(1 << 20);
    for (uint64_t o = 0; ok && o + 0x20 <= fsz && !g_cancel;) {
        uint32_t parent, nl;
        uint64_t off, size;
        memcpy(&parent, fm + o, 4);
        memcpy(&off, fm + o + 8, 8);
        memcpy(&size, fm + o + 0x10, 8);
        memcpy(&nl, fm + o + 0x1C, 4);
        char path[P], dir[P] = "", name[256];
        uint32_t chain[16], n = 0;
        bool skip = false;
        for (uint32_t d = parent; d != 0 && d < dsz && n < 16;) {  // (the folder names, root first)
            chain[n++] = d;
            memcpy(&d, dm + d, 4);
        }
        for (int i = (int)n - 1; i >= 0; i--) {
            uint32_t dl;
            memcpy(&dl, dm + chain[i] + 0x14, 4);
            if (dl > 255) dl = 255;
            memcpy(name, dm + chain[i] + 0x18, dl), name[dl] = 0;
            strncat(dir, "/", sizeof dir - strlen(dir) - 1);
            strncat(dir, name, sizeof dir - strlen(dir) - 1);
            if (i == (int)n - 1 && unneeded(name)) skip = true;
        }
        if (skip) {
            done += size;
            o += 0x20 + ((nl + 3) & ~3u);
            continue;
        }
        if (nl > 255) nl = 255;
        memcpy(name, fm + o + 0x20, nl), name[nl] = 0;
        snprintf(path, sizeof path, "%s%s", dst, dir);
        mkdirs(path);
        strncat(path, "/", sizeof path - strlen(path) - 1);
        strncat(path, name, sizeof path - strlen(path) - 1);
        FILE *out = fopen(path, "wb");
        ok = out && !fseeko(f, (off_t)(data + off), SEEK_SET);
        for (uint64_t left = size; ok && left;) {
            size_t k = left < (1 << 20) ? (size_t)left : (size_t)(1 << 20);
            ok = fread(buf, 1, k, f) == k && fwrite(buf, 1, k, out) == k;
            left -= k, done += k;
            copy_progress(done, total);
        }
        if (out) ok = fclose(out) == 0 && ok;
        if (!ok) snprintf(why, why_size, "couldn't write %s (disk full?)", path);
        o += 0x20 + ((nl + 3) & ~3u);
    }
    free(buf), free(dm), free(fm), fclose(f);
    if (g_cancel) snprintf(why, why_size, "Cancelled."), ok = false;
    return ok;
}

// The game's folder tree without what the generator doesn't need.
static bool copy_game_tree(const char *src, const char *dst) {
    mkdirs(dst);
    bool ok = true;
    for (int pass = 0; pass < 2 && ok; pass++) {  // (count, then copy)
        DIR *d = opendir(src);
        struct dirent *e;
        if (!d) return false;
        if (!pass) g_parts = 0;
        g_part = 0;
        while (ok && (e = readdir(d))) {
            if (e->d_name[0] == '.' || unneeded(e->d_name)) continue;
            if (!pass) {
                g_parts++;
                continue;
            }
            if (g_cancel) ok = false;
            char a[P], b[P];
            snprintf(a, sizeof a, "%s/%s", src, e->d_name);
            snprintf(b, sizeof b, "%s/%s", dst, e->d_name);
            ok = ok && (is_dir(a) ? romfs_copy_tree(a, b, part_progress) : copy_small(a, b));
            g_part++;
        }
        closedir(d);
    }
    return ok;
}

// <app>/sshd_extract: exefs (copied: small) and romfs (hard-linked from the game's folder, or written out of an older setup's image),
// done once; a marker holds the size of the game's main so a different game version is prepared again.
static bool prepare_extract(const char *root, const char *app, RandoErr *kind, char *why, size_t why_size) {
    char ex[P], src[P], dst[P], marker[P], want[64], have[64] = "";
    snprintf(ex, sizeof ex, "%s/sshd_extract", app);
    snprintf(src, sizeof src, "%s/extracted/exefs/main", root);
    struct stat sb;
    if (stat(src, &sb)) return snprintf(why, why_size, "The game isn't set up yet (no exefs). Set it up on the start screen first."), false;
    snprintf(want, sizeof want, "v3 %lld", (long long)sb.st_size);
    snprintf(marker, sizeof marker, "%s/.skywardrecomp-extract", ex);
    FILE *m = fopen(marker, "rb");
    if (m) {
        if (fgets(have, sizeof have, m)) have[strcspn(have, "\r\n")] = 0;
        fclose(m);
    }
    if (!strcmp(have, want)) return true;
    if (!strncmp(have, "v2 ", 3) && !strcmp(have + 3, want + 3)) {  // an older copy: complete, with the parts nobody needs
        for (int i = 0; i < 2; i++) {
            snprintf(dst, sizeof dst, "%s/romfs/%s", ex, i ? "THP" : "Sound");
            if (is_dir(dst)) plat_remove_tree(dst);
        }
        m = fopen(marker, "wb");
        if (m) fprintf(m, "%s\n", want), fclose(m);
        return true;
    }
    uint64_t room = disk_free(root);
    if (room && room < 3ull << 30) {
        *kind = RANDO_ERR_DISK;
        return snprintf(why, why_size, "Not enough disk space: the randomizer needs 3 GB free the first time, there is %.1f GB.", (double)room / (1 << 30)), false;
    }
    set_step("Preparing your game files (first time only)", 0.02f);
    mkdirs(ex);
    snprintf(dst, sizeof dst, "%s/exefs", ex);
    mkdirs(dst);
    char dir[P];
    snprintf(dir, sizeof dir, "%s/extracted/exefs", root);
    DIR *d = opendir(dir);
    struct dirent *e;
    while (d && (e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        snprintf(src, sizeof src, "%s/%s", dir, e->d_name);
        char to[P];
        snprintf(to, sizeof to, "%s/%s", dst, e->d_name);
        if (is_file(src) && !copy_small(src, to)) {
            closedir(d);
            return snprintf(why, why_size, "couldn't copy %s (disk full?)", e->d_name), false;
        }
    }
    if (d) closedir(d);
    snprintf(dst, sizeof dst, "%s/romfs", ex);
    snprintf(src, sizeof src, "%s/extracted/romfs", root);
    if (is_dir(dst)) {  // (a half-made or old copy: start over)
        char cmd_rm[P];
        snprintf(cmd_rm, sizeof cmd_rm, "%s.old", dst);
        rename(dst, cmd_rm);
        plat_remove_tree(cmd_rm);
    }
    bool ok;
    if (is_dir(src)) {
        ok = copy_game_tree(src, dst);
        if (!ok) snprintf(why, why_size, "couldn't copy the game's romfs for the generator (disk full?)");
    } else {
        snprintf(src, sizeof src, "%s/extracted/romfs.bin", root);
        ok = extract_image(src, dst, why, why_size);
    }
    if (!ok) return false;
    m = fopen(marker, "wb");
    if (m) fprintf(m, "%s\n", want), fclose(m);
    return true;
}

// ---- the run
static bool log_has(const char *log, const char *text) {
    FILE *f = fopen(log, "rb");
    if (!f) return false;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, n > 200000 ? n - 200000 : 0, SEEK_SET);
    char *buf = malloc(200001);
    size_t k = fread(buf, 1, 200000, f);
    buf[k] = 0;
    fclose(f);
    bool has = strstr(buf, text) != NULL;
    free(buf);
    return has;
}
// The generator's last words as something a player can act on.
static RandoErr explain(const char *log, char *out, size_t size) {
    static const char *const unlucky[] = {"FillError", "GameNotBeatableError", "EntranceShuffleError", "ItemPoolError"};
    if (log_has(log, "SSHDExtractError")) {
        if (log_has(log, "from the 1.0.0 version")) snprintf(out, size, "The randomizer needs the game with its 1.0.1 update. Set the game up again with the update.");
        else snprintf(out, size, "The randomizer doesn't recognize your game files. Set the game up again from a clean copy with the 1.0.1 update.");
        return RANDO_ERR_GAME;
    }
    for (int i = 0; i < 4; i++)
        if (log_has(log, unlucky[i])) {
            snprintf(out, size, "No beatable game came out of this. Try again, or make the settings a little less strict.");
            return RANDO_ERR_UNLUCKY;
        }
    if (log_has(log, "No space left on device")) return snprintf(out, size, "The disk is full."), RANDO_ERR_DISK;
    return snprintf(out, size, "The randomizer stopped before it was done."), RANDO_ERR_OTHER;
}
static void log_last_lines(const char *log, char *out, size_t size, int lines) {
    out[0] = 0;
    FILE *f = fopen(log, "rb");
    if (!f) return;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, n > 4000 ? n - 4000 : 0, SEEK_SET);
    char buf[4001];
    size_t k = fread(buf, 1, 4000, f);
    buf[k] = 0;
    fclose(f);
    char *end = buf + k;
    while (end > buf && (end[-1] == '\n' || end[-1] == '\r')) *--end = 0;
    char *p = end;
    for (int i = 0; i < lines && p > buf; i++) {
        while (p > buf && p[-1] != '\n') p--;
        if (i + 1 < lines && p > buf) p--;
    }
    snprintf(out, size, "%s", p);
}

static void *worker(void *arg) {
    (void)arg;
    char app[P], exe[P], why[400] = "", log[P], cfg[P], out_dir[P];
    if (!rando_app_find(g_root, app, sizeof app, exe, sizeof exe)) return fail("The randomizer isn't installed."), NULL;
    snprintf(log, sizeof log, "%s/randomizer/generate.log", g_root);
    pthread_mutex_lock(&g_lock);
    snprintf(g_st.log, sizeof g_st.log, "%s", log);
    pthread_mutex_unlock(&g_lock);
    RandoErr kind = RANDO_ERR_OTHER;
    if (!prepare_extract(g_root, app, &kind, why, sizeof why)) return fail_as(kind, g_cancel ? "Cancelled." : why[0] ? why : "Preparing the game files failed.", NULL), NULL;
    if (g_cancel) return fail("Cancelled."), NULL;
    set_step("Writing the settings", 0.4f);
    snprintf(cfg, sizeof cfg, "%s/config.yaml", app);
    FILE *f = fopen(cfg, "wb");
    if (!f || fwrite(g_config, 1, strlen(g_config), f) != strlen(g_config)) return fail("Couldn't write the generator's config.yaml."), NULL;
    fclose(f);
    snprintf(out_dir, sizeof out_dir, "%s/sshdr_output", app);
    if (is_dir(out_dir)) plat_remove_tree(out_dir);
    remove(log);  // (what an earlier run said is not this one's)
    const char *argv[] = {exe, "--nogui", NULL};
    set_step("Shuffling the items", 0.45f);
    PlatProc p = plat_spawn_in(app, argv, log, false);
    if (!p) return fail("Couldn't start the generator."), NULL;
    time_t t0 = time(NULL);
    int code;
    while ((code = plat_proc_wait(p, false)) < 0) {
        if (g_cancel) {
            plat_proc_kill(p);
            return fail("Cancelled."), NULL;
        }
        char s[160];
        double secs = difftime(time(NULL), t0);
        snprintf(s, sizeof s, "Shuffling the items, %d s so far", (int)secs);
        const char *stage = log_has(log, "Patching completed") ? "Finishing" : log_has(log, "Applying asm") ? "Patching the game code" :
                            log_has(log, ".msbf") ? "Patching the events" :
                            log_has(log, "Patching started") ? "Patching the stages" : NULL;
        if (stage) snprintf(s, sizeof s, "%s, %d s so far", stage, (int)secs);
        set_step(s, 0.45f + 0.5f * (float)(secs / (secs + 25.0)));
        plat_sleep_until_ns(plat_now_ns() + 200000000ull);
    }
    if (code != 0 || !is_dir(out_dir) || !log_has(log, "Randomization complete")) {
        char tail[600], msg[300], detail[900];
        log_last_lines(log, tail, sizeof tail, 6);
        RandoErr k = explain(log, msg, sizeof msg);
        snprintf(detail, sizeof detail, "Exit code %d. %s", code, tail);
        return fail_as(k, msg, detail), NULL;
    }
    // keep it as a seed: <data>/randomizer/seeds/<date>-<seed>/{exefs, romfs, config.yaml, logs}
    set_step("Saving the game", 0.97f);
    char name[96], seeds[P], dest[P], safe[48];
    size_t k = 0;
    for (const char *c = g_seed_name; *c && k + 1 < sizeof safe; c++)
        safe[k++] = (*c >= '0' && *c <= '9') || (*c >= 'a' && *c <= 'z') || (*c >= 'A' && *c <= 'Z') || *c == '-' || *c == '_' ? *c : '-';
    safe[k] = 0;
    time_t now = time(NULL);
    struct tm tmv;
#ifdef _WIN32
    localtime_s(&tmv, &now);
#else
    localtime_r(&now, &tmv);
#endif
    snprintf(name, sizeof name, "%04d%02d%02d-%02d%02d%02d-%s", tmv.tm_year + 1900, tmv.tm_mon + 1, tmv.tm_mday, tmv.tm_hour, tmv.tm_min, tmv.tm_sec, safe);
    snprintf(seeds, sizeof seeds, "%s/randomizer/seeds", g_root);
    mkdirs(seeds);
    snprintf(dest, sizeof dest, "%s/%s", seeds, name);
    if (rename(out_dir, dest)) return fail("Couldn't keep the game (the data folder and the generator's folder must be on one disk)."), NULL;
    char dst2[P];
    snprintf(dst2, sizeof dst2, "%s/config.yaml", dest);
    copy_small(cfg, dst2);
    // its spoiler logs: the generator writes them to logs/<name>; kept next to the seed
    char logs[P];
    snprintf(logs, sizeof logs, "%s/logs", app);
    DIR *ld = opendir(logs);
    struct dirent *e;
    time_t newest = 0;
    while (ld && (e = readdir(ld))) {
        char lp[P];
        struct stat sb;
        snprintf(lp, sizeof lp, "%s/%s", logs, e->d_name);
        if (e->d_name[0] == '.' || stat(lp, &sb) || !S_ISREG(sb.st_mode) || sb.st_mtime < t0 - 5) continue;
        char to[P];
        snprintf(to, sizeof to, "%s/%s", dest, e->d_name);
        copy_small(lp, to);
        if (sb.st_mtime > newest) newest = sb.st_mtime;
    }
    if (ld) closedir(ld);
    pthread_mutex_lock(&g_lock);
    g_st.state = RANDO_DONE;
    g_st.progress = 1.0f;
    snprintf(g_st.step, sizeof g_st.step, "Done");
    snprintf(g_st.output, sizeof g_st.output, "%s", dest);
    pthread_mutex_unlock(&g_lock);
    return NULL;
}

bool rando_generate_start(const char *root, const char *seed_name, const char *config_text, char *error, size_t error_size) {
    char app[P], exe[P];
    pthread_mutex_lock(&g_lock);
    bool busy = g_st.state == RANDO_WORKING;
    pthread_mutex_unlock(&g_lock);
    if (busy) return snprintf(error, error_size, "A seed is already being made."), false;
    if (!rando_app_find(root, app, sizeof app, exe, sizeof exe))
        return snprintf(error, error_size, "The generator isn't installed in %s/randomizer/app.", root), false;
    if (strlen(config_text) >= sizeof g_config) return snprintf(error, error_size, "The settings are too long."), false;
    snprintf(g_root, sizeof g_root, "%s", root);
    snprintf(g_seed_name, sizeof g_seed_name, "%s", seed_name);
    snprintf(g_config, sizeof g_config, "%s", config_text);
    g_cancel = false;
    pthread_mutex_lock(&g_lock);
    memset(&g_st, 0, sizeof g_st);
    g_st.state = RANDO_WORKING;
    snprintf(g_st.step, sizeof g_st.step, "Starting");
    pthread_mutex_unlock(&g_lock);
    pthread_t t;
    if (pthread_create(&t, NULL, worker, NULL)) {
        fail("Couldn't start the worker.");
        return snprintf(error, error_size, "Couldn't start the worker."), false;
    }
    pthread_detach(t);
    return true;
}

void rando_generate_status(RandoStatus *out) {
    pthread_mutex_lock(&g_lock);
    *out = g_st;
    pthread_mutex_unlock(&g_lock);
}
void rando_generate_cancel(void) { g_cancel = true; }
void rando_generate_clear(void) {
    pthread_mutex_lock(&g_lock);
    if (g_st.state != RANDO_WORKING) memset(&g_st, 0, sizeof g_st);
    pthread_mutex_unlock(&g_lock);
}

// ---- fetching the generator
#define REPO_API "https://api.github.com/repos/mint-choc-chip-skyblade/sshd-rando/releases/latest"
#define RAW_URL "https://raw.githubusercontent.com/mint-choc-chip-skyblade/sshd-rando/%s/data/%s"
static RandoStatus g_in;
static bool g_in_cancel, g_in_lists;  // (lists: only the two lists, not the program)
static char g_in_root[P];

bool rando_supported(void) {
#if defined(_WIN32) || defined(__APPLE__) || (defined(__x86_64__) && !defined(__ANDROID__))
    return true;
#else
    return false;
#endif
}

const char *rando_system(void) {
#if defined(_WIN32)
    return "windows";
#elif defined(__APPLE__)
#if defined(__aarch64__) || defined(__arm64__)
    return "macos_apple_silicon";
#else
    return "macos_intel";
#endif
#else
    return "linux";
#endif
}

bool rando_pick_asset(const ModsJson *j, const char *system, char *name, size_t name_size, char *url, size_t url_size) {
    for (int i = 0; i < 16; i++) {
        char path[64];
        snprintf(path, sizeof path, "assets[%d]/name", i);
        const char *n = mods_json_get(j, path);
        if (!n) break;
        if (!strstr(n, system)) continue;
        snprintf(path, sizeof path, "assets[%d]/browser_download_url", i);
        const char *u = mods_json_get(j, path);
        if (!u || strncmp(u, "https://", 8)) continue;
        snprintf(name, name_size, "%s", n);
        snprintf(url, url_size, "%s", u);
        return true;
    }
    return false;
}

typedef struct { char *buf; size_t n; } Body;
static bool body_sink(const void *b, size_t len, uint64_t total, void *user) {
    (void)total;
    Body *d = (Body *)user;
    d->buf = (char *)realloc(d->buf, d->n + len + 1);
    if (!d->buf) return false;
    memcpy(d->buf + d->n, b, len), d->n += len, d->buf[d->n] = 0;
    return true;
}
static bool in_progress(uint64_t done, uint64_t total, void *user) {
    (void)user;
    if (g_in_cancel) return false;
    pthread_mutex_lock(&g_lock);
    if (total) g_in.progress = 0.1f + 0.6f * (float)((double)done / (double)total);
    if (total) snprintf(g_in.step, sizeof g_in.step, "Downloading the randomizer: %d of %d MB", (int)(done >> 20), (int)(total >> 20));
    else snprintf(g_in.step, sizeof g_in.step, "Downloading the randomizer: %d MB", (int)(done >> 20));
    pthread_mutex_unlock(&g_lock);
    return true;
}
static void in_step(const char *s, float f) {
    pthread_mutex_lock(&g_lock);
    snprintf(g_in.step, sizeof g_in.step, "%s", s);
    g_in.progress = f;
    pthread_mutex_unlock(&g_lock);
}
static void *in_fail(const char *why) {
    pthread_mutex_lock(&g_lock);
    g_in.state = RANDO_FAILED;
    g_in.kind = g_in_cancel ? RANDO_ERR_CANCELLED : RANDO_ERR_NETWORK;
    snprintf(g_in.error, sizeof g_in.error, "%s", why);
    pthread_mutex_unlock(&g_lock);
    return NULL;
}

// Everything in src moved into dst, folders merged, files replaced.
static void move_into(const char *src, const char *dst) {
    mkdirs(dst);
    DIR *d = opendir(src);
    struct dirent *e;
    while (d && (e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char a[P], b[P];
        snprintf(a, sizeof a, "%s/%s", src, e->d_name);
        snprintf(b, sizeof b, "%s/%s", dst, e->d_name);
        if (is_dir(a) && is_dir(b)) move_into(a, b);
        else {
            if (is_dir(b)) plat_remove_tree(b);
            else remove(b);
            rename(a, b);
        }
    }
    if (d) closedir(d);
}

// The settings list and the locations list of one release, each to a file of its own first: a broken download never replaces one.
static bool fetch_lists(const char *dir, const char *tag, char *err, size_t err_size) {
    static const char *const names[] = {"settings_list.yaml", "locations.yaml"};
    for (int i = 0; i < 2; i++) {
        char url[300], file[P], part[P];
        snprintf(url, sizeof url, RAW_URL, tag, names[i]);
        snprintf(file, sizeof file, "%s/%s", dir, names[i]);
        snprintf(part, sizeof part, "%s.part", file);
        ModsHttpOpts o;
        mods_http_defaults(&o);
        o.max_bytes = 4u << 20;
        o.timeout_ms = 30000;
        if (!mods_http_download(url, part, &o, err, err_size)) return remove(part), false;
        remove(file);
        if (rename(part, file)) return snprintf(err, err_size, "couldn't write %s", names[i]), false;
    }
    return true;
}
static void *in_done(const char *what) {
    pthread_mutex_lock(&g_lock);
    g_in.state = RANDO_DONE;
    g_in.progress = 1.0f;
    snprintf(g_in.step, sizeof g_in.step, "%s", what);
    pthread_mutex_unlock(&g_lock);
    return NULL;
}
static bool tag_ok(const char *t) {
    return t && *t && strlen(t) <= 40 && strspn(t, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-") == strlen(t);
}

static void *install_worker(void *arg) {
    (void)arg;
    char err[300] = "", dir[P], stage[P], file[P], name[200], url[600], tag[64] = "";
    snprintf(dir, sizeof dir, "%s/randomizer", g_in_root);
    mkdirs(dir);
    if (g_in_lists) {  // (the lists of the version that is installed, when one is)
        char vp[P], a[P], x[P];
        snprintf(vp, sizeof vp, "%s/version.txt", dir);
        FILE *vf = rando_app_find(g_in_root, a, sizeof a, x, sizeof x) ? fopen(vp, "rb") : NULL;
        if (vf) {
            if (fgets(tag, sizeof tag, vf)) tag[strcspn(tag, "\r\n")] = 0;
            fclose(vf);
        }
        in_step("Getting the list of settings", 0.3f);
        if (tag_ok(tag)) return fetch_lists(dir, tag, err, sizeof err) ? in_done("Ready") : in_fail(err[0] ? err : "The lists couldn't be downloaded.");
    }
    in_step("Looking for the latest version", 0.02f);
    ModsHttpOpts opts;
    mods_http_defaults(&opts);
    opts.max_bytes = 4u << 20;
    opts.timeout_ms = 20000;
    Body body = {0};
    if (!mods_http_get(REPO_API, &opts, body_sink, &body, err, sizeof err)) return free(body.buf), in_fail(err[0] ? err : "Couldn't reach GitHub.");
    ModsJson j;
    bool parsed = body.buf && mods_json_parse(body.buf, body.n, &j, err, sizeof err);
    free(body.buf);
    if (!parsed) return in_fail("GitHub's answer couldn't be read.");
    const char *t = mods_json_get(&j, "tag_name");
    if (!tag_ok(t)) {
        mods_json_free(&j);
        return in_fail("GitHub's answer has no release name.");
    }
    snprintf(tag, sizeof tag, "%s", t);
    bool picked = rando_pick_asset(&j, rando_system(), name, sizeof name, url, sizeof url);
    mods_json_free(&j);
    if (g_in_lists) return fetch_lists(dir, tag, err, sizeof err) ? in_done("Ready") : in_fail(err[0] ? err : "The lists couldn't be downloaded.");
    if (!picked) return in_fail("The latest release has no download for this system.");
    if (strchr(name, '/') || strchr(name, '\\') || strstr(name, "..")) return in_fail("The release file has an odd name.");
    snprintf(file, sizeof file, "%s/download-%s", dir, name);
    ModsHttpOpts dl;
    mods_http_defaults(&dl);
    dl.max_bytes = 400ull << 20;
    dl.timeout_ms = 600000;  // (libcurl counts this for the whole transfer: 100 MB on a slow line)
    dl.progress = in_progress;
    in_step("Downloading the randomizer", 0.1f);
    if (!mods_http_download(url, file, &dl, err, sizeof err)) return in_fail(err[0] ? err : "The download failed.");
    if (g_in_cancel) return remove(file), in_fail("Cancelled.");
    in_step("Unpacking", 0.72f);
    snprintf(stage, sizeof stage, "%s/unpack", dir);
    plat_remove_tree(stage);
    mkdirs(stage);
    size_t nl = strlen(name);
    if (nl > 4 && !strcmp(name + nl - 4, ".zip")) {
        plat_remove_tree(stage);
        ZipSafeLimits lim;
        zip_safe_default_limits(&lim);
        lim.max_bytes = 1ull << 30;  // (the program is ~100 MB unpacked: well under)
        if (!mods_unpack(file, stage, &lim, err, sizeof err)) return remove(file), in_fail(err[0] ? err : "Couldn't unpack the download.");
    } else {
#ifdef _WIN32
        return remove(file), in_fail("This release comes as a tar file, which this system can't unpack.");
#else
        const char *argv[] = {"/usr/bin/tar", "-xf", file, NULL};
        PlatProc pr = plat_spawn_in(stage, argv, NULL, false);
        int code = pr ? plat_proc_wait(pr, true) : 255;
        if (code != 0) return remove(file), plat_remove_tree(stage), in_fail("Couldn't unpack the download (tar failed).");
#endif
    }
    remove(file);
    char root_dir[P];  // (a single top folder: its content is the app)
    snprintf(root_dir, sizeof root_dir, "%s", stage);
    DIR *sd = opendir(stage);
    struct dirent *e;
    int entries = 0;
    char only[P] = "";
    while (sd && (e = readdir(sd))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        entries++;
        snprintf(only, sizeof only, "%s/%s", stage, e->d_name);
    }
    if (sd) closedir(sd);
    if (entries == 1 && is_dir(only)) snprintf(root_dir, sizeof root_dir, "%s", only);
    char app[P];
    snprintf(app, sizeof app, "%s/app", dir);
    move_into(root_dir, app);
    plat_remove_tree(stage);
    char exe[P], appd[P];
    if (!rando_app_find(g_in_root, appd, sizeof appd, exe, sizeof exe)) return in_fail("The download didn't hold the generator program.");
#ifndef _WIN32
    chmod(exe, 0755);
#endif
    in_step("Getting the list of settings", 0.9f);
    if (!fetch_lists(dir, tag, err, sizeof err)) return in_fail(err[0] ? err : "The lists couldn't be downloaded.");
    char ver[P];
    snprintf(ver, sizeof ver, "%s/version.txt", dir);
    FILE *v = fopen(ver, "wb");
    if (v) fprintf(v, "%s", tag), fclose(v);
    char done[96];
    snprintf(done, sizeof done, "Installed %s", tag);
    return in_done(done);
}

static bool in_start(const char *root, bool lists, char *error, size_t error_size) {
    pthread_mutex_lock(&g_lock);
    bool busy = g_in.state == RANDO_WORKING;
    pthread_mutex_unlock(&g_lock);
    if (busy) return snprintf(error, error_size, "A download is already running."), false;
    snprintf(g_in_root, sizeof g_in_root, "%s", root);
    g_in_cancel = false;
    g_in_lists = lists;
    pthread_mutex_lock(&g_lock);
    memset(&g_in, 0, sizeof g_in);
    g_in.state = RANDO_WORKING;
    snprintf(g_in.step, sizeof g_in.step, "Starting");
    pthread_mutex_unlock(&g_lock);
    pthread_t t;
    if (pthread_create(&t, NULL, install_worker, NULL)) {
        in_fail("Couldn't start the worker.");
        return snprintf(error, error_size, "Couldn't start the worker."), false;
    }
    pthread_detach(t);
    return true;
}
bool rando_install_start(const char *root, char *error, size_t error_size) { return in_start(root, false, error, error_size); }
bool rando_lists_start(const char *root, char *error, size_t error_size) { return in_start(root, true, error, error_size); }
bool rando_lists_present(const char *root) {
    char p[P];
    snprintf(p, sizeof p, "%s/randomizer/locations.yaml", root);
    return is_file(p) && rando_schema_path(root, p, sizeof p);
}
void rando_install_status(RandoStatus *out) {
    pthread_mutex_lock(&g_lock);
    *out = g_in;
    pthread_mutex_unlock(&g_lock);
}
void rando_install_cancel(void) { g_in_cancel = true; }
void rando_install_clear(void) {
    pthread_mutex_lock(&g_lock);
    if (g_in.state != RANDO_WORKING) memset(&g_in, 0, sizeof g_in);
    pthread_mutex_unlock(&g_lock);
}
