// In-game updater (runtime/ui/update_install.h): release asset names, finding an asset in a GitHub releases
// JSON body, the download-host guard, SHA256SUMS lookup and the Windows helper's shape. No game, no network.
// Build + run (from the repo root): clang++ -std=c++17 -O1 tools/test_update_install.cpp -o build/test-update-install &&
// build/test-update-install [releases.json]
// With a releases.json argument (a saved api.github.com/.../releases body) it also checks the v0.8.8 assets
// against that real response; without one only the synthetic bodies below run.
#include <stdio.h>
#include <stdlib.h>

#include "../runtime/ui/update_install.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(int argc, char **argv) {
    // Asset names per platform (the names release-auto.yml publishes).
    CHECK(update_asset_name("v0.9.0", UP_WIN_X64) == "SkywardRecomp-v0.9.0-windows.zip", "win x64 name");
    CHECK(update_asset_name("v0.9.0", UP_WIN_ARM64) == "SkywardRecomp-v0.9.0-windows-aarch64.zip", "win arm64 name");
    CHECK(update_asset_name("v0.9.0", UP_LINUX_X64) == "SkywardRecomp-v0.9.0-linux-x86_64.AppImage", "linux x64 name");
    CHECK(update_asset_name("v0.9.0", UP_LINUX_ARM64) == "SkywardRecomp-v0.9.0-linux-aarch64.AppImage", "linux arm64 name");
    CHECK(update_asset_name("beta_6.1", UP_MAC_ARM64) == "SkywardRecomp-beta_6.1-macOS.dmg", "mac name");
    CHECK(update_asset_name("v0.9.0", UP_UNKNOWN).empty(), "unknown platform has no asset");
    CHECK(update_asset_name("v0.9.0", 99).empty(), "bogus platform has no asset");
    CHECK(update_asset_name("", UP_WIN_X64).empty(), "empty tag has no asset");
    CHECK(update_asset_name("../v0.9.0", UP_WIN_X64).empty(), "a tag naming a path has no asset");
    CHECK(update_asset_name("v0.9.0\\x", UP_WIN_X64).empty(), "a tag with a backslash has no asset");

    // Finding assets in a releases body: fields follow the name; the release's own "name" comes first.
    const char *body =
        "[\n"
        "  {\n"
        "    \"tag_name\": \"v0.9.0\",\n"
        "    \"name\": \"SkywardRecomp v0.9.0\",\n"
        "    \"assets\": [\n"
        "      {\n"
        "        \"name\": \"SkywardRecomp-v0.9.0-windows.zip\",\n"
        "        \"label\": \"\",\n"
        "        \"uploader\": {\"login\": \"Ramasanjaya22\", \"id\": 1},\n"
        "        \"content_type\": \"application/zip\",\n"
        "        \"size\": 167269063,\n"
        "        \"browser_download_url\": \"https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/SkywardRecomp-v0.9.0-windows.zip\"\n"
        "      },\n"
        "      {\n"
        "        \"name\" : \"SHA256SUMS\",\n"
        "        \"size\" : 522,\n"
        "        \"browser_download_url\" : \"https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/SHA256SUMS\"\n"
        "      }\n"
        "    ]\n"
        "  },\n"
        "  {\n"
        "    \"tag_name\": \"v0.8.8\",\n"
        "    \"name\": \"SkywardRecomp v0.8.8\",\n"
        "    \"assets\": [{\"name\":\"SkywardRecomp-v0.8.8-windows.zip\",\"size\":42,\"browser_download_url\":\"https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.8.8/SkywardRecomp-v0.8.8-windows.zip\"}]\n"
        "  }\n"
        "]\n";
    UpdateAsset a;
    CHECK(update_find_asset(body, "SkywardRecomp-v0.9.0-windows.zip", &a), "finds the windows zip");
    CHECK(a.size == 167269063, "windows zip size (%llu)", (unsigned long long)a.size);
    CHECK(a.url == "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/SkywardRecomp-v0.9.0-windows.zip",
          "windows zip url ('%s')", a.url.c_str());
    CHECK(update_find_asset(body, "SHA256SUMS", &a) && a.size == 522, "finds SHA256SUMS (spaced keys)");
    CHECK(update_find_asset(body, "SkywardRecomp-v0.8.8-windows.zip", &a) && a.size == 42, "finds the compact asset in the second release");
    CHECK(!update_find_asset(body, "SkywardRecomp-v0.9.0-linux-x86_64.AppImage", &a), "an asset the body lacks is not found");
    // The release's own name is a "name" field too, but no download url follows it before the next asset: refused.
    CHECK(!update_find_asset(body, "SkywardRecomp v0.9.0", &a), "the release name is not an downloadable asset");
    CHECK(!update_find_asset("{\"name\": \"SkywardRecomp-v1-windows.zip\", \"size\": 3}", "SkywardRecomp-v1-windows.zip", &a),
          "a name with no download url after it is refused");

    // Only this repo's release downloads pass.
    CHECK(update_asset_url_ok("https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/x.zip"), "own release url passes");
    CHECK(!update_asset_url_ok("https://evil.example/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/x.zip"), "evil host refused");
    CHECK(!update_asset_url_ok("https://github.com/other/repo/releases/download/v0.9.0/x.zip"), "another repo refused");
    CHECK(!update_asset_url_ok("http://github.com/Ramasanjaya22/SkywardRecomp/releases/download/v0.9.0/x.zip"), "plain http refused");
    CHECK(!update_asset_url_ok("https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/"), "bare prefix refused");

    // SHA256SUMS lines.
    const std::string sums =
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  SkywardRecomp-v0.9.0-windows.zip\r\n"
        "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789 *SkywardRecomp-v0.9.0-macOS.dmg\n"
        "not-a-hash  SkywardRecomp-v0.9.0-SHA256SUMS\n";
    std::string hex;
    CHECK(update_sha256sums_lookup(sums, "SkywardRecomp-v0.9.0-windows.zip", &hex) &&
          hex == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "two-space line, CRLF (%s)", hex.c_str());
    CHECK(update_sha256sums_lookup(sums, "SkywardRecomp-v0.9.0-macOS.dmg", &hex) &&
          hex == "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789", "binary-mode line lower-cased (%s)", hex.c_str());
    CHECK(!update_sha256sums_lookup(sums, "SkywardRecomp-v0.9.0-linux-x86_64.AppImage", &hex), "no line, no checksum");
    CHECK(!update_sha256sums_lookup(sums, "SkywardRecomp-v0.9.0-windows.zip.bak", &hex), "a longer filename does not match");
    CHECK(!update_sha256sums_lookup("xyz  SkywardRecomp-v0.9.0-windows.zip\n", "SkywardRecomp-v0.9.0-windows.zip", &hex),
          "a short non-hex token is not a checksum");

    // The Windows helper: waits for the game, then copies (never mirrors), never before the exe check.
    {
        std::string s = update_windows_helper_script();
        size_t exe = s.find("skywardrecomp.exe"), wait = s.find("Get-Process"), copy = s.find("robocopy"),
               clean = s.find("Remove-Item"), re = s.find("Start-Process");
        CHECK(exe < wait && wait < copy && copy < clean && clean < re, "helper order: exe check, wait, copy, clean, relaunch");
        CHECK(s.find("/E ") != std::string::npos && s.find("/MIR") == std::string::npos, "helper copies without mirroring (player data stays)");
        CHECK(s.find("$args[0]") != std::string::npos && s.find("$args[5]") != std::string::npos, "helper takes its paths as arguments");
        CHECK(s.find("Ramasanjaya22") == std::string::npos && s.find("C:\\") == std::string::npos, "helper has no baked-in paths");
    }

    if (argc > 1) {  // a real api.github.com releases body
        FILE *f = fopen(argv[1], "rb");
        CHECK(f != NULL, "opens %s", argv[1]);
        std::string text;
        if (f) {
            char buf[65536];
            size_t n;
            while ((n = fread(buf, 1, sizeof buf, f)) > 0) text.append(buf, n);
            fclose(f);
        }
        const char *want[] = {"SkywardRecomp-v0.8.8-windows.zip", "SkywardRecomp-v0.8.8-windows-aarch64.zip",
                              "SkywardRecomp-v0.8.8-linux-x86_64.AppImage", "SkywardRecomp-v0.8.8-linux-aarch64.AppImage",
                              "SkywardRecomp-v0.8.8-macOS.dmg", "SHA256SUMS"};
        for (const char *name : want) {
            UpdateAsset got;
            bool ok = update_find_asset(text, name, &got);
            CHECK(ok && got.size > 0 && update_asset_url_ok(got.url), "real body: %s (size %llu, url '%s')",
                  name, (unsigned long long)got.size, got.url.c_str());
        }
    }

    // The checksum list is the chosen release's own, wherever it stands in the list.
    {
        const std::string base = "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/";
        const std::string json = "[{\"name\":\"SHA256SUMS\",\"browser_download_url\":\"" + base + "ci-test-9/SHA256SUMS\"},"
                                 "{\"name\":\"SHA256SUMS\",\"browser_download_url\":\"" + base + "v0.9.2/SHA256SUMS\"}]";
        CHECK(update_release_sums_url(json, "v0.9.2") == base + "v0.9.2/SHA256SUMS", "another release's list was taken");
        CHECK(update_release_sums_url(json, "v0.9.3").empty(), "a release without a list got one");
    }

    if (fails) { printf("%d failed\n", fails); return 1; }
    printf("update install: all passed\n");
    return 0;
}
