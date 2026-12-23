// Mods page: one state shared by the launcher's Mods entry and the in-game menu's Mods tab.
// The page fetches the public GameBanana list and installs romfs mods / texture packs through runtime/mods;
// downloaded archives are only unpacked into the data folder, never executed. No game file or key is read by the UI.
#pragma once
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

const char *mods_not_available(void);
// An install finished and the player hasn't been told yet (in-game toast / launcher banner).
bool mods_note_pending(void);
// The page's body (mods_page.mm). The caller owns the frame.
void mods_tab_draw(float scale);
void mods_page_open_linkle(void);  // the next draw shows the Linkle set
// The render device goes away: the page forgets its textures.
void mods_page_reset(void);
// The in-game menu is open (launcher.mm: the launcher's own restart is then not offered).
void mods_set_in_game(bool in_game);
// A file or folder dropped on the window installs as a mod. True when one was dropped.
union SDL_Event;
bool mods_drop_event(const union SDL_Event *e);
void mods_drop_overlay(float scale);  // "Drop to install" over everything while a file is held above the window

#ifdef __cplusplus
}
#endif

#ifdef __cplusplus
#include "imgui.h"
extern "C" void mods_toast_draw(ImVec2 display, ImFont *font, float scale);  // in a corner when an install ends
ImTextureID ui_load_picture(const char *path, int max_w, int *w, int *h);  // launcher.mm
#endif
