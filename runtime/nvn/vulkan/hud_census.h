// HUD/scene boundary census (LARECOMP_HUD_CENSUS=1; Experiment B of the graphics vendor parity plan).
// Pure C, no Vulkan and no game files: the renderer feeds the pipeline keys of the draws between the last world draw
// (motion_capture) and the present; builder/crates/repotests/tests/ctests.rs compiles the classifier against tools/test_hud_census.c.
#pragma once
#include <stdbool.h>
#include <stdint.h>

// The classification window: the tail has to recur at the end of this many presented frames.
#define HUD_CENSUS_FRAMES 60
// The most draws one frame keeps (a longer frame keeps its last keys: the tail is what matters).
#define HUD_CENSUS_MAX_DRAWS 256

typedef struct {
    int frames;                                             // frames stored (at most HUD_CENSUS_FRAMES)
    int ndraws[HUD_CENSUS_FRAMES];                          // draws after the last world draw, that frame (true count)
    uint64_t keys[HUD_CENSUS_FRAMES][HUD_CENSUS_MAX_DRAWS]; // right-aligned: the frame's last min(nkeys, MAX) keys
} HudCensusHistory;

typedef struct {
    bool decided;    // true once HUD_CENSUS_FRAMES frames are in the history
    bool separable;  // a stable pipeline-key tail ends every recorded frame
    int tail_len;    // the stable tail's draws (separable only)
    uint64_t family; // the tail's last draw's pipeline key (separable only)
    int frames;      // frames recorded
    const char *why; // NOT-SEPARABLE: why; SEPARABLE: what was found
} HudCensusVerdict;

void hud_census_history_reset(HudCensusHistory *h);
// Stores one presented frame: `nkeys` pipeline keys in draw order (the frame's last min(nkeys, HUD_CENSUS_MAX_DRAWS)
// are kept, right-aligned) and the frame's true draw count `ndraws` (which may exceed the keys handed over: the
// boundary is measured on it); false when the window is full.
bool hud_census_history_add(HudCensusHistory *h, const uint64_t *keys, int nkeys, int ndraws);
// The longest common suffix of pipeline keys over the 60 frames: the candidate HUD tail.
HudCensusVerdict hud_census_classify(const HudCensusHistory *h);
// One stable family key for a pipeline (the guest vertex / fragment shader addresses, which the renderer already has).
uint64_t hud_census_pipeline_key(uint64_t vs, uint64_t fs);
