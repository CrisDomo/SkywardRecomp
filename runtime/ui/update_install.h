// In-game updater (runtime/ui/launcher.mm): which release asset this build can install from, where it may be
// downloaded from, the checksum list that guards it, and the Windows helper that finishes an install after the
// game exits. Pure string logic (no OS calls, platform passed in): test tools/test_update_install.cpp.
#pragma once
#include <cstdint>
#include <stdlib.h>  // strtoull (fsr_install.mm includes this header with nothing else on Windows ARM64)
#include <string>

enum UpdatePlatform { UP_WIN_X64, UP_WIN_ARM64, UP_LINUX_X64, UP_LINUX_ARM64, UP_MAC_ARM64, UP_UNKNOWN = -1 };

// The release file for a platform (Makefile dist targets, .github/workflows/release-auto.yml): "" when the
// platform ships none, or the tag could name a path instead of a release.
static inline std::string update_asset_name(const std::string &tag, int platform) {
    const char *suffix = NULL;
    switch (platform) {
        case UP_WIN_X64: suffix = "-windows.zip"; break;
        case UP_WIN_ARM64: suffix = "-windows-aarch64.zip"; break;
        case UP_LINUX_X64: suffix = "-linux-x86_64.AppImage"; break;
        case UP_LINUX_ARM64: suffix = "-linux-aarch64.AppImage"; break;
        case UP_MAC_ARM64: suffix = "-macOS.dmg"; break;
        default: return "";
    }
    if (tag.empty() || tag.find_first_of("/\\") != std::string::npos) return "";
    return "SkywardRecomp-" + tag + suffix;
}

struct UpdateAsset {
    std::string name, url;
    uint64_t size = 0;
};

// Only this project's own release downloads may be fetched and installed over the game: a fixed host and repo
// prefix, whatever a releases response claims.
static inline bool update_asset_url_ok(const std::string &url) {
    const std::string prefix = "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/";
    return url.size() > prefix.size() && url.compare(0, prefix.size(), prefix) == 0;
}

// Read one quoted-string field ("key": "value", any spacing) at or after `at`. false: no such field (or no
// colon/quote after the key). On success *end is just past the closing quote.
static inline bool update_json_string(const std::string &json, size_t at, const char *key, std::string *value,
                                      size_t *end) {
    const std::string pat = std::string("\"") + key + "\"";
    size_t p = json.find(pat, at);
    if (p == std::string::npos) return false;
    p += pat.size();
    while (p < json.size() && (json[p] == ' ' || json[p] == '\t' || json[p] == '\r' || json[p] == '\n')) p++;
    if (p >= json.size() || json[p] != ':') return false;
    p++;
    while (p < json.size() && (json[p] == ' ' || json[p] == '\t' || json[p] == '\r' || json[p] == '\n')) p++;
    if (p + 1 >= json.size() || json[p] != '"') return false;
    size_t q = json.find('"', p + 1);
    if (q == std::string::npos) return false;
    *value = json.substr(p + 1, q - p - 1);
    if (end) *end = q + 1;
    return true;
}

// Find an asset by name in a GitHub releases JSON body and read its size and browser_download_url: in each
// asset object both follow the name, before the next asset's name (the uploader object has no "name" key).
static inline bool update_find_asset(const std::string &json, const std::string &name, UpdateAsset *out) {
    for (size_t at = 0;;) {
        std::string found;
        size_t end = 0;
        if (!update_json_string(json, at, "name", &found, &end)) return false;
        if (found == name) {
            size_t bound = json.find("\"name\"", end);  // the next asset's name (npos: the last asset)
            std::string url;
            if (!update_json_string(json, end, "browser_download_url", &url, NULL)) return false;
            size_t url_at = json.find("\"browser_download_url\"", end);
            if (bound != std::string::npos && url_at >= bound) return false;
            uint64_t size = 0;
            size_t sp = json.find("\"size\"", end);
            if (sp != std::string::npos && (bound == std::string::npos || sp < bound)) {
                size_t c = json.find(':', sp);
                if (c != std::string::npos) size = strtoull(json.c_str() + c + 1, NULL, 10);
            }
            out->name = found, out->url = url, out->size = size;
            return true;
        }
        at = end;
    }
}

// The checksum list of one release. Every release has a file of that name, and the releases list is not ordered by
// version, so it is picked by its address, never by name alone (the first "SHA256SUMS" may be another release's).
static inline std::string update_release_sums_url(const std::string &json, const std::string &tag) {
    const std::string url = "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/" + tag + "/SHA256SUMS";
    return json.find("\"" + url + "\"") == std::string::npos ? std::string() : url;
}

// The SHA256SUMS line for `filename` ("<hex>  <name>" or "<hex> *<name>", CRLF tolerated): *hex lower-case.
static inline bool update_sha256sums_lookup(const std::string &text, const std::string &filename, std::string *hex) {
    for (size_t at = 0; at < text.size();) {
        size_t eol = text.find('\n', at);
        std::string line = text.substr(at, (eol == std::string::npos ? text.size() : eol) - at);
        at = eol == std::string::npos ? text.size() : eol + 1;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        if (line.size() < 66) continue;
        bool token = true;
        for (int i = 0; i < 64; i++) {
            char c = line[(size_t)i];
            token &= (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
        }
        if (!token) continue;
        size_t p = 64;
        while (p < line.size() && (line[p] == ' ' || line[p] == '\t')) p++;
        if (p < line.size() && line[p] == '*') p++;  // (sha256sum binary-mode marker)
        if (line.substr(p) != filename) continue;
        *hex = line.substr(0, 64);
        for (char &c : *hex) if (c >= 'A' && c <= 'F') c = char(c - 'A' + 'a');
        return true;
    }
    return false;
}

// The Windows finisher, run by PowerShell after this process exits (the exe and its DLLs are locked until then):
// wait for the game, copy the extracted update over the install folder (a plain copy, never a mirror: the
// player's extracted game, saves and settings live in that same folder and stay), clean the download staging,
// relaunch. Arguments arrive as $args[0..5]: leaving pid, src, dst, exe, log, cleanup.
static inline std::string update_windows_helper_script() {
    return
        "$pidToWait = [int]$args[0]\r\n"
        "$src = $args[1]\r\n"
        "$dst = $args[2]\r\n"
        "$exe = $args[3]\r\n"
        "$log = $args[4]\r\n"
        "$cleanup = $args[5]\r\n"
        "function Log($m) { \"$(Get-Date -Format o) $m\" | Out-File -Append -Encoding utf8 $log }\r\n"
        "Log 'update helper started'\r\n"
        "if (-not (Test-Path (Join-Path $src 'skywardrecomp.exe'))) { Log 'the update has no skywardrecomp.exe; nothing was copied'; exit 1 }\r\n"
        "for ($i = 0; $i -lt 1200 -and (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 500 }\r\n"
        "Start-Sleep -Milliseconds 500\r\n"
        "& robocopy $src $dst /E /R:3 /W:2 /NFL /NDL /NJH /NJS /NP\r\n"
        "$rc = $LASTEXITCODE\r\n"
        "Log \"robocopy exit $rc\"\r\n"
        "if ($rc -lt 8) {\r\n"
        "    if ($cleanup -and (Test-Path $cleanup)) { Remove-Item -Recurse -Force $cleanup -ErrorAction SilentlyContinue }\r\n"
        "    Start-Process $exe\r\n"
        "    Log 'relaunched'\r\n"
        "} else {\r\n"
        "    Log 'the copy failed; start SkywardRecomp.exe again (or use the GitHub release page) to finish the update by hand'\r\n"
        "}\r\n";
}
