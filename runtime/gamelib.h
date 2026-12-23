// The recompiled game code: a library built from the player's own game files (`make gen` + `make` in a source
// checkout, the start screen's setup otherwise; runtime/gamebuild.c) and loaded at startup (runtime/gamelib.c).
// Nothing from the game ships with the app.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "codemods.h"
#include "cpu.h"

#if defined(_WIN32)
#define GAMELIB_NAME "skywardgame.dll"
#define GAMELIB_EXPORT __declspec(dllexport)
#elif defined(__APPLE__)
#define GAMELIB_NAME "skywardgame.dylib"
#define GAMELIB_EXPORT __attribute__((visibility("default")))
#else
#define GAMELIB_NAME "skywardgame.so"
#define GAMELIB_EXPORT __attribute__((visibility("default")))
#endif

// GAMELIB_ID (-D, from the Makefile): a hash of the generator and the headers the game code is compiled against. A
// library built with another one is rebuilt, not loaded. A library's own id (its .id file, GameLibTables.id) is
// GAMELIB_ID-<the first 16 hex digits of the game's main build ID>: switching game versions rebuilds it too, and so does
// switching on a mod that carries its own main (a "-M<key>" suffix, runtime/codemods.h) and so does the game's
// subsdk0/subsdk1 files appearing or disappearing (a "-S<0/1><0/1>" suffix, subsdk0 digit first, only when at least
// one is present — the no-subsdk id is unchanged, so that case keeps its library with no one-time rebuild).
#ifndef GAMELIB_ID
#define GAMELIB_ID "dev"
#endif
#define GAMELIB_ABI 3  // (2: the tables of a code mod's own module, extra_*; 3: the game's subsdk0/subsdk1 triplets, appended after extra_*)
#define GAMELIB_FULL_ID_SIZE 96

// The id a library for the game files in game_dir has (GAMELIB_ID-<build ID>); false when exefs/main is unreadable.
static inline bool gamelib_full_id(const char *game_dir, char *out, size_t size) {
    char path[1100];
    unsigned char hdr[0x60];
    snprintf(path, sizeof path, "%s/exefs/main", game_dir);
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    bool ok = fread(hdr, 1, sizeof hdr, f) == sizeof hdr && !memcmp(hdr, "NSO0", 4);
    fclose(f);
    if (!ok) return false;
    int n = snprintf(out, size, "%s-", GAMELIB_ID);
    for (int i = 0; i < 8 && n + 2 < (int)size; i++) n += snprintf(out + n, size - n, "%02X", hdr[0x40 + i]);
    if (n + 5 <= (int)size) {  // (subsdk0/subsdk1 presence: a library built without a subsdk the extract later gains would
                               // load empty tables over the loaded NSO; "-Sxy" only when at least one is present)
        snprintf(path, sizeof path, "%s/exefs/subsdk0", game_dir);
        bool sub0 = codemods_file_exists(path);
        snprintf(path, sizeof path, "%s/exefs/subsdk1", game_dir);
        bool sub1 = codemods_file_exists(path);
        if (sub0 || sub1) n += snprintf(out + n, size - n, "-S%d%d", sub0 ? 1 : 0, sub1 ? 1 : 0);
    }
    if (n + 12 < (int)size) codemods_id_suffix(game_dir, out + n, size - n);  // (a mod's patched main: another library, SKY-92)
    return true;
}

typedef struct {
    uint32_t abi;    // GAMELIB_ABI
    const char *id;  // GAMELIB_ID-<build ID> (gamelib_full_id)
    const uint64_t *main_addrs, *sdk_addrs;  // sorted guest addresses
    const GuestFn *main_fns, *sdk_fns;       // the functions at them
    const uint64_t *main_count, *sdk_count;
    // the module a code mod brings of its own (runtime/codemods.h, SKY-90): the same tables, a count of 0 when there is none
    const uint64_t *extra_addrs;
    const GuestFn *extra_fns;
    const uint64_t *extra_count;
    // the game's own subsdk0/subsdk1 (ABI 3, appended after extra_*): the same tables, a count of 0 when the
    // module was not generated (its exefs file absent — a valid state, dispatch then never matches it)
    const uint64_t *subsdk0_addrs, *subsdk1_addrs;
    const GuestFn *subsdk0_fns, *subsdk1_fns;
    const uint64_t *subsdk0_count, *subsdk1_count;
} GameLibTables;

// The library's one exported function (tools/gamelib_entry.c).
typedef const GameLibTables *(*GameLibEntry)(void);
#define GAMELIB_ENTRY "skywardgame_tables"

#ifdef __cplusplus
extern "C" {
#endif

// Loads the game code for the game files in game_dir (once; later calls return the first result). Looks at
// LARECOMP_GAME_LIB, next to the executable (a source checkout's build/), then game_dir. false: why says what's wrong.
bool gamelib_load(const char *game_dir, char *why, size_t why_size);
// The tables of the loaded library (NULL before gamelib_load succeeds).
const GameLibTables *gamelib_tables(void);
// True when a library usable with this build is in one of those places (without loading it).
bool gamelib_present(const char *game_dir);
// The game code this process has loaded is not the one the files ask for any more: a mod with game code was switched on
// or off since. It can't be unloaded, so the next boot needs a new process.
bool gamelib_changed(const char *game_dir);

#ifdef __cplusplus
}
#endif
