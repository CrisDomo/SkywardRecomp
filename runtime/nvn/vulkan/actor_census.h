// Dynamic-object draw census (LARECOMP_ACTOR_CENSUS=1; Experiment C of the graphics vendor parity plan).
// Pure C, no Vulkan and no game files: the renderer feeds each depth-tested world draw's pipeline family, the
// vertex-stage guest buffers the shader reads and a digest of their first bytes; this module says whether a stable
// family carries per-object data a motion pass could read like Longshot's dlss_actor (gpu/vk/dlss_actor.h: a skinned
// draw's pose, this frame's and the frame before's) or whether only the camera's motion (motion_capture) is reachable.
// builder/crates/repotests/tests/ctests.rs compiles this against tools/test_actor_census.c.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// The classification window: a family has to recur in this many presented frames to be a verdict.
#define ACTOR_CENSUS_FRAMES 60
// The most world draws one frame keeps (right-aligned: a longer frame keeps its last draws).
#define ACTOR_CENSUS_MAX_DRAWS 768
// The most vertex-stage buffers recorded a draw (the scene camera slot among them).
#define ACTOR_CENSUS_MAX_SLOTS 4
// Bytes of a buffer digested: per-object transforms sit at its start (a pose: origin then bone matrices).
#define ACTOR_CENSUS_DIGEST_BYTES 512
// Bytes inspected for matrix-like rows: a 3 x 4 bone matrix fits.
#define ACTOR_CENSUS_ROWS_BYTES 64
#define ACTOR_CENSUS_NAME 64
#define ACTOR_CENSUS_WHY 384
// The most families considered from one history (the last frame's signatures; the log prints the first few).
#define ACTOR_CENSUS_MAX_FAMILIES 64

enum { ACTOR_SLOT_CBUF = 0, ACTOR_SLOT_SBUF = 1 };

typedef struct {
    uint8_t kind;   // ACTOR_SLOT_CBUF (hardware cbuf k, k >= 3) or ACTOR_SLOT_SBUF
    uint8_t pad[3];
    int32_t index;  // the hardware cbuf index (a cbuf_mask bit) or the storage slot
    uint32_t size;  // the bound size in bytes
    uint32_t rows;  // 16-byte groups of four finite floats in the first ACTOR_CENSUS_ROWS_BYTES
    uint32_t pad2;
    uint64_t digest;  // actor_census_slot_digest of the first min(size, ACTOR_CENSUS_DIGEST_BYTES)
} ActorSlot;

typedef struct {
    uint64_t vs, fs;     // the pipeline family: the guest shader code addresses
    uint32_t slot_mask;  // vertex cbuf_mask bits of the guest uniform buffers the shader reads (bits 3..17)
    uint32_t ssbo_mask;   // vertex storage slots the shader reads (ShaderInfo.ssbo_read)
    uint32_t attr_ints;   // integer vertex attributes (joint indices / weights: a skinned-draw hint)
    int32_t nslots;
    ActorSlot slots[ACTOR_CENSUS_MAX_SLOTS];
} ActorDraw;

typedef struct {
    int frames;
    int ndraws[ACTOR_CENSUS_FRAMES];                              // world draws that frame (may exceed MAX_DRAWS)
    ActorDraw draws[ACTOR_CENSUS_FRAMES][ACTOR_CENSUS_MAX_DRAWS];  // right-aligned: the frame's last kept draws
} ActorCensusHistory;

// One pipeline signature seen in the history: (vs, fs, the buffers its vertex stage reads, integer attributes).
typedef struct {
    uint64_t vs, fs;
    uint32_t slot_mask, ssbo_mask, attr_ints;
    int frames_present;  // recorded frames whose draws include the signature
    int draws_last;      // its draws in the last recorded frame
    int draws_total;
} ActorFamily;

typedef struct {
    bool decided;    // ACTOR_CENSUS_FRAMES frames in the history
    bool feasible;   // per-object motion data is reachable (a stable family carries varying per-draw data)
    uint64_t vs, fs; // the family the verdict is about (the best recurring one when !feasible too)
    int frames;
    int family_frames;      // frames the family appears in
    int family_draws;       // its draws in the last frame
    int per_draw_frames;    // frames where two of its draws had different pose data
    int per_frame_changes;  // frames where its first draw's pose data changed from the frame before
    int pose_kind;          // the pose slot's kind (feasible; -1 when none)
    int pose_index;         // its cbuf/sbuf index (feasible; -1 when none)
    uint32_t pose_size, pose_rows;
    char why[ACTOR_CENSUS_WHY];
} ActorCensusVerdict;

void actor_census_history_reset(ActorCensusHistory *h);
// Stores one presented frame's world draws (in draw order); false when the window is full.
bool actor_census_history_add(ActorCensusHistory *h, const ActorDraw *draws, int n);
// The last frame's pipeline signatures, most draws first, with their presence over the history; returns how many were
// stored (at most max). A family present in every frame is among the last frame's signatures.
int actor_census_families(const ActorCensusHistory *h, ActorFamily *out, int max);
// FEASIBLE when a family recurs in every frame and its pose data varies per draw or per frame; else CAMERA-ONLY.
ActorCensusVerdict actor_census_classify(const ActorCensusHistory *h);
// FNV-1a over the first min(size, ACTOR_CENSUS_DIGEST_BYTES) bytes; 0 for no data.
uint64_t actor_census_slot_digest(const void *data, uint64_t size);
// The 16-byte groups of four finite floats (|v| <= 1e5) in the first min(size, ACTOR_CENSUS_ROWS_BYTES) bytes.
uint32_t actor_census_matrix_rows(const void *data, uint64_t size);
// cbuf 8 is the scene camera (exec.c's motion_capture reads st.ubuf[0][5], 320 bytes): its motion is the camera's.
bool actor_census_slot_is_camera(int kind, int index);
// "vs <16 hex> fs <16 hex>" - the family's name in the logs and the verdict.
void actor_census_family_name(char *out, size_t out_size, uint64_t vs, uint64_t fs);
