// A crash in the middle of a save never leaves a mixed or cut-off save: a child process writes and commits whole saves
// over and over (all 'A', then all 'B', ...) and is killed (SIGKILL) at a random moment; after each kill the
// committed file is one complete save, and the next mount drops the working copy the crash left. (A power cut also
// loses what the OS had not written yet: the Commit syncs the copy before the rename for that; not simulated here.)
#include "test_host_fs.h"
#ifndef _WIN32
#include <signal.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#endif
#define SAVE_BYTES (256 * 1024)
#define ROUNDS 120

static char path[1300], pending[1320];

static int whole_save(void) {  // the save's byte, after checking every byte of it is that one
    static unsigned char buf[SAVE_BYTES + 1];
    FILE *f = fopen(path, "rb");
    assert(f);
    size_t n = fread(buf, 1, sizeof buf, f);
    fclose(f);
    assert(n == SAVE_BYTES);
    for (size_t i = 1; i < n; i++) assert(buf[i] == buf[0]);
    return buf[0];
}

int main(int argc, char **argv) {
    assert(argc == 2);
#ifdef _WIN32
    (void)argv;
    puts("test_save_crash: skipped (no fork here)");
    return 0;
#else
    char dir[1200];
    g_save_dir = argv[1];
    snprintf(dir, sizeof dir, "%s/user", argv[1]);
    assert(!mkdir(dir, 0755) || errno == EEXIST);
    snprintf(path, sizeof path, "%s/slot.bin", dir);
    snprintf(pending, sizeof pending, "%s.pending", path);
    put_file(path, 'A', SAVE_BYTES);
    srand((unsigned)time(NULL));
    int mid_save = 0, changed = 0, last = 'A';
    for (int round = 0; round < ROUNDS; round++) {
        pid_t pid = fork();
        assert(pid >= 0);
        if (!pid) {  // the game: saves until it is killed (its mount drops the copy an earlier kill left)
            static unsigned char buf[SAVE_BYTES];
            Service *mount = open_host_fs("user");
            assert(mount);
            for (unsigned k = 1;; k++) {
                memset(buf, 'A' + k % 26, sizeof buf);
                IpcResp opened = open_file(mount, "/slot.bin", 2);
                assert(!opened.result);
                assert(!write_file(opened.objects[0], buf, sizeof buf, 0));
                close_file(opened.objects[0]);
                assert(!commit_mount(mount));
            }
        }
        struct timespec at = {0, (long)(rand() % 15000) * 1000};  // 0..15 ms in
        nanosleep(&at, NULL);
        assert(!kill(pid, SIGKILL));
        int status = 0;
        assert(waitpid(pid, &status, 0) == pid && WIFSIGNALED(status));  // (killed, not an assert failing in it)
        if (!access(pending, F_OK)) mid_save++;
        int now = whole_save();
        if (now != last) changed++, last = now;
    }
    Service *mount = open_host_fs("user");  // the next start: the crash's working copy goes, the save stays
    assert(mount && access(pending, F_OK) && whole_save() == last);
    printf("test_save_crash: %d kills, %d mid-save (a working copy left), %d with a newer save: every save whole\n", ROUNDS,
           mid_save, changed);
    assert(mid_save > 0 && changed > 0);  // (the kills did land inside saves, and saves did complete between them)
    return 0;
#endif
}
