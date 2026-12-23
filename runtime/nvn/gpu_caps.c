#include "gpu_caps.h"

// The table. Bilinear is the fallback on every backend; FSR 1 and MetalFX are built into their renderer, so their
// answer is known here. The vendors' temporal engines need a probe (the DLL / SDK and the GPU), so they start at
// GPU_WHY_NOT_CHECKED until device init calls gpu_caps_set_available(). The planned engines are in no build yet, so
// they stay unavailable with that reason.
//
// Vulkan-only rows read GPU_WHY_OTHER_OS on macOS so the menu can explain a value saved on Windows; the id itself is
// clamped to MetalFX there by gpu_caps_gate() below.
#ifdef __APPLE__
#define VK_FSR1_AVAILABLE false
#define VK_FSR1_WHY GPU_WHY_OTHER_OS
#define VK_PROBE_WHY GPU_WHY_OTHER_OS
#define METALFX_AVAILABLE true
#define METALFX_WHY GPU_WHY_OK
#define METALFX_TEMPORAL_WHY GPU_WHY_NOT_CHECKED
#else
#define VK_FSR1_AVAILABLE true
#define VK_FSR1_WHY GPU_WHY_OK
#define VK_PROBE_WHY GPU_WHY_NOT_CHECKED
#define METALFX_AVAILABLE false
#define METALFX_WHY GPU_WHY_OTHER_OS
#define METALFX_TEMPORAL_WHY GPU_WHY_OTHER_OS
#endif

// The keys mirror the names settings.c saves (builder/crates/repotests/tests/source_rules.rs freezes them), so the kept-value log names the
// same value the ini holds.
static GpuCapsRow g_rows[] = {
    { GPU_ENGINE_BILINEAR, "bilinear", "Bilinear", GPU_PATH_NONE, false, false, true, GPU_WHY_OK },
    { GPU_ENGINE_METALFX, "metalfx", "MetalFX", GPU_PATH_NONE, false, false, METALFX_AVAILABLE, METALFX_WHY },
    { GPU_ENGINE_FSR1, "fsr1", "AMD FSR 1", GPU_PATH_FSR1, false, true, VK_FSR1_AVAILABLE, VK_FSR1_WHY },
    { GPU_ENGINE_FSR, "fsr", "AMD FSR 3.1 / 4", GPU_PATH_AMD_TEMPORAL, false, true, false, VK_PROBE_WHY },
    { GPU_ENGINE_DLSS, "dlss", "NVIDIA DLSS", GPU_PATH_NVIDIA_TEMPORAL, false, true, false, VK_PROBE_WHY },
    { GPU_ENGINE_DLAA, "dlaa", "NVIDIA DLAA", GPU_PATH_NVIDIA_TEMPORAL, true, true, false, VK_PROBE_WHY },
    { GPU_ENGINE_FSR_AA, "fsr_aa", "AMD FSR Native AA", GPU_PATH_AMD_TEMPORAL, true, true, false, VK_PROBE_WHY },
    { GPU_ENGINE_METALFX_TEMPORAL, "metalfx_temporal", "MetalFX Temporal", GPU_PATH_METAL_TEMPORAL, false, false, false, METALFX_TEMPORAL_WHY },
    { GPU_ENGINE_METALFX_AA, "metalfx_aa", "MetalFX Native AA", GPU_PATH_METAL_TEMPORAL, true, false, false, METALFX_TEMPORAL_WHY },
    { GPU_ENGINE_FSR_FI, "fsr_fi", "AMD FSR Frame Interpolation", GPU_PATH_NONE, false, true, false, GPU_WHY_NOT_IMPLEMENTED },
    { GPU_ENGINE_DLSS_G, "dlss_g", "NVIDIA DLSS Frame Generation", GPU_PATH_NONE, false, true, false, GPU_WHY_NOT_IMPLEMENTED },
    { GPU_ENGINE_ANTI_LAG2, "anti_lag2", "AMD Radeon Anti-Lag 2", GPU_PATH_NONE, false, true, false, GPU_WHY_NOT_IMPLEMENTED },
    { GPU_ENGINE_REFLEX, "reflex", "NVIDIA Reflex", GPU_PATH_NONE, false, true, false, GPU_WHY_NOT_IMPLEMENTED },
};

#undef VK_FSR1_AVAILABLE
#undef VK_FSR1_WHY
#undef VK_PROBE_WHY
#undef METALFX_AVAILABLE
#undef METALFX_WHY
#undef METALFX_TEMPORAL_WHY

int gpu_caps_count(void) { return (int)(sizeof g_rows / sizeof g_rows[0]); }

const GpuCapsRow *gpu_caps_at(int i) { return i >= 0 && i < gpu_caps_count() ? &g_rows[i] : NULL; }

const GpuCapsRow *gpu_caps_row(GpuEngine id) {
    for (int i = 0; i < gpu_caps_count(); i++)
        if (g_rows[i].id == id) return &g_rows[i];
    return NULL;
}

bool gpu_caps_available(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r && r->available;
}

GpuWhy gpu_caps_why(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r ? r->why : GPU_WHY_COUNT;
}

bool gpu_caps_set_available(GpuEngine id, bool available, GpuWhy why) {
    for (int i = 0; i < gpu_caps_count(); i++) {
        if (g_rows[i].id != id) continue;
        g_rows[i].available = available;
        // Unavailable with no reason would leave the menu with a blank "Unavailable:"; the probe's not-yet state is the
        // honest one when a caller passes GPU_WHY_OK for a failure.
        g_rows[i].why = available ? GPU_WHY_OK : (why == GPU_WHY_OK ? GPU_WHY_NOT_CHECKED : why);
        return true;
    }
    return false;
}

int gpu_caps_best_temporal(void) {
    return gpu_caps_available(GPU_ENGINE_DLSS) ? UPSCALE_DLSS
         : gpu_caps_available(GPU_ENGINE_FSR) ? UPSCALE_FSR
         : gpu_caps_available(GPU_ENGINE_METALFX_TEMPORAL) ? UPSCALE_METALFX_TEMPORAL : -1;
}

const char *gpu_caps_name(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r ? r->name : "";
}

const char *gpu_caps_key(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r ? r->key : "";
}

const char *gpu_caps_reason_text(GpuWhy why) {
    switch (why) {
    case GPU_WHY_OK:              return "available";
#ifdef __APPLE__
    case GPU_WHY_SWITCH_OFF:      return "turned off by the LARECOMP_MTL_TEMPORAL switch";
#else
    case GPU_WHY_SWITCH_OFF:      return "turned off by the LARECOMP_VK_* switch";
#endif
    case GPU_WHY_NO_RUNTIME:      return "the engine's runtime files were not found beside the game";
    case GPU_WHY_NOT_BUILT:       return "this build does not include the engine";
    case GPU_WHY_NEEDS_GPU:       return "the GPU does not support the engine";
    case GPU_WHY_NO_EXTENSION:    return "the GPU or driver lacks a Vulkan feature the engine needs";
    case GPU_WHY_OTHER_OS:        return "not available on this OS";
    case GPU_WHY_NOT_IMPLEMENTED: return "planned: not in this build yet";
    case GPU_WHY_NOT_CHECKED:     return "not checked yet (device init sets this)";
    case GPU_WHY_BAD_RUNTIME:     return "the engine's runtime files do not match this build";
    case GPU_WHY_NO_DRIVER_CORE:  return "NVIDIA's driver files (_nvngx) were not found: reinstall the NVIDIA driver";
    case GPU_WHY_NEEDS_DRIVER:    return "NVIDIA's driver is too old for the engine: update the NVIDIA driver";
    case GPU_WHY_NEEDS_RTX:       return "DLSS needs an NVIDIA RTX GPU";
    case GPU_WHY_STARTS_AT_LAUNCH: return "it starts with the game: choose it, then restart";
    case GPU_WHY_VENDOR_CRASHED:  return "NVIDIA's code crashed the game on an earlier start: it is tried again after a driver update";
    default:                      return "unknown";
    }
}

// DLSS's reasons as the table's. NO_RUNTIME (our DLL missing beside the exe) and NO_DRIVER_CORE (NVIDIA's driver files
// missing, which the player cannot copy next to the game) must keep different texts: issue #34's reporters read "not
// found beside the game" for the second. (the split follows Longshot's vk_dlss.cpp, one reason and one text each)
GpuWhy gpu_why_of_dlss(DlssWhy why) {
    switch (why) {
    case DLSS_OK: return GPU_WHY_OK;
    case DLSS_SWITCH_OFF: return GPU_WHY_SWITCH_OFF;
    case DLSS_NO_SDK: return GPU_WHY_NOT_BUILT;
    case DLSS_NO_RUNTIME: return GPU_WHY_NO_RUNTIME;
    case DLSS_NEEDS_RTX: return GPU_WHY_NEEDS_RTX;
    case DLSS_NEEDS_DRIVER: return GPU_WHY_NEEDS_DRIVER;
    case DLSS_NO_DRIVER_CORE: return GPU_WHY_NO_DRIVER_CORE;
    case DLSS_NOT_STARTED: return GPU_WHY_STARTS_AT_LAUNCH;
    case DLSS_CRASHED: return GPU_WHY_VENDOR_CRASHED;
    default: return GPU_WHY_NOT_CHECKED;
    }
}

GpuEngine gpu_caps_gate(GpuEngine id) {
#ifdef __APPLE__
    const GpuCapsRow *r = gpu_caps_row(id);
    if (r && r->vulkan_only) return GPU_ENGINE_METALFX;
#endif
    return id;
}

GpuPath gpu_caps_path(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r ? r->path : GPU_PATH_NONE;
}

bool gpu_caps_native_aa(GpuEngine id) {
    const GpuCapsRow *r = gpu_caps_row(id);
    return r && r->native_aa;
}

// The selector reads the one stored value and gates it for this OS. Availability is not applied here: the menu keeps
// showing the stored value (with the row's reason) while the renderer must not run it, which is what
// gpu_caps_selected_path() answers.
GpuEngine gpu_caps_selected(void) { return gpu_caps_gate((GpuEngine)g_settings.upscaler); }

bool gpu_caps_selected_is(GpuEngine id) { return gpu_caps_selected() == id; }

GpuPath gpu_caps_selected_path(void) {
    GpuEngine id = gpu_caps_selected();
    return gpu_caps_available(id) ? gpu_caps_path(id) : GPU_PATH_NONE;
}

bool gpu_caps_selected_native_aa(void) {
    GpuEngine id = gpu_caps_selected();
    return gpu_caps_available(id) && gpu_caps_native_aa(id);
}

bool gpu_caps_selected_temporal(void) {
    GpuPath path = gpu_caps_selected_path();
    return path == GPU_PATH_AMD_TEMPORAL || path == GPU_PATH_NVIDIA_TEMPORAL || path == GPU_PATH_METAL_TEMPORAL;
}

GpuEngine gpu_caps_sharp_base(void) { return (GpuEngine)UPSCALE_SHARP; }
