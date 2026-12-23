// The crash journal and its helper, for real: this program starts itself in each role (runtime/crash_detect.c,
// runtime/crash_watch.h). test_crash_detect <data folder>
#include <assert.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include "crash_detect.h"
#include "crash_watch.h"

static const char *g_data;
const char *rt_data_root(void) { return g_data; }
const char *plat_log_path(void) { return "/logs/a b.log"; }
const char *larecomp_version(void) { return "v1"; }

static char *slurp(const char *name) {
    static char b[4096];
    char p[700];
    snprintf(p, sizeof p, "%s/%s", g_data, name);
    FILE *f = fopen(p, "rb");
    b[0] = 0;
    if (f) b[fread(b, 1, sizeof b - 1, f)] = 0, fclose(f);
    return b;
}

static int app(const char *how) {
    crash_detect_start();
    crash_detect_stage("F000"), crash_detect_stage("F020");
    crash_detect_cheats("L"), crash_detect_cheats("L");
    if (!strcmp(how, "exit")) exit(0);
    if (!strcmp(how, "kill")) kill(getpid(), SIGKILL);
    crash_detect_crash("signal 11", 0, 0x700026f958, 0x10);
    crash_detect_at("f_700026f958+373e");
    if (!strcmp(how, "crash") && !crash_detect_say("The game crashed\n\nText")) return 9;
    if (!strcmp(how, "mute")) exit(1);  // (exit() on the way down must not hide the crash)
    signal(SIGABRT, SIG_DFL);
    abort();
}

static int run(const char *how) {  // returns once the app and, its stderr being open in it, only the app has ended
    char cmd[1500];
    snprintf(cmd, sizeof cmd, "rm -f '%s/shown'; '/proc/%d/exe' '%s' %s 2>'%s/err' >/dev/null", g_data, getpid(), g_data, how, g_data);
    int r = system(cmd);
    for (int i = 0; i < 100 && !*slurp("shown"); i++) usleep(20000);
    return r;
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "--crash-helper")) {
        char text[2000] = "-", p[1200];
        int32_t before = 0;
        bool tell = crash_helper_wait(argv[2], (uint32_t)atoi(argv[3]), text, sizeof text, &before);
        snprintf(p, sizeof p, "%s", argv[2]);
        for (int i = 0; i < 2; i++) *strrchr(p, '/') = 0;
        strcat(p, "/shown");
        FILE *f = fopen(p, "wb");
        fprintf(f, "%s|%s", tell ? "tell" : "quiet", text);
        fclose(f);
        return 0;
    }
    assert(argc >= 2);
    g_data = argv[1];
    if (argc == 3) return app(argv[2]);
    mkdir(g_data, 0755);

    assert(run("exit") == 0);
    assert(!strncmp(slurp("shown"), "quiet|", 6));
    assert(run("crash") != 0 && !strcmp(slurp("shown"), "tell|The game crashed\n\nText"));
    // the next start is told once, with everything the crash left
    assert(run("exit") == 0);
    const char *e = slurp("err");
    assert(strstr(e, "the last run did not end normally: signal 11 fa=0x0 pc=0x700026f958 lr=0x10, at f_700026f958+373e, stage F020, cheats L, version v1"));
    assert(run("exit") == 0 && !*slurp("err"));
    // the same crash once more: the player is told that it repeats
    assert(run("crash") != 0 && strstr(slurp("shown"), "tell|The game crashed\n\nText\n\nIt has stopped in the same way 2 times now."));
    assert(run("exit") == 0);
    // the text never got written: the helper has words of its own, and exit() did not hide it
    run("mute");
    assert(strstr(slurp("shown"), "tell|SkywardRecomp closed unexpectedly") && strstr(slurp("shown"), "/logs/a b.log"));
    // killed: nobody is bothered, but the next log says so
    run("kill");
    assert(!strncmp(slurp("shown"), "quiet|", 6));
    assert(run("exit") == 0 && strstr(slurp("err"), "no crash was caught (killed, power loss or a hard stop), stage F020"));
    puts("crash detect: ok");
    return 0;
}
