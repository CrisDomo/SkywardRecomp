// Two-pane settings pages (see option_rows.h): rows on the left, the selected / hovered row's description on the right.
#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string>
#include <unordered_map>
#include <vector>

#include "imgui.h"
#include "imgui_internal.h"  // (SetKeyOwner, NavCursorVisible)

#include "option_rows.h"
#include "palette.h"
#include "shell.h"

static float g_scale = 1;
static std::string g_desc_hover, g_desc_focus, g_desc_shown;  // this frame's hovered / selected row, and the last shown
static std::string g_desc_first;  // the page's first row (shown until a row is selected or hovered)
static float g_left_share = 0.56f;  // the rows pane's share of the width (Controls passes less)

static bool g_next_disabled;
void opt_disable_next(void) { g_next_disabled = true; }
static const char *g_next_reason;  // (why the next greyed-out row is: a line under it)
void opt_disable_next(const char *reason) { g_next_disabled = true, g_next_reason = reason; }
static bool g_next_restart;  // (the next row's setting applies on the next launch)
void opt_restart_next(void) { g_next_restart = true; }
static bool g_next_mark, g_next_warn, g_next_hl;
void opt_mark_next(void) { g_next_mark = true; }
void opt_highlight_next(void) { g_next_hl = true; }
void opt_warn_next(void) { g_next_warn = true; }
static int g_indent;
static int g_pane;  // (0 the left pane, 1 opt_split's right one)
static std::unordered_map<ImGuiID, int> g_ids;  // this page's rows so far, by id (two rows with one label)
static bool g_held;  // the last row's left / right has been held a while (steppers go faster)
void opt_indent(int step) { g_indent = g_indent + step < 0 ? 0 : g_indent + step; }

static std::string g_page;  // the page being drawn (opt_begin's id)
enum { RW_BUTTON = 1, RW_PRIMARY = 2, RW_STATUS = 4 };  // row styles (see below)
static int row(const char *label, const std::string &value, bool changed, const char *desc, bool upper = true,
               bool arrows = false, bool chevron = false, int style = 0);
bool opt_reset_page(const char *desc) {
    static double armed_at = -10;  // (the first press arms it for three seconds; the second one inside them resets)
    static std::string armed_page;
    bool armed = armed_page == g_page && ImGui::GetTime() - armed_at < 3.0;
    if (row("Reset this page", armed ? "Press again to confirm" : "", armed, desc, true, false, false) != 2) return false;
    if (!armed) {
        armed_at = ImGui::GetTime(), armed_page = g_page;
        return false;
    }
    armed_at = -10;
    return true;
}

void opt_begin(const char *id, float scale, float left_share) {
    g_page = id;
    g_scale = scale;
    g_left_share = left_share;
    sf_begin_page();
    {   // a new page starts on its own first row's description: the last page's text (another page's rows) was kept
        static std::string last_page;
        if (last_page != id) last_page = id, g_desc_shown.clear();
    }
    g_indent = 0;
    g_desc_hover.clear(), g_desc_focus.clear();
    ImVec2 avail = ImGui::GetContentRegionAvail();
    ImGui::PushID(id);
    ImGui::BeginChild("##rows", ImVec2(avail.x * g_left_share, avail.y), ImGuiChildFlags_None, ImGuiWindowFlags_NavFlattened);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(ImGui::GetStyle().ItemSpacing.x, 4 * scale));  // (rows close)
    g_desc_first.clear();
    g_ids.clear();
    g_pane = 0;
}

void opt_section(const char *title) {
    std::string t = title;
    for (char &c : t) c = (char)toupper((unsigned char)c);
    if (ImGui::GetCursorPosY() > ImGui::GetStyle().WindowPadding.y + 1) ImGui::Dummy(ImVec2(0, 10 * g_scale));
    if (g_ui_caption) ImGui::PushFont(g_ui_caption);
    ImGui::TextColored(PAL_DIM_V4, "%s", t.c_str());
    ImGui::GetWindowDrawList()->AddLine(ImVec2(ImGui::GetCursorScreenPos().x, ImGui::GetCursorScreenPos().y + 2 * g_scale),
                                        ImVec2(ImGui::GetWindowPos().x + ImGui::GetContentRegionAvail().x,
                                               ImGui::GetCursorScreenPos().y + 2 * g_scale), PAL_HAIRLINE, 1);
    if (g_ui_caption) ImGui::PopFont();
}

// One row: draws it, handles A / click and left / right while selected. Returns 2 (A / click), -1 / +1 (left / right) or 0.
// arrows: ◀ value ▶ (a choice of several, or a stepper): left / right step it, and the arrows click too
// chevron: a ">" on the right (opt_link)
// Row styles: a button is visibly a button (a pill around its label), the primary one is filled, and a status row is
// read-only information (dimmer, no hover highlight) so it cannot be mistaken for something to press.
static int row(const char *label, const std::string &value, bool changed, const char *desc, bool upper,
               bool arrows, bool chevron, int style) {
    const bool st_btn = (style & RW_BUTTON) != 0, st_prim = (style & RW_PRIMARY) != 0, st_status = (style & RW_STATUS) != 0;
    if (!shell_search_match(label, desc)) {  // (the search box hides rows that don't match)
        g_next_disabled = g_next_mark = g_next_warn = g_next_hl = g_next_restart = false, g_next_reason = NULL;
        return 0;
    }
    int idx = sf_rows();
    // The duplicate counter below starts again every frame: a page built without opt_begin (the launcher's Saves page)
    // never cleared it, so each row's id changed with every frame and its click (press and release, frames apart)
    // never landed.
    static int ids_frame = -1;
    if (ids_frame != ImGui::GetFrameCount()) ids_frame = ImGui::GetFrameCount(), g_ids.clear();
    // a label a row above already has (Save Editor: Bombs, Magic Powder under Equipment and Ammo) gets an id of its
    // own: two rows with one id share the controller's cursor - ImGui kept the later one's place, so Up / Down from
    // the first went on from the second (a row far below, or the edge of the view)
    int dup = g_ids[ImGui::GetID(label)]++;
    ImGui::PushID(label);
    if (dup) ImGui::PushID(dup);
    if (g_indent) ImGui::SetCursorPosX(ImGui::GetCursorPosX() + g_indent * 28 * g_scale);  // (an option of the row above)
    ImVec2 p = ImGui::GetCursorScreenPos();
    const char *reason = g_next_disabled ? g_next_reason : NULL;
    bool restart = g_next_restart;
    float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetFontSize() * (reason ? 2.45f : 1.36f);  // (a reason: a caption line under the label, inside the row)
    ImGui::PushStyleColor(ImGuiCol_NavCursor, PAL_CLEAR_V4);  // (the row's own border shows the selection)
    bool clicked = ImGui::InvisibleButton("##row", ImVec2(w, h), ImGuiButtonFlags_EnableNav);
    ImGui::PopStyleColor();
    bool off = g_next_disabled;  // (greyed out: still selectable, so its description shows, but it can't change)
    if (sf_take_first(!off)) {  // (a pending first-row focus: the first row that isn't greyed out)
        ImGui::SetFocusID(ImGui::GetItemID(), ImGui::GetCurrentWindow());
        ImGui::SetNavCursorVisible(true);
        // the page from its top when the row is in its first screen (its section title shows), else the row at the top
        if (ImGui::GetCursorPosY() < ImGui::GetWindowHeight()) ImGui::SetScrollY(0);
        else ImGui::SetScrollHereY(0);
    }
    if (sf_take_request(idx)) {  // (the shell's row request: Up / Down stepping)
        ImGui::SetFocusID(ImGui::GetItemID(), ImGui::GetCurrentWindow());
        ImGui::SetNavCursorVisible(true);
        ImGui::ScrollToItem(ImGuiScrollFlags_KeepVisibleEdgeY);
    }
    bool focused_now = ImGui::IsItemFocused();
    sf_add_row(dup ? (std::string(label) + " #" + std::to_string(dup + 1)).c_str() : label, g_pane, !off,
               focused_now, arrows || chevron);
    bool mark = g_next_mark, warn = g_next_warn, hl = g_next_hl;
    g_next_disabled = g_next_mark = g_next_warn = g_next_hl = g_next_restart = false, g_next_reason = NULL;
    bool hov = ImGui::IsItemHovered(), foc = ImGui::IsItemFocused() && ImGui::GetCurrentContext()->NavCursorVisible;
    int step = clicked && !off ? 2 : 0;
    g_held = false;
    if (foc && !off && (arrows || chevron)) {  // (only a value row owns left / right; the rest leave them for the shell's back)
        if (ImGui::IsKeyPressed(ImGuiKey_GamepadDpadLeft) || ImGui::IsKeyPressed(ImGuiKey_GamepadLStickLeft) ||
            ImGui::IsKeyPressed(ImGuiKey_LeftArrow))
            step = -1;
        if (ImGui::IsKeyPressed(ImGuiKey_GamepadDpadRight) || ImGui::IsKeyPressed(ImGuiKey_GamepadLStickRight) ||
            ImGui::IsKeyPressed(ImGuiKey_RightArrow))
            step = 1;
        for (ImGuiKey k : {ImGuiKey_GamepadDpadLeft, ImGuiKey_GamepadDpadRight, ImGuiKey_GamepadLStickLeft,
                           ImGuiKey_GamepadLStickRight, ImGuiKey_LeftArrow, ImGuiKey_RightArrow})
            if (ImGui::GetKeyData(k)->DownDuration > 1.0f) g_held = true;
        // left / right belong to the row (navigation would otherwise try to move sideways)
        for (ImGuiKey k : {ImGuiKey_GamepadDpadLeft, ImGuiKey_GamepadDpadRight, ImGuiKey_LeftArrow, ImGuiKey_RightArrow})
            ImGui::SetKeyOwner(k, ImGui::GetItemID());
    }
    if (foc) g_desc_focus = desc ? desc : "";
    if (hov) g_desc_hover = desc ? desc : "";
    if (g_desc_first.empty() && desc) g_desc_first = desc;

    ImDrawList *dl = ImGui::GetWindowDrawList();
    float r = 3 * g_scale, pad = 16 * g_scale, fs = ImGui::GetFontSize();
    if (st_prim) dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_ACCENT_A(60), r);  // (the one next thing on the page)
    else if (hl) dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_ACCENT_A(45), r);  // (a call-to-action row, e.g. Sponsor)
    if (!st_status && (hov || foc)) dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_WHITE_A(14), r);
    dl->AddLine(ImVec2(p.x, p.y + h), ImVec2(p.x + w, p.y + h), PAL_WHITE_A(15), 1);
    if (foc) dl->AddRect(p, ImVec2(p.x + w, p.y + h), st_status ? PAL_WHITE_A(70) : PAL_ACCENT, r, 0, 2 * g_scale);
    else if (mark || hl || st_prim) dl->AddRect(p, ImVec2(p.x + w, p.y + h), PAL_ACCENT_A(st_prim ? 200 : hl ? 200 : 130), r, 0, 1 * g_scale);
    std::string t = label;
    (void)upper;  // (labels keep their case: all capitals were hard to read; section titles stay capitals)
    float ty = reason ? p.y + fs * 0.3f : p.y + (h - fs) * 0.5f;
    const float tag_w = restart ? ImGui::CalcTextSize("Restart").x + fs * 0.7f : 0;
    float left_edge = 1e9f;  // (where the value block starts: the Restart tag sits left of it)
    ImU32 label_col = off ? PAL_OFF : st_status ? PAL_TEXT2 : hl ? PAL_ACCENT : PAL_TEXT;  // (greyed out / read-only: dim)
    {   // a label that would run into the value is cut short with "..." (the description shows the whole row)
        float fsz = ImGui::GetFontSize(), reserve = ImGui::CalcTextSize(value.c_str()).x + (value.empty() ? 0 : fsz);
        if (arrows && !value.empty()) reserve += fsz * 0.42f * 2 + fsz * 0.55f * 3;
        if (chevron) reserve += fsz * 0.75f;
        reserve += tag_w;
        if (st_btn || st_prim) reserve += 0;  // (the pill hugs the label; the cut below keeps it inside)
        float room = w - 2 * pad - reserve;
        if (room > fsz && ImGui::CalcTextSize(t.c_str()).x > room) {
            while (t.size() > 1 && ImGui::CalcTextSize((t + "...").c_str()).x > room) t.pop_back();
            t += "...";
        }
    }
    if (st_btn || st_prim) {  // the pill that says "this is a button"
        const float tw = ImGui::CalcTextSize(t.c_str()).x, bh = fs * 1.30f;
        const ImVec2 b0(p.x + pad - 8 * g_scale, p.y + (h - bh) * 0.5f), b1(b0.x + tw + 16 * g_scale, b0.y + bh);
        dl->AddRectFilled(b0, b1, foc || hov ? PAL_ACCENT_A(80) : PAL_ACCENT_A(40), 7 * g_scale);
        dl->AddRect(b0, b1, foc ? PAL_ACCENT : PAL_ACCENT_A(170), 7 * g_scale, 0, (foc ? 1.6f : 1.0f) * g_scale);
    }
    dl->AddText(ImVec2(p.x + pad, ty), label_col, t.c_str());
    float right = p.x + w - pad;  // (the value's right edge)
    if (arrows && !value.empty()) {  // ◀ value ▶, drawn (the fonts have no arrow glyphs); a click on one steps
        float aw = fs * 0.42f, gap = fs * 0.55f, cy = ty + fs * 0.52f;
        float rx = right - aw, lx = rx - gap - ImGui::CalcTextSize(value.c_str()).x - gap - aw;
        ImU32 ac = off ? PAL_OFF : hov || foc ? PAL_ACCENT : PAL_TEXT2;
        dl->AddTriangleFilled(ImVec2(lx, cy), ImVec2(lx + aw, cy - aw * 0.75f), ImVec2(lx + aw, cy + aw * 0.75f), ac);
        dl->AddTriangleFilled(ImVec2(rx + aw, cy), ImVec2(rx, cy - aw * 0.75f), ImVec2(rx, cy + aw * 0.75f), ac);
        if (clicked && !off) {
            float mx = ImGui::GetIO().MousePos.x, hit = gap;
            if (mx >= lx - hit && mx <= lx + aw + hit) step = -1;
            else if (mx >= rx - hit && mx <= rx + aw + hit) step = 1;
        }
        right = rx - gap;
        left_edge = lx;
    }
    if (chevron) {  // ">", drawn (as the arrows above)
        float cw = fs * 0.2f, cy = ty + fs * 0.52f;
        ImU32 cc = off ? PAL_OFF : hov || foc ? PAL_ACCENT : PAL_TEXT2;
        const ImVec2 pts[] = {ImVec2(right - cw, cy - cw * 1.1f), ImVec2(right, cy), ImVec2(right - cw, cy + cw * 1.1f)};
        dl->AddPolyline(pts, 3, cc, 0, 2.6f * g_scale);
        right -= cw + fs * 0.55f;
        if (step == 1) step = 2;  // (Right opens it too)
    }
    if (!value.empty()) {
        float vw = ImGui::CalcTextSize(value.c_str()).x, vx = right - vw;
        dl->AddText(ImVec2(vx, ty), off ? PAL_OFF : warn ? PAL_ERR
                                    : changed ? PAL_TEXT : PAL_TEXT2, value.c_str());
        if (vx < left_edge) left_edge = vx;
    }
    if (restart && left_edge < 1e8f) {
        float tx = left_edge - tag_w + fs * 0.35f, tw = ImGui::CalcTextSize("Restart").x;
        dl->AddRect(ImVec2(tx - 4 * g_scale, ty + 1 * g_scale), ImVec2(tx + tw + 4 * g_scale, ty + fs * 0.95f),
                    PAL_HAIRLINE, 3 * g_scale, 0, 1);
        dl->AddText(g_ui_caption ? g_ui_caption : ImGui::GetFont(), 0, ImVec2(tx, ty), off ? PAL_OFF : PAL_DIM, "Restart");
    }
    if (reason)
        dl->AddText(g_ui_caption ? g_ui_caption : ImGui::GetFont(), 0, ImVec2(p.x + pad, p.y + fs * 1.35f), PAL_DIM, reason);
    if (dup) ImGui::PopID();
    ImGui::PopID();
    return step;
}

bool opt_toggle(const char *label, bool *v, bool def, const char *desc) {
    if (!row(label, *v ? "On" : "Off", *v != def, desc)) return false;  // (any step flips it)
    *v = !*v;
    return true;
}

bool opt_choice(const char *label, int *v, const char *const *names, int n, int def, const char *desc, bool wrap) {
    int cur = *v >= 0 && *v < n ? *v : 0;
    int step = row(label, names[cur], cur != def, desc, true, true);
    if (!step) return false;
    int nv = cur + (step == 2 ? 1 : step);
    nv = wrap ? (nv + n) % n : nv < 0 ? 0 : nv >= n ? n - 1 : nv;
    if (nv == cur) return false;
    *v = nv;
    return true;
}

bool opt_slider(const char *label, float *v, float lo, float hi, float step, float def, const char *fmt, const char *desc) {
    char buf[32];
    snprintf(buf, sizeof buf, fmt, *v);
    int s = row(label, buf, fabsf(*v - def) > step * 0.01f, desc, true, true);
    if (!s) return false;
    float eps = step * 0.01f, n = roundf(*v / step) * step + (s == 2 ? step : s * step);
    if (s == 2 && n > hi + eps) n = lo;  // (A / click past the top wraps to the bottom; left / right stop at the ends)
    *v = n < lo ? lo : n > hi ? hi : n;
    return true;
}

bool opt_int(const char *label, int *v, int lo, int hi, int step, int def, const char *fmt, const char *desc,
             const char *lo_name) {
    char buf[48];
    if (lo_name && *v == lo) snprintf(buf, sizeof buf, "%s", lo_name);
    else snprintf(buf, sizeof buf, fmt, *v);
    int s = row(label, buf, *v != def, desc, true, true);
    if (!s) return false;
    int d = s == 2 ? step : s * step * (g_held && hi - lo > 40 * step ? 10 : 1);
    int n = *v + d;
    if (s == 2 && n > hi) n = lo;  // (A / click past the top wraps; left / right stop at the ends)
    n = n < lo ? lo : n > hi ? hi : n;
    if (n == *v) return false;
    *v = n;
    return true;
}

bool opt_button(const char *label, const char *desc) { return row(label, "", false, desc, true, false, false, RW_BUTTON) == 2; }
bool opt_button_value(const char *label, const char *value, const char *desc) {
    return row(label, value ? value : "", false, desc, true, false, false, RW_BUTTON) == 2;
}
bool opt_primary_button(const char *label, const char *desc) {
    return row(label, "", false, desc, true, false, false, RW_PRIMARY | RW_BUTTON) == 2;
}
void opt_status(const char *label, const char *value, const char *desc) {
    row(label, value ? value : "", false, desc, true, false, false, RW_STATUS);
}

bool opt_action(const char *label, const char *value, const char *desc, bool upper, bool changed) {
    return row(label, value ? value : "", changed, desc, upper) == 2;
}

bool opt_link(const char *label, const char *desc) { return row(label, "", false, desc, true, false, true) == 2; }

// the left pane's end: its child window, and the description the right pane shows
static void left_end(void) {
    ImGui::PopStyleVar();
    if (const char *t = getenv("LARECOMP_OPT_SCROLL")) ImGui::SetScrollY(ImGui::GetScrollMaxY() * (float)atof(t));  // (test)
    ImGui::EndChild();
    // the description: the hovered row (mouse) wins, else the selected one (controller), else the last shown
    if (!g_desc_hover.empty()) g_desc_shown = g_desc_hover;
    else if (!g_desc_focus.empty()) g_desc_shown = g_desc_focus;
    else if (g_desc_shown.empty()) g_desc_shown = g_desc_first;
}

// the right pane's child window, after a gold line between the two
static void right_begin(const char *id, ImGuiWindowFlags flags) {
    ImGui::SameLine(0, 0);
    ImVec2 p = ImGui::GetCursorScreenPos(), avail = ImGui::GetContentRegionAvail();
    float gap = 24 * g_scale;
    ImGui::GetWindowDrawList()->AddLine(ImVec2(p.x + gap * 0.5f, p.y), ImVec2(p.x + gap * 0.5f, p.y + avail.y),
                                        PAL_HAIRLINE, 1.0f);
    ImGui::SetCursorScreenPos(ImVec2(p.x + gap, p.y));
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(22 * g_scale, 10 * g_scale));
    ImGui::BeginChild(id, ImVec2(0, avail.y), ImGuiChildFlags_AlwaysUseWindowPadding, flags);
    ImGui::PopStyleVar();
}

void opt_desc_text(void) {
    ImGui::PushTextWrapPos(0);
    ImGui::TextUnformatted(g_desc_shown.c_str());
    ImGui::PopTextWrapPos();
}

extern "C" bool input_kbm_last(void);  // runtime/hle/input.c: the keyboard or mouse was used last (not a controller)

// The keys for the device in use, at the bottom of the description pane.
static void key_hints(void) {
    const char *t = input_kbm_last() ? "Click or Enter: change    Left / Right: step    Esc: back"
                                     : "A: change    Left / Right: step    B: back";
    float wrap = ImGui::GetContentRegionAvail().x, h = ImGui::CalcTextSize(t, NULL, false, wrap).y;
    float y = ImGui::GetWindowHeight() - h - 10 * g_scale;
    if (y > ImGui::GetCursorPosY()) ImGui::SetCursorPosY(y);  // (a long description pushes it down instead)
    ImGui::PushStyleColor(ImGuiCol_Text, PAL_DIM_V4);
    ImGui::PushTextWrapPos(0);
    ImGui::TextUnformatted(t);
    ImGui::PopTextWrapPos();
    ImGui::PopStyleColor();
}

void opt_end(void) {
    left_end();
    right_begin("##desc", ImGuiWindowFlags_NoNav);
    opt_desc_text();
    key_hints();
    ImGui::EndChild();
    ImGui::PopID();
}

void opt_split(void) {
    left_end();
    right_begin("##right", ImGuiWindowFlags_None);
    g_pane = 1;
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(ImGui::GetStyle().ItemSpacing.x, 4 * g_scale));  // (as the left)
    g_indent = 0;
}

void opt_split_end(void) {
    ImGui::PopStyleVar();
    ImGui::EndChild();
    ImGui::PopID();
}
