// Screen filter (Cosmetics tab "Screen filter"), live: applied in the present pass, after the upscaler, to the whole
// game image - the game's own HUD included (the original's look), our overlay menus not. The image is gamma-encoded
// there. Shared by the Metal (metal.m present_src) and Vulkan (vulkan/shaders.c present.frag) present shaders: `c` is
// the colour (float3 / vec3), pf.x the mode.
//   1 Grayscale: luminance only, no tint, contrast raised a little (a gentle S-curve)
//   2 Vivid: luminance gamma 1.15 (mid-tones a little deeper, not brighter), vibrance (chroma x1.4 on dull colours
//     falling to x1.0 on saturated ones, so they don't clip), then levels stretched a little (black 0.02 -> 0, white
//     0.98 -> 1). No sharpen of its own (best with the Sharpen option on)
#pragma once
#include "../settings.h"

enum { SCREEN_FILTER_OFF, SCREEN_FILTER_GRAY, SCREEN_FILTER_VIVID };

// pf for the present shader (x: the mode)
static inline void screen_filter_params(float pf[4]) {
    pf[0] = (float)g_settings.screen_filter;
    pf[1] = pf[2] = pf[3] = 0;
}

#define SCREEN_FILTER_SRC(V3)                                                                                          \
    "  if (pf.x > 0.5) {\n"                                                                                            \
    "    float l = dot(c, " V3 "(0.299, 0.587, 0.114));\n"                                                             \
    "    if (pf.x > 1.5) {\n"                                                                                          \
    "      float s = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));\n"                                             \
    "      float y = pow(max(l, 0.0), 1.15);\n"                                                                        \
    "      c = mix(" V3 "(y), c + (y - l), 1.0 + 0.4 * (1.0 - s));\n"                                                  \
    "      c = clamp((c - 0.02) / 0.96, 0.0, 1.0);\n"                                                                  \
    "    } else {\n"                                                                                                   \
    "      l = clamp((l - 0.5) * 1.2 + 0.5, 0.0, 1.0);\n"                                                              \
    "      c = " V3 "(l * l * (3.0 - 2.0 * l) * 0.35 + l * 0.65);\n"                                                   \
    "    }\n"                                                                                                          \
    "  }\n"
