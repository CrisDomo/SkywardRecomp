// C entry points for the present path (device.c, exec.c are C). The ReShade runtime itself is rt::reshade (fx_runtime.h).
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <vulkan/vulkan.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct TexBackend TexBackend;

#ifdef __ANDROID__
// Android omits the ReShade FX compiler until NDK libc++ has floating-point from_chars.
static inline bool las_reshade_idle(void) { return true; }
static inline bool las_reshade_enabled(void) { return false; }
static inline void las_reshade_tick(void) {}
static inline bool las_reshade_select(const char *preset_file) { (void)preset_file; return false; }
static inline void las_reshade_select_off(void) {}
static inline bool las_reshade_restore(void) { return false; }
static inline void las_reshade_user_selection(char *out, size_t n) { if (out && n) out[0] = 0; }
static inline void las_reshade_status(char *out, size_t n) {
    static const char text[] = "Unavailable in Android build";
    if (out && n) { size_t i = 0; while (i + 1 < n && text[i]) { out[i] = text[i]; i++; } out[i] = 0; }
}
static inline bool las_reshade_ready(TexBackend *picture) { (void)picture; return false; }
static inline bool las_reshade_record(VkCommandBuffer cb, TexBackend *picture) { (void)cb; (void)picture; return false; }
static inline void las_reshade_set_depth_provider(VkImageView (*provider)(uint32_t, uint32_t)) { (void)provider; }
static inline void las_reshade_set_depth_orientation(int reversed) { (void)reversed; }
#else
bool las_reshade_idle(void);  // nothing to do this frame: not enabled and nothing to retire (two atomic loads)
bool las_reshade_enabled(void);
void las_reshade_tick(void);
bool las_reshade_select(const char *preset_file);  // "name.ini" in presets/: remembers it and turns the effect on
void las_reshade_select_off(void);
bool las_reshade_restore(void);  // the saved ON/OFF choice, read once; true when it turned the effect on
void las_reshade_user_selection(char *out, size_t n);  // the remembered preset file ("" = none)
void las_reshade_status(char *out, size_t n);  // the launcher's line ("" = off)
bool las_reshade_ready(TexBackend *picture);  // would record grade it now (starts the preparation)
bool las_reshade_record(VkCommandBuffer cb, TexBackend *picture);  // grades `picture` in place; false: left as it was
void las_reshade_set_depth_provider(VkImageView (*provider)(uint32_t width, uint32_t height));
void las_reshade_set_depth_orientation(int reversed);  // 1 reversed, 0 standard, -1 unknown (exec.c latches it)
#endif

#ifdef __cplusplus
}
#endif
