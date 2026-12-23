// The generator runner (runtime/mods/rando_run.c, SKY-95) with a fake generator program: prepares the game files, writes the config,
// runs the program in its folder, keeps the result as a seed, reports failure with the log's last lines, and can be cancelled.
// POSIX only (the platform calls are small stand-ins here). argv[1]: a data folder prepared by the .py (extracted/, randomizer/app/).
#include <assert.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <ftw.h>
#include <signal.h>
#include <spawn.h>
#include <sys/wait.h>
#include <time.h>

#include "../runtime/mods/rando_run.h"
#include "../runtime/mods/arch_safe.h"
#include "../runtime/mods/mods_http.h"
#include "../runtime/platform.h"

extern char **environ;
intptr_t plat_spawn_in(const char *cwd, const char *const argv[], const char *log, bool append) {
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_addchdir_np(&fa, cwd);
    posix_spawn_file_actions_addopen(&fa, 1, log ? log : "/dev/null", O_WRONLY | O_CREAT | (append ? O_APPEND : O_TRUNC), 0644);
    posix_spawn_file_actions_adddup2(&fa, 1, 2);
    pid_t pid;
    int rc = posix_spawn(&pid, argv[0], &fa, NULL, (char *const *)argv, environ);
    return rc ? 0 : pid;
}
int plat_proc_wait(intptr_t p, bool block) {
    int st = 0;
    pid_t r = waitpid((pid_t)p, &st, block ? 0 : WNOHANG);
    if (r == 0) return -1;
    return r < 0 ? 255 : WIFEXITED(st) ? WEXITSTATUS(st) : 200;
}
void plat_proc_kill(intptr_t p) { kill((pid_t)p, SIGKILL), waitpid((pid_t)p, NULL, 0); }
static int rm(const char *p, const struct stat *sb, int f, struct FTW *w) { (void)sb, (void)f, (void)w; return remove(p); }
bool plat_remove_tree(const char *dir) { return nftw(dir, rm, 16, FTW_DEPTH | FTW_PHYS) == 0; }
uint64_t plat_now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
void plat_sleep_until_ns(uint64_t t) {
    uint64_t n = plat_now_ns();
    if (t > n) { struct timespec ts = {(time_t)((t - n) / 1000000000ull), (long)((t - n) % 1000000000ull)}; nanosleep(&ts, NULL); }
}

// (the download side is exercised by hand against GitHub; here it is only linked)
void mods_http_defaults(ModsHttpOpts *o) { memset(o, 0, sizeof *o); }
bool mods_http_get(const char *u, const ModsHttpOpts *o, ModsHttpSink s, void *x, char *e, size_t n) { (void)u, (void)o, (void)s, (void)x; snprintf(e, n, "offline"); return false; }
bool mods_http_download(const char *u, const char *p, const ModsHttpOpts *o, char *e, size_t n) { (void)u, (void)p, (void)o; snprintf(e, n, "offline"); return false; }
bool mods_unpack(const char *p, const char *d, const ZipSafeLimits *l, char *e, size_t n) { (void)p, (void)d, (void)l; snprintf(e, n, "no"); return false; }
void zip_safe_default_limits(ZipSafeLimits *l) { memset(l, 0, sizeof *l); }

static bool exists(const char *fmt, const char *a, const char *b) {
    char p[2200];
    snprintf(p, sizeof p, fmt, a, b);
    struct stat sb;
    return !stat(p, &sb);
}
static RandoStatus wait_done(void) {
    RandoStatus s;
    for (int i = 0; i < 400; i++) {
        rando_generate_status(&s);
        if (s.state != RANDO_WORKING) return s;
        struct timespec ts = {0, 50 * 1000000};
        nanosleep(&ts, NULL);
    }
    assert(!"timed out");
    return s;
}

int main(int argc, char **argv) {
    assert(argc == 3);
    const char *root = argv[1];
    char err[300] = "", app[1100], exe[1100], schema[1100];
    assert(rando_app_find(root, app, sizeof app, exe, sizeof exe) && strstr(exe, "Skyward Sword HD Randomizer"));
    assert(!rando_schema_path(root, schema, sizeof schema) && strstr(schema, "randomizer/settings_list.yaml"));  // (not there: where to put it)

    // a run: the files prepared once, the config written in the app folder, the output kept as a seed
    assert(rando_generate_start(root, "My Seed!", "seed: 'My Seed!'\nWorld 1:\n  item_pool: 'standard'\n", err, sizeof err));
    assert(!rando_generate_start(root, "again", "x", err, sizeof err) && strstr(err, "already"));  // (one at a time)
    RandoStatus s = wait_done();
    if (s.state != RANDO_DONE) fprintf(stderr, "failed: %s\n", s.error);
    assert(s.state == RANDO_DONE && strstr(s.output, "/randomizer/seeds/") && strstr(s.output, "-My-Seed-"));
    assert(exists("%s/exefs/main", s.output, "") && exists("%s/romfs/Layout/a.arc", s.output, "") && exists("%s/config.yaml", s.output, ""));
    assert(exists("%s/Seed Spoiler Log.txt", s.output, ""));  // (the generator's logs of this run travel with the seed)
    assert(exists("%s/sshd_extract/exefs/main", app, "") && exists("%s/sshd_extract/romfs/Layout/a.arc", app, ""));  // (what the fake checked)
    assert(!exists("%s/sshdr_output", app, ""));  // (moved to the seed)
    char names[8][96];
    assert(rando_seed_list(root, names, 8) == 1 && strstr(s.output, names[0]));
    rando_generate_clear();
    rando_generate_status(&s);
    assert(s.state == RANDO_IDLE);

    // a second run: the game files are not prepared again (the marker), the seed list grows, newest first
    char marker[1200], mark_before[64] = "";
    snprintf(marker, sizeof marker, "%s/sshd_extract/.skywardrecomp-extract", app);
    FILE *m = fopen(marker, "rb");
    assert(m && fgets(mark_before, sizeof mark_before, m));
    fclose(m);
    struct timespec ts = {1, 100000000};
    nanosleep(&ts, NULL);  // (the seed folders are named by the second)
    assert(rando_generate_start(root, "second", "seed: 'second'\n", err, sizeof err));
    s = wait_done();
    assert(s.state == RANDO_DONE && rando_seed_list(root, names, 8) == 2 && strstr(s.output, names[0]) && strstr(names[0], "second"));
    rando_generate_clear();

    // a generator that fails: the run says so, with the log's last lines
    char flag[1200];
    snprintf(flag, sizeof flag, "%s/randomizer/app/FAIL", root);
    FILE *ff = fopen(flag, "wb");
    fclose(ff);
    assert(rando_generate_start(root, "bad", "seed: 'bad'\n", err, sizeof err));
    s = wait_done();
    assert(s.state == RANDO_FAILED && strstr(s.error, "stopped before") && strstr(s.detail, "code 3") && strstr(s.detail, "Error: the extract is wrong") && s.kind == RANDO_ERR_OTHER);
    rando_generate_clear();
    remove(flag);
    // no beatable game: told apart, so the page can roll another seed
    snprintf(flag, sizeof flag, "%s/randomizer/app/UNLUCKY", root);
    ff = fopen(flag, "wb");
    fclose(ff);
    assert(rando_generate_start(root, "bad", "seed: 'bad'\n", err, sizeof err));
    s = wait_done();
    assert(s.state == RANDO_FAILED && s.kind == RANDO_ERR_UNLUCKY && strstr(s.error, "beatable"));
    rando_generate_clear();
    remove(flag);

    // cancelled while it runs
    snprintf(flag, sizeof flag, "%s/randomizer/app/SLOW", root);
    ff = fopen(flag, "wb");
    fclose(ff);
    assert(rando_generate_start(root, "slow", "seed: 'slow'\n", err, sizeof err));
    nanosleep(&(struct timespec){0, 600 * 1000000}, NULL);
    rando_generate_cancel();
    s = wait_done();
    if (s.state != RANDO_FAILED || !strstr(s.error, "Cancelled")) fprintf(stderr, "state %d: %s\n", s.state, s.error);
    assert(s.state == RANDO_FAILED && strstr(s.error, "Cancelled") && s.kind == RANDO_ERR_CANCELLED);
    rando_generate_clear();
    remove(flag);

    // the music and the films are not copied for the generator; a kept seed can be deleted, nothing else can
    assert(!exists("%s/sshd_extract/romfs/Sound", app, ""));
    assert(!rando_seed_delete(root, "../app") && !rando_seed_delete(root, "") && rando_seed_delete(root, names[1]) && rando_seed_list(root, names, 8) == 1);

    // the release asset for each system, from GitHub's own JSON shape; a download that isn't https is never taken
    const char *rel = "{\"tag_name\":\"ver2.2\",\"assets\":[{\"name\":\"X_linux.tar\",\"browser_download_url\":\"https://h/l\"},"
                      "{\"name\":\"X_windows.zip\",\"browser_download_url\":\"https://h/w\"},"
                      "{\"name\":\"X_macos_intel.tar\",\"browser_download_url\":\"http://h/insecure\"}]}";
    ModsJson j;
    char an[100], au[100];
    assert(mods_json_parse(rel, strlen(rel), &j, err, sizeof err));
    assert(rando_pick_asset(&j, "windows", an, sizeof an, au, sizeof au) && !strcmp(au, "https://h/w") && !strcmp(an, "X_windows.zip"));
    assert(rando_pick_asset(&j, "linux", an, sizeof an, au, sizeof au) && !strcmp(an, "X_linux.tar"));
    assert(!rando_pick_asset(&j, "macos_intel", an, sizeof an, au, sizeof au));  // (not https)
    assert(!rando_pick_asset(&j, "macos_apple_silicon", an, sizeof an, au, sizeof au));  // (none for it)
    mods_json_free(&j);
    assert(rando_system() && *rando_system());
    assert(rando_install_start(root, err, sizeof err));  // (offline here: it fails, plainly)
    RandoStatus is;
    for (int i = 0; i < 100; i++) { rando_install_status(&is); if (is.state != RANDO_WORKING) break; nanosleep(&(struct timespec){0, 50 * 1000000}, NULL); }
    assert(is.state == RANDO_FAILED && strstr(is.error, "offline"));

    // no generator installed
    char nogen[1200];
    snprintf(nogen, sizeof nogen, "%s/nowhere", root);
    assert(!rando_generate_start(nogen, "x", "y", err, sizeof err) && strstr(err, "isn't installed"));
    // a setup that has only the game image (romfs.bin of an earlier version): its files are written out for the generator
    rando_generate_clear();
    assert(rando_generate_start(argv[2], "image", "seed: 'image'\n", err, sizeof err));
    s = wait_done();
    if (s.state != RANDO_DONE) fprintf(stderr, "failed: %s\n", s.error);
    assert(s.state == RANDO_DONE);
    char app2[1100], exe2[1100], p[1300];
    assert(rando_app_find(argv[2], app2, sizeof app2, exe2, sizeof exe2));
    snprintf(p, sizeof p, "%s/sshd_extract/romfs/Object/NX/b.arc", app2);
    FILE *g = fopen(p, "rb");
    char got[8] = {0};
    assert(g && fread(got, 1, 7, g) == 7 && !strcmp(got, "b-bytes"));
    fclose(g);
    snprintf(p, sizeof p, "%s/sshd_extract/romfs/Sound/s.bin", app2);
    assert(!exists("%s", p, ""));
    snprintf(p, sizeof p, "%s/sshd_extract/romfs/r.bin", app2);
    assert(exists("%s", p, ""));
    puts("rando run: ok");
    return 0;
}
