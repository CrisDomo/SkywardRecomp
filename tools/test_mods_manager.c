/* The install queue (runtime/mods/mods_manager.c): at most two at once, pause keeps the bytes, resume continues them,
   cancel deletes them, a failed one can be retried. The network, the unpacker and the installer are stand-ins.
   Run: cargo test -p skyward-repotests --test mods_tests mods_manager */
#include "mods/arch_safe.h"
#include "mods/linkle_repair.h"
#include "mods/mods_catalog.h"
#include "mods/mods_http.h"
#include "mods/mods_install.h"
#include "mods/mods_manager.h"
#include "mods/mods_verified.h"
#include "platform.h"
#include "reshade_import.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s\n", __LINE__, #c); dump(); exit(1); } } while (0)
enum { SIZE = 1000 };

static ModsSnapshot snap;
static void dump(void) {
    for (int i = 0; i < snap.jobs_n; i++)
        fprintf(stderr, "  %d %s: %s %llu/%llu err=%s\n", snap.jobs[i].slot, snap.jobs[i].title, snap.jobs[i].status,
                (unsigned long long)snap.jobs[i].done, (unsigned long long)snap.jobs[i].total, snap.jobs[i].err);
}

// ---- the network: "<path>.part" grows by one byte a step while the gate is open; it holds SIZE bytes when done
static _Atomic bool gate, broken;
static _Atomic int now, most, started_from = -1, installs;
static pthread_mutex_t lk = PTHREAD_MUTEX_INITIALIZER;
void mods_http_defaults(ModsHttpOpts *o) { memset(o, 0, sizeof *o); }
void mods_http_forget(const char *p) { (void)p; }
bool mods_http_get(const char *u, const ModsHttpOpts *o, ModsHttpSink s, void *x, char *e, size_t n) {
    (void)u, (void)o, (void)s, (void)x;
    snprintf(e, n, "offline");
    return false;
}
bool mods_http_download(const char *url, const char *path, const ModsHttpOpts *o, char *err, size_t n) {
    (void)url;
    pthread_mutex_lock(&lk);
    if (++now > most) most = now;
    pthread_mutex_unlock(&lk);
    char part[1200];
    snprintf(part, sizeof part, "%s.part", path);
    struct stat sb;
    uint64_t done = stat(part, &sb) ? 0 : (uint64_t)sb.st_size;
    started_from = (int)done;
    if (!o->keep_partial || o->expect_size != SIZE || !o->md5) { fprintf(stderr, "the manager must pass size and md5\n"); exit(1); }
    bool ok = true;
    FILE *f = fopen(part, "ab");
    while (ok && done < SIZE) {
        if (broken && done >= 10) { snprintf(err, n, "the line is down"); ok = false; break; }
        if (gate || done < 10) fputc('x', f), fflush(f), done++;
        else usleep(1000);
        ok = o->progress(done, SIZE, o->user);
        if (!ok) snprintf(err, n, "download was cancelled");
    }
    fclose(f);
    if (ok) rename(part, path);
    pthread_mutex_lock(&lk);
    now--;
    pthread_mutex_unlock(&lk);
    return ok;
}

// ---- the catalogue, the unpacker, the installer
const ModsLinkleMod mods_linkle[MODS_LINKLE_N];
void mods_catalog_free(ModsCatalog *c) { (void)c; }
bool mods_catalog_fetch(ModsCatalog *c, const char *r, char *e, size_t n) { (void)c, (void)r; snprintf(e, n, "offline"); return false; }
bool mods_catalog_details(int id, const char *r, ModsDetails *d, char *e, size_t n) {
    (void)r;
    memset(d, 0, sizeof *d), d->id = id;
    d->files_n = 2, d->files[0].file_id = 71, d->files[1].file_id = 72;
    snprintf(d->files[0].md5, sizeof d->files[0].md5, "71717171717171717171717171717171");
    if (id == 666) { snprintf(e, n, "gone"); return false; }
    return true;
}
bool mods_catalog_resolve_parts(int id, int file, ModsParts *out, char *first, size_t fn, char *e, size_t n) {
    (void)e, (void)n;
    memset(out, 0, sizeof *out);
    out->n = 1, out->size = out->parts[0].size = SIZE;
    out->parts[0].file_id = file ? file : id * 10;
    snprintf(out->parts[0].url, sizeof out->parts[0].url, "https://x/%d", id);
    snprintf(out->parts[0].md5, sizeof out->parts[0].md5, "00000000000000000000000000000000");
    snprintf(first, fn, "a.zip");
    return true;
}
bool mods_unpack(const char *a, const char *d, const ZipSafeLimits *l, char *e, size_t n) {
    (void)d, (void)l, (void)e, (void)n;
    struct stat sb;
    return !stat(a, &sb) && sb.st_size == SIZE;
}
bool arch_join_files(const char *o, const char *const *p, int n, char *e, size_t en) { (void)o, (void)p, (void)n, (void)e, (void)en; return false; }
bool reshade_import_stage(const char *r, const char *s, int *c, char *e, size_t n) { (void)r, (void)s, (void)c, (void)e, (void)n; return true; }
bool mods_install_from_staging(const char *r, const char *s, const char *t, int id, int f, int rep, char *e, size_t n) {
    (void)r, (void)s, (void)t, (void)id, (void)f, (void)rep, (void)e, (void)n;
    installs++;
    return true;
}
bool mods_installed_load(const char *r, ModsInstalledList *o) { (void)r; memset(o, 0, sizeof *o); return true; }
void mods_installed_free(ModsInstalledList *l) { (void)l; }
void mods_note_kept_archive(char *e, size_t n, int s, int f) { (void)e, (void)n, (void)s, (void)f; }
void mods_install_sweep(const char *r) { (void)r; }
bool mods_install_set_enabled(const char *r, const char *m, bool en, char *e, size_t n) { (void)r, (void)m, (void)en, (void)e, (void)n; return true; }
bool mods_install_remove(const char *r, const char *m, bool d, char *e, size_t n) { (void)r, (void)m, (void)d, (void)e, (void)n; return true; }
bool mods_order_move(const char *r, const char *m, int d) { (void)r, (void)m, (void)d; return true; }
int mods_repair_installed(const char *r) { (void)r; return 0; }
void mods_verified_load(const char *r, bool net, ModsVerifiedList *o) {  // (mod 7: its file 71 with this md5)
    (void)r, (void)net;
    memset(o, 0, sizeof *o), o->n = 1;
    o->items[0] = (ModsVerified){.id = 7, .file_id = 71, .md5 = "71717171717171717171717171717171", .app = "0.9.1", .at = 100};
}
const ModsVerified *mods_verified_find(const ModsVerifiedList *l, int id, int f, const char *md5) {
    const ModsVerified *v = l->items;
    return l->n && v->id == id && (!f || f == v->file_id) && (!md5 || !*md5 || !strcmp(md5, v->md5)) ? v : NULL;
}
int mods_audit_mod(const char *r, const char *m, char *o, size_t n) { (void)r, (void)m, (void)o, (void)n; return 0; }
bool plat_remove_tree(const char *p) {
    char cmd[1300];
    snprintf(cmd, sizeof cmd, "rm -rf '%s'", p);
    return system(cmd) == 0;
}

static const ModsJobUi *job(int id) {
    mods_manager_snapshot(&snap);
    for (int i = 0; i < snap.jobs_n; i++)
        if (snap.jobs[i].id == id) return &snap.jobs[i];
    return NULL;
}
#define WAIT(c) do { int k = 0; while (!(c) && k++ < 5000) usleep(1000); CHECK(c); } while (0)
static bool exists(const char *root, const char *rel) {
    char p[1200];
    struct stat sb;
    snprintf(p, sizeof p, "%s/cache/downloads/mods/%s", root, rel);
    return !stat(p, &sb);
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    const char *root = argv[1];
    mods_manager_init(root);
    for (int id = 1; id <= 4; id++) mods_manager_install_file(id, 0, "mod");
    mods_manager_install_file(1, 0, "mod");  // twice is once
    WAIT(job(1)->downloading && job(2)->downloading && job(1)->done >= 10 && job(2)->done >= 10);
    CHECK(snap.jobs_n == 4 && job(3)->queued && job(4)->queued);

    // pause 1: its bytes stay, and 3 takes its turn
    mods_manager_pause_slot(job(1)->slot);
    WAIT(job(1)->paused);
    CHECK(!job(1)->finished && exists(root, "1-10/1-10.arc.part"));
    WAIT(job(3)->downloading && job(3)->done >= 10);
    // cancel 4 while it waits, and 3 while it runs: its bytes go
    mods_manager_cancel_slot(job(4)->slot);
    CHECK(job(4)->finished && job(4)->cancelled);
    mods_manager_cancel_slot(job(3)->slot);
    WAIT(job(3)->finished);
    CHECK(job(3)->cancelled && !exists(root, "3-30"));
    // resume 1: from where it stopped
    started_from = -1;
    mods_manager_resume_slot(job(1)->slot);
    WAIT(started_from >= 0);
    CHECK(started_from == 10);
    gate = true;
    WAIT(job(1)->finished && job(2)->finished);
    CHECK(job(1)->ok && job(2)->ok && installs == 2 && most <= MODS_RUN_AT_ONCE);
    CHECK(exists(root, "1-10/1-10.arc"));  // kept for a reinstall

    // a reinstall downloads nothing
    started_from = -1;
    mods_manager_dismiss(job(1)->slot);
    mods_manager_install_file(1, 0, "mod");
    WAIT(job(1) && job(1)->finished);
    CHECK(job(1)->ok && started_from == -1);

    // a lost line: a failure with its reason, the bytes stay, Retry continues
    gate = false, broken = true;
    mods_manager_install_file(5, 0, "mod");
    WAIT(job(5)->finished);
    CHECK(!job(5)->ok && !strcmp(job(5)->err, "the line is down") && exists(root, "5-50/5-50.arc.part"));
    broken = false, gate = true, started_from = -1;
    mods_manager_retry(job(5)->slot);
    WAIT(job(5) && job(5)->finished);
    CHECK(job(5)->ok && started_from == 10);

    // cancel a paused one: its bytes go
    gate = false;
    mods_manager_install_file(6, 0, "mod");
    WAIT(job(6)->done >= 10);
    mods_manager_pause_slot(job(6)->slot);
    WAIT(job(6)->paused);
    CHECK(exists(root, "6-60"));
    mods_manager_cancel_slot(job(6)->slot);
    CHECK(job(6)->finished && job(6)->cancelled && !exists(root, "6-60"));

    // mod pages: the last one asked for wins; a failed one says why
    static ModsDetails d;
    char err[256] = "";
    WAIT(mods_manager_page(7, false, &d, err, sizeof err) == MODS_PAGE_READY);
    CHECK(d.id == 7 && d.files[0].verified && !d.files[1].verified && !strcmp(d.files[0].verified_app, "0.9.1"));
    WAIT(mods_manager_page(666, false, &d, err, sizeof err) == MODS_PAGE_FAILED);
    CHECK(!strcmp(err, "gone"));
    printf("mods manager: ok\n");
    return 0;
}
