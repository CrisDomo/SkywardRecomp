// Browser state, the list worker and independent install jobs. Every public call is safe from the UI thread; only
// snapshot() copies state out. Installs run on their own threads, so the player may start the game while one runs.
#include "mods_manager.h"
#include "mods_audit.h"

#include "arch_safe.h"
#include "mods_catalog.h"
#include "mods_http.h"
#include "linkle_repair.h"
#include "mods_install.h"
#include "mods_verified.h"
#include "platform.h"
#include "../reshade_import.h"

#include <dirent.h>
#include <pthread.h>
#include <stdarg.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

#define P 1024

typedef struct {
    bool used, finished, ok, cancel, folder, cancelled;  // folder: the picked folder itself is the staging (no unzip)
    bool queued, running, downloading, pause, paused;    // running: a worker thread owns the job
    unsigned seq;
    int id, file_id;
    char title[160], url[512], local[1100], raw_path[256];  // raw_path: url is a plain file, not an archive
    uint64_t done, total, raw_size;
    uint64_t rate, rate_mark;  // bytes a second (smoothed), and done at the last measurement
    double rate_at;            // when that was, 0: not measured yet
    char status[128], err[256], stage[128];  // stage: the step a failed install stopped on
} Job;

// Pictures the page asked for: fetched newest first by a few threads, kept in cache/mods/img.
enum { IMG_QUEUE = 48, IMG_THREADS = 4, IMG_FAILED = 32 };

typedef struct {
    char root[P];
    bool ready;
    pthread_mutex_t lock;
    ModsSnapshot s;       // refresh state and the copied lists
    Job jobs[MODS_UI_MAX_JOBS];
    unsigned seq;
    char img[IMG_QUEUE][256];      // waiting
    int img_n, img_threads;
    char img_busy[IMG_THREADS][256];
    char img_failed[IMG_FAILED][256];  // not asked for again until the list is refreshed
    int img_failed_n;
    ModsVerifiedList verified;
    ModsDetails page;     // the last mod page asked for
    int page_id, page_state;       // MODS_PAGE_*
    bool page_busy;
    char page_err[256];
} Manager;

static Manager g = {.ready = false, .lock = PTHREAD_MUTEX_INITIALIZER};

static bool start_thread(void *(*fn)(void *), void *arg) {
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_t t;
    bool ok = pthread_create(&t, &attr, fn, arg) == 0;
    pthread_attr_destroy(&attr);
    return ok;
}

static double now_s(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec / 1e9;
}

static void status(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    pthread_mutex_lock(&g.lock);
    vsnprintf(g.s.status, sizeof g.s.status, fmt, ap);
    pthread_mutex_unlock(&g.lock);
    va_end(ap);
}
static void errorf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    pthread_mutex_lock(&g.lock);
    vsnprintf(g.s.error, sizeof g.s.error, fmt, ap);
    g.s.status[0] = 0;
    pthread_mutex_unlock(&g.lock);
    va_end(ap);
}

static void load_installed_locked(void) {
    ModsInstalledList list = {0};
    mods_installed_load(g.root, &list);
    g.s.installed_n = 0;
    for (int i = 0; i < list.n && g.s.installed_n < MODS_UI_MAX_INSTALLED; i++) {
        ModsUiItem *u = &g.s.installed[g.s.installed_n++];
        memset(u, 0, sizeof *u);
        snprintf(u->name, sizeof u->name, "%s", list.items[i].name);
        snprintf(u->title, sizeof u->title, "%s", list.items[i].title);
        u->id = list.items[i].source_id;
        u->file_id = list.items[i].file_id;
        u->type = list.items[i].type;
        u->files_n = list.items[i].files_n;
        u->bytes = list.items[i].bytes;
        u->enabled = list.items[i].enabled;
        u->health = list.items[i].health;
        if (list.items[i].type == MODS_TYPE_ROMFS)
            u->audit = mods_audit_mod(g.root, u->name, u->audit_note, sizeof u->audit_note);
        else
            u->audit = MODS_AUDIT_OK;  // texture packs are indexed by basename, not romfs archive paths
        u->verified = mods_verified_find(&g.verified, u->id, u->file_id, NULL) != NULL;
        u->code = list.items[i].code;
        u->installed = true;
    }
    mods_installed_free(&list);
    for (int i = 0; i < g.s.browse_n; i++)
        for (int k = 0; k < g.s.installed_n; k++)
            if (g.s.browse[i].id && g.s.browse[i].id == g.s.installed[k].id)
                g.s.browse[i].installed = true;
}

void mods_manager_init(const char *data_root) {
    if (g.ready || !data_root) return;
    snprintf(g.root, sizeof g.root, "%s", data_root);
    g.ready = true;
    mods_install_sweep(g.root);  // what a cut-short install left behind never shows in Installed
    mods_repair_installed(g.root);  // before the audit reads them (at a game start fs.c has done it already)
    mods_verified_load(g.root, false, &g.verified);  // (before any other thread knows this struct)
    pthread_mutex_lock(&g.lock);
    load_installed_locked();
    pthread_mutex_unlock(&g.lock);
}

// ------------------------------------------------------------------ install jobs (async)
static void job_status(Job *j, const char *s) {
    pthread_mutex_lock(&g.lock);
    snprintf(j->status, sizeof j->status, "%s", s);
    pthread_mutex_unlock(&g.lock);
}

static bool job_progress(uint64_t done, uint64_t total, void *user) {
    Job *j = (Job *)user;
    pthread_mutex_lock(&g.lock);
    j->done = done, j->total = total;
    double now = now_s();
    if (!j->rate_at || done < j->rate_mark) {
        // (a continued download starts with what is on disk: not a speed)
        if (done) j->rate_at = now, j->rate_mark = done;
    } else if (now - j->rate_at >= 0.5) {
        double r = (double)(done - j->rate_mark) / (now - j->rate_at);
        j->rate = (uint64_t)(j->rate ? 0.7 * (double)j->rate + 0.3 * r : r);
        j->rate_at = now, j->rate_mark = done;
    }
    bool keep = !j->cancel && !j->pause;
    pthread_mutex_unlock(&g.lock);
    return keep;
}

typedef struct {
    Job *j;
    uint64_t base, total;  // this part's bytes already counted + the whole set's size
} PartProg;

static bool part_progress(uint64_t done, uint64_t total, void *user) {
    PartProg *p = (PartProg *)user;
    // Direct-URL installs carry no file sizes: the size the server reports is the whole size.
    return job_progress(p->total ? p->base + done : done, p->total ? p->total : total, p->j);
}

// The pack's textures first, then any ReShade presets and shaders the same drop carries (a bundle with none is fine).
static bool install_staged(const char *root, const char *staging, const char *title, int id, int file_id, int replace,
                           char *err, size_t err_size) {
    // The textures are installed by then, so a bundle ReShade refuses (too big) is a note on a finished install, not a
    // failed job: err carries the reason and the caller shows it on the "Installed" line.
    if (!mods_install_from_staging(root, staging, title, id, file_id, replace, err, err_size)) return false;
    reshade_import_stage(root, staging, NULL, err, err_size);
    return true;
}

// Pulls one download into dst. A transfer that stops short of the size the host promised is named as a lost
// connection, so a half file is never unpacked.
static bool fetch_part(const char *url, const char *dst, uint64_t expect, const char *md5, PartProg *pg, char *err, size_t n) {
    ModsHttpOpts o;
    mods_http_defaults(&o);
    o.progress = part_progress, o.user = pg;
    o.max_bytes = 4ull << 30;  // the unpacker applies its own expansion caps too
    o.expect_size = expect, o.md5 = md5, o.keep_partial = true;
    if (!mods_http_download(url, dst, &o, err, n)) return false;
    struct stat sb;
    if (expect && (stat(dst, &sb) || (uint64_t)sb.st_size != expect)) {
        remove(dst);
        snprintf(err, n, "the download stopped early (connection lost?): try again");
        return false;
    }
    return true;
}

static bool unpack_into(Job *j, const char *archive, const char *dst, char *err, size_t n) {
    job_status(j, "Extracting...");
    if (mods_unpack(archive, dst, NULL, err, n)) return true;
    if (!err[0]) snprintf(err, n, "the archive is corrupt or incomplete");
    return false;
}

// Every install writes into one staging folder, mods/.staging/<id>-<slot> (local files: local-<slot>). It is removed on every
// exit path, so a cancelled or failed install leaves nothing half-built for Installed to list.
// A catalog download's part file: "<id>-<file>.arc" for a single archive (its format is sniffed, not named), else the
// server's own name for the part, folder-free. The saved copy under cache/downloads uses the same names.
static void catalog_part_name(int id, const ModsParts *parts, int i, char *out, size_t n) {
    if (parts->n == 1) {
        snprintf(out, n, "%d-%d.arc", id, parts->parts[0].file_id);
        return;
    }
    const char *bs = parts->parts[i].name;
    for (const char *c = bs; *c; c++)
        if (*c == '/' || *c == '\\') bs = c + 1;
    snprintf(out, n, "%s", bs);
}

static bool job_cancelled(Job *j) {
    pthread_mutex_lock(&g.lock);
    bool c = j->cancel;
    pthread_mutex_unlock(&g.lock);
    return c;
}

static void job_downloading(Job *j, bool on) {
    pthread_mutex_lock(&g.lock);
    j->downloading = on;
    j->rate = 0, j->rate_at = 0;
    pthread_mutex_unlock(&g.lock);
}

// The folder a catalog download is kept in: cache/downloads/mods/<id>-<file>, made with its parents.
static void download_dir(int id, int file_id, char *out, size_t n) {
    snprintf(out, n, "%s/cache", g.root), mkdir(out, 0755);
    snprintf(out, n, "%s/cache/downloads", g.root), mkdir(out, 0755);
    snprintf(out, n, "%s/cache/downloads/mods", g.root), mkdir(out, 0755);
    snprintf(out, n, "%s/cache/downloads/mods/%d-%d", g.root, id, file_id), mkdir(out, 0755);
}

static void pump_locked(void);

static void *install_worker(void *arg) {
    Job *j = (Job *)arg;
    char title[160], url[512], local[1100], raw_path[256], err[256] = {0};
    int id, file_id, slot;
    bool folder;
    uint64_t raw_size;
    pthread_mutex_lock(&g.lock);
    snprintf(title, sizeof title, "%s", j->title);
    snprintf(url, sizeof url, "%s", j->url);
    snprintf(local, sizeof local, "%s", j->local);
    snprintf(raw_path, sizeof raw_path, "%s", j->raw_path);
    id = j->id, file_id = j->file_id, folder = j->folder, raw_size = j->raw_size;
    slot = (int)(j - g.jobs);
    pthread_mutex_unlock(&g.lock);

    char mods_dir[P], staging_root[P], stage[P], extract[P], zip[P] = {0}, parts_dir[P];
    snprintf(mods_dir, sizeof mods_dir, "%s/mods", g.root);
    snprintf(staging_root, sizeof staging_root, "%s/.staging", mods_dir);
    if (id) snprintf(stage, sizeof stage, "%s/%d-%d", staging_root, id, slot);
    else snprintf(stage, sizeof stage, "%s/local-%d", staging_root, slot);
    snprintf(extract, sizeof extract, "%s/extract", stage);
    snprintf(parts_dir, sizeof parts_dir, "%s/parts", stage);
    mkdir(mods_dir, 0755);
    mkdir(staging_root, 0755);
    plat_remove_tree(stage);
    mkdir(stage, 0755);
    bool ok = true, in_download = false;  // in_download: it stopped while bytes were coming in

    if (folder) {  // the picked folder is read-only staging: no unpack, no cleanup of the player's folder
        job_status(j, "Installing...");
        ok = install_staged(g.root, local, title, 0, 0, 1, err, sizeof err);
    } else if (*local) {  // a file the player picked
        ok = unpack_into(j, local, extract, err, sizeof err);
        if (ok) {
            job_status(j, "Installing...");
            ok = install_staged(g.root, extract, title, 0, 0, 1, err, sizeof err);
        }
    } else if (*raw_path) {  // a file hosted outside GameBanana (the voice bank): saved as-is, then installed
        char dst[P], cdir[P], kept[P];
        mkdir(parts_dir, 0755);
        snprintf(dst, sizeof dst, "%s/%s", parts_dir, raw_path);
        for (char *c = dst + strlen(parts_dir) + 1; *c; c++)  // its folders
            if (*c == '/') *c = 0, mkdir(dst, 0755), *c = '/';
        download_dir(id, file_id, cdir, sizeof cdir);  // (a 2 GB file: a pause or a lost line must not start it over)
        snprintf(kept, sizeof kept, "%s/file.bin", cdir);
        struct stat sb;
        if (stat(kept, &sb) || (uint64_t)sb.st_size != raw_size) {
            job_status(j, "Downloading...");
            job_downloading(j, true);
            ModsHttpOpts o;
            mods_http_defaults(&o);
            o.progress = job_progress, o.user = j;
            o.max_bytes = o.expect_size = raw_size, o.keep_partial = true;
            ok = mods_http_download(url, kept, &o, err, sizeof err);
            job_downloading(j, false);
            in_download = !ok;
            if (ok && (stat(kept, &sb) || (uint64_t)sb.st_size != raw_size)) {  // a page in place of the file
                snprintf(err, sizeof err, "the download wasn't the mod's file (the host may have changed it)");
                remove(kept);
                ok = false;
            }
        }
        if (ok) {
            job_status(j, "Installing...");
            ok = rename(kept, dst) == 0;
            if (!ok) snprintf(err, sizeof err, "the mod's file couldn't be moved into place");
            else if (!(ok = install_staged(g.root, parts_dir, title, id, file_id, 1, err, sizeof err))) rename(dst, kept);
        }
        if (ok || (in_download && job_cancelled(j))) plat_remove_tree(cdir);
    } else {
        ModsParts parts = {0};
        char first[256] = {0};
        if (url[0]) {  // a direct download: a set of one under a generated name
            parts.n = 1;
            parts.parts[0].file_id = file_id;
            snprintf(parts.parts[0].name, sizeof parts.parts[0].name, "%d-%d.arc", id, file_id);
            snprintf(parts.parts[0].url, sizeof parts.parts[0].url, "%s", url);
        } else {  // the list carries no file: look up the set once, now
            job_status(j, "Looking up...");
            ok = mods_catalog_resolve_parts(id, file_id, &parts, first, sizeof first, err, sizeof err);
            if (ok) {  // (a Resume or Retry then continues this same file)
                pthread_mutex_lock(&g.lock);
                j->file_id = parts.parts[0].file_id;
                pthread_mutex_unlock(&g.lock);
            }
        }
        // The archive is downloaded into cache/downloads/mods/<id>-<file> and stays there, so an install after a removal
        // needs no second download, and one that was stopped continues. A part that is there at its full size is done.
        char cdir[P] = "";
        const char *part_paths[MODS_MAX_PARTS] = {0};
        char parts_buf[MODS_MAX_PARTS][P];
        uint64_t base = 0;
        if (ok) download_dir(id, parts.parts[0].file_id, cdir, sizeof cdir);
        for (int i = 0; ok && i < parts.n; i++) {
            const ModsPart *part = &parts.parts[i];
            char name[256];
            catalog_part_name(id, &parts, i, name, sizeof name);  // (the server's name, folder-free)
            snprintf(parts_buf[i], P, "%s/%s", cdir, name);
            part_paths[i] = parts_buf[i];
            struct stat sb;
            bool have = !stat(parts_buf[i], &sb) && sb.st_size > 0 && (!part->size || (uint64_t)sb.st_size == part->size);
            if (!have) {
                char st[96];
                if (parts.n > 1) snprintf(st, sizeof st, "Downloading part %d of %d...", i + 1, parts.n);
                else snprintf(st, sizeof st, "Downloading...");
                job_status(j, st);
                job_downloading(j, true);
                PartProg pg = {j, base, parts.size};
                ok = fetch_part(part->url, parts_buf[i], part->size, part->md5, &pg, err, sizeof err);
                job_downloading(j, false);
                in_download = !ok;
            }
            base += part->size;
        }
        if (in_download && job_cancelled(j)) plat_remove_tree(cdir);
        if (ok && parts.n > 1) {
            // A multi-part rar is one archive split across files; libarchive does not follow the volumes, so join
            // them in part order and unpack the result (SKY-62).
            job_status(j, "Joining parts...");
            snprintf(zip, sizeof zip, "%s/%d-%d.rar", stage, id, parts.parts[0].file_id);
            ok = arch_join_files(zip, part_paths, parts.n, err, sizeof err);
        } else if (ok) {
            snprintf(zip, sizeof zip, "%s", part_paths[0]);
        }
        if (ok) ok = unpack_into(j, zip, extract, err, sizeof err);
        if (!ok && !in_download && *cdir) {
            // a download that won't unpack is not kept: the next try fetches it. One that only another program can
            // unpack is: the player needs it for that.
            if (strstr(err, ARCH_NEEDS_UNPACKER)) mods_note_kept_archive(err, sizeof err, id, parts.parts[0].file_id);
            else plat_remove_tree(cdir);
        }
        if (ok) {
            job_status(j, "Installing...");
            ok = install_staged(g.root, extract, title, id, parts.parts[0].file_id, 1, err, sizeof err);
            if (!ok) mods_note_kept_archive(err, sizeof err, id, parts.parts[0].file_id);
        }
    }

    plat_remove_tree(stage);  // success or not: the staging folder goes
    pthread_mutex_lock(&g.lock);
    bool cancelled = j->cancel, installed = false;
    j->running = j->downloading = false;
    if (!ok && in_download && j->pause && !cancelled) {  // paused: the job waits, with its bytes on disk
        j->paused = true, j->rate = 0;
        snprintf(j->status, sizeof j->status, "Paused");
        pump_locked();
        pthread_mutex_unlock(&g.lock);
        return NULL;
    }
    j->pause = false;
    j->ok = ok, j->finished = true, j->cancelled = !ok && cancelled;
    if (!ok) {
        snprintf(j->stage, sizeof j->stage, "%s", j->status);  // the step it stopped on, for Details
        snprintf(j->err, sizeof j->err, "%s", cancelled ? "cancelled" : (err[0] ? err : "the install failed"));
        snprintf(j->status, sizeof j->status, "%s", cancelled ? "Cancelled" : "Failed");
    } else {
        installed = true;
        if (err[0]) snprintf(j->status, sizeof j->status, "Installed, presets skipped: %s", err);
        else snprintf(j->status, sizeof j->status, "Installed");
    }
    load_installed_locked();
    if (installed) {  // (a texture pack is used at once; anything else waits for the game's next start)
        bool live = false;
        for (int i = 0; i < g.s.installed_n; i++) {
            const ModsUiItem *m = &g.s.installed[i];
            if (m->type == MODS_TYPE_TEXTURES && (id ? m->id == id : !strcmp(m->title, title))) live = true;
        }
        if (!live) g.s.restart_pending = true;
    }
    pump_locked();
    pthread_mutex_unlock(&g.lock);
    return NULL;
}

// Starts waiting jobs while fewer than MODS_RUN_AT_ONCE run, the longest waiting first (lock held).
static void pump_locked(void) {
    for (;;) {
        int running = 0;
        Job *next = NULL;
        for (int i = 0; i < MODS_UI_MAX_JOBS; i++) {
            Job *j = &g.jobs[i];
            if (!j->used || j->finished) continue;
            if (j->running) running++;
            else if (j->queued && (!next || j->seq < next->seq)) next = j;
        }
        if (!next || running >= MODS_RUN_AT_ONCE) return;
        next->queued = false, next->running = true;
        if (!start_thread(install_worker, next)) {
            next->running = false, next->finished = true, next->ok = false;
            snprintf(next->err, sizeof next->err, "the install couldn't start");
            snprintf(next->status, sizeof next->status, "Failed");
        }
    }
}

static void start_install(const char *title, int id, int file_id, const char *url, const char *local, bool folder,
                          const char *raw_path, uint64_t raw_size) {
    if (!g.ready) return;
    pthread_mutex_lock(&g.lock);
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++)  // one install per file at a time
        if (g.jobs[i].used && !g.jobs[i].finished && id && g.jobs[i].id == id &&
            (g.jobs[i].file_id == file_id || !g.jobs[i].file_id || !file_id)) {
            pthread_mutex_unlock(&g.lock);
            return;
        }
    Job *j = NULL;
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++)
        if (!g.jobs[i].used) { j = &g.jobs[i]; break; }
    for (int i = 0; !j && i < MODS_UI_MAX_JOBS; i++)  // full: an entry that only says "Installed" gives way
        if (g.jobs[i].finished && g.jobs[i].ok) j = &g.jobs[i];
    if (!j) {
        snprintf(g.s.error, sizeof g.s.error, "too many installs at once; wait for one to finish");
        pthread_mutex_unlock(&g.lock);
        return;
    }
    memset(j, 0, sizeof *j);
    j->used = true, j->ok = true, j->id = id, j->file_id = file_id, j->folder = folder;
    snprintf(j->title, sizeof j->title, "%s", title);
    if (url) snprintf(j->url, sizeof j->url, "%s", url);
    if (local) snprintf(j->local, sizeof j->local, "%s", local);
    if (raw_path) snprintf(j->raw_path, sizeof j->raw_path, "%s", raw_path);
    j->raw_size = raw_size;
    snprintf(j->status, sizeof j->status, "Queued");
    j->seq = ++g.seq, j->queued = true;
    pump_locked();
    pthread_mutex_unlock(&g.lock);
}

// ------------------------------------------------------------------ pictures
// cache/mods/img/<hash of the address>.<its extension>: the decoder goes by the name.
static void image_file(const char *url, char *out, size_t n) {
    uint64_t h = 1469598103934665603ull;
    for (const char *c = url; *c; c++) h = (h ^ (unsigned char)*c) * 1099511628211ull;
    const char *dot = strrchr(url, '.');
    static const char *const known[] = {".jpg", ".jpeg", ".png", ".webp", ".gif"};
    const char *ext = ".jpg";
    for (size_t i = 0; dot && i < sizeof known / sizeof *known; i++)
        if (!strcasecmp(dot, known[i])) ext = known[i];
    snprintf(out, n, "%s/cache/mods/img/%016llx%s", g.root, (unsigned long long)h, ext);
}

static void *image_worker(void *arg) {
    int me = (int)(intptr_t)arg;
    char dir[P];
    snprintf(dir, sizeof dir, "%s/cache", g.root), mkdir(dir, 0755);
    snprintf(dir, sizeof dir, "%s/cache/mods", g.root), mkdir(dir, 0755);
    snprintf(dir, sizeof dir, "%s/cache/mods/img", g.root), mkdir(dir, 0755);
    pthread_mutex_lock(&g.lock);
    while (g.img_n) {
        char url[256], path[P], err[256];
        snprintf(url, sizeof url, "%s", g.img[--g.img_n]);  // the newest wish first: it is on screen now
        snprintf(g.img_busy[me], sizeof g.img_busy[me], "%s", url);
        pthread_mutex_unlock(&g.lock);
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = 12u << 20;
        opts.timeout_ms = 10000;
        image_file(url, path, sizeof path);
        bool ok = mods_http_download(url, path, &opts, err, sizeof err);
        pthread_mutex_lock(&g.lock);
        g.img_busy[me][0] = 0;
        if (!ok) snprintf(g.img_failed[g.img_failed_n++ % IMG_FAILED], sizeof g.img_failed[0], "%s", url);
    }
    g.img_threads &= ~(1 << me);
    pthread_mutex_unlock(&g.lock);
    return NULL;
}

int mods_image(const char *url, char *path, size_t n) {
    if (!g.ready || !url || !*url) return MODS_IMAGE_NONE;
    image_file(url, path, n);
    struct stat sb;
    if (!stat(path, &sb) && sb.st_size > 0) return MODS_IMAGE_READY;
    int state = MODS_IMAGE_LOADING;
    pthread_mutex_lock(&g.lock);
    for (int i = 0; i < IMG_FAILED; i++)
        if (!strcmp(g.img_failed[i], url)) state = MODS_IMAGE_NONE;
    bool have = state == MODS_IMAGE_NONE;
    for (int i = 0; i < IMG_THREADS; i++) have = have || !strcmp(g.img_busy[i], url);
    for (int i = 0; i < g.img_n; i++) have = have || !strcmp(g.img[i], url);
    if (!have) {
        if (g.img_n == IMG_QUEUE) memmove(g.img[0], g.img[1], sizeof g.img[0] * (size_t)(--g.img_n));  // the oldest wish goes
        snprintf(g.img[g.img_n++], sizeof g.img[0], "%s", url);
        for (int i = 0; i < IMG_THREADS; i++)
            if (!(g.img_threads & (1 << i))) {
                g.img_threads |= 1 << i;
                if (!start_thread(image_worker, (void *)(intptr_t)i)) g.img_threads &= ~(1 << i);
                break;
            }
    }
    pthread_mutex_unlock(&g.lock);
    return state;
}

// ------------------------------------------------------------------ one mod's page
static void *page_worker(void *arg) {
    (void)arg;
    ModsDetails *d = (ModsDetails *)malloc(sizeof *d);
    pthread_mutex_lock(&g.lock);
    while (g.page_state == MODS_PAGE_LOADING) {
        int id = g.page_id;
        char err[256] = "the mod's page couldn't be read";
        pthread_mutex_unlock(&g.lock);
        bool ok = d && mods_catalog_details(id, g.root, d, err, sizeof err);
        pthread_mutex_lock(&g.lock);
        if (id != g.page_id) continue;  // the player went on to another mod
        if (ok) g.page = *d;
        else snprintf(g.page_err, sizeof g.page_err, "%s", err);
        g.page_state = ok ? MODS_PAGE_READY : MODS_PAGE_FAILED;
    }
    g.page_busy = false;
    pthread_mutex_unlock(&g.lock);
    free(d);
    return NULL;
}

int mods_manager_page(int id, bool retry, ModsDetails *out, char *err, size_t err_size) {
    if (!g.ready || id <= 0) return MODS_PAGE_FAILED;
    pthread_mutex_lock(&g.lock);
    if (id != g.page_id || (retry && g.page_state == MODS_PAGE_FAILED)) {
        g.page_id = id, g.page_state = MODS_PAGE_LOADING;
        if (!g.page_busy) {
            g.page_busy = start_thread(page_worker, NULL);
            if (!g.page_busy) g.page_state = MODS_PAGE_FAILED;
        }
    }
    int state = g.page_state;
    if (state == MODS_PAGE_READY) {
        *out = g.page;
        for (int i = 0; i < out->files_n; i++) {
            ModsFileInfo *f = &out->files[i];
            const ModsVerified *v = mods_verified_find(&g.verified, id, f->file_id, f->md5);
            f->verified = v != NULL;
            if (!v) continue;
            snprintf(f->verified_app, sizeof f->verified_app, "%s", v->app);
            snprintf(f->verified_note, sizeof f->verified_note, "%s", v->note);
            f->verified_at = v->at;
        }
    }
    if (state == MODS_PAGE_FAILED) snprintf(err, err_size, "%s", g.page_err);
    pthread_mutex_unlock(&g.lock);
    return state;
}

// ------------------------------------------------------------------ list worker
static void *worker(void *arg) {
    (void)arg;
    ModsCatalog cat = {0};
    char err[256] = {0};
    char cache[P], cdir[P];
    snprintf(cache, sizeof cache, "%s/cache", g.root);
    snprintf(cdir, sizeof cdir, "%s/cache/mods/thumbs", g.root);  // (0.9.1 and older kept its pictures there)
    plat_remove_tree(cdir);
    snprintf(cdir, sizeof cdir, "%s/cache/mods", g.root);
    mkdir(cache, 0755);
    mkdir(cdir, 0755);
    status("Loading mods...");
    ModsVerifiedList *verified = (ModsVerifiedList *)malloc(sizeof *verified);
    if (verified) {
        mods_verified_load(g.root, true, verified);
        pthread_mutex_lock(&g.lock);
        g.verified = *verified;
        pthread_mutex_unlock(&g.lock);
        free(verified);
    }
    if (mods_catalog_fetch(&cat, g.root, err, sizeof err)) {
        pthread_mutex_lock(&g.lock);
        g.s.browse_n = 0;
        for (int i = 0; i < cat.n && g.s.browse_n < MODS_UI_MAX_BROWSE; i++) {
            ModsUiItem *u = &g.s.browse[g.s.browse_n++];
            memset(u, 0, sizeof *u);
            u->id = cat.items[i].id;
            u->likes = cat.items[i].likes, u->views = cat.items[i].views;
            u->added = cat.items[i].added, u->modified = cat.items[i].modified;
            // (the list names no files: a mod its author changed since is only badged on its page, file by file)
            const ModsVerified *v = mods_verified_find(&g.verified, u->id, 0, NULL);
            u->verified = v && u->modified <= v->at;
            snprintf(u->title, sizeof u->title, "%s", cat.items[i].name);
            snprintf(u->category, sizeof u->category, "%s", cat.items[i].category);
            snprintf(u->author, sizeof u->author, "%s", cat.items[i].author);
            snprintf(u->image, sizeof u->image, "%s", cat.items[i].image);
            snprintf(u->name, sizeof u->name, "%d-%s", u->id, cat.items[i].name);
        }
        load_installed_locked();
        snprintf(g.s.status, sizeof g.s.status, "%d mods found", g.s.browse_n);
        g.s.error[0] = 0;
        pthread_mutex_unlock(&g.lock);
    } else {
        errorf("%s", err);
    }
    mods_catalog_free(&cat);
    pthread_mutex_lock(&g.lock);
    g.s.busy = false;
    pthread_mutex_unlock(&g.lock);
    return NULL;
}

// ------------------------------------------------------------------ public calls
void mods_manager_refresh(void) {
    if (!g.ready) return;
    pthread_mutex_lock(&g.lock);
    if (g.s.busy) {
        pthread_mutex_unlock(&g.lock);
        return;
    }
    g.s.busy = true, g.s.error[0] = 0;
    memset(g.img_failed, 0, sizeof g.img_failed);
    pthread_mutex_unlock(&g.lock);
    if (!start_thread(worker, NULL)) {
        pthread_mutex_lock(&g.lock);
        g.s.busy = false;
        snprintf(g.s.error, sizeof g.s.error, "the mod list couldn't load");
        pthread_mutex_unlock(&g.lock);
    }
}

void mods_manager_install_file(int id, int file_id, const char *title) {
    for (int k = 0; k < MODS_LINKLE_N; k++)  // (the voice's real file is not on GameBanana)
        if (mods_linkle[k].id == id && mods_linkle[k].raw_url) {
            mods_manager_install_linkle(k, 0);
            return;
        }
    if (id > 0) start_install(title, id, file_id, NULL, NULL, false, NULL, 0);
}

void mods_manager_install_local(const char *path) {
    if (!g.ready || !path || !*path) return;
    const char *base = path;
    for (const char *c = path; *c; c++)
        if (*c == '/' || *c == '\\') base = c + 1;
    char title[160];
    snprintf(title, sizeof title, "%s", base);
    char *dot = strrchr(title, '.');
    if (dot && dot != title) *dot = 0;  // "MyMod.zip" -> "MyMod"
    start_install(title, 0, 0, NULL, path, false, NULL, 0);
}

void mods_manager_install_local_folder(const char *dir) {
    if (!g.ready || !dir || !*dir) return;
    size_t n = strlen(dir);
    while (n > 1 && (dir[n - 1] == '/' || dir[n - 1] == '\\')) n--;
    size_t start = 0;
    for (size_t i = 0; i + 1 < n; i++)
        if (dir[i] == '/' || dir[i] == '\\') start = i + 1;
    char title[160];
    size_t len = n - start;
    if (len >= sizeof title) len = sizeof title - 1;
    memcpy(title, dir + start, len), title[len] = 0;
    if (!title[0]) snprintf(title, sizeof title, "Texture pack");
    start_install(title, 0, 0, NULL, dir, true, NULL, 0);
}

void mods_manager_install_linkle(int mod, int file) {
    if (!g.ready || mod < 0 || mod >= MODS_LINKLE_N) return;
    const ModsLinkleMod *m = &mods_linkle[mod];
    if (file < 0 || file >= m->files_n) file = 0;
    char title[160], url[512];
    if (m->files[file].label) snprintf(title, sizeof title, "%s - %s", m->title, m->files[file].label);
    else snprintf(title, sizeof title, "%s", m->title);
    if (m->raw_url) snprintf(url, sizeof url, "%s", m->raw_url);
    else url[0] = 0;  // no url: the worker looks the file set up, pinned to our file id
    start_install(title, m->id, m->files[file].file_id, url, NULL, false, m->raw_path, m->raw_size);
}

// Lock held. A running job stops at its next chunk; one without a thread ends here, and its kept bytes go.
static void cancel_locked(Job *j) {
    if (!j->used || j->finished) return;
    j->cancel = true;
    if (j->running) return;
    if (j->paused && j->id > 0 && j->file_id > 0) {
        char dir[P];
        download_dir(j->id, j->file_id, dir, sizeof dir);
        plat_remove_tree(dir);
    }
    snprintf(j->stage, sizeof j->stage, "%s", j->status);
    snprintf(j->status, sizeof j->status, "Cancelled");
    snprintf(j->err, sizeof j->err, "cancelled");
    j->queued = j->paused = j->pause = false;
    j->finished = j->cancelled = true, j->ok = false;
}

void mods_manager_cancel(void) {
    pthread_mutex_lock(&g.lock);
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++) cancel_locked(&g.jobs[i]);
    pthread_mutex_unlock(&g.lock);
}

void mods_manager_pause_slot(int slot) {
    if (slot < 0 || slot >= MODS_UI_MAX_JOBS) return;
    pthread_mutex_lock(&g.lock);
    Job *j = &g.jobs[slot];
    if (j->used && !j->finished) {
        if (j->running) j->pause = true;  // (its worker stops at the next chunk; a finished download just goes on)
        else if (j->queued) j->queued = false, j->paused = true, snprintf(j->status, sizeof j->status, "Paused");
    }
    pthread_mutex_unlock(&g.lock);
}

void mods_manager_resume_slot(int slot) {
    if (slot < 0 || slot >= MODS_UI_MAX_JOBS) return;
    pthread_mutex_lock(&g.lock);
    Job *j = &g.jobs[slot];
    if (j->used && !j->finished) {
        j->pause = false;
        if (j->paused) {
            j->paused = false, j->queued = true;
            snprintf(j->status, sizeof j->status, "Queued");
            pump_locked();
        }
    }
    pthread_mutex_unlock(&g.lock);
}

bool mods_manager_active(int mod_id) {
    bool active = false;
    pthread_mutex_lock(&g.lock);
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++)
        if (g.jobs[i].used && !g.jobs[i].finished && mod_id && g.jobs[i].id == mod_id) active = true;
    pthread_mutex_unlock(&g.lock);
    return active;
}

void mods_manager_dismiss(int slot) {
    if (slot < 0 || slot >= MODS_UI_MAX_JOBS) return;
    pthread_mutex_lock(&g.lock);
    if (g.jobs[slot].used && g.jobs[slot].finished) g.jobs[slot].used = false;
    pthread_mutex_unlock(&g.lock);
}

bool mods_manager_note_pending(void) {
    bool pending = false;
    pthread_mutex_lock(&g.lock);
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++)
        if (g.jobs[i].used && g.jobs[i].finished && g.jobs[i].ok) pending = true;
    pthread_mutex_unlock(&g.lock);
    return pending;
}

// The failed-switch banner (lock held): the mod's name, the cause, and the Details line.
static void op_failed(const char *name, int action, const char *err) {
    ModsOpError *op = &g.s.op;
    op->set = true, op->action = action;
    snprintf(op->name, sizeof op->name, "%s", name);
    op->title[0] = 0;
    for (int i = 0; i < g.s.installed_n; i++)
        if (!strcmp(g.s.installed[i].name, name)) snprintf(op->title, sizeof op->title, "%s", g.s.installed[i].title);
    if (!op->title[0]) snprintf(op->title, sizeof op->title, "%s", name);
    snprintf(op->cause, sizeof op->cause, "%s", err[0] ? err : "the change didn't go through");
    const char *what = action == MODS_OP_ON ? "switch on" : action == MODS_OP_OFF ? "switch off" : action == MODS_OP_REMOVE ? "remove" : "reorder";
    snprintf(op->detail, sizeof op->detail, "%s %s: %s", what, name, op->cause);
}

// Lock held: a change to this installed mod waits for the game's next start (a texture pack's does not).
static bool needs_restart(const char *name) {
    for (int i = 0; i < g.s.installed_n; i++)
        if (!strcmp(g.s.installed[i].name, name)) return g.s.installed[i].type != MODS_TYPE_TEXTURES;
    return true;
}

void mods_manager_toggle(const char *name, bool enabled) {
    if (!g.ready) return;
    char err[256] = {0};
    bool ok = mods_install_set_enabled(g.root, name, enabled, err, sizeof err);
    pthread_mutex_lock(&g.lock);
    if (ok) g.s.restart_pending |= needs_restart(name), g.s.op.set = false;
    else op_failed(name, enabled ? MODS_OP_ON : MODS_OP_OFF, err);
    load_installed_locked();
    pthread_mutex_unlock(&g.lock);
}

// The saved downloads (cache/downloads): their size, and clearing them. Clearing waits while an install is running,
// since that install may be moving its archive into the cache.
static uint64_t tree_bytes(const char *dir, int depth) {
    DIR *d = depth > 8 ? NULL : opendir(dir);
    if (!d) return 0;
    uint64_t total = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char p[1100];
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        struct stat sb;
        if (stat(p, &sb)) continue;
        total += S_ISDIR(sb.st_mode) ? tree_bytes(p, depth + 1) : (uint64_t)sb.st_size;
    }
    closedir(d);
    return total;
}

uint64_t mods_download_cache_bytes(const char *root) {
    char dir[1100];
    snprintf(dir, sizeof dir, "%s/cache/downloads", root ? root : ".");
    return tree_bytes(dir, 0);
}

bool mods_download_cache_clear(const char *root) {
    pthread_mutex_lock(&g.lock);
    bool busy = false;
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++)
        if (g.jobs[i].used && !g.jobs[i].finished) busy = true;
    pthread_mutex_unlock(&g.lock);
    if (busy) return false;
    char dir[1100];
    snprintf(dir, sizeof dir, "%s/cache/downloads", root ? root : ".");
    plat_remove_tree(dir);
    return true;
}

void mods_manager_remove(const char *name, bool delete_files) {
    if (!g.ready) return;
    char err[256] = {0};
    bool ok = mods_install_remove(g.root, name, delete_files, err, sizeof err);
    pthread_mutex_lock(&g.lock);
    if (ok) g.s.restart_pending |= needs_restart(name), g.s.op.set = false;
    else op_failed(name, MODS_OP_REMOVE, err);
    load_installed_locked();
    pthread_mutex_unlock(&g.lock);
}

void mods_manager_move(const char *name, int dir) {
    if (!g.ready) return;
    bool ok = mods_order_move(g.root, name, dir);
    pthread_mutex_lock(&g.lock);
    if (ok) g.s.restart_pending = true, g.s.op.set = false;
    else op_failed(name, MODS_OP_NONE, "the load order couldn't be saved (the mods folder may be read-only)");
    pthread_mutex_unlock(&g.lock);
}

void mods_manager_retry_op(void) {
    if (!g.ready) return;
    pthread_mutex_lock(&g.lock);
    ModsOpError op = g.s.op;
    pthread_mutex_unlock(&g.lock);
    if (!op.set) return;
    if (op.action == MODS_OP_ON || op.action == MODS_OP_OFF) mods_manager_toggle(op.name, op.action == MODS_OP_ON);
    else if (op.action == MODS_OP_REMOVE) mods_manager_remove(op.name, false);  // a retry never deletes files
}

void mods_manager_dismiss_op(void) {
    pthread_mutex_lock(&g.lock);
    g.s.op.set = false;
    pthread_mutex_unlock(&g.lock);
}

bool mods_restart_pending(void) {
    pthread_mutex_lock(&g.lock);
    bool pending = g.s.restart_pending;
    pthread_mutex_unlock(&g.lock);
    return pending;
}

void mods_manager_clear_restart(void) {
    pthread_mutex_lock(&g.lock);
    g.s.restart_pending = false;
    pthread_mutex_unlock(&g.lock);
}

// One install's own Cancel: its download stops at the next chunk; the rest of the install is not started.
void mods_manager_cancel_slot(int slot) {
    if (slot < 0 || slot >= MODS_UI_MAX_JOBS) return;
    pthread_mutex_lock(&g.lock);
    cancel_locked(&g.jobs[slot]);
    pump_locked();
    pthread_mutex_unlock(&g.lock);
}

// Retry for a failed or cancelled install: the same source again, in a fresh staging folder.
void mods_manager_retry(int slot) {
    if (!g.ready || slot < 0 || slot >= MODS_UI_MAX_JOBS) return;
    char title[160], url[512], local[1100], raw_path[256];
    int id, file_id;
    bool folder;
    uint64_t raw_size;
    pthread_mutex_lock(&g.lock);
    Job *j = &g.jobs[slot];
    if (!j->used || !j->finished || j->ok) {
        pthread_mutex_unlock(&g.lock);
        return;
    }
    snprintf(title, sizeof title, "%s", j->title);
    snprintf(url, sizeof url, "%s", j->url);
    snprintf(local, sizeof local, "%s", j->local);
    snprintf(raw_path, sizeof raw_path, "%s", j->raw_path);
    id = j->id, file_id = j->file_id, folder = j->folder, raw_size = j->raw_size;
    j->used = false;  // the failed entry is replaced by the new attempt
    pthread_mutex_unlock(&g.lock);
    start_install(title, id, file_id, url, local, folder, raw_path, raw_size);
}

void mods_manager_snapshot(ModsSnapshot *out) {
    if (!out) return;
    pthread_mutex_lock(&g.lock);
    *out = g.s;
    out->jobs_n = 0;
    for (int i = 0; i < MODS_UI_MAX_JOBS; i++) {
        if (!g.jobs[i].used) continue;
        ModsJobUi *u = &out->jobs[out->jobs_n++];
        snprintf(u->title, sizeof u->title, "%s", g.jobs[i].title);
        snprintf(u->status, sizeof u->status, "%s", g.jobs[i].status);
        snprintf(u->err, sizeof u->err, "%s", g.jobs[i].err);
        u->done = g.jobs[i].done, u->total = g.jobs[i].total;
        u->rate = g.jobs[i].rate, u->file_id = g.jobs[i].file_id, u->seq = g.jobs[i].seq;
        u->queued = g.jobs[i].queued, u->paused = g.jobs[i].paused;
        u->downloading = g.jobs[i].downloading && !g.jobs[i].pause;
        u->id = g.jobs[i].id, u->slot = i, u->ok = g.jobs[i].ok, u->finished = g.jobs[i].finished;
        u->cancelled = g.jobs[i].cancelled;
        snprintf(u->stage, sizeof u->stage, "%s", g.jobs[i].stage);
    }
    pthread_mutex_unlock(&g.lock);
}

bool mods_manager_busy(void) {
    pthread_mutex_lock(&g.lock);
    bool busy = g.s.busy;
    pthread_mutex_unlock(&g.lock);
    return busy;
}
