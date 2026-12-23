#include "upscaler_cache.h"

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>

#include "cache_sha256.h"
extern "C" {
#include "paths.h"
#include "platform.h"
#include "rt.h"
}

namespace fs = std::filesystem;
using Files = std::vector<UpscalerFile>;

#ifdef _WIN32
static const char *const EXE = "skywardrecomp.exe";
#else
static const char *const EXE = "skywardrecomp";
#endif

std::vector<UpscalerFile> upscaler_shipped_files() {
#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64))
    return {
        {"nvngx_dlss.dll", "", "nvngx_dlss.dll", 58956912, "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e"},
        {"nvngx_dlssg.dll", "", "nvngx_dlssg.dll", 7506544, "8d59d49b36410dd6b62fef2503a5871d347415bd85d943fa0848563a95dd50c7"},
        {"amd_fidelityfx_loader_vk.dll", "fsr", "amd_fidelityfx_loader_vk.dll", 39184,
         "38a56a01fb3565c0757d9f5c1e4e69de4b65e5f2e5769b323b200dc1f142bab9"},
        {"amd_fidelityfx_upscaler_vk.dll", "fsr", "amd_fidelityfx_upscaler_vk.dll", 36135696,
         "4a7e895af6e0b615d40a84d59eb8c2b1054ad91cdd0c739567940270d51bdab7"},
    };
#elif defined(__linux__) && defined(__x86_64__) && !defined(__ANDROID__)
    // (FSR 4 was never in the AppImage: the start screen installs it in <data>/fsr/, which an update keeps)
    return {
        {"libnvidia-ngx-dlss.so.310.9.16", "", "libnvidia-ngx-dlss.so", 59481944,
         "30982c937afed85c96b8d313323de9a650a2eec6de1bb0f714b21750f4ce98f6"},
        {"libnvidia-ngx-dlssg.so.310.9.16", "", "libnvidia-ngx-dlssg.so", 7391232,
         "574839cae01c835de4d5845c36ca9cf75361f8160bd52397142c36a24e29e6f7"},
    };
#else
    return {};
#endif
}

// The 0.9.0 AppImage, the last with the DLSS libraries inside. It is started to unpack them, so it must be that file.
static const uint64_t OLD_APPIMAGE_SIZE = 140397048;
static const char *const OLD_APPIMAGE_SHA256 = "8e05b76c821d3e4270984f31e314b769938192959b4f19526ddb4bee8647a894";

static std::string sha256_of(const fs::path &p) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return "";
    CacheSha256 h;
    std::vector<char> buf(1 << 20);
    while (in.read(buf.data(), (std::streamsize)buf.size()) || in.gcount()) h.add(buf.data(), (size_t)in.gcount());
    return in.bad() ? "" : h.finish();
}

static bool is_file(const fs::path &p) {
    std::error_code ec;
    return fs::is_regular_file(p, ec);
}

static bool has_family(const fs::path &dir, const std::string &family) {
    std::error_code ec;
    for (fs::directory_iterator it(dir, ec), end; !ec && it != end; it.increment(ec)) {
        const std::string n = it->path().filename().u8string();
        if (n.compare(0, family.size(), family) == 0 && (n.size() < 5 || n.compare(n.size() - 5, 5, ".part") != 0)) return true;
    }
    return false;
}

// Copies beside the destination and renames, so a copy cut short never looks like the file. sha256 "": any content.
static bool copy_in(const fs::path &src, const fs::path &dst, const std::string &sha256) {
    std::error_code ec;
    fs::create_directories(dst.parent_path(), ec);
    fs::path part = dst;
    part += ".part";
    fs::remove(part, ec);
    const bool ok = fs::copy_file(src, part, fs::copy_options::overwrite_existing, ec) && !ec &&
                    fs::file_size(part, ec) == fs::file_size(src, ec) && !ec && (sha256.empty() || sha256_of(part) == sha256);
    if (ok) fs::rename(part, dst, ec);
    if (ok && !ec) return true;
    std::error_code ignored;
    fs::remove(part, ignored);
    return false;
}

static bool in_data(const UpscalerFile &f, const fs::path &data) { return has_family(f.dir.empty() ? data : data / f.dir, f.family); }

int upscaler_adopt_own(const Files &files, const std::string &exe_dir, const std::string &data) {
    const fs::path exe = fs::u8path(exe_dir), root = fs::u8path(data);
    std::error_code ec;
    if (exe_dir.empty() || data.empty() || fs::equivalent(exe, root, ec)) return 0;  // (Windows' default: they stay where they are)
    int copied = 0;
    for (const UpscalerFile &f : files) {
        if (in_data(f, root)) continue;
        for (const fs::path &dir : {exe, exe / "ngx", exe / "fsr"}) {
            bool done = false;
            for (fs::directory_iterator it(dir, ec), end; !ec && it != end && !done; it.increment(ec)) {
                const std::string n = it->path().filename().u8string();  // (the player's own may have another version in its name)
                if (n.compare(0, f.family.size(), f.family) != 0 || !is_file(it->path())) continue;
                done = copy_in(it->path(), root / f.dir / fs::u8path(n), "");
                if (done) copied++, LOG("[runtimes] %s: kept from the program folder\n", n.c_str());
            }
            if (done) break;
        }
    }
    return copied;
}

// The files neither the data folder nor this program's own folder has.
static Files missing(const Files &files, const fs::path &exe, const fs::path &data) {
    Files out;
    for (const UpscalerFile &f : files)
        if (!in_data(f, data) && (exe.empty() || (!has_family(exe, f.family) && !has_family(exe / "ngx", f.family)))) out.push_back(f);
    return out;
}

// Takes what `want` still lacks out of dir; what was taken leaves the list.
static int take(Files &want, const fs::path &dir, const fs::path &data, const char *from) {
    int copied = 0;
    for (size_t i = 0; i < want.size();) {
        const UpscalerFile &f = want[i];
        bool done = false;
        for (const char *sub : {"", "fsr", "ngx"}) {
            const fs::path src = (*sub ? dir / sub : dir) / f.name;
            std::error_code ec;
            if (!is_file(src) || fs::file_size(src, ec) != f.size || ec) continue;
            if ((done = copy_in(src, data / f.dir / f.name, f.sha256))) break;
        }
        if (!done) { i++; continue; }
        copied++;
        LOG("[runtimes] %s: taken from %s\n", f.name.c_str(), from);
        want.erase(want.begin() + (std::ptrdiff_t)i);
    }
    return copied;
}

int upscaler_adopt_near(const Files &files, const std::string &exe_dir, const std::string &data,
                        const std::vector<std::string> &places) {
    const fs::path exe = fs::u8path(exe_dir), root = fs::u8path(data);
    Files want = missing(files, exe, root);
    int copied = 0;
    for (const std::string &place : places) {
        if (want.empty()) break;
        std::error_code ec;
        int seen = 0;
        for (fs::directory_iterator it(fs::u8path(place), fs::directory_options::skip_permission_denied, ec), end;
             !ec && it != end && !want.empty() && seen < 1000; it.increment(ec), seen++) {
            // (the release zip's own folder, or that folder inside one named after the zip)
            for (const fs::path &dir : {it->path(), it->path() / "SkywardRecomp"}) {
                std::error_code same;
                if (!is_file(dir / EXE) || fs::equivalent(dir, exe, same)) continue;
                copied += take(want, dir, root, dir.u8string().c_str());
            }
        }
    }
    return copied;
}

int upscaler_adopt_appimage(const Files &files, const std::string &data, const std::vector<std::string> &places) {
#if defined(__linux__) && defined(__x86_64__) && !defined(__ANDROID__)
    const fs::path root = fs::u8path(data), stage = root / "cache" / "old-appimage";
    Files want = missing(files, {}, root);
    if (want.empty()) return 0;
    int copied = 0;
    for (const std::string &place : places) {
        std::error_code ec;
        for (fs::directory_iterator it(fs::u8path(place), fs::directory_options::skip_permission_denied, ec), end;
             !ec && it != end && !copied; it.increment(ec)) {
            const fs::path p = fs::absolute(it->path());
            std::error_code e2;
            if (p.extension() != ".AppImage" || !is_file(p) || fs::file_size(p, e2) != OLD_APPIMAGE_SIZE || e2) continue;
            if (sha256_of(p) != OLD_APPIMAGE_SHA256) continue;
            fs::remove_all(stage, e2);
            fs::create_directories(stage, e2);
            const std::string app = p.u8string(), cwd = stage.u8string(), log = (stage / "unpack.log").u8string();
            const char *const argv[] = {app.c_str(), "--appimage-extract", "usr/bin/libnvidia-ngx-dlss*", NULL};
            const PlatProc proc = plat_spawn_in(cwd.c_str(), argv, log.c_str(), false);
            if (proc && plat_proc_wait(proc, true) == 0) copied = take(want, stage / "squashfs-root" / "usr" / "bin", root, app.c_str());
            else LOG("[runtimes] %s could not be unpacked\n", app.c_str());
            fs::remove_all(stage, e2);
        }
        if (copied) break;
    }
    return copied;
#else
    (void)files, (void)data, (void)places;
    return 0;
#endif
}

static std::string env(const char *name) {
    const char *v = getenv(name);
    return v ? v : "";
}

extern "C" void upscaler_cache_adopt(void) {
    const Files files = upscaler_shipped_files();
    const char *data = rt_data_root();
    char exe[1200];
    if (files.empty() || !data || !*data || !plat_exe_path(exe, sizeof exe)) return;
    try {
        const std::string exe_dir = fs::u8path(exe).parent_path().u8string();
        upscaler_adopt_own(files, exe_dir, data);
        if (missing(files, fs::u8path(exe_dir), fs::u8path(data)).empty()) return;
        std::vector<std::string> places;
        auto add = [&](const fs::path &p) {
            const std::string s = p.u8string();
            if (!s.empty() && std::find(places.begin(), places.end(), s) == places.end()) places.push_back(s);
        };
#ifdef _WIN32
        const fs::path parent = fs::u8path(exe_dir).parent_path();
        add(parent), add(parent.parent_path());
        const std::string home = env("USERPROFILE");
        if (!home.empty()) add(fs::u8path(home) / "Downloads");
        upscaler_adopt_near(files, exe_dir, data, places);
#else
        if (!fs::exists("/proc/driver/nvidia/version")) return;  // (DLSS is all there is to find, and it needs the card)
        const std::string app = env("APPIMAGE"), home = env("HOME");
        if (!app.empty()) add(fs::u8path(app).parent_path());
        if (!home.empty()) add(fs::u8path(home) / "Downloads"), add(fs::u8path(home) / "Applications");
        upscaler_adopt_appimage(files, data, places);
#endif
    } catch (const std::exception &e) {  // (the game runs without them)
        LOG("[runtimes] looking for the old version's DLSS / FSR files: %s\n", e.what());
    }
}
