// The DLSS / FSR files a player already has are used again after an update, never asked for a second time. 0.9.0 shipped
// them inside the program; since 0.9.1 the program comes without them (NVIDIA's and AMD's own files, 100 MB). At every
// start, and before an in-app update replaces the program, they are looked for in this order and copied into the data
// folder (<data>/ for DLSS, <data>/fsr/ for FSR: where dlss.c and fsr.c look):
//   1. beside this program: an update over the old folder, or the player's own download, whatever its version;
//   2. in another SkywardRecomp folder next to this one or in Downloads: a new version unzipped to its own folder;
//   3. Linux with an NVIDIA card: inside the 0.9.0 AppImage, when it is still there.
// What 2 and 3 find is taken only when it is byte for byte the file NVIDIA or AMD published (SHA-256): it is code this
// program loads, from a folder that is not its own. A file already in the data folder is never replaced.
#pragma once
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif
void upscaler_cache_adopt(void);
#ifdef __cplusplus
}

#include <cstdint>
#include <string>
#include <vector>

struct UpscalerFile {
    std::string name;
    std::string dir;     // its folder in the data folder ("" or "fsr")
    std::string family;  // any file whose name starts so does the same job: a newer one the player put there
    uint64_t size;
    std::string sha256;
};
// The files 0.9.0 shipped for this platform (none where it has no DLSS / FSR).
std::vector<UpscalerFile> upscaler_shipped_files();
// The steps, for tools/test_upscaler_cache.cpp. Each returns how many files it copied.
int upscaler_adopt_own(const std::vector<UpscalerFile> &files, const std::string &exe_dir, const std::string &data);
int upscaler_adopt_near(const std::vector<UpscalerFile> &files, const std::string &exe_dir, const std::string &data,
                        const std::vector<std::string> &places);
int upscaler_adopt_appimage(const std::vector<UpscalerFile> &files, const std::string &data,
                            const std::vector<std::string> &places);
#endif
