#ifndef SKYWARD_DLSS_H
#define SKYWARD_DLSS_H

// Optional NVIDIA DLSS / DLAA engine on the shared temporal chain (SKY-28). NVIDIA's NGX SDK is only compiled in when
// a build points LARECOMP_NGX_SDK at it; the DLSS runtimes (nvngx_dlss.dll and Frame Generation's nvngx_dlssg.dll, Linux
// libnvidia-ngx-dlss*.so.*) are downloaded by the player and loaded from LARECOMP_VK_DLSS_DIR, the
// exe's folder or the data folder. Without any of those, nothing here runs.
#include <vulkan/vulkan.h>

#include "../temporal_chain.h"
#include "dlss_why.h"

// What the Vulkan renderer supplies for the frame the engine dispatches (pointers refreshed each chain frame).
typedef struct DlssFrame {
    VkCommandBuffer cb;
    VkImage color, depth, motion, output;
    VkImageView color_view, depth_view, motion_view, output_view;
    VkFormat color_format, depth_format, motion_format, output_format;
    uint32_t color_w, color_h, depth_w, depth_h, motion_w, motion_h, output_w, output_h;
    bool depth_reversed;
    bool force_reset;    // history reset (first frame, viewport change, singular camera)
    bool has_jitter;
    float jitter_x, jitter_y;  // render pixels, x right and y down
    float near_z, far_z, fov_y;
} DlssFrame;

// The Vulkan extensions NGX asks for, appended to names[count..cap) (the new count is returned; names already there are
// skipped, ones the loader / driver does not offer are left out). Called before vkCreateInstance / vkCreateDevice. Nothing
// is added, and NGX is not touched, unless this run starts NGX: DLSS / DLAA chosen (dlss_why.h dlss_ngx_wanted), NVIDIA's
// driver core present and, for the device, an NVIDIA GPU. The returned names stay valid for the process.
unsigned dlss_instance_extensions(const char **names, unsigned count, unsigned cap);
unsigned dlss_device_extensions(VkInstance instance, VkPhysicalDevice phys, const char **names, unsigned count,
                                unsigned cap);

void dlss_init(VkInstance instance, VkDevice dev, VkPhysicalDevice phys);
void dlss_shutdown(void);

DlssWhy dlss_why(void);
bool dlss_available(void);
DlssgWhy dlssg_why(void);  // DLSS Frame Generation's own reason (DLSSG_NOT_CHECKED until device init probes)
bool dlssg_available(void);
const TemporalEngine *dlss_engine(void);
const TemporalEngine *dlaa_engine(void);
void dlss_set_frame(const DlssFrame *frame);

#endif
