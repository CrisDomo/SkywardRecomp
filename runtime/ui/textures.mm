// Textures page (start screen): Henriko Magnifico's 4K pack and any other Kenji-NX texture pack. A pack is a mod
// under runtime/mods (its files sit in <data>/textures, or mods/off_<name> while it is turned off) and the replacement
// itself is a Vulkan renderer feature; this page shows and edits that state. The pack is never downloaded or bundled:
// the link row opens the author's page and the player brings the files.
#include <SDL3/SDL.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <math.h>
#include <cctype>
#include <string>
#include <vector>

#include "imgui.h"
#include "palette.h"
#include "platform.h"  // (mkdir(p, m) on Windows)

extern "C" {
#include "../paths.h"
#include "../settings.h"
#include "mods/mods_install.h"
#include "mods/mods_manager.h"
#include "../nvn/texpack_packs.h"  // texpack_packs_rescan: packs come and go without a restart (nvn/vulkan/textures.c)
}

extern "C" const char *support_texpack_url(void);  // support.mm: the pack's download page
extern "C" SDL_Window *ui_window(void);            // the launcher window (nvn's device.c / metal.m): the pickers' parent
extern "C" bool input_kbm_last(void);              // runtime/hle/input.c: the keyboard or mouse was used last (not a controller)

// The installed list is read from disk once and kept (loading it stats every listed file, 568 for the 4K pack), not
// every frame. It reloads on the first draw after the page was away, right after an action, and at most once a second
// while it stays open.
static ModsInstalledList g_textures;
static bool g_pending;  // an action changed the list: reload before the next frame is drawn
static char g_error[160];  // the last action's plain reason ("" = none)

static void textures_refresh(bool force) {
    static double loaded_at = -1e9;
    double now = ImGui::GetTime();
    if (!force && now - loaded_at < 1.0) return;
    const char *root = rt_data_root();
    mods_installed_free(&g_textures);
    if (root && *root) mods_installed_load(root, &g_textures);
    loaded_at = now;
}

static void tex_size(uint64_t bytes, char *out, size_t n) {
    if (bytes >= 1000000000ull) snprintf(out, n, "%.1f GB", (double)bytes / 1e9);
    else snprintf(out, n, "%.0f MB", (double)bytes / 1e6);
}

// The page's size line needs a stat per file (568 for the 4K pack) and each PNG's IHDR; that walk runs once per list
// state, keyed by what the loaded list already gives (name + files_n + bytes), never per frame. Updates only add a new
// key (the old one stops matching), so the cache stays bounded by the installs done in one launcher session.
struct PackBytes { std::string key; uint64_t disk, vram; };
static std::vector<PackBytes> g_pack_bytes;

static void pack_bytes(const char *root, const ModsInstalled &m, uint64_t *disk, uint64_t *vram) {
    char key[192];
    snprintf(key, sizeof key, "%s|%d|%llu", m.name, m.files_n, (unsigned long long)m.bytes);
    for (const PackBytes &p : g_pack_bytes)
        if (p.key == key) {
            *disk = p.disk, *vram = p.vram;
            return;
        }
    *disk = m.bytes, *vram = 0;  // the list's own total is the fallback if the sidecar can't be read
    if (mods_texture_pack_bytes(root, m.name, disk, vram) && g_pack_bytes.size() < 128)
        g_pack_bytes.push_back({key, *disk, *vram});
}

// The pack's files are in textures/ when it is on, in mods/off_<name> when it is off.
static void open_pack_folder(const char *root, const ModsInstalled *m) {
    char dir[1100];
    if (m->enabled) snprintf(dir, sizeof dir, "%s/textures", root);
    else snprintf(dir, sizeof dir, "%s/mods/off_%s", root, m->name);
    mkdir(dir, 0755);
    SDL_OpenURL(("file:///" + std::string(dir)).c_str());
}

// The install pickers sit above the rows, outside the focus manager (the Mods page's toolbar): the mod manager runs
// the install on its own thread (zip unpacks to staging; a picked folder is read-only staging), so the page never blocks.
static void SDLCALL picked_pack_zip(void *user, const char *const *files, int) {
    (void)user;
    if (files && files[0]) mods_manager_install_local(files[0]);
}
static void SDLCALL picked_pack_folder(void *user, const char *const *files, int) {
    (void)user;
    if (files && files[0]) mods_manager_install_local_folder(files[0]);
}

// The mapper's refusal also covers every drop with nothing usable in it; on this page that means no pack files.
static const char *job_reason(const ModsJobUi &j) {
    if (!j.err[0]) return "see the Mods page";
    if (!strcmp(j.err, "this mod isn't a romfs mod or a texture pack")) return "no textures found in that download";
    return j.err;
}

// A pack's title is often all capitals with a platform tag and a version ("... 4K 1.1.0C (SWITCH) (4K)"): show it in
// title case without the bracketed parts, and the version on its own so it can be a chip.
static std::string pretty_pack_title(const char *raw, std::string *version) {
    std::string s = raw ? raw : "", plain;
    int depth = 0;
    for (char c : s) {
        if (c == '(' || c == '[') depth++;
        else if ((c == ')' || c == ']') && depth) depth--;
        else if (!depth) plain += c;
    }
    std::vector<std::string> words;
    std::string cur;
    for (char c : plain) {
        if (c == ' ' || c == '\t') {
            if (!cur.empty()) words.push_back(cur), cur.clear();
        } else cur += c;
    }
    if (!cur.empty()) words.push_back(cur);

    bool caps = true;
    for (unsigned char c : plain)
        if (islower(c)) caps = false;

    std::string out;
    for (std::string w : words) {
        bool has_digit = false, looks_version = false;
        for (unsigned char c : w)
            if (isdigit(c)) has_digit = true;
        if (has_digit && w.find('.') != std::string::npos && isdigit((unsigned char)w[0])) looks_version = true;
        if (looks_version && version && version->empty()) {
            for (char &c : w) c = (char)tolower((unsigned char)c);
            *version = "v" + w;
            continue;
        }
        if (caps && !has_digit)
            for (size_t i = 0; i < w.size(); i++) w[i] = (char)(i == 0 ? toupper((unsigned char)w[i]) : tolower((unsigned char)w[i]));
        out += (out.empty() ? "" : " ") + w;
    }
    return out.empty() ? s : out;
}

// A card behind a group of rows: a darker panel with rounded corners, sized to its rows. Every card_begin is closed by
// card_end on the same frame (the balance test counts them).
static void card_begin(const char *id, float scale) {
    ImGui::PushStyleColor(ImGuiCol_ChildBg, PAL_PANEL_DARK_V4(0.86f));
    ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 10 * scale);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(14 * scale, 10 * scale));
    ImGui::BeginChild(id, ImVec2(ImGui::GetContentRegionAvail().x, 0), ImGuiChildFlags_AutoResizeY,
                      ImGuiWindowFlags_NavFlattened);
}
static void card_end(void) {
    ImGui::EndChild();
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();
}

// An On / Off switch: a small pill that reads as the state. True when pressed.
static bool switch_btn(const char *id, bool on, float scale) {
    std::string lbl = std::string(on ? "On" : "Off") + "##" + id;
    ImGui::PushStyleColor(ImGuiCol_Button, on ? PAL_ACCENT_DIM_V4 : PAL_NAVY_V4);
    ImGui::PushStyleColor(ImGuiCol_Text, on ? PAL_WHITE_V4 : PAL_DIM_V4);
    bool hit = ImGui::Button(lbl.c_str(), ImVec2(64 * scale, 0.0f));
    ImGui::PopStyleColor(2);
    return hit;
}

// A small label pill (a count, a version, a tag). Drawn where the cursor is; the caller puts SameLine() before the next.
static void chip(const char *t, ImU32 bg, ImU32 fg, float scale) {
    ImVec2 ts = ImGui::CalcTextSize(t);
    ImVec2 p = ImGui::GetCursorScreenPos();
    ImVec2 sz(ts.x + 14 * scale, ts.y + 6 * scale);
    ImDrawList *dl = ImGui::GetWindowDrawList();
    dl->AddRectFilled(p, ImVec2(p.x + sz.x, p.y + sz.y), bg, 6 * scale);
    dl->AddText(ImVec2(p.x + 7 * scale, p.y + 3 * scale), fg, t);
    ImGui::Dummy(sz);
}

// The one footer bar under both columns: a single line, never wrapped.
static void draw_textures_footer(float scale) {
    ImVec2 p = ImGui::GetCursorScreenPos();
    float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetFrameHeight();
    ImDrawList *dl = ImGui::GetWindowDrawList();
    dl->AddRectFilled(p, ImVec2(p.x + w, p.y + h), PAL_SCRIM, 4.0f * scale);
    const char *hint = input_kbm_last() ? "Enter: Toggle | Esc: Back" : "A: Toggle | B: Back";
    ImVec2 ts = ImGui::CalcTextSize(hint);
    dl->AddText(ImVec2(p.x + 8.0f * scale, p.y + (h - ts.y) * 0.5f), PAL_DIM, hint);
    ImGui::Dummy(ImVec2(w, h));
}

extern "C" void textures_draw(float scale) {
    const char *root = rt_data_root();
    bool can_act = root && *root;
    if (can_act) mods_manager_init(root);  // idempotent: installs must work even if the Mods page was never opened

    // The manager's job state: a job that finished since the last draw reloads the list now, not at the next 1 Hz tick.
    static unsigned g_jobs_finished;  // bit per manager slot (finished at the last draw)
    ModsSnapshot snap;
    mods_manager_snapshot(&snap);
    unsigned finished = 0;
    bool running = false;
    for (int i = 0; i < snap.jobs_n; i++) {
        if (snap.jobs[i].finished) finished |= 1u << snap.jobs[i].slot;
        else running = true;
    }
    if (finished & ~g_jobs_finished) g_pending = true, texpack_packs_rescan();  // (a new pack: in use at once)
    g_jobs_finished = finished;

    textures_refresh(g_pending);
    g_pending = false;

    ImVec2 avail = ImGui::GetContentRegionAvail();
    float footer_bar_h = ImGui::GetFrameHeight() + 2.0f * ImGui::GetStyle().ItemSpacing.y;
    float body_h = avail.y - footer_bar_h;
    if (body_h < 220.0f * scale) body_h = 220.0f * scale;
    float gap = 14.0f * scale;
    float left_w = (avail.x - gap) * 0.58f;
    float right_w = avail.x - gap - left_w;

    ImGui::PushID("##textures_page");
    ImGui::PushStyleVar(ImGuiStyleVar_ChildRounding, 6.0f * scale);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(16.0f * scale, 16.0f * scale));
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, ImVec2(10.0f * scale, 10.0f * scale));
    ImGui::PushStyleVar(ImGuiStyleVar_FramePadding, ImVec2(10.0f * scale, 6.0f * scale));

    // ===== LEFT (~58%): global settings, then the installed packs =====
    ImGui::BeginChild("##tex_left", ImVec2(left_w, body_h), ImGuiChildFlags_None, ImGuiWindowFlags_None);

    for (int i = 0; i < snap.jobs_n; i++) {
        const ModsJobUi &j = snap.jobs[i];
        if (j.finished) continue;
        float frac = j.total ? (float)((double)j.done / (double)j.total) : 0.0f;
        ImGui::Text("%s  %s", j.title, j.status);
        ImGui::ProgressBar(frac, ImVec2(-1, 12 * scale), j.total ? "" : j.status);
    }
    if (running && ImGui::Button("Cancel installs##tex")) mods_manager_cancel();
    for (int i = 0; i < snap.jobs_n; i++) {
        const ModsJobUi &j = snap.jobs[i];
        if (!j.finished) continue;
        if (j.ok) ImGui::TextColored(PAL_OK_V4, "Installed: %s - in use now.", j.title);
        else ImGui::TextColored(PAL_ERR_V4, "Install failed: %s - %s", j.title, job_reason(j));
        ImGui::SameLine();
        if (ImGui::SmallButton((std::string("Dismiss##tex") + std::to_string(j.slot)).c_str()))
            mods_manager_dismiss(j.slot);
    }
    if (g_error[0]) {
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(PAL_ERR_V4, "%s", g_error);
        ImGui::PopTextWrapPos();
    }

    // Global settings card: the replacement switch and the resolution cap
    card_begin("##card_global", scale);
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_TEXT_V4, "Texture Replacement");
    ImGui::SameLine();
    {
        float sx = ImGui::GetContentRegionMax().x - 64 * scale;
        if (sx > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(sx);
    }
    if (switch_btn("tr", g_settings.texpack, scale)) {
        g_settings.texpack = !g_settings.texpack;
        settings_save();
    }
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("Off uses the game's own textures. Applies at once.");
    ImGui::PopTextWrapPos();

    static const char *const cap_names[] = {"Full (4K)", "2K", "1K"};
    static const int cap_values[] = {0, 2048, 1024};
    int cap = g_settings.texpack_max == 2048 ? 1 : g_settings.texpack_max == 1024 ? 2 : 0;
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_TEXT_V4, "Max Resolution");
    {
        // < [name] > : the value sits centred between the two arrow buttons
        float bw = ImGui::GetFrameHeight();
        float tw = 0.0f;
        for (const char *n : cap_names) tw = fmaxf(tw, ImGui::CalcTextSize(n).x);
        float area = tw + 16.0f * scale, spc = ImGui::GetStyle().ItemSpacing.x;
        float sx = ImGui::GetContentRegionMax().x - (bw + spc + area + spc + bw);
        ImGui::SameLine();
        if (sx > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(sx);
        if (ImGui::Button("<##cap", ImVec2(bw, bw))) {
            cap = (cap + 2) % 3;
            g_settings.texpack_max = cap_values[cap];
            settings_save();
        }
        ImGui::SameLine();
        float ax = ImGui::GetCursorPosX();
        ImGui::SetCursorPosX(ax + (area - ImGui::CalcTextSize(cap_names[cap]).x) * 0.5f);
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(PAL_WHITE_V4, "%s", cap_names[cap]);
        ImGui::SameLine();
        ImGui::SetCursorPosX(ax + area + spc);
        if (ImGui::Button(">##cap", ImVec2(bw, bw))) {
            cap = (cap + 1) % 3;
            g_settings.texpack_max = cap_values[cap];
            settings_save();
        }
    }
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("Caps each pack image at upload. Lower sizes save VRAM. Applies at once.");
    ImGui::PopTextWrapPos();
    card_end();

    // Installed packs: dimmed while texture replacement is off, so the state reads at a glance
    const bool tex_on = g_settings.texpack;
    int textures_n = 0;
    for (int i = 0; i < g_textures.n; i++)
        if (g_textures.items[i].type == MODS_TYPE_TEXTURES) textures_n++;
    if (!textures_n) {
        card_begin("##card_none", scale);
        ImGui::TextColored(PAL_TEXT_V4, "No texture pack installed yet.");
        ImGui::TextDisabled("Import one on the right, or get the 4K pack.");
        card_end();
    }
    static char rm_name[128], rm_title[160];  // the pack Remove was pressed for (its confirmation modal below)
    static bool rm_delete, rm_open;           // the modal's box: also delete the files (off unless ticked)
    for (int i = 0; can_act && i < g_textures.n; i++) {
        ModsInstalled &m = g_textures.items[i];
        if (m.type != MODS_TYPE_TEXTURES) continue;
        std::string card_id = std::string("##card_") + m.name;
        ImGui::PushStyleVar(ImGuiStyleVar_Alpha, tex_on ? 1.0f : 0.5f);
        card_begin(card_id.c_str(), scale);

        std::string version;
        std::string title = pretty_pack_title(m.title, &version);
        ImGui::AlignTextToFramePadding();
        ImGui::TextColored(PAL_TEXT_V4, "%s", title.c_str());
        if (!version.empty()) {
            ImGui::SameLine();
            chip(version.c_str(), PAL_NAVY, PAL_TEXT2, scale);
        }
        ImGui::SameLine();
        {
            float sx = ImGui::GetContentRegionMax().x - 64 * scale;
            if (sx > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(sx);
        }
        if (switch_btn((std::string("en_") + m.name).c_str(), m.enabled, scale)) {
            char err[160];
            if (mods_install_set_enabled(root, m.name, !m.enabled, err, sizeof err)) {
                m.enabled = !m.enabled;
                g_error[0] = 0, g_pending = true;
                texpack_packs_rescan();  // (its files just moved in or out of textures/)
            } else snprintf(g_error, sizeof g_error, "%s", err);
        }

        char size[32], vram[32];
        uint64_t disk = m.bytes, vid = 0;
        pack_bytes(root, m, &disk, &vid);
        tex_size(disk, size, sizeof size);
        tex_size(vid, vram, sizeof vram);
        char cnt[48], dsk[48], vr[48];
        snprintf(cnt, sizeof cnt, "%d texture%s", m.files_n, m.files_n == 1 ? "" : "s");
        snprintf(dsk, sizeof dsk, "%s disk", size);
        snprintf(vr, sizeof vr, "~%s VRAM", vram);
        chip(cnt, PAL_NAVY, PAL_TEXT2, scale);
        ImGui::SameLine();
        chip(dsk, PAL_NAVY, PAL_TEXT2, scale);
        ImGui::SameLine();
        chip(vr, PAL_NAVY, PAL_TEXT2, scale);
        if (ImGui::IsItemHovered())
            ImGui::SetTooltip("VRAM is estimated at each pack image's full RGBA8 size (w x h x 4). DDS files are "
                              "compressed and count 0.");

        if (ImGui::Button((std::string("Open Folder##of_") + m.name).c_str()))
            open_pack_folder(root, &m);
        ImGui::SameLine();
        {
            float rw = ImGui::CalcTextSize("Remove").x + 2.0f * ImGui::GetStyle().FramePadding.x;
            float rx = ImGui::GetContentRegionMax().x - rw;
            if (rx > ImGui::GetCursorPosX()) ImGui::SetCursorPosX(rx);
        }
        ImGui::PushStyleColor(ImGuiCol_Text, PAL_ERR_V4);
        if (ImGui::Button((std::string("Remove##rm_") + m.name).c_str())) {
            snprintf(rm_name, sizeof rm_name, "%s", m.name);
            snprintf(rm_title, sizeof rm_title, "%s", title.c_str());
            rm_delete = false;
            rm_open = true;
        }
        ImGui::PopStyleColor();
        card_end();
        ImGui::PopStyleVar();
    }
    ImGui::EndChild(); // ##tex_left

    // ===== RIGHT (~42%): add a pack, the featured pack =====
    ImGui::SameLine(0.0f, gap);
    ImGui::BeginChild("##tex_right", ImVec2(right_w, body_h), ImGuiChildFlags_None, ImGuiWindowFlags_None);

    card_begin("##card_add", scale);
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_TEXT_V4, "Add Texture Pack");
    ImGui::BeginDisabled(!can_act);
    static const SDL_DialogFileFilter pack_filter[] = {{"Texture pack (zip)", "zip"}};
    float half = (ImGui::GetContentRegionAvail().x - ImGui::GetStyle().ItemSpacing.x) * 0.5f;
    float bh = ImGui::GetFrameHeight() + 6.0f * scale;
    if (ImGui::Button("Import ZIP##tex", ImVec2(half, bh)))
        SDL_ShowOpenFileDialog(picked_pack_zip, NULL, ui_window(), pack_filter, 1, NULL, false);
    ImGui::SameLine();
    if (ImGui::Button("Import Folder##tex", ImVec2(half, bh)))
        SDL_ShowOpenFolderDialog(picked_pack_folder, NULL, ui_window(), NULL, false);
    ImGui::EndDisabled();
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("Supports .zip archives or extracted texture folders.");
    ImGui::PopTextWrapPos();
    card_end();

    card_begin("##card_feat", scale);
    chip("RECOMMENDED - FREE", PAL_ACCENT_DIM, PAL_WHITE_A(255), scale);
    ImGui::AlignTextToFramePadding();
    ImGui::TextColored(PAL_TEXT_V4, "Skyward Sword 4K Pack");
    ImGui::TextDisabled("by Henriko Magnifico");
    ImGui::PushStyleColor(ImGuiCol_Button, PAL_ACCENT_DIM_V4);
    if (ImGui::Button("Download 4K Pack##dl4k", ImVec2(-FLT_MIN, bh)))
        SDL_OpenURL(support_texpack_url());
    ImGui::PopStyleColor();
    ImGui::PushTextWrapPos(0);
    ImGui::TextDisabled("Opens the pack's download page in your browser.");
    ImGui::PopTextWrapPos();
    card_end();

#ifdef __APPLE__
    ImGui::PushTextWrapPos(0);
    ImGui::TextColored(PAL_WARN_V4, "Texture packs need the Vulkan renderer and do not load with Metal yet.");
    ImGui::PopTextWrapPos();
#endif
    ImGui::EndChild(); // ##tex_right

    // Remove's confirmation: the default keeps the pack's files (cache/removed); the box deletes them for good
    if (rm_open) ImGui::OpenPopup("##rm_tex"), rm_open = false;
    if (ImGui::BeginPopupModal("##rm_tex", NULL, ImGuiWindowFlags_AlwaysAutoResize)) {
        ImGui::Text("Remove %s?", rm_title);
        ImGui::PushTextWrapPos(360 * scale);
        ImGui::TextWrapped("Its files are kept in cache/removed, so it can be put back by hand. The game's own files "
                           "are untouched.");
        ImGui::PopTextWrapPos();
        ImGui::Checkbox("Also delete its files from disk", &rm_delete);
        if (rm_delete) ImGui::TextColored(PAL_ERR_V4, "This can't be undone.");
        ImGui::Separator();
        ImGui::PushStyleColor(ImGuiCol_Button, PAL_DANGER_SOFT_V4);
        if (ImGui::Button(rm_delete ? "Delete##rm_ok" : "Remove##rm_ok")) {
            char err[160];
            if (mods_install_remove(root, rm_name, rm_delete, err, sizeof err)) {
                g_error[0] = 0, g_pending = true;
                texpack_packs_rescan();  // (its files left textures/)
            } else snprintf(g_error, sizeof g_error, "%s", err);
            ImGui::CloseCurrentPopup();
        }
        ImGui::PopStyleColor();
        ImGui::SameLine();
        if (ImGui::Button("Cancel##rm_no")) ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }

    ImGui::PopStyleVar(4);
    ImGui::PopID();

    // ===== footer: one full-width line under both columns =====
    ImGui::Spacing();
    draw_textures_footer(scale);
}
