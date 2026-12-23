#ifndef SKYWARD_FSR_WHY_H
#define SKYWARD_FSR_WHY_H

#include <stdbool.h>

// Why the optional AMD FSR engine cannot run. Pure data: no Vulkan, no AMD types, testable on every OS
// (builder/crates/repotests/tests/ctests.rs). The Vulkan side fills the reason once at startup; the menu and the log read it.
typedef enum {
    FSR_OK = 0,
    FSR_SWITCH_OFF,     // LARECOMP_VK_FSR=0
    FSR_NO_DLL,         // loader / upscaler DLL not found beside the exe or in LARECOMP_VK_FSR_DIR
    FSR_NO_ENTRYPOINTS, // the DLL does not export the FidelityFX API
    FSR_NO_EXTENSION,   // the GPU/driver lacks shaderFloat16, which FSR 4's compute shaders need
    FSR_UNSUPPORTED_GPU,// AMD's loader lists no FSR 3.1 / 4 upscaler for this device
    FSR_NO_DEPTH,       // the scene depth is not a 32-bit float depth image
    FSR_WHY_COUNT
} FsrWhy;

const char *fsr_why_text(FsrWhy why);

// Version names AMD's ffxQueryDescGetVersions returns ("4.0.0", "3.1.4", ...): 4 = FSR 4 (RDNA 4),
// 3 = FSR 3.1, 0 = neither. FSR 3.0 is not accepted: the issue asks for 3.1.
int fsr_version_kind(const char *name);

// True when `candidate` is a newer version than `best` of the same or a newer kind. A null `best` loses.
bool fsr_version_better(const char *best, const char *candidate);

// Pure math: near/far/vertical FOV from a row-major view-projection and its view matrix, for the FSR dispatch.
// False when the view is singular or the projection is not the OpenGL-style perspective NVN uses.
bool fsr_camera_planes(const double vp[16], const float view[16], double *near_z, double *far_z, double *fov_y);

#endif
