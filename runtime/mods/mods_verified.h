// Mods the developer has played and found working in this app: the "Verified" badge every player sees. The list is
// mods-verified.json at the root of the public repository, written only by `skytools mods-verify` from the log of a real
// session. The app ships a copy (mods_verified_data.h) and fetches the current one, so a new entry needs no release.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum { MODS_VERIFIED_MAX = 256 };
typedef struct {
    int id, file_id;   // GameBanana's: one exact file, not the mod in general
    char md5[33];      // that file's: a file replaced on the site loses the badge
    char app[24];      // the app version it was played on
    uint64_t at;       // when, unix seconds
    char note[160];    // may be empty
} ModsVerified;
typedef struct {
    ModsVerified items[MODS_VERIFIED_MAX];
    int n;
    uint64_t updated;  // of the list: the newer one wins
} ModsVerifiedList;

bool mods_verified_parse(const char *text, size_t len, ModsVerifiedList *out);
// The newest of: the shipped list, the one kept under <root>/cache/mods, and (net) the one online.
void mods_verified_load(const char *root, bool net, ModsVerifiedList *out);
// The entry for this file (md5 may be empty: not known). file_id 0: the mod's newest entry, whichever file.
const ModsVerified *mods_verified_find(const ModsVerifiedList *l, int id, int file_id, const char *md5);

#ifdef __cplusplus
}
#endif
