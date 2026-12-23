// User-supplied texture packs in <data root>/textures/ (no pack files ship with the app).
// Filenames follow Kenji-NX (MIT): <prefix>_<xxh3-128 high><low>_<w>x<h>x<d>.dds
// where d = depth * layers and the hash is of the fully linearized guest texture bytes.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint8_t *rgba;      // decoded PNG, w * h * 4
    uint32_t w, h;
    char stem[256];     // Kenji-NX basename without extension (for per-mip <stem>_<lv>x<layer>.png)
} TexPackPng;

typedef struct {
    uint8_t *data;      // all mips, tightly packed
    size_t size;
    uint32_t w, h, d;   // top-level dimensions
    uint32_t levels;
    uint8_t bpb;        // bytes per 4x4 block: 8 (BC1) or 16 (BC3/BC5/BC7)
    uint8_t bc;         // 1, 3, 5 or 7
} TexPackDds;

// The size a pack image is uploaded at: level 0's dimensions and the mip chain it keeps.
typedef struct { uint32_t w, h, levels; } TexPackPlan;

// Scan once, recursively under <data root>/textures (a few levels deep). Missing folder is logged once
// and is not an error.
void texpack_packs_init(void);
// Scan the pack folder again at the next lookup (any thread); the generation counts the requests (textures.c re-checks
// every texture when it changes)
void texpack_packs_rescan(void);
unsigned texpack_packs_generation(void);
// True when at least one .dds or .png pack file is available (cheap early-out for the upload hook).
bool texpack_packs_enabled(void);

// Build the Kenji-NX filename for a guest texture. hash[0] = high 64 bits, hash[1] = low.
void texpack_packs_name(char *out, size_t n, uint32_t nvn_target,
                        const uint64_t hash[2], uint32_t w, uint32_t h, uint32_t d);

// Returns the full path of a pack file with this exact name, or NULL. Valid until next init.
const char *texpack_packs_find(const char *name);
// After an exact-name miss: any pack file whose <prefix>_<hash128> key matches this name's (an upscaled
// pack is named with the pack's dimensions, not the guest's, issue #21). want_dds picks the file type.
const char *texpack_packs_find_hash(const char *name, bool want_dds);
// Bounded success log (issue #21): the first 20 replacements name the guest texture and the pack file,
// then a final count at exit. Backends call this instead of logging replacements themselves.
void texpack_packs_log_hit(const char *name, const char *path);

// Plan the upload size of a pack image (pure math, no Vulkan, no I/O). An upscaled pack uploads at its own level-0
// size and keeps its own mip chain (min(pack_levels, what the size allows)); `cap` (0 = full) clamps the larger
// dimension and the mips are recomputed for the capped size; a pack smaller than the guest uploads at the guest's
// size, never downscaling the game. An upscaled pack's dimensions must be an exact power-of-two multiple of the
// guest's (a DDS is copied block for block: 384 over 128 is refused). False when the pair is unusable.
bool texpack_packs_plan_dimensions(uint32_t guest_w, uint32_t guest_h, uint32_t guest_levels,
                                   uint32_t pack_w, uint32_t pack_h, uint32_t pack_levels,
                                   uint32_t cap, TexPackPlan *out);
// PNG level-0 dimensions from the IHDR only (no decode). False when the file is not a PNG.
bool texpack_packs_png_dims(const char *path, uint32_t *w, uint32_t *h);

// Parse a DDS with BC1/BC3/BC5/BC7 blocks. False on any malformed or unsupported file.
bool texpack_packs_png_load(const char *path, TexPackPng *out);
void texpack_packs_png_free(TexPackPng *p);
// Sample a PNG at a smaller mip size (nearest neighbour); returns a pointer valid while p lives.
const uint8_t *texpack_packs_png_sample(const TexPackPng *p, uint32_t w, uint32_t h);

bool texpack_packs_dds_load(const char *path, TexPackDds *out);
void texpack_packs_dds_free(TexPackDds *p);

// Slice one mip out of a parsed DDS. False if the level is missing.
bool texpack_packs_dds_level(const TexPackDds *p, uint32_t lv,
                             const uint8_t **data, size_t *bytes, uint32_t *w, uint32_t *h);

#ifdef __cplusplus
}
#endif