// Native AMD FSR 4 for Linux x86-64, installed from the start screen / menu (runtime/ui/fsr_install.mm): which file
// it is, where it is downloaded from, the checks it must pass and where it lands. AMD ships FSR 4's Vulkan upscaler as a
// Windows DLL only; the release CI (.github/workflows/fsr-native.yml, tools/build_fsr_native.sh) builds the native
// amd_fidelityfx_upscaler_vk.so from AMD's own SDK DLL with the MIT-licensed fsr4up-vk and publishes it with its
// SHA256SUMS on a release of its own, so the app stays free of it until the player asks. Pure string / byte logic (no
// OS calls, platform passed in): test tools/test_fsr_install.cpp.
#pragma once
#include <cstddef>
#include <string>

#include "update_install.h"  // UP_*, update_asset_url_ok

// The release that holds the files below. Bump it when the build changes (a new fsr4up-vk commit or AMD SDK): the
// workflow, the script and the app all read this line (builder/crates/repotests/tests/text_checks2.rs keeps them equal).
#define FSR_NATIVE_TAG "fsr4-native-1"
// The release file and its checksum list, and the name fsr.c loads from the data folder's fsr/ (probe in fsr.c).
#define FSR_NATIVE_ASSET "SkywardRecomp-fsr4-linux-x86_64.so"
#define FSR_NATIVE_SUMS "SHA256SUMS"
#define FSR_NATIVE_FILE "amd_fidelityfx_upscaler_vk.so"
#define FSR_NATIVE_DIR "fsr"

// Only this platform has the file: AMD's DLL is x86-64 (no ARM64), the loader path is Linux's dlopen.
static inline bool fsr_install_platform_ok(int platform) { return platform == UP_LINUX_X64; }

// A file of that release; "" for a name that could leave it (a path, empty).
static inline std::string fsr_native_url(const std::string &file) {
    if (file.empty() || file.find_first_of("/\\") != std::string::npos) return "";
    const std::string url =
        std::string("https://github.com/Ramasanjaya22/SkywardRecomp/releases/download/") + FSR_NATIVE_TAG "/" + file;
    return update_asset_url_ok(url) ? url : "";
}

// Whether the first bytes are an x86-64 ELF shared object (what dlopen takes): magic, 64-bit, little endian, ET_DYN,
// EM_X86_64. A cheap guard that a wrong file is never put where the renderer loads it from; the checksum is the proof.
static inline bool fsr_looks_like_x64_so(const unsigned char *h, size_t n) {
    if (n < 20) return false;
    if (h[0] != 0x7f || h[1] != 'E' || h[2] != 'L' || h[3] != 'F') return false;
    if (h[4] != 2 || h[5] != 1) return false;                       // ELFCLASS64, little endian
    if (h[16] != 3 || h[17] != 0) return false;                     // ET_DYN
    return h[18] == 0x3e && h[19] == 0;                             // EM_X86_64
}

// ---- Vendor runtimes the player downloads from AMD's / NVIDIA's own GitHub (the "Install" rows: fsr_install.mm) ----
// The app ships none of them. Each file is pinned by address and SHA-256, the same pins as tools/fetch_fsr.sh and
// tools/fetch_ngx.sh (builder/crates/repotests/tests/text_checks2.rs keeps them equal).
enum { VENDOR_FSR, VENDOR_DLSS, N_VENDOR };
struct VendorFile {
    const char *url, *name, *sha256;
    unsigned long long size;
};
static const VendorFile k_fsr_windows[] = {
    {"https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX/" "signedbin/amd_fidelityfx_loader_vk.dll",
     "amd_fidelityfx_loader_vk.dll", "38a56a01fb3565c0757d9f5c1e4e69de4b65e5f2e5769b323b200dc1f142bab9", 39184ull},
    {"https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX/" "signedbin/amd_fidelityfx_upscaler_vk.dll",
     "amd_fidelityfx_upscaler_vk.dll", "4a7e895af6e0b615d40a84d59eb8c2b1054ad91cdd0c739567940270d51bdab7", 36135696ull},
    {"https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX/" "docs/license.md",
     "AMD-FidelityFX-LICENSE.md", "32357259b965d6a8001e9e508ba60eda6034027c5923a7d226ffbaff813c2bfb", 65770ull},
};
static const VendorFile k_dlss_windows[] = {
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "lib/Windows_x86_64/rel/nvngx_dlss.dll",
     "nvngx_dlss.dll", "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e", 58956912ull},
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "lib/Windows_x86_64/rel/nvngx_dlssg.dll",
     "nvngx_dlssg.dll", "8d59d49b36410dd6b62fef2503a5871d347415bd85d943fa0848563a95dd50c7", 7506544ull},
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "LICENSE.txt",
     "NVIDIA-DLSS-LICENSE.txt", "d4216e39ebef5f9b50a6712ebb37beeb5379862a67733a9999c651f21592aaf0", 26620ull},
};
static const VendorFile k_dlss_linux[] = {
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "lib/Linux_x86_64/rel/libnvidia-ngx-dlss.so.310.9.16",
     "libnvidia-ngx-dlss.so.310.9.16", "30982c937afed85c96b8d313323de9a650a2eec6de1bb0f714b21750f4ce98f6", 59481944ull},
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "lib/Linux_x86_64/rel/libnvidia-ngx-dlssg.so.310.9.16",
     "libnvidia-ngx-dlssg.so.310.9.16", "574839cae01c835de4d5845c36ca9cf75361f8160bd52397142c36a24e29e6f7", 7391232ull},
    {"https://raw.githubusercontent.com/NVIDIA/DLSS/9981c6350dc58c0ce21f024fd65e31e851c31689/" "LICENSE.txt",
     "NVIDIA-DLSS-LICENSE.txt", "d4216e39ebef5f9b50a6712ebb37beeb5379862a67733a9999c651f21592aaf0", 26620ull},
};

// The files of one engine on one platform, and how many (0: nothing to download there). FSR 3.1 / 4 on Linux is the
// native library above instead.
static inline const VendorFile *vendor_files(int engine, int platform, int *n) {
    const VendorFile *f = nullptr;
    *n = 0;
    if (engine == VENDOR_FSR && platform == UP_WIN_X64) f = k_fsr_windows, *n = sizeof k_fsr_windows / sizeof *f;
    if (engine == VENDOR_DLSS && platform == UP_WIN_X64) f = k_dlss_windows, *n = sizeof k_dlss_windows / sizeof *f;
    if (engine == VENDOR_DLSS && platform == UP_LINUX_X64) f = k_dlss_linux, *n = sizeof k_dlss_linux / sizeof *f;
    return f;
}

// Where they go, under the data folder: fsr.c looks in fsr/, dlss.c in the data folder itself.
static inline const char *vendor_dir(int engine) { return engine == VENDOR_FSR ? FSR_NATIVE_DIR : ""; }
