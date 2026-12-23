// Runs a randomizer's generator as a separate program from the launcher (SKY-95): prepares the player's game files for it, writes its
// config from the player's settings, runs it, and keeps what it made as a seed folder the Mods page can install.
// SkywardRecomp contains none of the generator: the player has it in <data>/randomizer/app (a release of sshd-rando, its own program,
// started as one), and the game files it reads are the player's own, linked or copied into the generator's folder, never moved.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "mods_json.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef enum { RANDO_IDLE, RANDO_WORKING, RANDO_DONE, RANDO_FAILED } RandoState;
// What went wrong, so the page can offer the right way on.
typedef enum {
    RANDO_ERR_OTHER,
    RANDO_ERR_CANCELLED,
    RANDO_ERR_UNLUCKY,  // the settings are fine, this seed found no beatable game: another seed may
    RANDO_ERR_GAME,     // the game files aren't the ones the generator knows
    RANDO_ERR_DISK,
    RANDO_ERR_NETWORK,
} RandoErr;
typedef struct {
    RandoState state;
    RandoErr kind;      // RANDO_FAILED
    char detail[900];   // RANDO_FAILED: the technical side (the log's last lines), "" when the error says it all

    char step[160];     // what it is doing, for the player
    float progress;     // 0..1 (a guess while the generator runs)
    char error[500];    // RANDO_FAILED: what went wrong, in a sentence or two
    char output[1100];  // RANDO_DONE: the seed folder (exefs, romfs)
    char log[1100];     // the generator's log file
} RandoStatus;

// The generator's folder and program under the data folder; false when it isn't there.
bool rando_app_find(const char *root, char *app_dir, size_t app_size, char *exe_path, size_t exe_size);
// Where the generator's settings list is (or should be put): <data>/randomizer/settings_list.yaml, else inside the app folder.
bool rando_schema_path(const char *root, char *out, size_t size);
// The seeds kept so far, newest first (folder names).
int rando_seed_list(const char *root, char names[][96], int max);

// The generator has releases for x86-64 Windows and Linux and for macOS; false on any other system (Android, ARM Linux).
bool rando_supported(void);
// Deletes a kept seed (its folder; the saves of that game stay). false: not a seed, or it couldn't be deleted.
bool rando_seed_delete(const char *root, const char *name);

// Starts a run on a worker thread: prepare the game files, write config.yaml, run the generator, keep the result as a seed. One at a
// time; false (error set) if one is running or the pieces aren't there. config_text: written as the generator's config.yaml.
bool rando_generate_start(const char *root, const char *seed_name, const char *config_text, char *error, size_t error_size);
void rando_generate_status(RandoStatus *out);
void rando_generate_cancel(void);
void rando_generate_clear(void);  // back to idle after the player has seen a result

// Fetches the generator: the latest release of sshd-rando for this system (GitHub, https) into <data>/randomizer/app, and the
// settings and locations lists of that release next to it. The program is the generator's own, unchanged, and is not run by this call.
bool rando_install_start(const char *root, char *error, size_t error_size);
// Only the lists (settings and locations, under 1 MB), for customizing before the generator itself is there. Same status as above.
bool rando_lists_start(const char *root, char *error, size_t error_size);
bool rando_lists_present(const char *root);
void rando_install_status(RandoStatus *out);
void rando_install_cancel(void);
void rando_install_clear(void);
// The release asset for this system: the one whose name holds `system` ("linux", "windows", "macos_apple_silicon", "macos_intel").
// j: the release's JSON (mods_json), name/url: the asset's file name and download address. false when none matches.
bool rando_pick_asset(const ModsJson *j, const char *system, char *name, size_t name_size, char *url, size_t url_size);
const char *rando_system(void);  // this build's key for rando_pick_asset

#ifdef __cplusplus
}
#endif
