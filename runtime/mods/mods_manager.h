// Mod browser state shared by the launcher's Mods page and the in-game menu/overlay. Network and file work run on
// worker threads; installs run independently of each other, so the player can start the game while one finishes.
// The UI only reads a copied snapshot, so no ImGui call ever waits on a download.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "mods_audit.h"
#include "mods_catalog.h"

#ifdef __cplusplus
extern "C" {
#endif

// (jobs: at most MODS_RUN_AT_ONCE of them run, the others wait their turn)
enum { MODS_UI_MAX_BROWSE = 64, MODS_UI_MAX_INSTALLED = 64, MODS_UI_MAX_JOBS = 12, MODS_RUN_AT_ONCE = 2 };

typedef struct {
    char name[128];    // stable install key
    char title[160];
    char category[48]; // Browse rows: e.g. "Textures"
    char author[64];
    char image[256];   // Browse rows: the card's picture (mods_image)
    int likes, views;
    uint64_t added, modified;  // Browse rows: unix seconds
    int id, file_id;
    int type;
    int files_n;   // texture packs: listed files found on disk
    uint64_t bytes;  // texture packs: their total size
    bool installed, enabled;
    int health;     // installed: MODS_HEALTH_* (what is on disk)
    int audit;      // installed: MODS_AUDIT_* (static health checks, mods_audit.c)
    char audit_note[192];  // installed: the audit verdict's reason ("" when OK)
    bool verified;  // the developer played it (mods_verified.h). Browse rows: some file of it, unchanged since
    bool code;      // installed: carries its own main, the game's code patched (SKY-92): switching it rebuilds the game code once
} ModsUiItem;

// One install, running or just finished (finished entries stay until the UI dismisses them).
typedef struct {
    char title[160];
    char status[128];
    char err[256];
    char stage[128];  // the step it was on when it failed (the Details line)
    uint64_t done, total;
    uint64_t rate;   // bytes a second while downloading, 0 when not known yet
    int id, file_id; // GameBanana ids, 0 for a local file
    unsigned seq;    // counts up with every install started: tells two uses of one slot apart
    bool queued;       // waiting for its turn
    bool downloading;  // bytes are coming in: it can be paused
    bool paused;       // stopped by the player; what arrived is kept
    int slot;  // manager job slot: the dismiss / cancel / retry key
    bool ok, finished, cancelled;
} ModsJobUi;

// A switch, remove or order change that failed: the banner names the mod, the cause, and what Retry repeats.
typedef struct {
    bool set;
    int action;       // ModsOpAction: what Retry does
    char name[128];   // the install key
    char title[160];  // the mod's name for the banner
    char cause[256];  // what went wrong, in the player's words
    char detail[256]; // the technical line behind it (Details)
} ModsOpError;
enum { MODS_OP_NONE = 0, MODS_OP_ON, MODS_OP_OFF, MODS_OP_REMOVE };

typedef struct {
    ModsUiItem browse[MODS_UI_MAX_BROWSE], installed[MODS_UI_MAX_INSTALLED];
    int browse_n, installed_n;
    ModsJobUi jobs[MODS_UI_MAX_JOBS];
    int jobs_n;
    bool busy;          // refreshing the list (installs run regardless)
    char status[256];   // refresh step or last result
    char error[256];    // plain reason for the last refresh failure
    ModsOpError op;     // the last switch / remove that failed
    bool restart_pending;  // a change was made that the running game only reads on its next start
} ModsSnapshot;

void mods_manager_init(const char *data_root);
void mods_manager_refresh(void);                    // fetch the GameBanana list
// Start downloading + installing one file of a GameBanana mod (async). file_id 0: the newest. title names the install.
void mods_manager_install_file(int id, int file_id, const char *title);
void mods_manager_install_local(const char *path);  // install a zip/7z/rar the player picked from disk
void mods_manager_install_local_folder(const char *dir);  // install a folder the player picked (read-only staging, no unzip)
void mods_manager_install_linkle(int mod, int file); // install mods_linkle[mod] (its files[file] variant) (async)
// Pause keeps what arrived (also across a restart of the app: installing the mod again continues it).
void mods_manager_pause_slot(int slot);
void mods_manager_resume_slot(int slot);
void mods_manager_cancel(void);                     // cancel every install (not one already unpacking)
void mods_manager_cancel_slot(int slot);            // cancel one running install (its own Cancel)
void mods_manager_retry(int slot);                  // run a failed or cancelled install again with the same source
void mods_manager_retry_op(void);                   // repeat the failed switch / remove in the banner
void mods_manager_dismiss_op(void);                 // hide the failed-switch banner
void mods_manager_move(const char *name, int dir);  // order change (mods_order_move) with the same error banner
void mods_manager_clear_restart(void);              // the player has seen the "apply" banner
bool mods_restart_pending(void);                // a change waits for the game's next start (the restart bar)
bool mods_manager_active(int mod_id);               // an install for this mod is still running
void mods_manager_dismiss(int slot);                // drop that finished install's notification
bool mods_manager_note_pending(void);               // a finished install the UI hasn't dismissed
// A picture by its address. READY: path is the file. LOADING: it is being fetched (ask again next frame). NONE: there
// is none to be had.
enum { MODS_IMAGE_NONE, MODS_IMAGE_LOADING, MODS_IMAGE_READY };
int mods_image(const char *url, char *path, size_t n);
// One mod's page. The first call for an id starts fetching it; ask again every frame. READY fills out, FAILED fills err
// (retry: try again after that).
enum { MODS_PAGE_LOADING, MODS_PAGE_READY, MODS_PAGE_FAILED };
int mods_manager_page(int id, bool retry, ModsDetails *out, char *err, size_t err_size);
void mods_manager_toggle(const char *name, bool enabled);
void mods_manager_remove(const char *name, bool delete_files);  // false keeps the files (see mods_install_remove)
// Saved mod downloads under <root>/cache/downloads: their size, and clearing them (false while an install runs)
uint64_t mods_download_cache_bytes(const char *root);
bool mods_download_cache_clear(const char *root);
void mods_manager_snapshot(ModsSnapshot *out);
bool mods_manager_busy(void);

#ifdef __cplusplus
}
#endif
