// Randomizer page (SKY-94, SKY-95): pick a style, press one button, play. The randomizers themselves (sshd-rando, the Archipelago
// SSHD world) are other people's tools. For sshd-rando this page does the whole way by itself: it fetches the release (a separate
// program, run as one; runtime/mods/rando_run.c), makes a game from the player's settings (runtime/mods/rando.h) and own game files,
// installs it (runtime/mods, SKY-92) and has the game code built for it (SKY-91). Customize shows every setting the generator has,
// what the player starts with and which checks are left out; a style can be saved, shared as a code, or read from the generator's
// own files. For Archipelago a local port lets the client read the game's memory (runtime/bridge.c, SKY-93).
#include <SDL3/SDL.h>
#include <ctype.h>
#include <dirent.h>
#include <float.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <algorithm>
#include <mutex>
#include <string>
#include <vector>

#include "imgui.h"
#include "imgui_internal.h"  // (the focused item's place: Left inside the page)
#include "option_rows.h"
#include "osk.h"
#include "palette.h"
#include "shell.h"

#include "../bridge.h"
#include "../game_addresses.h"
#include "../gamelib.h"
#include "../paths.h"

extern "C" {
#include "../save_mode.h"  // which save set is in use: save/ or rando/<seed>/save/
#include "../settings.h"
#include "mods/mods_install.h"
#include "mods/mods_manager.h"
#include "mods/rando.h"
#include "mods/rando_run.h"
SDL_Window *ui_window(void);
}
#ifdef _WIN32
#include <direct.h>
#define mkdir(p, m) _mkdir(p)
#endif

int launcher_busy(void);  // launcher.mm: a setup or a build is running
extern "C" bool launcher_request_play(void);  // launcher.mm: starts the game, as Play on the start screen; false: not ready
extern "C" bool launcher_request_game_code_build(void);  // launcher.mm: the start screen's build, with its progress page

static const char *const SSHD_RANDO_URL = "https://github.com/mint-choc-chip-skyblade/sshd-rando";
static const char *const AP_WORLD_URL = "https://github.com/LonLon-Labs/SSHD_APWorld";

// ------------------------------------------------------------------ state
enum View { HOME, CUSTOMIZE, TOOLS };
// Customize's list on the left: a curated first page, the generator's settings by subject (RANDO_CAT_*), and the two lists
enum { TAB_BASICS = -1, TAB_SKIP = RANDO_CATS_N };
// Making a game, one step after the other (randomizer_tick)
enum Flow { FLOW_IDLE, FLOW_FETCH, FLOW_MAKE, FLOW_INSTALL, FLOW_BUILD };

struct Kept {  // a game made earlier
    std::string dir, title, sub;
};
static struct {
    std::string root;
    int view = HOME, tab = TAB_BASICS;
    bool focus_first = false;
    // the generator's lists
    RandoSchema schema;
    bool schema_ok = false;
    time_t schema_mtime = 0;
    RandoNames places;
    bool places_ok = false;
    bool lists_asked = false;
    bool picked_early = false;  // a style was clicked before the lists were here: it wins over the settings file
    // the player's config, the untouched style it is compared with, and the one a style click replaced
    RandoConfig cfg, base, undo;
    bool has_undo = false;
    std::vector<std::string> saved;  // the player's own styles
    std::vector<Kept> kept;
    double kept_at = -100;
    char search[64] = "";
    char save_name[48] = "";
    bool ask_save = false, ask_delete = false;
    std::string del;
    // the run
    int flow = FLOW_IDLE, tries = 0;
    std::string seed, install_name;
    bool fetched = false, prepared = false;  // this run downloads / prepares the game files (their share of the bar)
    bool paste_wait = false;                 // a code is read as soon as the lists are here
    bool rolled = false;  // the seed is ours, not typed: another may be tried
    std::string error, detail, note;
    double note_until = 0;
} g_r;

static std::string rando_path(const std::string &file) { return g_r.root + "/randomizer/" + file; }
static bool in_game(void) { return game_version() != NULL; }
static bool is_there(const std::string &p) {
    struct stat sb;
    return !stat(p.c_str(), &sb);
}
static void note(const std::string &s) { g_r.note = s, g_r.note_until = ImGui::GetCurrentContext() ? ImGui::GetTime() + 8 : 0; }

static std::string app_version(void) {
    char v[64] = "";
    if (FILE *f = fopen(rando_path("version.txt").c_str(), "rb")) {
        if (fgets(v, sizeof v, f)) v[strcspn(v, "\r\n")] = 0;
        fclose(f);
    }
    return v;
}
static bool have_app(void) {
    char a[1100], x[1100];
    return !g_r.root.empty() && rando_app_find(g_r.root.c_str(), a, sizeof a, x, sizeof x);
}

// ------------------------------------------------------------------ styles
static void save_cfg(void) {
    if (g_r.schema_ok) rando_config_save(rando_path("settings.txt").c_str(), &g_r.schema, &g_r.cfg, true);
}
static std::string style_file(const std::string &name) { return rando_path("presets/" + name + ".txt"); }
static void load_saved(void) {
    g_r.saved.clear();
    if (DIR *d = opendir(rando_path("presets").c_str())) {
        while (struct dirent *e = readdir(d)) {
            std::string s = e->d_name;
            if (s.size() > 4 && s[0] != '.' && s.substr(s.size() - 4) == ".txt") g_r.saved.push_back(s.substr(0, s.size() - 4));
        }
        closedir(d);
    }
    std::sort(g_r.saved.begin(), g_r.saved.end());
}
static bool is_saved(const std::string &id) { return std::find(g_r.saved.begin(), g_r.saved.end(), id) != g_r.saved.end(); }
static std::string style_name(const std::string &id) {
    const RandoPreset *p = rando_preset_find(id.c_str());
    return p ? p->name : id.empty() ? "Custom" : id;
}
// The untouched style the config started from: what "changed" and "undo" are measured against.
static void load_base(void) {
    const RandoPreset *p = rando_preset_find(g_r.cfg.preset);
    if (p) rando_preset_apply(&g_r.schema, &g_r.base, p);
    else if (!is_saved(g_r.cfg.preset) || !rando_config_load(style_file(g_r.cfg.preset).c_str(), &g_r.schema, &g_r.base))
        rando_config_defaults(&g_r.schema, &g_r.base);
}
static int changes(void) { return g_r.schema_ok ? rando_config_diff(&g_r.schema, &g_r.cfg, &g_r.base) : 0; }
static void keep_undo(void) {
    if (!changes()) return;
    rando_config_copy(&g_r.schema, &g_r.undo, &g_r.cfg);
    g_r.has_undo = true;
}
static void pick_style(const std::string &id) {
    if (!g_r.schema_ok) {  // (the lists aren't here yet: remembered, applied when they are)
        rando_copy(g_r.cfg.preset, sizeof g_r.cfg.preset, id.c_str());
        g_r.picked_early = true;
        return;
    }
    keep_undo();
    char seed[96];
    rando_copy(seed, sizeof seed, g_r.cfg.seed);
    if (const RandoPreset *p = rando_preset_find(id.c_str())) {
        rando_preset_apply(&g_r.schema, &g_r.cfg, p);
    } else {
        rando_config_load(style_file(id).c_str(), &g_r.schema, &g_r.cfg);
        rando_copy(g_r.cfg.preset, sizeof g_r.cfg.preset, id.c_str());
        rando_copy(g_r.cfg.seed, sizeof g_r.cfg.seed, seed);
    }
    load_base();
    save_cfg();
}

// The generator's lists, read again when they change (a newer version was fetched).
static void load_lists(void) {
    char list[1100];
    struct stat sb;
    if (g_r.root.empty() || !rando_schema_path(g_r.root.c_str(), list, sizeof list) || stat(list, &sb)) return;
    if (g_r.schema_ok && sb.st_mtime == g_r.schema_mtime) return;
    const std::string wanted = g_r.picked_early ? g_r.cfg.preset : "";
    g_r.picked_early = false;
    char typed[96];
    rando_copy(typed, sizeof typed, g_r.cfg.seed);
    if (g_r.schema_ok) {  // (positions are the old list's)
        save_cfg();
        rando_config_free(&g_r.undo), g_r.has_undo = false;
        rando_schema_free(&g_r.schema);
    }
    char why[200];
    g_r.schema_mtime = sb.st_mtime;
    g_r.schema_ok = rando_schema_load(list, &g_r.schema, why, sizeof why);
    if (!g_r.schema_ok) return;
    load_saved();
    const bool had = rando_config_load(rando_path("settings.txt").c_str(), &g_r.schema, &g_r.cfg);
    if (!wanted.empty() || (!had && !g_r.cfg.preset[0])) {
        const RandoPreset *p = rando_preset_find(wanted.empty() ? "beginner" : wanted.c_str());
        if (p) rando_preset_apply(&g_r.schema, &g_r.cfg, p);
    }
    if (typed[0]) rando_copy(g_r.cfg.seed, sizeof g_r.cfg.seed, typed);
    load_base();
    rando_names_free(&g_r.places);
    g_r.places_ok = rando_locations_load(rando_path("locations.yaml").c_str(), &g_r.places);
}

static void load_page(void) {
    const char *root = rt_data_root();
    if (!root || !*root) return;
    if (g_r.root != root) g_r.root = root, mods_manager_init(root);
    load_lists();
    if (!g_r.places_ok && g_r.schema_ok && is_there(rando_path("locations.yaml")))
        g_r.places_ok = rando_locations_load(rando_path("locations.yaml").c_str(), &g_r.places);
}

// ------------------------------------------------------------------ games made earlier
// A seed folder's name ("20261218-142108-MogmaSong642") and the settings kept in it as a title and a line under it.
static Kept kept_of(const std::string &dir) {
    static const char *const month[] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};
    Kept k = {dir, dir, ""};
    int y, m, d, hh, mm, at = 0;
    if (sscanf(dir.c_str(), "%4d%2d%2d-%2d%2d%*2d-%n", &y, &m, &d, &hh, &mm, &at) == 5 && at && m >= 1 && m <= 12) {
        char when[48];
        snprintf(when, sizeof when, "%d %s %d, %02d:%02d", d, month[m - 1], y, hh, mm);
        k.title = dir.substr((size_t)at), k.sub = when;
    }
    if (char *t = rando_read_text((rando_path("seeds/" + dir) + "/skywardrecomp.txt").c_str(), 64 * 1024)) {
        for (char *l = strtok(t, "\n"); l; l = strtok(NULL, "\n"))
            if (!strncmp(l, "preset ", 7)) k.sub = style_name(l + 7) + "  -  " + k.sub;
        free(t);
    }
    return k;
}
static void load_kept(void) {
    g_r.kept_at = ImGui::GetTime();
    static char names[100][96];
    g_r.kept.clear();
    const int n = g_r.root.empty() ? 0 : rando_seed_list(g_r.root.c_str(), names, 100);
    for (int i = 0; i < n; i++) g_r.kept.push_back(kept_of(names[i]));
}
static bool ends_with(const std::string &s, const char *e) {
    const size_t n = strlen(e);
    return s.size() >= n && !s.compare(s.size() - n, n, e);
}
static std::string spoiler_of(const std::string &dir) {
    std::string out;
    if (DIR *d = opendir(rando_path("seeds/" + dir).c_str())) {
        while (struct dirent *e = readdir(d))
            if (ends_with(e->d_name, "Spoiler Log.txt") && !ends_with(e->d_name, "Anti Spoiler Log.txt")) out = rando_path("seeds/" + dir) + "/" + e->d_name;
        closedir(d);
    }
    return out;
}
static const ModsUiItem *code_mod(const ModsSnapshot &s) {  // the mod with game code that is on (at most one)
    for (int i = 0; i < s.installed_n; i++)
        if (s.installed[i].code && s.installed[i].enabled) return &s.installed[i];
    return NULL;
}

// ------------------------------------------------------------------ the run: fetch, make, install, build
static void flow_fail(const std::string &why, const std::string &detail = "") {
    g_r.flow = FLOW_IDLE, g_r.error = why, g_r.detail = detail;
}
static void start_make(void) {
    char why[300];
    if (g_r.cfg.seed[0] && !g_r.tries) g_r.seed = g_r.cfg.seed, g_r.rolled = false;
    else {
        char s[96];
        rando_random_seed(s, sizeof s, (uint64_t)SDL_GetTicksNS() ^ (uint64_t)time(NULL) * 2654435761u);
        g_r.seed = s, g_r.rolled = true;
    }
    const std::string next = rando_path("config-next.yaml");
    rando_config_write(next.c_str(), &g_r.schema, &g_r.cfg, g_r.seed.c_str());
    char *text = rando_read_text(next.c_str(), 150 * 1024);
    remove(next.c_str());
    rando_generate_clear();
    g_r.prepared = false;
    if (!text) return flow_fail("The settings couldn't be written. Is the disk full?");
    if (rando_generate_start(g_r.root.c_str(), g_r.seed.c_str(), text, why, sizeof why)) g_r.flow = FLOW_MAKE;
    else flow_fail(why);
    free(text);
}
static void create_game(void) {
    char why[300];
    g_r.error.clear(), g_r.detail.clear(), g_r.tries = 0;
    g_r.fetched = !(have_app() && g_r.schema_ok);
    if (have_app() && g_r.schema_ok) return start_make();
    rando_install_clear();
    if (rando_install_start(g_r.root.c_str(), why, sizeof why)) g_r.flow = FLOW_FETCH;
    else flow_fail(why);
}
// Installs a kept game: one of ours that is installed goes first (one game code mod can be on; its folder under seeds stays).
static void install_kept(const std::string &dir) {
    ModsSnapshot snap;
    mods_manager_snapshot(&snap);
    char names[100][96];
    const int n = rando_seed_list(g_r.root.c_str(), names, 100);
    for (int i = 0; i < snap.installed_n; i++)
        for (int k = 0; k < n; k++)
            if (snap.installed[i].code && !strcmp(snap.installed[i].title, names[k])) mods_manager_remove(snap.installed[i].name, true);
    g_r.error.clear(), g_r.detail.clear();
    g_r.install_name = dir, g_r.flow = FLOW_INSTALL;
    mods_manager_install_local_folder(rando_path("seeds/" + dir).c_str());
}
static void back_to_normal(const ModsUiItem &mod) {
    const std::string name = mod.name;
    mods_manager_toggle(name.c_str(), false);
    g_r.error.clear(), g_r.flow = FLOW_BUILD;
}
static void cancel_flow(void) {
    if (g_r.flow == FLOW_FETCH) rando_install_cancel();
    if (g_r.flow == FLOW_MAKE) rando_generate_cancel();
}

// Every frame, whatever page is open (launcher.mm's loop; in game: while this page is): takes the run to its next step.
extern "C" void randomizer_tick(void) {
    if (g_r.flow == FLOW_IDLE) return;
    RandoStatus st;
    if (g_r.flow == FLOW_FETCH) {
        rando_install_status(&st);
        if (st.state == RANDO_FAILED) {
            rando_install_clear();
            if (st.kind == RANDO_ERR_CANCELLED) g_r.flow = FLOW_IDLE;
            else flow_fail("The download failed. Check the internet connection and try again.", st.error);
        } else if (st.state == RANDO_DONE) {
            rando_install_clear();
            load_lists();
            if (g_r.schema_ok) start_make();
            else flow_fail("The randomizer's list of settings couldn't be read. Update it under Advanced tools.");
        }
    } else if (g_r.flow == FLOW_MAKE) {
        rando_generate_status(&st);
        if (st.progress > 0.001f && st.progress < 0.39f) g_r.prepared = true;
        if (st.state == RANDO_FAILED) {
            rando_generate_clear();
            if (st.kind == RANDO_ERR_CANCELLED) g_r.flow = FLOW_IDLE;
            else if (st.kind == RANDO_ERR_UNLUCKY && g_r.rolled && ++g_r.tries < 5) start_make();  // (another seed)
            else flow_fail(st.error, st.detail);
        } else if (st.state == RANDO_DONE) {
            rando_generate_clear();
            // the settings stay with the game: its style in the list, its code for a friend
            RandoConfig c = {};
            rando_config_copy(&g_r.schema, &c, &g_r.cfg);
            rando_copy(c.seed, sizeof c.seed, g_r.seed.c_str());
            rando_config_save((std::string(st.output) + "/skywardrecomp.txt").c_str(), &g_r.schema, &c, true);
            rando_config_free(&c);
            g_r.kept_at = -100;
            const std::string out = st.output;
            const std::string dir = out.substr(out.find_last_of("/\\") + 1);
            if (in_game()) {  // (the save folder and the game code belong to the running game: not under it)
                g_r.flow = FLOW_IDLE;
                note("Your new game is ready. Quit to the start screen and press Switch to this.");
            } else install_kept(dir);
        }
    } else if (g_r.flow == FLOW_INSTALL) {
        static ModsSnapshot snap;
        mods_manager_snapshot(&snap);
        for (int j = 0; j < snap.jobs_n; j++) {
            const ModsJobUi &job = snap.jobs[j];
            if (g_r.install_name != job.title || !job.finished) continue;
            if (job.ok) g_r.flow = FLOW_BUILD;
            else flow_fail("The game was made but couldn't be installed. It is kept below: press Switch to this to try again.", job.err);
            mods_manager_dismiss(job.slot);
            break;
        }
    } else if (g_r.flow == FLOW_BUILD) {
        static time_t asked;
        if (in_game()) {
            g_r.flow = FLOW_IDLE;
            note("Your game is installed. Quit to the start screen and press Play.");
        } else if (launcher_request_game_code_build()) {
            asked = 0;
            g_r.flow = FLOW_IDLE;
            note("Installed. Building the game code: when that is done, press Play.");
        } else {
            if (!asked || launcher_busy()) asked = time(NULL);  // (another build is running: ours comes after it, however long it takes)
            if (time(NULL) - asked > 5) {  // (the build tools are missing)
                asked = 0;
                flow_fail("The game is installed, but its game code still has to be built: Game > Game Files > Rebuild game code.");
            }
        }
    }
}

// ------------------------------------------------------------------ codes and files
static void take_config(RandoConfig *c, const std::string &what) {
    keep_undo();
    rando_config_free(&g_r.cfg);
    g_r.cfg = *c;
    memset(c, 0, sizeof *c);
    if (!rando_preset_find(g_r.cfg.preset)) g_r.cfg.preset[0] = 0;  // (a saved style of someone else's)
    load_base();
    save_cfg();
    note(what);
}
static void copy_code(const RandoConfig &c) {
    char *code = rando_code_make(&g_r.schema, &c, app_version().c_str());
    SDL_SetClipboardText(code);
    free(code);
}
static void paste_code(void) {
    char *t = SDL_GetClipboardText();
    RandoConfig c = {};
    char ver[48];
    int bad = 0;
    if (!t || !rando_code_read(&g_r.schema, &c, t, ver, sizeof ver, &bad)) {
        note("No code on the clipboard. Copy one first (it starts with SKYRANDO1).");
    } else {
        std::string s = c.seed[0] ? std::string("Code taken: seed ") + c.seed + "." : "Code taken.";
        const std::string mine = app_version();
        if (!mine.empty() && strcmp(ver, "?") && mine != ver) s += std::string(" It is from randomizer ") + ver + ", yours is " + mine + ": the game will differ.";
        else if (bad) s += " " + std::to_string(bad) + " settings aren't in this version.";
        take_config(&c, s);
    }
    rando_config_free(&c);
    SDL_free(t);
}
static std::mutex g_pick_lock;
static std::string g_picked;
static void SDLCALL picked_file(void *, const char *const *files, int) {  // (any thread)
    if (!files || !files[0]) return;
    std::lock_guard<std::mutex> l(g_pick_lock);
    g_picked = files[0];
}
static void take_picked(void) {
    std::string p;
    {
        std::lock_guard<std::mutex> l(g_pick_lock);
        p.swap(g_picked);
    }
    if (p.empty() || !g_r.schema_ok) return;
    RandoConfig c = {};
    if (rando_yaml_read(p.c_str(), &g_r.schema, &c, false)) take_config(&c, "Settings read from the file.");
    else note("That file holds no randomizer settings.");
    rando_config_free(&c);
}

// ------------------------------------------------------------------ small parts
static const float SMALL = 0.84f;
static float small_size(void) { return ImGui::GetFontSize() * SMALL; }
static float btn_w(const char *label) { return ImGui::CalcTextSize(label, NULL, true).x + ImGui::GetStyle().FramePadding.x * 2; }
static ImVec2 text_size(const std::string &s, float fs, float wrap = 0) { return ImGui::GetFont()->CalcTextSizeA(fs, FLT_MAX, wrap, s.c_str()); }
static void text_at(const std::string &s, float fs, const ImVec4 &col, float w = 0) {  // wrapped, as one item
    if (w <= 0) w = std::max(ImGui::GetContentRegionAvail().x, 1.0f);
    const ImVec2 p = ImGui::GetCursorScreenPos();
    ImGui::Dummy(text_size(s, fs, w));
    ImGui::GetWindowDrawList()->AddText(ImGui::GetFont(), fs, p, ImGui::ColorConvertFloat4ToU32(col), s.c_str(), NULL, w);
}
static void small_text(const std::string &s, const ImVec4 &col = PAL_DIM_V4) { text_at(s, small_size(), col); }
static std::string fit(const std::string &s, float fs, float w) {
    if (text_size(s, fs).x <= w) return s;
    std::string t = s;
    while (!t.empty() && text_size(t + "...", fs).x > w) t.pop_back();
    return t + "...";
}
static void align_right(float w) {
    const float x = ImGui::GetContentRegionMax().x - w;
    if (x > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(x);
}
static bool chip(const char *label, bool on, ImVec2 size = ImVec2(0, 0)) {
    ImGui::PushStyleColor(ImGuiCol_Button, on ? PAL_ACCENT_V4 : PAL_NAVY_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, on ? PAL_ACCENT_V4 : PAL_NAVY_HI_V4);
    ImGui::PushStyleColor(ImGuiCol_Text, on ? PAL_NAVY_V4 : PAL_TEXT2_V4);
    const bool hit = ImGui::Button(label, size);
    ImGui::PopStyleColor(3);
    return hit;
}
static bool primary(const char *label, ImVec2 size) {
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_ACCENT_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, PAL_WHITE_V4);
    ImGui::PushStyleColor(ImGuiCol_Text, PAL_NAVY_V4);
    const bool hit = ImGui::Button(label, size);
    ImGui::PopStyleColor(3);
    return hit;
}
static bool press_box(const char *id, ImVec2 size, bool *hot) {
    ImGui::PushStyleColor(ImGuiCol_NavCursor, PAL_CLEAR_V4);
    const bool hit = ImGui::InvisibleButton(id, size, ImGuiButtonFlags_EnableNav);
    ImGui::PopStyleColor();
    *hot = ImGui::IsItemHovered() || (ImGui::IsItemFocused() && ImGui::GetCurrentContext()->NavCursorVisible);
    return hit;
}
static bool contains(const char *hay, const char *needle) {
    const size_t n = strlen(needle);
    if (!n) return true;
    for (; *hay; hay++) {
        size_t i = 0;
        while (i < n && hay[i] && tolower((unsigned char)hay[i]) == tolower((unsigned char)needle[i])) i++;
        if (i == n) return true;
    }
    return false;
}

// ------------------------------------------------------------------ home
static void style_cards(float sc) {
    static const ImU32 level_col[RANDO_PRESETS_N] = {PAL_OK, PAL_ACCENT, PAL_WARN, PAL_ERR};
    const float gap = 10 * sc, w = (ImGui::GetContentRegionAvail().x - gap * (RANDO_PRESETS_N - 1)) / RANDO_PRESETS_N;
    const float pad = 13 * sc, fs = ImGui::GetFontSize(), ss = small_size();
    float h = 0;
    for (const RandoPreset &p : rando_presets) h = std::max(h, text_size(p.text, ss, w - pad * 2).y);
    h += pad * 2 + fs * 1.15f + ss + 14 * sc;
    for (int i = 0; i < RANDO_PRESETS_N; i++) {
        const RandoPreset &p = rando_presets[i];
        const bool on = !strcmp(g_r.cfg.preset, p.id);
        if (i) ImGui::SameLine(0, gap);
        const ImVec2 a = ImGui::GetCursorScreenPos(), b(a.x + w, a.y + h);
        bool hot;
        if (press_box(p.id, ImVec2(w, h), &hot) && (!on || changes())) pick_style(p.id);
        ImDrawList *dl = ImGui::GetWindowDrawList();
        dl->AddRectFilled(a, b, on ? PAL_ACCENT_A(46) : hot ? PAL_WHITE_A(22) : PAL_WHITE_A(10), 9 * sc);
        dl->AddRect(a, b, hot ? PAL_WHITE_A(255) : on ? PAL_ACCENT : PAL_HAIRLINE, 9 * sc, 0, (on || hot ? 2.4f : 1.2f) * sc);
        dl->AddText(ImGui::GetFont(), fs * 1.15f, ImVec2(a.x + pad, a.y + pad), PAL_TEXT, p.name);
        if (on) {  // a tick: chosen
            const ImVec2 c(b.x - pad - 8 * sc, a.y + pad + fs * 0.6f);
            dl->AddCircleFilled(c, 10 * sc, PAL_ACCENT);
            const ImVec2 t[] = {ImVec2(c.x - 4.5f * sc, c.y), ImVec2(c.x - 1 * sc, c.y + 3.8f * sc), ImVec2(c.x + 4.8f * sc, c.y - 3.6f * sc)};
            dl->AddPolyline(t, 3, PAL_NAVY, 0, 2.2f * sc);
        }
        float y = a.y + pad + fs * 1.15f + 3 * sc;
        dl->AddText(ImGui::GetFont(), ss, ImVec2(a.x + pad, y), level_col[i], p.level);
        y += ss + 7 * sc;
        dl->AddText(ImGui::GetFont(), ss, ImVec2(a.x + pad, y), PAL_TEXT2, p.text, NULL, w - pad * 2);
    }
}

static void progress_panel(float sc) {
    static const char *const names[] = {"Download", "Shuffle", "Install", "Build"};
    RandoStatus st = {};
    if (g_r.flow == FLOW_FETCH) rando_install_status(&st);
    else if (g_r.flow == FLOW_MAKE) rando_generate_status(&st);
    else snprintf(st.step, sizeof st.step, "%s", g_r.flow == FLOW_INSTALL ? "Installing" : "Building the game code");
    const int at = g_r.flow - FLOW_FETCH;
    const float get = g_r.fetched ? 0.3f : 0;  // (a step that isn't needed takes no room on the bar)
    const float made = g_r.flow != FLOW_MAKE || g_r.prepared ? st.progress : std::max(0.0f, (st.progress - 0.4f) / 0.6f);
    const float frac = at == 0 ? get * st.progress : at == 1 ? get + (0.92f - get) * made : at == 2 ? 0.94f : 0.98f;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const float w = ImGui::GetContentRegionAvail().x, ss = small_size();
    if (g_r.flow == FLOW_FETCH || g_r.flow == FLOW_MAKE || g_r.flow == FLOW_INSTALL)
        small_text("Making: " + style_name(g_r.cfg.preset) + (changes() ? " (" + std::to_string(changes()) + " changed)" : "") + ", seed " + (g_r.seed.empty() ? "new" : g_r.seed));
    text_at("Step " + std::to_string(at + 1) + " of 4:  " + (st.step[0] ? st.step : "Starting"), ImGui::GetFontSize() * 1.1f, PAL_TEXT_V4);
    ImVec2 p = ImGui::GetCursorScreenPos();
    const float bh = 12 * sc;
    dl->AddRectFilled(p, ImVec2(p.x + w, p.y + bh), PAL_WHITE_A(36), bh * 0.5f);
    dl->AddRectFilled(p, ImVec2(p.x + std::max(w * frac, bh), p.y + bh), PAL_ACCENT, bh * 0.5f);
    ImGui::Dummy(ImVec2(w, bh));
    p = ImGui::GetCursorScreenPos();
    float x = p.x;
    for (int i = 0; i < 4; i++) {
        const ImU32 col = i < at ? PAL_OK : i == at ? PAL_ACCENT : PAL_DIM;
        const std::string s = std::to_string(i + 1) + " " + names[i];
        dl->AddText(ImGui::GetFont(), ss, ImVec2(x, p.y + 6 * sc), col, s.c_str());
        x += text_size(s, ss).x + 26 * sc;
    }
    align_right(btn_w("Cancel"));
    ImGui::BeginDisabled(g_r.flow >= FLOW_INSTALL);
    if (ImGui::Button("Cancel")) cancel_flow();
    ImGui::EndDisabled();
}

static void create_area(float sc, const std::string &blocked) {
    if (g_r.flow != FLOW_IDLE) return progress_panel(sc);
    const ImGuiStyle &st = ImGui::GetStyle();
    const int n = changes();
    char custom[64];
    snprintf(custom, sizeof custom, n ? "Customize (%d changed)###custom" : "Customize###custom", n);
    const float fw = ImGui::GetContentRegionAvail().x, cw = 290 * sc;
    ImGui::BeginDisabled(!blocked.empty());
    if (primary("Create my game", ImVec2(fw - cw - st.ItemSpacing.x, ImGui::GetFrameHeight() * 1.45f))) create_game();
    ImGui::EndDisabled();
    ImGui::SameLine();
    if (ImGui::Button(custom, ImVec2(cw, ImGui::GetFrameHeight() * 1.45f))) g_r.view = CUSTOMIZE, g_r.focus_first = true;
    if (!blocked.empty()) small_text(blocked, PAL_WARN_V4);
    else if (!g_r.error.empty()) {
        small_text(g_r.error, PAL_ERR_V4);
        if (!g_r.detail.empty() && ImGui::IsItemHovered()) ImGui::SetTooltip("%s", g_r.detail.c_str());
    } else if (!have_app())
        small_text("Your normal game and its saves are not touched. The first game takes a few minutes: it downloads the randomizer (about 100 MB, 3 GB free space needed) and builds your game.");
    else small_text(in_game() ? "Makes the game now. Start it from the start screen later." : "Your normal game and its saves are not touched. A new game takes a few minutes.");

    // the same world as someone else: below the main button, for those who look for it
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_DIM_V4, "Same world as a friend?");
    ImGui::SameLine();
    if (ImGui::Button("Paste their code")) {
        if (g_r.schema_ok) paste_code();
        else {  // (what a code means is in the generator's lists: under 1 MB, fetched now)
            char why[200];
            rando_install_clear();
            if (rando_lists_start(g_r.root.c_str(), why, sizeof why)) g_r.paste_wait = true, note("Reading the code...");
            else note(why);
        }
    }
    if (ImGui::IsItemHovered()) ImGui::SetTooltip("They press More > Copy code for a friend on their game and send it to you.\nCopy it, then press this.");
    ImGui::SameLine();
    ImGui::TextColored(PAL_DIM_V4, "or type a seed");
    ImGui::SameLine();
    const float clear = g_r.cfg.seed[0] ? btn_w("Clear") + st.ItemSpacing.x : 0;
    ImGui::SetNextItemWidth(std::max(120 * sc, ImGui::GetContentRegionAvail().x - clear));
    if (ui_input_text("##seed", g_r.cfg.seed, sizeof g_r.cfg.seed, 0, "Empty: a new world every time", "Seed")) save_cfg();
    if (ImGui::IsItemHovered())
        ImGui::SetTooltip("A seed is a word the world is made from.\nThe same seed and the same settings always make the same world.");
    if (g_r.cfg.seed[0]) {
        ImGui::SameLine();
        if (ImGui::Button("Clear")) g_r.cfg.seed[0] = 0, save_cfg();
    }
}

static void kept_games(const ModsSnapshot &snap, float sc) {
    if (g_r.kept.empty()) return;
    ImGui::Dummy(ImVec2(0, 4 * sc));
    text_at("Your games", ImGui::GetFontSize(), PAL_TEXT_V4);
    const float fs = ImGui::GetFontSize(), ss = small_size(), fh = ImGui::GetFrameHeight(), gap = ImGui::GetStyle().ItemSpacing.x;
    const ModsUiItem *on_mod = code_mod(snap);
    const char *on_text = in_game() ? "Playing" : "Selected";
    for (size_t i = 0; i < g_r.kept.size(); i++) {
        const Kept k = g_r.kept[i];
        const bool on = on_mod && k.dir == on_mod->title;
        ImGui::PushID(k.dir.c_str());
        const ImVec2 p = ImGui::GetCursorScreenPos();
        const float w = ImGui::GetContentRegionAvail().x, h = std::max(fs + ss + 12 * sc, fh + 8 * sc);
        ImDrawList *dl = ImGui::GetWindowDrawList();
        dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), on ? PAL_ACCENT_A(36) : PAL_WHITE_A(8), 7 * sc);
        const float bw = btn_w("Switch to this"), mw = btn_w("More"), room = w - bw - mw - gap * 3 - 14 * sc;
        dl->AddText(ImVec2(p.x + 14 * sc, p.y + 5 * sc), PAL_TEXT, fit(k.title, fs, room).c_str());
        dl->AddText(ImGui::GetFont(), ss, ImVec2(p.x + 14 * sc, p.y + 6 * sc + fs), PAL_DIM, fit(k.sub, ss, room).c_str());
        ImGui::SetCursorScreenPos(ImVec2(p.x + w - bw - mw - gap * 2, p.y + (h - fh) * 0.5f));
        if (on) {
            dl->AddText(ImVec2(p.x + w - mw - gap * 2 - ImGui::CalcTextSize(on_text).x - 12 * sc, p.y + (h - fs) * 0.5f), PAL_OK, on_text);
            ImGui::Dummy(ImVec2(bw, fh));
        } else {
            ImGui::BeginDisabled(g_r.flow != FLOW_IDLE || in_game());
            if (ImGui::Button("Switch to this")) install_kept(k.dir);
            ImGui::EndDisabled();
            if (in_game() && ImGui::IsItemHovered(ImGuiHoveredFlags_AllowWhenDisabled)) ImGui::SetTooltip("Quit to the start screen first.");
        }
        ImGui::SameLine();
        if (ImGui::Button("More")) ImGui::OpenPopup("##more");
        if (ImGui::BeginPopup("##more")) {
            const std::string own = rando_path("seeds/" + k.dir) + "/skywardrecomp.txt";
            const bool known = g_r.schema_ok && is_there(own);
            if (ImGui::Selectable("Copy code for a friend", false, known ? 0 : ImGuiSelectableFlags_Disabled)) {
                RandoConfig c = {};
                if (rando_config_load(own.c_str(), &g_r.schema, &c)) copy_code(c), note("Copied. A friend pastes it on their Randomizer page.");
                rando_config_free(&c);
            }
            if (ImGui::Selectable("Use its settings again", false, known ? 0 : ImGuiSelectableFlags_Disabled)) {
                RandoConfig c = {};
                if (rando_config_load(own.c_str(), &g_r.schema, &c)) c.seed[0] = 0, take_config(&c, "Settings taken. The next game gets a new seed.");
                rando_config_free(&c);
            }
            const std::string log = spoiler_of(k.dir);
            if (ImGui::Selectable("Open the spoiler log (where everything is)", false, log.empty() ? ImGuiSelectableFlags_Disabled : 0)) SDL_OpenURL(("file:///" + log).c_str());
            ImGui::Separator();
            if (ImGui::Selectable("Delete...", false, on ? ImGuiSelectableFlags_Disabled : 0)) g_r.del = k.dir, g_r.ask_delete = true;
            ImGui::EndPopup();
        }
        ImGui::SetCursorScreenPos(ImVec2(p.x, p.y + h));
        ImGui::Dummy(ImVec2(w, 0));
        ImGui::PopID();
    }
}

static std::string blocked_reason(void) {  // why no game can be made here, "" when one can
    if (!rando_supported()) return "The randomizer has no version for this device. Make a game on a PC and add its folder on the Mods page.";
    if (g_r.root.empty() || !is_there(g_r.root + "/extracted/exefs/main")) return "Set up your game first (Game > Game Files), then come back.";
    return "";
}

static void home(float sc) {
    static ModsSnapshot snap;
    mods_manager_snapshot(&snap);
    if (ImGui::GetTime() - g_r.kept_at > 2) load_kept();
    const std::string blocked = blocked_reason();

    if (const ModsUiItem *on = code_mod(snap)) {  // a randomized game is on: say so, with the way back
        const ImVec2 p = ImGui::GetCursorScreenPos();
        const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetFrameHeight() + 14 * sc, fs = ImGui::GetFontSize();
        ImDrawList *dl = ImGui::GetWindowDrawList();
        dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_A(PAL_OK, 34), 7 * sc);
        const float gap = ImGui::GetStyle().ItemSpacing.x, pw = in_game() ? 0 : btn_w("Play") + 28 * sc;
        const float bw = btn_w("Use the normal game") + (pw > 0 ? pw + gap : 0);
        const std::string s = (in_game() ? "Playing: " : "Selected: ") + kept_of(on->title).title + "  (has its own saves)";
        dl->AddText(ImVec2(p.x + 14 * sc, p.y + (h - fs) * 0.5f), PAL_TEXT, fit(s, fs, w - bw - 40 * sc).c_str());
        ImGui::SetCursorScreenPos(ImVec2(p.x + w - bw - 8 * sc, p.y + 7 * sc));
        ImGui::BeginDisabled(in_game() || g_r.flow != FLOW_IDLE);
        if (pw > 0) {
            if (primary("Play", ImVec2(pw, 0)) && !launcher_request_play()) note("Not ready yet: the game code has to be built first (Game > Game Files > Rebuild game code).");
            ImGui::SameLine();
        }
        if (ImGui::Button("Use the normal game")) back_to_normal(*on);
        ImGui::EndDisabled();
        if (in_game() && ImGui::IsItemHovered(ImGuiHoveredFlags_AllowWhenDisabled)) ImGui::SetTooltip("Quit to the start screen first.");
        ImGui::SetCursorScreenPos(ImVec2(p.x, p.y + h));
        ImGui::Dummy(ImVec2(w, 0));
    }

    if (g_r.flow != FLOW_IDLE) {  // (nothing to choose while a game is being made)
        create_area(sc, blocked);
        kept_games(snap, sc);
        return;
    }
    text_at("New game style. A randomizer hides every item in a new place, so you explore the game in a new order.", ImGui::GetFontSize(), PAL_TEXT_V4);
    style_cards(sc);
    if (!g_r.saved.empty()) {  // the player's own styles
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(PAL_DIM_V4, "Yours");
        const float right = ImGui::GetWindowPos().x + ImGui::GetContentRegionMax().x;
        for (const std::string &s : std::vector<std::string>(g_r.saved)) {
            ImGui::SameLine();
            if (ImGui::GetCursorScreenPos().x + btn_w(s.c_str()) > right) ImGui::NewLine();
            ImGui::PushID(s.c_str());
            if (chip(s.c_str(), s == g_r.cfg.preset)) pick_style(s);
            ImGui::PopID();
        }
    }
    create_area(sc, blocked);
    kept_games(snap, sc);
    ImGui::Dummy(ImVec2(0, 4 * sc));
    if (ImGui::Button("Advanced tools")) g_r.view = TOOLS;
    ImGui::SameLine();
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_DIM_V4, "Randomizer updates, multiworld with friends, other ways to play");
}

// ------------------------------------------------------------------ customize
static const char *const basics[] = {  // what changes a game the most, in the order a player thinks of it
    "required_dungeons", "item_pool", "starting_sword", "starting_hearts", "small_keys", "boss_keys", "goddess_chest_shuffle",
    "rupee_shuffle", "beedle_shop_shuffle", "randomize_dungeon_entrances", "damage_multiplier", "trap_mode", "randomize_music",
};
// The basics in plain words (the generator's own text, exact but written for people who know randomizers, is in the other lists).
static const char *plain_help(const char *name) {
    static const char *const h[][2] = {
        {"required_dungeons", "How many dungeons you have to finish. The others are optional."},
        {"item_pool", "How many copies of the useful items are hidden. More copies: an easier game."},
        {"starting_sword", "The sword you begin with. A better one makes the start easier."},
        {"starting_hearts", "How many hearts you begin with. The original game gives you 6."},
        {"small_keys", "Where a dungeon's small keys can be found. The farther from their dungeon, the harder."},
        {"boss_keys", "Where the boss keys can be found. The farther from their dungeon, the harder."},
        {"goddess_chest_shuffle", "On: the goddess chests in the sky can hold items you need. More to look for."},
        {"rupee_shuffle", "Rupees lying around can become other items. Beginner adds a few easy ones, Advanced every one."},
        {"beedle_shop_shuffle", "What Beedle sells in his airshop: the usual, only small things, or anything."},
        {"randomize_dungeon_entrances", "On: a dungeon's door can lead into another dungeon."},
        {"damage_multiplier", "How hard enemies hit. 1 is the original game, 2 is double, 0 means you can't be hurt."},
        {"trap_mode", "Some items turn out to be traps when you pick them up."},
        {"randomize_music", "Plays the game's music in other places."},
    };
    for (const auto &e : h)
        if (!strcmp(e[0], name)) return e[1];
    return NULL;
}
static std::string tab_name(int t) {
    static const char *const n[] = {"Shuffled items", "Dungeons & keys", "Entrances", "Starting gear", "Difficulty", "Hints",
                                    "Shortcuts", "Look & sound", "Expert tricks", "Other"};
    return t == TAB_BASICS ? "The basics" : t == TAB_SKIP ? "Skipped places" : n[t];
}
static const char *tab_help(int t) {
    switch (t) {
    case TAB_BASICS: return "The choices that change a game the most. Everything else is in the lists on the left.";
    case TAB_SKIP: return "Every place that gives an item: chests, quests, shops. A skipped place never holds anything you need, so you can pass it by. Long quests are skipped already.";
    case RANDO_CAT_START: return "What you have when the game begins.";
    case RANDO_CAT_TRICKS: return "Only switch on what you can do: the game may then need that trick to be finished.";
    case RANDO_CAT_ENTRANCES: return "Doors lead somewhere else. Leave this off for a first game.";
    case RANDO_CAT_LOOKS: return "Changes nothing about where things are.";
    default: return NULL;
    }
}

// A row: the name and a line of help on the left, the control's place on the right. row_end closes it.
static struct { ImVec2 at; float w, h; } g_row;
static void row_begin(const std::string &label, const std::string &help, float control, bool changed, float sc) {
    const float w = ImGui::GetContentRegionAvail().x, room = w - control - 24 * sc, fs = ImGui::GetFontSize(), ss = small_size();
    g_row.at = ImGui::GetCursorScreenPos(), g_row.w = w;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const float pad = 8 * sc, lh = text_size(label, fs, room).y, hh = help.empty() ? 0 : text_size(help, ss, room).y + 2 * sc;
    g_row.h = std::max(lh + hh, ImGui::GetFrameHeight()) + pad * 2;
    if (changed) dl->AddRectFilled(ImVec2(g_row.at.x - 8 * sc, g_row.at.y + pad), ImVec2(g_row.at.x - 4 * sc, g_row.at.y + g_row.h - pad), PAL_ACCENT, 2 * sc);
    const float ty = help.empty() ? g_row.at.y + (g_row.h - lh) * 0.5f : g_row.at.y + pad;
    dl->AddText(ImGui::GetFont(), fs, ImVec2(g_row.at.x, ty), PAL_TEXT, label.c_str(), NULL, room);
    if (!help.empty()) dl->AddText(ImGui::GetFont(), ss, ImVec2(g_row.at.x, ty + lh + 2 * sc), PAL_DIM, help.c_str(), NULL, room);
    dl->AddLine(ImVec2(g_row.at.x, g_row.at.y + g_row.h), ImVec2(g_row.at.x + w, g_row.at.y + g_row.h), PAL_WHITE_A(18));
    ImGui::SetCursorScreenPos(ImVec2(g_row.at.x + w - control, g_row.at.y + (g_row.h - ImGui::GetFrameHeight()) * 0.5f));
}
static void row_end(void) {
    ImGui::SetCursorScreenPos(ImVec2(g_row.at.x, g_row.at.y + g_row.h));
    ImGui::Dummy(ImVec2(g_row.w, 0));
}
// "-  3  +": true when it changed
static bool stepper(int *v, int lo, int hi, float w, const char *text) {
    const float fh = ImGui::GetFrameHeight();
    bool hit = false;
    ImGui::PushItemFlag(ImGuiItemFlags_ButtonRepeat, true);
    ImGui::BeginDisabled(*v <= lo && *v != RANDO_RANDOM);
    if (ImGui::Button("-", ImVec2(fh, fh))) *v = *v == RANDO_RANDOM ? hi : std::max(lo, *v - 1), hit = true;
    ImGui::EndDisabled();
    ImGui::SameLine(0, 0);
    const ImVec2 p = ImGui::GetCursorScreenPos(), ts = ImGui::CalcTextSize(text);
    const float mid = w - fh * 2;
    ImGui::GetWindowDrawList()->AddText(ImVec2(p.x + (mid - ts.x) * 0.5f, p.y + (fh - ts.y) * 0.5f), PAL_TEXT, text);
    ImGui::Dummy(ImVec2(mid, fh));
    ImGui::SameLine(0, 0);
    ImGui::BeginDisabled(*v >= hi);
    if (ImGui::Button("+", ImVec2(fh, fh))) *v = std::min(hi, *v == RANDO_RANDOM ? lo : *v + 1), hit = true;
    ImGui::EndDisabled();
    ImGui::PopItemFlag();
    return hit;
}

static void setting_row(int i, float sc, bool plain = false) {
    const RandoSetting &s = g_r.schema.s[i];
    int &v = g_r.cfg.choice[i];
    const bool can = rando_can_random(&s);
    const float cw = 290 * sc, gap = 4 * sc;
    std::string help = v == RANDO_RANDOM ? "The randomizer picks. You find out while playing." : "";
    if (v != RANDO_RANDOM) {
        const char *h = s.range ? s.o[0].help : s.o[v].help;
        help = h ? h : "";
        if (const char *p = plain ? plain_help(s.name) : NULL) help = p;
    }
    ImGui::PushID(s.name);
    row_begin(s.label, help, cw, v != g_r.base.choice[i], sc);
    bool hit = false;
    if (s.range) {
        char t[16];
        snprintf(t, sizeof t, "%d", v);
        const float rw = can ? btn_w("Random") : 0;
        hit = stepper(&v, s.lo, s.hi, cw - (can ? rw + gap : 0), v == RANDO_RANDOM ? "?" : t);
        if (can) {
            ImGui::SameLine(0, gap);
            if (chip("Random", v == RANDO_RANDOM)) v = v == RANDO_RANDOM ? s.def : RANDO_RANDOM, hit = true;
        }
    } else if (s.n == 2 && !strcmp(s.o[0].key, "off") && !strcmp(s.o[1].key, "on")) {
        const float rw = btn_w("Random"), bw = (cw - rw - gap * 2) * 0.5f;
        if (chip("Off", v == 0, ImVec2(bw, 0))) v = 0, hit = true;
        ImGui::SameLine(0, gap);
        if (chip("On", v == 1, ImVec2(bw, 0))) v = 1, hit = true;
        ImGui::SameLine(0, gap);
        if (chip("Random", v == RANDO_RANDOM)) v = RANDO_RANDOM, hit = true;
    } else {
        ImGui::SetNextItemWidth(cw);
        if (ImGui::BeginCombo("##pick", v == RANDO_RANDOM ? "Random" : s.o[v].label, ImGuiComboFlags_HeightLarge)) {
            for (int k = 0; k < s.n; k++) {
                if (ImGui::Selectable(s.o[k].label, v == k)) v = k, hit = true;
                if (v == k) ImGui::SetItemDefaultFocus();
                if (s.o[k].help && ImGui::IsItemHovered()) {
                    ImGui::SetNextWindowSize(ImVec2(420 * sc, 0));
                    if (ImGui::BeginTooltip()) {
                        ImGui::TextWrapped("%s", s.o[k].help);
                        ImGui::EndTooltip();
                    }
                }
            }
            if (can && ImGui::Selectable("Random", v == RANDO_RANDOM)) v = RANDO_RANDOM, hit = true;
            ImGui::EndCombo();
        }
    }
    row_end();
    ImGui::PopID();
    if (hit) save_cfg();
}

static void item_rows(const char *search, float sc) {
    const char *group = "";
    for (int i = 0; i < RANDO_ITEMS_N; i++) {
        const RandoItem &it = rando_items[i];
        if (!contains(it.name, search)) continue;
        if (strcmp(group, it.group)) {
            group = it.group;
            ImGui::Dummy(ImVec2(0, 4 * sc));
            small_text(std::string("Start with: ") + it.group, PAL_ACCENT_V4);
        }
        ImGui::PushID(it.name);
        row_begin(it.name, "", 170 * sc, g_r.cfg.start[i] != g_r.base.start[i], sc);
        char t[24];
        if (it.max > 1) snprintf(t, sizeof t, "%d of %d", g_r.cfg.start[i], it.max);
        else snprintf(t, sizeof t, "%s", g_r.cfg.start[i] ? "Yes" : "No");
        if (stepper(&g_r.cfg.start[i], 0, it.max, 170 * sc, t)) save_cfg();
        row_end();
        ImGui::PopID();
    }
}

static void set_skip(const char *name, bool skip) {
    if (skip) rando_names_add(&g_r.cfg.skip, name);
    else rando_names_remove(&g_r.cfg.skip, name);
}
static void skip_rows(const char *search, float sc) {
    if (!g_r.places_ok) return small_text("Getting the list of places...");
    // the checks by region ("Bazaar - Gondo's ..."), the regions in the order of the list
    struct Region { std::string name; std::vector<int> at; int skipped; };
    static std::vector<Region> regions;
    static const char *const *built_for;
    if (built_for != g_r.places.v) {
        built_for = g_r.places.v;
        regions.clear();
        for (int i = 0; i < g_r.places.n; i++) {
            const char *n = g_r.places.v[i], *d = strstr(n, " - ");
            const std::string r = d ? std::string(n, d) : "Other";
            auto it = std::find_if(regions.begin(), regions.end(), [&](const Region &x) { return x.name == r; });
            if (it == regions.end()) regions.push_back({r, {}, 0}), it = regions.end() - 1;
            it->at.push_back(i);
        }
    }
    for (Region &r : regions) {
        std::vector<int> shown;
        r.skipped = 0;
        for (int i : r.at) {
            if (rando_names_find(&g_r.cfg.skip, g_r.places.v[i]) >= 0) r.skipped++;
            if (contains(g_r.places.v[i], search)) shown.push_back(i);
        }
        if (shown.empty()) continue;
        ImGui::PushID(r.name.c_str());
        char head[160];
        snprintf(head, sizeof head, "%s   %d of %d skipped###r", r.name.c_str(), r.skipped, (int)r.at.size());
        if (*search) ImGui::SetNextItemOpen(true);
        const float bw = btn_w("Include all here");
        const bool all = r.skipped == (int)r.at.size();
        const bool open = ImGui::TreeNodeEx(head, ImGuiTreeNodeFlags_FramePadding | ImGuiTreeNodeFlags_AllowOverlap | ImGuiTreeNodeFlags_SpanAvailWidth | ImGuiTreeNodeFlags_NoTreePushOnOpen);
        ImGui::SameLine();
        align_right(bw);
        if (ImGui::Button(all ? "Include all here###all" : "Skip all here###all", ImVec2(bw, 0))) {
            for (int i : r.at) set_skip(g_r.places.v[i], !all);
            save_cfg();
        }
        for (int i : open ? shown : std::vector<int>()) {
            const char *full = g_r.places.v[i], *d = strstr(full, " - ");
            bool on = rando_names_find(&g_r.cfg.skip, full) < 0;
            ImGui::PushID(i);
            ImGui::SetCursorPosX(ImGui::GetCursorPosX() + 26 * sc);
            if (ImGui::Checkbox(d ? d + 3 : full, &on)) set_skip(full, !on), save_cfg();
            ImGui::PopID();
        }
        ImGui::PopID();
    }
}

static int tab_changes(int t) {
    int n = 0;
    if (t == TAB_SKIP) return !rando_skip_same(&g_r.cfg.skip, &g_r.base.skip);
    if (t == TAB_BASICS) {
        for (const char *b : basics)
            if (int i = rando_schema_find(&g_r.schema, b); i >= 0) n += g_r.cfg.choice[i] != g_r.base.choice[i];
        return n + (g_r.cfg.spoiler != g_r.base.spoiler);
    }
    for (int i = 0; i < g_r.schema.n; i++) n += rando_category(&g_r.schema, i) == t && g_r.cfg.choice[i] != g_r.base.choice[i];
    for (int i = 0; t == RANDO_CAT_START && i < RANDO_ITEMS_N; i++) n += g_r.cfg.start[i] != g_r.base.start[i];
    return n;
}

static void customize(float sc) {
    // the lists are under 1 MB: the settings list is needed to show anything, the checks list only for that tab
    RandoStatus st;
    rando_install_status(&st);
    if (!g_r.schema_ok || !g_r.places_ok) {
        if (!g_r.lists_asked && st.state != RANDO_WORKING && rando_supported()) {
            char why[200];
            g_r.lists_asked = true;
            rando_install_clear();
            rando_lists_start(g_r.root.c_str(), why, sizeof why);
        }
        rando_install_status(&st);
    }
    if (g_r.lists_asked && st.state == RANDO_DONE) rando_install_clear(), g_r.lists_asked = false;
    if (!g_r.schema_ok) {
        if (ImGui::Button("< Back")) g_r.view = HOME;
        if (st.state == RANDO_FAILED) {
            small_text("The list of settings couldn't be downloaded. Check the internet connection.", PAL_ERR_V4);
            if (ImGui::Button("Try again")) g_r.lists_asked = false;
        } else small_text("Getting the list of settings...", PAL_TEXT2_V4);
        return;
    }
    // ---- the head: back, what this is based on, what can be done with it
    const int n = changes();
    if (ImGui::Button("< Back")) g_r.view = HOME;
    ImGui::SameLine();
    ImGui::AlignTextToFramePadding();
    const std::string title = "Customizing: " + style_name(g_r.cfg.preset) + (n ? "  +  " + std::to_string(n) + (n == 1 ? " change" : " changes") : "");
    ImGui::TextColored(PAL_TEXT_V4, "%s", title.c_str());
    ImGui::SameLine();
    const float gap = ImGui::GetStyle().ItemSpacing.x;
    align_right(btn_w("Undo changes") + btn_w("Save as style") + btn_w("Share") + gap * 2);
    ImGui::BeginDisabled(!n);
    if (ImGui::Button("Undo changes")) pick_style(g_r.cfg.preset);
    ImGui::EndDisabled();
    ImGui::SameLine();
    if (ImGui::Button("Save as style")) g_r.ask_save = true, snprintf(g_r.save_name, sizeof g_r.save_name, "%s", is_saved(g_r.cfg.preset) ? g_r.cfg.preset : "");
    ImGui::SameLine();
    if (ImGui::Button("Share")) ImGui::OpenPopup("##share");
    if (ImGui::BeginPopup("##share")) {
        if (ImGui::Selectable("Copy these settings as a code")) copy_code(g_r.cfg), note(g_r.cfg.seed[0] ? "Copied, with the seed." : "Copied. Without a seed: a friend gets the same rules, another world.");
        if (ImGui::Selectable("Paste a code")) paste_code();
        if (ImGui::Selectable("Read a randomizer settings file...")) {
            static const SDL_DialogFileFilter types[] = {{"sshd-rando settings (yaml)", "yaml;yml"}};
            SDL_ShowOpenFileDialog(picked_file, NULL, ui_window(), types, 1, NULL, false);
        }
        if (is_saved(g_r.cfg.preset)) {
            ImGui::Separator();
            if (ImGui::Selectable("Delete this saved style")) {
                remove(style_file(g_r.cfg.preset).c_str());
                g_r.cfg.preset[0] = 0;
                load_saved(), load_base(), save_cfg();
            }
        }
        ImGui::EndPopup();
    }

    // ---- subjects on the left, their rows on the right
    const float side = 215 * sc, foot = ImGui::GetFrameHeight() * 1.25f, body = -(foot + ImGui::GetStyle().ItemSpacing.y);
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_CLEAR_V4);
    ImGui::BeginChild("##subjects", ImVec2(side, body), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    ImGui::SetNextItemWidth(-FLT_MIN);
    ui_input_text("##find", g_r.search, sizeof g_r.search, 0, "Find a setting", "Find a setting");
    ImGui::PushStyleVar(ImGuiStyleVar_ButtonTextAlign, ImVec2(0, 0.5f));
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(gap, 3 * sc));
    ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(12 * sc, 3 * sc));  // (all of them in sight on a small window)
    int others = 0;
    for (int i = 0; i < g_r.schema.n; i++) others += rando_category(&g_r.schema, i) == RANDO_CAT_OTHER;
    for (int t = TAB_BASICS; t <= TAB_SKIP; t++) {
        if (t == RANDO_CAT_OTHER && !others) continue;
        const int c = tab_changes(t);
        const std::string l = tab_name(t) + "###t" + std::to_string(t);
        const ImVec2 p = ImGui::GetCursorScreenPos();
        const bool on = g_r.tab == t && !g_r.search[0];
        if (chip(l.c_str(), on, ImVec2(-FLT_MIN, 0))) g_r.tab = t, g_r.search[0] = 0;
        if (g_r.focus_first && t == g_r.tab) ImGui::SetKeyboardFocusHere(-1), g_r.focus_first = false;
        if (c) ImGui::GetWindowDrawList()->AddCircleFilled(ImVec2(p.x + ImGui::GetItemRectSize().x - 12 * sc, p.y + ImGui::GetFrameHeight() * 0.5f), 4 * sc, on ? PAL_NAVY : PAL_ACCENT);
    }
    ImGui::PopStyleVar(3);
    ImGui::EndChild();
    ImGui::SameLine(0, 18 * sc);
    ImGui::BeginChild("##settings", ImVec2(0, body), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    static int shown_tab = -2;
    if (shown_tab != g_r.tab) shown_tab = g_r.tab, ImGui::SetScrollY(0);
    ImGui::Indent(10 * sc);
    if (g_r.search[0]) {
        int hits = 0;
        for (int c = 0; c < RANDO_CATS_N; c++) {  // the settings by subject, so a result says where it belongs
            bool head = false;
            for (int i = 0; i < g_r.schema.n; i++) {
                const RandoSetting &s = g_r.schema.s[i];
                if (rando_category(&g_r.schema, i) != c) continue;
                bool found = contains(s.label, g_r.search);
                for (int k = 0; k < s.n && !found; k++) found = s.o[k].help && contains(s.o[k].help, g_r.search);
                if (!found) continue;
                if (!head) head = true, small_text(tab_name(c), PAL_ACCENT_V4);
                setting_row(i, sc), hits++;
            }
        }
        for (int i = 0; i < RANDO_ITEMS_N; i++) hits += contains(rando_items[i].name, g_r.search);
        item_rows(g_r.search, sc);
        int places = 0;
        for (int i = 0; i < g_r.places.n && strlen(g_r.search) > 2; i++) places += contains(g_r.places.v[i], g_r.search);
        if (places) {
            ImGui::Dummy(ImVec2(0, 6 * sc));
            small_text(tab_name(TAB_SKIP), PAL_ACCENT_V4);
            skip_rows(g_r.search, sc);
        }
        if (!hits && !places) small_text(std::string("Nothing matches \"") + g_r.search + "\".");
    } else {
        if (const char *h = tab_help(g_r.tab)) small_text(h);
        if (g_r.tab == TAB_SKIP) skip_rows("", sc);
        else if (g_r.tab == TAB_BASICS) {
            for (const char *b : basics)
                if (int i = rando_schema_find(&g_r.schema, b); i >= 0) setting_row(i, sc, true);
            row_begin("Spoiler log", "A text file that says where everything is, for when you are stuck. Off for a race.", 290 * sc, g_r.cfg.spoiler != g_r.base.spoiler, sc);
            ImGui::PushID("spoiler");
            if (chip("Off", !g_r.cfg.spoiler, ImVec2(143 * sc, 0))) g_r.cfg.spoiler = false, save_cfg();
            ImGui::SameLine(0, 4 * sc);
            if (chip("On", g_r.cfg.spoiler, ImVec2(143 * sc, 0))) g_r.cfg.spoiler = true, save_cfg();
            ImGui::PopID();
            row_end();
        } else {
            for (int i = 0; i < g_r.schema.n; i++)
                if (rando_category(&g_r.schema, i) == g_r.tab) setting_row(i, sc);
            if (g_r.tab == RANDO_CAT_START) item_rows("", sc);
        }
    }
    ImGui::Unindent(10 * sc);
    ImGui::EndChild();
    ImGui::PopStyleColor();

    // ---- the way on, always in sight: no need to go back to use what was just changed
    const std::string blocked = g_r.flow != FLOW_IDLE ? "A game is being made." : blocked_reason();
    const float bw = 330 * sc;
    const ImVec2 at = ImGui::GetCursorScreenPos();
    const std::string kept = blocked.empty() ? "Your changes are kept automatically." : blocked;
    const float room = ImGui::GetContentRegionAvail().x - bw - 12 * sc;
    ImGui::GetWindowDrawList()->AddText(ImGui::GetFont(), small_size(), ImVec2(at.x, at.y + (foot - small_size()) * 0.5f), PAL_DIM, fit(kept, small_size(), room).c_str());
    ImGui::SetCursorScreenPos(ImVec2(at.x + ImGui::GetContentRegionAvail().x - bw, at.y));
    ImGui::BeginDisabled(!blocked.empty());
    if (primary("Create my game", ImVec2(bw, foot))) g_r.view = HOME, create_game();
    ImGui::EndDisabled();
}

// ------------------------------------------------------------------ more tools: the randomizer itself, the Archipelago bridge, links
static bool g_tools_details;  // Advanced tools: the port, code and memory ranges shown
static void tools(float scale) {
    bool &show_details = g_tools_details;
    opt_begin("##rando_tools", scale);
    if (opt_button("Back", "Back to the randomizer.")) g_r.view = HOME;
    opt_section("Randomizer program");
    RandoStatus inst;
    rando_install_status(&inst);
    const bool app = have_app();
    const std::string ver = app_version();
    opt_status("sshd-rando", !app ? "Not downloaded" : ver.empty() ? "Installed" : ver.c_str(),
               "The program that shuffles the items (sshd-rando). It runs on your own game files and sends nothing anywhere.");
    if (inst.state == RANDO_WORKING) {
        opt_status("Working", inst.step, "Downloads the program and its lists.");
        if (g_r.flow == FLOW_IDLE && opt_button("Cancel download", "Stops it. What is already there stays.")) rando_install_cancel();
    } else {
        if (inst.state == RANDO_FAILED) {
            opt_warn_next();
            opt_status("The download failed", inst.error, "Check the internet connection and try again.");
        }
        if (!rando_supported()) opt_disable_next("No version for this device");
        else if (g_r.flow != FLOW_IDLE) opt_disable_next("A game is being made");
        if (opt_button(app ? "Update the randomizer" : "Download the randomizer",
                       "Gets the latest version for this system (about 100 MB). Codes from friends need the same version.")) {
            char why[300];
            rando_install_clear();
            if (!rando_install_start(g_r.root.c_str(), why, sizeof why)) note(why);
        }
    }
    if (opt_button("Open its folder", "The program, the games it made and its log (generate.log).")) {
        mkdir((g_r.root + "/randomizer").c_str(), 0755);
        SDL_OpenURL(("file:///" + g_r.root + "/randomizer").c_str());
    }
    if (opt_button("Open sshd-rando's page", "The randomizer's own page, with its guides. Opens in your browser.")) SDL_OpenURL(SSHD_RANDO_URL);

    opt_section("Play with friends (Archipelago)");
    opt_status("How it works", "Archipelago",
               "One shared world with friends, across other games, through the Archipelago program. It needs Archipelago and its "
               "Skyward Sword HD world on this PC; this page only opens the connection to it.");
    if (opt_toggle("Archipelago connection", &g_settings.bridge, false,
                   "Lets the Archipelago program on this PC talk to the game while it runs. Only this PC can connect, and it needs "
                   "the connection details below."))
        settings_save();
    if (g_settings.bridge) {
        const char *status = !bridge_listening() ? "Starting" : bridge_has_client() ? "Connected" : "Waiting for the program";
        opt_status("Status", status, "Waiting: the connection is open; start the Archipelago program on this PC.");
        opt_toggle("Show connection details", &show_details, false,
                   "The port, the code and the memory ranges, for setting up the Archipelago program. Not needed to just turn the connection on.");
        if (show_details) {
            static char port[16], ranges[48];
            snprintf(port, sizeof port, "%d", g_settings.bridge_port);
            opt_status("Port number", port, "The number the Archipelago program connects to on this PC (127.0.0.1). Change bridge_port in skywardrecomp.ini for another.");
            opt_status("Code", bridge_listening() ? bridge_token() : "Starting",
                       "The word the program must say first. A new one every time the game starts.");
            snprintf(ranges, sizeof ranges, "%d", bridge_ranges());
            opt_status("Memory ranges", ranges,
                       "What the program may read or write, listed in bridge.txt in the data folder. 0 means nothing can be read yet; the "
                       "Archipelago world's instructions say what to put in it (see docs/bridge.md).");
        }
    }
    if (opt_button("Open Archipelago's page", "The Archipelago world for Skyward Sword HD. Opens its GitHub page in your browser."))
        SDL_OpenURL(AP_WORLD_URL);

    opt_section("Other ways to play");
    opt_status("A game from another patcher", "Mods page",
               "A folder with exefs and romfs made by another randomizer's own patcher installs on the Mods page (Add > From a folder). "
               "The start screen builds the game code once for it.");
    if (opt_button("Go to the Mods page", "Opens the Mods page, where another randomizer's game folder can be added."))
        shell_select(in_game() ? SHELL_IN_GAME : SHELL_LAUNCHER, "mods");
    opt_end();
}

// ------------------------------------------------------------------ dialogs
static bool dialog_cancel(void) {
    return !ui_text_busy() && (ImGui::IsKeyPressed(ImGuiKey_Escape, false) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false));
}
static void dialogs(float sc) {
    if (g_r.ask_save) ImGui::OpenPopup("##save_style"), g_r.ask_save = false;
    if (g_r.ask_delete) ImGui::OpenPopup("##delete_game"), g_r.ask_delete = false;
    const ImVec2 pad(24 * sc, 22 * sc);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, pad);
    ImGui::SetNextWindowSize(ImVec2(580 * sc, 0));
    if (ImGui::BeginPopupModal("##save_style", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize | ImGuiWindowFlags_AlwaysAutoResize)) {
        text_at("Save as your own style", ImGui::GetFontSize() * 1.1f, PAL_TEXT_V4);
        ImGui::SetNextItemWidth(-FLT_MIN);
        ui_input_text("##name", g_r.save_name, sizeof g_r.save_name, 0, "A name", "Name");
        std::string name;
        for (const char *c = g_r.save_name; *c; c++)
            if (isalnum((unsigned char)*c) || strchr(" -_", *c)) name += *c;
        while (!name.empty() && name.back() == ' ') name.pop_back();
        while (!name.empty() && name[0] == ' ') name.erase(0, 1);
        std::string low = name;
        for (char &c : low) c = (char)tolower((unsigned char)c);
        const bool taken = rando_preset_find(low.c_str()) != NULL;
        if (taken) small_text("That is the name of a built-in style.", PAL_WARN_V4);
        const float bw = (ImGui::GetContentRegionAvail().x - ImGui::GetStyle().ItemSpacing.x) * 0.5f;
        ImGui::BeginDisabled(name.empty() || taken);
        if (primary(is_saved(name) ? "Replace###save" : "Save###save", ImVec2(bw, 0))) {
            mkdir(rando_path("presets").c_str(), 0755);
            rando_copy(g_r.cfg.preset, sizeof g_r.cfg.preset, name.c_str());
            note(rando_config_save(style_file(name).c_str(), &g_r.schema, &g_r.cfg, false) ? "Saved. It is on the first page, under Yours." : "It couldn't be saved.");
            load_saved(), load_base(), save_cfg();
            ImGui::CloseCurrentPopup();
        }
        ImGui::EndDisabled();
        ImGui::SameLine();
        if (ImGui::Button("Cancel", ImVec2(bw, 0)) || dialog_cancel()) ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }
    ImGui::SetNextWindowSize(ImVec2(580 * sc, 0));
    if (ImGui::BeginPopupModal("##delete_game", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize | ImGuiWindowFlags_AlwaysAutoResize)) {
        text_at("Delete " + kept_of(g_r.del).title + "?", ImGui::GetFontSize() * 1.1f, PAL_TEXT_V4);
        small_text("The made game is deleted for good. Your saves of it stay.", PAL_TEXT2_V4);
        const float bw = (ImGui::GetContentRegionAvail().x - ImGui::GetStyle().ItemSpacing.x) * 0.5f;
        ImGui::PushStyleColor(ImGuiCol_Button, PAL_DANGER_SOFT_V4);
        if (ImGui::Button("Delete", ImVec2(bw, 0))) {
            if (!rando_seed_delete(g_r.root.c_str(), g_r.del.c_str())) note("It couldn't be deleted.");
            g_r.kept_at = -100;
            ImGui::CloseCurrentPopup();
        }
        ImGui::PopStyleColor();
        ImGui::SameLine();
        if (ImGui::Button("Keep it", ImVec2(bw, 0)) || dialog_cancel()) ImGui::CloseCurrentPopup();
        ImGui::SetItemDefaultFocus();
        ImGui::EndPopup();
    }
    ImGui::PopStyleVar();
}

// (test) LARECOMP_RANDO_SHOT=customize[:<tab>] | find:<text> | tools | tools:bridge | create | pick:<style> | play | off: what the page shows or does first
static void shot_hook(void) {
    static bool done;
    const char *s = getenv("LARECOMP_RANDO_SHOT");
    if (done || !s) return;
    if (!strcmp(s, "play")) {  // (once the start screen is ready: it may be building the game code)
        done = launcher_request_play();
        if (done) fprintf(stderr, "[rando] test: play asked\n");
        return;
    }
    done = true;
    if (!strncmp(s, "customize", 9)) g_r.view = CUSTOMIZE, g_r.tab = s[9] == ':' ? atoi(s + 10) : TAB_BASICS;
    if (!strncmp(s, "find:", 5)) g_r.view = CUSTOMIZE, rando_copy(g_r.search, sizeof g_r.search, s + 5);
    if (!strcmp(s, "tools")) g_r.view = TOOLS;
    if (!strncmp(s, "tools:", 6)) {  // tools:bridge: the Archipelago connection on, its details shown (in memory only)
        g_r.view = TOOLS;
        g_settings.bridge = true, g_tools_details = true;
    }
    if (!strncmp(s, "pick:", 5)) pick_style(s + 5);
    if (!strncmp(s, "create", 6)) {
        if (s[6] == ':') pick_style(s + 7);
        create_game();
    }
    if (!strcmp(s, "off")) {
        static ModsSnapshot snap;
        mods_manager_snapshot(&snap);
        if (const ModsUiItem *m = code_mod(snap)) back_to_normal(*m);
    }
}

extern "C" void randomizer_draw(float sc) {
    if (!g_r.cfg.preset[0] && !g_r.schema_ok) rando_copy(g_r.cfg.preset, sizeof g_r.cfg.preset, "beginner");
    load_page();
    shot_hook();
    take_picked();
    if (g_r.paste_wait) {
        RandoStatus st;
        rando_install_status(&st);
        if (g_r.schema_ok) g_r.paste_wait = false, paste_code();
        else if (st.state == RANDO_FAILED) g_r.paste_wait = false, note("The code couldn't be read: the list of settings didn't download. Check the internet connection.");
    }
    if (in_game()) randomizer_tick();  // (on the start screen its loop does this, whatever page is open)

    // B / Esc goes back a view before it closes the window
    if (g_r.view != HOME && !ImGui::IsPopupOpen("", ImGuiPopupFlags_AnyPopupId) && !ui_text_busy() &&
        (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false))) {
        g_r.view = HOME;
        shell_note_back();
    }
    if (g_r.view == TOOLS) return tools(sc);

    const float page_left = ImGui::GetCursorScreenPos().x;
    ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(12 * sc, 7 * sc));
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(9 * sc, 10 * sc));
    if (!g_r.note.empty() || g_r.has_undo) {  // one line on top for what just happened
        if (g_r.note_until && ImGui::GetTime() > g_r.note_until) g_r.note.clear(), g_r.has_undo = false;
        else if (g_r.has_undo && !g_r.note_until) g_r.note_until = ImGui::GetTime() + 8;
        const std::string line = g_r.note.empty() ? "Your changes were replaced." : g_r.note;
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(PAL_OK_V4, "%s", fit(line, ImGui::GetFontSize(), ImGui::GetContentRegionAvail().x - (g_r.has_undo ? btn_w("Bring them back") + 20 * sc : 0)).c_str());
        if (g_r.has_undo) {
            ImGui::SameLine();
            if (ImGui::Button("Bring them back")) {
                rando_config_copy(&g_r.schema, &g_r.cfg, &g_r.undo);
                g_r.has_undo = false, g_r.note.clear();
                load_base(), save_cfg();
            }
        }
    }
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_CLEAR_V4);
    ImGui::PushStyleColor(ImGuiCol_NavCursor, PAL_WHITE_V4);  // (the controller's cursor also shows on accent-filled buttons)
    ImGui::BeginChild("##rando_body", ImVec2(0, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    if (g_r.view == CUSTOMIZE) customize(sc);
    else home(sc);
    ImGui::EndChild();
    ImGui::PopStyleColor(2);
    dialogs(sc);
    ImGui::PopStyleVar(2);

    // Left moves between controls; only from the leftmost one it goes to the rail (shell.mm)
    const ImGuiContext &g = *ImGui::GetCurrentContext();
    if (g.NavWindow && g.NavId) {
        const ImRect r = ImGui::WindowRectRelToAbs(g.NavWindow, g.NavWindow->NavRectRel[ImGuiNavLayer_Main]);
        if (r.Min.x > page_left + 12 * sc) shell_page_takes_left();
    }
}
