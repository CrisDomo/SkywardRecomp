#ifndef SKYWARD_DLSS_WHY_H
#define SKYWARD_DLSS_WHY_H

#include <stdbool.h>

// Why the optional NVIDIA DLSS engine cannot run. Pure data: no Vulkan, no NVIDIA types (tools/test_dlss.py).
typedef enum {
    DLSS_OK = 0,
    DLSS_SWITCH_OFF,   // LARECOMP_VK_DLSS=0
    DLSS_NO_SDK,       // built without NVIDIA's NGX SDK (LARECOMP_NGX_SDK)
    DLSS_NO_RUNTIME,   // DLSS runtime (nvngx_dlss.dll / libnvidia-ngx-dlss.so.*) not beside the exe, in the data folder, or in LARECOMP_VK_DLSS_DIR
    DLSS_NEEDS_RTX,    // NGX started but DLSS is not available (not an RTX GPU)
    DLSS_NEEDS_DRIVER, // NVIDIA's driver is too old for DLSS (NGX's own verdict)
    DLSS_NO_DRIVER_CORE, // NVIDIA's driver core (_nvngx.dll / libnvidia-ngx.so.1) is missing: not a version verdict
    DLSS_NOT_STARTED,  // the GPU and the driver core are there, but NGX is not started: DLSS is not the chosen upscaler (see below)
    DLSS_CRASHED,      // an NGX call never returned on an earlier start (dlss_guard.h): NGX stays off until the driver changes
    DLSS_WHY_COUNT
} DlssWhy;

const char *dlss_why_text(DlssWhy why);

// The reason once NGX is running: its NeedsUpdatedDriver and Available answers, and how many folders hold the runtime.
// DLSS_OK means NGX says yes (the caller still has to allocate its parameters). Pure: builder/crates/repotests/tests/source_rules.rs.
DlssWhy dlss_why_of_caps(bool needs_driver, bool available, int folders_with_runtime);

// The runtime file name NGX loads on this OS.
const char *dlss_runtime_name(void);

// Whether this run starts NGX (its Vulkan extension queries and its init). NGX is NVIDIA's code and its init is where one
// player's log ended in a crash (an RTX 50 on a new driver) with FSR chosen: the engine they did not use took the game
// down. So it starts only when it can be used: DLSS / DLAA is the chosen upscaler, "auto" (which may resolve to DLSS on
// an RTX card), the first-run recommended preset still to apply, or LARECOMP_VK_DLSS=1. Anything else: DLSS_NOT_STARTED,
// and choosing DLSS in the menu takes effect at the next start. Pure: tools/test_dlss.py.
bool dlss_ngx_wanted(bool dlss_or_dlaa_chosen, bool upscaler_auto, bool recommended_pending, bool forced_on);

// Why the optional NVIDIA DLSS Frame Generation engine (DLSS-G / MFG) cannot run: the same shape as DlssWhy, kept apart
// because the two runtimes and the GPU requirements differ (DLSS-G needs an RTX 40+ and hardware GPU scheduling on
// Windows). DLSSG_NOT_CHECKED is the initial state: only device init's probe, with the runtime present and NVIDIA's own
// answer, may turn it into DLSSG_OK.
typedef enum {
    DLSSG_OK = 0,
    DLSSG_NOT_CHECKED,  // device init has not probed it yet
    DLSSG_SWITCH_OFF,   // LARECOMP_VK_DLSS=0
    DLSSG_NO_SDK,       // built without NVIDIA's NGX SDK (LARECOMP_NGX_SDK)
    DLSSG_NO_RUNTIME,   // nvngx_dlssg.dll / libnvidia-ngx-dlssg.so.* not beside the exe, in the data folder, or in LARECOMP_VK_DLSS_DIR
    DLSSG_NEEDS_RTX40,  // not an RTX 40/50, or NVIDIA reports no frame generation (HWS off on Windows)
    DLSSG_NEEDS_DRIVER, // NVIDIA's driver is too old for DLSS Frame Generation
    DLSSG_WHY_COUNT
} DlssgWhy;

const char *dlssg_why_text(DlssgWhy why);

// The Frame Generation runtime file name NGX loads on this OS.
const char *dlssg_runtime_name(void);

#endif
