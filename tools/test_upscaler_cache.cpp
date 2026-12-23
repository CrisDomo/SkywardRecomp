// The DLSS / FSR files an older version left behind are found and kept (runtime/upscaler_cache.cpp): each way a player
// updates, and what must not be taken. test_upscaler_cache <scratch folder> [the real 0.9.0 AppImage]
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <sstream>

#include "upscaler_cache.h"
extern "C" {
#include "platform.h"
}
namespace fs = std::filesystem;

extern "C" const char *rt_data_root(void) { return ""; }
extern "C" bool plat_exe_path(char *, size_t) { return false; }
#ifndef REAL_SPAWN
extern "C" PlatProc plat_spawn_in(const char *, const char *const[], const char *, bool) { return 0; }
extern "C" int plat_proc_wait(PlatProc, bool) { return 1; }
#endif

#define CHECK(c) do { if (!(c)) { printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); exit(1); } } while (0)
static void put(const fs::path &p, const std::string &s) {
    fs::create_directories(p.parent_path());
    std::ofstream(p, std::ios::binary) << s;
}
static std::string get(const fs::path &p) {
    std::ifstream f(p, std::ios::binary);
    std::stringstream s;
    s << f.rdbuf();
    return s.str();
}

#ifdef _WIN32
#define EXE "skywardrecomp.exe"
#else
#define EXE "skywardrecomp"
#endif

int main(int argc, char **argv) {
    CHECK(argc >= 2);
    const fs::path t = fs::path(argv[1]) / "upscaler";
    // "dlss" and "fsr" as the published files: sizes and SHA-256 of these very bytes
    const std::vector<UpscalerFile> files = {
        {"lib-dlss.so.1", "", "lib-dlss.so", 4, "389c1075a3dcb3021d7b270dae55b8b326c5433f30e6e1dd72d5dbf00b4f5666"},
        {"amd.dll", "fsr", "amd.dll", 3, "2153b441328bac5ea05a80602c33e69ece7023dd48517e97f7718ba311a85a28"},
    };
    auto fresh = [&] { fs::remove_all(t); fs::create_directories(t); };
    auto s = [](const fs::path &p) { return p.u8string(); };

    // an update over the old folder, data folder elsewhere: whatever is beside the program is kept, its own version too
    fresh();
    put(t / "app/lib-dlss.so.2", "newer"), put(t / "app/amd.dll", "fsr"), put(t / "app/other.dll", "x");
    CHECK(upscaler_adopt_own(files, s(t / "app"), s(t / "data")) == 2);
    CHECK(get(t / "data/lib-dlss.so.2") == "newer" && get(t / "data/fsr/amd.dll") == "fsr" && !fs::exists(t / "data/other.dll"));
    CHECK(upscaler_adopt_own(files, s(t / "app"), s(t / "data")) == 0);
    // the data folder is the program folder (Windows): the game finds them there, nothing is doubled
    CHECK(upscaler_adopt_own(files, s(t / "app"), s(t / "app")) == 0 && !fs::exists(t / "app/fsr"));
    CHECK(upscaler_adopt_near(files, s(t / "app"), s(t / "app"), {s(t)}) == 0);

    // the new version unzipped beside the old one, each in a folder named after its zip
    fresh();
    put(t / "v090/SkywardRecomp/" EXE, "e"), put(t / "v090/SkywardRecomp/lib-dlss.so.1", "dlss"), put(t / "v090/SkywardRecomp/amd.dll", "fsr");
    put(t / "v091/SkywardRecomp/" EXE, "e");
    const std::string now = s(t / "v091/SkywardRecomp");
    CHECK(upscaler_adopt_near(files, now, now, {s(t / "v091"), s(t)}) == 2);
    CHECK(get(t / "v091/SkywardRecomp/lib-dlss.so.1") == "dlss" && get(t / "v091/SkywardRecomp/fsr/amd.dll") == "fsr");
    CHECK(get(t / "v090/SkywardRecomp/lib-dlss.so.1") == "dlss");  // (the old folder is left as it was)
    CHECK(upscaler_adopt_near(files, now, now, {s(t)}) == 0);

    // not taken: a changed file, a folder without the program, and never over a file the player has
    fresh();
    put(t / "bad/" EXE, "e"), put(t / "bad/lib-dlss.so.1", "dlsX"), put(t / "bad/amd.dll", "longer");
    put(t / "tools/lib-dlss.so.1", "dlss"), put(t / "new/" EXE, "e");
    CHECK(upscaler_adopt_near(files, s(t / "new"), s(t / "data"), {s(t)}) == 0);
    CHECK(!fs::exists(t / "data/lib-dlss.so.1") && !fs::exists(t / "data/lib-dlss.so.1.part"));
    put(t / "old/" EXE, "e"), put(t / "old/lib-dlss.so.1", "dlss"), put(t / "old/fsr/amd.dll", "fsr"), put(t / "data/lib-dlss.so.9", "mine");
    CHECK(upscaler_adopt_near(files, s(t / "new"), s(t / "data"), {s(t / "nowhere"), s(t)}) == 1);  // (FSR in the old data folder)
    CHECK(get(t / "data/lib-dlss.so.9") == "mine" && !fs::exists(t / "data/lib-dlss.so.1") && get(t / "data/fsr/amd.dll") == "fsr");

    // an AppImage that is not the published one is never started
    fresh();
    put(t / "Downloads/SkywardRecomp-v0.9.0-linux-x86_64.AppImage", "#!/bin/sh\n");
    CHECK(upscaler_adopt_appimage(files, s(t / "data"), {s(t / "Downloads")}) == 0);
    if (argc > 2) {  // (the maintainer's check, with the real file)
        const auto real = upscaler_shipped_files();
        CHECK(upscaler_adopt_appimage(real, s(t / "data"), {s(fs::path(argv[2]).parent_path())}) == (int)real.size());
        CHECK(!fs::exists(t / "data/cache/old-appimage"));
        CHECK(upscaler_adopt_appimage(real, s(t / "data"), {s(fs::path(argv[2]).parent_path())}) == 0);
        printf("the real AppImage: ok\n");
    }
    puts("upscaler cache: ok");
}
