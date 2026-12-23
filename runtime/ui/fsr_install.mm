// The "Install" rows under AMD FSR and NVIDIA DLSS (Windows and Linux, x86-64): the app ships neither vendor's files,
// the player downloads them here, into the data folder. They are checked before they are moved into place, and a failed
// download touches nothing that is installed. The rows live in the shared Video page, so the start screen's Settings and
// the in-game menu show them alike.
//
// - FSR 3.1 / 4 on Windows, DLSS / DLAA / Frame Generation on Windows and Linux: AMD's and NVIDIA's own files from their
//   GitHub repositories, each pinned by address and SHA-256 (fsr_install.h vendor_files).
// - FSR 4 on Linux: AMD ships FSR 4's Vulkan upscaler as a Windows DLL only; the release CI builds the native .so from
//   AMD's own SDK DLL with the MIT-licensed fsr4up-vk (tools/build_fsr_native.sh). Like the in-game updater
//   (launcher.mm): HTTPS to this repo's releases only, checked against the release's SHA256SUMS.
//   LARECOMP_FSR_LOCAL_DIR=<folder> (test) installs from the asset and SHA256SUMS in that folder instead.
#include "fsr_install.h"

#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
#include <atomic>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <string>
#include <sys/stat.h>
#include <unistd.h>

#include "../cache_sha256.h"
#include "../mods/mods_http.h"
extern "C" {
#include "../nvn/gpu_caps.h"
#include "../paths.h"
#include "../platform.h"
}
#include "option_rows.h"

extern "C" bool vk_fsr_recheck(void);  // runtime/nvn/vulkan/exec.c: probe again, publish to the capability table
extern "C" bool dlss_runtime_found(void);  // runtime/nvn/vulkan/dlss.c: DLSS's runtime is in a folder NGX looks in

#ifdef _WIN32
static const int k_platform = UP_WIN_X64;
#else
static const int k_platform = UP_LINUX_X64;
#endif

enum { FI_IDLE, FI_DOWNLOADING, FI_VERIFYING, FI_DONE, FI_FAILED };
struct Job {
    std::atomic<int> state{FI_IDLE};
    std::atomic<double> frac{-1};
    std::string err;  // (g_lock) why the last install failed: plain words for the row
    uint64_t before = 0, total = 0;  // (the install thread's: the bytes of the files already fetched, of all of them)
};
static Job g_job[N_VENDOR];
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static const char *const k_names[N_VENDOR] = {"FSR", "DLSS"};

static bool path_exists(const std::string &p) {
    struct stat st;
    return stat(p.c_str(), &st) == 0;
}

static std::string read_file(const std::string &path, size_t max) {
    std::string text;
    if (FILE *f = fopen(path.c_str(), "rb")) {
        char buf[8192];
        size_t n;
        while ((n = fread(buf, 1, sizeof buf, f)) > 0 && text.size() < max) text.append(buf, n);
        fclose(f);
    }
    return text;
}

static std::string file_sha256(const std::string &path) {
    FILE *f = fopen(path.c_str(), "rb");
    if (!f) return "";
    CacheSha256 h;
    unsigned char buf[65536];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) h.add(buf, n);
    fclose(f);
    return h.finish();
}

static bool copy_file(const std::string &src, const std::string &dst) {
    FILE *in = fopen(src.c_str(), "rb"), *out = in ? fopen(dst.c_str(), "wb") : NULL;
    if (!in || !out) {
        if (in) fclose(in);
        if (out) fclose(out);
        return false;
    }
    unsigned char buf[65536];
    size_t n;
    bool ok = true;
    while ((n = fread(buf, 1, sizeof buf, in)) > 0) ok &= fwrite(buf, 1, n, out) == n;
    fclose(in);
    ok &= fclose(out) == 0;
    return ok;
}

extern "C" {
static bool download_progress(uint64_t done, uint64_t total, void *user) {
    Job *j = (Job *)user;
    if (j->total) total = j->total, done += j->before;
    if (total) j->frac = (double)done / (double)total;
    return true;
}
}

static void *failed(int engine, const std::string &msg) {
    plat_remove_tree((std::string(rt_data_root()) + "/cache/" + k_names[engine]).c_str());  // (a failed download is not kept)
    pthread_mutex_lock(&g_lock);
    g_job[engine].err = msg;
    pthread_mutex_unlock(&g_lock);
    g_job[engine].state = FI_FAILED;
    fprintf(stderr, "[launcher] %s install: %s\n", k_names[engine], msg.c_str());
    return NULL;
}

// Over an existing file too (Windows' rename won't), and from another file system (a copy beside it, then the rename).
static bool move_into_place(const std::string &from, const std::string &to) {
#ifndef _WIN32
    chmod(from.c_str(), 0755);
    if (rename(from.c_str(), to.c_str()) == 0) return true;
#else
    remove(to.c_str());
    if (rename(from.c_str(), to.c_str()) == 0) return true;
#endif
    const std::string part = to + ".part";
    bool ok = copy_file(from, part);
#ifndef _WIN32
    ok = ok && chmod(part.c_str(), 0755) == 0;
#endif
    if (ok) remove(to.c_str()), ok = rename(part.c_str(), to.c_str()) == 0;
    if (!ok) remove(part.c_str());
    return ok;
}

// A fresh download folder and the destination, both under the data folder.
static bool make_dirs(int engine, std::string *stage, std::string *dest) {
    const std::string data = rt_data_root();
    *stage = data + "/cache/" + k_names[engine];
    *dest = *vendor_dir(engine) ? data + "/" + vendor_dir(engine) : data;
    plat_remove_tree(stage->c_str());
    mkdir((data + "/cache").c_str(), 0755);
    return (mkdir(stage->c_str(), 0755) == 0 || path_exists(*stage)) && (mkdir(dest->c_str(), 0755) == 0 || path_exists(*dest));
}

// AMD's / NVIDIA's own files: every one downloaded and checked first, then moved into place.
static void *install_vendor(int engine) {
    Job &j = g_job[engine];
    int n = 0;
    const VendorFile *files = vendor_files(engine, k_platform, &n);
    std::string stage, dest;
    if (!make_dirs(engine, &stage, &dest)) return failed(engine, "Couldn't create the folders in the data folder. Nothing was installed.");
    j.before = 0, j.total = 0;
    for (int i = 0; i < n; i++) j.total += files[i].size;
    for (int i = 0; i < n; i++) {
        const std::string dl = stage + "/" + files[i].name;
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = files[i].size;
        opts.expect_size = files[i].size;
        opts.progress = download_progress;
        opts.user = &j;
        char err[256] = "";
        fprintf(stderr, "[launcher] %s install: downloading %s\n", k_names[engine], files[i].url);
        if (!mods_http_download(files[i].url, dl.c_str(), &opts, err, sizeof err))
            return failed(engine, std::string(err[0] ? err : "The download failed") + " (" + files[i].name + "). Nothing was installed.");
        if (file_sha256(dl) != files[i].sha256)
            return failed(engine, std::string(files[i].name) + " didn't match its checksum. Nothing was installed.");
        j.before += files[i].size;
    }
    j.state = FI_VERIFYING;
    for (int i = 0; i < n; i++)
        if (!move_into_place(stage + "/" + files[i].name, dest + "/" + files[i].name))
            return failed(engine, std::string("Couldn't put ") + files[i].name + " in the data folder.");
    plat_remove_tree(stage.c_str());
    fprintf(stderr, "[launcher] %s install: installed in %s\n", k_names[engine], dest.c_str());
    j.state = FI_DONE;
    return NULL;
}

// FSR 4 for Linux: the native library from this project's release.
static void *install_fsr_native(void) {
    Job &j = g_job[VENDOR_FSR];
    auto fail = [](const std::string &msg) -> void * { return failed(VENDOR_FSR, msg); };
    std::string stage, dest_dir;
    if (!make_dirs(VENDOR_FSR, &stage, &dest_dir))
        return fail("Couldn't create the folders in the data folder. Nothing was installed.");
    const std::string dl = stage + "/" FSR_NATIVE_ASSET, sums = stage + "/" FSR_NATIVE_SUMS;
    j.before = 0, j.total = 0;
    const char *local = getenv("LARECOMP_FSR_LOCAL_DIR");
    if (local && *local) {  // (test) the files from a folder
        fprintf(stderr, "[launcher] fsr: installing from %s (LARECOMP_FSR_LOCAL_DIR)\n", local);
        if (!copy_file(std::string(local) + "/" FSR_NATIVE_ASSET, dl) || !copy_file(std::string(local) + "/" FSR_NATIVE_SUMS, sums))
            return fail("The test folder has no FSR 4 file and SHA256SUMS. Nothing was installed.");
    } else {
        const std::string asset_url = fsr_native_url(FSR_NATIVE_ASSET), sums_url = fsr_native_url(FSR_NATIVE_SUMS);
        if (asset_url.empty() || sums_url.empty()) return fail("No download address for FSR 4. Nothing was installed.");
        fprintf(stderr, "[launcher] fsr: downloading %s\n", asset_url.c_str());
        {   // the checksum list first: small, and a release that isn't published fails here, quickly and clearly
            ModsHttpOpts opts;
            mods_http_defaults(&opts);
            opts.max_bytes = 1ull << 20;
            char err[256] = "";
            if (!mods_http_download(sums_url.c_str(), sums.c_str(), &opts, err, sizeof err))
                return fail("FSR 4 isn't available to download for this version yet. Nothing was installed.");
        }
        std::string have_want;  // (an older version of the app put this same file here: 70 MB not fetched again)
        if (update_sha256sums_lookup(read_file(sums, 1u << 20), FSR_NATIVE_ASSET, &have_want) &&
            file_sha256(dest_dir + "/" FSR_NATIVE_FILE) == have_want) {
            fprintf(stderr, "[launcher] fsr: %s/" FSR_NATIVE_FILE " is this release's file already\n", dest_dir.c_str());
            plat_remove_tree(stage.c_str());
            j.state = FI_DONE;
            return NULL;
        }
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = 400ull << 20;  // (about 70 MB; a response far past that is not this file)
        opts.progress = download_progress;
        opts.user = &j;
        char err[256] = "";
        if (!mods_http_download(asset_url.c_str(), dl.c_str(), &opts, err, sizeof err))
            return fail(err[0] ? err : "The FSR 4 download failed. Nothing was installed.");
    }
    j.state = FI_VERIFYING;
    std::string want;
    if (!update_sha256sums_lookup(read_file(sums, 1u << 20), FSR_NATIVE_ASSET, &want))
        return fail("The checksum list has no entry for FSR 4. Nothing was installed.");
    if (file_sha256(dl) != want) return fail("The downloaded FSR 4 didn't match its checksum. Nothing was installed.");
    unsigned char head[20] = {0};
    if (FILE *f = fopen(dl.c_str(), "rb")) {
        size_t n = fread(head, 1, sizeof head, f);
        fclose(f);
        if (!fsr_looks_like_x64_so(head, n)) return fail("The downloaded FSR 4 isn't a Linux x86-64 library. Nothing was installed.");
    } else
        return fail("Couldn't read the downloaded FSR 4. Nothing was installed.");
    if (!move_into_place(dl, dest_dir + "/" FSR_NATIVE_FILE))
        return fail("Couldn't put FSR 4 in the fsr folder of the data folder. Nothing was installed.");
    plat_remove_tree(stage.c_str());
    fprintf(stderr, "[launcher] fsr: installed %s/" FSR_NATIVE_FILE "\n", dest_dir.c_str());
    j.state = FI_DONE;
    return NULL;
}

static void *install_thread(void *arg) {
    const int engine = (int)(intptr_t)arg;
    if (engine == VENDOR_FSR && k_platform == UP_LINUX_X64) return install_fsr_native();
    return install_vendor(engine);
}

static void start_install(int engine) {
    Job &j = g_job[engine];
    j.state = FI_DOWNLOADING;
    j.frac = -1;
    pthread_t t;
    if (pthread_create(&t, NULL, install_thread, (void *)(intptr_t)engine) == 0) pthread_detach(t);
    else failed(engine, "Couldn't start the download.");
}

// The FSR thread finished: the renderer probes the library now, on this (the UI) thread. DLSS stays "done": NVIDIA's
// NGX starts with the game. Returns the state to act on.
static int settle(int engine) {
    int st = g_job[engine].state.load();
    if (st != FI_DONE || engine != VENDOR_FSR) return st;
    bool ok = vk_fsr_recheck();
    fprintf(stderr, "[launcher] fsr: %s\n", ok ? "loaded, FSR is available" : "installed, but it didn't load here");
    if (ok) {
        g_job[engine].state = FI_IDLE;
        return FI_IDLE;
    }
    failed(engine, "Installed, but it didn't load on this system. The log says why.");
    return FI_FAILED;
}

// Every start screen frame (launcher.mm): a finished install is settled even with the page closed. LARECOMP_FSR_INSTALL=1
// / LARECOMP_DLSS_INSTALL=1 (test) install once at the first frame, as if the row had been pressed (DLSS on any GPU).
extern "C" void fsr_install_poll(void) {
    static bool asked;
    if (!asked) {
        asked = true;
        const char *e = getenv("LARECOMP_FSR_INSTALL");
        if (e && *e && atoi(e) && g_job[VENDOR_FSR].state == FI_IDLE && !gpu_caps_available(GPU_ENGINE_FSR) &&
            gpu_caps_why(GPU_ENGINE_FSR) == GPU_WHY_NO_RUNTIME)
            start_install(VENDOR_FSR);
        const char *d = getenv("LARECOMP_DLSS_INSTALL");
        if (d && *d && atoi(d) && g_job[VENDOR_DLSS].state == FI_IDLE) start_install(VENDOR_DLSS);
    }
    settle(VENDOR_FSR);
}

// One "Install" row: the button, then the progress, then (failed) why and a retry.
static void install_row(int engine, const char *label, const char *desc) {
    Job &j = g_job[engine];
    int st = j.state.load();
    char value[64];
    if (st == FI_DOWNLOADING || st == FI_VERIFYING) {
        double f = j.frac.load();
        if (st == FI_VERIFYING) snprintf(value, sizeof value, "Checking...");
        else if (f >= 0) snprintf(value, sizeof value, "Downloading %d%%", (int)(f * 100));
        else snprintf(value, sizeof value, "Downloading...");
        opt_action(label, value, desc);
        return;
    }
    if (st == FI_DONE) {  // (DLSS only: FSR's row is gone once it loaded)
        opt_restart_next();
        opt_action(label, "Installed: restart", "Installed. Close SkywardRecomp and open it again, then turn NVIDIA DLSS on.");
        return;
    }
    if (st == FI_FAILED) {
        pthread_mutex_lock(&g_lock);
        std::string err = j.err;
        pthread_mutex_unlock(&g_lock);
        static char full[900];
        snprintf(full, sizeof full, "%s\n\n%s", err.c_str(), desc);
        opt_warn_next();
        if (opt_action(label, "Retry", full)) start_install(engine);
        return;
    }
    if (opt_action(label, "Install", desc)) start_install(engine);
}

// Where the page draws its upscaler rows (menu.mm): nothing unless FSR's library is the one thing missing.
extern "C" void fsr_install_menu_row(void) {
    settle(VENDOR_FSR);
    if (gpu_caps_available(GPU_ENGINE_FSR) || gpu_caps_why(GPU_ENGINE_FSR) != GPU_WHY_NO_RUNTIME) return;
#ifdef _WIN32
    install_row(VENDOR_FSR, "Install FSR 3.1 / 4",
                "Downloads AMD's own signed FSR files (about 35 MB) from AMD's GitHub into your data folder, checked "
                "against fixed checksums, under AMD's license. No restart needed.");
#else
    install_row(VENDOR_FSR, "Install FSR 4",
                "AMD ships FSR 4 for Windows only. This downloads a Linux build of it (about 70 MB, made from AMD's own SDK "
                "file and checked against the release's SHA256SUMS) into your data folder; no restart needed.");
#endif
}

// DLSS: only where it could run (an NVIDIA GPU, a build with NGX) and its runtime is in none of NGX's folders.
extern "C" void dlss_install_menu_row(void) {
    static int found = -1;
    if (g_job[VENDOR_DLSS].state == FI_IDLE) {
        GpuWhy why = gpu_caps_why(GPU_ENGINE_DLSS);
        if (gpu_caps_available(GPU_ENGINE_DLSS) || (why != GPU_WHY_NO_RUNTIME && why != GPU_WHY_STARTS_AT_LAUNCH)) return;
        if (found < 0) found = dlss_runtime_found();
        if (found) return;
    }
    install_row(VENDOR_DLSS, "Install DLSS / DLAA",
                "Downloads NVIDIA's own DLSS and Frame Generation files (about 65 MB) from NVIDIA's GitHub into your data "
                "folder, checked against fixed checksums, under NVIDIA's license. Restart afterwards.");
}
#endif
