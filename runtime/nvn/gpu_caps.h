#ifndef SKYWARD_GPU_CAPS_H
#define SKYWARD_GPU_CAPS_H

#include <stdbool.h>
#include "../settings.h"  // UPSCALE_* (the row ids) and g_settings (the selector's stored value)
#include "vulkan/dlss_why.h"  // DlssWhy (pure data: no Vulkan types)

// The graphics engines the renderer can offer, one row each: identity, menu name, whether this device can run it and,
// when it can't, why. Pure data and lookups: no Vulkan, no Metal, no OS types, so every OS builds and tests it
// (builder/crates/repotests/tests/source_rules.rs). The renderer, the menu and the log read the table instead of re-deriving "is this FSR? is
// this DLSS?" at each site.
//
// The first seven ids are the stored UPSCALE_* values, so a saved Settings.upscaler is a GpuEngine and the table
// answers for every value in the ini. The rest are the engines later waves add (frame interpolation / generation,
// latency); XeSS is deferred and deliberately has no row.
typedef enum {
    GPU_ENGINE_BILINEAR = UPSCALE_BILINEAR,
    GPU_ENGINE_METALFX = UPSCALE_METALFX,  // macOS only
    GPU_ENGINE_FSR1 = UPSCALE_FSR1,
    GPU_ENGINE_FSR = UPSCALE_FSR,
    GPU_ENGINE_DLSS = UPSCALE_DLSS,
    GPU_ENGINE_DLAA = UPSCALE_DLAA,
    GPU_ENGINE_FSR_AA = UPSCALE_FSR_AA,
    GPU_ENGINE_METALFX_TEMPORAL = UPSCALE_METALFX_TEMPORAL,  // macOS only
    GPU_ENGINE_METALFX_AA = UPSCALE_METALFX_AA,              // macOS only: 1:1 Native AA
    GPU_ENGINE_FSR_FI = 9,     // planned: FSR 3.1 frame interpolation (Longshot's port)
    GPU_ENGINE_DLSS_G = 10,    // planned: DLSS frame generation / MFG
    GPU_ENGINE_ANTI_LAG2 = 11, // planned: AMD Radeon Anti-Lag 2
    GPU_ENGINE_REFLEX = 12,    // planned: NVIDIA Reflex
    GPU_ENGINE_COUNT = 13
} GpuEngine;

// Why an engine cannot run, mirroring fsr_why / dlss_why: one enum, one switch of short player-facing texts. GPU_WHY_OK
// is only for an available engine; every other reason has a non-empty text (the menu appends it after "Unavailable:").
typedef enum {
    GPU_WHY_OK = 0,
    GPU_WHY_SWITCH_OFF,       // LARECOMP_VK_*=0
    GPU_WHY_NO_RUNTIME,       // the engine's DLL / runtime files are not beside the exe
    GPU_WHY_NOT_BUILT,        // this build leaves the engine out (its SDK was not available at build time)
    GPU_WHY_NEEDS_GPU,        // the GPU or its driver cannot run the engine
    GPU_WHY_NO_EXTENSION,     // the GPU / driver lacks a Vulkan feature the engine's shaders need
    GPU_WHY_OTHER_OS,         // the engine exists only on another OS (Vulkan-only rows on macOS, MetalFX elsewhere)
    GPU_WHY_NOT_IMPLEMENTED,  // the row is planned; its adapter is not in this build yet
    GPU_WHY_NOT_CHECKED,      // device init has not probed the engine yet
    GPU_WHY_BAD_RUNTIME,      // the runtime is there but does not expose the engine's API
    GPU_WHY_NO_DRIVER_CORE,   // NVIDIA's own driver files (_nvngx) are missing: not the engine's runtime beside the exe
    GPU_WHY_NEEDS_DRIVER,     // the vendor's own check says the installed driver is older than the engine needs
    GPU_WHY_NEEDS_RTX,        // the engine needs NVIDIA RTX hardware (DLSS's own verdict, not a generic GPU miss)
    GPU_WHY_STARTS_AT_LAUNCH, // the engine starts with the game and is not running: its row stays usable, it applies at the next start
    GPU_WHY_VENDOR_CRASHED,   // the vendor's code never returned on an earlier start: the engine stays off until the driver changes
    GPU_WHY_COUNT
} GpuWhy;

// Which renderer path an engine runs on. Vendor names differ; the code path does not, so the renderer branches on this
// instead of re-deriving "is this FSR? is this DLSS?" from the stored value.
typedef enum {
    GPU_PATH_NONE = 0,        // the backend's own upscale (bilinear, MetalFX) or no adapter in this build
    GPU_PATH_FSR1,            // exec.c's spatial FSR 1 passes
    GPU_PATH_AMD_TEMPORAL,    // fsr.c's engine: FSR 3.1 / 4 and FSR Native AA
    GPU_PATH_NVIDIA_TEMPORAL, // dlss.c's NGX engine: DLSS and DLAA
    GPU_PATH_METAL_TEMPORAL,  // metal.m's MTLFXTemporalScaler
} GpuPath;

typedef struct {
    GpuEngine id;
    const char *key;   // the ini value name ("fsr", "dlss", ...), the same names settings.c saves
    const char *name;  // the menu / log name ("AMD FSR 1", "NVIDIA DLSS", ...)
    GpuPath path;      // the renderer that runs it; GPU_PATH_NONE: the backend's own upscale
    bool native_aa;    // renders at the display's size (DLAA, FSR Native AA)
    bool vulkan_only;  // no backend outside Vulkan: gpu_caps_gate() clamps it to the macOS fallback
    bool available;    // built-ins start with their compile-time answer; device init sets the probed ones
    GpuWhy why;        // GPU_WHY_OK while available, else why not
} GpuCapsRow;

int gpu_caps_count(void);
const GpuCapsRow *gpu_caps_at(int i);          // NULL past the end (the test walks the table by index)
const GpuCapsRow *gpu_caps_row(GpuEngine id);  // NULL when no row has that id

bool gpu_caps_available(GpuEngine id);  // false for an engine without a row
GpuWhy gpu_caps_why(GpuEngine id);      // GPU_WHY_COUNT for an engine without a row
// Device init reports what it found (the vendor DLL / SDK probe, the GPU check). False when the id has no row. An
// available engine is normalized to GPU_WHY_OK, so its reason never contradicts its bit.
bool gpu_caps_set_available(GpuEngine id, bool available, GpuWhy why);

// The best temporal upscaler this device runs: UPSCALE_DLSS, else UPSCALE_FSR, else -1 (the recommended High preset)
int gpu_caps_best_temporal(void);

const char *gpu_caps_name(GpuEngine id);       // the row's display name, or "" without a row
const char *gpu_caps_key(GpuEngine id);        // the row's ini value name, or "" without a row
const char *gpu_caps_reason_text(GpuWhy why);  // never NULL or empty
GpuWhy gpu_why_of_dlss(DlssWhy why);           // DLSS's own reason as the table's (pure: builder/crates/repotests/tests/source_rules.rs)

// The value to use on this OS: on macOS a Vulkan-only id (FSR 1 / 3.1, DLSS, DLAA, the planned engines) becomes
// GPU_ENGINE_METALFX, the OS's own non-bilinear upscaler; every other OS keeps the id. A value saved on another OS
// therefore never asks a backend for an engine it does not have.
GpuEngine gpu_caps_gate(GpuEngine id);

GpuPath gpu_caps_path(GpuEngine id);      // GPU_PATH_NONE without a row
bool gpu_caps_native_aa(GpuEngine id);    // false without a row

// The one selector: the upscaler the ini stored, gated for this OS. The renderer and the menu ask these instead of
// comparing the stored value, so a new engine is one row and no site can half-know it.
GpuEngine gpu_caps_selected(void);
bool gpu_caps_selected_is(GpuEngine id);  // the menu's toggle state (the stored value, even while unavailable)
// The path the selected engine runs on, or GPU_PATH_NONE when this device cannot run it: what the renderer may run.
// The stored value is never changed.
GpuPath gpu_caps_selected_path(void);
// The selected engine renders at the display's size and can run: the resolution lock and the menu's Native AA state.
bool gpu_caps_selected_native_aa(void);
// A temporal upscaler is selected and can run: it owns the image and the base upscaler row.
bool gpu_caps_selected_temporal(void);
// The OS's non-bilinear base upscaler, what turning a temporal engine off selects (MetalFX on macOS, FSR 1 elsewhere).
GpuEngine gpu_caps_sharp_base(void);

#endif
