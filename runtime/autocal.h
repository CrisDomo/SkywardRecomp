// First-run calibration of the video defaults from this machine's own frame times: instead of guessing from the GPU's
// VRAM size (settings_apply_recommended), measure the internal resolution candidates on the scene that is up, and keep
// the heaviest one whose p95 frame time still holds the display's rate. The Keys are saved with what was measured
// (autocal_version / autocal_plan / autocal_fps), so a later session can see why it chose that.
//
// Never touches ReShade: a preset is the player's own choice and costs about half the frame rate on its own (measured).
// Runs in game only (renderer_present_count: the launcher presents too, and its ImGui-only scene measures nothing).
// Settings › Video "Recalibrate video settings" (autocal_request) measures again; a version bump does it once.
#pragma once
#include <stdbool.h>
#include <stdint.h>

#define AUTOCAL_VERSION 1

// Once per presented frame, from the present path (nvn/vulkan/device.c), with the monotonic time in ns.
void autocal_frame(uint64_t now_ns);
// Measure again on the coming frames (the Settings › Video row).
void autocal_request(void);
bool autocal_pending(void);
// The plan the last calibration chose, for the log / tests: "75%", "match", "2x".
const char *autocal_plan_name(void);
