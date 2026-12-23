// The one shell of the start screen and the in-game menu: a left nav rail, a title, and the selected page's body.
// Pages are a registry (id, label, icon, builder) rather than a fixed tab index; the two surfaces add their own.
// The focus manager (sf_*) keeps the controller's cursor on the rows it should be on: option_rows registers its rows
// here, so the rail and the page agree without ImGui's own spatial pick.
#pragma once
#include "imgui.h"

extern ImFont *g_ui_caption;  // T1 of the surface being drawn (menu.mm sets it each frame)

enum { SHELL_LAUNCHER = 1u << 0, SHELL_IN_GAME = 1u << 1 };
enum { SHELL_PAGE_NEEDS_GAME = 1 << 0 };  // greyed out on the start screen
enum {
    SHELL_ICON_NONE, SHELL_ICON_VIDEO, SHELL_ICON_AUDIO, SHELL_ICON_GAMEPAD, SHELL_ICON_SLIDER,
    SHELL_ICON_SAVE, SHELL_ICON_MOD, SHELL_ICON_EXIT, SHELL_ICON_FOLDER, SHELL_ICON_WRENCH, SHELL_ICON_HEART,
    SHELL_ICON_TEX, SHELL_ICON_FX, SHELL_ICON_MOUSE, SHELL_ICON_GYRO,
};
enum { SHELL_CHROME_CLOSE = 1, SHELL_CHROME_BACK = 2 };

typedef void (*ShellBuildFn)(float scale);
typedef struct {
    const char *id;     // stable: "video", "controls", "files"
    const char *label;  // rail and title
    int icon;           // SHELL_ICON_*, drawn from primitives (no glyph or extra font needed)
    ShellBuildFn build;
    int flags;
    int legacy_id;      // the old numeric tab id (test hooks); -1 = none
    const char *group;  // the rail entry it sits under, and the title; NULL: its own entry (label). A group of more than
                        // one page shows them as tabs above the page (ZL / ZR switch them)
    int group_icon;     // the group's rail icon (SHELL_ICON_NONE: the first page's)
} ShellPage;

void shell_pages_reset(unsigned surface);
void shell_page_add(unsigned surface, const ShellPage *page);
const ShellPage *shell_pages(unsigned surface, int *count);

void shell_select(unsigned surface, const char *id);
const char *shell_selected(unsigned surface);
bool shell_select_legacy(unsigned surface, int legacy_id);

// Draws the title, the close / back control, the rail and the selected page, inside the current window.
// Fonts are the caller's (the launcher and the in-game menu own separate ImGui contexts and atlases).
// Returns true when close / back was pressed.
bool shell_draw(unsigned surface, float scale, ImFont *font, ImFont *font_big, unsigned chrome);

// Search: filters the option rows of the open page (label and description, case-insensitive substring).
bool shell_search_match(const char *label, const char *desc);
void shell_search_clear(void);
// One of the rail's icons, drawn by the same primitives (the Controls page's domain tabs use it).
struct ImDrawList;
struct ImVec2;
void shell_icon(void *dl, int icon, float cx, float cy, float r, unsigned int col);
bool shell_took_back(void);  // Esc went to the search box this frame: the caller must not close the window too
void shell_page_takes_left(void);  // called by a page's build fn: Left moves inside it next frame, not to the rail
void shell_note_back(void);  // a page used the back key itself (a confirm step): don't close the window too

// ---- focus manager (option_rows.mm's public opt_* functions delegate to these)
void sf_begin_frame(void);                      // the frame's row list starts empty
void sf_begin_page(void);                       // a page starts: a pending "focus the first row" is taken
void sf_add_row(const char *label, int pane, bool enabled, bool focused, bool horizontal);  // draw order
bool sf_row_horizontal(int i);                  // the row uses left / right for its value (it owns those keys)
bool sf_take_first(bool row_enabled);           // this row takes a pending first-row focus
bool sf_take_request(int index);                // this row is the explicitly requested one
bool sf_nav_step(int dir);                      // Up / Down between rows of the same pane
int sf_rows(void);
const char *sf_label(int i);
int sf_first(void);
int sf_focused(void);
void sf_want_first(bool on);
void sf_request_rail(void);                     // Up from the page's top row goes back to the rail
void sf_debug_forget(void);                     // (test) the next Down is checked as the first one

// A page owns the left stick for this frame: launcher.mm / menu.mm then do NOT turn the stick into nav keys
// (ImGuiKey_GamepadDpad* and ImGuiKey_GamepadLStick*) while the page is open. Calibrate sticks claims so the preview
// reads the live stick (input_raw_sticks) without the focus following the stick. Called from the page's build fn each
// frame it owns the stick; the claim times out after a frame of no call.
void sf_pad_claim_stick(void);
bool sf_pad_stick_claimed(void);  // the gate: an event handler asks before synthesizing nav keys from the stick
