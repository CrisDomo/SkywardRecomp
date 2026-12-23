#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum { MODS_TYPE_ROMFS = 1, MODS_TYPE_TEXTURES = 2 };
enum { MODS_CONFLICT_MAX_MODS = 64 };

typedef struct {
    char name[128];
    int wins, loses;
} ModsConflictCount;

typedef struct {
    char path[192];
    char winner[128];
    char loser[128];
} ModsConflictPath;

// How many files one mod takes from another (the pair's summary: "Overwritten by X (17 files)").
typedef struct {
    char winner[128];
    char loser[128];
    int files;
} ModsConflictPair;

typedef struct {
    int mods_n, paths_n, pairs_n;
    ModsConflictCount mods[MODS_CONFLICT_MAX_MODS];
    ModsConflictPath paths[64];
    ModsConflictPair pairs[64];
} ModsConflicts;

// ModsInstalled.health: what is on disk for the record. Missing: no files at all (folder gone or empty). Corrupt: the
// record is there but its file list is unreadable (a texture pack whose list is lost).
enum { MODS_HEALTH_OK = 0, MODS_HEALTH_MISSING = 1, MODS_HEALTH_CORRUPT = 2 };

bool mods_name_disabled(const char *name);

typedef struct {
    char name[128];    // folder-safe unique key (source id + title)
    char title[160];
    int source_id, file_id;
    int type;          // MODS_TYPE_*
    bool enabled;
    int health;        // MODS_HEALTH_*: checked against the disk when listed
    bool code;         // carries exefs/main: the game's own code, patched (SKY-92); at most one of these is on
    int files_n;       // texture packs: listed files found on disk
    uint64_t bytes;    // texture packs: their total size
} ModsInstalled;

typedef struct {
    ModsInstalled *items;
    int n, cap;
} ModsInstalledList;

void mods_installed_free(ModsInstalledList *list);
bool mods_installed_load(const char *root, ModsInstalledList *out);
void mods_installed_dir(const char *root, const char *name, char *out, size_t n);

// A texture pack's size on disk and an approximate VRAM footprint: one stat per listed file, plus each .png's IHDR
// w*h*4 (RGBA8); a .dds is block-compressed and counts 0. False for an unknown name or a romfs mod.
bool mods_texture_pack_bytes(const char *root, const char *name, uint64_t *disk, uint64_t *vram);

// replace: update a texture pack installed under the same name (own files overwritten, orphans removed); a romfs
// mod and a basename another texture mod owns still refuse.
bool mods_install_from_staging(const char *root, const char *staging, const char *title, int source_id, int file_id,
                               int replace, char *err, size_t err_size);
bool mods_install_set_enabled(const char *root, const char *name, bool enabled, char *err, size_t err_size);
// Uninstall. delete_files false (the default everywhere in the UI): the mod's files are kept under <root>/cache/removed
// so they can be restored by hand, and its downloaded archive stays in cache/downloads. true: the files are deleted from
// disk, and so is the archive.
// Writes (or removes) <root>/extracted/codemods.txt for the code mod that is switched on: the game code library is then
// built from its main, under an id of its own (runtime/codemods.h). Run after every install, switch and removal.
void mods_code_sync(const char *root);
bool mods_install_remove(const char *root, const char *name, bool delete_files, char *err, size_t err_size);
// Appends where a catalog install's downloaded archive was kept (cache/downloads/mods/<source>-<file>) to a failure
// reason, so the player can retry from file or send it in. For a refused layout only: an archive that won't unpack is
// not kept.
void mods_note_kept_archive(char *err, size_t err_size, int source_id, int file_id);
// Removes what an interrupted install left: staging folders and half-copied <name>.installing folders. Run at startup.
void mods_install_sweep(const char *root);

bool mods_conflicts(const char *root, ModsConflicts *out);
// dir -1 up, 1 down, -2 to the top (the first mod in order wins a shared file).
bool mods_order_move(const char *root, const char *name, int dir);

#ifdef __cplusplus
}
#endif
