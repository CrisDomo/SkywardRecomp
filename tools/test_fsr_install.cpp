// Native FSR 4 install (runtime/ui/fsr_install.h): the platform gate, the download URL guard and the ELF check that keeps
// a wrong file from landing where the renderer dlopens from. No game, no network.
// Build + run (from the repo root): clang++ -std=c++17 -O1 tools/test_fsr_install.cpp -o build/test-fsr-install &&
// build/test-fsr-install
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../runtime/ui/fsr_install.h"
#include "../runtime/ui/update_tags.h"  // tag_rank

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// The first 20 bytes of an ELF header: 64-bit LE ET_DYN x86-64, with fields to break one at a time.
static void elf_header(unsigned char h[20], int cls, int data, int type, int machine) {
    memset(h, 0, 20);
    h[0] = 0x7f, h[1] = 'E', h[2] = 'L', h[3] = 'F';
    h[4] = (unsigned char)cls, h[5] = (unsigned char)data;
    h[16] = (unsigned char)type, h[18] = (unsigned char)(machine & 0xff), h[19] = (unsigned char)(machine >> 8);
}

int main() {
    // The vendors' files: AMD's FSR on Windows, NVIDIA's DLSS on Windows and Linux (x86-64 only), pinned.
    {
        struct { int engine, platform, n; const char *host; } want[] = {
            {VENDOR_FSR, UP_WIN_X64, 3, "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/"},
            {VENDOR_DLSS, UP_WIN_X64, 3, "https://raw.githubusercontent.com/NVIDIA/DLSS/"},
            {VENDOR_DLSS, UP_LINUX_X64, 3, "https://raw.githubusercontent.com/NVIDIA/DLSS/"},
        };
        for (const auto &w : want) {
            int n = 0;
            const VendorFile *f = vendor_files(w.engine, w.platform, &n);
            CHECK(n == w.n, "engine %d platform %d: %d files", w.engine, w.platform, n);
            for (int i = 0; i < n; i++) {
                CHECK(!strncmp(f[i].url, w.host, strlen(w.host)), "not from the vendor: %s", f[i].url);
                CHECK(strlen(f[i].sha256) == 64 && f[i].size > 0, "no pin: %s", f[i].name);
                CHECK(!strpbrk(f[i].name, "/\\"), "a name that leaves the folder: %s", f[i].name);
            }
        }
        int none = -1;
        CHECK(!vendor_files(VENDOR_FSR, UP_LINUX_X64, &none) && !none, "linux FSR is the native library");
        CHECK(!vendor_files(VENDOR_DLSS, UP_WIN_ARM64, &none) && !none, "no DLSS for windows arm64");
        CHECK(!vendor_files(VENDOR_DLSS, UP_MAC_ARM64, &none) && !none, "no DLSS on macOS");
        CHECK(!strcmp(vendor_dir(VENDOR_FSR), "fsr") && !*vendor_dir(VENDOR_DLSS), "where the loaders look");
    }

    // Only Linux x86-64 has the native library.
    CHECK(fsr_install_platform_ok(UP_LINUX_X64), "linux x64 installs");
    CHECK(!fsr_install_platform_ok(UP_LINUX_ARM64), "linux arm64 has no AMD build");
    CHECK(!fsr_install_platform_ok(UP_WIN_X64), "windows takes AMD's own DLLs, not the native library");
    CHECK(!fsr_install_platform_ok(UP_MAC_ARM64), "macOS has MetalFX");
    CHECK(!fsr_install_platform_ok(UP_UNKNOWN), "unknown platform");

    // URLs: this project's release download of the pinned tag, and nothing that leaves it.
    const std::string asset = fsr_native_url(FSR_NATIVE_ASSET), sums = fsr_native_url(FSR_NATIVE_SUMS);
    CHECK(asset == "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/" FSR_NATIVE_TAG "/" FSR_NATIVE_ASSET,
          "asset url: %s", asset.c_str());
    CHECK(sums == "https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/" FSR_NATIVE_TAG "/SHA256SUMS",
          "sums url: %s", sums.c_str());
    CHECK(update_asset_url_ok(asset) && update_asset_url_ok(sums), "both urls pass the download-host guard");
    CHECK(fsr_native_url("").empty(), "an empty name has no url");
    CHECK(fsr_native_url("../x").empty(), "a name with a slash has no url");
    CHECK(fsr_native_url("a\\b").empty(), "a name with a backslash has no url");
    CHECK(strcmp(FSR_NATIVE_FILE, "amd_fidelityfx_upscaler_vk.so") == 0, "fsr.c loads this exact name");
    // The component's release is no app update: the start screen's update check ignores every tag it ranks -1.
    CHECK(tag_rank(FSR_NATIVE_TAG) == -1, "the FSR component tag %s must not rank as an app release", FSR_NATIVE_TAG);

    // The ELF check.
    unsigned char h[20];
    elf_header(h, 2, 1, 3, 0x3e);
    CHECK(fsr_looks_like_x64_so(h, sizeof h), "x86-64 shared object is accepted");
    elf_header(h, 1, 1, 3, 0x3e);
    CHECK(!fsr_looks_like_x64_so(h, sizeof h), "32-bit ELF is refused");
    elf_header(h, 2, 2, 3, 0x3e);
    CHECK(!fsr_looks_like_x64_so(h, sizeof h), "big-endian ELF is refused");
    elf_header(h, 2, 1, 2, 0x3e);
    CHECK(!fsr_looks_like_x64_so(h, sizeof h), "an executable (ET_EXEC) is refused");
    elf_header(h, 2, 1, 3, 0xb7);
    CHECK(!fsr_looks_like_x64_so(h, sizeof h), "an ARM64 ELF is refused");
    elf_header(h, 2, 1, 3, 0x3e);
    h[0] = 'M', h[1] = 'Z';
    CHECK(!fsr_looks_like_x64_so(h, sizeof h), "a Windows DLL is refused");
    elf_header(h, 2, 1, 3, 0x3e);
    CHECK(!fsr_looks_like_x64_so(h, 19), "a truncated header is refused");
    CHECK(!fsr_looks_like_x64_so(h, 0), "no bytes is refused");

    if (fails) { printf("%d failure(s)\n", fails); return 1; }
    printf("fsr install: all checks passed\n");
    return 0;
}
