// Install-time repair of player-character model mods (runtime/mods/linkle_repair.c): the "Linkle of the Sky"
// variants, and for any mod (Pipit too) the hair / cap / belt objects the game would skip.
//
// A freshly downloaded Linkle carries two defects the recomp cannot draw correctly:
//   - MDL0 objects in al/al_face/pl_body/pl_head whose header VC layout disagrees with their
//     primitive stream (phantom/missing COLOR0, extra TEX channels), and
//   - al/polygon1 (bound to al_skin_m: the neck+wrists) with a 1-byte vertex prefix and no
//     GX_LOAD_INDX_C post-matrix loads, so its texture stages sample through a stale matrix
//     and the neck renders as a flat purple patch.
// This is the runtime port of `skytools linkle-v2-fix fix` + `fix-neck`
// (builder/crates/tools/src/linkle_mod_fix.rs): it rewrites those streams to the vanilla
// COLOR0+TEX0 / 3-byte-prefix layouts, gated on the exact signatures above.
// Then, in every character mod: an object without COLOR0, or skinned with only the 1-byte matrix prefix, gets no
// draw call from the game (missing hair, cap, belt); it is rewritten to the layout the game's own models use.
// Any other archive (vanilla, or an already-repaired mod) is left byte-for-byte untouched.
#pragma once

#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// Repair one ObjectPack.arc.LZ, or an unpacked ObjectPack.arc, already in memory (the result is packed like the input). On a repair, *out/*out_n receive a
// malloc'd replacement archive (release with mods_linkle_repair_free). Returns 1 when repaired,
// 0 when the input was not an affected character archive (nothing to do, *out untouched), and
// -1 on malformed input (also untouched).
int mods_linkle_repair_packed(const unsigned char *packed, size_t packed_n, unsigned char **out, size_t *out_n);

// Same repair for a file on disk: a repaired archive replaces the file (the original packed bytes
// are kept once in "<path>.bak-linkle"). Returns 1 repaired, 0 not affected / not present, -1 error.
int mods_linkle_repair_file(const char *path);

// Checks every character mod in the data folder `root` (switched on or off) and repairs the ones that need it, so mods
// installed before the repair existed, or copied in by hand, are fixed too. Each file is read once: its size and time
// are kept in mods/model_check.txt. Call it before the game opens its files. Returns how many were repaired.
int mods_repair_installed(const char *root);

// Finds root/rel with each folder's and the file's name in any letter case, as mods made on Windows have them ("object/NX/"
// for the game's "Object/NX/"); the exact name first. False: there is no such regular file. out: the name on disk.
bool mods_find_file(const char *root, const char *rel, char *out, size_t cap);

// Frees a buffer from mods_linkle_repair_packed (free(NULL) is fine).
void mods_linkle_repair_free(void *p);

#ifdef __cplusplus
}
#endif
