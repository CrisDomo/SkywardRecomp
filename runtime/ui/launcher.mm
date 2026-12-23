// Start screen, shown before the game boots (user 2026-10-08, styled after Dusklight's launcher): PLAY (with
// PLAY, SETTINGS, GAME FILES, SAVE DATA, QUIT, game-files status at the lower left. Nothing of the game ships with
// SkywardRecomp: on first launch the user picks the folder with their own game files (1.0.0, or 1.0.1 with its update package), we check
// the main module's build id (runtime/game_addresses/versions.h), copy the files and build the game's data image; PLAY stays disabled until that worked. The background is a frame of the game's own title movie (from the user's files) once extracted.
//
// Skipped with --play, LARECOMP_NO_LAUNCHER=1, or any scripted test run (LARECOMP_INPUT): tests boot straight in
// (with LARECOMP_NO_LAUNCHER, set by tools/game_slot.sh, the app exits rather than show it: runtime/main.c).
// The in-game menu's "Title screen" comes back here without leaving the process (runtime/main.c reboots the game).
#ifdef __APPLE__
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#endif
#include <SDL3/SDL.h>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>  // (the update helper: started outside plat_spawn's job, which dies with us)
#endif
#include <ctype.h>
#include <dirent.h>
#include <pthread.h>
#include <string>
#include <thread>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>
#include <algorithm>
#include <atomic>

#include "imgui.h"
#include "imgui_internal.h"  // (SetKeyOwner)
#include "option_rows.h"
#include "palette.h"
#include "shell.h"
#include "mods.h"
#include "mods/mods_catalog.h"
#include "mods/mods_install.h"
#include "mods/mods_manager.h"
#include "mods/rando_run.h"
#include "mods/mods_http.h"
#include "hd_rumble.h"
#include "zip_safe.h"
#include "cache_sha256.h"
#include "extract_current.h"
#include "osk.h"
#include "pad_nav.h"
#include "cursor.h"
#ifdef __APPLE__
#include "imgui_impl_metal.h"
#else
#include "imgui_impl_vulkan.h"
#endif
#include "imgui_impl_sdl3.h"

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libswscale/swscale.h>
#include "platform.h"
#include "paths.h"
#include "save_backup.h"
#include "save_emu.h"
#include "gamebuild.h"
#include "build_cache.h"
#include "game_addresses.h"
#include "game_find.h"
#include "gamelib.h"
#include "romfs_build.h"
#include "settings.h"
#include "input_bind.h"
#include "nvn/shader_prep.h"
#include "assets/backdrop_data.h"
#include "assets/fonts_data.h"

#include <cstdio>
bool controls_ui_took_back(void);  // ui/controls_ui.mm: B went back a step on Configure inputs
const char *support_kofi_url(void);  // ui/support.mm: the donation page the Home screen's Support button opens
void ui_window_init(void);
SDL_Window *ui_window(void);
#ifdef __APPLE__
void *ui_metal_layer(void);
void *ui_metal_device(void);
#else
// runtime/nvn/vulkan: window frames and ImGui plumbing
bool vk_frame_begin(const float clear[4]);
void vk_antilag_pause(bool on);
void vk_frame_end(const char *shot_path);
void *vk_frame_cmd(void);
bool vk_imgui_backend_init(void);
void vk_imgui_backend_shutdown(void);
uint64_t vk_imgui_texture_rgba(const void *rgba, int w, int h);
#endif
}
#ifdef __APPLE__
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

// (test) BGRA texture -> PNG (the game renderer's saver isn't up yet before the game boots)
static void save_png(id<MTLTexture> tex, const char *path) {
    size_t w = tex.width, h = tex.height;
    std::vector<uint8_t> px(w * h * 4);
    [tex getBytes:px.data() bytesPerRow:w * 4 fromRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:0];
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(px.data(), w, h, 8, w * 4, cs,
                                             kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
    CGImageRef img = CGBitmapContextCreateImage(ctx);
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(NULL, (const UInt8 *)path, strlen(path), false);
    CGImageDestinationRef dest = CGImageDestinationCreateWithURL(url, (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
    if (dest) {  // (NULL when the file can't be created, e.g. its folder isn't there: CFRelease(NULL) traps)
        CGImageDestinationAddImage(dest, img, NULL);
        CGImageDestinationFinalize(dest);
        CFRelease(dest);
    } else fprintf(stderr, "[launcher] can't write %s\n", path);
    CFRelease(url), CGImageRelease(img), CGContextRelease(ctx), CGColorSpaceRelease(cs);
}
#endif

// The release tag this build is (also names the release files; Makefile / tools/bundle_macos.sh / make_dmg.sh read
// it). Under the hood every release is a semantic version (0.<n>.<m> during the beta: .0 releases bring features, the
// rest are fixes). Tags: beta_<n> and beta_<n>.<m> ("Beta <n>.<m>", = 0.<n>.<m>) up to Beta 5; from Beta 6
// v0.<n>.<m> ("Beta <n>", "Beta <n>.<m>"); after the beta v<major>.<minor>.<patch> ("1.0.0"). A
// test build (a pre-release for a few players to try a fix) is test-<name>: the start screen says "Test build <name>",
// and it previews LARECOMP_TEST_OF - the update check offers that release (or a later one) as soon as it's out, so its
// players move to it.
#define LARECOMP_VERSION "v0.9.1"
#define LARECOMP_TEST_OF "v0.8.0"
extern "C" const char *larecomp_version(void) { return LARECOMP_VERSION; }

// ------------------------------------------------------------------ update check
// The start screen asks GitHub for the project's releases once per launch (a background curl, which macOS and
// Windows 10+ ship) and offers the best one if it outranks this build (runtime/ui/update_tags.h): any v1.0.0+ above
// every beta, betas by number, a beta's fixes releases (beta_<n>.<m>, v0.<n>.<m>) between it and the next beta, and
// v0.<n>.<m> the same as beta_<n>.<m>; other tags (the alpha_* ones) are ignored. (Beta 5 and earlier only know
// beta_<n>: they never offer a hotfix; builds before Beta 5.3 don't know v0.<n>.<m> either.) Offline / no curl /
// anything unexpected: nothing is shown.
#define RELEASES_URL "https://api.github.com/repos/Ramasanjaya22/SkywardRecomp/releases?per_page=100"

#include "update_tags.h"  // tag_rank, tag_label
#include "update_install.h"  // update_asset_name, update_find_asset, update_asset_url_ok
#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
extern "C" void fsr_install_poll(void);  // fsr_install.mm: settles a finished FSR install; LARECOMP_FSR_INSTALL=1 starts one
#endif

static std::string g_update_tag;  // a newer release's tag (g_update_lock)
static int g_update_state;        // 0 not asked yet, 1 asking, 2 asked (g_update_tag: the newer release, if any), 3 failed (g_update_lock)
static pthread_mutex_t g_update_lock = PTHREAD_MUTEX_INITIALIZER;
// The newer release's file for this platform (when it has one) and its SHA256SUMS (g_update_lock): the
// in-game updater below downloads these; empty when this platform has no asset in that release.
static std::string g_update_asset_url, g_update_asset_name, g_update_sums_url;
static uint64_t g_update_asset_size;

// This platform's release asset (update_install.h): which file names the update, per build target.
static int update_host_platform(void) {
#if defined(_WIN32)
#if defined(__aarch64__)
    return UP_WIN_ARM64;
#else
    return UP_WIN_X64;
#endif
#elif defined(__APPLE__)
    return UP_MAC_ARM64;  // (the only macOS release asset)
#elif defined(__aarch64__)
    return UP_LINUX_ARM64;
#else
    return UP_LINUX_X64;
#endif
}

static void *update_thread(void *) {
    std::string body;
    if (const char *t = getenv("LARECOMP_UPDATE_TAGS")) {  // (test) "beta_2,v1.0.0": these releases, no network
        for (const char *p = t; *p;) {
            const char *c = strchr(p, ',');
            body += "\"tag_name\": \"" + std::string(p, c ? c - p : strlen(p)) + "\"\n";
            p = c ? c + 1 : p + strlen(p);
        }
    } else {
        // (the app's own downloader, not the system's curl: Wine has none, and some Windows 10 editions neither)
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = 8u << 20, opts.timeout_ms = 15000;
        char err[256] = "";
        const auto take = [](const void *b, size_t n, uint64_t, void *to) { ((std::string *)to)->append((const char *)b, n); return true; };
        if (!mods_http_get(RELEASES_URL, &opts, take, &body, err, sizeof err)) {
            fprintf(stderr, "[launcher] update check failed: %s\n", err);
            pthread_mutex_lock(&g_update_lock);
            g_update_state = 3;
            pthread_mutex_unlock(&g_update_lock);
            return NULL;
        }
    }
    std::string best;
    // (a test build ranks just below the release it previews; other test builds rank -1: never offered)
    long long best_rank = strncmp(LARECOMP_VERSION, "test-", 5) ? tag_rank(LARECOMP_VERSION) : tag_rank(LARECOMP_TEST_OF) - 1;
    for (size_t at = 0; (at = body.find("\"tag_name\"", at)) != std::string::npos;) {
        size_t q1 = body.find('"', body.find(':', at) + 1), q2 = q1 == std::string::npos ? q1 : body.find('"', q1 + 1);
        if (q2 == std::string::npos) break;
        std::string tag = body.substr(q1 + 1, q2 - q1 - 1);
        if (tag_rank(tag) > best_rank) best_rank = tag_rank(tag), best = tag;
        at = q2;
    }
    if (!best.empty()) fprintf(stderr, "[launcher] update available: %s (this build %s)\n", best.c_str(), LARECOMP_VERSION);
    // This platform's asset in that release (issue #55: autodownload the latest release in the launcher).
    std::string asset_url, asset_name, sums_url;
    uint64_t asset_size = 0;
    if (!best.empty()) {
        asset_name = update_asset_name(best, update_host_platform());
        UpdateAsset a;
        if (!asset_name.empty() && update_find_asset(body, asset_name, &a) && update_asset_url_ok(a.url))
            asset_url = a.url, asset_size = a.size;
        sums_url = update_release_sums_url(body, best);
        if (asset_url.empty())  // (test: LARECOMP_UPDATE_TAGS names no assets; this supplies the download url)
            if (const char *au = getenv("LARECOMP_UPDATE_ASSET_URL"); au && update_asset_url_ok(au)) asset_url = au;
    }
    pthread_mutex_lock(&g_update_lock);
    g_update_tag = best;
    g_update_asset_url = asset_url, g_update_asset_name = asset_name, g_update_asset_size = asset_size;
    g_update_sums_url = sums_url;
    g_update_state = 2;
    pthread_mutex_unlock(&g_update_lock);
    return NULL;
}

// The start screen's UPDATE row asks again (the window can stay open while a release comes out); one check at a time.
static void start_update_check() {
    pthread_mutex_lock(&g_update_lock);
    bool go = g_update_state != 1;
    if (go) g_update_state = 1;
    pthread_mutex_unlock(&g_update_lock);
    pthread_t t;
    if (go && pthread_create(&t, NULL, update_thread, NULL) == 0) pthread_detach(t);
    else if (go) {
        pthread_mutex_lock(&g_update_lock);
        g_update_state = 3;
        pthread_mutex_unlock(&g_update_lock);
    }
}

// ------------------------------------------------------------------ update install (issue #55)
// The UPDATE row autodownloads this platform's latest release asset in the launcher (fetched from GitHub's
// releases API by the check above; mods_http_download: HTTPS to this repo's releases only -
// update_asset_url_ok), checks it against SHA256SUMS when the release ships one, and prepares it: Windows
// extracts the zip (a PowerShell helper copies it over the exe folder when the player confirms the restart -
// the exe and its DLLs are locked while running); Linux swaps the AppImage/binary file; macOS swaps the .app
// bundle. Done, the player is asked to restart (Later keeps the pill as the reminder). The install folder is
// only touched once the download verified whole. No browser is ever opened for an update: a build with no
// install target (a loose macOS binary), a RecompLauncher install (it updates itself), or
// LARECOMP_NO_UPDATE_INSTALL simply re-checks on click.
enum UpdateInstallState { UIS_IDLE, UIS_DOWNLOADING, UIS_INSTALLING, UIS_READY, UIS_INSTALLED, UIS_FAILED };
static std::atomic<int> g_install_state{0};
static std::atomic<double> g_install_frac{-1};
static std::string g_install_err;  // (g_update_lock)
static std::atomic<bool> g_restart_dismissed{false};  // (restart prompt: Later pressed for this install)
static bool g_update_test;  // (LARECOMP_LAUNCHER_SHOT=<frame>:update: show the restart prompt)
#ifdef _WIN32
// The prepared Windows install, run when the player confirms the restart (g_update_lock)
static std::string g_upd_ps, g_upd_script, g_upd_src, g_upd_dst, g_upd_exe, g_upd_log, g_upd_cleanup;
#endif

static bool file_exists(const std::string &p);  // (defined with the game files below)

static bool update_install_supported(void) {
    static const bool ok = [] {
        if (getenv("LARECOMP_NO_UPDATE_INSTALL")) return false;
        char eb[1100] = "";
        if (!plat_exe_path(eb, sizeof eb)) return false;
#if defined(__APPLE__)
        // (only a bundled .app can be swapped for the release .app; a loose binary has nowhere to install to)
        return strstr(eb, ".app/Contents/MacOS/") != NULL;
#else
        return true;  // (Windows: the exe folder; Linux: the AppImage/binary file - both replaced on restart)
#endif
    }();
    return ok;
}

extern "C" {
static bool update_download_progress(uint64_t done, uint64_t total, void *) {
    if (total) g_install_frac = (double)done / (double)total;
    return true;
}
}

static std::string update_file_sha256(const std::string &path) {
    FILE *f = fopen(path.c_str(), "rb");
    if (!f) return "";
    CacheSha256 h;
    unsigned char buf[65536];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) h.add(buf, n);
    fclose(f);
    return h.finish();
}

static std::string update_read_file(const std::string &path) {
    std::string text;
    if (FILE *f = fopen(path.c_str(), "rb")) {
        char buf[8192];
        size_t n;
        while ((n = fread(buf, 1, sizeof buf, f)) > 0 && text.size() < (8u << 20)) text.append(buf, n);
        fclose(f);
    }
    return text;
}

#if defined(__linux__)
static bool update_copy_file(const std::string &src, const std::string &dst) {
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
#endif

#ifdef _WIN32
// Start the PowerShell helper outside plat_spawn: its per-child job is KILL_ON_JOB_CLOSE, so a helper spawned
// that way would be killed with the game instead of finishing the install after it.
static bool update_spawn_helper(const std::string &program, const std::vector<std::string> &args) {
    std::string cmd;
    auto add = [&](const std::string &a) {
        if (!cmd.empty()) cmd += ' ';
        if (a.find_first_of(" \t") == std::string::npos) cmd += a;
        else cmd += "\"" + a + "\"";
    };
    for (auto &a : args) if (a.find('"') != std::string::npos) return false;  // (a quote would break the quoting above)
    add(program);
    for (auto &a : args) add(a);
    int wn = MultiByteToWideChar(CP_UTF8, 0, cmd.c_str(), -1, NULL, 0);
    if (wn <= 0) return false;
    std::vector<wchar_t> wcmd((size_t)wn);
    MultiByteToWideChar(CP_UTF8, 0, cmd.c_str(), -1, wcmd.data(), wn);
    STARTUPINFOW si = {sizeof si};
    PROCESS_INFORMATION pi = {};
    BOOL ok = CreateProcessW(NULL, wcmd.data(), NULL, NULL, FALSE, CREATE_NO_WINDOW, NULL, NULL, &si, &pi);
    if (!ok) return false;
    CloseHandle(pi.hThread), CloseHandle(pi.hProcess);
    return true;
}
#endif

static void *update_install_thread(void *);
extern "C" void upscaler_cache_adopt(void);
static void *update_install_thread(void *) {
    upscaler_cache_adopt();  // keep the old program folder's DLSS/FSR files in the data folder before it is replaced
    std::string url, name, sums_url, tag;
    uint64_t size = 0;
    {
        pthread_mutex_lock(&g_update_lock);
        url = g_update_asset_url, name = g_update_asset_name, sums_url = g_update_sums_url, tag = g_update_tag;
        size = g_update_asset_size;
        pthread_mutex_unlock(&g_update_lock);
    }
    auto fail = [](const std::string &msg) -> void * {
        pthread_mutex_lock(&g_update_lock);
        g_install_err = msg;
        pthread_mutex_unlock(&g_update_lock);
        g_install_state = UIS_FAILED;
        fprintf(stderr, "[launcher] update: %s\n", msg.c_str());
        return NULL;
    };
    if (url.empty() || name.empty())
        return fail("This update has no downloadable file for this platform. Nothing was downloaded.");
    const std::string root = std::string(rt_data_root()) + "/cache/update";
    plat_remove_tree(root.c_str());
    mkdir((std::string(rt_data_root()) + "/cache").c_str(), 0755);
    if (mkdir(root.c_str(), 0755) != 0 && !file_exists(root))
        return fail("Couldn't create the update folder in the data folder. Nothing was installed.");
    const std::string dl = root + "/" + name;
    fprintf(stderr, "[launcher] update: downloading %s (%llu bytes)\n", name.c_str(), (unsigned long long)size);
    g_install_frac = -1;
    g_install_state = UIS_DOWNLOADING;
    {
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = size ? size + (16ull << 20) : (1ull << 30);
        opts.progress = update_download_progress;
        char err[256] = "";
        if (!mods_http_download(url.c_str(), dl.c_str(), &opts, err, sizeof err))
            return fail(err[0] ? err : "The update download failed. Nothing was installed.");
    }
    g_install_state = UIS_INSTALLING;
    if (!sums_url.empty()) {
        const std::string sp = root + "/SHA256SUMS";
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = 1ull << 20;
        char err[256] = "";
        if (!mods_http_download(sums_url.c_str(), sp.c_str(), &opts, err, sizeof err))
            return fail("Couldn't download the update's checksum list. Nothing was installed.");
        std::string want;
        if (!update_sha256sums_lookup(update_read_file(sp), name, &want))
            return fail("The update's checksum list has no entry for this file. Nothing was installed.");
        if (update_file_sha256(dl) != want)
            return fail("The downloaded update didn't match its checksum. Nothing was installed.");
    } else
        fprintf(stderr, "[launcher] update: no SHA256SUMS in this release; HTTPS + archive checks only\n");

#if defined(_WIN32)
    {
        const std::string staging = root + "/staging";
        ZipSafeLimits lim = {8ull << 30, 200000};
        char zerr[128] = "";
        if (!zip_safe_extract(dl.c_str(), staging.c_str(), &lim, zerr, sizeof zerr))
            return fail(zerr[0] ? zerr : "The downloaded update couldn't be unpacked. Nothing was installed.");
        std::string src = staging + "/SkywardRecomp-aarch64";
        if (!file_exists(src + "/skywardrecomp.exe")) src = staging + "/SkywardRecomp";
        if (!file_exists(src + "/skywardrecomp.exe")) src = staging;
        if (!file_exists(src + "/skywardrecomp.exe"))
            return fail("The downloaded update didn't contain the game. Nothing was installed.");
        char exebuf[1100] = "";
        if (!plat_exe_path(exebuf, sizeof exebuf)) return fail("Couldn't find the running game's folder.");
        std::string exepath = exebuf;
        size_t slash = exepath.find_last_of("/\\");
        if (slash == std::string::npos) return fail("Couldn't find the running game's folder.");
        const std::string installdir = exepath.substr(0, slash);
        const std::string script = root + "/update.ps1", log = root + "/update.log";
        FILE *f = fopen(script.c_str(), "wb");
        if (!f) return fail("Couldn't write the update helper. Nothing was installed.");
        std::string text = update_windows_helper_script();
        fwrite(text.data(), 1, text.size(), f);
        fclose(f);
        const char *sr = getenv("SystemRoot");
        std::string ps = std::string(sr ? sr : "C:\\Windows") + "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
        if (!file_exists(ps)) ps = "powershell.exe";
        pthread_mutex_lock(&g_update_lock);
        g_upd_ps = ps, g_upd_script = script, g_upd_src = src, g_upd_dst = installdir;
        g_upd_exe = exepath, g_upd_log = log, g_upd_cleanup = root;
        pthread_mutex_unlock(&g_update_lock);
        fprintf(stderr, "[launcher] update: %s downloaded and checked; waiting for the restart\n", tag.c_str());
        g_restart_dismissed = false;
        g_install_state = UIS_READY;  // (extracted + verified; the helper copies when the player restarts)
        return NULL;
    }
#elif defined(__APPLE__)
    {
        const std::string mnt = root + "/mnt";
        mkdir(mnt.c_str(), 0755);
        auto run = [](std::vector<std::string> &a) {
            std::vector<const char *> av;
            for (auto &s : a) av.push_back(s.c_str());
            av.push_back(NULL);
            PlatProc p = plat_spawn(av.data(), NULL, false);
            return p && plat_proc_wait(p, true) == 0;
        };
        auto detach = [&] { std::vector<std::string> a = {"/usr/bin/hdiutil", "detach", mnt}; run(a); };
        std::vector<std::string> attach = {"/usr/bin/hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", mnt, dl};
        if (!run(attach)) return fail("Couldn't open the downloaded disk image. Nothing was installed.");
        std::string srcapp;
        if (DIR *d = opendir(mnt.c_str())) {
            while (struct dirent *e = readdir(d)) {
                std::string n = e->d_name;
                struct stat st;
                if (n.size() > 4 && n.compare(n.size() - 4, 4, ".app") == 0 &&
                    stat((mnt + "/" + n).c_str(), &st) == 0 && S_ISDIR(st.st_mode)) {
                    srcapp = mnt + "/" + n;
                    break;
                }
            }
            closedir(d);
        }
        if (srcapp.empty()) {
            detach();
            return fail("The downloaded disk image had no app. Nothing was installed.");
        }
        char exebuf[1100] = "";
        std::string bundle;
        if (plat_exe_path(exebuf, sizeof exebuf)) {
            bundle = exebuf;  // (<Name>.app/Contents/MacOS/<exe>: three folders up is the bundle)
            for (int i = 0; i < 3 && bundle.rfind('/') != std::string::npos; i++) bundle.resize(bundle.rfind('/'));
        }
        if (bundle.size() < 5 || bundle.compare(bundle.size() - 4, 4, ".app") != 0) {
            detach();
            return fail("Couldn't find the running app's bundle. Nothing was installed.");
        }
        const std::string fresh = bundle + ".update-new", backup = bundle + ".update-old";
        plat_remove_tree(fresh.c_str()), plat_remove_tree(backup.c_str());
        std::vector<std::string> ditto = {"/usr/bin/ditto", srcapp, fresh};
        if (!run(ditto)) {
            detach();
            return fail("Couldn't copy the new app out of the disk image. Nothing was installed.");
        }
        detach();
        if (rename(bundle.c_str(), backup.c_str()) != 0) {
            plat_remove_tree(fresh.c_str());
            return fail("Couldn't move the current app aside (is the app folder writable?). Nothing was installed.");
        }
        if (rename(fresh.c_str(), bundle.c_str()) != 0) {
            rename(backup.c_str(), bundle.c_str());  // (put the old app back)
            return fail("Couldn't install the new app. The old version was restored.");
        }
        plat_remove_tree(backup.c_str());
        std::vector<std::string> xa = {"/usr/bin/xattr", "-dr", "com.apple.quarantine", bundle};
        run(xa);  // (best effort: the release .app is unsigned, as before)
        fprintf(stderr, "[launcher] update: %s installed over %s\n", tag.c_str(), bundle.c_str());
        plat_remove_tree(root.c_str());
        g_restart_dismissed = false;
        g_install_state = UIS_INSTALLED;
        return NULL;
    }
#else  // Linux: swap the AppImage/binary file (the running mount/inode keeps the old until exit)
    {
        std::string dest;
        if (const char *app = getenv("APPIMAGE"); app && *app) dest = app;
        else {
            char eb[1100] = "";
            if (plat_exe_path(eb, sizeof eb)) dest = eb;  // (a manually built binary, not an AppImage)
        }
        if (dest.empty()) return fail("Couldn't find the running program file. Nothing was installed.");
        const std::string tmp = dest + ".update-tmp";
        remove(tmp.c_str());
        if (!update_copy_file(dl, tmp)) return fail("Couldn't copy the new version next to the current program file.");
        chmod(tmp.c_str(), 0755);
        if (rename(tmp.c_str(), dest.c_str()) != 0) {
            remove(tmp.c_str());
            return fail("Couldn't replace the program file (is its folder writable?). Nothing was installed.");
        }
        fprintf(stderr, "[launcher] update: %s installed over %s\n", tag.c_str(), dest.c_str());
        plat_remove_tree(root.c_str());
        g_restart_dismissed = false;
        g_install_state = UIS_INSTALLED;
        return NULL;
    }
#endif
}

static void start_update_install(void) {
    int s = g_install_state.load();
    if (s == UIS_DOWNLOADING || s == UIS_INSTALLING || s == UIS_READY) return;
    pthread_mutex_lock(&g_update_lock);
    g_install_err.clear();
    pthread_mutex_unlock(&g_update_lock);
    g_restart_dismissed = false;
    g_install_frac = -1;
    g_install_state = UIS_DOWNLOADING;
    pthread_t t;
    if (pthread_create(&t, NULL, update_install_thread, NULL) == 0) pthread_detach(t);
    else {
        pthread_mutex_lock(&g_update_lock);
        g_install_err = "Couldn't start the update download.";
        pthread_mutex_unlock(&g_update_lock);
        g_install_state = UIS_FAILED;
    }
}

// Restart into the prepared update: Windows spawns the helper (it waits for this process to exit, copies the
// update over, relaunches); Linux/macOS spawn the new file/bundle binary. Exits on success.
static void update_restart_now(void) {
#if defined(_WIN32)
    std::string ps, script, src, dst, exe, log, cleanup;
    pthread_mutex_lock(&g_update_lock);
    ps = g_upd_ps, script = g_upd_script, src = g_upd_src, dst = g_upd_dst;
    exe = g_upd_exe, log = g_upd_log, cleanup = g_upd_cleanup;
    pthread_mutex_unlock(&g_update_lock);
    std::vector<std::string> args = {"-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script,
                                     std::to_string(GetCurrentProcessId()), src, dst, exe, log, cleanup};
    if (!update_spawn_helper(ps, args)) {
        pthread_mutex_lock(&g_update_lock);
        g_install_err = "Couldn't start the update helper (PowerShell). Tap restart again, or use the GitHub page.";
        pthread_mutex_unlock(&g_update_lock);
        fprintf(stderr, "[launcher] update: couldn't start the helper on restart\n");
        return;
    }
    fprintf(stderr, "[launcher] update: restarting to install\n");
    exit(0);
#else
    std::string target;
#if defined(__linux__)
    if (const char *app = getenv("APPIMAGE")) target = app;
#endif
    char eb[1100] = "";
    if (target.empty() && plat_exe_path(eb, sizeof eb)) target = eb;
    if (!target.empty()) {
        const char *av[] = {target.c_str(), NULL};
        plat_spawn(av, NULL, false);
    }
    exit(0);
#endif
}

// Started by RecompLauncher (RECOMPLAUNCHER=1): it installs and switches the game's versions itself, so no check, no row.
static bool in_recomplauncher() {
    const char *v = getenv("RECOMPLAUNCHER");
    return v && !strcmp(v, "1");
}

// ------------------------------------------------------------------ game files
static std::string g_root;  // extracted game: <root>/exefs, <root>/romfs
static std::string g_setup_status;  // check_game_files(), shown on Home and the Game Files page
const char *launcher_game_root(void) { return g_root.c_str(); }  // build_page.mm

static bool file_exists(const std::string &p) {
    struct stat st;
    return stat(p.c_str(), &st) == 0;
}

// The game's RomFS has exactly game_romfs_files() files (per version, 0: unknown): a copy with fewer is incomplete (a copy or unzip that
// stopped partway) and the game crashes on the first one it misses (issues #24, #35). Only the number ships.
// Their sizes add up to game_romfs_bytes() (per version): every file there with another total is a damaged or
// changed file (issue #391). The game still plays then; the start screen says so.
// With check (base: where the path inside romfs starts), the files that aren't the game's are named in the log, the
// first ROMFS_ODD_LOGGED of them (check->odd counts them all), and copies of the game code at the romfs root
// (game_romfs_exefs_copy, game: the game folder) are left out of the count and the bytes (check->copies).
enum { ROMFS_ODD_LOGGED = 20 };
struct RomfsCheckWalk { GameRomfsCheck *check; size_t base; int odd; const char *game; int copies; };
static int count_files(const std::string &dir, int depth = 0, uint64_t *bytes = NULL, RomfsCheckWalk *check = NULL) {
    DIR *d = depth < 12 ? opendir(dir.c_str()) : NULL;
    if (!d) return 0;
    int n = 0;
    while (struct dirent *e = readdir(d)) {
        if (e->d_name[0] == '.') continue;  // (".", "..", .DS_Store)
        std::string p = dir + "/" + e->d_name;
        struct stat st;
        if (stat(p.c_str(), &st) != 0) continue;
        if (S_ISDIR(st.st_mode)) n += count_files(p, depth + 1, bytes, check);
        else if (S_ISREG(st.st_mode)) {
            if (check && depth == 0 && game_romfs_exefs_copy(check->game, e->d_name, (uint64_t)st.st_size)) {
                check->copies++;
                continue;
            }
            n++;
            if (bytes) *bytes += (uint64_t)st.st_size;
            if (check && !game_romfs_check_file(check->check, p.c_str() + check->base, (uint64_t)st.st_size) &&
                check->odd++ < ROMFS_ODD_LOGGED)
                fprintf(stderr, "[launcher] romfs: not one of the game's files: %s (%llu bytes)\n", p.c_str() + check->base,
                        (unsigned long long)st.st_size);
        }
    }
    closedir(d);
    return n;
}
// The copied romfs' file count and bytes, counted once (the checks below run every frame): -1 = count again (game
// files set up, deleted)
static int g_romfs_count = -1;
static uint64_t g_romfs_bytes, g_romfs_want;  // (want: this version's total, 0 unknown)
static int g_romfs_missing;  // the game's files not there by name and size (a renamed or moved file: same count)
static std::atomic<bool> g_build_cache_changed{true};
static std::atomic<int> g_files_changes{0};  // (the version label on the start screen is read again)
static void game_files_changed(void) { g_romfs_count = -1; g_build_cache_changed = true; ++g_files_changes; }
// The setup page redraws every frame; read the build cache's disk state only after the files/build state changes.
static bool g_resumable, g_has_build_cache;
static void read_build_cache(void) {
    if (!g_build_cache_changed.exchange(false)) return;
    g_resumable = build_cache_resumable(g_root.c_str());
    g_has_build_cache = build_cache_present(g_root.c_str());
}
static bool resumable_build(void) { read_build_cache(); return g_resumable; }
static bool has_build_cache(void) { read_build_cache(); return g_has_build_cache; }

static int romfs_want(const std::string &root) { return game_romfs_files(game_version_of(root.c_str())); }
static std::string incomplete(int have, int want) {
    char b[96];
    if (want) snprintf(b, sizeof b, "Game files incomplete (%d of %d files)", have, want);
    else snprintf(b, sizeof b, "Game files incomplete (no game data)");
    return b;
}

static const char *const WRONG_VERSION = "Wrong version of the game";

// The copied game files alone ("" = there), without the game code built from them
static std::string check_copied_files(const std::string &root) {
    if (!file_exists(root + "/exefs/main")) return "No game files yet";
    if (!game_version_of(root.c_str())) return WRONG_VERSION;
    if (!file_exists(root + "/romfs/region_common")) {
        if (file_exists(root + "/romfs.bin")) {  // the extracted image (a .nsp setup): served whole (fs.c)
            struct stat st;
            if (stat((root + "/romfs.bin").c_str(), &st) == 0) {
                g_romfs_count = romfs_want(root), g_romfs_missing = 0, g_romfs_bytes = (uint64_t)st.st_size;
                g_romfs_want = 0;  // (no per-file bytes to compare against)
                return "";
            }
        }
        return incomplete(0, romfs_want(root));
    }
    if (g_romfs_count < 0) {
        g_romfs_bytes = 0;
        const GameVersion *v = game_version_of(root.c_str());
        RomfsCheckWalk check = {game_romfs_check_begin(v), root.size() + strlen("/romfs/"), 0, root.c_str(), 0};
        g_romfs_count = count_files(root + "/romfs", 0, &g_romfs_bytes, &check);
        int missing = game_romfs_check_end(check.check);
        g_romfs_missing = missing;
        if (check.copies)
            fprintf(stderr, "[launcher] romfs: %d %s of the game code at the root, ignored\n", check.copies,
                    check.copies == 1 ? "copy" : "copies");
        if (check.odd > ROMFS_ODD_LOGGED)
            fprintf(stderr, "[launcher] romfs: %d more files that aren't the game's\n", check.odd - ROMFS_ODD_LOGGED);
        if (missing) fprintf(stderr, "[launcher] romfs: %d of the game's files missing or changed\n", missing);
        g_romfs_want = game_romfs_bytes(v);
        if (g_romfs_count >= romfs_want(root) && g_romfs_want && g_romfs_bytes != g_romfs_want)
            fprintf(stderr, "[launcher] romfs: %llu bytes in %d files, this version's are %llu: damaged or changed "
                    "game files\n", (unsigned long long)g_romfs_bytes, g_romfs_count, (unsigned long long)g_romfs_want);
    }
    if (int want = romfs_want(root); want && g_romfs_count < want) return incomplete(g_romfs_count, want);
    return "";
}

// Every file there, but not all of them the game's (name and size) or not the game's sizes: a damaged, changed,
// renamed or moved file (issue #391). Playable, so not a check_game_files() problem: the start screen shows it beside
// "ready".
static bool files_changed(const std::string &root) {
    return check_copied_files(root).empty() && (g_romfs_missing > 0 || (g_romfs_want && g_romfs_bytes != g_romfs_want));
}
static const char *const CHANGED_HEAD = "Game files damaged or changed";
static const char *const CHANGED_HINT = "Copy your game files again, then choose that folder and set them up again.";

// "" = ready to play, else what is wrong
static std::string check_game_files(const std::string &root) {
    std::string why = check_copied_files(root);
    if (why.empty() && !gamelib_present(root.c_str())) return "Game code not built yet";
    return why;
}

// What to do about a check_game_files() problem (the line under it on the start screen)
static const char *status_hint(const std::string &why) {
    if (why.rfind("Game files incomplete", 0) == 0)
        return "Some of the game's files are missing, usually from a copy or unzip that stopped partway. Copy your game "
               "files again, then choose that folder and set them up again.";
    if (why == WRONG_VERSION) return "SkywardRecomp needs version 1.0.0 of the game, or 1.0.1 (the base game with its update).";
    if (why == "Game code not built yet") return "Set up the game files to build it (a few minutes, only once).";
    return "Set up the game files to play.";
}

// ------------------------------------------------------------------ setup (background thread)
// The player brings their own game files: a folder holding exefs/ and romfs/. They're copied into the data root (APFS
// clones / hard links where the file system allows); the game reads romfs/ in place (runtime/services/fs.c).
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static std::string g_src;           // the picked folder (launcher_prepare: or a base .nsp)
static std::string g_keys_pick;     // the prod.keys the player chose (g_lock); empty: search for one
static std::string g_update_pick;   // the 1.0.1 update .nsp the player chose (g_lock); empty: the one found next to the base game
static std::string g_found;         // what the picked folder holds, as game_find_describe says it (g_lock): shown under the folder row
static bool g_scan_base, g_scan_update, g_scan_keys, g_scan_nsp; // what the folder scan found, for the setup checklist (g_lock)
static int g_copied_ok = -1;        // check_copied_files(g_root).empty() cached for the draw loop (g_lock); -1: recompute
static bool g_headless;             // launcher_prepare: no window, so no shader preparation (the game does it later)
static std::string g_job;           // current setup step / result for the status line
static std::string g_job_hint;      // a failure: what to do about it (shown under it)
static std::string g_job_tech;      // a setup failure's raw reason (shown collapsed under "Technical details")
static int g_job_kind;              // FAIL_* of the current failure, 0: none (it gets the Choose Another Folder button)
static bool g_busy, g_job_failed;
static bool g_exit_after_setup;  // (test: LARECOMP_LAUNCHER_EXTRACT)
static bool g_confirm_delete;       // game-files page: "Delete the game files?" shown

// One launcher UI state, derived from the existing checks below; no build behavior here.
enum class LauncherState {
    Ready,               // game files present and unchanged
    ReadyUpdateOptional, // ready; the 1.0.1 update can still be added
    NeedsSetup,          // setup can fix the files
    Blocked,             // wrong game version; setup cannot fix here
};

struct LauncherStateModel {
    LauncherState state = LauncherState::NeedsSetup;
    std::string status;   // check_game_files(), unchanged
    std::string hint;     // status_hint(status), unchanged
    std::string detected; // game_find_describe() text for the picked folder
    bool ready = false;
    bool changed = false;
    bool has_update = false;   // v1.0.1: the update is already installed
};

// Table plan for current Game Files rows; actions stay actions.
enum class GameFilesRowKind { Required, Optional, Detected };

struct GameFilesRowPlan {
    const char *label;
    GameFilesRowKind kind;
};

[[maybe_unused]] static const GameFilesRowPlan kGameFilesRows[] = {
    { "Game Files",                   GameFilesRowKind::Detected },
    { "Game files folder",            GameFilesRowKind::Required },
    { "Update 1.0.1 (optional .nsp)", GameFilesRowKind::Optional },
    { "prod.keys (for a .nsp)",       GameFilesRowKind::Required },
};

static LauncherStateModel launcher_state_model(const std::string &status,
                                               const std::string &root) {
    LauncherStateModel m;
    m.status = status;
    m.hint = status_hint(status);
    m.detected = g_found;
    m.ready = status.empty();
    m.changed = m.ready && files_changed(root);
    if (m.ready) {
        const GameVersion *v = game_version_of(root.c_str());
        m.has_update = v && strcmp(v->key, "v1_0_1") == 0;
    }
    if (!m.ready)
        m.state = status == WRONG_VERSION ? LauncherState::Blocked
                                          : LauncherState::NeedsSetup;
    else
        m.state = m.has_update ? LauncherState::Ready
                               : LauncherState::ReadyUpdateOptional;
    return m;
}

static void set_job(const std::string &s, bool failed = false, const std::string &hint = "") {
    pthread_mutex_lock(&g_lock);
    g_job = s;
    g_job_failed = failed;
    g_job_hint = hint;
    g_job_tech.clear(), g_job_kind = 0;
    pthread_mutex_unlock(&g_lock);
}

// (the not-found failure's hint, and the caption over the game files page's example folder)
static const char *const PICK_FOLDER_HINT =
    "Choose the folder with exefs and romfs, then press Set up game files.\n"
    "A .nsp or .xci also needs prod.keys (a decrypted .dnsp/.dxci or a .nup does not); the 1.0.1 update is optional.";

// Setup failures: a short headline and what to do next (also LARECOMP_LAUNCHER_SHOT=<f>:fail<1-6>, screenshots)
enum { FAIL_NOT_FOUND = 1, FAIL_UNUSABLE, FAIL_COPY, FAIL_VERSION, FAIL_MISSING, FAIL_BUILD };
static void set_failure(int k, int have = -1, const char *reason = NULL, int want = 0) {
    static const char *const head[] = {"", "No game files found", "Game files are packaged",
                                       "Could not copy the game files", "Wrong game version", "Game files incomplete",
                                       "Game code not built"};
    // Each: why, then the next action. The raw reason goes to g_job_tech (the "Technical details" section), not in here.
    static const std::string hint[] = {
        "",
        "Why: no game files were found in that folder.\nNext: choose the folder with exefs and romfs (a .nsp or .xci also needs prod.keys; a decrypted .dnsp/.dxci or a .nup does not).",
        "Why: .nca, .nsz and .xcz packages can't be read directly.\nNext: use the base game's .nsp, .xci or .nup (or its extracted folders).",
        "Why: the files couldn't be written to the data folder.\nNext: check its free space and permissions, then try again.",
        "Why: version 1.0.0 or 1.0.1 is required.\nNext: choose the base game together with its 1.0.1 update.",
        "Why: some required files are missing.\nNext: choose the whole extracted game folder.",
        "Why: the game code didn't compile.\nNext: see the .log files in the build folder inside the data folder, then try again."};
    if (k < 1 || k > 6) return;
    char b[64] = "";
    if (k == FAIL_MISSING && have >= 0 && want) snprintf(b, sizeof b, "%d of %d romfs files are missing", have, want);
    set_job(head[k], true, hint[k]);
    pthread_mutex_lock(&g_lock);
    g_job_kind = k;
    g_job_tech = reason ? reason : b;
    pthread_mutex_unlock(&g_lock);
}

// What the picked folder holds (runtime/game_find.c): the extracted game files (exefs + romfs folders) or a base-game .nsp / .xci,
// found in the folder or a few levels below it. An exefs folder of another game or version is skipped, not picked, and every .nsp
// that isn't the base game (an update, DLC, another game, a damaged copy) is skipped with its reason; .nca / .nsz / .xcz are
// unusable. A base package (.nsp, or a .xci: a cartridge image whose secure partition holds the same files) is extracted in place
// (extract_nsp below).
static int exefs_supported(const char *exefs, char *why, size_t n) {
    char label[32];
    if (game_release_label(exefs, label, sizeof label)) return 1;
    snprintf(why, n, "not version 1.0.0 or 1.0.1 of Skyward Sword HD (a different game, or another version of it)");
    return 0;
}

// The same description is logged and put in the failure the player reads, so a wrong pick can be seen at once.
static void find_game(const std::string &dir, GameFind &f, std::string *described = NULL) {
    game_find(dir.c_str(), exefs_supported, &f);
    char text[4096];
    game_find_describe(&f, text, sizeof text);
    fprintf(stderr, "[launcher] looking in %s (%d folders, %d files)\n%s\n", dir.c_str(), f.dirs, f.files, text);
    if (described) *described = text;
}

// Contextual setup fields: a folder with exefs/romfs needs nothing else, an NSP package may need a key file
// and can take an optional 1.0.1 update. Remember what find_game() saw so drawing never re-scans a drive.
// A decrypted dump (.dnsp / .dxci) has its NCAs in the clear, and a .nup holds unencrypted trees: the extractor reads both with no keys (issue #36).
// game_package_needs_keys (runtime/game_find.c) judges by the extension; the extractor still refuses an encrypted one with the reason.

struct PickContext {
    bool nsp;            // a base-game .nsp was picked
    bool update;         // the 1.0.1 update was found next to it
    std::string nsp_dir; // where to look for the key file
    std::string version; // the picked exefs' release ("1.0.0" / "1.0.1"), if known
    std::string key_file; // prod.keys found near the NSP (scanned once, at pick time, off the render thread)
    bool plain;          // the package is a decrypted .dnsp / .dxci or a .nup: no prod.keys needed
};
static std::string find_prod_keys(const std::string &nsp_dir);
static PickContext g_pick;  // (g_lock)

static void note_pick_context(const GameFind &f) {
    PickContext c;
    c.nsp = f.nsp[0] != '\0';
    c.plain = c.nsp && !game_package_needs_keys(f.nsp);
    c.update = f.update[0] != '\0';
    if (c.nsp) {
        std::string p = f.nsp;
        size_t slash = p.find_last_of("/\\");
        c.nsp_dir = slash == std::string::npos ? "." : p.substr(0, slash);
    }
    char label[32] = {};
    if (game_release_label(f.exefs, label, sizeof label)) c.version = label;
    if (c.nsp && !c.plain) c.key_file = find_prod_keys(c.nsp_dir);  // (a decrypted .dnsp / .dxci needs no keys: no drive scan)
    pthread_mutex_lock(&g_lock);
    g_pick = c;
    pthread_mutex_unlock(&g_lock);
}

// A supported game version (runtime/game_addresses/versions.h)? Logs which one.
static bool build_id_ok(const std::string &exefs) {
    char label[32];
    const char *v = game_release_label(exefs.c_str(), label, sizeof label);
    fprintf(stderr, "[launcher] game files: %s\n", v ? (std::string("version ") + v).c_str() : "an unsupported version");
    return v != NULL;
}

// progress (the overlay's bar): the romfs copy (bytes)
static std::atomic<unsigned long long> g_done, g_total;
// The bar: copying is the first tenth, building the game code (runtime/gamebuild.c) the rest
static unsigned long long g_phase_base;
static std::atomic<float> g_build_frac{-1};  // -1: not building
static std::atomic<bool> g_cancel_build{false};
static bool build_cancelled(void) { return g_cancel_build.load(); }
static bool g_copy_skipped;                  // (only the game code to build: the bar is all of that)
static bool g_auto_update;                   // started by itself: game files there, game code from an older version
static void setup_progress(uint64_t done, uint64_t) { g_done = g_phase_base + done; }
static void build_progress(double f, const char *step) {
    g_build_frac = (float)f;
    static const char *last;
    if (step != last) last = step, set_job(step);
}
// Shader preparation, after the game files are ready (runtime/nvn/shader_prep.h): its own bar, and Skip
static std::atomic<float> g_prep_frac{-1};  // -1: not preparing
static volatile int g_prep_skip;
static bool g_prep_skip_ask;  // Skip pressed: "are you sure?" in front of the bar (LARECOMP_LAUNCHER_SHOT=<f>:skipask)
static void prep_progress(int done, int total) { g_prep_frac = total ? (float)done / (float)total : 0.0f; }
static void prepare_shaders(bool background = false) {
    g_prep_skip = 0, g_prep_frac = 0;
    if (!background) set_job("Preparing shaders");
    shader_prep_run((g_root + "/romfs").c_str(), prep_progress, &g_prep_skip);
    g_prep_frac = -1;
}

// Every later start: the same preparation in the background as soon as the start screen is up (quick: the system's
// shader caches already hold the compiled code). Only a PLAY before it is done shows its bar (g_prep_wait).
static std::atomic<bool> g_bg_prep{false};
static bool g_prep_wait;
static void start_background_prep(void) {
    static bool started;  // (once per process: the prepared objects stay for later boots)
    if (started) return;
    started = true;
    g_bg_prep = true;
    pthread_t th;
    pthread_create(&th, NULL, [](void *) -> void * { prepare_shaders(true); g_bg_prep = false; return NULL; }, NULL);
    pthread_detach(th);
}
// Before the game files change (setup, delete): the background preparation stops reading them
static void stop_background_prep(void) {
    if (!g_bg_prep) return;
    g_prep_skip = 1;
    while (g_bg_prep) SDL_Delay(5);
}

static float extract_progress(void) {
    if (float p = g_prep_frac; p >= 0) return p > 1 ? 1 : p;
    unsigned long long t = g_total, d = g_done;
    float b = g_build_frac, f = b >= 0 ? (g_copy_skipped ? b : 0.1f + 0.9f * b) : t ? 0.1f * (float)((double)d / (double)t) : 0;
    return f < 0 ? 0 : f > 0.99f ? 0.99f : f;
}

// Builds the game code from the copied files (a few minutes); false = failed (the job line says so)
int build_jobs(void);  // build_page.mm: Compiler jobs from build-params.txt (this machine's threads by default)
static bool build_game_code(void) {
    // The build takes the defaults this app was built for; gamebuild_run logs generator, compiler and jobs.
    GameBuildOpts o = {0};
    o.progress = build_progress;
    o.cancelled = build_cancelled;
    o.jobs = build_jobs();
    char why[512] = "";
    g_build_frac = 0;
    bool ok = gamebuild_run(g_root.c_str(), &o, why, sizeof why);
    if (!ok) {
        fprintf(stderr, "[launcher] game code: %s\n", why);
        if (g_cancel_build) set_job("Compilation cancelled. Completed files are kept.");
        else if (gamebuild_cfg_stopped())
            set_job("The game code didn't build", true,
                    "The tool that builds the game code was stopped by Windows security settings (Control Flow Guard). "
                    "If you changed Control flow guard in Exploit protection, set it back to the default and try again. "
                    "If it keeps happening, report it on GitHub.");
        else set_failure(FAIL_BUILD, -1, why[0] ? why : NULL);  // the step and the compiler's first error, not "Build failed"
    }
    return ok;
}

// The extractor's log's last non-empty line (the failure reason for the job line)
static void last_log_line(const char *path, char *out, size_t n) {
    out[0] = 0;
    FILE *f = fopen(path, "rb");
    if (!f) return;
    char buf[1024];
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, sz > 900 ? sz - 900 : 0, SEEK_SET);
    size_t got = fread(buf, 1, sizeof buf - 1, f);
    buf[got] = 0;
    fclose(f);
    char *best = NULL;
    for (char *s = buf, *e; (e = strchr(s, '\n')); s = e + 1) {
        *e = 0;
        if (e > s && e[-1] == '\r') e[-1] = 0;  // (Windows log)
        if (*s) best = s;
    }
    if (!best && *buf) best = buf;  // (a last line without a newline)
    if (best) snprintf(out, n, "%s", best);
}

// ------------------------------------------------------------------ prod.keys search
// A real prod.keys is a text file of "name = hex" lines that has header_key in it; this rejects empty or unrelated files of that name.
static bool looks_like_prod_keys(const std::string &p) {
    FILE *f = fopen(p.c_str(), "rb");
    if (!f) return false;
    static char buf[1 << 20];  // (a real one is ~20 KB; only the first MB is read)
    size_t n = fread(buf, 1, sizeof buf - 1, f);
    fclose(f);
    buf[n] = 0;
    return strstr(buf, "header_key") != NULL;
}

// Walks dir (depth levels down) for a prod.keys, giving up after *budget directory reads so a huge drive can't stall the launcher.
static bool scan_for_keys(const std::string &dir, int depth, int *budget, std::string *out) {
    if (*budget <= 0) return false;
    DIR *d = opendir(dir.c_str());
    if (!d) return false;
    --*budget;
    std::vector<std::string> subs;
    while (struct dirent *e = readdir(d)) {
        if (e->d_name[0] == '.') continue;
        std::string p = dir + "/" + e->d_name;
        if (strcasecmp(e->d_name, "prod.keys") == 0 && looks_like_prod_keys(p)) { *out = p; closedir(d); return true; }
        if (depth > 0) subs.push_back(p);
    }
    closedir(d);
    for (const std::string &s : subs) {
        struct stat st;
        if (stat(s.c_str(), &st) == 0 && S_ISDIR(st.st_mode) && scan_for_keys(s, depth - 1, budget, out)) return true;
    }
    return false;
}

// Finds the user's own prod.keys on this PC (nothing is bundled): first the exact places it is normally kept (next to the
// package, the data root, Lockpick_RCM's and the Switch emulators' folders), then a bounded search of the user's folders.
// Returns "" if none is found. shortcut: the search stops after ~4000 directory reads and 4 levels, so a key buried deeper
// or on another drive is missed; the user then puts it next to the .nsp.
static std::string find_prod_keys(const std::string &nsp_dir) {
    const char *home = getenv("HOME"), *prof = getenv("USERPROFILE"), *appdata = getenv("APPDATA");
    std::vector<std::string> cand = {nsp_dir + "/prod.keys", nsp_dir + "/../prod.keys", g_root + "/prod.keys"};
    std::vector<std::string> homes;
    for (const char *h : {home, prof}) if (h && std::find(homes.begin(), homes.end(), h) == homes.end()) homes.push_back(h);
    for (const std::string &h : homes) {
        cand.push_back(h + "/.switch/prod.keys");
        for (const char *s : {"/.local/share/yuzu/keys", "/.local/share/eden/keys", "/.config/Ryujinx/system",
                              "/Library/Application Support/Ryujinx/system"})
            cand.push_back(h + s + std::string("/prod.keys"));
    }
    if (appdata) for (const char *s : {"/yuzu/keys", "/eden/keys", "/suyu/keys", "/Ryujinx/system"})
        cand.push_back(std::string(appdata) + s + "/prod.keys");
    for (const std::string &k : cand)
        if (file_exists(k) && looks_like_prod_keys(k)) return k;

    int budget = 4000;
    std::string found;
    if (scan_for_keys(nsp_dir, 4, &budget, &found)) return found;
    for (const std::string &h : homes) {
        for (const char *s : {"/Downloads", "/Desktop", "/Documents", "/Switch", "/Games"})
            if (scan_for_keys(h + s, 4, &budget, &found)) return found;
        if (scan_for_keys(h, 1, &budget, &found)) return found;  // (the home folder itself, one level: AppData etc. are huge)
    }
    return "";
}

// Which extra fields apply to this pick: an NSP package needs a key file; its 1.0.1 update is optional,
// and hidden when found with the package or already chosen. An exefs/romfs folder needs neither field.
static bool picked_nsp_package() {
    pthread_mutex_lock(&g_lock);
    bool nsp = g_pick.nsp;
    pthread_mutex_unlock(&g_lock);
    return nsp;
}

// A package that is still encrypted needs prod.keys; a decrypted .dnsp / .dxci does not (its row stays hidden).
static bool picked_needs_keys() {
    pthread_mutex_lock(&g_lock);
    bool needs = g_pick.nsp && !g_pick.plain;
    pthread_mutex_unlock(&g_lock);
    return needs;
}

static bool picked_plain_package() {
    pthread_mutex_lock(&g_lock);
    bool plain = g_pick.plain;
    pthread_mutex_unlock(&g_lock);
    return plain;
}

static bool update_field_applies() {
    pthread_mutex_lock(&g_lock);
    bool applies = g_pick.nsp && !g_pick.update;  // (stays visible after a choice, to show and change it)
    pthread_mutex_unlock(&g_lock);
    return applies;
}

// The chosen key wins; otherwise what picked() found near the package. Drawing only reads.
static std::string detected_key_file() {
    pthread_mutex_lock(&g_lock);
    std::string chosen = g_keys_pick, found = g_pick.key_file;
    bool nsp = g_pick.nsp;
    pthread_mutex_unlock(&g_lock);
    if (!nsp) return "";
    if (!chosen.empty() && looks_like_prod_keys(chosen)) return chosen;
    return found;
}

// What the picked files already are: the exefs build id, or the NSP plus its optional update.
static std::string detected_game_version() {
    pthread_mutex_lock(&g_lock);
    PickContext c = g_pick;
    bool update_chosen = !g_update_pick.empty();
    pthread_mutex_unlock(&g_lock);
    if (!c.version.empty()) return c.version;
    if (c.nsp && (c.update || update_chosen)) return "1.0.1";  // (an NSP alone: version not detected)
    return "";
}

// A picked .nsp, .xci or .nup (the game package: a cartridge image's secure partition holds the same NCAs a .nsp does):
// extracted in place by the Rust extractor (builder/crates/extractor, shipped as the skywardextract helper; a source
// checkout finds it under build/helper or builder/target/release) straight into extracted/ -- exefs/ + romfs.bin, the
// layout runtime/services/fs.c serves. The 1.0.1 update package (a .nsp), if there, is applied over the base (the extractor
// merges its BKTR patch with the base's RomFS, no external tool). Needs
// the console's prod.keys: next to the package, in its parent folder, or already in the data root.
static bool extract_nsp(const std::string &nsp, const std::string &update) {
    size_t slash = nsp.find_last_of("/\\");
    std::string dir = slash == std::string::npos ? std::string(".") : nsp.substr(0, slash);
    std::string keys;
    pthread_mutex_lock(&g_lock);
    keys = g_keys_pick;
    pthread_mutex_unlock(&g_lock);
    if (!keys.empty() && !looks_like_prod_keys(keys)) {  // (chosen, then moved or emptied)
        fprintf(stderr, "[launcher] chosen prod.keys is gone or invalid: %s\n", keys.c_str());
        keys.clear();
    }
    const bool plain = !game_package_needs_keys(nsp.c_str());  // a decrypted dump: prod.keys is used only if there is one (an encrypted update may need it)
    if (keys.empty() && !plain) keys = find_prod_keys(dir);
    if (keys.empty() && !plain) {
        fprintf(stderr, "[launcher] no prod.keys found (looked next to %s, in the data folder, in yuzu/Eden/Ryujinx/Lockpick folders and under the home folder)\n", nsp.c_str());
        set_job("The game package can't be opened without prod.keys", true,
                "A .nsp or .xci is encrypted with your Switch's own keys, kept in a file named prod.keys, and SkywardRecomp found none "
                "on this PC. Dump it from your own console with Lockpick_RCM, then choose it in the \"prod.keys\" row of this window, "
                "or put it in the same folder as the package. Not needed for a decrypted .dnsp/.dxci, a .nup, or if you have the "
                "extracted exefs and romfs folders.");
        return false;
    }
    char helper[1100];
    const char *argv[12];
    int n = 0;
    if (rt_resource("skywardextract/skywardextract" PLAT_EXE_SUFFIX, NULL, helper, sizeof helper) ||
        rt_resource(NULL, "build/helper/skywardextract/skywardextract" PLAT_EXE_SUFFIX, helper, sizeof helper) ||
        rt_resource(NULL, "builder/target/release/skywardextract" PLAT_EXE_SUFFIX, helper, sizeof helper)) {
        argv[n++] = helper;
    } else {
        set_job("The extractor is missing", true,
                "The skywardextract helper wasn't found next to the app. It is built with the app (make extract-helper builds it alone); rebuild with make.");
        return false;
    }
    fprintf(stderr, "[launcher] extractor: %s\n", argv[0]);
    static std::string a_base, a_keys, a_work;  // (the arguments outlive the spawn)
    static std::string a_update;
    a_update = update;
    a_base = nsp, a_keys = keys, a_work = ".";  // (cwd is the data root; the extractor appends 'extracted' itself, so passing g_root nested it as extracted/extracted)
    argv[n++] = "--base", argv[n++] = a_base.c_str();
    if (!a_update.empty()) argv[n++] = "--update", argv[n++] = a_update.c_str();
    if (!a_keys.empty()) argv[n++] = "--keys", argv[n++] = a_keys.c_str();
    argv[n++] = "--work", argv[n++] = a_work.c_str();
    argv[n++] = "--flat", argv[n] = NULL;
    rt_remove_game_files(g_root.c_str());  // (an earlier or interrupted setup's)
    game_files_changed();
    mkdir(g_root.c_str(), 0755);
    std::string log = "extract.log";  // (data-root level, outside extracted/ so the extractor's rmtree of a stale base_out can't hit the open log file)
    set_job("Extracting the game from " + nsp.substr(slash == std::string::npos ? 0 : slash + 1) +
            " (this can take several minutes)");
    g_total = 0, g_done = 0;
    fprintf(stderr, "[launcher] extracting %s (keys: %s)\n", nsp.c_str(), keys.c_str());
    PlatProc p = plat_spawn(argv, log.c_str(), false);
    if (!p) { set_job("The extractor didn't start", true, "See extract.log next to the game files."); return false; }
    int r = plat_proc_wait(p, true);
    // (an .nsp / .xci comes out as exefs/ + romfs.bin; a .nup, which is unencrypted trees, as exefs/ + a romfs/ folder, the layout of an unpacked dump)
    struct stat romfs_dir_st;
    const bool have_romfs = file_exists(g_root + "/romfs.bin") ||
                            (stat((g_root + "/romfs").c_str(), &romfs_dir_st) == 0 && S_ISDIR(romfs_dir_st.st_mode));
    if (r != 0 || !file_exists(g_root + "/exefs/main") || !have_romfs) {
        char why[256];
        last_log_line(log.c_str(), why, sizeof why);
        fprintf(stderr, "[launcher] extractor exit %d, last line: %s (see %s/extract.log)\n", r, why, g_root.c_str());
        set_job("The game package didn't extract", true,
                std::string(why[0] ? why : "The extractor stopped without saying why.") +
                " The package was " + nsp + (update.empty() ? "" : ", with the update " + update) +
                (keys.empty() ? ", read as a decrypted package (no prod.keys)" : ", opened with " + keys) +
                ". Is it the base game 1.0.0 (not DLC), and the update, if any, the 1.0.1 one for it? " +
                (keys.empty() ? "If the package is really encrypted, give it its prod.keys (or use a decrypted dump). "
                              : "Also, is prod.keys from a console whose firmware is as new as the game's? ") +
                "The full log is extract.log in the "
                "data folder; if it keeps happening, report it on GitHub with that file.");
        return false;
    }
    return true;
}

// extracted/ already holds this package's files (same .nsp name and size, update or not, a romfs.bin of the full size):
// extraction rewrites 7+ GB, so it isn't done again. A different package, an interrupted run or damaged files fail it.
static bool extraction_kept(const std::string &nsp, const std::string &update) {
    if (!check_copied_files(g_root).empty() || !file_exists(g_root + "/romfs.bin")) return false;
    auto text = [](const std::string &path) {
        std::string t;
        if (FILE *f = fopen(path.c_str(), "rb")) {
            char b[8192];
            size_t n;
            while ((n = fread(b, 1, sizeof b, f)) > 0) t.append(b, n);
            fclose(f);
        }
        return t;
    };
    const std::string &pkg = update.empty() ? nsp : update;  // (the manifest names the package extracted last)
    struct stat ps, rs;
    if (stat(pkg.c_str(), &ps) != 0 || stat((g_root + "/romfs.bin").c_str(), &rs) != 0) return false;
    size_t slash = pkg.find_last_of("/\\");
    std::string name = slash == std::string::npos ? pkg : pkg.substr(slash + 1);
    std::string manifest = text(g_root + "/extraction-manifest.json"), index = text(g_root + "/index.json");
    bool ok = !manifest.empty() && !index.empty() &&
              extraction_current(manifest.c_str(), index.c_str(), (unsigned long long)rs.st_size, name.c_str(),
                                 (unsigned long long)ps.st_size, !update.empty());
    fprintf(stderr, "[launcher] extracted game files for %s: %s\n", name.c_str(),
            ok ? "up to date, kept" : "missing or different, extracting");
    return ok;
}

static void *extract_thread(void *) {
    stop_background_prep();
    std::string src;
    pthread_mutex_lock(&g_lock);
    src = g_src;
    pthread_mutex_unlock(&g_lock);
    g_cancel_build = false;
    g_done = 0, g_total = 0, g_phase_base = 0, g_build_frac = -1, g_copy_skipped = false;
    game_files_changed();
    std::string exefs, romfs, nsp, update, found_text;
    bool unusable = false, image = false;  // (unusable: game packages rather than its files; image: romfs is a romfs.bin)
    if (src.empty() && check_copied_files(g_root).empty()) {  // copied already (an update needs new game code)
        g_copy_skipped = true;
        if (!build_game_code()) goto done;
        goto check;
    }
    set_job("Looking for the game files...");
    {
        GameFind *f = new GameFind;
        find_game(src, *f, &found_text);
        exefs = f->exefs, romfs = f->romfs, nsp = f->nsp, update = f->update, unusable = f->unusable;
        delete f;
    }
    if (update.empty()) {  // (none next to the base game: the one the player chose, if any)
        pthread_mutex_lock(&g_lock);
        update = g_update_pick;
        pthread_mutex_unlock(&g_lock);
    }
    if ((exefs.empty() || romfs.empty()) && nsp.empty()) {
        set_failure(unusable ? FAIL_UNUSABLE : FAIL_NOT_FOUND, -1, found_text.c_str());
        goto done;
    }
    if (!nsp.empty() && (exefs.empty() || romfs.empty())) {  // a game package: extract it in place
        if (!extraction_kept(nsp, update) && !extract_nsp(nsp, update)) goto done;
        if (!build_id_ok(g_root + "/exefs")) { set_failure(FAIL_VERSION); goto done; }
        g_copy_skipped = true;  // (nothing was copied: the build's bar is the whole progress)
        pthread_mutex_lock(&g_lock);
        g_src.clear();
        pthread_mutex_unlock(&g_lock);
        if (!build_game_code()) goto done;
        goto check;
    }
    if (!build_id_ok(exefs)) { set_failure(FAIL_VERSION); goto done; }
    // an earlier .nsp setup's romfs.bin (+ index.json): copied as it is, served whole (issue #30)
    image = romfs.size() >= 10 && romfs.compare(romfs.size() - 10, 10, "/romfs.bin") == 0;
    if (int want = image ? 0 : game_romfs_files(game_version_of_main((exefs + "/main").c_str()))) {
        if (int have = count_files(romfs); have < want) {  // (an incomplete copy: refused before copying it)
            fprintf(stderr, "[launcher] %s: %d of %d romfs files\n", romfs.c_str(), have, want);
            set_failure(FAIL_MISSING, have, NULL, want);
            goto done;
        }
    }
    {
        // (the picked folder can't be SkywardRecomp's own copy: setting up again deletes that first)
        char a[4096], b[4096];
        mkdir(g_root.c_str(), 0755);
        if (realpath(exefs.c_str(), a) && realpath(g_root.c_str(), b) && !strncmp(a, b, strlen(b)) &&
            (a[strlen(b)] == '/' || a[strlen(b)] == '\\' || !a[strlen(b)])) {
            set_failure(FAIL_NOT_FOUND);
            goto done;
        }
        rt_remove_game_files(g_root.c_str());  // (an earlier or interrupted setup's; removes the folder too)
        game_files_changed();
        mkdir(g_root.c_str(), 0755);
        struct stat ist;
        unsigned long long rbytes = image ? (stat(romfs.c_str(), &ist) == 0 ? (unsigned long long)ist.st_size : 0)
                                          : romfs_dir_bytes(romfs.c_str());
        g_total = rbytes;
        set_job("Copying the game files...");
        std::string index = romfs.substr(0, romfs.size() - strlen("romfs.bin")) + "index.json";
        if (!romfs_copy_tree(exefs.c_str(), (g_root + "/exefs").c_str(), NULL) ||
            (image ? !romfs_copy_file(index.c_str(), (g_root + "/index.json").c_str(), NULL) ||
                         !romfs_copy_file(romfs.c_str(), (g_root + "/romfs.bin").c_str(), setup_progress)
                   : !romfs_copy_tree(romfs.c_str(), (g_root + "/romfs").c_str(), setup_progress))) {
            set_failure(FAIL_COPY);
            goto done;
        }
        g_phase_base = rbytes, g_done = rbytes;
        // Retrying a cancelled compilation must use the copied files and their cache.
        pthread_mutex_lock(&g_lock);
        g_src.clear();
        pthread_mutex_unlock(&g_lock);
        if (!build_game_code()) goto done;
    }
check:
    {
        game_files_changed();
        std::string why = check_game_files(g_root);
        if (why.empty() && !g_headless) prepare_shaders();  // (the GPU device is up: the start screen draws with it)
        if (why.empty() && files_changed(g_root)) set_job(CHANGED_HEAD, true, CHANGED_HINT);  // (playable all the same)
        else if (why.empty()) set_job("Game files ready.");
        else if (why.find("version") != std::string::npos) set_failure(FAIL_VERSION);
        else if (why == "Game code not built yet") set_failure(FAIL_BUILD);  // (not missing files)
        else set_failure(FAIL_MISSING, g_romfs_count, NULL, romfs_want(g_root));
    }
done:
    pthread_mutex_lock(&g_lock);
    g_busy = false;
    pthread_mutex_unlock(&g_lock);
    return NULL;
}
// The game files copied already: only the game code built again (an update, Rebuild game code), with the bar
static void start_game_code_update(void) {
    pthread_mutex_lock(&g_lock);
    g_src.clear();
    g_busy = true;
    pthread_mutex_unlock(&g_lock);
    g_auto_update = true;
    pthread_t th;
    pthread_create(&th, NULL, extract_thread, NULL);
    pthread_detach(th);
}

// The Randomizer page installed a seed (a game code mod): build the game code for it now, with the start screen's progress page,
// instead of making the player find the Build page. The loop below takes the request.
static bool g_build_req, g_play_req;
extern "C" void randomizer_tick(void);  // randomizer.mm: a game being made goes on whatever page is open
extern "C" bool launcher_request_game_code_build(void) {
    if (g_busy || !gamebuild_available()) return false;
    g_build_req = true;
    return true;
}

// Play on the Randomizer page. The loop below takes the request.
extern "C" bool launcher_request_play(void) {
    if (g_busy || !g_setup_status.empty()) return false;
    return g_play_req = true;
}

// RecompLauncher's setup step (main.c --prepare): the start screen's setup without a window. game: the player's copy
// (a folder with the game files, or a base .nsp/.xci; NULL: the game files already set up, only the game code built again,
// e.g. after an update); keys: their prod.keys (NULL: next to the package, as on the start screen). Progress as
// "progress <0..1> <step>" lines on out. 0: ready to play; 1: it failed (why on out, details in the log); 2: no copy
// given and none set up.
extern "C" int launcher_prepare(const char *root, const char *game, const char *keys, FILE *out) {
    g_root = root;
    settings_load();  // (the headless setup follows the saved settings, e.g. the CPU baseline)
    g_src = game ? game : "";
    g_keys_pick = keys ? keys : "";
    g_headless = true;
    if (g_src.empty() && !check_copied_files(g_root).empty()) {
        fprintf(out, "No game files set up yet: pass your copy with --game <folder or .nsp/.xci/.nup>\n");
        fflush(out);
        return 2;
    }
    fprintf(stderr, "[launcher] prepare: %s (keys: %s)\n", g_src.empty() ? "the game files already set up" : g_src.c_str(),
            g_keys_pick.empty() ? "next to the package" : g_keys_pick.c_str());
    g_busy = true;
    pthread_t th;
    pthread_create(&th, NULL, extract_thread, NULL);
    std::string shown;
    int shown_pct = -1;
    for (bool busy = true; busy;) {
        SDL_Delay(250);
        pthread_mutex_lock(&g_lock);
        busy = g_busy;
        std::string job = g_job;
        bool failed = g_job_failed;
        pthread_mutex_unlock(&g_lock);
        int pct = (int)(extract_progress() * 100);
        if (!failed && !job.empty() && (job != shown || pct != shown_pct)) {
            fprintf(out, "progress %.2f %s\n", pct / 100.0, job.c_str());
            fflush(out);
            shown = job, shown_pct = pct;
        }
    }
    pthread_join(th, NULL);
    bool changed = g_job == CHANGED_HEAD;  // (playable all the same, as on the start screen)
    if (g_job_failed && !changed) {
        fprintf(out, "%s. %s\n", g_job.c_str(), g_job_hint.c_str());
        fflush(out);
        fprintf(stderr, "[launcher] prepare failed: %s. %s [%s]\n", g_job.c_str(), g_job_hint.c_str(), g_job_tech.c_str());
        return 1;
    }
    fprintf(out, "progress 1 %s\n", changed ? CHANGED_HEAD : "Game files ready");
    fflush(out);
    return 0;
}

// ------------------------------------------------------------------ folder dialog (SDL calls back on any thread)
// files NULL: no window could be shown (an empty list is a cancel). Linux shows it through the desktop's file chooser
// portal or zenity, and a desktop with neither (a bare window manager) has none: say so instead of Choose doing nothing.
static const char *const PICKER_FAILED = "Couldn't open a folder window";
static std::string picker_hint(const char *what) {
    std::string err = SDL_GetError();
    fprintf(stderr, "[launcher] %s window: %s\n", what, err.c_str());
#ifdef __linux__
    return std::string("SkywardRecomp opens the ") + what + " window through your desktop's file chooser "
           "(xdg-desktop-portal) or zenity. Install either one, then try again.";
#else
    return err;
#endif
}

static void SDLCALL picked(void *, const char *const *files, int) {
    if (!files) { set_job(PICKER_FAILED, true, picker_hint("folder")); return; }
    if (!files[0]) return;
    std::string found;  // game_find_describe(found): what the folder has and why
    bool base = false, update = false, keys = false, nsp = false;
    {
        GameFind *f = new GameFind;
        find_game(files[0], *f, &found);
        note_pick_context(*f);
        base = (f->exefs[0] && f->romfs[0]) || f->nsp[0] != 0;
        nsp = f->nsp[0] != 0;
        update = f->update[0] != 0;
        delete f;
    }
    keys = !find_prod_keys(files[0]).empty();
    pthread_mutex_lock(&g_lock);
    g_src = files[0];
    g_found = found;
    g_scan_base = base;
    g_scan_update = update;
    g_scan_keys = keys;
    g_scan_nsp = nsp;
    g_update_pick.clear(), g_keys_pick.clear();  // (a pick made for the earlier folder)
    g_copied_ok = -1;
    if (g_job == PICKER_FAILED) g_job.clear(), g_job_hint.clear(), g_job_failed = false;
    pthread_mutex_unlock(&g_lock);
}

// A chosen prod.keys: checked now, so a wrong file is refused here instead of failing the extraction later.
static void SDLCALL picked_keys(void *, const char *const *files, int) {
    if (!files) { set_job(PICKER_FAILED, true, picker_hint("file")); return; }
    if (!files[0]) return;
    if (!looks_like_prod_keys(files[0])) {
        set_job("That file isn't a prod.keys", true,
                "prod.keys is a text file of lines like \"header_key = ...\", dumped from your own console with Lockpick_RCM. "
                "Choose that file.");
        return;
    }
    pthread_mutex_lock(&g_lock);
    g_keys_pick = files[0];
    if (g_job_failed && g_job.find("prod.keys") != std::string::npos) g_job.clear(), g_job_hint.clear(), g_job_failed = false;
    pthread_mutex_unlock(&g_lock);
}

// A chosen update package: it must be the 1.0.1 update (a .nsp that says so), refused here with its reason otherwise.
static void SDLCALL picked_update(void *, const char *const *files, int) {
    if (!files) { set_job(PICKER_FAILED, true, picker_hint("file")); return; }
    if (!files[0]) return;
    char why[200] = "";
    if (game_nsp_classify(files[0], why, sizeof why) != GAME_NSP_UPDATE) {
        set_job("That isn't the 1.0.1 update package", true,
                std::string(why[0] ? std::string(why) + " " : "") +
                "Choose the update .nsp of Skyward Sword HD (title id 01002DA013484800, \"[v65536]\"), or leave this empty "
                "if it's in the game files folder.");
        return;
    }
    pthread_mutex_lock(&g_lock);
    g_update_pick = files[0];
    if (g_job_failed && g_job.find("update package") != std::string::npos) g_job.clear(), g_job_hint.clear(), g_job_failed = false;
    pthread_mutex_unlock(&g_lock);
}

// ------------------------------------------------------------------ OneDrive (Windows)
// A data root inside a OneDrive folder uploads every game file to the player's OneDrive: a warning on the start screen
// with roughly how much, and Choose another folder (the Data folder's Change...: move the data there) or Keep here
// (settings.onedrive_kept). Checked once per launch on the current data root (plat_onedrive_synced); the
// size in the background: the data root's own once set up, before that the picked game files (or a typical copy) plus
// what the setup adds. LARECOMP_TEST_ONEDRIVE=1 (test): shown on any system.
#define GAME_FILES_GB 6.3   // exefs + romfs, as players bring them
#define SETUP_ADDS_GB 0.4   // the built game code and its kept pieces (0.23, a beta_5 setup), shader caches
static int g_onedrive = -1;                // -1: not checked yet
static std::atomic<double> g_od_gb{-1};    // the estimate (-1: not known yet)
static std::atomic<int> g_od_job;
static std::string g_od_for = "\x02";      // what the estimate is for: "" set up, "\x01" nothing picked, else the folder

static void *onedrive_size_thread(void *arg) {
    std::string *src = (std::string *)arg;
    int job = g_od_job;
    double gb;
    if (src->empty()) gb = rt_tree_size(rt_data_root()) / 1e9;
    else {
        GameFind *f = new GameFind;
        if (*src != "\x01") game_find(src->c_str(), exefs_supported, f);
        std::string exefs = f->exefs, romfs = f->romfs, nsp = f->nsp;
        delete f;
        if (!nsp.empty()) {  // (a game package: the extraction writes about its own size)
            struct stat st;
            gb = (stat(nsp.c_str(), &st) == 0 ? (double)st.st_size * 1.05 / 1e9 : GAME_FILES_GB) + SETUP_ADDS_GB;
        } else {
            gb = (exefs.empty() || romfs.empty() ? GAME_FILES_GB
                                                 : (rt_tree_size(exefs.c_str()) + rt_tree_size(romfs.c_str())) / 1e9)
                 + SETUP_ADDS_GB;
        }
    }
    if (job == g_od_job) g_od_gb = gb;
    delete src;
    return NULL;
}

// The warning, w wide at the cursor (the start screen's upper right; before the setup, under the Game Files rows).
// 1: Keep here pressed, 2: Choose another folder (offered when the data folder can be changed and nothing is running)
static int onedrive_notice(float s, float w, bool ready) {
    std::string src;
    pthread_mutex_lock(&g_lock);
    src = ready ? "" : g_src.empty() ? "\x01" : g_src;
    pthread_mutex_unlock(&g_lock);
    if (src != g_od_for) {  // (set up, or another folder picked: estimate again)
        g_od_for = src, g_od_job++;
        pthread_t th;
        if (pthread_create(&th, NULL, onedrive_size_thread, new std::string(src)) == 0) pthread_detach(th);
    }
    double gb = g_od_gb;
    if (gb < 0) return 0;
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_PANEL_DARK_V4(0.86f));
    ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 14 * s);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * s, 34 * s));
    ImGui::BeginChild("##onedrive", ImVec2(w, 0), ImGuiChildFlags_AlwaysUseWindowPadding | ImGuiChildFlags_AutoResizeY,
                      ImGuiWindowFlags_NavFlattened);
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();
    ImGui::PushTextWrapPos(0);
    ImGui::TextColored(PAL_WARN_V4, "!  This folder is synced by OneDrive");
    ImGui::TextColored(PAL_TEXT2_V4, "All game files (about %.0f GB) will be uploaded to your OneDrive.",
                       fmax(1.0, gb));
    ImGui::PopTextWrapPos();
    ImGui::Dummy(ImVec2(0, 4 * s));
    int r = 0;
    pthread_mutex_lock(&g_lock);
    bool busy = g_busy;
    pthread_mutex_unlock(&g_lock);
    if (!rt_data_root_fixed()) {
        ImGui::BeginDisabled(busy);
        if (ImGui::Button("Choose another folder")) r = 2;
        ImGui::EndDisabled();
        ImGui::SameLine();
    }
    if (ImGui::Button("Keep here")) r = 1;
    ImGui::EndChild();
    return r;
}
static void onedrive_keep(void) {
    g_settings.onedrive_kept = true;
    settings_save();
    fprintf(stderr, "[launcher] OneDrive warning: kept here\n");
}

// ------------------------------------------------------------------ the user's own Nintendo fonts (not shipped)
// runtime/hle/pl.c loads fonts/ first, else a close substitute of the requested language. Import copies recognized
// files only: the console's own names for the shared fonts (Standard, Chinese Simplified / its Ext, Chinese
// Traditional, Korean and NintendoExt).
static const char *FONT_STD[] = {"nintendo_udsg-r_std_003.bfttf", "nintendo_udsg-r_std_003.ttf",
                                 "nintendo_udsgr_std_003.ttf", "nintendo_udsgr_std_003.bfttf"};
static const char *FONT_LANG[] = {"nintendo_udsg-r_org_zh-cn_003.bfttf", "nintendo_udsg-r_org_zh-cn_003.ttf",
                                  "nintendo_udsg-r_ext_zh-cn_003.bfttf", "nintendo_udsg-r_ext_zh-cn_003.ttf",
                                  "nintendo_udjxh-db_zh-tw_003.bfttf", "nintendo_udjxh-db_zh-tw_003.ttf",
                                  "nintendo_udsg-r_ko_003.bfttf", "nintendo_udsg-r_ko_003.ttf"};
static const char *FONT_EXT[] = {"nintendo_ext_003.bfttf", "nintendo_ext_003.ttf"};
static std::vector<std::string> g_font_picks;
static std::string g_font_msg, g_font_err;  // (g_font_err: the file window couldn't open; from the dialog's thread)

static bool have_font(const char *const *names, int n) {
    for (int i = 0; i < n; i++)
        if (file_exists(std::string("fonts/") + names[i])) return true;
    return false;
}

static void SDLCALL picked_fonts(void *, const char *const *files, int) {
    std::string err = files ? "" : std::string("Couldn't open a file window. ") + picker_hint("file");
    pthread_mutex_lock(&g_lock);
    for (int i = 0; files && files[i]; i++) g_font_picks.push_back(files[i]);
    if (!files) g_font_err = err;
    pthread_mutex_unlock(&g_lock);
}

static void import_fonts() {
    pthread_mutex_lock(&g_lock);
    std::vector<std::string> picks;
    picks.swap(g_font_picks);
    if (!g_font_err.empty()) g_font_msg = g_font_err, g_font_err.clear();
    pthread_mutex_unlock(&g_lock);
    if (picks.empty()) return;
    mkdir("fonts", 0755);
    int ok = 0, skipped = 0;
    for (auto &src : picks) {
        std::string base = src.substr(src.find_last_of("/\\") + 1), low = base;  // (Windows paths use '\\' too)
        for (auto &c : low) c = (char)tolower(c);
        bool known = false;
        for (auto n : FONT_STD) known |= low == n;
        for (auto n : FONT_LANG) known |= low == n;
        for (auto n : FONT_EXT) known |= low == n;
        if (!known) { skipped++; continue; }
        FILE *in = fopen(src.c_str(), "rb"), *out = fopen(("fonts/" + low).c_str(), "wb");
        if (in && out) {
            char buf[65536];
            size_t n;
            while ((n = fread(buf, 1, sizeof buf, in)) > 0) fwrite(buf, 1, n, out);
            ok++;
        }
        if (in) fclose(in);
        if (out) fclose(out);
    }
    g_font_msg = std::to_string(ok) + " font file(s) imported" + (skipped ? ", " + std::to_string(skipped) + " not recognized" : "") +
                 ". Used from the next game start.";
}

static void remove_fonts() {
    for (auto n : FONT_STD) unlink((std::string("fonts/") + n).c_str());
    for (auto n : FONT_LANG) unlink((std::string("fonts/") + n).c_str());
    for (auto n : FONT_EXT) unlink((std::string("fonts/") + n).c_str());
    g_font_msg = "Imported fonts removed: the substitute fonts are used.";
}

// ------------------------------------------------------------------ background: a title movie frame
#ifdef __APPLE__
static id<MTLTexture> g_bg;
#define BG_TEXID ((ImTextureID)(__bridge void *)g_bg)
#define ART_TEXID ((ImTextureID)(__bridge void *)g_art)
typedef id<MTLDevice> GpuDevice;
#else
static uint64_t g_bg;  // ImGui texture id (Vulkan descriptor set)
#define BG_TEXID ((ImTextureID)g_bg)
#define ART_TEXID ((ImTextureID)g_art)
typedef void *GpuDevice;
#endif
static int g_bg_w, g_bg_h;
// The user's own picture (launcher.jpg / launcher.png in the data folder; nothing is bundled): behind the start screen instead
// of the title movie frame, and behind the setup page.
static decltype(g_bg) g_art;
static int g_art_w, g_art_h;
// Render device kept for the Mods page's preview thumbnails, which are decoded and uploaded lazily on the render
// thread the first time their row is drawn (see mods_tab_draw). Unused on the in-game menu path.
static GpuDevice g_ui_dev;

// The first frame at or after `at` seconds of a video, or a picture (at <= 0), as a texture.
static void load_frame(GpuDevice dev, const std::string &path, double at, decltype(g_bg) &tex, int &tw, int &th, int max_w = 2560) {
    AVFormatContext *fmt = NULL;
    if (avformat_open_input(&fmt, path.c_str(), NULL, NULL) < 0) return;
    int si = av_find_best_stream(fmt, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (si >= 0 && avformat_find_stream_info(fmt, NULL) >= 0) {
        AVStream *st = fmt->streams[si];
        const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
        AVCodecContext *cc = avcodec_alloc_context3(codec);
        avcodec_parameters_to_context(cc, st->codecpar);
        if (codec && avcodec_open2(cc, codec, NULL) == 0) {
            AVPacket *pkt = av_packet_alloc();
            AVFrame *fr = av_frame_alloc();
            int64_t want = (int64_t)(at / av_q2d(st->time_base));
            if (at > 0) av_seek_frame(fmt, si, want, AVSEEK_FLAG_BACKWARD);
            bool got = false;
            while (!got && av_read_frame(fmt, pkt) >= 0) {
                if (pkt->stream_index == si && avcodec_send_packet(cc, pkt) == 0)
                    while (avcodec_receive_frame(cc, fr) == 0)
                        if (at <= 0 || fr->best_effort_timestamp >= want) { got = true; break; }
                av_packet_unref(pkt);
            }
            if (got) {
                // a big picture is shrunk while converting: the window never shows more than ~2560 px of it, and the
                // pixels (CPU copy, then the texture) cost RAM for nothing
                int w = fr->width, h = fr->height;
                if (w > max_w) h = (int)((int64_t)h * max_w / w), w = max_w;
                std::vector<uint8_t> rgba((size_t)w * h * 4);
                SwsContext *sws = sws_getContext(fr->width, fr->height, (AVPixelFormat)fr->format, w, h, AV_PIX_FMT_RGBA, w < fr->width ? SWS_AREA : SWS_BILINEAR, NULL, NULL, NULL);
                uint8_t *dst[1] = {rgba.data()};
                int dst_ls[1] = {w * 4};
                sws_scale(sws, fr->data, fr->linesize, 0, fr->height, dst, dst_ls);
                sws_freeContext(sws);
#ifdef __APPLE__
                MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                              width:w height:h mipmapped:NO];
                tex = [dev newTextureWithDescriptor:td];
                [tex replaceRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:0 withBytes:rgba.data() bytesPerRow:w * 4];
#else
                (void)dev;
                tex = vk_imgui_texture_rgba(rgba.data(), w, h);
#endif
                tw = w, th = h;
            }
            av_frame_free(&fr);
            av_packet_free(&pkt);
        }
        avcodec_free_context(&cc);
    }
    avformat_close_input(&fmt);
}

static void load_background(GpuDevice dev) {
    // SS's opening movie (the LA movie/title.webm does not exist here); 8 s in: past the fade-in from black, a lit scene
    load_frame(dev, g_root + "/romfs/THP/Demo01_01.webm", 8.0, g_bg, g_bg_w, g_bg_h);
}

static void load_art(GpuDevice dev) {
    for (const char *n : {"/launcher.jpg", "/launcher.png"}) {
        std::string p = std::string(rt_data_root()) + n;
        if (file_exists(p)) load_frame(dev, p, 0, g_art, g_art_w, g_art_h);
        if (g_art) return; // user's own picture wins over the bundled art
    }
    if (!g_art) {
        // Bundled Skyward Sword art is the default background. Decode it through
        // the same ffmpeg path as user art, using a short-lived file in data root.
        const std::string p = std::string(rt_data_root()) + "/launcher_backdrop.jpg";
        if (FILE *f = fopen(p.c_str(), "wb")) {
            fwrite(kLauncherBackdropJpg, 1, sizeof(kLauncherBackdropJpg), f);
            fclose(f);
            load_frame(dev, p, 0, g_art, g_art_w, g_art_h);
            remove(p.c_str());
        }
    }
}

// ------------------------------------------------------------------ screen
static ImFont *g_font_title, *g_font_menu, *g_font_small, *g_font_big, *g_font_busy;
enum Page { MAIN, SETTINGS, SETUP };  // SETTINGS: the shell (in-game menu pages, Game Files, Build); SETUP: a refocus token
static int g_refocus = MAIN;  // back on the main page: select the item of the page we came from (controllers)
static bool g_files_req;  // the next Settings draw opens the shell's Game Files page

// A picture file as a texture for the Mods page (mods_page.mm), at most max_w wide. It stays here: load_frame is this
// file's decoder, and on macOS the texture needs this file's device.
#ifdef __APPLE__
static std::vector<decltype(g_bg)> g_ui_pictures;  // (ImGui keeps no reference: these do)
#endif
ImTextureID ui_load_picture(const char *path, int max_w, int *w, int *h) {
    decltype(g_bg) tex{};
#ifdef __APPLE__
    if (!g_ui_dev) return 0;  // (Vulkan uploads through the global context and needs no device)
#endif
    load_frame(g_ui_dev, path, 0, tex, *w, *h, max_w);
#ifdef __APPLE__
    if (tex) g_ui_pictures.push_back(tex);
    return (ImTextureID)(__bridge void *)tex;
#else
    return (ImTextureID)tex;
#endif
}

static bool g_mods_in_game;  // the in-game menu is open; set by menu.mm
void mods_set_in_game(bool in_game) { g_mods_in_game = in_game; }

// Controls tab, HD Rumble setup (controls_ui.mm): a new process picks up the RenHDrum library that was just installed.
// Only on the start screen: in game, a restart would drop the running game (Quit to Start Screen first).
extern "C" bool launcher_restart_available(void) { return !g_mods_in_game; }
extern "C" bool launcher_restart(void) {  // false: it didn't restart (on success this process is replaced / ends)
    if (g_mods_in_game) return false;
    stop_background_prep();
    settings_save();
    hd_rumble_shutdown();
    fprintf(stderr, "[launcher] restarting (RenHDrum installed)\n");
    rt_paths_restart();
    return false;
}
static bool g_menu_small;  // sub pages: buttons in the small font
bool menu_tabs_draw(float scale, ImFont *font, ImFont *font_big, ImFont *font_caption, bool in_game, void (*prelaunch)(float), void (*save_data)(float), void (*files)(float));  // menu.mm
void menu_tabs_focus(bool first_tab);
void menu_tabs_focus_tab(int id);
extern int g_tab_request_ext;
extern "C" void menu_apply_window_requests(void *sdl_window);
extern "C" void input_cursor_event(const SDL_Event *e);  // runtime/hle/input.c
extern "C" bool input_cursor_hidden(void);
extern "C" int g_start_screen;  // runtime/hle/warp.c: the start screen is up (no game loaded: don't read its memory)
static float g_menu_gap = 0.35f;  // space under each item, in line heights

// The download finished and the update is prepared (issue #55): ask for the restart. Later dismisses the
// prompt for this install; the UPDATE pill stays as the restart reminder.
static void update_restart_prompt(float s) {
    int st = g_install_state.load();
    bool due = ((st == UIS_READY || st == UIS_INSTALLED) && !g_restart_dismissed.load()) || g_update_test;
    static bool was_due;  // (open on the edge only: an Esc-closed prompt stays closed, the pill is the reminder)
    if (due && !was_due) ImGui::OpenPopup("##updaterestart");
    was_due = due;
    g_update_test = false;
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    ImGui::SetNextWindowPos(ImVec2(ds.x * 0.5f, ds.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
    ImGui::SetNextWindowSize(ImVec2(fminf(ds.x * 0.8f, 560 * s), 0));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * s, 34 * s));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowRounding, 7 * s);
    ImGui::PushStyleColor(ImGuiCol_PopupBg, PAL_PANEL_V4);
    bool open = ImGui::BeginPopupModal("##updaterestart", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize |
                                       ImGuiWindowFlags_NoMove | ImGuiWindowFlags_AlwaysAutoResize);
    ImGui::PopStyleColor();
    ImGui::PopStyleVar(2);
    if (open) {
        std::string tag;
        pthread_mutex_lock(&g_update_lock);
        tag = g_update_tag;
        pthread_mutex_unlock(&g_update_lock);
        ImGui::PushTextWrapPos(0);
        ImGui::TextUnformatted("Update ready");
        ImGui::Spacing();
#if defined(_WIN32)
        ImGui::TextDisabled("%s is downloaded and checked. Restart now to install it and reopen with the new version. "
                            "Your saves and game files stay put.", tag_label(tag, false).c_str());
#else
        ImGui::TextDisabled("%s is downloaded, checked and installed. Restart now to use the new version. "
                            "Your saves and game files stay put.", tag_label(tag, false).c_str());
#endif
        ImGui::PopTextWrapPos();
        ImGui::Dummy(ImVec2(0, 14 * s));
        float bw = 220 * s, gap = 20 * s;
        ImGui::SetCursorPosX((ImGui::GetWindowWidth() - 2 * bw - gap) * 0.5f);
        int pick = -1;
        ImGui::SetItemDefaultFocus();
        if (ImGui::Button("Restart now", ImVec2(bw, 48 * s))) pick = 0;
        ImGui::SameLine(0, gap);
        if (ImGui::Button("Later", ImVec2(bw, 48 * s))) pick = 1;
        if (pick == 0) update_restart_now();  // (exits on success)
        if (pick == 1) g_restart_dismissed = true;
        if (pick >= 0) ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }
}

// The first PLAY ever (settings.menu_tip_seen): a note on opening the SkywardRecomp menu in game (it isn't obvious),
// OK starts the game. Returns true once OK is pressed.
static bool g_tip_test;  // (LARECOMP_LAUNCHER_SHOT=<frame>:tip)
// First PLAY ever, before the menu note: authentic 16:9 or the unlocked (fill the window) aspect ratio.
static bool aspect_prompt(float s) {
    bool done = false;
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    ImGui::SetNextWindowPos(ImVec2(ds.x * 0.5f, ds.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
    ImGui::SetNextWindowSize(ImVec2(fminf(ds.x * 0.8f, 560 * s), 0));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * s, 34 * s));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowRounding, 7 * s);
    ImGui::PushStyleColor(ImGuiCol_PopupBg, PAL_PANEL_V4);
    bool open = ImGui::BeginPopupModal("##aspect", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize |
                                       ImGuiWindowFlags_NoMove | ImGuiWindowFlags_AlwaysAutoResize);
    ImGui::PopStyleColor();
    ImGui::PopStyleVar(2);
    if (open) {
        ImGui::PushTextWrapPos(0);
        ImGui::TextUnformatted("How would you like to play?");
        ImGui::Spacing();
        ImGui::TextDisabled("You can change this any time in Settings.");
        ImGui::PopTextWrapPos();
        ImGui::Dummy(ImVec2(0, 14 * s));
        float bw = 300 * s, gap = 20 * s;
        ImGui::SetCursorPosX((ImGui::GetWindowWidth() - 2 * bw - gap) * 0.5f);
        int pick = -1;
        ImGui::SetItemDefaultFocus();
        if (ImGui::Button("Authentic 16:9", ImVec2(bw, 48 * s))) pick = ASPECT_ORIGINAL;
        ImGui::SameLine(0, gap);
        if (ImGui::Button("Unlocked (fill the screen)", ImVec2(bw, 48 * s))) pick = ASPECT_UNLOCKED;
        if (pick >= 0) {
            g_settings.aspect = pick;
            g_settings.aspect_asked = true;
            settings_save();
            ImGui::CloseCurrentPopup();
            done = true;
        }
        ImGui::EndPopup();
    }
    return done;
}

// First PLAY ever, after the aspect question: the original look or Vivid (a matter of taste). Either answer also puts
// the video settings at what this PC's GPU handles (Settings > Video > Apply recommended).
static bool look_prompt(float s) {
    bool done = false;
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    ImGui::SetNextWindowPos(ImVec2(ds.x * 0.5f, ds.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
    ImGui::SetNextWindowSize(ImVec2(fminf(ds.x * 0.8f, 560 * s), 0));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * s, 34 * s));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowRounding, 7 * s);
    ImGui::PushStyleColor(ImGuiCol_PopupBg, PAL_PANEL_V4);
    bool open = ImGui::BeginPopupModal("##look", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize |
                                       ImGuiWindowFlags_NoMove | ImGuiWindowFlags_AlwaysAutoResize);
    ImGui::PopStyleColor();
    ImGui::PopStyleVar(2);
    if (open) {
        ImGui::PushTextWrapPos(0);
        ImGui::TextUnformatted("How should the game look?");
        ImGui::Spacing();
        ImGui::TextDisabled("Vivid deepens the mid-tones and makes dull colours richer. Original is the game's own look. "
                            "Change it any time in Settings > Video > Screen filter.");
        ImGui::PopTextWrapPos();
        ImGui::Dummy(ImVec2(0, 14 * s));
        float bw = 300 * s, gap = 20 * s;
        ImGui::SetCursorPosX((ImGui::GetWindowWidth() - 2 * bw - gap) * 0.5f);
        int pick = -1;
        ImGui::SetItemDefaultFocus();
        if (ImGui::Button("Original", ImVec2(bw, 48 * s))) pick = 0;
        ImGui::SameLine(0, gap);
        if (ImGui::Button("Vivid", ImVec2(bw, 48 * s))) pick = 2;  // (g_screen_filters[2])
        if (pick >= 0) {
            g_settings.screen_filter = pick;
            g_settings.recommended_pending = true;  // (this GPU is not known yet: the game applies the preset when it is)
            g_settings.look_asked = true;
            settings_save();
            ImGui::CloseCurrentPopup();
            done = true;
        }
        ImGui::EndPopup();
    }
    return done;
}

static bool menu_tip(float s) {
    bool go = false;
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    ImGui::SetNextWindowPos(ImVec2(ds.x * 0.5f, ds.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
    ImGui::SetNextWindowSize(ImVec2(fminf(ds.x * 0.8f, 560 * s), 0));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * s, 34 * s));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowRounding, 7 * s);
    ImGui::PushStyleColor(ImGuiCol_PopupBg, PAL_PANEL_V4);
    bool open = ImGui::BeginPopupModal("##menutip", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize |
                                       ImGuiWindowFlags_NoMove | ImGuiWindowFlags_AlwaysAutoResize);
    ImGui::PopStyleColor();
    ImGui::PopStyleVar(2);
    if (open) {
        // the controller's home button first (what players reach for: the PS button on a DualSense), the combo second
        static const char *const home[] = {"Home button", "Xbox button", "PlayStation button"};  // (bind_label_family)
        static const char *const pad[] = {"Minus + Plus", "View + Menu", "Create + Options"};
        ImGui::PushTextWrapPos(0);
        ImGui::TextUnformatted("SkywardRecomp has its own menu for settings, controls and more.");
        ImGui::Spacing();
        int fam = bind_label_family() % 3;
        ImGui::Text("Open it in game with F1 or Esc, or on a controller with the %s (or %s together).", home[fam], pad[fam]);
        ImGui::PopTextWrapPos();
        ImGui::Dummy(ImVec2(0, 14 * s));
        ImGui::SetCursorPosX((ImGui::GetWindowWidth() - 180 * s) * 0.5f);
        ImGui::SetItemDefaultFocus();
        if (ImGui::Button("OK", ImVec2(180 * s, 48 * s)) || ImGui::IsKeyPressed(ImGuiKey_Enter) ||
            ImGui::IsKeyPressed(ImGuiKey_GamepadFaceDown)) {
            g_settings.menu_tip_seen = true;
            settings_save();
            ImGui::CloseCurrentPopup();
            go = true;
        }
        ImGui::EndPopup();
    }
    return go;
}

// The game files page's example: a Finder-style window (the same on every platform) with the folder to choose -
// "Game files", opened: exefs in it opened (its files), romfs closed. All drawn here (shapes and the page's font, sized from the font: sharp at
// any scale), up to w wide, at the cursor; it takes its space with a Dummy.
enum { FOLDER_EXAMPLE_ROWS = 9 };
static float folder_example_height(void) {  // (its window, without the Dummy's gap under it)
    float fs = ImGui::GetFontSize();
    return fs * 1.45f + fs * 0.35f * 2 + FOLDER_EXAMPLE_ROWS * fs * 1.12f;
}
static void draw_folder_example(float w) {
    ImDrawList *dl = ImGui::GetWindowDrawList();
    ImFont *font = ImGui::GetFont();
    float fs = ImGui::GetFontSize(), ts = fs * 0.82f;  // (the rows' text a little under the page's)
    float rh = fs * 1.12f, bar = fs * 1.45f, pad = fs * 0.35f, r = fs * 0.45f;
    struct Item { const char *name; int depth; int kind; };  // kind: 0 file, 1 folder opened, 2 folder closed
    static const Item items[] = {{"Game files", 0, 1}, {"exefs", 1, 1}, {"main", 2, 0}, {"main.npdm", 2, 0},
                                 {"rtld", 2, 0}, {"sdk", 2, 0}, {"subsdk0", 2, 0}, {"subsdk1", 2, 0}, {"romfs", 1, 2}};
    const int n = FOLDER_EXAMPLE_ROWS;
    static_assert(sizeof items / sizeof items[0] == FOLDER_EXAMPLE_ROWS, "one row per item");
    w = fminf(w, fs * 15);
    float h = folder_example_height();
    ImVec2 a = ImGui::GetCursorScreenPos(), b(a.x + w, a.y + h);
    const ImU32 body = PAL_NAVY, title = PAL_NAVY_HI, edge = PAL_HAIRLINE,
                text = PAL_TEXT, dim = PAL_DIM,
                gold = PAL_ACCENT, gold_tab = PAL_ACCENT,
                paper = PAL_TEXT2, fold = PAL_DIM,
                select = PAL_NAVY_HI, text_sel = PAL_TEXT;
    dl->AddRectFilled(ImVec2(a.x, a.y + fs * 0.12f), ImVec2(b.x, b.y + fs * 0.22f), PAL_BLACK_A(70), r);  // shadow
    dl->AddRectFilled(a, b, body, r);
    dl->AddRectFilled(a, ImVec2(b.x, a.y + bar), title, r, ImDrawFlags_RoundCornersTop);
    dl->AddLine(ImVec2(a.x, a.y + bar), ImVec2(b.x, a.y + bar), PAL_BLACK_A(90), 1.0f);
    dl->AddRect(a, b, edge, r, 0, 1.0f);
    // the title bar: three dots on the left, the folder it's in (a typical one) in the middle
    static const ImU32 dots[] = {PAL_ACCENT, PAL_ACCENT, PAL_ACCENT};
    float dr = fs * 0.21f, cy = a.y + bar * 0.5f;
    for (int i = 0; i < 3; i++) dl->AddCircleFilled(ImVec2(a.x + fs * 0.65f + i * fs * 0.62f, cy), dr, dots[i]);
    const char *t = "Documents";
    ImVec2 tsz = font->CalcTextSizeA(ts, FLT_MAX, 0, t);
    dl->AddText(font, ts, ImVec2(a.x + (w - tsz.x) * 0.5f, cy - tsz.y * 0.5f), text, t);
    // the list: a disclosure triangle on folders, the folder / file glyph, the name
    float g = fs * 0.78f;  // (glyph size)
    for (int i = 0; i < n; i++) {
        const Item &it = items[i];
        float y = a.y + bar + pad + i * rh, my = y + rh * 0.5f;
        if (i == 0)  // the folder to choose: selected, as Finder shows it
            dl->AddRectFilled(ImVec2(a.x + fs * 0.25f, y), ImVec2(b.x - fs * 0.25f, y + rh), select, fs * 0.25f);
        else if (i & 1) dl->AddRectFilled(ImVec2(a.x + 1, y), ImVec2(b.x - 1, y + rh), PAL_WHITE_A(9));
        float x = a.x + fs * 0.5f + it.depth * fs * 1.25f;
        if (it.kind) {  // ▼ opened, ▶ closed
            float u = fs * 0.2f, cx = x + u;
            ImU32 tc = i == 0 ? text_sel : dim;
            if (it.kind == 1)
                dl->AddTriangleFilled(ImVec2(cx - u, my - u * 0.6f), ImVec2(cx + u, my - u * 0.6f),
                                      ImVec2(cx, my + u * 0.75f), tc);
            else
                dl->AddTriangleFilled(ImVec2(cx - u * 0.6f, my - u), ImVec2(cx - u * 0.6f, my + u),
                                      ImVec2(cx + u * 0.75f, my), tc);
        }
        x += fs * 0.6f;
        float gx = x, gy = my - g * 0.5f;
        if (it.kind) {  // folder: a tab, then the body over it
            dl->AddRectFilled(ImVec2(gx, gy + g * 0.12f), ImVec2(gx + g * 0.46f, gy + g * 0.42f), gold_tab, g * 0.1f);
            dl->AddRectFilled(ImVec2(gx, gy + g * 0.26f), ImVec2(gx + g, gy + g * 0.9f), gold, g * 0.1f);
        } else {  // file: a page with its top right corner folded
            float l = gx + g * 0.16f, rr = gx + g * 0.84f, tp = gy + g * 0.02f, bt = gy + g * 0.98f, c = g * 0.24f;
            ImVec2 pts[] = {ImVec2(l, tp), ImVec2(rr - c, tp), ImVec2(rr, tp + c), ImVec2(rr, bt), ImVec2(l, bt)};
            dl->AddConvexPolyFilled(pts, 5, paper);
            dl->AddTriangleFilled(ImVec2(rr - c, tp), ImVec2(rr - c, tp + c), ImVec2(rr, tp + c), fold);
        }
        ImVec2 nsz = font->CalcTextSizeA(ts, FLT_MAX, 0, it.name);
        float nx = x + g + fs * 0.4f;
        dl->AddText(font, ts, ImVec2(nx, my - nsz.y * 0.5f), i == 0 ? text_sel : text, it.name);
        if (i == 0) {  // an arrow pointing back at the name, then what to do (smaller when the row is narrow)
            const char *hint = "Choose this one";
            float ax = nx + nsz.x + fs * 0.5f, aw = fs * 1.1f, gap = fs * 0.3f, room = b.x - fs * 0.6f - ax;
            float hs = ts, hw = font->CalcTextSizeA(hs, FLT_MAX, 0, hint).x;
            if (aw + gap + hw > room) hs *= fmaxf(0.7f, (room - aw - gap) / hw);
            float hx = ax + aw + gap, th = fs * 0.09f, hd = fs * 0.26f;
            dl->AddLine(ImVec2(ax + th, my), ImVec2(ax + aw, my), gold, th);
            dl->AddTriangleFilled(ImVec2(ax - th, my), ImVec2(ax + hd, my - hd), ImVec2(ax + hd, my + hd), gold);
            dl->AddText(font, hs, ImVec2(hx, my - font->CalcTextSizeA(hs, FLT_MAX, 0, hint).y * 0.5f), gold, hint);
        }
    }
    ImGui::Dummy(ImVec2(w, h));
}

// split .. split_end: that part of the label in its own colour (PLAY's choice: Vanilla in vanilla cream)
static bool menu_item(const char *label, bool enabled, bool *hovered = NULL, const char *split = NULL, ImU32 col2 = 0,
                      const char *split_end = NULL, ImU32 col_base = 0) {
    ImGui::PushFont(g_menu_small ? g_font_small : g_font_menu);
    ImGui::BeginDisabled(!enabled);
    ImVec2 at = ImGui::GetCursorScreenPos();
    // (the ID from the label's fixed part: a label that changes would get a new ID and lose the selection)
    ImGui::PushID(label, split ? split : label + strlen(label));
    ImVec2 sz = ImGui::CalcTextSize(label);
    // (EnableNav: otherwise an InvisibleButton can't be reached with the d-pad / arrow keys - ImGui 1.91)
    ImGui::PushStyleColor(ImGuiCol_NavCursor, PAL_CLEAR_V4);  // (the hover band shows the selection, no box)
    bool clicked = ImGui::InvisibleButton("##b", ImVec2(sz.x + 40, sz.y + 6), ImGuiButtonFlags_EnableNav);
    ImGui::PopStyleColor();
    bool hot = ImGui::IsItemFocused() || ImGui::IsItemHovered();
    ImGui::PopID();
    if (hovered) *hovered = hot;
    ImU32 col = !enabled ? PAL_OFF : col_base ? col_base : hot ? PAL_ACCENT : PAL_TEXT;    ImDrawList *dl = ImGui::GetWindowDrawList();
    if (hot && enabled)
        dl->AddRectFilled(at, ImVec2(at.x + sz.x + 40, at.y + sz.y + 6), PAL_WHITE_A(15), ImGui::GetStyle().FrameRounding);
    if (enabled && ImGui::IsItemFocused())
        dl->AddRect(at, ImVec2(at.x + sz.x + 40, at.y + sz.y + 6), PAL_ACCENT, ImGui::GetStyle().FrameRounding, 0, 2 * ImGui::GetIO().FontGlobalScale * 2);
    if (split && enabled) {
        std::string head(label, split - label);
        dl->AddText(ImGui::GetFont(), ImGui::GetFontSize(), at, col, head.c_str());
        std::string mid = split_end ? std::string(split, split_end - split) : std::string(split);
        ImVec2 p2(at.x + ImGui::CalcTextSize(label, split).x, at.y);
        dl->AddText(ImGui::GetFont(), ImGui::GetFontSize(), p2, col2, mid.c_str());
        if (split_end)
            dl->AddText(ImGui::GetFont(), ImGui::GetFontSize(), ImVec2(at.x + ImGui::CalcTextSize(label, split_end).x, at.y),
                        col, split_end);
    } else
        dl->AddText(ImGui::GetFont(), ImGui::GetFontSize(), at, col, label);
    if (g_menu_gap >= 0) ImGui::Dummy(ImVec2(0, sz.y * g_menu_gap));  // line spacing
    else ImGui::SetCursorPosY(ImGui::GetCursorPosY() + sz.y * g_menu_gap);  // (tighter than the font's line height)
    ImGui::EndDisabled();
    ImGui::PopFont();
    return clicked;
}


// SKY-36 Home: one primary action. These accessors are the only place that reads readiness for the
// home screen; they use the same file checks as the rest of the launcher. The shared LauncherState
// (SKY-31) can replace the bodies without touching any of the drawing below.
static bool home_ready(const std::string &status) { return status.empty(); }

static const char *home_status_chip(const std::string &status, bool busy) {
    if (busy) return "Setting up";
    return home_ready(status) ? "Ready" : "Setup needed";
}

static const char *home_action_label(const std::string &status) {
    return home_ready(status) ? "Play" : "Set Up Game";
}

// The copied files' release, cached on the same counter as the old start-screen label: detecting
// it hashes npdm, so it must not run every frame.
static std::string home_game_version(void) {
    static std::string label;
    static int label_of = -1;
    const int changes = g_files_changes.load();
    if (label_of != changes) {
        label_of = changes;
        char buf[32] = "";
        const char *v = game_release_label((g_root + "/exefs").c_str(), buf, sizeof buf);
        label = v ? v : "";
    }
    return label;
}

// A status chip, not a control: short text on a pill, so the action stays the only big thing.
// Crest & Pinion: the launcher's emblem, drawn on a 64-unit grid with polygons (no bevel, no texture).
static void draw_crest(ImDrawList *dl, ImVec2 p, float size) {
    const float k = size / 64.0f;
    auto P = [&](float x, float y) { return ImVec2(p.x + x * k, p.y + y * k); };
    const ImU32 prim = PAL_CREST_PRIMARY, prim86 = PAL_A(PAL_CREST_PRIMARY, 219);
    ImVec2 q[4];
    q[0] = P(32, 8); q[1] = P(42, 26); q[2] = P(32, 44); q[3] = P(22, 26);
    dl->AddConvexPolyFilled(q, 4, PAL_CREST_GOLD);
    q[0] = P(32, 16); q[1] = P(37, 26); q[2] = P(32, 36); q[3] = P(27, 26);
    dl->AddConvexPolyFilled(q, 4, PAL_CREST_ACCENT);
    q[0] = P(4, 20); q[1] = P(21, 29); q[2] = P(19, 35); q[3] = P(7, 28);
    dl->AddConvexPolyFilled(q, 4, prim);
    q[0] = P(9, 34); q[1] = P(22, 39); q[2] = P(20, 45); q[3] = P(12, 41);
    dl->AddConvexPolyFilled(q, 4, prim86);
    q[0] = P(60, 20); q[1] = P(43, 29); q[2] = P(45, 35); q[3] = P(57, 28);
    dl->AddConvexPolyFilled(q, 4, prim);
    q[0] = P(55, 34); q[1] = P(42, 39); q[2] = P(44, 45); q[3] = P(52, 41);
    dl->AddConvexPolyFilled(q, 4, prim86);
    q[0] = P(32, 48); q[1] = P(41, 54); q[2] = P(32, 59); q[3] = P(23, 54);
    dl->AddConvexPolyFilled(q, 4, PAL_CREST_GOLD);
}

// The wordmark: "Skyward" in primary, "Recomp" in accent, each with a soft shadow so it reads over bright sky.
static void draw_wordmark(ImVec2 at, float s) {
    ImGui::PushFont(g_font_title);
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const char *w1 = "Skyward", *w2 = "Recomp";
    const float w1x = ImGui::CalcTextSize(w1).x;
    dl->AddText(ImVec2(at.x + 2 * s, at.y + 2 * s), PAL_A(PAL_SCRIM, 150), w1);
    dl->AddText(at, PAL_CREST_PRIMARY, w1);
    dl->AddText(ImVec2(at.x + w1x + 2 * s, at.y + 2 * s), PAL_A(PAL_SCRIM, 150), w2);
    dl->AddText(ImVec2(at.x + w1x, at.y), PAL_CREST_ACCENT, w2);
    ImGui::PopFont();
}

// A frosted pill: translucent panel, hairline border, label centred; hover brightens it. Returns the click.
static bool glass_pill(const char *id, const char *label, ImVec2 at, float h, float s, bool enabled) {
    ImGui::PushFont(g_font_menu);
    const float w = ImGui::CalcTextSize(label).x + 40.0f * s, fs = ImGui::GetFontSize();
    ImGui::PopFont();
    ImGui::SetCursorScreenPos(at);
    ImGui::PushID(id);
    ImGui::BeginDisabled(!enabled);
    bool clicked = ImGui::InvisibleButton("##pill", ImVec2(w, h), ImGuiButtonFlags_EnableNav);
    bool hot = ImGui::IsItemHovered() || ImGui::IsItemFocused();
    ImGui::EndDisabled();
    ImGui::PopID();
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const ImVec2 b(at.x + w, at.y + h);
    dl->AddRectFilled(at, b, PAL_A(PAL_PANEL_U32, hot ? 184 : 143), 10.0f * s);
    dl->AddRect(at, b, PAL_WHITE_A(hot ? 56 : 36), 10.0f * s, 0, 1.0f * s);
    ImGui::PushFont(g_font_menu);
    dl->AddText(g_font_menu, fs, ImVec2(at.x + 20.0f * s, at.y + (h - fs) * 0.5f),
                !enabled ? PAL_OFF : hot ? PAL_ACCENT : PAL_TEXT, label);
    ImGui::PopFont();
    return clicked;
}

// Play: the one dominant action, a filled rounded rectangle with a play triangle.
static bool play_button(const char *label, ImVec2 at, float w, float h, float s, bool enabled) {
    ImGui::SetCursorScreenPos(at);
    ImGui::PushID("##play");
    ImGui::BeginDisabled(!enabled);
    bool clicked = ImGui::InvisibleButton("##b", ImVec2(w, h), ImGuiButtonFlags_EnableNav);
    bool hot = ImGui::IsItemHovered() || ImGui::IsItemFocused();
    ImGui::EndDisabled();
    ImGui::PopID();
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const ImU32 bg = !enabled ? PAL_NAVY_HI : hot ? PAL_ACCENT : PAL_ACCENT_DIM;
    dl->AddRectFilled(at, ImVec2(at.x + w, at.y + h), bg, 12.0f * s);
    const float cy = at.y + h * 0.5f, tr = 9.0f * s, tx = at.x + 22.0f * s;
    dl->AddTriangleFilled(ImVec2(tx, cy - tr), ImVec2(tx, cy + tr), ImVec2(tx + tr * 1.5f, cy), PAL_SCRIM);
    ImGui::PushFont(g_font_big);
    const float fs = ImGui::GetFontSize();
    dl->AddText(g_font_big, fs, ImVec2(tx + tr * 1.5f + 12.0f * s, at.y + (h - fs) * 0.5f), PAL_SCRIM, label);
    ImGui::PopFont();
    return clicked;
}

// Slide pictures, fetched from the web once into cache/spotlight/ on a worker thread (nothing is bundled): the 4K pack's
// own site and GameBanana's CDN for the Linkle mod. Until a file is there the panel keeps its dark surface.
struct SpotPic { const char *url; const char *file; decltype(g_bg) tex; int w, h; bool done; double next; };
static SpotPic g_spot_pics[3] = {
    {"https://static.wixstatic.com/media/94b4ea_18ff4ed490354073890f35b0a3115a97~mv2.png/v1/fill/w_960,h_540,al_c/"
     "94b4ea_18ff4ed490354073890f35b0a3115a97~mv2.png", "texpack.png", {}, 0, 0, false, 0.0},
    {"https://images.gamebanana.com/img/ss/mods/220-90_69834849e66b1.jpg", "linkle.jpg", {}, 0, 0, false, 0.0},
    {"", "randomizer.jpg", {}, 0, 0, false, 0.0},  // (no web picture for the Randomizer slide: dark panel)
};
static std::string g_spot_dir;
static bool g_spot_started = false;
static void *spot_fetch(void *) {
    for (const SpotPic &p : g_spot_pics) {
        if (!p.url || !*p.url) continue;
        std::string path = g_spot_dir + "/" + p.file;
        if (file_exists(path)) continue;
        ModsHttpOpts opts;
        mods_http_defaults(&opts);
        opts.max_bytes = 8u << 20;
        opts.timeout_ms = 15000;
        char err[256];
        if (!mods_http_download(p.url, path.c_str(), &opts, err, sizeof err)) remove(path.c_str());  // (no half file)
    }
    return NULL;
}
static void spot_load(SpotPic &p, double now) {
    if (p.done || now < p.next || !file_exists(g_spot_dir + "/" + p.file)) return;
#ifdef __APPLE__
    if (!g_ui_dev) return;
#endif
    load_frame(g_ui_dev, g_spot_dir + "/" + p.file, 0, p.tex, p.w, p.h);
    p.done = p.w > 0;
    p.next = now + 1.0;  // (a file still being written fails to decode: try again in a second)
}

// Spotlight carousel on the start screen: promo slides for the 4K textures and the Linkle mod, bottom right above the
// version and SUPPORT line. Rotates every 7 s (paused while the pointer is on it); Hide folds it to a chip. Status is
// read from what is on disk, once a second. Returns the Settings tab a button opens (-1: none).
static int spotlight_draw(ImVec2 ds, float s) {
    struct Slide { const char *tag; ImU32 tag_col; const char *title; const char *sub; int tab; };
    static const Slide slides[3] = {
        {"4K TEXTURES", PAL_ACCENT, "4K HD Texture Pack",
         "Upgrade world, character, and UI textures to crisp 4K.", 14},
        {"MOD SPOTLIGHT", PAL_WARN, "Play as Linkle",
         "Play as Linkle with custom model, dialogue, and voice mod bundle.", 11},
        {"NEW", PAL_ACCENT, "Randomizer support",
         "Generate a randomized seed and play Skyward Sword reshuffled.", 16},
    };
    const double kRotate = 6.5, kFade = 0.2;
    static int cur = 0;
    static bool hidden = false, started = false;
    static double shown_at = 0.0, checked_at = -100.0;
    static bool have[3] = {false, false, false};  // [0] texpack, [1] Linkle, [2] a randomizer seed is on
    const double now = ImGui::GetTime();
    if (!started) started = true, shown_at = now;
    if (!g_spot_started && rt_data_root() && *rt_data_root()) {  // the pictures: one worker, once per session
        g_spot_started = true;
        mkdir((std::string(rt_data_root()) + "/cache").c_str(), 0755);
        g_spot_dir = std::string(rt_data_root()) + "/cache/spotlight";
        mkdir(g_spot_dir.c_str(), 0755);
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        pthread_t th;
        pthread_create(&th, &attr, spot_fetch, NULL);
        pthread_attr_destroy(&attr);
    }
    for (SpotPic &p : g_spot_pics) spot_load(p, now);
    if (now - checked_at >= 1.0) {
        checked_at = now;
        ModsSnapshot snap;
        mods_manager_snapshot(&snap);
        have[0] = have[1] = have[2] = false;
        {
            char seed_names[40][96];
            const int nseeds = rt_data_root() ? rando_seed_list(rt_data_root(), seed_names, 40) : 0;
            for (int i = 0; i < nseeds && !have[2]; i++)
                for (int k = 0; k < snap.installed_n; k++)
                    if (snap.installed[k].code && snap.installed[k].enabled && !strcmp(snap.installed[k].title, seed_names[i]))
                        have[2] = true;
        }
        for (int i = 0; i < snap.installed_n; i++) {
            const ModsUiItem &m = snap.installed[i];
            if (m.type == MODS_TYPE_TEXTURES) have[0] = have[0] || m.installed;
            else if (m.enabled)
                for (int k = 0; k < MODS_LINKLE_N; k++)
                    if (m.id == mods_linkle[k].id) have[1] = true;
        }
    }

    const float W = std::min(352.0f * s, ds.x * 0.28f), H = 184.0f * s, pad = 18.0f * s;
    const float frame = ImGui::GetFrameHeight(), fs = ImGui::GetFontSize();
    const float right = ds.x - 40.0f * s, bottom = ds.y - 54.0f * s - 2.0f * fs;  // (clear of the version / update lines)
    const ImVec2 p0(right - W, bottom - H), p1(right, bottom);
    ImDrawList *dl = ImGui::GetWindowDrawList();
    if (hidden) {
        ImGui::PushFont(g_font_small);
        const char *lbl = "Show Spotlight (3)##sp";
        ImGui::SetCursorScreenPos(ImVec2(right - ImGui::CalcTextSize(lbl).x - 2.0f * ImGui::GetStyle().FramePadding.x - 4.0f * s,
                                         bottom - frame));
        if (ImGui::SmallButton(lbl)) hidden = false, shown_at = now;
        ImGui::PopFont();
        return -1;
    }

    if (!ImGui::IsMouseHoveringRect(p0, p1) && now - shown_at >= kRotate) cur = (cur + 1) % 3, shown_at = now;
    const float fade = (float)std::min(1.0, (now - shown_at) / kFade);
    const Slide &sl = slides[cur];
    const bool on = have[cur];
    int action = -1;

    const SpotPic &pic = g_spot_pics[cur];
    if (pic.done) {  // the slide's picture, cropped to the panel's aspect, under a veil that keeps the text readable
        float ia = (float)pic.w / pic.h, wa = W / H;
        ImVec2 uv0(0, 0), uv1(1, 1);
        if (wa > ia) { float v = ia / wa; uv0.y = (1 - v) * 0.5f; uv1.y = 1 - uv0.y; }
        else { float u = wa / ia; uv0.x = (1 - u) * 0.5f; uv1.x = 1 - uv0.x; }
#ifdef __APPLE__
        ImTextureID tid = (ImTextureID)(__bridge void *)pic.tex;
#else
        ImTextureID tid = (ImTextureID)pic.tex;
#endif
        dl->AddImageRounded(tid, p0, p1, uv0, uv1, IM_COL32_WHITE, 12.0f * s);
        dl->AddRectFilled(p0, p1, PAL_A(PAL_SCRIM, 150), 12.0f * s);
    } else {
        dl->AddRectFilled(p0, p1, PAL_A(PAL_SCRIM, 214), 12.0f * s);
    }
    dl->AddRect(p0, p1, PAL_HAIRLINE, 12.0f * s, 0, 1.0f * s);

    ImGui::PushStyleVar(ImGuiStyleVar_Alpha, fade);
    ImGui::PushFont(g_font_small);
    // top row: tag at the left, status and Hide at the right
    ImGui::SetCursorScreenPos(ImVec2(p0.x + pad, p0.y + pad));
    ImGui::TextColored(ImGui::ColorConvertU32ToFloat4(sl.tag_col), "%s", sl.tag);
    const char *st = on ? "Installed" : (cur == 0 ? "Available" : cur == 2 ? "New" : "Bundle");
    const float hide_w = ImGui::CalcTextSize("Hide").x + 2.0f * ImGui::GetStyle().FramePadding.x;
    ImGui::SetCursorScreenPos(ImVec2(p1.x - pad - hide_w - 10.0f * s - ImGui::CalcTextSize(st).x, p0.y + pad));
    ImGui::TextColored(on ? PAL_OK_V4 : PAL_DIM_V4, "%s", st);
    ImGui::SetCursorScreenPos(ImVec2(p1.x - pad - hide_w, p0.y + pad - 2.0f * s));
    if (ImGui::Button("Hide##sp", ImVec2(hide_w, frame))) hidden = true;

    // title and two-line subtitle
    ImGui::PopFont();
    ImGui::PushFont(g_font_menu);
    ImGui::SetCursorScreenPos(ImVec2(p0.x + pad, p0.y + pad + frame + 8.0f * s));
    ImGui::TextColored(PAL_TEXT_V4, "%s", sl.title);
    ImGui::PopFont();
    ImGui::PushFont(g_font_small);
    ImGui::SetCursorScreenPos(ImVec2(p0.x + pad, ImGui::GetCursorScreenPos().y + 2.0f * s));
    ImGui::PushTextWrapPos(p1.x - pad);
    ImGui::TextColored(PAL_TEXT2_V4, "%s", sl.sub);
    ImGui::PopTextWrapPos();

    // bottom: one call to action, then the dots and the arrows on one row
    const float y_row = p1.y - pad - frame;
    const char *cta = on ? (cur == 0 ? "Manage Textures >" : cur == 2 ? "Open Randomizer >" : "Manage in Mods >")
                         : (cur == 0 ? "Upgrade to 4K >" : cur == 2 ? "Open Randomizer >" : "Explore Linkle Mod >");
    ImGui::SetCursorScreenPos(ImVec2(p0.x + pad, y_row - frame - 8.0f * s));
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_ACCENT_DIM_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, PAL_NAVY_HI_V4);
    if (ImGui::Button(cta, ImVec2(0.0f, frame))) action = sl.tab;
    ImGui::PopStyleColor(2);

    float dot_x = p0.x + pad;
    for (int i = 0; i < 3; i++) {
        const float w = i == cur ? 40.0f * s : 14.0f * s, h = 6.0f * s;
        const ImVec2 a(dot_x, y_row + (frame - h) * 0.5f);
        dl->AddRectFilled(a, ImVec2(a.x + w, a.y + h), PAL_WHITE_A(60), h * 0.5f);
        if (i == cur) {  // the active pill fills as the time to the next slide runs out
            const float prog = (float)std::min(1.0, (now - shown_at) / kRotate);
            if (prog > 0.0f) dl->AddRectFilled(a, ImVec2(a.x + w * prog, a.y + h), sl.tag_col, h * 0.5f);
        }
        ImGui::SetCursorScreenPos(ImVec2(dot_x, y_row));
        ImGui::PushID(i);
        if (ImGui::InvisibleButton("dot", ImVec2(w, frame))) cur = i, shown_at = now;
        ImGui::PopID();
        dot_x += w + 8.0f * s;
    }
    ImGui::SetCursorScreenPos(ImVec2(p1.x - pad - frame * 2.0f - 6.0f * s, y_row));
    if (ImGui::Button("##sp", ImVec2(frame, frame))) cur = (cur + 1) % 3, shown_at = now;  // (MDI chevrons)
    ImGui::SameLine();
    if (ImGui::Button("##sp", ImVec2(frame, frame))) cur = (cur + 1) % 3, shown_at = now;

    ImGui::PopFont();
    ImGui::PopStyleVar();
    return action;
}

static void draw_home_chip(const char *text, bool ready, float s) {
    ImGui::PushFont(g_font_small);
    ImVec2 at = ImGui::GetCursorScreenPos();
    float pad = 11 * s, h = 16 * s, dot = 4 * s;
    float w = ImGui::CalcTextSize(text).x + 2 * pad + dot + 8 * s;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    dl->AddRectFilled(at, ImVec2(at.x + w, at.y + h), PAL_A(PAL_PANEL_U32, 235), 3 * s);
    dl->AddRect(at, ImVec2(at.x + w, at.y + h), PAL_HAIRLINE, 3 * s, 0, 1);
    dl->AddCircleFilled(ImVec2(at.x + pad + dot * 0.5f, at.y + h * 0.5f), dot * 0.5f, ready ? PAL_OK : PAL_WARN);
    ImGui::SetCursorScreenPos(ImVec2(at.x + pad + dot + 8 * s, at.y + (h - ImGui::GetFontSize()) * 0.5f));
    ImGui::TextColored(PAL_TEXT_V4, "%s", text);
    ImGui::SetCursorScreenPos(ImVec2(at.x, at.y + h));
    ImGui::PopFont();
}

// The one dominant control: a large rounded button. menu_item keeps the existing mouse, keyboard
// and gamepad activation; the rectangle only makes its weight match its importance.
static bool draw_home_primary(const char *label, float s, bool *hovered, bool enabled) {
    ImGui::PushFont(g_font_big);
    ImVec2 at = ImGui::GetCursorScreenPos();
    float pad = 20 * s, h = 48 * s;
    ImVec2 size(std::max(240 * s, ImGui::CalcTextSize(label).x + 2 * pad), h);
    ImVec2 m = ImGui::GetIO().MousePos;
    bool hot = enabled && m.x >= at.x && m.x <= at.x + size.x && m.y >= at.y && m.y <= at.y + size.y;
    ImGui::GetWindowDrawList()->AddRectFilled(at, ImVec2(at.x + size.x, at.y + size.y),
                                              !enabled ? PAL_NAVY_HI : hot ? PAL_ACCENT : PAL_ACCENT_DIM, 3 * s);
    ImGui::SetCursorScreenPos(ImVec2(at.x + pad, at.y + (h - ImGui::GetFontSize()) * 0.5f));
    bool clicked = menu_item(label, enabled, hovered, NULL, 0, NULL, PAL_NAVY);
    ImGui::SetCursorScreenPos(ImVec2(at.x, at.y + size.y));
    ImGui::PopFont();
    return clicked;
}

// Controllers, as in the in-game menu (runtime/ui/menu.mm): read straight from SDL, confirm / back as the Confirm
// button setting says (pad_nav.h: the game's layout, or the controller's convention); d-pad / left stick move.
// (ImGui's own SDL gamepad handling is switched off: per the user, it didn't work on the start screen.)

static void launcher_pad_open_all(void) {
    int n = 0;
    SDL_JoystickID *ids = SDL_GetGamepads(&n);
    for (int i = 0; ids && i < n; i++) SDL_OpenGamepad(ids[i]);
    SDL_free(ids);
}

// true when the event was a controller event (handled here)
static bool launcher_pad_event(const SDL_Event &e) {
    ImGuiIO &io = ImGui::GetIO();
    switch (e.type) {
    case SDL_EVENT_GAMEPAD_ADDED:
        SDL_OpenGamepad(e.gdevice.which);
        io.BackendFlags |= ImGuiBackendFlags_HasGamepad;
        return true;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: case SDL_EVENT_GAMEPAD_BUTTON_UP: {
        ImGuiKey k = ui_pad_key(e.gbutton.which, e.gbutton.button, e.type == SDL_EVENT_GAMEPAD_BUTTON_DOWN);
        if (k != ImGuiKey_None) io.AddKeyEvent(k, e.type == SDL_EVENT_GAMEPAD_BUTTON_DOWN);
        return true;
    }
    case SDL_EVENT_GAMEPAD_AXIS_MOTION: {
        float v = e.gaxis.value / 32767.0f;
        // the left stick also works as the d-pad (ImGui moves between items with the d-pad only; the stick scrolls):
        // pressed past half way, released under 0.3. A page that owns the stick (Calibrate sticks:
        // sf_pad_claim_stick) skips this: the stick feeds only its live preview, the row focus does not move.
        bool owned = sf_pad_stick_claimed();
        if (!owned && (e.gaxis.axis == SDL_GAMEPAD_AXIS_LEFTX || e.gaxis.axis == SDL_GAMEPAD_AXIS_LEFTY)) {
            static bool held[4];  // left, right, up, down
            bool x = e.gaxis.axis == SDL_GAMEPAD_AXIS_LEFTX;
            int neg = x ? 0 : 2, pos = neg + 1;
            const ImGuiKey keys[4] = {ImGuiKey_GamepadDpadLeft, ImGuiKey_GamepadDpadRight, ImGuiKey_GamepadDpadUp,
                                      ImGuiKey_GamepadDpadDown};
            for (int i : {neg, pos}) {
                float m = i == neg ? -v : v;
                bool now = held[i] ? m > 0.3f : m > 0.5f;
                if (now != held[i]) { held[i] = now; io.AddKeyEvent(keys[i], now); }
            }
        }
        if (!owned && e.gaxis.axis == SDL_GAMEPAD_AXIS_LEFTX) {
            io.AddKeyAnalogEvent(ImGuiKey_GamepadLStickLeft, v < -0.3f, v < -0.3f ? -v : 0);
            io.AddKeyAnalogEvent(ImGuiKey_GamepadLStickRight, v > 0.3f, v > 0.3f ? v : 0);
        } else if (!owned && e.gaxis.axis == SDL_GAMEPAD_AXIS_LEFTY) {
            io.AddKeyAnalogEvent(ImGuiKey_GamepadLStickUp, v < -0.3f, v < -0.3f ? -v : 0);
            io.AddKeyAnalogEvent(ImGuiKey_GamepadLStickDown, v > 0.3f, v > 0.3f ? v : 0);
        }
        return true;
    }
    default: return false;
    }
}

// Returns when PLAY is chosen; QUIT exits.
// Settings' first tab, on the start screen only: the extracted game files (size, delete) and the user's own Switch
// fonts (import / back to the substitute)
// Open a folder in Finder / Explorer (relative paths are in the data root, the working directory)
static void reveal_folder(const std::string &dir) {
    std::string path = dir;
    bool abs = !path.empty() && (path[0] == '/' || path[0] == '\\' || (path.size() > 1 && path[1] == ':'));
    if (!abs) path = std::string(rt_data_root()) + "/" + path;
    std::string url = "file://";
    if (path[0] != '/') url += "/";  // (Windows: file:///C:/...)
    for (char ch : path) {
        if (ch == '\\') ch = '/';
        if (ch == ' ') url += "%20";
        else if (ch == '%') url += "%25";
        else if (ch == '#') url += "%23";
        else url += ch;
    }
    SDL_OpenURL(url.c_str());
}

static SDL_Window *g_launcher_win;
// The progress overlay in front of the start screen (input waits): the setup, an update's build, or the shader
// preparation (with Skip) - the setup's, or the background one when PLAY was pressed before it finished
static void draw_busy_overlay(ImVec2 ds, const std::string &job, bool test_busy, bool prep_wait = false) {
    float sc = ds.y / 1080.0f;
    ImDrawList *fg = ImGui::GetForegroundDrawList();
    ImVec2 o = ImGui::GetMainViewport()->Pos;
    if (!g_auto_update) fg->AddRectFilled(o, ImVec2(o.x + ds.x, o.y + ds.y), PAL_BLACK_A(170));  // (an update: plain)
    float f = test_busy && g_prep_frac < 0 ? 0.42f : prep_wait && g_prep_frac < 0 ? 0.99f : extract_progress();
    // (while the game code is built: what's happening, on whose files - runtime/gamebuild.c)
    bool preparing = g_prep_frac >= 0 || prep_wait, recompiling = g_build_frac >= 0 && !preparing;
    const char *title = preparing ? "Preparing shaders" : g_auto_update ? "Updating the game"
                      : recompiling ? "Recompiling the game" : "Setting up the game files";
    static const char *const notes[] = {"This only needs to be done once and may take a while."};
    int nnotes = recompiling && !g_auto_update ? 1 : 0;
    float tfs = g_font_menu->FontSize * 0.75f, sfs = g_font_small->FontSize * 0.85f;
    ImVec2 ts = g_font_menu->CalcTextSizeA(tfs, FLT_MAX, 0, title);
    float line_h = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, "A").y;
    float pw = fminf(ds.x * 0.6f, 900 * sc), bar_y = 36 * sc + ts.y + 30 * sc;
    for (int i = 0; i < nnotes; i++)  // (wide enough for its text, within the window)
        pw = fmaxf(pw, g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, notes[i]).x + 96 * sc);
    pw = fminf(fmaxf(pw, ts.x + 96 * sc), ds.x - 32 * sc);
    float ph = bar_y + 24 * sc + 26 * sc + line_h + (nnotes ? 14 * sc + nnotes * line_h : 0) + 40 * sc +
               (preparing ? line_h + 28 * sc : recompiling ? 54 * sc : 0);  // (Skip / Cancel)
    ImVec2 a(o.x + (ds.x - pw) * 0.5f, o.y + (ds.y - ph) * 0.5f), b(a.x + pw, a.y + ph);
    fg->AddRectFilled(a, b, PAL_NAVY, 14 * sc);
    fg->AddRect(a, b, PAL_ACCENT_A(140), 14 * sc, 0, 1.5f * sc);
    fg->AddText(g_font_menu, tfs, ImVec2((a.x + b.x - ts.x) * 0.5f, a.y + 36 * sc), PAL_ACCENT, title);
    ImVec2 ba(a.x + 48 * sc, a.y + bar_y), bb(b.x - 48 * sc, a.y + bar_y + 24 * sc);
    fg->AddRectFilled(ba, bb, PAL_WHITE_A(25), 12 * sc);
    if (f > 0) fg->AddRectFilled(ba, ImVec2(ba.x + (bb.x - ba.x) * f, bb.y), PAL_ACCENT, 12 * sc);
    char line[200];
    if (preparing) snprintf(line, sizeof line, "%d%%", (int)(f * 100));  // (the title says it)
    else snprintf(line, sizeof line, "%s   %d%%", test_busy ? "Setting up the game files..." : job.c_str(),
                  (int)(f * 100));
    ImVec2 ls = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, line);
    fg->AddText(g_font_small, sfs, ImVec2((a.x + b.x - ls.x) * 0.5f, bb.y + 26 * sc), PAL_TEXT, line);
    for (int i = 0; i < nnotes; i++) {
        ImVec2 ns = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, notes[i]);
        fg->AddText(g_font_small, sfs, ImVec2((a.x + b.x - ns.x) * 0.5f, bb.y + 26 * sc + (i + 1) * line_h + 14 * sc),
                    PAL_DIM, notes[i]);
    }
    if (recompiling) {  // Shader preparation has its own Skip action; cancellation only stops the game-code build.
        ImVec2 ca((a.x + b.x) * 0.5f - 150 * sc, b.y - 66 * sc), cb(ca.x + 300 * sc, ca.y + 44 * sc);
        bool hover = !g_cancel_build && ImGui::IsMouseHoveringRect(ca, cb, false);
        fg->AddRectFilled(ca, cb, hover ? PAL_NAVY_HI : PAL_NAVY, 8 * sc);
        const char *cancel = g_cancel_build ? "Cancelling..." : "Cancel";  // (B / Circle and Esc too)
        ImVec2 cs = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, cancel);
        fg->AddText(g_font_small, sfs, ImVec2((ca.x + cb.x - cs.x) * 0.5f, (ca.y + cb.y - cs.y) * 0.5f),
                    PAL_ACCENT, cancel);
        if ((hover && ImGui::IsMouseClicked(ImGuiMouseButton_Left)) ||
            ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false))
            g_cancel_build = true;
    }
    if (preparing) {  // Skip: the game then compiles what it needs as it goes (back / Esc too)
        const char *sk = g_prep_skip ? "Skipping..." : "Skip";
        ImVec2 ks = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, sk);
        ImVec2 ka((a.x + b.x - ks.x) * 0.5f - 22 * sc, b.y - 40 * sc - line_h - 10 * sc);
        ImVec2 kb(ka.x + ks.x + 44 * sc, ka.y + line_h + 16 * sc);
        bool hover = !g_prep_skip && !g_prep_skip_ask && ImGui::IsMouseHoveringRect(ka, kb, false);
        fg->AddRect(ka, kb, PAL_ACCENT_A(hover ? 255 : 140), 8 * sc, 0, 1.5f * sc);
        fg->AddText(g_font_small, sfs, ImVec2(ka.x + 22 * sc, ka.y + 8 * sc),
                    hover ? PAL_ACCENT : PAL_TEXT, sk);
        if (!g_prep_skip && !g_prep_skip_ask &&
            ((hover && ImGui::IsMouseClicked(ImGuiMouseButton_Left)) ||
             ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false)))
            g_prep_skip_ask = true;
    }
    if (preparing && g_prep_skip_ask && !g_prep_skip) {  // what Skip means, before it happens
        const char *q = "Shaders will compile as you play, but you may experience some pop-in.";
        const char *yes = "Yes, skip", *no = "No, wait";
        ImVec2 qs = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, q);
        ImVec2 ys = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, yes), ns = g_font_small->CalcTextSizeA(sfs, FLT_MAX, 0, no);
        float bw = fmaxf(ys.x, ns.x) + 64 * sc, bh = line_h + 20 * sc, gap = 24 * sc;
        float qw = fminf(fmaxf(qs.x, 2 * bw + gap) + 96 * sc, ds.x - 32 * sc), qh = 40 * sc + line_h + 32 * sc + bh + 36 * sc;
        fg->AddRectFilled(a, b, PAL_BLACK_A(120), 14 * sc);  // (the bar behind it dimmed)
        ImVec2 qa(o.x + (ds.x - qw) * 0.5f, o.y + (ds.y - qh) * 0.5f), qb(qa.x + qw, qa.y + qh);
        fg->AddRectFilled(qa, qb, PAL_NAVY, 14 * sc);
        fg->AddRect(qa, qb, PAL_ACCENT_A(200), 14 * sc, 0, 1.5f * sc);
        fg->AddText(g_font_small, sfs, ImVec2((qa.x + qb.x - qs.x) * 0.5f, qa.y + 40 * sc), PAL_TEXT, q);
        float by = qb.y - 36 * sc - bh, bx = (qa.x + qb.x) * 0.5f;
        ImVec2 ya(bx - gap * 0.5f - bw, by), yb(bx - gap * 0.5f, by + bh), na(bx + gap * 0.5f, by), nb(bx + gap * 0.5f + bw, by + bh);
        bool hy = ImGui::IsMouseHoveringRect(ya, yb, false), hn = ImGui::IsMouseHoveringRect(na, nb, false);
        fg->AddRect(ya, yb, PAL_ACCENT_A(hy ? 255 : 140), 8 * sc, 0, 1.5f * sc);
        fg->AddRectFilled(na, nb, PAL_ACCENT_A(hn ? 255 : 210), 8 * sc);  // (waiting: the default)
        fg->AddText(g_font_small, sfs, ImVec2((ya.x + yb.x - ys.x) * 0.5f, ya.y + 10 * sc),
                    hy ? PAL_ACCENT : PAL_TEXT, yes);
        fg->AddText(g_font_small, sfs, ImVec2((na.x + nb.x - ns.x) * 0.5f, na.y + 10 * sc), PAL_NAVY, no);
        bool click = ImGui::IsMouseClicked(ImGuiMouseButton_Left);
        // A / Enter: the highlighted default (wait); B / Esc: also wait; Yes only by clicking it or Y / Space
        if ((hy && click) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceUp, false) || ImGui::IsKeyPressed(ImGuiKey_Space, false))
            g_prep_skip = 1, g_prep_skip_ask = false;
        else if ((hn && click) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceDown, false) ||
                 ImGui::IsKeyPressed(ImGuiKey_Enter, false) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) ||
                 ImGui::IsKeyPressed(ImGuiKey_Escape, false))
            g_prep_skip_ask = false;
    }
}

// ------------------------------------------------------------------ the data folder (runtime/paths.h): another one
// picked (Settings > Prelaunch, the Game Files window), the data moved there or a fresh start, then a restart there
enum { DF_NONE, DF_ASK, DF_MOVING, DF_FAILED };
static int g_df;                  // (main thread)
static std::string g_df_pick;     // the folder picked (g_lock: the dialog calls back on any thread)
static RtDataTarget g_df_t;
static bool g_df_onedrive;        // the folder picked is synced by OneDrive too (Windows)
static std::atomic<int> g_df_step{0}, g_df_result{0};  // result: 0 running, 1 moved, -1 failed
static std::atomic<float> g_df_frac{0};
static char g_df_err[600];
static bool g_df_auto_move, g_df_auto_fresh;  // (test: LARECOMP_LAUNCHER_DATA_PICK=<folder>:move / :fresh)
static bool g_df_prev;  // the pick is the data folder used before (a new version in another folder): offered at start

static void SDLCALL picked_data(void *, const char *const *files, int) {
    if (!files || !files[0]) return;
    pthread_mutex_lock(&g_lock);
    g_df_pick = files[0];
    pthread_mutex_unlock(&g_lock);
}
// Save data (runtime/save_backup.h): backups, restore, import. A save folder picked to import comes from the dialog's thread.
static std::string g_sb_pick, g_sb_confirm;  // (g_sb_pick: g_lock; g_sb_confirm: the backup a restore waits for a yes on)
static void SDLCALL picked_saves(void *, const char *const *files, int) {
    if (!files || !files[0]) return;
    pthread_mutex_lock(&g_lock);
    g_sb_pick = files[0];
    pthread_mutex_unlock(&g_lock);
}
// Emulator saves: the dialog's thread hands us a folder; hits live in this
// buffer for as long as the Save data page is drawn.
static std::string g_emu_pick;
static SaveEmuHit g_emu_hits[16];
static int g_emu_count;
static char g_emu_dir[1024];
static SaveEmuHit g_emu_pending;
static bool g_emu_import;
static void SDLCALL picked_emu(void *, const char *const *files, int) {
    if (!files || !files[0]) return;
    pthread_mutex_lock(&g_lock);
    g_emu_pick = files[0];
    pthread_mutex_unlock(&g_lock);
}
static void emu_hit_display(SaveEmuHit *h) {
    if (h->display[0]) return;
    const char *slash = strrchr(h->path, '/');
    if (!slash) slash = strrchr(h->path, '\\');
    snprintf(h->display, sizeof h->display, "%s", slash && slash[1] ? slash + 1 : "Folder");
}
static int emu_scan(const char *dir) {
    g_emu_count = save_emu_find_under(dir, "folder", g_emu_hits, 16);
    for (int i = 0; i < g_emu_count; ++i) emu_hit_display(&g_emu_hits[i]);
    return g_emu_count;
}

static void choose_data_folder(void) { SDL_ShowOpenFolderDialog(picked_data, NULL, g_launcher_win, NULL, false); }
static void df_progress(int step, double f) { g_df_step = step, g_df_frac = (float)f; }
static void *df_move_thread(void *) {
    g_df_result = (g_df_prev ? rt_data_pull : rt_data_move)(g_df_t.path, df_progress, g_df_err, sizeof g_df_err) ? 1 : -1;
    return NULL;
}
static void df_restart(void) {
    unsetenv("LARECOMP_LAUNCHER_DATA_PICK");
    rt_paths_restart();
    snprintf(g_df_err, sizeof g_df_err, "Couldn't restart SkywardRecomp. Start it again to use the new folder.");
    g_df = DF_FAILED;
}

// The question / the move's progress, in front of everything (called at the start screen's top level)
static void data_folder_popup(float s) {
    float sc = s * 720.0f / 1080.0f;
    pthread_mutex_lock(&g_lock);
    std::string pick;
    pick.swap(g_df_pick);
    bool busy = g_busy;
    pthread_mutex_unlock(&g_lock);
    if (!pick.empty() && g_df == DF_NONE && !busy) {
        rt_data_target(pick.c_str(), &g_df_t);
        g_df_onedrive = !g_df_t.refuse[0] && plat_onedrive_synced(g_df_t.path);
        g_df = DF_ASK;
        ImGui::OpenPopup("##datafolder");
    }
    if (!ImGui::BeginPopupModal("##datafolder", NULL, ImGuiWindowFlags_AlwaysAutoResize | ImGuiWindowFlags_NoTitleBar))
        return;
    const RtDataTarget &t = g_df_t;
    const ImVec4 red(1, 0.5f, 0.4f, 1);
    ImVec2 bw(240 * sc, 0);
    ImGui::PushFont(g_font_small);
    ImGui::PushFont(g_font_menu);
    ImGui::TextColored(PAL_ACCENT_V4, g_df == DF_MOVING ? "Moving your data" : "Data folder");
    ImGui::PopFont();
    ImGui::PushTextWrapPos(900 * sc);
    bool close = false, esc = ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false);
    auto use_it = [&] {
        stop_background_prep();
        settings_save();
        if (rt_data_use(t.path, g_df_err, sizeof g_df_err)) df_restart();
        else g_df = DF_FAILED;
    };
    if (g_df == DF_ASK) {
        ImGui::TextDisabled("%s", t.path);
        if (g_df_onedrive) ImGui::TextColored(PAL_WARN_V4, "This folder is synced by OneDrive too.");
        ImGui::Spacing();
        if (t.refuse[0]) {
            ImGui::TextColored(red, "%s", t.refuse);
            ImGui::Spacing();
            close = ImGui::Button("OK", bw) || esc;
        } else if (t.has_data && g_df_prev) {
            ImGui::Text("Use existing data in this folder (saves, game files, build cache)?");
            ImGui::TextColored(PAL_WARN_V4, "Use keeps your data in %s. Don't delete that folder.", t.path);
            ImGui::Spacing();
            if (ImGui::Button("Use existing data", bw)) use_it();
            ImGui::SameLine();
            if (ImGui::Button("Move here", bw)) {
                stop_background_prep();  // (no settings_save: it would write into the target; the old folder's settings win)
                g_df = DF_MOVING, g_df_step = 0, g_df_frac = 0, g_df_result = 0;
                pthread_t th;
                if (pthread_create(&th, NULL, df_move_thread, NULL) == 0) pthread_detach(th);
                else snprintf(g_df_err, sizeof g_df_err, "Couldn't start the move."), g_df = DF_FAILED;
            }
            ImGui::SameLine();
            ImGui::SetItemDefaultFocus();
            close = ImGui::Button("Start fresh", bw) || esc;
        } else if (t.has_data) {
            ImGui::Text("This folder already has SkywardRecomp data. Use it?");
            ImGui::Spacing();
            if (ImGui::Button("Use it", bw) || g_df_auto_fresh) g_df_auto_fresh = false, use_it();
            ImGui::SameLine();
            close = ImGui::Button("Cancel", bw) || esc;
        } else {
            bool room = t.free >= t.need;
            ImGui::Text("Move your saves, settings and game files (%.1f GB) there, or start fresh?", t.bytes / 1e9);
            if (!room) ImGui::TextColored(red, "Not enough free space there to move them (%.1f GB free).", t.free / 1e9);
            ImGui::Spacing();
            ImGui::BeginDisabled(!room);
            if ((ImGui::Button("Move", bw) || g_df_auto_move) && room) {
                g_df_auto_move = false;
                stop_background_prep();
                settings_save();
                g_df = DF_MOVING, g_df_step = 0, g_df_frac = 0, g_df_result = 0;
                pthread_t th;
                if (pthread_create(&th, NULL, df_move_thread, NULL) == 0) pthread_detach(th);
                else snprintf(g_df_err, sizeof g_df_err, "Couldn't start the move."), g_df = DF_FAILED;
            }
            ImGui::EndDisabled();
            ImGui::SameLine();
            if (ImGui::Button("Start fresh", bw) || g_df_auto_fresh) g_df_auto_fresh = false, use_it();
            ImGui::SameLine();
            ImGui::SetItemDefaultFocus();
            close = ImGui::Button("Cancel", bw) || esc;
        }
    } else if (g_df == DF_MOVING) {
        static const char *const steps[] = {"Copying...", "Checking the copy...", "Removing the old copy..."};
        int r = g_df_result, k = g_df_step;
        ImGui::Text("%s", r == 1 ? "Restarting..." : steps[k < 0 ? 0 : k > 2 ? 2 : k]);
        ImGui::ProgressBar(r == 1 ? 1.0f : g_df_frac.load(), ImVec2(900 * sc, 0));
        ImGui::TextDisabled("%s", t.path);
        if (r == 1) df_restart();
        else if (r == -1) g_df = DF_FAILED;
    } else {
        ImGui::TextColored(red, "%s", g_df_err);
        ImGui::Text("Your data is still in %s", g_df_prev ? t.path : rt_data_root());
        ImGui::Spacing();
        close = ImGui::Button("OK", bw) || esc;
    }
    ImGui::PopTextWrapPos();
    ImGui::PopFont();
    if (close) g_df = DF_NONE, g_df_prev = false, ImGui::CloseCurrentPopup();
    ImGui::EndPopup();
}

static bool g_files_deleted;  // set here: the start screen goes back to setting the game files up
static void prelaunch_tab(float sc) {
    ImGui::PushStyleVar(ImGuiStyleVar_FrameRounding, 3 * sc);
    ImGui::PushStyleVar(ImGuiStyleVar_FrameBorderSize, 1);
    ImGui::PushStyleColor(ImGuiCol_Border, PAL_HAIRLINE);
    auto heading = [&](const char *t) {
        ImGui::PushFont(g_ui_caption ? g_ui_caption : g_font_small);
        ImGui::TextColored(PAL_DIM_V4, "%s", t);
        ImGui::GetWindowDrawList()->AddLine(ImVec2(ImGui::GetCursorScreenPos().x, ImGui::GetCursorScreenPos().y + 2 * sc),
                                            ImVec2(ImGui::GetWindowPos().x + ImGui::GetContentRegionAvail().x,
                                                   ImGui::GetCursorScreenPos().y + 2 * sc), PAL_HAIRLINE, 1);
        ImGui::PopFont();
        ImGui::Spacing();
    };
    heading("Game files");
    static double gb = -1;
    if (gb < 0) gb = rt_game_files_size(g_root.c_str()) / 1e9;
#ifdef _WIN32
    if (ImGui::Button("Show in Explorer")) reveal_folder(g_root);
#elif defined(__linux__)
    if (ImGui::Button("Open folder")) reveal_folder(g_root);
#else
    if (ImGui::Button("Show in Finder")) reveal_folder(g_root);
#endif
    ImGui::SameLine();
    static bool shot_del = getenv("LARECOMP_LAUNCHER_SHOT") && strstr(getenv("LARECOMP_LAUNCHER_SHOT"), ":askdelete");
    if (ImGui::Button("Delete game files") || shot_del) ImGui::OpenPopup("##delfiles"), shot_del = false;  // (test: :askdelete)
    if (ImGui::BeginPopupModal("##delfiles", NULL, ImGuiWindowFlags_AlwaysAutoResize | ImGuiWindowFlags_NoTitleBar)) {
        ImGui::PushFont(g_font_menu);
        ImGui::TextColored(PAL_WARN_V4, "Are you sure?");
        ImGui::PopFont();
        ImGui::Text("This deletes SkywardRecomp's copy of the game files (%.1f GB).", gb);
        ImGui::TextDisabled("Saves and settings are kept. Your own game files aren't touched.");
        if (rt_dev_mode()) {  // (a source checkout: the files are the project's own extracted/)
            bool abs = !g_root.empty() && (g_root[0] == '/' || (g_root.size() > 1 && g_root[1] == ':'));
            std::string where = abs ? g_root : std::string(rt_data_root()) + "/" + g_root;
            ImGui::TextColored(PAL_ERR_V4, "Dev checkout: this is %s", where.c_str());
        }
        ImGui::Spacing();
        if (ImGui::Button("Delete", ImVec2(220 * sc, 0))) {
            stop_background_prep();
            bool ok = rt_remove_game_files(g_root.c_str());  // (runtime/paths.c: only what the extraction made)
            game_files_changed();
            set_job(ok ? "Game files deleted." : "Could not delete the game files (not in SkywardRecomp's data folder?).", !ok);
            g_files_deleted = true, gb = -1;
            ImGui::CloseCurrentPopup();
        }
        ImGui::SameLine();
        ImGui::SetItemDefaultFocus();
        if (ImGui::Button("Cancel", ImVec2(220 * sc, 0)) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) ||
            ImGui::IsKeyPressed(ImGuiKey_Escape, false))
            ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }
    ImGui::Spacing();
    ImGui::Spacing();
    heading("Data folder");
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("%s", rt_data_root());
    ImGui::PopTextWrapPos();
    const char *fixed = rt_data_root_fixed();
    ImGui::BeginDisabled(fixed != NULL);
    if (ImGui::Button("Change...")) choose_data_folder();
    ImGui::EndDisabled();
    if (fixed) ImGui::SameLine(), ImGui::TextDisabled("%s", fixed);
    static const bool kShowGameFont = false;  // (the person: hide the importer, keep the code path)
    if (kShowGameFont) {
    ImGui::Spacing();
    heading("Game font");
    import_fonts();
    bool fs = have_font(FONT_STD, 4), fl = have_font(FONT_LANG, 8), fe = have_font(FONT_EXT, 2);
    ImGui::Text("Text: %s    Chinese / Korean: %s    Button icons: %s",
                fs ? "Nintendo font (imported)" : "substitute (this OS's, per language)",
                fl ? "Nintendo font (imported)" : "substitute", fe ? "imported" : "substitute");
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("Fonts aren't included. For the original look, import your own copies of "
                        "nintendo_udsg-r_std_003.bfttf (text), the same-named files for Chinese and Korean "
                        "(nintendo_udsg-r_org_zh-cn_003, nintendo_udsg-r_ext_zh-cn_003, nintendo_udjxh-db_zh-tw_003, "
                        "nintendo_udsg-r_ko_003) and nintendo_ext_003.bfttf (button icons). "
                        ".ttf versions with the same names work too.");
    ImGui::PopTextWrapPos();
    if (!g_font_msg.empty()) ImGui::TextWrapped("%s", g_font_msg.c_str());
    static const SDL_DialogFileFilter font_f[] = {{"Switch fonts", "bfttf;ttf"}};
    if (ImGui::Button("Import fonts")) SDL_ShowOpenFileDialog(picked_fonts, NULL, g_launcher_win, font_f, 1, NULL, true);
    if (fs || fl || fe) {
        ImGui::SameLine();
        if (ImGui::Button("Use substitute font")) remove_fonts();
    }
    }
    ImGui::PopStyleColor();
    ImGui::PopStyleVar(2);
}

// SKY-32 status checklist rows. These read the same checks as the rest of the
// launcher; when SKY-31 lands, swap these for the shared LauncherState value.
enum class StatusCheckLevel { Ok, Warning, Error, Neutral };  // Neutral: not known, says nothing about "ready"

struct StatusCheckRow {
    StatusCheckLevel level;
    std::string detail;
};

static StatusCheckRow status_check_game_files(const std::string &status)
{
    if (status == "Wrong version of the game")
        return { StatusCheckLevel::Ok, "Ready" };  // the version row owns this
    if (status.rfind("Game files incomplete", 0) == 0)
        return { StatusCheckLevel::Error, "Incomplete, copy again" };
    if (status == "Game code not built yet")
        return { StatusCheckLevel::Error, "Set up to build" };
    if (!status.empty())
        return { StatusCheckLevel::Error, "Not set up" };
    if (files_changed(g_root))
        return { StatusCheckLevel::Warning, "Damaged or changed" };
    return { StatusCheckLevel::Ok, "Ready" };
}

static StatusCheckRow status_check_version(const std::string &status)
{
    if (status == "Wrong version of the game")
        return { StatusCheckLevel::Error, "Wrong version" };
    static std::string version_label;  // cached: reading the release is not free per frame
    static int label_of = -1;
    if (label_of != g_files_changes.load()) {
        label_of = g_files_changes.load();
        char label[64];
        const std::string exefs = g_root.empty() ? std::string() : g_root + "/exefs";
        const char *name = game_release_label(exefs.c_str(), label, sizeof(label));
        version_label = name ? name : "";
    }
    if (version_label.empty())
        return { StatusCheckLevel::Warning, "Unknown" };
    return { StatusCheckLevel::Ok, version_label };
}

static StatusCheckRow status_check_update()
{
    pthread_mutex_lock(&g_update_lock);
    const int state = g_update_state;
    const bool available = !g_update_tag.empty();
    pthread_mutex_unlock(&g_update_lock);
    if (state == 1)
        return { StatusCheckLevel::Ok, "Checking" };
    if (state == 3)
        return { StatusCheckLevel::Neutral, "Check failed" };  // no update known: not a reason to hedge the headline
    if (state == 2 && available)
        return { StatusCheckLevel::Warning, "Update available" };
    if (state == 2)
        return { StatusCheckLevel::Ok, "Up to date" };
    return { StatusCheckLevel::Neutral, "Not checked" };  // state 0: never started or disabled
}

static StatusCheckRow status_check_configuration()
{
    if (g_root.empty())
        return { StatusCheckLevel::Error, "Not set" };
    if (g_found.empty())
        return { StatusCheckLevel::Warning, "Not detected" };
    return { StatusCheckLevel::Ok, "Ready" };
}

static ImVec4 status_check_color(StatusCheckLevel level)
{
    if (level == StatusCheckLevel::Ok)
        return PAL_OK_V4;
    if (level == StatusCheckLevel::Warning)
        return PAL_WARN_V4;
    if (level == StatusCheckLevel::Neutral)
        return PAL_DIM_V4;
    return PAL_ERR_V4;
}

// Bottom-anchored at `bottom` (window y) so the headline, 4 rows and the hint never run off the screen.
static void draw_status_checklist(const std::string &status, bool busy, float x0, float bottom, float wrap_w)
{
    StatusCheckRow rows[4] = {
        status_check_game_files(status),
        status_check_version(status),
        status_check_update(),
        status_check_configuration(),
    };
    if (busy)
        rows[0] = { StatusCheckLevel::Warning, "Setting up..." };
    static const char *labels[4] = { "Game files", "Version", "Update", "Configuration" };

    const bool blocked = !busy && (rows[0].level == StatusCheckLevel::Error ||
                                   rows[1].level == StatusCheckLevel::Error ||
                                   rows[3].level == StatusCheckLevel::Error);
    const bool changed = !busy && !blocked && rows[0].level == StatusCheckLevel::Warning;
    const bool optional_update = rows[2].level == StatusCheckLevel::Warning;
    const char *headline = busy ? "Setting up the game files..."
                         : blocked ? "Setup required"
                         : changed ? "Playable, check the game files"
                         : optional_update ? "Playable, update optional" : "Ready to Play";
    const StatusCheckLevel head_level = blocked ? StatusCheckLevel::Error
                                      : (busy || changed || optional_update) ? StatusCheckLevel::Warning
                                                                              : StatusCheckLevel::Ok;
    const char *hint = busy ? "Set up the game files to play."
                     : !status.empty() ? status_hint(status)
                     : changed ? CHANGED_HINT : nullptr;

    const float lh = ImGui::GetTextLineHeightWithSpacing();
    const bool no_update_row = in_recomplauncher();  // (RecompLauncher handles updates: "Not checked" would read as a fault)
    float h = (no_update_row ? 4 : 5) * lh;
    if (hint)
        h += ImGui::CalcTextSize(hint, nullptr, false, wrap_w).y + 2;
    ImGui::SetCursorPos(ImVec2(x0, bottom - h));
    ImGui::TextColored(status_check_color(head_level), "%s", headline);

    for (int i = 0; i < 4; ++i) {
        if (i == 2 && no_update_row) continue;
        ImGui::SetCursorPosX(x0);
        const StatusCheckRow &row = rows[i];
        if (row.level == StatusCheckLevel::Ok) {
            // The Switch font has no checkmark glyph; draw one with lines.
            const ImVec2 p = ImGui::GetCursorScreenPos();
            const float u = ImGui::GetTextLineHeight();
            const ImU32 green = PAL_OK;
            ImGui::GetWindowDrawList()->AddLine(ImVec2(p.x, p.y + u * 0.55f),
                                                ImVec2(p.x + u * 0.22f, p.y + u * 0.82f), green, 2);
            ImGui::GetWindowDrawList()->AddLine(ImVec2(p.x + u * 0.22f, p.y + u * 0.82f),
                                                ImVec2(p.x + u * 0.68f, p.y + u * 0.18f), green, 2);
            ImGui::SetCursorPosX(x0 + u * 1.25f);
        } else {
            ImGui::TextColored(status_check_color(row.level), "%s",
                               row.level == StatusCheckLevel::Error ? "x"
                               : row.level == StatusCheckLevel::Warning ? "!" : "-");
            ImGui::SameLine();
        }
        ImGui::TextColored(PAL_TEXT2_V4, "%s", labels[i]);
        ImGui::SameLine();
        ImGui::TextDisabled("%s", row.detail.c_str());
    }
    if (hint) {
        ImGui::SetCursorPosX(x0);
        ImGui::PushTextWrapPos(x0 + wrap_w);
        ImGui::TextDisabled("%s", hint);
        ImGui::PopTextWrapPos();
    }
}

// Save data table and actions, shared by Game Files > More and Settings > Saves.
static void save_data_ui(float sc, bool busy) {
    if (!busy) {
        opt_section("Save data");
        {
            SaveBackup last;
            char when[32] = "";
            if (save_backup_list(rt_data_root(), &last, 1) > 0) {
                time_t t = (time_t)last.when;
                strftime(when, sizeof when, "%Y-%m-%d %H:%M", localtime(&t));
                ImGui::TextDisabled("Last backup: %s%s", when, strstr(last.name, "-auto") ? " (auto)" : "");
            } else {
                ImGui::TextDisabled("No backups yet.");
            }
        }
        char why[512] = "", made[64] = "";
        static char msg[512];
        static bool bad;
        static double msg_at;  // (when the result was set: a success shows for a while, then goes)
        static bool pop_ask;     // (the pop-up that asks before a restore)
        static bool pop_del;     // (the pop-up that asks before a backup is deleted)
        static std::string ask_name, ask_when, ask_size, del_name, del_when;
        auto report = [&](bool ok, const char *done, const char *err, bool popup = true) {
            bad = !ok;
            snprintf(msg, sizeof msg, "%s", ok ? done : (err && *err ? err : done));
            msg_at = ImGui::GetTime();
            (void)popup;
        };
        std::string picked_dir;
        pthread_mutex_lock(&g_lock);
        picked_dir.swap(g_sb_pick);
        pthread_mutex_unlock(&g_lock);
        if (!picked_dir.empty()) {
            bool ok = save_backup_import(rt_data_root(), picked_dir.c_str(), why, sizeof why);
            if (ok) set_job("Save data imported."); else set_job("Could not import the save data.", true, why);
            report(ok, "Save data imported. Your previous saves were backed up first.", why);
        }
        // The result of the last action, right under the heading where it is seen (not below the lists, off screen)
        if (msg[0] && !bad && ImGui::GetTime() - msg_at > 12) msg[0] = 0;  // (a failure stays until the next action)
        if (msg[0]) {
            ImVec4 c = bad ? PAL_ERR_V4 : PAL_OK_V4;
            ImVec2 p0 = ImGui::GetCursorScreenPos();
            float w = ImGui::GetContentRegionAvail().x, pad = ImGui::GetFontSize() * 0.6f;
            ImVec2 sz = ImGui::CalcTextSize(msg, NULL, false, w - 2 * pad);
            ImDrawList *dl = ImGui::GetWindowDrawList();
            ImVec2 p1(p0.x + w, p0.y + sz.y + 2 * pad);
            dl->AddRectFilled(p0, p1, ImGui::ColorConvertFloat4ToU32(ImVec4(c.x, c.y, c.z, 0.18f)), pad * 0.6f);
            dl->AddRect(p0, p1, ImGui::ColorConvertFloat4ToU32(c), pad * 0.6f);
            ImGui::SetCursorScreenPos(ImVec2(p0.x + pad, p0.y + pad));
            ImGui::PushTextWrapPos(ImGui::GetCursorPosX() + w - 2 * pad);
            ImGui::TextColored(c, "%s", msg);
            ImGui::PopTextWrapPos();
            ImGui::SetCursorScreenPos(p0);
            ImGui::Dummy(ImVec2(w, sz.y + 2 * pad + pad * 0.5f));
        }
        ImGui::PushFont(g_font_small);
        ImGui::PushTextWrapPos(0);
        if (save_backup_current_rando(rt_data_root())) {
            char setlbl[96];
            save_backup_current_set(rt_data_root(), setlbl, sizeof setlbl);
            ImGui::TextColored(PAL_WARN_V4, "Randomizer save set: %s", setlbl);
            ImGui::TextDisabled("Saves: %s/rando/%s/save - kept apart from the normal game's saves (different item worlds).",
                                rt_data_root(), setlbl);
        } else {
            ImGui::TextDisabled("Saves: %s/save", rt_data_root());  // (the normal game: nothing randomizer about this page)
        }
        ImGui::PopTextWrapPos();
        ImGui::PopFont();
        if (opt_action("Back up now", "", "Copies your saves to the backups "
                       "folder. An unchanged save is not backed up twice; the newest 20 are kept.", true)) {
            bool ok = save_backup_create(rt_data_root(), made, sizeof made, why, sizeof why);
            if (ok) set_job("Saves backed up."); else set_job("Could not back up the saves.", true, why);
            {
                char done[160];
                snprintf(done, sizeof done, made[0] ? "Saves backed up (%s)." : "Save data unchanged: no new backup needed.", made);
                report(ok, done, why);
            }
        }
        if (opt_action("Import save...", "", "Takes saves from a folder: a backup folder, or one with "
                       "wiiking2.sav, savedataN.bin or zelda.sav (and skip.dat / screenshots). Your current saves "
                       "are backed up first.", true))
            SDL_ShowOpenFolderDialog(picked_saves, NULL, g_launcher_win, NULL, false);

        // Emulator saves found on this PC (runtime/save_emu.c): the folders they were read from, and one Import a row.
        static SaveEmuHit hits[8];
        static int nhits = -1;
        static double scanned;
        if (nhits < 0 || ImGui::GetTime() - scanned > 15) nhits = save_emu_find(hits, 8), scanned = ImGui::GetTime();
        opt_section("Emulator saves");
        if (nhits > 0) {
            ImGui::PushFont(g_font_small);
            if (ImGui::BeginTable("##emusaves", 5,
                                  ImGuiTableFlags_RowBg | ImGuiTableFlags_BordersInnerH | ImGuiTableFlags_SizingStretchProp)) {
                ImGui::TableSetupColumn("Emulator");
                ImGui::TableSetupColumn("Profile");
                ImGui::TableSetupColumn("Modified");
                ImGui::TableSetupColumn("Folder");
                ImGui::TableSetupColumn("Action");
                ImGui::TableHeadersRow();
                for (int i = 0; i < nhits; i++) {
                    char when[32] = "";
                    time_t t = (time_t)hits[i].when;
                    struct tm *lt = t > 0 ? localtime(&t) : NULL;
                    if (lt) strftime(when, sizeof when, "%Y-%m-%d %H:%M", lt);
                    const char *name = hits[i].display[0] ? hits[i].display : hits[i].emu;
                    ImGui::TableNextRow();
                    ImGui::PushID(hits[i].path);
                    ImGui::TableSetColumnIndex(0);
                    ImGui::TextUnformatted(name);
                    ImGui::TableSetColumnIndex(1);
                    ImGui::TextUnformatted(hits[i].profile);
                    ImGui::TableSetColumnIndex(2);
                    ImGui::TextUnformatted(when);
                    ImGui::TableSetColumnIndex(3);
                    ImGui::TextUnformatted(hits[i].path);
                    if (ImGui::IsItemHovered()) ImGui::SetTooltip("%s", hits[i].path);  // (clipped to the column)
                    ImGui::TableSetColumnIndex(4);
                    if (ImGui::SmallButton("Import")) {
                        g_sb_confirm = std::string("emusave:") + hits[i].path;
                        g_emu_pending = hits[i];
                    }
                    ImGui::PopID();
                }
                ImGui::EndTable();
            }
            ImGui::PopFont();
        } else {
            char where[900] = "";
            save_emu_where(where, sizeof where);
            ImGui::PushTextWrapPos(0);
            if (where[0]) ImGui::TextDisabled("No emulator saves found in: %s", where);
            else ImGui::TextDisabled("No emulator saves found. Looked in the emulators' data folders and on mounted Windows drives "
                                     "(mount the drive first). Use Import save... to pick a folder yourself.");
            ImGui::PopTextWrapPos();
        }
        bool emu_asking = g_sb_confirm.rfind("emusave:", 0) == 0;
        if (emu_asking && opt_action("Import it now", "", "Replaces your current saves. They are backed up first.", true)) {
            g_sb_confirm.clear();
            char running[48] = "";
            if (save_emu_running(running, sizeof running))
                set_job(std::string("Close ") + running + " first.", true, "The emulator may overwrite the save while it runs.");
            else if (save_backup_import(rt_data_root(), g_emu_pending.path, why, sizeof why)) {
                char saved[96];
                snprintf(saved, sizeof saved, "Save imported from %s.", g_emu_pending.display);
                set_job(saved);
                report(true, saved, NULL);
                nhits = -1;  // (the row's date changed: scan again)
            } else {
                set_job("Could not import the save.", true, why);
                report(false, NULL, why);
            }
        }
        static SaveBackup list[SAVE_BACKUP_KEEP];
        int nb = save_backup_list(rt_data_root(), list, SAVE_BACKUP_KEEP);
        if (nb) {
            opt_section("Backups");
            // The save-set column only where it means something (a randomizer save set in use or among the backups): on
            // a normal game the list stays the plain four columns.
            bool show_set = save_backup_current_rando(rt_data_root());
            for (int i = 0; i < nb && !show_set; i++) show_set = save_backup_is_randomizer(rt_data_root(), list[i].name);
            ImGui::PushFont(g_font_small);
            if (ImGui::BeginTable("##backups", show_set ? 5 : 4,
                                  ImGuiTableFlags_RowBg | ImGuiTableFlags_BordersInnerH | ImGuiTableFlags_SizingStretchProp)) {
                ImGui::TableSetupColumn("When");
                if (show_set) ImGui::TableSetupColumn("Set");
                ImGui::TableSetupColumn("Type");
                ImGui::TableSetupColumn("Size");
                ImGui::TableSetupColumn("Action");
                ImGui::TableHeadersRow();
                for (int i = 0; i < nb; i++) {
                    char when[48], size[32];
                    time_t t = (time_t)list[i].when;
                    strftime(when, sizeof when, "%Y-%m-%d %H:%M:%S", localtime(&t));
                    snprintf(size, sizeof size, "%.1f MB", list[i].bytes / 1e6);
                    auto ask = [&] {
                        ask_name = list[i].name, ask_when = when, ask_size = size;
                        pop_ask = true;
                    };
                    ImGui::TableNextRow();
                    ImGui::TableSetColumnIndex(0);
                    ImGui::PushID(list[i].name);
                    if (ImGui::Selectable(when, false)) ask();
                    int col = 1;
                    if (show_set) {
                        ImGui::TableSetColumnIndex(col++);
                        const bool r = save_backup_is_randomizer(rt_data_root(), list[i].name);
                        ImGui::TextColored(r ? PAL_WARN_V4 : PAL_TEXT2_V4, "%s", r ? "Randomizer" : "Normal");
                    }
                    ImGui::TableSetColumnIndex(col++);
                    ImGui::TextUnformatted(strstr(list[i].name, "-auto") ? "Auto" : "Manual");
                    ImGui::TableSetColumnIndex(col++);
                    ImGui::TextUnformatted(size);
                    ImGui::TableSetColumnIndex(col);
                    if (ImGui::SmallButton("Restore")) ask();
                    ImGui::SameLine();
                    if (ImGui::SmallButton("Delete")) {
                        del_name = list[i].name, del_when = when, pop_del = true;
                    }
                    ImGui::PopID();
                }
                ImGui::EndTable();
            }
            ImGui::PopFont();
        }
        bool asking = !g_sb_confirm.empty() && g_sb_confirm.rfind("import:", 0) != 0 &&
                      g_sb_confirm.rfind("export:", 0) != 0;
        if (asking && opt_action("Cancel", "", "Keeps your current saves.", true)) {
            g_sb_confirm.clear();
            report(true, "Cancelled.", NULL, false);
        }
        if (opt_action("Open backups folder", "", "Shows the folder the backups are kept in.", true)) {
            std::string dir = std::string(rt_data_root()) + "/backups";
            mkdir(dir.c_str(), 0755);
            if (SDL_OpenURL(("file:///" + dir).c_str()) == 0) report(true, "Backups folder opened.", NULL, false);
            else report(false, NULL, "Couldn't open the backups folder.");
        }

        // Pop-ups (modal): the question before a restore, and the result of every action.
        ImGuiViewport *vp = ImGui::GetMainViewport();
        ImVec2 mid(vp->Pos.x + vp->Size.x * 0.5f, vp->Pos.y + vp->Size.y * 0.5f);
        float pw = std::min(520.f * sc, vp->Size.x * 0.9f);
        if (pop_ask) ImGui::OpenPopup("Restore saves?##sd"), pop_ask = false;
        else if (pop_del) ImGui::OpenPopup("Delete this backup?##sd"), pop_del = false;
        ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * sc, 36 * sc));
        ImGui::PushStyleVar(ImGuiStyleVar_WindowRounding, 12 * sc);
        ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(10 * sc, 12 * sc));
        ImGui::SetNextWindowPos(mid, ImGuiCond_Always, ImVec2(0.5f, 0.5f));
        ImGui::SetNextWindowSize(ImVec2(pw, 0));
        if (ImGui::BeginPopupModal("Restore saves?##sd", NULL, ImGuiWindowFlags_NoMove | ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_AlwaysAutoResize)) {
            ImGui::PushFont(g_font_menu);
            ImGui::TextColored(PAL_ACCENT_V4, "Restore this backup?");
            ImGui::PopFont();
            ImGui::PushTextWrapPos(pw - 24 * sc);
            ImGui::Text("Backup of %s (%s).", ask_when.c_str(), ask_size.c_str());
            ImGui::TextDisabled("Your current saves are backed up first, so you can undo this.");
            ImGui::PopTextWrapPos();
            ImGui::Spacing();
            bool go = false, cancel = ImGui::IsKeyPressed(ImGuiKey_Escape);
            if (ImGui::Button("Restore", ImVec2(150 * sc, 0))) go = true;
            ImGui::SetItemDefaultFocus();
            ImGui::SameLine();
            if (ImGui::Button("Cancel", ImVec2(150 * sc, 0))) cancel = true;
            if (go) {
                bool ok = save_backup_restore(rt_data_root(), ask_name.c_str(), why, sizeof why);
                char done[300];
                snprintf(done, sizeof done, "Saves restored from the backup of %s.\nThe saves you had were backed up first. "
                         "Start the game to use the restored saves.", ask_when.c_str());
                if (ok) set_job("Saves restored."); else set_job("Could not restore the saves.", true, why);
                report(ok, done, ok ? NULL : why);
                ImGui::CloseCurrentPopup();
            } else if (cancel) ImGui::CloseCurrentPopup();
            ImGui::EndPopup();
        }
        ImGui::SetNextWindowPos(mid, ImGuiCond_Always, ImVec2(0.5f, 0.5f));
        ImGui::SetNextWindowSize(ImVec2(pw, 0));
        if (ImGui::BeginPopupModal("Delete this backup?##sd", NULL, ImGuiWindowFlags_NoMove | ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_AlwaysAutoResize)) {
            ImGui::PushFont(g_font_menu);
            ImGui::TextColored(PAL_WARN_V4, "Delete this backup?");
            ImGui::PopFont();
            ImGui::PushTextWrapPos(pw - 24 * sc);
            ImGui::Text("The backup of %s.", del_when.c_str());
            ImGui::TextDisabled("Your saves are not touched. Other backups stay.");
            ImGui::PopTextWrapPos();
            ImGui::Spacing();
            bool go = false, cancel = ImGui::IsKeyPressed(ImGuiKey_Escape);
            if (ImGui::Button("Delete", ImVec2(150 * sc, 0))) go = true;
            ImGui::SameLine();
            ImGui::SetItemDefaultFocus();
            if (ImGui::Button("Cancel", ImVec2(150 * sc, 0))) cancel = true;
            if (go) {
                report(save_backup_delete(rt_data_root(), del_name.c_str(), why, sizeof why), "Backup deleted.", why, false);
                ImGui::CloseCurrentPopup();
            } else if (cancel) ImGui::CloseCurrentPopup();
            ImGui::EndPopup();
        }
        ImGui::PopStyleVar(3);
    }
}

static void save_data_tab(float sc) { save_data_ui(sc, false); }

static void setup_page(float sc, bool busy, std::string &status) {  // the Game Files page (shell)
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    bool typing = ui_text_busy();
    ImGui::Spacing();

    pthread_mutex_lock(&g_lock);
    std::string src = g_src, job = g_job, job_hint = g_job_hint, found = g_found, job_tech = g_job_tech, upick = g_update_pick, kpick = g_keys_pick;
    bool failed = g_job_failed;
    int job_kind = g_job_kind;
    bool scan_base = g_scan_base, scan_update = g_scan_update, scan_keys = g_scan_keys, scan_nsp = g_scan_nsp;
    static bool prev_busy;
    if (busy != prev_busy) g_copied_ok = -1;  // (a setup just ran or ended)
    prev_busy = busy;
    int copied_ok = g_copied_ok;
    pthread_mutex_unlock(&g_lock);
    if (copied_ok < 0) {  // once per pick / setup, not every frame
        copied_ok = check_copied_files(g_root).empty();
        pthread_mutex_lock(&g_lock);
        g_copied_ok = copied_ok;
        pthread_mutex_unlock(&g_lock);
    }
    bool ready = status.empty() && !busy;  // (set up: the window offers to delete them)
    static double files_gb = -1;
    // chosen: "Selected" with a green check (long paths ran over the label); the path is in the
    // explanation, and choosing again opens the picker again
    std::string src_v = src.empty() ? "Choose..." : "Selected";
    auto check_left_of_value = [&](bool chosen, const std::string &v) {
        if (!chosen) return;
        ImVec2 rb = ImGui::GetItemRectMax(), ra = ImGui::GetItemRectMin();
        float fs = ImGui::GetFontSize(), vw = ImGui::CalcTextSize(v.c_str()).x;
        float x = rb.x - 16 * sc - vw - fs * 0.95f, cy = (ra.y + rb.y) * 0.5f, u = fs * 0.62f;
        ImU32 g = PAL_OK;
        ImDrawList *dl = ImGui::GetWindowDrawList();
        dl->AddLine(ImVec2(x, cy), ImVec2(x + u * 0.35f, cy + u * 0.35f), g, fs * 0.11f);
        dl->AddLine(ImVec2(x + u * 0.35f, cy + u * 0.35f), ImVec2(x + u, cy - u * 0.4f), g, fs * 0.11f);
    };
    // two sentences at most; the version is under Advanced details, the folder picture under "Show example"
    const std::string src_d = "Choose the folder with your own copy of the game, or its .nsp/.xci/.nup (or decrypted .dnsp/.dxci) package. "
                              "Then set it up once: it copies and compiles what SkywardRecomp needs.";
    const std::string &job_line = job;

    opt_begin("##files", sc);
    if (!ready) {
        opt_section("Your game");
        if (busy) opt_disable_next();
        static const SDL_DialogFileFilter nsp_f[] = {{"Switch package", "nsp;dnsp;nup"}, {"All files", "*"}};
        static const SDL_DialogFileFilter keys_f[] = {{"Switch keys", "keys"}, {"All files", "*"}};
        // One picker for the whole set: the scan fills the checklist below and we ask only for what it
        // could not find.
        if (opt_action("Choose Game Files", src_v.c_str(), src_d.c_str(), true))
            SDL_ShowOpenFolderDialog(picked, NULL, g_launcher_win, NULL, false);
        check_left_of_value(!src.empty(), src_v);

        auto base_name = [](const std::string &path) {
            size_t i = path.find_last_of("/\\");
            return i == std::string::npos ? path : path.substr(i + 1);
        };
        const bool is_nsp = picked_needs_keys();  // (SKY-34's rule: only an encrypted package (.nsp/.xci) needs prod.keys, its update is optional; a decrypted .dnsp/.dxci needs none, #36)
        const bool is_plain = picked_plain_package();
        const std::string key_file = detected_key_file();
        const bool have_files = scan_base || copied_ok;
        const bool have_update = scan_update || !upick.empty();
        if (!src.empty()) {  // the scan's checklist: one line each, the result coloured
            auto check = [&](const char *name, const char *val, bool good, bool bad) {
                ImGui::TextColored(PAL_DIM_V4, "%s", name);
                ImGui::SameLine(ImGui::GetFontSize() * 7);
                ImGui::TextColored(good ? PAL_OK_V4 : bad ? PAL_WARN_V4 : PAL_DIM_V4, "%s", val);
            };
            check("Game files", have_files ? "Found" : "Missing", have_files, !have_files);
            check("Update 1.0.1", have_update ? "Found" : "Not chosen (optional)", have_update, false);
            if (is_nsp) check("prod.keys", key_file.empty() ? "Missing" : "Found", !key_file.empty(), key_file.empty());
            else if (is_plain) check("prod.keys", "Not needed (decrypted)", true, false);
            if (!have_files)
                ImGui::TextDisabled("Choose a folder with exefs/ and romfs/, or a .nsp/.xci/.nup/.dnsp/.dxci.");
        }
        if (!src.empty() && have_files && update_field_applies()) {  // optional: never blocks Set up
            std::string upd_v = upick.empty() ? "Choose..." : base_name(upick);
            if (busy) opt_disable_next();
            if (opt_action("Choose update (optional)", upd_v.c_str(), "Optional. Adds version 1.0.1 over the base game; 1.0.0 works too.", true))
                SDL_ShowOpenFileDialog(picked_update, NULL, g_launcher_win, nsp_f, 2, NULL, false);
            check_left_of_value(!upick.empty(), upd_v);
        }
        if (!src.empty() && is_nsp) {  // (stays visible once found, to show and change it)
            std::string keys_v = key_file.empty() ? "Choose..." : "Key file detected";
            if (busy) opt_disable_next();
            if (opt_action("Choose prod.keys", keys_v.c_str(), "Only needed for a .nsp/.xci package: your prod.keys, if it is not next to the package.", true))
                SDL_ShowOpenFileDialog(picked_keys, NULL, g_launcher_win, keys_f, 2, NULL, false);
            check_left_of_value(!key_file.empty(), keys_v);
        }
        // ONE big primary button; it looks enabled as soon as there is something to set up
        {
            const bool can = !busy && !(src.empty() && !copied_ok);
            const bool resume = !busy && src.empty() && resumable_build();
            const char *bl = busy ? "Working..." : resume ? "Resume Game Code" : "Set Up Game";
            ImGui::Dummy(ImVec2(0, 8 * sc));
            ImGui::PushFont(g_font_menu);
            ImGui::PushStyleVar(ImGuiStyleVar_FrameRounding, 14 * sc);
            ImGui::PushStyleColor(ImGuiCol_Button, can ? ImGui::ColorConvertU32ToFloat4(PAL_ACCENT_DIM) : ImGui::ColorConvertU32ToFloat4(PAL_A(PAL_ACCENT_DIM, 200)));
            ImGui::PushStyleColor(ImGuiCol_ButtonHovered, ImGui::ColorConvertU32ToFloat4(can ? PAL_ACCENT : PAL_A(PAL_ACCENT_DIM, 200)));
            ImGui::PushStyleColor(ImGuiCol_Border, PAL_ACCENT_V4);
            ImGui::PushStyleVar(ImGuiStyleVar_FrameBorderSize, can ? 2 * sc : 0);
            if (ImGui::Button(bl, ImVec2(-1, 78 * sc)) && can) {
                pthread_mutex_lock(&g_lock);
                g_busy = true;
                pthread_mutex_unlock(&g_lock);
                pthread_t t;
                pthread_create(&t, NULL, extract_thread, NULL);
                pthread_detach(t);
            }
            ImGui::PopStyleVar(2);
            ImGui::PopStyleColor(3);
            ImGui::PopFont();
        }
        files_gb = -1;  // (re-measured after a setup)
    } else {
        // DELETE: frees SkywardRecomp's copy (runtime/paths.c removes only what the setup made, only inside
        // the data root). Saves, settings and the user's own files stay.
        if (files_gb < 0) files_gb = rt_game_files_size(g_root.c_str()) / 1e9;
        char gb[32];
        snprintf(gb, sizeof gb, "%.1f GB", files_gb);
        opt_section("Game files");
        if (!g_confirm_delete) {
            if (opt_action("Delete game files", gb, "Frees the space SkywardRecomp's copy of the game files takes. "
                           "Saves and settings are kept, and your own game files aren't touched: you can "
                           "set the game files up again from them.", true))
                g_confirm_delete = true;
        } else {
            if (opt_action("Yes, delete them", gb, "Deletes the extracted game files now.", true)) {
                stop_background_prep();
                bool ok = rt_remove_game_files(g_root.c_str());
                game_files_changed();
                status = check_game_files(g_root);
                if (ok) set_job("Game files deleted.");
                else set_job("Couldn't delete the game files", true, "They aren't in SkywardRecomp's data folder, "
                             "so they were left alone.");
                if (!status.empty()) g_bg = 0;
                g_confirm_delete = false, files_gb = -1;
            }
            if (opt_action("Cancel", "", "Keeps the game files.", true)) g_confirm_delete = false;
        }
    }
    ImGui::Dummy(ImVec2(0, 6 * sc));
    if (ImGui::CollapsingHeader("More")) {  // storage, build cache and saves: not part of the first run
    {  // where all of it is kept: another folder (a bigger drive)
        const char *fixed = rt_data_root_fixed();
        std::string d = std::string("Where SkywardRecomp keeps game files, saves and settings.\n\n") +
                        rt_data_root() + (fixed ? std::string("\n\n") + fixed : "");
        opt_section("Storage");
        if (busy || fixed) opt_disable_next();
        if (opt_action("Data folder", "Change...", d.c_str(), true)) choose_data_folder();
    }
    bool code_rebuild = check_copied_files(g_root).empty() && gamebuild_available();
    if (!busy && (has_build_cache() || code_rebuild || status.empty())) {
        opt_section("Build cache");
        if (code_rebuild && opt_action("Rebuild game code", "", "Builds the game code again from the game files. "
                                       "Pieces that didn't change are reused.", true)) {
            char why[512] = "";
            g_build_cache_changed = true;
            if (build_cache_rebuild(g_root.c_str(), why, sizeof why)) start_game_code_update();
            else set_job("Could not rebuild the game code.", true, why);
        }
        if (status.empty()) {
            if (g_bg_prep) opt_disable_next();  // (its growth would be saved again by this process)
            if (opt_action("Rebuild shader cache", g_bg_prep ? "Preparing..." : "", "Removes the saved shader "
                           "cache and restarts SkywardRecomp to prepare the shaders again.", true)) {
                stop_background_prep();
                settings_save();
                shader_cache_freeze();  // (Windows: this process waits out the restarted one, its saver alive)
                for (const char *f : {"cache/vk_pipelines.bin", "cache/vk_pipelines.bin.tag",
                                      "cache/shaders.metalarchive", "cache/shaders.metalarchive.tag"})
                    remove(f);  // (relative to the data folder: the working directory)
                plat_remove_tree("cache/spirv");
                fprintf(stderr, "[launcher] shader cache removed: restarting\n");
                rt_paths_restart();
                set_job("Shader cache removed.", true, "Start SkywardRecomp again to prepare the shaders.");
            }
        }
        if (has_build_cache() && opt_action("Clear build cache", "", "Removes the saved game-code build files. "
                                            "The next setup compiles everything again.", true)) {
            char why[512] = "";
            g_build_cache_changed = true;
            if (build_cache_clear(g_root.c_str(), why, sizeof why)) set_job("Build cache cleared.");
            else set_job("Could not clear the build cache.", true, why);
        }
        // Saved mod downloads: kept so a reinstall needs no new download. Clearing asks twice (the second press within 3 s).
        static double dl_armed_at = -1e9;
        uint64_t dl_bytes = mods_download_cache_bytes(g_root.c_str());
        if (dl_bytes > 0) {
            char dl_size[32];
            if (dl_bytes >= 1000000000ull) snprintf(dl_size, sizeof dl_size, "%.1f GB", (double)dl_bytes / 1e9);
            else snprintf(dl_size, sizeof dl_size, "%.0f MB", (double)dl_bytes / 1e6);
            bool armed = ImGui::GetTime() - dl_armed_at < 3.0;
            std::string dl_label = armed ? std::string("Press again to clear the download cache")
                                         : "Clear download cache (" + std::string(dl_size) + ")";
            if (opt_action(dl_label.c_str(), "", "Deletes the saved mod downloads. Installed mods are untouched; a "
                           "mod you reinstall later will be downloaded again.", true)) {
                if (armed) {
                    dl_armed_at = -1e9;
                    if (mods_download_cache_clear(g_root.c_str())) set_job("Download cache cleared.");
                    else set_job("Wait for the install to finish, then clear the download cache.", true);
                } else dl_armed_at = ImGui::GetTime();
            }
        }
    }
    if (!busy) {
    save_data_ui(sc, busy);
    char why[512] = "";  // (the emulator rows below use it)
    std::string emu_pick;
        pthread_mutex_lock(&g_lock);
        emu_pick.swap(g_emu_pick);
        pthread_mutex_unlock(&g_lock);
        if (!emu_pick.empty()) {
            snprintf(g_emu_dir, sizeof g_emu_dir, "%s", emu_pick.c_str());
            if (emu_scan(g_emu_dir) <= 0)
                set_job("No save of the game there: start it once in the emulator and save.", true);
        }
        if (opt_action("Import from emulator...", "", "Copies an emulator's save into SkywardRecomp.", false)) {
            g_emu_import = true;
            SDL_ShowOpenFolderDialog(picked_emu, NULL, g_launcher_win, "Select the emulator's save folder", false);
        }
        if (opt_action("Export to emulator...", "", "Copies your save into an emulator's folder.", false)) {
            g_emu_import = false;
            SDL_ShowOpenFolderDialog(picked_emu, NULL, g_launcher_win, "Select the emulator's save folder", false);
        }
        for (int i = 0; i < g_emu_count; ++i) {
            SaveEmuHit h = g_emu_hits[i]; // by value: the scan buffer is reused on refresh
            char label[128], value[64] = "";
            snprintf(label, sizeof label, "%s %s", g_emu_import ? "Import from" : "Export to", h.display);
            time_t t = (time_t)h.when;
            struct tm *lt = localtime(&t);
            if (h.when > 0 && lt) strftime(value, sizeof value, "%Y-%m-%d %H:%M", lt);
            else snprintf(value, sizeof value, "%s", g_emu_import ? " <" : " >");
            const char *desc = g_emu_import
                ? "Copies this emulator's save into SkywardRecomp. Your current saves are backed up first."
                : "Copies your save into this emulator. Its save is backed up first (backups folder).";
            if (opt_action(label, value, desc, false)) {
                g_sb_confirm = std::string(g_emu_import ? "import:" : "export:") + h.path;
                g_emu_pending = h;
            }
        }
        bool emu_asking = g_sb_confirm.rfind("import:", 0) == 0 || g_sb_confirm.rfind("export:", 0) == 0;
        if (emu_asking && opt_action("Yes, continue", "", g_emu_import
                ? "Replaces your current saves. They are backed up first."
                : "Overwrites the emulator's save. It is backed up first.", false)) {
            g_sb_confirm.clear();
            char running[48] = "", hint[128], saved[64] = "";
            if (save_emu_running(running, sizeof running)) {
                snprintf(hint, sizeof hint, "Close %s first.", running);
                set_job(hint, true, "The emulator may overwrite the save while it runs.");
            } else if (g_emu_import) {
                if (save_backup_import(rt_data_root(), g_emu_pending.path, why, sizeof why)) {
                    snprintf(saved, sizeof saved, "Save imported from %s.", g_emu_pending.display);
                    set_job(saved);
                    emu_scan(g_emu_dir);
                } else set_job("Could not import the save.", true, why);
            } else {
                if (save_emu_export(rt_data_root(), g_emu_pending.path, g_emu_pending.emu,
                                    saved, sizeof saved, why, sizeof why)) {
                    char msg[96];
                    snprintf(msg, sizeof msg, "Save exported to %s.", g_emu_pending.display);
                    set_job(msg);
                    emu_scan(g_emu_dir);
                } else set_job("Could not export the save.", true, why);
            }
        }
    }
    }  // More
    if (!job_line.empty()) {  // the current step / result
        ImGui::Dummy(ImVec2(0, 14 * sc));
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(failed ? PAL_ERR_V4 : busy ? PAL_ACCENT_V4
                                  : PAL_OK_V4, "%s", job_line.c_str());
        if (failed && !job_hint.empty())  // (what to do next, in the rows' own text colour)
            ImGui::TextColored(PAL_TEXT2_V4, "%s", job_hint.c_str());
        if (failed && job_kind && !busy) {  // a setup failure: one primary action, the raw reason collapsed
            ImGui::Dummy(ImVec2(0, 6 * sc));
            // (the same picker as the Game files folder row; no new modal)
            if (ImGui::Button("Choose Another Folder")) SDL_ShowOpenFolderDialog(picked, NULL, g_launcher_win, NULL, false);
            if (!job_tech.empty()) {
                ImGui::Dummy(ImVec2(0, 4 * sc));
                if (ImGui::CollapsingHeader("Technical details"))  // (collapsed by default)
                    ImGui::TextColored(PAL_DIM_V4, "%s", job_tech.c_str());
            }
        }
        ImGui::PopTextWrapPos();
    } else if (!busy && !status.empty() && status != "No game files yet") {
        // (no setup run yet this session: why the game files on disk can't be played - an incomplete copy
        // opens this window instead of crashing on Play)
        ImGui::Dummy(ImVec2(0, 14 * sc));
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(PAL_ERR_V4, "%s", status.c_str());
        ImGui::TextColored(PAL_TEXT2_V4, "%s", status_hint(status));
        ImGui::PopTextWrapPos();
    } else if (ready && files_changed(g_root)) {  // (playable, but a damaged or changed file: #391)
        ImGui::Dummy(ImVec2(0, 14 * sc));
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(PAL_WARN_V4, "%s", CHANGED_HEAD);
        ImGui::TextColored(PAL_TEXT2_V4, "%s", CHANGED_HINT);
        ImGui::PopTextWrapPos();
    }
    if (!ready && g_onedrive > 0 && !g_settings.onedrive_kept) {  // (before the copy is the time to move)
        ImGui::Dummy(ImVec2(0, 14 * sc));
        int r = onedrive_notice(1.5f * sc, ImGui::GetContentRegionAvail().x, false);
        if (r == 1) onedrive_keep();
        else if (r == 2) choose_data_folder();
    }
    if (ready) opt_end();
    else {  // before the setup: under the description, what the folder to choose looks like, and the hint
        opt_split();
        opt_desc_text();
        float fs = ImGui::GetFontSize(), ew = fminf(ImGui::GetContentRegionAvail().x, fs * 15);
        ImGui::Dummy(ImVec2(0, fs * 0.5f));  // (a paragraph's space)
        if (ImGui::CollapsingHeader("Show example")) {  // (collapsed: the folder picture only when asked for)
            draw_folder_example(ew);
            ImGui::Dummy(ImVec2(0, fs * 0.3f));  // (its shadow)
            ImGui::PushTextWrapPos(ImGui::GetCursorPosX() + ew);
            ImGui::TextColored(PAL_DIM_V4, "%s", PICK_FOLDER_HINT);
            ImGui::PopTextWrapPos();
        }
        opt_split_end();
    }
    // SKY-37: Level 3 diagnostics live here, never in the main flow (both states).
    ImGui::Dummy(ImVec2(0, 10 * sc));
    if (ImGui::CollapsingHeader("Advanced details")) {
        static std::string ver_label;  // (game_release_label reads files: only when the folder changes)
        static int ver_of = -1;
        static std::string ver_root;
        if (ver_of != g_files_changes.load() || ver_root != g_root) {
            ver_of = g_files_changes.load(), ver_root = g_root;
            char rel[64] = {0};
            const char *v = game_release_label((g_root + "/exefs").c_str(), rel, sizeof rel);
            ver_label = v ? v : "";
        }
        const ImVec4 dim_txt(0.55f, 0.58f, 0.52f, 1);
        const char *dash = "-";
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(dim_txt, "Game path\n%s", src.empty() ? dash : src.c_str());
        ImGui::TextColored(dim_txt, "Version\n%s", ver_label.empty() ? dash : ver_label.c_str());
        ImGui::TextColored(dim_txt, "ExeFS\n%s", g_root.empty() ? dash : (g_root + "/exefs").c_str());
        ImGui::TextColored(dim_txt, "RomFS\n%s", g_root.empty() ? dash : (g_root + "/romfs").c_str());
        if (!found.empty())
            ImGui::TextColored(dim_txt, "Detection\n%s", found.c_str());
        ImGui::TextColored(dim_txt, "Update\n%s", upick.empty() ? "None" : upick.c_str());
        ImGui::TextColored(dim_txt, "Validation\n%s", status.empty() ? "OK" : status.c_str());
        if (!kpick.empty())
            ImGui::TextColored(dim_txt, "Keys\n%s", kpick.c_str());
        ImGui::TextColored(dim_txt, "Config\n%s/skywardrecomp.ini", rt_data_root());
        ImGui::TextColored(dim_txt, "Log\n%s/skywardrecomp.log", rt_data_root());
        ImGui::PopTextWrapPos();
        if (ImGui::SmallButton("Open data folder")) SDL_OpenURL((std::string("file:///") + rt_data_root()).c_str());
    }
    if (g_confirm_delete && (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) ||
                 ImGui::IsKeyPressed(ImGuiKey_Escape, false))) {
        g_confirm_delete = false;  // (B / Esc: back out of the question first)
        shell_note_back();
    }
    static bool test_busy = getenv("LARECOMP_LAUNCHER_SHOT") && (strstr(getenv("LARECOMP_LAUNCHER_SHOT"), ":extracting") ||
                                                     strstr(getenv("LARECOMP_LAUNCHER_SHOT"), ":preparing") ||
                                                     strstr(getenv("LARECOMP_LAUNCHER_SHOT"), ":skipask"));
    if (busy || test_busy) draw_busy_overlay(ds, job, test_busy);  // (everything dimmed, a bar in front)
}

static bool launcher_busy_now(void) {
    pthread_mutex_lock(&g_lock);
    bool busy = g_busy;
    pthread_mutex_unlock(&g_lock);
    return busy;
}
static void setup_page_sc(float sc) { setup_page(sc, launcher_busy_now(), g_setup_status); }  // (shell page builder)

// The BUILD page's read-only view of the game-code build (build_page.mm).
int launcher_busy(void) { return launcher_busy_now() ? 1 : 0; }
float launcher_build_fraction(void) { return g_build_frac; }
int launcher_build_failed(void) {
    pthread_mutex_lock(&g_lock);
    int failed = g_job_failed;
    pthread_mutex_unlock(&g_lock);
    return failed;
}
void launcher_job_text(char *out, size_t cap) {
    pthread_mutex_lock(&g_lock);
    snprintf(out, cap, "%s", g_job.c_str());
    pthread_mutex_unlock(&g_lock);
}

extern "C" void launcher_run(const char *root) {
    g_root = root;
    g_start_screen = 1;
    static bool update_checked;  // (once per launch, not again after a "Title screen" reboot)
    if (!update_checked && !getenv("LARECOMP_NO_UPDATE_CHECK") && !in_recomplauncher()) {
        update_checked = true;
        start_update_check();
    }
    ui_window_init();
    SDL_Window *win = ui_window();
    g_launcher_win = win;
#ifdef __APPLE__
    CAMetalLayer *layer = (__bridge CAMetalLayer *)ui_metal_layer();
    id<MTLDevice> dev = (__bridge id<MTLDevice>)ui_metal_device();
    id<MTLCommandQueue> queue = [dev newCommandQueue];
#else
    GpuDevice dev = NULL;
#endif

    IMGUI_CHECKVERSION();
    ImGuiContext *prev_ctx = ImGui::GetCurrentContext();  // the in-game menu's, when back here after a reboot
    ImGuiContext *ctx = ImGui::CreateContext();
    ImGui::SetCurrentContext(ctx);
    ImGuiIO &io = ImGui::GetIO();
    io.ConfigFlags |= ImGuiConfigFlags_NavEnableKeyboard | ImGuiConfigFlags_NavEnableGamepad;
    io.IniFilename = NULL;
    // fonts belong to this context: back here via "Title screen" (in-place reboot) the previous run's are gone with
    // its context, so load them again (a stale pointer here aborted in PushFont - user, 0.1 RC)
    g_font_small = g_font_menu = g_font_title = g_font_big = g_font_busy = NULL;
    // Baloo 2 SemiBold (OFL) - rounded, game-like; it runs small, hence the sizes. Embedded with the icon font
    // (runtime/ui/assets/fonts_data.h, tools/gen_ui_fonts.sh): a file next to the executable could be missing (a copied
    // app, or the Linux AppImages v0.8.7 to v0.8.9, which drew every icon as "?")
    const char *test_font = getenv("LARECOMP_LAUNCHER_FONT");  // (test) another face, from a file
    if (test_font && !file_exists(test_font)) test_font = NULL;
    static const ImWchar ranges[] = {0x20, 0xFF, 0x2039, 0x203A, 0x2192, 0x2192, 0x2713, 0x2713, 0x25B8, 0x25B8, 0};  // + ‹ › → ✓ ▸
    // Material Design Icons (Apache-2.0, third_party/fonts/MaterialDesignIcons): a subset merged into the text fonts, so an
    // icon is a glyph in a label. Its codepoints are remapped to U+E000.. (ImWchar is 16-bit here, so MDI's own U+F0000
    // range can't be used). Each merge follows its base font: MergeMode joins the last one.
    static const ImWchar mdi_ranges[] = {0xE000, 0xE00D, 0};
    ImFontConfig text, merge;
    text.FontDataOwnedByAtlas = merge.FontDataOwnedByAtlas = false;  // (the arrays are static)
    merge.MergeMode = true;
    merge.PixelSnapH = true;
    auto ui_font = [&](float size, const ImWchar *r) {
        return test_font ? io.Fonts->AddFontFromFileTTF(test_font, size, NULL, r)
                         : io.Fonts->AddFontFromMemoryTTF(kUiBaloo2, sizeof kUiBaloo2, size, &text, r);
    };
    // the icons run ~20% larger than the text at the same size: merged at 80% so they sit with the caps
    auto icons = [&](float size) { io.Fonts->AddFontFromMemoryTTF(kUiIcons, sizeof kUiIcons, size, &merge, mdi_ranges); };
    g_font_small = ui_font(34, ranges); icons(27);
    g_font_menu = ui_font(51, ranges); icons(41);
    g_font_big = ui_font(69, ranges); icons(55);
    g_font_busy = ui_font(101, ranges);
    static const ImWchar title_ranges[] = {0x20, 0x20, 0x30, 0x39, 0x41, 0x5A, 0x61, 0x7A, 0};
    g_font_title = ui_font(160, title_ranges);
    ImGuiStyle &st = ImGui::GetStyle();
    pal_apply_style(st);
    st.Colors[ImGuiCol_Header] = PAL_CLEAR_V4;
    st.Colors[ImGuiCol_HeaderHovered] = PAL_WHITE_V4_A(0.08f);
    st.Colors[ImGuiCol_HeaderActive] = PAL_WHITE_V4_A(0.14f);
    st.Colors[ImGuiCol_NavCursor] = PAL_ACCENT_V4;
    st.FrameRounding = st.WindowRounding = 10;
#ifdef __APPLE__
    ImGui_ImplSDL3_InitForMetal(win);
    ImGui_ImplMetal_Init(dev);
#else
    ImGui_ImplSDL3_InitForVulkan(win);
    vk_imgui_backend_init();
#endif
    g_ui_dev = dev;
    ImGui_ImplSDL3_SetGamepadMode(ImGui_ImplSDL3_GamepadMode_Manual, NULL, 0);  // (controllers: launcher_pad_event)
    launcher_pad_open_all();
    io.BackendFlags |= ImGuiBackendFlags_HasGamepad;

    // an older version's game data image: the game reads the romfs/ folder itself now - 5.8 GB back. Only when that
    // folder is there: without it romfs.bin IS the game files (a .nsp setup, served whole by runtime/services/fs.c).
    if (check_copied_files(g_root).empty() && file_exists(g_root + "/romfs.bin") && file_exists(g_root + "/romfs") &&
        rt_remove_game_file(g_root.c_str(), "romfs.bin"))
        fprintf(stderr, "[launcher] removed the old game data image (romfs.bin)\n");
    g_setup_status = check_game_files(g_root);
    load_art(dev);
    // the title movie's still is only drawn when there is no artwork (and the bundled art is always there): don't hold
    // a second full-size texture for nothing
    if (!g_art && check_copied_files(g_root).empty()) load_background(dev);  // (also behind an update of the game code)
    Page page = MAIN;  // Home first for everyone; "Set Up Game" is the way into SETUP
    bool play = false;
    // LARECOMP_LAUNCHER_SHOT=<frame>[:<page>] (test): save build/launcher.png at that frame and exit; page: settings[:<tab>] / askdelete / setup / extracting / preparing
    long shot_at = getenv("LARECOMP_LAUNCHER_SHOT") ? atol(getenv("LARECOMP_LAUNCHER_SHOT")) : 0, frame = 0;
    if (shot_at) {
#ifdef __APPLE__
        layer.framebufferOnly = NO;
#endif
        const char *pg = strchr(getenv("LARECOMP_LAUNCHER_SHOT"), ':');
        if (pg && (!strncmp(pg + 1, "settings", 8) || !strcmp(pg + 1, "askdelete"))) page = SETTINGS, menu_tabs_focus(true);
        if (pg && !strcmp(pg + 1, "setup")) page = SETTINGS, g_files_req = true;
        if (pg && !strcmp(pg + 1, "preparing")) page = SETTINGS, g_files_req = true, g_prep_frac = 0.42f, set_job("Preparing shaders");
        if (pg && !strcmp(pg + 1, "skipask")) page = SETTINGS, g_files_req = true, g_prep_frac = 0.42f, set_job("Preparing shaders"), g_prep_skip_ask = true;
        if (pg && !strncmp(pg + 1, "fail", 4)) page = SETTINGS, g_files_req = true, set_failure(atoi(pg + 5));  // (the failure messages)
        if (pg && !strncmp(pg + 1, "settings", 8) && pg[9] == ':') g_tab_request_ext = atoi(pg + 10);  // settings:<tab>
        if (pg && !strcmp(pg + 1, "delete")) page = SETTINGS, g_files_req = true, g_confirm_delete = true;
        if (pg && !strcmp(pg + 1, "tip")) g_settings.menu_tip_seen = false, g_tip_test = true;
        if (pg && !strcmp(pg + 1, "update")) g_update_test = true;
        if (pg && !strcmp(pg + 1, "aspect")) g_settings.aspect_asked = g_settings.menu_tip_seen = false, g_tip_test = true;
    }

    static int runs;  // (test: =once - only the first time, so a "Title screen" reboot lands on the start screen)
    const char *ap = getenv("LARECOMP_LAUNCHER_AUTOPLAY");
    if (ap && g_setup_status.empty() && !(runs && !strcmp(ap, "once"))) play = true;  // (test: PLAY at once)
    if (getenv("LARECOMP_LAUNCHER_PREPARE") && g_setup_status.empty() && !runs) {  // (test) the setup's shader preparation
        g_busy = true;                                                      // alone, then PLAY with AUTOPLAY
        page = SETTINGS, g_files_req = true, play = false;
        pthread_t th;
        pthread_create(&th, NULL, [](void *) -> void * {
            prepare_shaders();
            set_job("Game files ready.");
            pthread_mutex_lock(&g_lock);
            g_busy = false;
            pthread_mutex_unlock(&g_lock);
            return NULL;
        }, NULL);
        pthread_detach(th);
    }
    runs++;
    if (const char *t = getenv("LARECOMP_LAUNCHER_DATA_PICK")) {  // (test) <folder>[:move / :fresh]: picked as the data folder
        std::string p = t;
        size_t c = p.rfind(':');
        if (c != std::string::npos && (p.substr(c) == ":move" || p.substr(c) == ":fresh"))
            g_df_auto_move = p.substr(c) == ":move", g_df_auto_fresh = p.substr(c) == ":fresh", p.resize(c);
        g_df_pick = p;
    } else if (char prev[1100]; rt_previous_data_root(prev, sizeof prev)) {
        fprintf(stderr, "[launcher] data from before in %s: offered\n", prev);
        g_df_pick = prev, g_df_prev = true;
    }
    if (const char *t = getenv("LARECOMP_LAUNCHER_EXTRACT")) {  // (test) <folder>: set the game files up, log, exit
        g_src = t;
        g_busy = true;
        g_exit_after_setup = true;  // (the setup runs on a thread: the window draws its progress meanwhile, not a black frame)
        page = SETTINGS, g_files_req = true;
        pthread_t th;
        pthread_create(&th, NULL, extract_thread, NULL);
        pthread_detach(th);
    }
    if (const char *t = getenv("LARECOMP_LAUNCHER_SETUP")) {  // (test) <folder>: Set up started on the start screen
        g_src = t;
        g_busy = true;
        page = SETTINGS, g_files_req = true;
        pthread_t th;
        pthread_create(&th, NULL, extract_thread, NULL);
        pthread_detach(th);
    }
    // An update: the game files are there and only the game code is out of date - rebuilt at once, by itself (only
    // the pieces that changed: runtime/gamebuild.c), with the progress bar; then the start screen as usual. A failure
    // stays on the setup page with what went wrong.
    if (!g_busy && !g_setup_status.empty() && check_copied_files(g_root).empty() && gamebuild_available() &&
        !getenv("LARECOMP_LAUNCHER_DELETE")) {
        fprintf(stderr, "[launcher] game code out of date: updating it\n");
        page = SETTINGS, g_files_req = true;
        start_game_code_update();
    }
    if (getenv("LARECOMP_LAUNCHER_DELETE")) {  // (test) what DELETE GAME FILES does, logged; then the start screen
        double gb = rt_game_files_size(g_root.c_str()) / 1e9;
        stop_background_prep();
        bool ok = rt_remove_game_files(g_root.c_str());
        game_files_changed();
        g_setup_status = check_game_files(g_root);
        fprintf(stderr, "[launcher] delete %.1f GB: %s -> %s\n", gb, ok ? "ok" : "refused", g_setup_status.c_str());
        if (!g_setup_status.empty()) { g_bg = 0; page = SETTINGS, g_files_req = true; }
    }
    if (g_onedrive < 0) {  // (once per launch: a "Title screen" reboot keeps it)
        const char *t = getenv("LARECOMP_TEST_ONEDRIVE");
        g_onedrive = t ? atoi(t) != 0 : plat_onedrive_synced(rt_data_root());
        if (g_onedrive) fprintf(stderr, "[launcher] the data folder is synced by OneDrive%s: %s\n",
                                g_settings.onedrive_kept ? " (kept there)" : "", rt_data_root());
    }
    // the shader preparation of every later start: in the background (first setups and updates do theirs above)
    if (g_setup_status.empty() && !g_busy && !getenv("LARECOMP_LAUNCHER_PREPARE")) start_background_prep();
    // (test) LARECOMP_LAUNCHER_PLAY_AT=<s>: PLAY that many seconds in; LARECOMP_LAUNCHER_SKIP_AT=<s>: Skip then
    const char *play_at_env = getenv("LARECOMP_LAUNCHER_PLAY_AT"), *skip_at_env = getenv("LARECOMP_LAUNCHER_SKIP_AT");
    uint64_t loop_t0 = SDL_GetTicks(), last_frame = loop_t0, bg_gap = 0, bg_frames = 0;
    bool bg_logged = false;
#ifndef __APPLE__
    vk_antilag_pause(true);
#endif
    for (;;) {
        uint64_t now = SDL_GetTicks();
        if (g_bg_prep) bg_frames++, bg_gap = std::max(bg_gap, now - last_frame);
        else if (!bg_logged && bg_frames) {  // (how the start screen kept up meanwhile)
            bg_logged = true;
            fprintf(stderr, "[launcher] background shader preparation: %llu frames meanwhile, longest %llu ms\n",
                    (unsigned long long)bg_frames, (unsigned long long)bg_gap);
        }
        last_frame = now;
        randomizer_tick();
        if (g_build_req) {  // (the Randomizer page: a seed was installed)
            g_build_req = false;
            if (!g_busy) {
                fprintf(stderr, "[launcher] a game code mod was installed: building the game code\n");
                page = SETTINGS, g_files_req = true;
                start_game_code_update();
            }
        }
        if (g_play_req) {
            g_play_req = false;
            settings_save();
            if (g_settings.menu_tip_seen) play = true;
            else page = MAIN;  // (the first start: the start screen's Play asks its questions first)
        }
        if (play_at_env && g_setup_status.empty() && now - loop_t0 >= (uint64_t)(atof(play_at_env) * 1000)) play = true, play_at_env = NULL;
        if (skip_at_env && g_prep_wait && now - loop_t0 >= (uint64_t)(atof(skip_at_env) * 1000)) g_prep_skip = 1, skip_at_env = NULL;
        // PLAY while that still runs: its bar (with Skip) until it's done
        if (play && g_bg_prep) {
            play = false, g_prep_wait = true;
            fprintf(stderr, "[launcher] PLAY: waiting for the shader preparation\n");
        }
        if (g_prep_wait && !g_bg_prep) {
            g_prep_wait = false, play = true;
            fprintf(stderr, "[launcher] shader preparation %s: playing\n", g_prep_skip ? "skipped" : "done");
        }
        if (play) break;
        menu_apply_window_requests(win);  // (the Video tab's Fullscreen)
        if (g_files_deleted) {  // (Settings > Prelaunch deleted them)
            g_files_deleted = false;
            g_setup_status = check_game_files(g_root);
            if (!g_setup_status.empty()) { g_bg = 0; bind_capture_cancel(); settings_save(); page = SETTINGS, g_files_req = true; }
        }
        // Idle: nothing moves unless an event, a held key / button, a text cursor or a background job asks for it, so
        // draw ~10 fps (~4 fps unfocused; none minimized / hidden) and wake at once on any event. The start screen
        // has no animation of its own, so the lower rate shows nothing different. (tests keep their frame counts)
        static uint64_t last_active;
        bool minimized = SDL_GetWindowFlags(win) & (SDL_WINDOW_MINIMIZED | SDL_WINDOW_OCCLUDED);
        {
            pthread_mutex_lock(&g_lock);
            bool job = g_busy;
            pthread_mutex_unlock(&g_lock);
            bool hot = job || g_bg_prep || g_prep_wait || shot_at || play_at_env || skip_at_env || io.WantTextInput ||
                       g_install_state.load() == UIS_DOWNLOADING || g_install_state.load() == UIS_INSTALLING ||
                       now - last_active < 500;
            for (int k = ImGuiKey_NamedKey_BEGIN; !hot && k < ImGuiKey_NamedKey_END; k++) hot = io.KeysData[k - ImGuiKey_NamedKey_BEGIN].Down;
            bool focused = SDL_GetWindowFlags(win) & SDL_WINDOW_INPUT_FOCUS;
            if (minimized || (!focused && !job && !g_bg_prep && !g_prep_wait && !shot_at)) SDL_WaitEventTimeout(NULL, 250);
            else if (!hot) SDL_WaitEventTimeout(NULL, 100);
        }
        SDL_Event e;
        while (SDL_PollEvent(&e)) {
            last_active = SDL_GetTicks();
            input_cursor_event(&e);  // (pad / key: the cursor hides; ImGui's backend leaves it so, below)
            if (page == SETTINGS && bind_capture_event(&e)) continue;  // (waiting for a new binding: controls_ui.mm)
            if (mods_drop_event(&e)) page = SETTINGS, g_tab_request_ext = 11;  // a mod dropped on the window: to the Mods page
            if (!launcher_pad_event(e)) ImGui_ImplSDL3_ProcessEvent(&e);
            if (e.type == SDL_EVENT_QUIT) exit(0);
        }
        // extraction finished: re-check, load the background
        pthread_mutex_lock(&g_lock);
        bool busy = g_busy;
        pthread_mutex_unlock(&g_lock);
        static bool was_busy;
        if (was_busy && !busy) {
            g_build_cache_changed = true;
            g_setup_status = check_game_files(g_root);
            if (g_exit_after_setup) {
                fprintf(stderr, "[launcher] setup: %s -> %s\n", g_job.c_str(), g_setup_status.empty() ? "READY" : "NOT READY");
                exit(0);
            }
            if (g_setup_status.empty()) { if (!g_bg && !g_art) load_background(dev); page = MAIN; }
            if (g_setup_status.empty() && ap && getenv("LARECOMP_LAUNCHER_PREPARE")) play = true;
            g_auto_update = false;
        }
        was_busy = busy;
        if (minimized) continue;  // (no GPU work while nobody can see the window; events above still wake us)

#ifdef __APPLE__
        int w, h;
        SDL_GetWindowSizeInPixels(win, &w, &h);
        layer.drawableSize = CGSizeMake(w, h);
        @autoreleasepool {
            id<CAMetalDrawable> drawable = [layer nextDrawable];
            if (!drawable) { SDL_Delay(16); continue; }
            MTLRenderPassDescriptor *rp = [MTLRenderPassDescriptor renderPassDescriptor];
            rp.colorAttachments[0].texture = drawable.texture;
            rp.colorAttachments[0].loadAction = MTLLoadActionClear;
            rp.colorAttachments[0].clearColor = MTLClearColorMake(0.04, 0.05, 0.06, 1);
            rp.colorAttachments[0].storeAction = MTLStoreActionStore;
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:rp];
            ImGui_ImplMetal_NewFrame(rp);
#else
        {
            // one frame per refresh of the window's display: the swapchain presents without waiting (mailbox, for the
            // game's own pacing: device.c), so the start screen alone would draw as fast as the GPU goes
            static uint64_t next_frame;
            const SDL_DisplayMode *dm = SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(win));
            uint64_t period = (uint64_t)(1e9 / (dm && dm->refresh_rate > 1 ? dm->refresh_rate : 60.0f)), now = plat_now_ns();
            bool on_time = next_frame > now && next_frame - now <= period;  // (else late, or the rate changed: start over)
            if (on_time) plat_sleep_until_ns(next_frame);
            next_frame = (on_time ? next_frame : now) + period;
            static const float clear_col[4] = {0.04f, 0.05f, 0.06f, 1};
            if (!vk_frame_begin(clear_col)) { SDL_Delay(16); continue; }
            ImGui_ImplVulkan_NewFrame();
#endif
            if (input_cursor_hidden()) io.ConfigFlags |= ImGuiConfigFlags_NoMouseCursorChange;
            else io.ConfigFlags &= ~ImGuiConfigFlags_NoMouseCursorChange;
#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
            fsr_install_poll();
#endif
            ImGui_ImplSDL3_NewFrame();
            // the backend (manual mode, no gamepads of its own) clears HasGamepad every frame, and ImGui then drops the
            // controller presses launcher_pad_event fed in and turns gamepad navigation off: set it again while a
            // controller is connected
            if (SDL_HasGamepad()) io.BackendFlags |= ImGuiBackendFlags_HasGamepad;
            ImGui::NewFrame();

            ImVec2 ds = io.DisplaySize;
            float s = ds.y / 720.0f;  // layout scale (fonts are built for ~2x)
            ImGui::GetIO().FontGlobalScale = s * 0.5f;
            ImDrawList *bg = ImGui::GetBackgroundDrawList();
            // an update by itself: only its bar, on the start screen's background (gray without it; a failure or
            // Cancel then shows the Game Files page)
            const bool update_only = g_auto_update && busy;
            const bool art_on = g_art ? true : false;  // (the artwork on every page: not an empty gradient)
            if (art_on || (g_bg && (g_setup_status.empty() || update_only))) {  // cover the window, keep the aspect
                float ia = art_on ? (float)g_art_w / g_art_h : (float)g_bg_w / g_bg_h, wa = ds.x / ds.y;
                ImVec2 uv0(0, 0), uv1(1, 1);
                if (wa > ia) { float v = ia / wa; uv0.y = (1 - v) * 0.32f; uv1.y = uv0.y + v; }  // bias up: keep heads, flowers still peeking at the bottom
                else { float u = wa / ia; uv0.x = (1 - u) / 2; uv1.x = 1 - uv0.x; }
                bg->AddImage(art_on ? ART_TEXID : BG_TEXID, ImVec2(0, 0), ds, uv0, uv1);
            } else if (update_only) {
                bg->AddRectFilled(ImVec2(0, 0), ds, PAL_NAVY_HI);
            } else {
                bg->AddRectFilledMultiColor(ImVec2(0, 0), ds, PAL_NAVY_HI, PAL_ACCENT_DIM,
                                            PAL_NAVY, PAL_SCRIM);
            }
            if (!update_only && page == MAIN) {  // feathered scrim: no box behind the menu, the art stays readable
                const ImU32 a0 = PAL_A(PAL_SCRIM, 184), a1 = PAL_A(PAL_SCRIM, 92), a2 = PAL_A(PAL_SCRIM, 0);
                bg->AddRectFilledMultiColor(ImVec2(0, 0), ImVec2(ds.x * 0.44f, ds.y), a0, a1, a1, a0);
                bg->AddRectFilledMultiColor(ImVec2(ds.x * 0.44f, 0), ds, a1, a2, a2, a1);
                bg->AddRectFilledMultiColor(ImVec2(0, ds.y * 0.55f), ds, a2, a2, PAL_A(PAL_SCRIM, 194), PAL_A(PAL_SCRIM, 194));
            } else if (!update_only) {  // a shadow banner fading in from the left behind the menu (none at the bottom)
                static const float kLeftScrim[][2] = {{0.0f, 150}, {0.26f, 100}, {0.4f, 60}, {0.52f, 24}, {0.62f, 0}};
                for (int i = 0; i + 1 < (int)(sizeof kLeftScrim / sizeof kLeftScrim[0]); i++) {
                    ImU32 a = PAL_A(PAL_SCRIM, (int)kLeftScrim[i][1]), b = PAL_A(PAL_SCRIM, (int)kLeftScrim[i + 1][1]);
                    bg->AddRectFilledMultiColor(ImVec2(ds.x * kLeftScrim[i][0], 0), ImVec2(ds.x * kLeftScrim[i + 1][0], ds.y), a, b, b, a);
                }
                static const float kBottomScrim[][2] = {{0.62f, 0.0f}, {1.0f, 0.72f}};
                for (int i = 0; i + 1 < (int)(sizeof kBottomScrim / sizeof kBottomScrim[0]); i++) {
                    ImU32 a = PAL_BLACK_A((int)(kBottomScrim[i][1] * 255)), b = PAL_BLACK_A((int)(kBottomScrim[i + 1][1] * 255));
                    bg->AddRectFilledMultiColor(ImVec2(0, ds.y * kBottomScrim[i][0]), ImVec2(ds.x, ds.y * kBottomScrim[i + 1][0]), a, a, b, b);
                }
            }

            ImGui::SetNextWindowPos(ImVec2(0, 0));
            ImGui::SetNextWindowSize(ds);
            ImGui::PushStyleColor(ImGuiCol_WindowBg, PAL_CLEAR_V4);
            ImGui::Begin("##launcher", NULL, ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_NoMove |
                                                 ImGuiWindowFlags_NoSavedSettings | ImGuiWindowFlags_NoBringToFrontOnFocus);
            const bool waiting = g_prep_wait;  // (the menu waits under the bar)
            ImGui::BeginDisabled(waiting);
            ImGui::SetScrollX(0);  // (the start screen never scrolls; a stray nav move mustn't shift it)
            ImGui::SetScrollY(0);
            float x0 = 90 * s;
            // typing in a text field / the on-screen keyboard (osk.h): B / Esc are for it, not "back" (from the frame
            // before too, so the Esc that ends the typing doesn't also leave the page)
            static bool typed_before;
            bool typing = typed_before || ui_text_busy();
            ImGui::SetCursorPos(ImVec2(x0, 285 * s));  // (as before: the other pages start from here)

            if (page == MAIN) {
                const bool ready = home_ready(g_setup_status);
                const char *action = home_action_label(g_setup_status);
                bool hov = false;

                ImDrawList *wdl = ImGui::GetWindowDrawList();
                (void)hov;
                // Top bar: emblem and name at the left; update status, Support and Quit at the right edge
                const float top_y = 26.0f * s, rx = ds.x - 40.0f * s;
                draw_crest(wdl, ImVec2(x0, top_y - 2.0f * s), 24.0f * s);
                ImGui::PushFont(g_font_menu);
                ImGui::SetCursorScreenPos(ImVec2(x0 + 32.0f * s, top_y));
                ImGui::TextColored(PAL_TEXT_V4, "SkywardRecomp");
                ImGui::SameLine(0, 10.0f * s);
                ImGui::TextColored(PAL_DIM_V4, "%s", tag_label(LARECOMP_VERSION, true).c_str());
                ImGui::PopFont();

                const float quit_d = 30.0f * s, pill_h = 32.0f * s;
                ImGui::SetCursorScreenPos(ImVec2(rx - quit_d, top_y - 3.0f * s));
                ImGui::PushID("##quit");
                bool quit_click = ImGui::InvisibleButton("##q", ImVec2(quit_d, quit_d));
                bool quit_hot = ImGui::IsItemHovered();
                ImGui::PopID();
                const ImVec2 qc(rx - quit_d * 0.5f, top_y - 3.0f * s + quit_d * 0.5f);
                wdl->AddCircleFilled(qc, quit_d * 0.5f, quit_hot ? PAL_A(PAL_ERR, 200) : PAL_A(PAL_PANEL_U32, 143), 24);
                wdl->AddCircle(qc, quit_d * 0.5f, PAL_WHITE_A(36), 24, 1.0f * s);
                wdl->AddLine(ImVec2(qc.x - 5 * s, qc.y - 5 * s), ImVec2(qc.x + 5 * s, qc.y + 5 * s), PAL_TEXT, 1.5f * s);
                wdl->AddLine(ImVec2(qc.x + 5 * s, qc.y - 5 * s), ImVec2(qc.x - 5 * s, qc.y + 5 * s), PAL_TEXT, 1.5f * s);
                if (quit_click) exit(0);

                ImGui::PushFont(g_font_menu);
                const char *sup_label = "  Support";  // (MDI heart)
                const float sup_w = ImGui::CalcTextSize(sup_label).x + 40.0f * s;
                ImGui::PopFont();
                const float sup_x = rx - quit_d - 12.0f * s - sup_w;
                if (glass_pill("##sup", sup_label, ImVec2(sup_x, top_y - 4.0f * s), pill_h, s, true))
                    SDL_OpenURL(support_kofi_url());
                if (!in_recomplauncher()) {
                    pthread_mutex_lock(&g_update_lock);
                    std::string upd = g_update_tag, aurl = g_update_asset_url, ierr = g_install_err;
                    int us = g_update_state;
                    pthread_mutex_unlock(&g_update_lock);
                    const int istate = g_install_state.load();
                    const bool can_install = !upd.empty() && !aurl.empty() && update_install_supported();
                    const bool busy_upd = istate == UIS_DOWNLOADING || istate == UIS_INSTALLING;
                    std::string ul;
                    if (istate == UIS_DOWNLOADING) {
                        double f = g_install_frac.load();
                        char buf[64];
                        ul = f >= 0 ? (snprintf(buf, sizeof buf, "Downloading update... %d%%", (int)(f * 100)), buf)
                                    : "Downloading update...";
                    } else if (istate == UIS_INSTALLING) ul = "Installing update...";
                    else if (istate == UIS_READY || istate == UIS_INSTALLED) ul = "Restart to finish update";
                    else if (istate == UIS_FAILED && !upd.empty()) ul = "Update failed - tap to retry";
                    else if (!upd.empty()) ul = "Update to " + tag_label(upd, false);
                    else ul = us == 1 ? "Checking for updates..." : us == 2 ? "Up to date" : us == 3 ? "Update check failed"
                                                                             : "Check for updates";
                    ImGui::PushFont(g_font_menu);
                    const float up_w = ImGui::CalcTextSize(ul.c_str()).x + 40.0f * s;
                    ImGui::PopFont();
                    const float up_x = sup_x - 10.0f * s - up_w;
                    const bool pill_on = !busy_upd && (!upd.empty() || istate == UIS_READY || istate == UIS_INSTALLED || us != 1);
                    if (glass_pill("##upd", ul.c_str(), ImVec2(up_x, top_y - 4.0f * s), pill_h, s, pill_on)) {
                        if (istate == UIS_READY || istate == UIS_INSTALLED) update_restart_now();
                        else if (can_install) start_update_install();  // (autodownload the latest release, in the launcher)
                        else start_update_check();  // (no asset/opt-out: fetch the latest again, never link out)
                    }
                    if ((istate == UIS_FAILED || istate == UIS_READY) && !ierr.empty()) {
                        ImGui::PushFont(g_font_small);
                        ImGui::SetCursorScreenPos(ImVec2(x0, top_y + 40.0f * s));
                        ImGui::PushTextWrapPos(x0 + 720.0f * s);
                        ImGui::TextColored(PAL_ERR_V4, "%s", ierr.c_str());
                        ImGui::PopTextWrapPos();
                        ImGui::PopFont();
                    }
                    // Notification (once per version per launch): a banner under the top bar when the check
                    // finds an update. Download acts on it; Later (or 15 s) dismisses it for this launch.
                    {
                        static std::string notified_tag;
                        static double shown_at;
                        static bool showing;
                        const bool due = can_install && !busy_upd && istate != UIS_FAILED && istate != UIS_READY &&
                                         istate != UIS_INSTALLED && notified_tag != upd && !getenv("LARECOMP_NO_UPDATE_NOTIFY");
                        if (due && !showing) showing = true, shown_at = ImGui::GetTime();
                        if (due && showing) {
                            if (ImGui::GetTime() - shown_at > 15.0) notified_tag = upd, showing = false;
                            else {
                                const std::string msg = "Update available: " + tag_label(upd, false);
                                const char *act = "Download";
                                ImGui::PushFont(g_font_menu);
                                const float fs = ImGui::GetFontSize();
                                const float msg_w = ImGui::CalcTextSize(msg.c_str()).x;
                                const float act_w = ImGui::CalcTextSize(act).x + 40.0f * s;
                                const float later_w = ImGui::CalcTextSize("Later").x + 40.0f * s;
                                ImGui::PopFont();
                                const float bh = pill_h + 12.0f * s;
                                const float bw = 18.0f * s + msg_w + 14.0f * s + act_w + 10.0f * s + later_w + 18.0f * s;
                                const float bx = (ds.x - bw) * 0.5f, by = top_y + 44.0f * s;
                                wdl->AddRectFilled(ImVec2(bx, by), ImVec2(bx + bw, by + bh), PAL_A(PAL_PANEL_U32, 205), 10.0f * s);
                                wdl->AddRect(ImVec2(bx, by), ImVec2(bx + bw, by + bh), PAL_WHITE_A(56), 10.0f * s, 0, 1.0f * s);
                                wdl->AddText(g_font_menu, fs, ImVec2(bx + 18.0f * s, by + (bh - fs) * 0.5f), PAL_TEXT, msg.c_str());
                                float px = bx + 18.0f * s + msg_w + 14.0f * s;
                                if (glass_pill("##updtoastact", act, ImVec2(px, by + (bh - pill_h) * 0.5f), pill_h, s, true)) {
                                    notified_tag = upd, showing = false;
                                    start_update_install();  // (autodownload the latest release, in the launcher)
                                }
                                px += act_w + 10.0f * s;
                                if (glass_pill("##updtoastlater", "Later", ImVec2(px, by + (bh - pill_h) * 0.5f), pill_h, s, true))
                                    notified_tag = upd, showing = false;
                            }
                        }
                        if (!due) showing = false;
                    }
                }

                // Hero, frameless: status pills, the emblem with the wordmark, then one row of actions
                const float hero_y = 310.0f * s;  // lowered: clear of the backdrop faces at 16:9 (wordmark sits below them)
                ImGui::PushFont(g_font_small);
                ImGui::SetCursorScreenPos(ImVec2(x0, hero_y));
                const char *chip_txt = home_status_chip(g_setup_status, busy);
                const float chip_w = ImGui::CalcTextSize(chip_txt).x + 2 * 11.0f * s + 4.0f * s + 8.0f * s;
                draw_home_chip(chip_txt, ready && !busy, s);
                const std::string gv = home_game_version();
                if (!gv.empty()) {
                    const std::string gl = "Game v" + gv;
                    const ImVec2 ts = ImGui::CalcTextSize(gl.c_str());
                    const ImVec2 gp(x0 + chip_w + 10.0f * s, hero_y);
                    const float gh = 16.0f * s;
                    wdl->AddRectFilled(gp, ImVec2(gp.x + ts.x + 22.0f * s, gp.y + gh), PAL_A(PAL_PANEL_U32, 143), 3.0f * s);
                    wdl->AddRect(gp, ImVec2(gp.x + ts.x + 22.0f * s, gp.y + gh), PAL_WHITE_A(36), 3.0f * s, 0, 1.0f * s);
                    wdl->AddText(ImVec2(gp.x + 11.0f * s, gp.y + (gh - ts.y) * 0.5f), PAL_DIM, gl.c_str());
                }
                ImGui::PopFont();

                const float lock_y = hero_y + 34.0f * s;
                draw_crest(wdl, ImVec2(x0, lock_y), 64.0f * s);
                draw_wordmark(ImVec2(x0 + 80.0f * s, lock_y), s);
                ImGui::PushFont(g_font_small);
                ImGui::SetCursorScreenPos(ImVec2(x0 + 82.0f * s, lock_y + 58.0f * s));
                ImGui::TextColored(PAL_TEXT2_V4, "The Legend of Zelda: Skyward Sword HD | Native PC Recompilation");
                ImGui::PopFont();

                // Single action row: Play, a thin divider, then the secondary pills
                const float act_y = lock_y + 110.0f * s, ph = 44.0f * s, gap = 10.0f * s;
                ImGui::PushFont(g_font_big);
                const float play_w = std::max(176.0f * s, ImGui::CalcTextSize(action).x + 22.0f * s + 13.5f * s + 12.0f * s + 22.0f * s);
                ImGui::PopFont();
                static bool focused_once;
                if (!focused_once) { ImGui::SetKeyboardFocusHere(); focused_once = true; }
                bool pressed = play_button(action, ImVec2(x0, act_y), play_w, 48.0f * s, s, !busy);

                static double mods_checked = -100.0;
                static int mods_on = 0;
                if (ImGui::GetTime() - mods_checked >= 1.0) {
                    mods_checked = ImGui::GetTime();
                    ModsSnapshot msnap;
                    mods_manager_snapshot(&msnap);
                    mods_on = 0;
                    for (int i = 0; i < msnap.installed_n; i++)
                        if (msnap.installed[i].installed && msnap.installed[i].type != MODS_TYPE_TEXTURES) mods_on++;
                }
                const std::string mods_label = mods_on > 0 ? "Mods (" + std::to_string(mods_on) + ")" : std::string("Mods");
                ImGui::PushFont(g_font_menu);
                auto pill_w = [&](const char *l) { return ImGui::CalcTextSize(l).x + 40.0f * s; };
                float px = x0 + play_w + 18.0f * s;
                wdl->AddLine(ImVec2(px, act_y + 4.0f * s), ImVec2(px, act_y + 44.0f * s), PAL_WHITE_A(38), 1.0f * s);
                px += 18.0f * s;
                const float pill_y = act_y + (48.0f * s - ph) * 0.5f;
                ImGui::PopFont();

                if (g_refocus == SETTINGS) { ImGui::SetKeyboardFocusHere(), g_refocus = MAIN; }
                // (MDI icons: cog, puzzle, folder, content-save; see the font load above)
                const std::string set_label = "  Settings", mods_icon = "  " + mods_label;
                const char *files_label = "  Game Files", *save_label = "  Save Data";
                if (glass_pill("##set", set_label.c_str(), ImVec2(px, pill_y), ph, s, true)) {
                    static bool opened;
                    menu_tabs_focus(!opened);
                    opened = true;
                    page = SETTINGS;
                }
                ImGui::PushFont(g_font_menu);
                px += pill_w(set_label.c_str()) + gap;
                ImGui::PopFont();
                if (glass_pill("##mods", mods_icon.c_str(), ImVec2(px, pill_y), ph, s, true)) menu_tabs_focus_tab(11), page = SETTINGS;
                ImGui::PushFont(g_font_menu);
                px += pill_w(mods_icon.c_str()) + gap;
                ImGui::PopFont();
                if (ready && g_refocus == SETUP) { ImGui::SetKeyboardFocusHere(), g_refocus = MAIN; }
                if (glass_pill("##files", files_label, ImVec2(px, pill_y), ph, s, !busy)) page = SETTINGS, g_files_req = true;
                ImGui::PushFont(g_font_menu);
                px += pill_w(files_label) + gap;
                ImGui::PopFont();
                if (g_refocus == SETTINGS) { ImGui::SetKeyboardFocusHere(), g_refocus = MAIN; }
                if (glass_pill("##save", save_label, ImVec2(px, pill_y), ph, s, true)) {
                    menu_tabs_focus_tab(10);
                    page = SETTINGS;
                }

                if (pressed && ready) {
                    if (!g_settings.aspect_asked) ImGui::OpenPopup("##aspect");
                    else if (!g_settings.look_asked) ImGui::OpenPopup("##look");
                    else if (!g_settings.menu_tip_seen) ImGui::OpenPopup("##menutip");
                    else play = true;
                } else if (pressed) {
                    page = SETTINGS, g_files_req = true;
                }
                if (g_tip_test) ImGui::OpenPopup(g_settings.aspect_asked ? "##menutip" : "##aspect"), g_tip_test = false;
                update_restart_prompt(s);
                if (aspect_prompt(s)) {
                    if (!g_settings.look_asked) ImGui::OpenPopup("##look");
                    else if (g_settings.menu_tip_seen) play = true;
                    else ImGui::OpenPopup("##menutip");
                }
                if (look_prompt(s)) {
                    if (g_settings.menu_tip_seen) play = true;
                    else ImGui::OpenPopup("##menutip");
                }
                if (menu_tip(s)) play = true;

                g_menu_gap = 0.35f;
                g_menu_small = false;
            } else if (page == SETTINGS) {
                // the in-game menu's tabs (runtime/ui/menu.mm), in a window like the in-game one; tabs that need a
                // loaded game say so
                float sc = ds.y / 1080.0f, w = fminf(ds.x * 0.9f, 1700 * sc), h = ds.y - 2 * 18 * sc;  // (all the height: a slim margin)
                ImGui::GetWindowDrawList()->AddRectFilled(ImGui::GetWindowPos(), ImVec2(ImGui::GetWindowPos().x + ds.x,
                                                          ImGui::GetWindowPos().y + ds.y), PAL_BLACK_A(110));
                ImVec2 wp = ImGui::GetWindowPos();
                ImGui::SetCursorScreenPos(ImVec2(wp.x + (ds.x - w) * 0.5f, wp.y + (ds.y - h) * 0.5f));
                ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_PANEL_V4);
                ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 14 * sc);
                ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(44 * sc, 36 * sc));
                ImGui::BeginChild("##settings", ImVec2(w, h), ImGuiChildFlags_AlwaysUseWindowPadding, ImGuiWindowFlags_NavFlattened);
                ImGui::PopStyleVar(2);
                ImGui::PopStyleColor();
                ImGui::PushFont(g_font_small);
                if (g_files_req) {  // GAME FILES / Set Up Game / a setup that finished or failed
                    shell_select(SHELL_LAUNCHER, "files");
                    menu_tabs_focus(false);
                    g_files_req = false;
                }
                bool back = menu_tabs_draw(sc, g_font_menu, g_font_big, g_font_small, false, prelaunch_tab, save_data_tab, setup_page_sc);
                // (a setup in progress keeps its page: the old page hid its close button while busy)
                if (back && launcher_busy_now() && !strcmp(shell_selected(SHELL_LAUNCHER), "files")) back = false;
                int cap_dev;
                bind_capture_active(&cap_dev, NULL, NULL);
                bool popup = ImGui::IsPopupOpen("", ImGuiPopupFlags_AnyPopupId), typing = ui_text_busy();
                if (!popup && !typing && !shell_took_back() && cap_dev < 0 && !controls_ui_took_back() &&
                    ImGui::IsWindowFocused(ImGuiFocusedFlags_RootAndChildWindows) &&
                    (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false)))
                    back = true;
                ImGui::PopFont();
                ImGui::EndChild();
                if (back) {
                    bind_capture_cancel();
                    shell_search_clear();
                    settings_save();
                    page = MAIN, g_refocus = !strcmp(shell_selected(SHELL_LAUNCHER), "files") ? SETUP : SETTINGS;
                }
            } else if (update_only) {
                pthread_mutex_lock(&g_lock);
                std::string job = g_job;
                pthread_mutex_unlock(&g_lock);
                draw_busy_overlay(ds, job, false);
            }

            // status (lower left) and version (lower right) - not under the Settings / Game Files windows
            if (page == MAIN) {
            ImGui::PushFont(g_font_small);
            draw_status_checklist(g_setup_status, busy, x0, ds.y - 70 * s, fminf(ds.x * 0.45f, 560 * s));
            if (g_onedrive > 0 && !g_settings.onedrive_kept) {
                float w = fminf(ds.x * 0.42f, 560 * s);
                ImGui::SetCursorPos(ImVec2(ds.x - w - 60 * s, 60 * s));
                int r = onedrive_notice(s, w, g_setup_status.empty());
                if (r == 1) onedrive_keep();
                else if (r == 2) choose_data_folder();
            }
            if (const char *f = getenv("LARECOMP_LAUNCHER_FONT")) {  // (test) which typeface this window shows
                const char *b = strrchr(f, '/');
                ImGui::GetWindowDrawList()->AddText(ImVec2(ImGui::GetWindowPos().x + 20 * s, ImGui::GetWindowPos().y + 16 * s),
                                                    PAL_TEXT, b ? b + 1 : f);
            }
            // (version, Support and the update line now sit in the top bar)
            if (int sp = spotlight_draw(ds, s); sp >= 0) {
                if (sp == 11) mods_page_open_linkle();  // the Linkle slide opens the Mods page on its set
                menu_tabs_focus_tab(sp), page = SETTINGS;
            }
            ImGui::PopFont();
            }
            ImGui::EndDisabled();
            data_folder_popup(s);  // (another data folder picked: move / start fresh, then restart)
            ImGui::End();
            ImGui::PopStyleColor();
            if (waiting) draw_busy_overlay(ds, "", false, true);
            osk_draw(g_font_menu, s * 0.7f);  // (a text field activated with the controller)
            mods_toast_draw(ds, g_font_small, s / 1.5f);  // an install finished: tell the player wherever they are
            typed_before = ui_text_busy();

            {
                bool ui_focus = (SDL_GetWindowFlags(win) & SDL_WINDOW_INPUT_FOCUS) != 0;
                ui_cursor_use(ui_focus);
            }
            mods_drop_overlay(s / 1.5f);  // (its and the toast's sizes are in 1080ths of the height)
            ImGui::Render();
#ifdef __APPLE__
            ImGui_ImplMetal_RenderDrawData(ImGui::GetDrawData(), cb, enc);
            [enc endEncoding];
            id<MTLTexture> shot = nil;
            if (shot_at && ++frame == shot_at) {
                MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:drawable.texture.pixelFormat
                                             width:drawable.texture.width height:drawable.texture.height mipmapped:NO];
                td.storageMode = MTLStorageModeShared;
                shot = [dev newTextureWithDescriptor:td];
                id<MTLBlitCommandEncoder> bl = [cb blitCommandEncoder];
                [bl copyFromTexture:drawable.texture toTexture:shot];
                [bl endEncoding];
            }
            [cb presentDrawable:drawable];
            [cb commit];
            if (shot) {
                [cb waitUntilCompleted];
                save_png(shot, getenv("LARECOMP_SHOT_PATH") ? getenv("LARECOMP_SHOT_PATH") : "build/launcher.png");
                exit(0);
            }
#else
            ImGui_ImplVulkan_RenderDrawData(ImGui::GetDrawData(), (VkCommandBuffer)vk_frame_cmd());
            bool shot = shot_at && ++frame == shot_at;
            vk_frame_end(shot ? getenv("LARECOMP_SHOT_PATH") ? getenv("LARECOMP_SHOT_PATH") : "build/launcher.png" : NULL);
            if (shot) exit(0);
#endif
        }
    }
    // play: hand the window to the game
    ui_cursor_use(false);
#ifndef __APPLE__
    vk_antilag_pause(false);
#endif
    settings_save();
#ifdef __APPLE__
    ImGui_ImplMetal_Shutdown();
#else
    vk_imgui_backend_shutdown();
#endif
    ImGui_ImplSDL3_Shutdown();
    ImGui::DestroyContext(ctx);
    ImGui::SetCurrentContext(prev_ctx);
    // The textures belong to the device this run used. Quit to Start Screen runs launcher_run again in the same process on a
    // new device: a stale g_art made load_art return early and drew nothing (no backdrop), and stale thumbnails the same.
    g_bg = 0, g_art = 0, g_bg_w = g_bg_h = g_art_w = g_art_h = 0;
    mods_page_reset();
#ifdef __APPLE__
    g_ui_pictures.clear();
#endif
    // The spotlight pictures are GPU textures of this device too: the next start screen loads them again. (Left as they
    // were, the next draw read freed textures: a crash on Quit to Start Screen.)
    for (SpotPic &p : g_spot_pics) p.tex = {}, p.w = p.h = 0, p.done = false, p.next = 0.0;
    g_start_screen = 0;
}
