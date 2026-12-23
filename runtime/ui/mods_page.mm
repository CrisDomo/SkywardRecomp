// The Mods page, shared by the start screen and the in-game menu: Discover (GameBanana as picture cards), a page per mod,
// the Linkle set, My Mods (what is installed, its order and its conflicts) and the downloads strip.
// It only draws: the network, the disk and the installs are runtime/mods/mods_manager.c's, on threads of their own, and
// this file reads a snapshot of them each frame.
#include <SDL3/SDL.h>
#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <algorithm>
#include <atomic>
#include <string>
#include <vector>
#include "imgui.h"
#include "imgui_internal.h"  // (the focused item's place: page_takes_left)
#include "mods.h"
#include "osk.h"  // (ui_text_busy)
#include "palette.h"
#include "shell.h"
#include "mods/arch_safe.h"
#include "mods/mods_catalog.h"
#include "mods/mods_install.h"
#include "mods/mods_manager.h"
extern "C" {
#include "nvn/texpack_packs.h"
#include "paths.h"
#include "platform.h"
SDL_Window *ui_window(void);
}
#ifdef _WIN32
#define mkdir(p, m) _mkdir(p)
#include <direct.h>
#endif

// ------------------------------------------------------------------ state
enum View { DISCOVER, MINE, MOD, LINKLE };
enum Sort { POPULAR, NEWEST, NAME };
enum Filter { ALL, ON, OFF, PROBLEMS };
struct Page {
    bool inited = false;
    int view = DISCOVER, back = DISCOVER;
    // Discover
    char search[96] = "";
    std::string cat;
    bool verified = false;  // only the mods the developer verified
    int sort = POPULAR;
    // one mod
    int mod = 0, file = 0, picture = 0;
    bool focus_action = false;  // the page just opened: a controller starts on its main button
    bool focus_back = false;    // and until that is there, on Back
    int return_to = 0;          // back in the grid: on the card the player came from
    // My Mods
    char mine_search[96] = "";
    int filter = ALL;
    std::string sel;
    ModsConflicts conf;
    uint64_t conf_sig = ~0ull;
    bool files_open = false;
    std::string remove_name;
    bool remove_ask = false, remove_delete = false;
    // downloads
    bool strip_open = false;
};
static Page g_pg;
static ModsSnapshot g_snap;  // this frame's copy (too large for a small thread's stack)

const char *mods_not_available() { return "Mods need network. Mods will appear here when available."; }
bool mods_note_pending() { return mods_manager_note_pending(); }

// ------------------------------------------------------------------ pictures
struct Pic { std::string url; ImTextureID tex; int w, h; };
static std::vector<Pic> g_pics;
static int g_pic_budget;  // decodes left this frame, so the first fill does not stall it

static const Pic *picture(const char *url, int max_w) {
    if (!url || !*url) return NULL;
    for (const Pic &p : g_pics)
        if (p.url == url) return p.tex ? &p : NULL;
    char path[1200];
    if (g_pic_budget <= 0 || mods_image(url, path, sizeof path) != MODS_IMAGE_READY) return NULL;
    g_pic_budget--;
    Pic p = {url, 0, 0, 0};
    p.tex = ui_load_picture(path, max_w, &p.w, &p.h);
    g_pics.push_back(p);
    return p.tex ? &g_pics.back() : NULL;
}

void mods_page_open_linkle(void) { g_pg.view = LINKLE, g_pg.back = DISCOVER; }
void mods_page_reset(void) {
    g_pics.clear();         // (the textures went with the device)
    g_pg.inited = false;    // the mod list is read again on the next visit
}

// The picture filling the box (cropped, never stretched); until it is there, the mod's first letter.
static void draw_cover(ImDrawList *dl, const char *url, const char *name, ImVec2 a, ImVec2 b, float round,
                       ImDrawFlags corners = ImDrawFlags_RoundCornersAll, int max_w = 640, float top = 0.35f) {
    const Pic *p = picture(url, max_w);
    if (!p) {
        dl->AddRectFilled(a, b, PAL_NAVY_HI, round, corners);
        char ch[2] = {0, 0};
        for (const char *c = name; *c && !ch[0]; c++)
            if (isalnum((unsigned char)*c)) ch[0] = (char)toupper((unsigned char)*c);
        float fs = (b.y - a.y) * 0.42f;
        ImVec2 ts = ImGui::GetFont()->CalcTextSizeA(fs, FLT_MAX, 0, ch);
        dl->AddText(NULL, fs, ImVec2((a.x + b.x - ts.x) * 0.5f, (a.y + b.y - ts.y) * 0.5f), PAL_ACCENT_A(90), ch);
        return;
    }
    float box = (b.x - a.x) / (b.y - a.y), pic = (float)p->w / (float)p->h;
    ImVec2 u0(0, 0), u1(1, 1);
    if (pic > box) u0.x = (1 - box / pic) * 0.5f, u1.x = 1 - u0.x;
    else u0.y = (1 - pic / box) * top, u1.y = u0.y + pic / box;  // (top: how much of the cut comes off there; faces are high up)
    dl->AddImageRounded(p->tex, a, b, u0, u1, PAL_WHITE_A(255), round, corners);
}

// ------------------------------------------------------------------ text and small parts
// Secondary text: the page's own font a step smaller (the menus' caption size is too small to read from a couch).
static const float SMALL = 0.84f;
static ImFont *small_font(void) { return ImGui::GetFont(); }
static float small_size(void) { return ImGui::GetFontSize() * SMALL; }
static float width_of(ImFont *f, float fs, const std::string &s) { return f->CalcTextSizeA(fs, FLT_MAX, 0, s.c_str()).x; }
static std::string fit(ImFont *f, float fs, const std::string &s, float w) {
    if (width_of(f, fs, s) <= w) return s;
    std::string t = s;
    while (!t.empty() && width_of(f, fs, t + "...") > w) {
        do t.pop_back();
        while (!t.empty() && ((unsigned char)t.back() & 0xC0) == 0xC0);  // (never half a letter)
        while (!t.empty() && t.back() == ' ') t.pop_back();
    }
    return t + "...";
}
static float btn_w(const char *label) { return ImGui::CalcTextSize(label, NULL, true).x + ImGui::GetStyle().FramePadding.x * 2; }

static std::string bytes_text(uint64_t b) {
    char s[32];
    if (b >= 1000000000ull) snprintf(s, sizeof s, "%.1f GB", (double)b / 1e9);
    else if (b >= 10000000ull) snprintf(s, sizeof s, "%.0f MB", (double)b / 1e6);
    else if (b >= 1000000ull) snprintf(s, sizeof s, "%.1f MB", (double)b / 1e6);
    else snprintf(s, sizeof s, "%llu KB", (unsigned long long)((b + 999) / 1000));
    return s;
}
static std::string count_text(int n) {
    char s[32];
    if (n >= 10000) snprintf(s, sizeof s, "%dk", n / 1000);
    else if (n >= 1000) snprintf(s, sizeof s, "%.1fk", n / 1000.0);
    else snprintf(s, sizeof s, "%d", n);
    return s;
}
static std::string month_text(uint64_t t) {
    static const char *const m[] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};
    time_t tt = (time_t)t;
    const struct tm *tm = t ? gmtime(&tt) : NULL;
    return tm ? std::string(m[tm->tm_mon]) + " " + std::to_string(1900 + tm->tm_year) : std::string();
}
static std::string time_text(uint64_t s) {
    if (s < 60) return std::to_string(s) + " s left";
    if (s < 3600) return std::to_string((s + 30) / 60) + " min left";
    return std::to_string(s / 3600) + " h " + std::to_string(s % 3600 / 60) + " min left";
}
// An install key or archive name ("613003-pipit", "linkle_-_v2.zip") as a title.
static std::string title_text(const char *raw) {
    std::string s = raw;
    if (s.find(' ') != std::string::npos) return s;
    size_t i = 0;
    while (i < s.size() && isdigit((unsigned char)s[i])) i++;
    if (i && i < s.size() && s[i] == '-') s = s.substr(i + 1);
    for (const char *e : {".zip", ".rar", ".7z"})
        if (s.size() > strlen(e) && !strcmp(s.c_str() + s.size() - strlen(e), e)) s.resize(s.size() - strlen(e));
    std::string out;
    bool up = true;
    for (char c : s) {
        if (c == '-' || c == '_' || c == ' ') { up = true; if (!out.empty() && out.back() != ' ') out += ' '; continue; }
        out += up ? (char)toupper((unsigned char)c) : c;
        up = false;
    }
    return out.empty() ? raw : out;
}
static std::string lower(std::string s) {
    for (char &c : s) c = (char)tolower((unsigned char)c);
    return s;
}

static void draw_heart(ImDrawList *dl, ImVec2 c, float r, ImU32 col) {
    ImVec2 pts[24];
    for (int i = 0; i < 24; i++) {
        float a = (float)i / 24.0f * 6.2831853f, sn = sinf(a);
        pts[i] = ImVec2(c.x + sn * sn * sn * r,
                        c.y - (13 * cosf(a) - 5 * cosf(2 * a) - 2 * cosf(3 * a) - cosf(4 * a)) * r / 17.0f);
    }
    dl->AddConcavePolyFilled(pts, 24, col);
}
// A rounded label on a picture.
static float draw_tag(ImDrawList *dl, ImVec2 at, const char *text, ImU32 col, float sc) {
    ImFont *f = small_font();
    float fs = small_size(), w = width_of(f, fs, text) + 14 * sc;
    dl->AddRectFilled(at, ImVec2(at.x + w, at.y + fs + 8 * sc), PAL_A(PAL_SCRIM, 225), 5 * sc);
    dl->AddText(f, fs, ImVec2(at.x + 7 * sc, at.y + 4 * sc), col, text);
    return w;
}
// The Verified mark: the developer played this mod in this app (mods_verified.h). A filled disc with a tick.
static void draw_verified(ImDrawList *dl, ImVec2 c, float r) {
    dl->AddCircleFilled(c, r, PAL_OK);
    const ImVec2 tick[] = {ImVec2(c.x - r * 0.45f, c.y + r * 0.02f), ImVec2(c.x - r * 0.1f, c.y + r * 0.38f), ImVec2(c.x + r * 0.48f, c.y - r * 0.34f)};
    dl->AddPolyline(tick, 3, PAL_NAVY, 0, r * 0.28f);
}
static float draw_verified_tag(ImDrawList *dl, ImVec2 right_top, float sc) {  // on a picture, its right top corner given
    const float fs = small_size(), h = fs + 8 * sc, w = h + width_of(small_font(), fs, "Verified") + 9 * sc;
    const ImVec2 a(right_top.x - w, right_top.y);
    dl->AddRectFilled(a, ImVec2(right_top.x, a.y + h), PAL_A(PAL_SCRIM, 235), h * 0.5f);
    draw_verified(dl, ImVec2(a.x + h * 0.5f, a.y + h * 0.5f), h * 0.33f);
    dl->AddText(small_font(), fs, ImVec2(a.x + h * 0.92f, a.y + 4 * sc), PAL_OK, "Verified");
    return w;
}
static void draw_bar(ImDrawList *dl, ImVec2 a, ImVec2 b, float frac, ImU32 col) {
    float r = (b.y - a.y) * 0.5f;
    dl->AddRectFilled(a, b, PAL_WHITE_A(36), r);
    if (frac > 0) dl->AddRectFilled(a, ImVec2(a.x + std::max((b.x - a.x) * std::min(frac, 1.0f), b.y - a.y), b.y), col, r);
}
// Wrapped text at a size of its own, as one item.
static void text_at(const std::string &s, float fs, const ImVec4 &col) {
    const float w = std::max(ImGui::GetContentRegionAvail().x, 1.0f);
    ImFont *f = ImGui::GetFont();
    const ImVec2 p = ImGui::GetCursorScreenPos(), size = f->CalcTextSizeA(fs, FLT_MAX, w, s.c_str());
    ImGui::Dummy(size);
    ImGui::GetWindowDrawList()->AddText(f, fs, p, ImGui::ColorConvertFloat4ToU32(col), s.c_str(), NULL, w);
}
static void small_text(const std::string &s, const ImVec4 &col = PAL_DIM_V4) { text_at(s, small_size(), col); }
static void big_text(const char *s, float mul) { text_at(s, ImGui::GetFontSize() * mul, PAL_TEXT_V4); }

static void verified_line(const std::string &s, float sc) {
    const float r = small_size() * 0.52f;
    const ImVec2 p = ImGui::GetCursorScreenPos();
    draw_verified(ImGui::GetWindowDrawList(), ImVec2(p.x + r, p.y + small_size() * 0.5f), r);
    ImGui::Indent(r * 2 + 8 * sc);
    small_text(s, PAL_OK_V4);
    ImGui::Unindent(r * 2 + 8 * sc);
}

// A choice among a few (tabs, filters, categories): the chosen one is filled with the accent.
static bool chip(const char *label, bool on) {
    ImGui::PushStyleColor(ImGuiCol_Button, on ? PAL_ACCENT_V4 : PAL_NAVY_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, on ? PAL_ACCENT_V4 : PAL_NAVY_HI_V4);
    ImGui::PushStyleColor(ImGuiCol_Text, on ? PAL_NAVY_V4 : PAL_TEXT2_V4);
    bool hit = ImGui::Button(label);
    ImGui::PopStyleColor(3);
    return hit;
}
// The one thing to do on a page.
static bool primary(const char *label, ImVec2 size) {
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_ACCENT_V4);
    ImGui::PushStyleColor(ImGuiCol_ButtonHovered, PAL_WHITE_V4);
    ImGui::PushStyleColor(ImGuiCol_Text, PAL_NAVY_V4);
    bool hit = ImGui::Button(label, size);
    ImGui::PopStyleColor(3);
    return hit;
}
static bool danger(const char *label, ImVec2 size = ImVec2(0, 0)) {
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_DANGER_SOFT_V4);
    bool hit = ImGui::Button(label, size);
    ImGui::PopStyleColor();
    return hit;
}
// An on / off switch, one frame high. Returns true when pressed.
static const float SWITCH_W = 1.75f;  // of the frame height
static bool toggle(const char *id, bool on) {
    float h = ImGui::GetFrameHeight(), w = h * SWITCH_W;
    ImVec2 p = ImGui::GetCursorScreenPos();
    bool hit = ImGui::InvisibleButton(id, ImVec2(w, h), ImGuiButtonFlags_EnableNav);
    bool hot = ImGui::IsItemHovered() || ImGui::IsItemFocused();
    float th = h * 0.68f, y = p.y + (h - th) * 0.5f, r = th * 0.5f;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    dl->AddRectFilled(ImVec2(p.x, y), ImVec2(p.x + w, y + th), on ? PAL_ACCENT : PAL_NAVY_HI, r);
    dl->AddRect(ImVec2(p.x, y), ImVec2(p.x + w, y + th), hot ? PAL_WHITE_A(200) : PAL_WHITE_A(50), r);
    dl->AddCircleFilled(ImVec2(on ? p.x + w - r : p.x + r, y + r), r * 0.72f, on ? PAL_NAVY : PAL_TEXT2);
    if (ImGui::IsItemHovered()) ImGui::SetTooltip("%s", on ? "On. Press to switch it off." : "Off. Press to switch it on.");
    return hit;
}
// A pressable box the caller draws into. Returns true when pressed; hot: pointed at or focused.
static bool press_box(const char *id, ImVec2 size, bool *hot) {
    ImGui::PushStyleColor(ImGuiCol_NavCursor, PAL_CLEAR_V4);
    bool hit = ImGui::InvisibleButton(id, size, ImGuiButtonFlags_EnableNav);
    ImGui::PopStyleColor();
    *hot = ImGui::IsItemHovered() || (ImGui::IsItemFocused() && ImGui::GetCurrentContext()->NavCursorVisible);
    return hit;
}
static void align_right(float w) {
    float x = ImGui::GetContentRegionMax().x - w;
    if (x > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(x);
}

// ------------------------------------------------------------------ what a mod's state is
static const ModsUiItem *browse_item(int id) {
    for (int i = 0; id && i < g_snap.browse_n; i++)
        if (g_snap.browse[i].id == id) return &g_snap.browse[i];
    return NULL;
}
static const char *image_of(int id) {
    const ModsUiItem *b = browse_item(id);
    return b ? b->image : "";
}
// The installed copy of a mod: this file of it, or (file 0) the one that is on, else any.
static const ModsUiItem *installed_of(int id, int file) {
    const ModsUiItem *any = NULL;
    for (int i = 0; id && i < g_snap.installed_n; i++) {
        const ModsUiItem &m = g_snap.installed[i];
        if (m.id != id || (file && m.file_id != file)) continue;
        if (!any || (m.enabled && !any->enabled)) any = &m;
    }
    return any;
}
// The install of a mod that is running, waiting or failed (a finished one shows as installed).
static const ModsJobUi *job_of(int id, int file) {
    for (int i = 0; id && i < g_snap.jobs_n; i++) {
        const ModsJobUi &j = g_snap.jobs[i];
        if (j.id == id && (!file || !j.file_id || j.file_id == file) && !(j.finished && (j.ok || j.cancelled))) return &j;
    }
    return NULL;
}
static float job_frac(const ModsJobUi &j) { return j.total ? (float)((double)j.done / (double)j.total) : 0; }
// "62%  -  47 of 75 MB  -  1.4 MB/s  -  20 s left"
static std::string job_text(const ModsJobUi &j) {
    if (j.finished) return j.ok ? "Installed" : j.cancelled ? "Cancelled" : std::string("Not installed: ") + j.err;
    std::string amount;
    if (j.total) amount = std::to_string((int)(100 * job_frac(j))) + "%  -  " + bytes_text(j.done) + " of " + bytes_text(j.total);
    if (j.paused) return amount.empty() ? "Paused" : "Paused  -  " + amount;
    if (j.queued) return "Waiting for its turn";
    if (!j.downloading || !j.total) return j.status;
    if (!j.rate) return amount;
    return amount + "  -  " + bytes_text(j.rate) + "/s  -  " + time_text((j.total - std::min(j.done, j.total)) / j.rate);
}
static void switch_mod(const ModsUiItem &m, bool on) {
    std::string name = m.name;
    bool textures = m.type == MODS_TYPE_TEXTURES;
    mods_manager_toggle(name.c_str(), on);
    if (textures) texpack_packs_rescan();  // (packs change while the game runs)
    g_pg.conf_sig = 0;
}
static void open_url(const std::string &url) { SDL_OpenURL(url.c_str()); }
static void open_mod(int id) {
    if (g_pg.view != MOD) g_pg.back = g_pg.view;
    g_pg.view = MOD, g_pg.mod = id, g_pg.file = 0, g_pg.picture = 0, g_pg.focus_action = g_pg.focus_back = true;
}

// ------------------------------------------------------------------ files from the player: dialogs and drops
static void SDLCALL picked_file(void *, const char *const *files, int) {
    if (files && files[0]) mods_manager_install_local(files[0]);
}
static void SDLCALL picked_folder(void *, const char *const *files, int) {
    if (files && files[0]) mods_manager_install_local_folder(files[0]);
}
static std::atomic<bool> g_drop_over{false};
static std::atomic<bool> g_drop_refused{false};

static bool drop_file(const char *path) {
    struct stat sb;
    if (rt_data_root()) mods_manager_init(rt_data_root());  // (dropped before the page was ever open)
    if (!stat(path, &sb) && S_ISDIR(sb.st_mode)) return mods_manager_install_local_folder(path), true;
    std::string s = lower(path);
    for (const char *e : {".zip", ".7z", ".rar"})
        if (s.size() > strlen(e) && !strcmp(s.c_str() + s.size() - strlen(e), e)) return mods_manager_install_local(path), true;
    g_drop_refused = true;
    return false;
}
bool mods_drop_event(const SDL_Event *e) {
    switch (e->type) {
    case SDL_EVENT_DROP_BEGIN: case SDL_EVENT_DROP_POSITION: g_drop_over = true; return false;
    case SDL_EVENT_DROP_COMPLETE: g_drop_over = false; return false;
    case SDL_EVENT_DROP_FILE:
        g_drop_over = false, g_drop_refused = false;
        if (!e->drop.data) return false;
        drop_file(e->drop.data);
        return true;
    default: return false;
    }
}
void mods_drop_overlay(float sc) {
    if (!g_drop_over) return;
    ImDrawList *dl = ImGui::GetForegroundDrawList();
    ImVec2 ds = ImGui::GetIO().DisplaySize;
    float m = 24 * sc;
    dl->AddRectFilled(ImVec2(0, 0), ds, PAL_A(PAL_SCRIM, 215));
    dl->AddRect(ImVec2(m, m), ImVec2(ds.x - m, ds.y - m), PAL_ACCENT, 14 * sc, 0, 3 * sc);
    const char *head = "Drop to install", *sub = "A mod as a zip, 7z or rar file, or its folder";
    ImFont *f = ImGui::GetFont();
    const float fs = 52 * sc, ss = 27 * sc, pw = std::max(width_of(f, fs, head), width_of(f, ss, sub)) * 0.5f + 48 * sc;
    dl->AddRectFilled(ImVec2(ds.x * 0.5f - pw, ds.y * 0.5f - fs - 36 * sc), ImVec2(ds.x * 0.5f + pw, ds.y * 0.5f + ss * 1.5f + 36 * sc), PAL_PANEL_U32, 14 * sc);
    dl->AddRect(ImVec2(ds.x * 0.5f - pw, ds.y * 0.5f - fs - 36 * sc), ImVec2(ds.x * 0.5f + pw, ds.y * 0.5f + ss * 1.5f + 36 * sc), PAL_ACCENT, 14 * sc, 0, 2 * sc);
    dl->AddText(f, fs, ImVec2((ds.x - width_of(f, fs, head)) * 0.5f, ds.y * 0.5f - fs), PAL_TEXT, head);
    dl->AddText(f, ss, ImVec2((ds.x - width_of(f, ss, sub)) * 0.5f, ds.y * 0.5f + ss * 0.5f), PAL_TEXT2, sub);
}

// ------------------------------------------------------------------ toast
// In a corner when an install ends, also over the running game (menu.mm calls this while a note is pending). A finished
// one goes by itself; a failed one stays in the downloads strip.
extern "C" void mods_toast_draw(ImVec2 ds, ImFont *font, float sc) {
    static struct { unsigned seq; double until; } seen[MODS_UI_MAX_JOBS];
    static ModsSnapshot snap;
    mods_manager_snapshot(&snap);
    const double now = ImGui::GetTime();
    const float w = fminf(ds.x * 0.36f, 420 * sc), h = 74 * sc, pad = 16 * sc, fs = 22 * sc, ss = 17 * sc;
    float y = ds.y - 85 * sc - h;
    ImDrawList *dl = ImGui::GetForegroundDrawList();
    for (int i = 0; i < snap.jobs_n; i++) {
        const ModsJobUi &j = snap.jobs[i];
        if (!j.finished || j.cancelled) continue;
        if (seen[j.slot].seq != j.seq) seen[j.slot].seq = j.seq, seen[j.slot].until = now + 7;
        double left = seen[j.slot].until - now;
        if (left <= 0) {
            if (j.ok) mods_manager_dismiss(j.slot);
            continue;
        }
        float a = fminf(1.0f, (float)left * 2);
        ImVec2 p(ds.x - pad - w, y), q(p.x + w, p.y + h);
        dl->AddRectFilled(p, q, PAL_A(PAL_PANEL_U32, (int)(245 * a)), 8 * sc);
        dl->AddRect(p, q, PAL_WHITE_A((int)(50 * a)), 8 * sc);
        dl->AddRectFilled(p, ImVec2(p.x + 4 * sc, q.y), PAL_A(j.ok ? PAL_OK : PAL_ERR, (int)(255 * a)), 2 * sc);
        float room = w - 2 * pad;
        std::string sub = j.ok ? snap.restart_pending ? "Installed. The game uses it from its next start." : "Installed and in use." : j.err;
        dl->AddText(font, fs, ImVec2(p.x + pad, p.y + 12 * sc), PAL_A(PAL_TEXT, (int)(255 * a)), fit(font, fs, j.title, room).c_str());
        dl->AddText(font, ss, ImVec2(p.x + pad, p.y + 42 * sc), PAL_A(j.ok ? PAL_TEXT2 : PAL_ERR, (int)(235 * a)), fit(font, ss, sub, room).c_str());
        y -= h + 10 * sc;
    }
}

// ------------------------------------------------------------------ Discover
static void card(const ModsUiItem &m, ImVec2 size, float sc) {
    ImGui::PushID(m.id);
    if (g_pg.return_to == m.id) {
        g_pg.return_to = 0;
        if (ImGui::GetCurrentContext()->NavCursorVisible) ImGui::SetKeyboardFocusHere();
    }
    bool hot;
    ImVec2 a = ImGui::GetCursorScreenPos(), b(a.x + size.x, a.y + size.y);
    if (press_box("##card", size, &hot)) open_mod(m.id);
    if (m.verified && ImGui::IsItemHovered(ImGuiHoveredFlags_DelayNormal)) ImGui::SetTooltip("Verified: the developer played it in Skyward Recomp and it works.\nMods without the badge just haven't been tested.");
    if (ImGui::IsItemVisible()) {
        ImDrawList *dl = ImGui::GetWindowDrawList();
        const float r = 9 * sc, pad = 12 * sc, ph = size.x * 9 / 16;
        dl->AddRectFilled(a, b, hot ? PAL_NAVY_HI : PAL_NAVY, r);
        ImVec2 pb(b.x, a.y + ph);
        draw_cover(dl, m.image, m.title, a, pb, r, ImDrawFlags_RoundCornersTop);
        const ModsUiItem *in = installed_of(m.id, 0);
        const ModsJobUi *j = job_of(m.id, 0);
        if (j) {
            std::string s = j->finished ? "Failed" : j->paused ? "Paused" : j->queued ? "Waiting" : j->downloading && j->total ? std::to_string((int)(100 * job_frac(*j))) + "%" : j->status;
            draw_tag(dl, ImVec2(a.x + pad * 0.7f, a.y + pad * 0.7f), s.c_str(), j->finished ? PAL_ERR : PAL_ACCENT, sc);
            draw_bar(dl, ImVec2(a.x, pb.y - 5 * sc), pb, job_frac(*j), PAL_ACCENT);
        } else if (in) {
            draw_tag(dl, ImVec2(a.x + pad * 0.7f, a.y + pad * 0.7f), in->enabled ? "On" : "Off", in->enabled ? PAL_OK : PAL_TEXT2, sc);
        }
        if (m.verified) draw_verified_tag(dl, ImVec2(b.x - pad * 0.7f, a.y + pad * 0.7f), sc);
        ImFont *f = ImGui::GetFont(), *sf = small_font();
        const float fs = ImGui::GetFontSize(), ss = small_size(), w = size.x - 2 * pad;
        const std::string likes = count_text(m.likes);
        const float lw = width_of(sf, ss, likes), ty = pb.y + 9 * sc, sy = ty + fs + 5 * sc;
        dl->AddText(f, fs, ImVec2(a.x + pad, ty), PAL_TEXT, fit(f, fs, m.title, w).c_str());
        dl->AddText(sf, ss, ImVec2(a.x + pad, sy), PAL_DIM, fit(sf, ss, std::string("by ") + (m.author[0] ? m.author : "unknown"), w - lw - ss * 2).c_str());
        dl->AddText(sf, ss, ImVec2(b.x - pad - lw, sy), PAL_TEXT2, likes.c_str());
        draw_heart(dl, ImVec2(b.x - pad - lw - ss * 0.75f, sy + ss * 0.5f), ss * 0.42f, PAL_ACCENT_DIM);
        if (hot) dl->AddRect(a, b, PAL_ACCENT, r, 0, 2.5f * sc);
    }
    ImGui::PopID();
}

struct LinkleState { int have = 0, on = 0, busy = 0; uint64_t missing_bytes = 0; };
static LinkleState linkle_state(void) {
    LinkleState s;
    for (int k = 0; k < MODS_LINKLE_N; k++) {
        const ModsUiItem *in = installed_of(mods_linkle[k].id, 0);
        if (in) s.have++, s.on += in->enabled;
        else if (const ModsJobUi *j = job_of(mods_linkle[k].id, 0); j && !j->finished) s.busy++;
    }
    return s;
}

static void hero(float sc) {
    const LinkleState s = linkle_state();
    const ModsLinkleMod &model = mods_linkle[0];
    bool hot;
    ImFont *f = ImGui::GetFont(), *sf = small_font();
    const float fs = ImGui::GetFontSize(), ss = small_size(), bh = fs + 16 * sc;
    const float edge = 20 * sc, g1 = 4 * sc, g2 = 8 * sc, g3 = 14 * sc;  // tag, title, line, button: one under the other
    ImVec2 size(ImGui::GetContentRegionAvail().x, 2 * edge + 2 * ss + fs * 1.6f + g1 + g2 + g3 + bh);
    ImVec2 a = ImGui::GetCursorScreenPos(), b(a.x + size.x, a.y + size.y);
    if (press_box("##hero", size, &hot)) g_pg.back = DISCOVER, g_pg.view = LINKLE, g_pg.focus_action = true;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const float r = 12 * sc, pad = 28 * sc;
    dl->AddRectFilled(a, b, PAL_NAVY_HI, r);
    const float px = a.x + size.x * 0.48f;  // the picture takes the right side and fades into the panel
    draw_cover(dl, image_of(model.id), "", ImVec2(px, a.y), b, r, ImDrawFlags_RoundCornersRight, 1280, 0.12f);
    dl->AddRectFilledMultiColor(ImVec2(px - 1, a.y), ImVec2(px + size.x * 0.22f, b.y), PAL_NAVY_HI, PAL_A(PAL_NAVY_HI, 0), PAL_A(PAL_NAVY_HI, 0), PAL_NAVY_HI);
    const std::string line = s.busy ? "Installing..." : s.on == MODS_LINKLE_N ? "All three mods are on." : s.have ? std::to_string(s.have) + " of 3 mods installed, " + std::to_string(s.on) + " on."
                                                                                       : "Her model, her dialogue and her voice, together.";
    float y = a.y + edge;
    dl->AddText(sf, ss, ImVec2(a.x + pad, y), PAL_ACCENT, "Featured set");
    y += ss + g1;
    dl->AddText(f, fs * 1.6f, ImVec2(a.x + pad, y), PAL_TEXT, "Play as Linkle");
    y += fs * 1.6f + g2;
    dl->AddText(sf, ss, ImVec2(a.x + pad, y), PAL_TEXT2, fit(sf, ss, line, size.x * 0.52f - pad).c_str());
    y += ss + g3;
    const std::string st = "See the set";
    const float bw = width_of(f, fs, st) + 32 * sc;
    ImVec2 p(a.x + pad, y);
    dl->AddRectFilled(p, ImVec2(p.x + bw, p.y + bh), PAL_ACCENT, 7 * sc);
    dl->AddText(f, fs, ImVec2(p.x + 16 * sc, p.y + 8 * sc), PAL_NAVY, st.c_str());
    if (hot) dl->AddRect(a, b, PAL_ACCENT, r, 0, 2.5f * sc);
}

static void discover(float sc) {
    // pinned: categories, and the order at the right
    std::vector<std::string> cats = {""};
    for (int i = 0; i < g_snap.browse_n; i++)
        if (g_snap.browse[i].category[0]) cats.push_back(g_snap.browse[i].category);
    std::sort(cats.begin(), cats.end());
    cats.erase(std::unique(cats.begin(), cats.end()), cats.end());
    static const char *const sorts[] = {"Most liked", "Newest", "Name"};
    float sort_w = 0;
    for (const char *s : sorts) sort_w = std::max(sort_w, ImGui::CalcTextSize(s).x);
    sort_w += ImGui::GetFrameHeight() + ImGui::GetStyle().FramePadding.x * 2;
    const float right = ImGui::GetContentRegionMax().x - sort_w - ImGui::GetStyle().ItemSpacing.x;
    bool any_verified = false;
    for (int i = 0; i < g_snap.browse_n; i++) any_verified = any_verified || g_snap.browse[i].verified;
    if (!any_verified) g_pg.verified = false;
    if (any_verified) {
        if (chip("Verified##only", g_pg.verified)) g_pg.verified = !g_pg.verified;
        if (ImGui::IsItemHovered()) ImGui::SetTooltip("Only mods the developer played and found working in Skyward Recomp.");
        ImGui::SameLine();
    }
    for (size_t i = 0; i < cats.size(); i++) {
        const std::string label = (cats[i].empty() ? std::string("All") : cats[i]) + "##cat";
        if (i) {
            ImGui::SameLine();
            if (ImGui::GetCursorPosX() + btn_w(label.c_str()) > right) ImGui::NewLine();
        }
        if (chip(label.c_str(), g_pg.cat == cats[i])) g_pg.cat = cats[i];
    }
    ImGui::SameLine();
    align_right(sort_w);
    ImGui::SetNextItemWidth(sort_w);
    if (ImGui::BeginCombo("##sort", sorts[g_pg.sort])) {
        for (int i = 0; i < 3; i++)
            if (ImGui::Selectable(sorts[i], g_pg.sort == i)) g_pg.sort = i;
        ImGui::EndCombo();
    }

    std::vector<const ModsUiItem *> hits;
    const std::string needle = lower(g_pg.search);
    for (int i = 0; i < g_snap.browse_n; i++) {
        const ModsUiItem &m = g_snap.browse[i];
        if (g_pg.verified && !m.verified) continue;
        if (!g_pg.cat.empty() && g_pg.cat != m.category) continue;
        if (!needle.empty() && lower(std::string(m.title) + " " + m.author).find(needle) == std::string::npos) continue;
        hits.push_back(&m);
    }
    std::stable_sort(hits.begin(), hits.end(), [](const ModsUiItem *x, const ModsUiItem *y) {
        if (g_pg.sort == POPULAR) return x->likes != y->likes ? x->likes > y->likes : x->views > y->views;
        if (g_pg.sort == NEWEST) return x->added > y->added;
        return lower(x->title) < lower(y->title);
    });

    ImGui::BeginChild("##discover", ImVec2(0, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    if (needle.empty() && g_pg.cat.empty() && !g_pg.verified && g_snap.browse_n && !g_snap.jobs_n) hero(sc);  // (the downloads strip takes its room)
    if (hits.empty()) {
        ImGui::Dummy(ImVec2(0, 30 * sc));
        if (g_snap.busy) {
            ImGui::TextDisabled("Loading mods from GameBanana...");
        } else if (!g_snap.browse_n) {
            ImGui::TextUnformatted("The mod list couldn't be loaded.");
            small_text(g_snap.error[0] ? g_snap.error : "Check your connection. Mods you already have are under My Mods.");
            if (ImGui::Button("Try again")) mods_manager_refresh();
        } else {
            ImGui::TextUnformatted("No mod matches.");
            if (ImGui::Button("Show all mods")) g_pg.search[0] = 0, g_pg.cat.clear(), g_pg.verified = false;
        }
    }
    const float gap = 14 * sc, avail = ImGui::GetContentRegionAvail().x;
    const int cols = std::max(2, (int)((avail + gap) / (300 * sc + gap)));
    const float w = floorf((avail - gap * (float)(cols - 1)) / (float)cols);
    const ImVec2 size(w, w * 9 / 16 + ImGui::GetFontSize() + small_size() + 26 * sc);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(gap, gap));
    for (size_t i = 0; i < hits.size(); i++) {
        if (i % (size_t)cols) ImGui::SameLine();
        card(*hits[i], size, sc);
    }
    ImGui::PopStyleVar();
    if (!hits.empty()) small_text("Mods are made by their authors and hosted on GameBanana.");
    ImGui::EndChild();
}

// ------------------------------------------------------------------ the install controls of one file
// What can be done with this file now: Install, its progress with Pause and Cancel, Retry, or its switch and Remove.
static void install_controls(int id, int file, uint64_t size, const std::string &title, int linkle_mod, int linkle_file, float sc) {
    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetFrameHeight() * 1.25f, gap = ImGui::GetStyle().ItemSpacing.x;
    const ModsUiItem *in = installed_of(id, file);
    const ModsJobUi *j = job_of(id, file);
    const bool focus = g_pg.focus_action;
    g_pg.focus_action = false;
    if (focus && ImGui::GetCurrentContext()->NavCursorVisible) ImGui::SetKeyboardFocusHere();
    if (j && !j->finished) {
        const bool can_pause = j->downloading || j->queued;
        const float bw = (w - gap) * 0.5f;
        if (j->paused) {
            if (primary("Resume", ImVec2(bw, h))) mods_manager_resume_slot(j->slot);
        } else {
            ImGui::BeginDisabled(!can_pause);
            if (ImGui::Button("Pause", ImVec2(bw, h))) mods_manager_pause_slot(j->slot);
            ImGui::EndDisabled();
        }
        ImGui::SameLine();
        if (ImGui::Button("Cancel", ImVec2(bw, h))) mods_manager_cancel_slot(j->slot);
        ImVec2 p = ImGui::GetCursorScreenPos();
        draw_bar(ImGui::GetWindowDrawList(), p, ImVec2(p.x + w, p.y + 8 * sc), job_frac(*j), j->paused ? PAL_DIM : PAL_ACCENT);
        ImGui::Dummy(ImVec2(w, 8 * sc));
        small_text(job_text(*j), PAL_TEXT2_V4);
        return;
    }
    if (in) {
        if (toggle("##on", in->enabled)) switch_mod(*in, !in->enabled);
        ImGui::SameLine();
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(in->enabled ? PAL_OK_V4 : PAL_DIM_V4, "%s", in->enabled ? "Installed and on" : "Installed, off");
        ImGui::SameLine();
        align_right(btn_w("Remove"));
        if (danger("Remove")) g_pg.remove_name = in->name, g_pg.remove_ask = true, g_pg.remove_delete = false;
        return;
    }
    if (j) {  // failed
        small_text(j->err, PAL_ERR_V4);
        if (primary("Try again", ImVec2(w, h))) mods_manager_retry(j->slot);
        if (j->done) small_text("It continues from what is already downloaded.");
        return;
    }
    std::string label = "Install";
    if (size) label += "  (" + bytes_text(size) + ")";
    if (primary((label + "##install").c_str(), ImVec2(w, h))) {
        if (linkle_mod >= 0) mods_manager_install_linkle(linkle_mod, linkle_file);
        else mods_manager_install_file(id, file, title.c_str());
    }
}

// ------------------------------------------------------------------ one mod's page
static void mod_page(float sc) {
    static ModsDetails d;
    char err[256] = "";
    const int id = g_pg.mod;
    static bool retry;
    const int state = mods_manager_page(id, retry, &d, err, sizeof err);
    retry = false;
    const ModsUiItem *b = browse_item(id);

    if (g_pg.focus_back && ImGui::GetCurrentContext()->NavCursorVisible) ImGui::SetKeyboardFocusHere();
    g_pg.focus_back = false;
    if (ImGui::Button(g_pg.back == MINE ? "< My Mods" : g_pg.back == LINKLE ? "< Play as Linkle" : "< Discover")) g_pg.view = g_pg.back, g_pg.return_to = id;
    ImGui::SameLine();
    align_right(btn_w("Open on GameBanana"));
    if (ImGui::Button("Open on GameBanana")) open_url("https://gamebanana.com/mods/" + std::to_string(id));

    const float gap = 22 * sc, avail = ImGui::GetContentRegionAvail().x, left_w = floorf((avail - gap) * 0.57f);
    char cid[32];
    snprintf(cid, sizeof cid, "##left%d", id);
    ImGui::BeginChild(cid, ImVec2(left_w, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    {
        const bool ready = state == MODS_PAGE_READY;
        const float w = ImGui::GetContentRegionAvail().x;
        const float ph = std::min(w * 9 / 16, ImGui::GetWindowHeight() * 0.66f);
        const char *name = ready ? d.name : b ? b->title : "";
        if (!ready || g_pg.picture >= d.images_n) g_pg.picture = 0;
        const char *url = ready && d.images_n ? d.images[g_pg.picture] : b ? b->image : "";
        ImVec2 p = ImGui::GetCursorScreenPos();
        ImDrawList *dl = ImGui::GetWindowDrawList();
        ImGui::Dummy(ImVec2(w, ph));
        draw_cover(dl, url, name, p, ImVec2(p.x + w, p.y + ph), 10 * sc, ImDrawFlags_RoundCornersAll, 1280);
        if (ready && d.images_n > 1) {
            const float g = 8 * sc, tw = floorf((w - g * (MODS_DETAIL_IMAGES - 1)) / MODS_DETAIL_IMAGES), th = tw * 9 / 16;
            ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(g, g));
            for (int i = 0; i < d.images_n; i++) {
                ImGui::PushID(i);
                if (i) ImGui::SameLine();
                ImVec2 a = ImGui::GetCursorScreenPos(), z(a.x + tw, a.y + th);
                bool hot;
                if (press_box("##pic", ImVec2(tw, th), &hot)) g_pg.picture = i;
                draw_cover(dl, d.images[i], name, a, z, 5 * sc, ImDrawFlags_RoundCornersAll, 1280);
                if (hot || i == g_pg.picture) dl->AddRect(a, z, i == g_pg.picture ? PAL_ACCENT : PAL_WHITE_A(180), 5 * sc, 0, 2 * sc);
                ImGui::PopID();
            }
            ImGui::PopStyleVar();
        }
        if (ready) {
            ImGui::Dummy(ImVec2(0, 4 * sc));
            text_at(d.text[0] ? d.text : "The author wrote no description.", ImGui::GetFontSize() * 0.92f, PAL_TEXT2_V4);
        }
    }
    ImGui::EndChild();
    ImGui::SameLine(0, gap);
    snprintf(cid, sizeof cid, "##right%d", id);
    ImGui::BeginChild(cid, ImVec2(0, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    big_text(state == MODS_PAGE_READY ? d.name : b ? b->title : "Mod", 1.35f);
    if (state == MODS_PAGE_LOADING) {
        ImGui::TextDisabled("Loading...");
    } else if (state == MODS_PAGE_FAILED) {
        small_text(std::string("This mod's page couldn't be loaded: ") + err, PAL_ERR_V4);
        if (ImGui::Button("Try again")) retry = true;
    } else {
        small_text(std::string("by ") + (d.author[0] ? d.author : "unknown") + (d.category[0] ? std::string("  -  ") + d.category : ""), PAL_TEXT2_V4);
        if (d.tagline[0]) small_text(d.tagline, PAL_TEXT2_V4);
        std::string stats = count_text(d.likes) + (d.likes == 1 ? " like  -  " : " likes  -  ") + count_text(d.downloads) + " downloads";
        const std::string when = month_text(d.modified ? d.modified : d.added);
        if (!when.empty()) stats += "  -  updated " + when;
        small_text(stats);
        ImGui::Dummy(ImVec2(0, 4 * sc));

        int lk = -1;  // one of the Linkle set: its pinned files keep the names the set installs them under
        for (int k = 0; k < MODS_LINKLE_N; k++)
            if (mods_linkle[k].id == id) lk = k;
        if (!g_pg.file) {
            const ModsUiItem *in = installed_of(id, 0);
            for (int i = 0; in && i < d.files_n; i++)
                if (d.files[i].file_id == in->file_id) g_pg.file = in->file_id;
            for (int i = 0; !g_pg.file && i < d.files_n; i++)  // the version known to work, before the newest one
                if (d.files[i].verified) g_pg.file = d.files[i].file_id;
            if (!g_pg.file && lk >= 0) g_pg.file = mods_linkle[lk].files[0].file_id;
            if (!g_pg.file && d.files_n) g_pg.file = d.files[0].file_id;
        }
        const ModsFileInfo *file = NULL;
        for (int i = 0; i < d.files_n; i++)
            if (d.files[i].file_id == g_pg.file) file = &d.files[i];
        if (!file && d.files_n) file = &d.files[0], g_pg.file = file->file_id;
        auto label_of = [&](const ModsFileInfo &f) {
            for (int k = 0; lk >= 0 && k < mods_linkle[lk].files_n; k++)  // (the name it is installed under)
                if (mods_linkle[lk].files[k].file_id == f.file_id && mods_linkle[lk].files[k].label) return std::string(mods_linkle[lk].files[k].label);
            for (int k = 0; k < d.files_n; k++)  // (two files with the same line from the author: their names tell them apart)
                if (d.files[k].file_id != f.file_id && f.desc[0] && !strcmp(d.files[k].desc, f.desc)) return title_text(f.name);
            return f.desc[0] ? std::string(f.desc) : title_text(f.name);
        };
        if (!file) {
            small_text("This mod has no zip, 7z or rar file the launcher can install. Its GameBanana page says how to get it.", PAL_WARN_V4);
        } else {
            std::string title = d.name;
            int lf = -1;
            for (int f = 0; lk >= 0 && f < mods_linkle[lk].files_n; f++)
                if (mods_linkle[lk].files[f].file_id == file->file_id) lf = f;
            if (d.files_n > 1) title += " - " + label_of(*file).substr(0, 40);
            const uint64_t size = lk >= 0 && mods_linkle[lk].raw_size ? mods_linkle[lk].raw_size : file->size;
            install_controls(id, file->file_id, size, title, lf >= 0 ? lk : -1, lf, sc);
            if (file->verified) {
                verified_line((d.files_n > 1 ? label_of(*file) + " is verified on Skyward Recomp " : std::string("Verified on Skyward Recomp ")) + file->verified_app + ", " + month_text(file->verified_at) + ". The developer played it and it works.", sc);
                if (file->verified_note[0]) small_text(file->verified_note, PAL_TEXT2_V4);
            } else {
                small_text("Not verified on Skyward Recomp yet. It may still work.");
            }
            if (d.files_n > 1) {
                ImGui::Dummy(ImVec2(0, 4 * sc));
                ImGui::TextUnformatted("Versions");
                ImGui::SameLine();
                small_text("one is on at a time");
                const float w = ImGui::GetContentRegionAvail().x, pad = 12 * sc, fs = ImGui::GetFontSize(), ss = small_size();
                const float rh = fs + ss + 15 * sc, dot = 26 * sc;
                ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(0, 5 * sc));
                for (int i = 0; i < d.files_n; i++) {
                    const ModsFileInfo &f = d.files[i];
                    ImGui::PushID(f.file_id);
                    ImVec2 a = ImGui::GetCursorScreenPos(), z(a.x + w, a.y + rh);
                    bool hot;
                    const bool on = f.file_id == g_pg.file;
                    if (press_box("##file", ImVec2(w, rh), &hot)) g_pg.file = f.file_id;
                    ImDrawList *dl = ImGui::GetWindowDrawList();
                    dl->AddRectFilled(a, z, on || hot ? PAL_NAVY_HI : PAL_NAVY, 7 * sc);
                    if (hot) dl->AddRect(a, z, PAL_ACCENT, 7 * sc, 0, 2 * sc);
                    const ModsUiItem *in = installed_of(id, f.file_id);
                    const char *tag = in ? in->enabled ? "On" : "Off" : "";
                    const float tagw = *tag ? width_of(small_font(), ss, tag) + pad : 0, mark = f.verified ? ss * 1.9f : 0;
                    const ImVec2 c(a.x + pad + 8 * sc, (a.y + z.y) * 0.5f);
                    dl->AddCircle(c, 8 * sc, on ? PAL_ACCENT : PAL_DIM, 0, 2 * sc);
                    if (on) dl->AddCircleFilled(c, 4.2f * sc, PAL_ACCENT);
                    dl->AddText(ImVec2(a.x + pad + dot, a.y + 5 * sc), PAL_TEXT, fit(ImGui::GetFont(), fs, label_of(f), w - 2 * pad - tagw - dot - mark).c_str());
                    if (f.verified) draw_verified(dl, ImVec2(z.x - tagw - pad - ss * 0.55f, (a.y + z.y) * 0.5f), ss * 0.55f);
                    if (*tag) dl->AddText(small_font(), ss, ImVec2(z.x - tagw, a.y + 7 * sc), in->enabled ? PAL_OK : PAL_DIM, tag);
                    std::string sub = bytes_text(f.size) + "  -  " + count_text(f.downloads) + " downloads";
                    if (f.added) sub += "  -  " + month_text(f.added);
                    dl->AddText(small_font(), ss, ImVec2(a.x + pad + dot, a.y + 8 * sc + fs), PAL_DIM, fit(small_font(), ss, sub, w - 2 * pad - dot - tagw - mark).c_str());
                    ImGui::PopID();
                }
                ImGui::PopStyleVar();
            }
        }
    }
    ImGui::EndChild();
}

// ------------------------------------------------------------------ the Linkle set
static void linkle_page(float sc) {
    if (ImGui::Button("< Discover")) g_pg.view = DISCOVER;
    ImGui::BeginChild("##linkle", ImVec2(0, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    const LinkleState s = linkle_state();
    big_text("Play as Linkle", 1.35f);
    small_text("Three mods that belong together. Each one also works alone.", PAL_TEXT2_V4);
    const float h = ImGui::GetFrameHeight() * 1.25f;
    if (g_pg.focus_action && ImGui::GetCurrentContext()->NavCursorVisible) ImGui::SetKeyboardFocusHere();
    g_pg.focus_action = false;
    if (s.have + s.busy < MODS_LINKLE_N) {
        uint64_t big = 0;  // (the voice; the other two are small beside it)
        for (int k = 0; k < MODS_LINKLE_N; k++)
            if (!installed_of(mods_linkle[k].id, 0) && !mods_manager_active(mods_linkle[k].id)) big += mods_linkle[k].raw_size;
        std::string label = s.have + s.busy ? "Install the rest" : "Install all three";
        if (big) label += "  (about " + bytes_text(big) + ")";
        if (primary(label.c_str(), ImVec2(0, h)))
            for (int k = 0; k < MODS_LINKLE_N; k++)
                if (!installed_of(mods_linkle[k].id, 0) && !mods_manager_active(mods_linkle[k].id)) mods_manager_install_linkle(k, 0);
        ImGui::SameLine();
    }
    if (s.on < s.have) {
        if (primary("Switch the set on", ImVec2(260 * sc, h)))
            for (int k = 0; k < MODS_LINKLE_N; k++)
                if (const ModsUiItem *in = installed_of(mods_linkle[k].id, 0); in && !in->enabled) switch_mod(*in, true);
        ImGui::SameLine();
    }
    if (s.on) {
        if (ImGui::Button("Switch the set off", ImVec2(260 * sc, h)))
            for (int k = 0; k < MODS_LINKLE_N; k++)
                if (const ModsUiItem *in = installed_of(mods_linkle[k].id, 0); in && in->enabled) switch_mod(*in, false);
        ImGui::SameLine();
    }
    ImGui::NewLine();
    ImGui::Dummy(ImVec2(0, 2 * sc));

    static const char *const parts[MODS_LINKLE_N] = {"Model", "Dialogue", "Voice"};
    const float gap = 16 * sc, w = floorf((ImGui::GetContentRegionAvail().x - gap * (MODS_LINKLE_N - 1)) / MODS_LINKLE_N), pad = 16 * sc;
    const float sy = ImGui::GetStyle().ItemSpacing.y;
    // under the picture: three lines, the install controls (a running one has a bar and two lines more), the last button
    const float under = 10 * sc + ImGui::GetFontSize() + small_size() * (s.busy ? 4.0f : 2.0f) + (s.busy ? 8 * sc + 2 * sy : 0) +
                        ImGui::GetFrameHeight() * 2.25f + 4 * sy + pad;
    const float pic_h = std::max(w * 0.3f, std::min(w * 9 / 16, ImGui::GetContentRegionAvail().y - under - 2 * sc)), card_h = pic_h + under;
    for (int k = 0; k < MODS_LINKLE_N; k++) {
        const ModsLinkleMod &L = mods_linkle[k];
        if (k) ImGui::SameLine(0, gap);
        ImGui::PushID(k);
        ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_NAVY_V4);
        ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 10 * sc);
        ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(pad, pad));
        ImGui::BeginChild("##part", ImVec2(w, card_h), ImGuiChildFlags_AlwaysUseWindowPadding, ImGuiWindowFlags_NavFlattened | ImGuiWindowFlags_NoScrollbar);
        ImGui::PopStyleVar(2);
        ImGui::PopStyleColor();
        const ImVec2 o = ImGui::GetWindowPos();
        draw_cover(ImGui::GetWindowDrawList(), image_of(L.id), L.title, o, ImVec2(o.x + w, o.y + pic_h), 10 * sc, ImDrawFlags_RoundCornersTop, 640, 0.2f);
        ImGui::SetCursorPosY(pic_h + 10 * sc);
        small_text(parts[k], PAL_ACCENT_V4);
        ImGui::TextUnformatted(fit(ImGui::GetFont(), ImGui::GetFontSize(), L.title, w - 2 * pad).c_str());
        small_text(std::string("by ") + L.author);
        const ModsUiItem *in = installed_of(L.id, 0);
        install_controls(L.id, in ? in->file_id : 0, L.raw_size, L.title, k, 0, sc);
        ImGui::SetCursorPosY(card_h - pad - ImGui::GetFrameHeight());
        if (ImGui::Button(L.files_n > 1 ? "Choose her look" : "More about it", ImVec2(w - 2 * pad, 0))) open_mod(L.id);
        ImGui::EndChild();
        ImGui::PopID();
    }
    ImGui::EndChild();
}

// ------------------------------------------------------------------ My Mods
struct Row {
    const ModsUiItem *m;
    int place;  // in the load order, 1 first; 0: off, or a texture pack
    int wins, loses;
};
static uint64_t conflict_sig(void) {  // what the conflict scan reads: the installed set and what is on
    uint64_t h = 1469598103934665603ull;
    auto mix = [&h](uint64_t v) { h = (h ^ v) * 1099511628211ull; };
    for (int i = 0; i < g_snap.installed_n; i++) {
        for (const char *c = g_snap.installed[i].name; *c; c++) mix((unsigned char)*c);
        mix(g_snap.installed[i].enabled ? 3 : 5);
    }
    return h | 1;
}
static std::vector<Row> installed_rows(void) {
    std::vector<const ModsUiItem *> order;
    const ModsConflicts &conf = g_pg.conf;
    for (int k = 0; k < conf.mods_n; k++)
        for (int i = 0; i < g_snap.installed_n; i++)
            if (g_snap.installed[i].type == MODS_TYPE_ROMFS && !strcmp(g_snap.installed[i].name, conf.mods[k].name)) order.push_back(&g_snap.installed[i]);
    for (int type : {MODS_TYPE_ROMFS, MODS_TYPE_TEXTURES})
        for (int i = 0; i < g_snap.installed_n; i++)
            if (g_snap.installed[i].type == type && std::find(order.begin(), order.end(), &g_snap.installed[i]) == order.end())
                order.push_back(&g_snap.installed[i]);
    std::vector<Row> rows;
    int place = 0;
    for (const ModsUiItem *m : order) {
        Row r = {m, 0, 0, 0};
        if (m->enabled && m->type == MODS_TYPE_ROMFS) r.place = ++place;
        for (int k = 0; k < conf.mods_n; k++)
            if (!strcmp(conf.mods[k].name, m->name)) r.wins = conf.mods[k].wins, r.loses = conf.mods[k].loses;
        rows.push_back(r);
    }
    return rows;
}
static std::string installed_title(const char *name) {
    for (int i = 0; i < g_snap.installed_n; i++)
        if (!strcmp(g_snap.installed[i].name, name)) return title_text(g_snap.installed[i].title);
    return title_text(name);
}
// The audit's note (mods_audit.c) as a sentence for a player; one it doesn't know is shown as it is.
static std::string audit_text(const ModsUiItem &m) {
    const std::string n = m.audit_note;
    if (n.empty()) return m.audit == MODS_AUDIT_BROKEN ? "It is broken." : "It may not work.";
    if (!n.compare(0, 13, "whole-archive")) return "Replaces a whole game file: check it in the game";
    if (!n.compare(0, 5, "empty") || !n.compare(0, 8, "no romfs")) return "It has no files. Remove it and install it again.";
    return (char)toupper((unsigned char)n[0]) + n.substr(1);
}
// Two mods that share files are no fault by themselves: the row says who wins (Row.wins, Row.loses).
static bool only_shares(const ModsUiItem &m) { return m.audit == MODS_AUDIT_WARN && !strncmp(m.audit_note, "conflicts with ", 15); }
static bool broken(const ModsUiItem &m) { return (m.audit != MODS_AUDIT_OK && !only_shares(m)) || m.health != MODS_HEALTH_OK; }
// One line on how the mod is doing: what is wrong first.
static std::string row_state(const Row &r, ImVec4 *col) {
    const ModsUiItem &m = *r.m;
    *col = PAL_ERR_V4;
    if (m.health == MODS_HEALTH_MISSING) return "Its files are gone. Remove it and install it again.";
    if (m.health == MODS_HEALTH_CORRUPT) return "Its file list is damaged. Install it again.";
    if (m.audit == MODS_AUDIT_BROKEN) return audit_text(m);
    *col = PAL_WARN_V4;
    if (m.audit == MODS_AUDIT_WARN && !only_shares(m)) return audit_text(m);
    if (m.enabled && r.loses) return std::to_string(r.loses) + (r.loses == 1 ? " file" : " files") + " overridden by mods above it";
    *col = PAL_DIM_V4;
    std::string s = !m.enabled ? "Off" : m.type == MODS_TYPE_TEXTURES ? "On, live" : "On";
    if (m.type == MODS_TYPE_TEXTURES) s += "  -  texture pack" + (m.bytes ? ", " + bytes_text(m.bytes) : std::string());
    else if (m.code) s += "  -  changes the game's code";
    if (m.enabled && r.wins) s += "  -  first for " + std::to_string(r.wins) + (r.wins == 1 ? " shared file" : " shared files");
    return s;
}

static void mine_row(const Row &r, float sc) {
    const ModsUiItem &m = *r.m;
    ImGui::PushID(m.name);
    const float w = ImGui::GetContentRegionAvail().x, fs = ImGui::GetFontSize(), ss = small_size(), pad = 10 * sc;
    const float h = fs + ss + 26 * sc, sw = ImGui::GetFrameHeight() * SWITCH_W, num = 34 * sc;
    ImVec2 a = ImGui::GetCursorScreenPos(), b(a.x + w, a.y + h);
    const float after = ImGui::GetCursorPosY() + h;
    bool hot;
    ImGui::SetNextItemAllowOverlap();
    if (press_box("##row", ImVec2(w - sw - 2 * pad, h), &hot)) g_pg.sel = m.name;
    if (ImGui::IsItemFocused()) g_pg.sel = m.name;  // (a controller reads the details as it goes down the list)
    if (r.place && ImGui::BeginDragDropSource(ImGuiDragDropFlags_SourceNoHoldToOpenOthers)) {
        ImGui::SetDragDropPayload("MOD_ORDER", &r.place, sizeof r.place);
        ImGui::Text("Move %s", title_text(m.title).c_str());
        ImGui::EndDragDropSource();
    }
    if (r.place && ImGui::BeginDragDropTarget()) {
        if (const ImGuiPayload *p = ImGui::AcceptDragDropPayload("MOD_ORDER")) {
            const int from = *(const int *)p->Data;
            std::string name;
            for (const Row &x : installed_rows())
                if (x.place == from) name = x.m->name;
            for (int k = 0; !name.empty() && k < abs(from - r.place); k++) mods_manager_move(name.c_str(), from > r.place ? -1 : 1);
            g_pg.conf_sig = 0;
        }
        ImGui::EndDragDropTarget();
    }
    const bool sel = g_pg.sel == m.name;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    dl->AddRectFilled(a, b, sel || hot ? PAL_NAVY_HI : PAL_NAVY, 8 * sc);
    if (sel) dl->AddRect(a, b, PAL_ACCENT, 8 * sc, 0, 2 * sc);
    float x = a.x + pad;
    if (r.place) {
        const std::string n = std::to_string(r.place);
        dl->AddText(ImVec2(x + (num - pad - width_of(ImGui::GetFont(), fs, n)) * 0.5f, a.y + (h - fs) * 0.5f), PAL_ACCENT, n.c_str());
    }
    x += num - pad * 0.5f;
    const float ph = h - 2 * pad, pw = ph * 16 / 9;
    const std::string title = title_text(m.title);
    draw_cover(dl, image_of(m.id), title.c_str(), ImVec2(x, a.y + pad), ImVec2(x + pw, b.y - pad), 5 * sc);
    if (!m.enabled) dl->AddRectFilled(ImVec2(x, a.y + pad), ImVec2(x + pw, b.y - pad), PAL_A(PAL_NAVY, 150), 5 * sc);
    x += pw + pad * 1.2f;
    const float room = b.x - sw - 2 * pad - x;
    ImVec4 col;
    const std::string st = row_state(r, &col);
    const float mark = m.verified ? fs * 1.3f : 0;
    const std::string shown = fit(ImGui::GetFont(), fs, title, room - mark);
    dl->AddText(ImVec2(x, a.y + 10 * sc), m.enabled ? PAL_TEXT : PAL_DIM, shown.c_str());
    if (m.verified) draw_verified(dl, ImVec2(x + width_of(ImGui::GetFont(), fs, shown) + fs * 0.8f, a.y + 10 * sc + fs * 0.5f), fs * 0.42f);
    dl->AddText(small_font(), ss, ImVec2(x, a.y + 15 * sc + fs), ImGui::ColorConvertFloat4ToU32(col), fit(small_font(), ss, st, room).c_str());
    ImGui::SetCursorScreenPos(ImVec2(b.x - pad - sw, a.y + (h - ImGui::GetFrameHeight()) * 0.5f));
    if (toggle("##on", m.enabled)) switch_mod(m, !m.enabled);
    ImGui::SetCursorPosY(after + 7 * sc);
    ImGui::Dummy(ImVec2(0, 0));
    ImGui::PopID();
}

static void inspector(const Row &r, int on_n, float sc) {
    const ModsUiItem &m = *r.m;
    const float w = ImGui::GetContentRegionAvail().x;
    ImDrawList *dl = ImGui::GetWindowDrawList();
    const std::string title = title_text(m.title);
    ImVec2 p = ImGui::GetCursorScreenPos();
    const float ph = std::min(w * 9 / 16, ImGui::GetWindowHeight() * 0.34f);
    ImGui::Dummy(ImVec2(w, ph));
    draw_cover(dl, image_of(m.id), title.c_str(), p, ImVec2(p.x + w, p.y + ph), 9 * sc);
    big_text(title.c_str(), 1.15f);
    ImVec4 col;
    const std::string st = row_state(r, &col);
    small_text(st, col);
    if (m.audit != MODS_AUDIT_OK && m.audit_note[0] && ImGui::IsItemHovered()) ImGui::SetTooltip("%s", m.audit_note);

    if (m.type == MODS_TYPE_ROMFS && m.enabled && on_n > 1) {
        ImGui::AlignTextToFramePadding();
        ImGui::Text("Place %d of %d", r.place, on_n);
        const float bw = btn_w("Up") + btn_w("Down") + btn_w("First") + 2 * ImGui::GetStyle().ItemSpacing.x;
        ImGui::SameLine();
        align_right(bw);
        ImGui::BeginDisabled(r.place <= 1);
        if (ImGui::Button("First")) mods_manager_move(m.name, -2), g_pg.conf_sig = 0;
        ImGui::SameLine();
        if (ImGui::Button("Up")) mods_manager_move(m.name, -1), g_pg.conf_sig = 0;
        ImGui::EndDisabled();
        ImGui::SameLine();
        ImGui::BeginDisabled(r.place >= on_n);
        if (ImGui::Button("Down")) mods_manager_move(m.name, 1), g_pg.conf_sig = 0;
        ImGui::EndDisabled();
    }
    if (m.enabled && (r.wins || r.loses)) {
        const ModsConflicts &conf = g_pg.conf;
        std::string rival;
        for (int i = 0; i < conf.pairs_n; i++) {
            const ModsConflictPair &c = conf.pairs[i];
            const bool lost = !strcmp(c.loser, m.name), won = !strcmp(c.winner, m.name);
            if (!lost && !won) continue;
            const std::string other = installed_title(lost ? c.winner : c.loser), n = std::to_string(c.files) + (c.files == 1 ? " file" : " files");
            if (lost) small_text("Both change " + n + ". " + other + " is above, so its version is used.", PAL_WARN_V4);
            else small_text("Both this and " + other + " change " + n + ". This one is above, so its version is used.");
            if (lost && rival.empty()) rival = c.winner;
        }
        if (r.loses) {
            if (ImGui::Button("Use this mod's files")) mods_manager_move(m.name, -2), g_pg.conf_sig = 0;
            if (ImGui::IsItemHovered()) ImGui::SetTooltip("Puts it first in the order.");
        }
        if (!rival.empty()) {
            if (ImGui::Button(("Switch off " + fit(ImGui::GetFont(), ImGui::GetFontSize(), installed_title(rival.c_str()), w * 0.6f) + "##rival").c_str()))
                mods_manager_toggle(rival.c_str(), false), g_pg.conf_sig = 0;
        }
        if (ImGui::Button(g_pg.files_open ? "Hide the shared files" : "Show the shared files")) g_pg.files_open = !g_pg.files_open;
        for (int i = 0; g_pg.files_open && i < conf.paths_n; i++) {
            const ModsConflictPath &c = conf.paths[i];
            const bool won = !strcmp(c.winner, m.name);
            if (won || !strcmp(c.loser, m.name)) small_text(c.path, won ? PAL_ACCENT_V4 : PAL_WARN_V4);
        }
    }
    if (m.verified) verified_line("Verified: the developer played it in Skyward Recomp and it works.", sc);
    if (m.id > 0) {
        if (ImGui::Button("Mod page")) open_mod(m.id);
        ImGui::SameLine();
    }
    if (ImGui::Button("Open folder")) {
        char dir[1100];
        mods_installed_dir(rt_data_root(), m.name, dir, sizeof dir);
        if (m.type == MODS_TYPE_TEXTURES) snprintf(dir, sizeof dir, "%s/textures", rt_data_root());
        open_url("file:///" + std::string(dir));
    }
    ImGui::SameLine();
    align_right(btn_w("Remove"));
    if (danger("Remove")) g_pg.remove_name = m.name, g_pg.remove_ask = true, g_pg.remove_delete = false;
}

static void mine(const std::vector<Row> &rows, float sc) {
    int on = 0, on_romfs = 0, bad = 0;
    for (const Row &r : rows) on += r.m->enabled, on_romfs += r.place > 0, bad += broken(*r.m) || (r.m->enabled && r.loses);
    if (rows.empty()) {
        ImGui::Dummy(ImVec2(0, 30 * sc));
        big_text("No mods yet", 1.35f);
        small_text("Pick one in Discover, or drop a zip, 7z or rar file on this window.", PAL_TEXT2_V4);
        if (primary("Discover mods", ImVec2(0, ImGui::GetFrameHeight() * 1.25f))) g_pg.view = DISCOVER;
        return;
    }
    const std::string labels[] = {"All " + std::to_string(rows.size()), "On " + std::to_string(on), "Off " + std::to_string(rows.size() - (size_t)on),
                                  "Needs a look " + std::to_string(bad)};
    for (int i = 0; i < 4; i++) {
        if (i == PROBLEMS && !bad) { if (g_pg.filter == PROBLEMS) g_pg.filter = ALL; continue; }
        if (i) ImGui::SameLine();
        if (chip((labels[i] + "##f" + std::to_string(i)).c_str(), g_pg.filter == i)) g_pg.filter = i;
    }
    std::vector<Row> view;
    const std::string needle = lower(g_pg.mine_search);
    for (const Row &r : rows) {
        const bool pass = g_pg.filter == ALL || (g_pg.filter == ON && r.m->enabled) || (g_pg.filter == OFF && !r.m->enabled) ||
                          (g_pg.filter == PROBLEMS && (broken(*r.m) || (r.m->enabled && r.loses)));
        if (pass && (needle.empty() || lower(r.m->title).find(needle) != std::string::npos)) view.push_back(r);
    }
    const float gap = 18 * sc, avail = ImGui::GetContentRegionAvail().x;
    ImGui::BeginChild("##mine", ImVec2(floorf((avail - gap) * 0.6f), 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    if (view.empty()) ImGui::TextDisabled("Nothing here.");
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(ImGui::GetStyle().ItemSpacing.x, 0));
    for (const Row &r : view) mine_row(r, sc);
    ImGui::PopStyleVar();
    if (on_romfs > 1) small_text("When two mods change the same file, the one higher up is used. Drag to reorder.");
    ImGui::EndChild();
    ImGui::SameLine(0, gap);
    ImGui::BeginChild("##inspector", ImVec2(0, 0), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    const Row *pick = NULL;
    for (const Row &r : view)
        if (g_pg.sel == r.m->name) pick = &r;
    if (!pick && !view.empty()) pick = &view[0], g_pg.sel = pick->m->name;
    if (pick) inspector(*pick, on_romfs, sc);
    ImGui::EndChild();
}

// ------------------------------------------------------------------ the downloads strip
static int strip_rows(void) {
    const int n = g_snap.jobs_n;
    return g_pg.strip_open ? std::min(n, 5) : std::min(n, 2);
}
static float strip_h(float sc) {
    if (!g_snap.jobs_n) return 0;
    const ImGuiStyle &st = ImGui::GetStyle();
    return (float)strip_rows() * (ImGui::GetFrameHeight() + st.ItemSpacing.y) + 20 * sc +
           (g_snap.jobs_n > 2 ? ImGui::GetFrameHeight() + st.ItemSpacing.y : 0);
}
static void strip(float sc) {
    static struct { unsigned seq; double until; } done[MODS_UI_MAX_JOBS];
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_NAVY_V4);
    ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 9 * sc);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(14 * sc, 10 * sc));
    ImGui::BeginChild("##strip", ImVec2(0, 0), ImGuiChildFlags_AlwaysUseWindowPadding, ImGuiWindowFlags_NavFlattened);
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();
    if (g_snap.jobs_n > 2) {
        int left = 0;
        uint64_t rate = 0;
        for (int i = 0; i < g_snap.jobs_n; i++) left += !g_snap.jobs[i].finished, rate += g_snap.jobs[i].downloading ? g_snap.jobs[i].rate : 0;
        ImGui::AlignTextToFramePadding();
        ImGui::Text("Downloads  -  %d left%s", left, rate ? ("  -  " + bytes_text(rate) + "/s").c_str() : "");
        ImGui::SameLine();
        const char *l = g_pg.strip_open ? "Show less" : "Show all";
        align_right(btn_w(l));
        if (ImGui::Button(l)) g_pg.strip_open = !g_pg.strip_open;
    }
    const float w = ImGui::GetContentRegionAvail().x, fh = ImGui::GetFrameHeight(), gap = ImGui::GetStyle().ItemSpacing.x;
    const float buttons = std::max(btn_w("Choose folder"), btn_w("Try again")) + btn_w("Dismiss") + gap;
    std::vector<const ModsJobUi *> order;
    for (int i = 0; i < g_snap.jobs_n; i++) order.push_back(&g_snap.jobs[i]);
    auto rank = [](const ModsJobUi *j) {  // failed first (it needs the player), then what runs, waits, is done
        return j->finished ? j->ok || j->cancelled ? 4 : 0 : j->queued ? 2 : j->paused ? 3 : 1;
    };
    std::stable_sort(order.begin(), order.end(), [&](const ModsJobUi *x, const ModsJobUi *y) { return rank(x) != rank(y) ? rank(x) < rank(y) : x->seq < y->seq; });
    int shown = 0;
    for (const ModsJobUi *job : order) {
        const ModsJobUi &j = *job;
        if (j.finished && (j.ok || j.cancelled)) {  // it says so for a moment, then goes
            if (done[j.slot].seq != j.seq) done[j.slot].seq = j.seq, done[j.slot].until = ImGui::GetTime() + 6;
            if (ImGui::GetTime() > done[j.slot].until) mods_manager_dismiss(j.slot);
        }
        if (!g_pg.strip_open && shown++ >= 2) continue;
        ImGui::PushID(j.slot);
        const ImVec2 p = ImGui::GetCursorScreenPos();
        ImDrawList *dl = ImGui::GetWindowDrawList();
        ImFont *f = ImGui::GetFont(), *sf = small_font();
        const float fs = ImGui::GetFontSize(), ss = small_size(), tw = w * 0.27f;
        const bool failed = j.finished && !j.ok && !j.cancelled;
        dl->AddText(ImVec2(p.x, p.y + (fh - fs) * 0.5f), PAL_TEXT, fit(f, fs, j.title, tw).c_str());
        float x = p.x + tw + gap * 2;
        if (!j.finished) {
            const float bw = w * 0.16f, bh = 8 * sc;
            draw_bar(dl, ImVec2(x, p.y + (fh - bh) * 0.5f), ImVec2(x + bw, p.y + (fh + bh) * 0.5f), job_frac(j), j.paused ? PAL_DIM : PAL_ACCENT);
            x += bw + gap * 2;
        }
        dl->AddText(sf, ss, ImVec2(x, p.y + (fh - ss) * 0.5f), failed ? PAL_ERR : j.finished && j.ok ? PAL_OK : PAL_TEXT2,
                    fit(sf, ss, job_text(j), p.x + w - buttons - gap - x).c_str());
        ImGui::Dummy(ImVec2(1, fh));
        if (failed && ImGui::IsMouseHoveringRect(p, ImVec2(p.x + w - buttons, p.y + fh)) && ImGui::IsWindowHovered())
            ImGui::SetTooltip("%s\nStopped at: %s", j.err, j.stage[0] ? j.stage : "start");
        ImGui::SameLine();
        const char *second = j.finished ? "Dismiss" : "Cancel";
        const bool unpack = failed && strstr(j.err, ARCH_NEEDS_UNPACKER);  // (trying again would fail the same way)
        const char *first = unpack ? "Choose folder" : failed || (j.finished && j.cancelled) ? "Try again" : j.paused ? "Resume" : j.downloading || j.queued ? "Pause" : NULL;
        align_right(btn_w(second) + (first ? btn_w(first) + gap : 0));
        if (first) {
            if (ImGui::Button(first)) {
                if (unpack) SDL_ShowOpenFolderDialog(picked_folder, NULL, ui_window(), (std::string(rt_data_root()) + "/cache/downloads/mods").c_str(), false);  // (where the rar is)
                else if (j.finished) mods_manager_retry(j.slot);
                else if (j.paused) mods_manager_resume_slot(j.slot);
                else mods_manager_pause_slot(j.slot);
            }
            ImGui::SameLine();
        }
        if (ImGui::Button(second)) {
            if (j.finished) mods_manager_dismiss(j.slot);
            else mods_manager_cancel_slot(j.slot);
        }
        ImGui::PopID();
    }
    ImGui::EndChild();
}

// ------------------------------------------------------------------ the page
static void remove_dialog(float sc) {
    if (g_pg.remove_ask) ImGui::OpenPopup("##remove_mod"), g_pg.remove_ask = false;
    ImGui::SetNextWindowSize(ImVec2(620 * sc, 0));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(24 * sc, 22 * sc));
    if (ImGui::BeginPopupModal("##remove_mod", NULL, ImGuiWindowFlags_NoTitleBar | ImGuiWindowFlags_NoResize | ImGuiWindowFlags_AlwaysAutoResize)) {
        big_text(("Remove " + installed_title(g_pg.remove_name.c_str()) + "?").c_str(), 1.15f);
        small_text(g_pg.remove_delete ? "Its files and its download are deleted for good."
                                      : "Its files move to cache/removed and its download is kept, so putting it back needs no new download.",
                   g_pg.remove_delete ? PAL_ERR_V4 : PAL_TEXT2_V4);
        ImGui::Checkbox("Also delete its files and download", &g_pg.remove_delete);
        const float bw = (ImGui::GetContentRegionAvail().x - ImGui::GetStyle().ItemSpacing.x) * 0.5f;
        if (danger(g_pg.remove_delete ? "Delete" : "Remove", ImVec2(bw, 0))) {
            bool textures = false;
            for (int i = 0; i < g_snap.installed_n; i++)
                if (g_pg.remove_name == g_snap.installed[i].name) textures = g_snap.installed[i].type == MODS_TYPE_TEXTURES;
            mods_manager_remove(g_pg.remove_name.c_str(), g_pg.remove_delete);
            if (textures) texpack_packs_rescan();
            g_pg.conf_sig = 0;
            ImGui::CloseCurrentPopup();
        }
        ImGui::SetItemDefaultFocus();
        ImGui::SameLine();
        if (ImGui::Button("Keep it", ImVec2(bw, 0)) || ImGui::IsKeyPressed(ImGuiKey_Escape, false) || ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false))
            ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }
    ImGui::PopStyleVar();
}

// (test, headless pictures) LARECOMP_MODS_SHOT=mine | linkle | mod:<id> | install:<id>,<id>... | drop:<path> | over
static std::vector<int> g_shot_ids;
static void shot_hook(void) {
    for (size_t i = 0; i < g_shot_ids.size(); i++)
        if (const ModsUiItem *b = browse_item(g_shot_ids[i])) {
            mods_manager_install_file(b->id, 0, b->title);
            g_shot_ids.erase(g_shot_ids.begin() + (long)i--);
        }
    static bool done;
    const char *s = getenv("LARECOMP_MODS_SHOT");
    if (done || !s) return;
    done = true;
    if (!strcmp(s, "mine")) g_pg.view = MINE;
    if (!strcmp(s, "linkle")) g_pg.view = LINKLE;
    if (!strncmp(s, "mod:", 4)) open_mod(atoi(s + 4));
    if (!strncmp(s, "drop:", 5)) drop_file(s + 5);
    if (!strcmp(s, "over")) g_drop_over = true;
    if (!strncmp(s, "install:", 8))
        for (const char *c = s + 8; c && *c; c = strchr(c, ',') ? strchr(c, ',') + 1 : NULL)
            g_shot_ids.push_back(atoi(c));  // (once the list is there, for their names)
}

void mods_tab_draw(float sc) {
    Page &pg = g_pg;
    if (!pg.inited && rt_data_root()) {
        mods_manager_init(rt_data_root());
        mods_manager_refresh();
        pg.inited = true;
    }
    shot_hook();
    mods_manager_snapshot(&g_snap);
    g_pic_budget = 2;
    const uint64_t sig = conflict_sig();
    if (sig != pg.conf_sig) mods_conflicts(rt_data_root(), &pg.conf), pg.conf_sig = sig;
    static unsigned packs_seen;  // a texture pack that just finished installing is used at once
    for (int i = 0; i < g_snap.jobs_n; i++)
        if (g_snap.jobs[i].finished && g_snap.jobs[i].ok && g_snap.jobs[i].seq > packs_seen) packs_seen = g_snap.jobs[i].seq, texpack_packs_rescan();
    const std::vector<Row> rows = installed_rows();

    ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(12 * sc, 7 * sc));
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(9 * sc, 10 * sc));
    const float page_left = ImGui::GetCursorScreenPos().x;

    // B / Esc goes back a page before it closes the window
    const bool popup = ImGui::IsPopupOpen("", ImGuiPopupFlags_AnyPopupId);
    if (!popup && !ui_text_busy() && (pg.view == MOD || pg.view == LINKLE) &&
        (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false))) {
        if (pg.view == MOD) pg.return_to = pg.mod, pg.view = pg.back;
        else pg.view = DISCOVER;
        if (pg.view == LINKLE) pg.back = DISCOVER;
        shell_note_back();
    }

    // ---- pinned: the two halves, search, Add
    if (pg.view == DISCOVER || pg.view == MINE) {
        if (chip("Discover", pg.view == DISCOVER)) pg.view = DISCOVER;
        ImGui::SameLine();
        if (chip(("My Mods  " + std::to_string(rows.size()) + "###mine").c_str(), pg.view == MINE)) pg.view = MINE;
        ImGui::SameLine();
        const float add = btn_w("+ Add"), sw = 330 * sc;
        align_right(sw + add + ImGui::GetStyle().ItemSpacing.x);
        ImGui::SetNextItemWidth(sw);
        if (pg.view == DISCOVER) ImGui::InputTextWithHint("##q", "Search mods or authors", pg.search, sizeof pg.search);
        else ImGui::InputTextWithHint("##qm", "Search your mods", pg.mine_search, sizeof pg.mine_search);
        ImGui::SameLine();
        if (ImGui::Button("+ Add")) ImGui::OpenPopup("##add");
        if (ImGui::BeginPopup("##add")) {
            static const SDL_DialogFileFilter types[] = {{"Mod archives (zip, 7z, rar)", "zip;7z;rar"}};
            if (ImGui::Selectable("From a zip, 7z or rar file...")) SDL_ShowOpenFileDialog(picked_file, NULL, ui_window(), types, 1, NULL, false);
            if (ImGui::Selectable("From a folder...")) SDL_ShowOpenFolderDialog(picked_folder, NULL, ui_window(), NULL, false);
            ImGui::Separator();
            if (ImGui::Selectable("Open the mods folder")) {
                const std::string dir = std::string(rt_data_root()) + "/mods";
                mkdir(dir.c_str(), 0755);
                open_url("file:///" + dir);
            }
            if (ImGui::Selectable("Reload the mod list", false, g_snap.busy ? ImGuiSelectableFlags_Disabled : 0)) mods_manager_refresh();
            ImGui::EndPopup();
        }
    }

    // ---- pinned: what went wrong, only when something did
    if (g_drop_refused) {
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(PAL_WARN_V4, "That file isn't a mod archive. Drop a zip, 7z or rar file, or a folder.");
        ImGui::SameLine();
        if (ImGui::Button("OK##drop")) g_drop_refused = false;
    }
    if (g_snap.op.set) {
        ImGui::AlignTextToFramePadding();
        const std::string line = std::string(g_snap.op.title) + ": " + g_snap.op.cause;
        const float bw = btn_w("Try again") + btn_w("Dismiss") + 2 * ImGui::GetStyle().ItemSpacing.x;
        ImGui::TextColored(PAL_ERR_V4, "%s", fit(ImGui::GetFont(), ImGui::GetFontSize(), line, ImGui::GetContentRegionAvail().x - bw).c_str());
        if (ImGui::IsItemHovered()) ImGui::SetTooltip("%s", g_snap.op.detail);
        ImGui::SameLine();
        align_right(bw - ImGui::GetStyle().ItemSpacing.x);
        ImGui::BeginDisabled(g_snap.op.action == MODS_OP_NONE);
        if (ImGui::Button("Try again##op")) mods_manager_retry_op();
        ImGui::EndDisabled();
        ImGui::SameLine();
        if (ImGui::Button("Dismiss##op")) mods_manager_dismiss_op();
    }

    // ---- the view, and the downloads under it
    const float bar = strip_h(sc);
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_CLEAR_V4);
    ImGui::BeginChild("##mods_body", ImVec2(0, bar > 0 ? -(bar + ImGui::GetStyle().ItemSpacing.y) : 0), ImGuiChildFlags_None,
                      ImGuiWindowFlags_NavFlattened | ImGuiWindowFlags_NoScrollbar | ImGuiWindowFlags_NoScrollWithMouse);
    switch (pg.view) {
    case MINE: mine(rows, sc); break;
    case MOD: mod_page(sc); break;
    case LINKLE: linkle_page(sc); break;
    default: discover(sc);
    }
    ImGui::EndChild();
    ImGui::PopStyleColor();
    if (bar > 0) strip(sc);
    remove_dialog(sc);
    ImGui::PopStyleVar(2);

    // Left moves between cards and columns; only from the leftmost one it goes to the rail (shell.mm).
    const ImGuiContext &g = *ImGui::GetCurrentContext();
    if (g.NavWindow && g.NavId) {
        const ImRect r = ImGui::WindowRectRelToAbs(g.NavWindow, g.NavWindow->NavRectRel[ImGuiNavLayer_Main]);
        if (r.Min.x > page_left + 12 * sc) shell_page_takes_left();
    }
}
