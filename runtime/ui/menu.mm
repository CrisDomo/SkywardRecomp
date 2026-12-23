// In-game overlay menu built with Dear ImGui (Metal renderer on macOS, Vulkan elsewhere; input fed from SDL events).
//
// Threads: SDL events arrive on the main thread and are queued; the menu is laid out and drawn on the
// render thread inside backend_present, after the game image, into the same drawable.
#ifdef __APPLE__
#import <Metal/Metal.h>
#endif
#include <SDL3/SDL.h>
#include <math.h>
#include <pthread.h>
#include <atomic>
#include <string>
#include <vector>

#include "imgui.h"
#include "option_rows.h"
#include "palette.h"
#include "shell.h"
#include "mods.h"
#include "imgui_internal.h"  // (NavCursorVisible)
#include "osk.h"
#include "pad_nav.h"
#include "cursor.h"
#include "assets/fonts_data.h"
#ifdef __APPLE__
#include "imgui_impl_metal.h"
#else
#include "imgui_impl_vulkan.h"
extern "C" bool vk_imgui_backend_init(void);  // runtime/nvn/vulkan/imgui_glue.cpp
// runtime/nvn/vulkan/device.c: the command buffer ImGui records into (a secondary one the recorder thread executes in
// the window image's commands, or that buffer itself after the recorder caught up), then handed back
extern "C" void *vk_overlay_begin(void *window_cmd);
extern "C" void vk_overlay_end(void *window_cmd, void *cmd);
#endif

extern "C" {
#include "../autocal.h"  // the first-run calibration / the Recalibrate row
#include "../bench_hud.h"
#include "../hle.h"
#include "../settings.h"
#include "nvn/gpu_caps.h"
#ifndef __APPLE__
#include "nvn/vulkan/framegen_sched.h"   // the maker that would fill this row, and its cap
#endif  // engine availability, reason and the one selector: every upscaler row reads the table
#include "menu.h"
extern "C" void input_cursor_show(void);  // runtime/hle/input.c (main thread: this is the event loop's)
void input_reset(void);
extern "C" void difficulty_draw(float scale);  // difficulty.mm
extern "C" void randomizer_draw(float scale);  // randomizer.mm (SKY-94)
extern "C" void cheats_draw(float scale);  // cheats.mm
#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
extern "C" void fsr_install_menu_row(void);   // fsr_install.mm: "Install FSR", only while FSR's library is missing
extern "C" void dlss_install_menu_row(void);  // fsr_install.mm: "Install DLSS", on an NVIDIA GPU without its runtime
#endif
extern "C" void audio_output_apply(void);  // runtime/services/audio.c: the Sound output row applies at once
extern "C" int movie_av1_cpu_available(void);  // runtime/hle/movie.c: an AV1 CPU decoder (dav1d) in this FFmpeg build
void controls_tab_draw(float scale);  // controls_ui.mm
void build_page(float scale);  // build_page.mm (start screen only)
void support_draw(float scale);  // support.mm (start screen only)
void textures_draw(float scale);  // textures.mm (start screen only)
void visuals_draw(float scale);  // visuals.mm (start screen and the in-game F1 menu; the preset switches live)
bool input_free_cam_active(void);  // runtime/hle/input.c
bool controls_ui_took_back(void);
#include "../input_bind.h"
#include "../paths.h"
#include "../save_backup.h"
}
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

// ------------------------------------------------------------------ state shared with the main thread
static std::atomic<bool> g_open{false};
static std::atomic<bool> g_text_busy{false};  // a text field / the on-screen keyboard has the keys (render thread: ui_text_busy)
static std::atomic<bool> g_want_fullscreen_apply{false};

struct QEvent {
    enum { KEY, ANALOG, MOUSE_POS, MOUSE_BUTTON, WHEEL, TEXT } kind;
    ImGuiKey key;
    bool down;
    float value, x, y;
    int button;
    char text[32];
};
static pthread_mutex_t q_lock = PTHREAD_MUTEX_INITIALIZER;
static std::vector<QEvent> q_events;
static float g_pixel_density = 1;

static void push(const QEvent &e) {
    pthread_mutex_lock(&q_lock);
    q_events.push_back(e);
    pthread_mutex_unlock(&q_lock);
}

bool menu_is_open(void) { return g_open.load(); }
static void set_open(bool open);
extern "C" void menu_test_open(void) {
    set_open(true);
    if (getenv("LARECOMP_MENU_TAB")) { extern int g_tab_request_ext; g_tab_request_ext = atoi(getenv("LARECOMP_MENU_TAB")); }
}

void menu_tabs_focus(bool first_tab);
static void set_open(bool open) {
    if (open == g_open.load()) return;
    g_open.store(open);
    input_reset();  // nothing held while the menu had focus leaks into the game
    bind_capture_cancel();
    shell_search_clear();  // (a filter doesn't survive the menu closing)
    if (open) {
        input_cursor_show();  // the menu is clickable at once, not only after the mouse moves
        static bool opened;  // the controller's cursor: the first page the first time this session, later the selected one
        menu_tabs_focus(!opened);
        opened = true;
    }
    else { settings_save(); osk_cancel(); g_text_busy = false; }
}

static ImGuiKey key_from_scancode(SDL_Scancode sc) {
    switch (sc) {
    case SDL_SCANCODE_UP: return ImGuiKey_UpArrow;
    case SDL_SCANCODE_DOWN: return ImGuiKey_DownArrow;
    case SDL_SCANCODE_LEFT: return ImGuiKey_LeftArrow;
    case SDL_SCANCODE_RIGHT: return ImGuiKey_RightArrow;
    case SDL_SCANCODE_RETURN: return ImGuiKey_Enter;
    case SDL_SCANCODE_KP_ENTER: return ImGuiKey_KeypadEnter;
    case SDL_SCANCODE_SPACE: return ImGuiKey_Space;
    case SDL_SCANCODE_TAB: return ImGuiKey_Tab;
    case SDL_SCANCODE_BACKSPACE: return ImGuiKey_Backspace;
    case SDL_SCANCODE_DELETE: return ImGuiKey_Delete;
    case SDL_SCANCODE_HOME: return ImGuiKey_Home;
    case SDL_SCANCODE_END: return ImGuiKey_End;
    case SDL_SCANCODE_PAGEUP: return ImGuiKey_PageUp;
    case SDL_SCANCODE_PAGEDOWN: return ImGuiKey_PageDown;
    case SDL_SCANCODE_LSHIFT: return ImGuiKey_LeftShift;
    case SDL_SCANCODE_RSHIFT: return ImGuiKey_RightShift;
    case SDL_SCANCODE_LCTRL: return ImGuiKey_LeftCtrl;
    case SDL_SCANCODE_RCTRL: return ImGuiKey_RightCtrl;
    case SDL_SCANCODE_LGUI: return ImGuiKey_LeftSuper;
    case SDL_SCANCODE_RGUI: return ImGuiKey_RightSuper;
    case SDL_SCANCODE_A: return ImGuiKey_A;
    case SDL_SCANCODE_C: return ImGuiKey_C;
    case SDL_SCANCODE_V: return ImGuiKey_V;
    case SDL_SCANCODE_X: return ImGuiKey_X;
    case SDL_SCANCODE_Z: return ImGuiKey_Z;
    case SDL_SCANCODE_Q: return ImGuiKey_Q;  // previous tab
    case SDL_SCANCODE_E: return ImGuiKey_E;  // next tab
    default: return ImGuiKey_None;
    }
}


// ---- software keyboard (runtime/hle/swkbd.c: the game's name entry etc.) --------------------------------------
// The game thread waits in menu_keyboard_run (re-presenting the last frame); this dialog takes the text: typed
// directly when the player last used a keyboard, an on-screen keyboard (d-pad + confirm, back deletes, Start / + OK; buttons as in pad_nav.h) when
// they last used a controller.
static std::atomic<int> g_kbd{0};  // 1 open, 2 confirmed, 3 cancelled
static std::atomic<bool> g_last_pad{false};
static char g_kbd_text[96];
static int g_kbd_max = 8;
static bool capturing() { return g_open.load() || g_kbd.load() == 1; }
// The game's name limit counts characters as the console's keyboard does, in UTF-16 units (a character past U+FFFF
// takes two); the text is UTF-8. Cuts s after max_units of them, only between characters (a character left incomplete
// - a cut inside it, or bytes that are no character - goes too, with the rest), and returns how many units are left.
static int kbd_cut(char *s, int max_units) {
    int units = 0;
    for (unsigned char *p = (unsigned char *)s; *p;) {
        int n = *p < 0x80 ? 1 : *p >= 0xc2 && *p <= 0xdf ? 2 : *p >= 0xe0 && *p <= 0xef ? 3 : *p >= 0xf0 && *p <= 0xf4 ? 4 : 0;
        int i = 1;
        while (i < n && (p[i] & 0xc0) == 0x80) i++;
        if (i == n && n > 2 && ((*p == 0xe0 && p[1] < 0xa0) || (*p == 0xed && p[1] > 0x9f) || (*p == 0xf0 && p[1] < 0x90) ||
                                (*p == 0xf4 && p[1] > 0x8f)))
            n = 0;  // (overlong, a surrogate or past U+10FFFF: the game's UTF-8 conversion refuses those too)
        int u = n == 4 ? 2 : 1;
        if (!n || i < n || units + u > max_units) { *p = 0; break; }
        units += u, p += n;
    }
    return units;
}
// The game gets no input while this is true (runtime/hle/input.c): menu or name entry up.
extern "C" bool menu_input_captured(void) { return capturing(); }

bool menu_handle_event(const SDL_Event *e) {
    static bool back_down, start_down;
    if (mods_drop_event(e)) return true;  // (a mod dropped on the game: installed, used from the next start)
    if (g_open.load() && bind_capture_event(e)) return true;  // Controls tab waiting for a new binding: it takes the press
    if (e->type == SDL_EVENT_KEY_DOWN) g_last_pad = false;
    if (e->type == SDL_EVENT_GAMEPAD_BUTTON_DOWN) g_last_pad = true;
    if (g_kbd.load() == 1 && e->type == SDL_EVENT_KEY_DOWN && !e->key.repeat) {  // Enter confirms, Esc cancels
        if (e->key.scancode == SDL_SCANCODE_RETURN || e->key.scancode == SDL_SCANCODE_KP_ENTER) { g_kbd = 2; return true; }
        if (e->key.scancode == SDL_SCANCODE_ESCAPE) { g_kbd = 3; return true; }
    }
    if (g_kbd.load() == 1 && e->type == SDL_EVENT_GAMEPAD_BUTTON_DOWN && e->gbutton.button == SDL_GAMEPAD_BUTTON_START) {
        g_kbd = 2;
        return true;
    }
    // typing (a text field, the on-screen keyboard, the name entry): keys are text, not menu shortcuts
    bool typing = g_kbd.load() == 1 || (g_open.load() && g_text_busy.load());
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN:
        if (!e->key.repeat && (e->key.scancode == SDL_SCANCODE_F1 ||
                               (e->key.scancode == SDL_SCANCODE_ESCAPE && !g_open.load()))) {
            if (!typing) set_open(!g_open.load());  // (Esc with the menu open goes to ImGui below: it cancels a field)
            return true;
        }
        if (!e->key.repeat && (e->key.scancode == SDL_SCANCODE_F11 ||
                               (e->key.scancode == SDL_SCANCODE_RETURN && (e->key.mod & (SDL_KMOD_ALT | SDL_KMOD_GUI))) ||
                               (e->key.scancode == SDL_SCANCODE_F && (e->key.mod & SDL_KMOD_GUI) && (e->key.mod & SDL_KMOD_CTRL)))) {
            g_settings.fullscreen = !g_settings.fullscreen;
            g_want_fullscreen_apply.store(true);
            settings_save();
            return true;
        }
        /* fallthrough */
    case SDL_EVENT_KEY_UP: {
        if (!capturing()) return false;
        bool down = e->type == SDL_EVENT_KEY_DOWN;
        if (down && e->key.scancode == SDL_SCANCODE_ESCAPE) {  // Esc: back out of popups, else close
            QEvent q = {};
            q.kind = QEvent::KEY; q.key = ImGuiKey_Escape; q.down = true; push(q);
            q.down = false; push(q);
            return true;
        }
        ImGuiKey k = key_from_scancode(e->key.scancode);
        if (k != ImGuiKey_None) { QEvent q = {}; q.kind = QEvent::KEY; q.key = k; q.down = down; push(q); }
        return true;
    }
    case SDL_EVENT_TEXT_INPUT:
        if (!capturing()) return false;
        { QEvent q = {}; q.kind = QEvent::TEXT; strlcpy(q.text, e->text.text, sizeof q.text); push(q); }
        return true;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: case SDL_EVENT_GAMEPAD_BUTTON_UP: {
        bool down = e->type == SDL_EVENT_GAMEPAD_BUTTON_DOWN;
        if (e->gbutton.button == SDL_GAMEPAD_BUTTON_BACK) back_down = down;
        if (e->gbutton.button == SDL_GAMEPAD_BUTTON_START) start_down = down;
        if (down && !typing && ((back_down && start_down) || e->gbutton.button == SDL_GAMEPAD_BUTTON_GUIDE)) {
            set_open(!g_open.load());
            return true;
        }
        if (!capturing()) return false;
        ImGuiKey k = ui_pad_key(e->gbutton.which, e->gbutton.button, down);  // (confirm / back: pad_nav.h)
        if (k != ImGuiKey_None) { QEvent q = {}; q.kind = QEvent::KEY; q.key = k; q.down = down; push(q); }
        return true;
    }
    case SDL_EVENT_GAMEPAD_AXIS_MOTION: {
        if (!capturing()) return false;
        float v = e->gaxis.value / 32767.0f;
        QEvent q = {};
        q.kind = QEvent::ANALOG;
        // A page that owns the stick (shell.mm sf_pad_claim_stick, Calibrate sticks) reads the stick itself: the
        // menu's LStick nav keys would otherwise scroll the focus while the player tunes the deadzone.
        bool stick_owned = sf_pad_stick_claimed();
        switch (e->gaxis.axis) {
        case SDL_GAMEPAD_AXIS_LEFTX:
            if (stick_owned) break;
            q.key = ImGuiKey_GamepadLStickLeft; q.value = v < -0.3f ? -v : 0; push(q);
            q.key = ImGuiKey_GamepadLStickRight; q.value = v > 0.3f ? v : 0; push(q);
            break;
        case SDL_GAMEPAD_AXIS_LEFTY:
            if (stick_owned) break;
            q.key = ImGuiKey_GamepadLStickUp; q.value = v < -0.3f ? -v : 0; push(q);
            q.key = ImGuiKey_GamepadLStickDown; q.value = v > 0.3f ? v : 0; push(q);
            break;
        case SDL_GAMEPAD_AXIS_LEFT_TRIGGER: q.key = ImGuiKey_GamepadL2; q.value = v; push(q); break;
        case SDL_GAMEPAD_AXIS_RIGHT_TRIGGER: q.key = ImGuiKey_GamepadR2; q.value = v; push(q); break;
        default: break;
        }
        return true;
    }
    case SDL_EVENT_MOUSE_MOTION:
        if (!capturing()) return false;
        { QEvent q = {}; q.kind = QEvent::MOUSE_POS; q.x = e->motion.x * g_pixel_density; q.y = e->motion.y * g_pixel_density; push(q); }
        return true;
    case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_BUTTON_UP:
        if (!capturing()) return false;
        {
            QEvent q = {};
            q.kind = QEvent::MOUSE_BUTTON;
            q.button = e->button.button == SDL_BUTTON_LEFT ? 0 : e->button.button == SDL_BUTTON_RIGHT ? 1 : 2;
            q.down = e->type == SDL_EVENT_MOUSE_BUTTON_DOWN;
            push(q);
        }
        return true;
    case SDL_EVENT_MOUSE_WHEEL:
        if (!capturing()) return false;
        { QEvent q = {}; q.kind = QEvent::WHEEL; q.x = e->wheel.x; q.y = e->wheel.y; push(q); }
        return true;
    default:
        return false;
    }
}

extern "C" uint32_t g_window_resize_request;  // (test scripts: runtime/hle/input.c "resize")
void menu_apply_window_requests(void *win) {
    SDL_Window *w = (SDL_Window *)win;
    g_pixel_density = SDL_GetWindowPixelDensity(w);
    static bool text_input;
    bool want_text = capturing();
    if (want_text != text_input) {
        if (want_text) SDL_StartTextInput(w);
        else SDL_StopTextInput(w);
        text_input = want_text;
    }
    static bool first = true;
    if (first || g_want_fullscreen_apply.exchange(false)) {
        first = false;
        if (g_settings.fullscreen && g_settings.fullscreen_monitor > 0) {  // (Fullscreen monitor: move there first)
            int nd = 0;
            SDL_DisplayID *ids = SDL_GetDisplays(&nd);
            SDL_Rect r;
            if (ids && g_settings.fullscreen_monitor <= nd && SDL_GetDisplayBounds(ids[g_settings.fullscreen_monitor - 1], &r))
                SDL_SetWindowPosition(w, r.x + r.w / 4, r.y + r.h / 4);
            SDL_free(ids);
        }
        SDL_SetWindowFullscreen(w, g_settings.fullscreen);
    }
    if (uint32_t r = __atomic_exchange_n(&g_window_resize_request, 0u, __ATOMIC_RELAXED))
        SDL_SetWindowSize(w, (int)(r >> 16), (int)(r & 0xffff));
}

// ------------------------------------------------------------------ render thread
static bool g_inited;
static ImGuiContext *g_ctx;  // ours: the start screen (back to it after a reboot) has its own context
static ImFont *g_font, *g_font_big;
static ImFont *g_menu_font, *g_menu_font_big, *g_menu_caption;  // the menu window (Baloo 2); everything else keeps g_font
ImFont *g_ui_caption;  // T1 on the current surface: section titles, badges, reason lines (option_rows reads it)
int g_tab_request_ext = -1;  // (test hook: LARECOMP_MENU_TAB / launcher settings:<tab>: a legacy page id)

// Focus requests from outside the shell (the menu opening, the start screen's Settings): applied on the next draw.
static bool s_want_focus, s_want_first_page;
static int s_want_tab = -1;
void menu_tabs_focus(bool first_tab) { s_want_focus = true, s_want_first_page = first_tab, sf_debug_forget(); }
void menu_tabs_focus_tab(int id) { s_want_tab = id, s_want_focus = true, s_want_first_page = false, sf_debug_forget(); }

static void style_init(void) {
    ImGuiStyle &s = ImGui::GetStyle();
    ImGui::StyleColorsDark();
    s.WindowRounding = 16; s.FrameRounding = 8; s.GrabRounding = 8; s.TabRounding = 8; s.ChildRounding = 14;
    s.WindowPadding = ImVec2(48, 40); s.FramePadding  = ImVec2(19, 12); s.ItemSpacing   = ImVec2(21, 19);
    s.WindowBorderSize = 0; s.ScrollbarSize = 21;
    pal_apply_style(s);
}


#ifdef __APPLE__
static void init(id<MTLDevice> dev) {
#else
static void init(void) {
#endif
    IMGUI_CHECKVERSION();
    g_ctx = ImGui::CreateContext();
    ImGui::SetCurrentContext(g_ctx);
    ImGuiIO &io = ImGui::GetIO();
    io.ConfigFlags |= ImGuiConfigFlags_NavEnableKeyboard | ImGuiConfigFlags_NavEnableGamepad;
    io.BackendFlags |= ImGuiBackendFlags_HasGamepad;
    io.IniFilename = NULL;
    ImFontConfig cfg;
    cfg.OversampleH = 2;
    char dejavu[1024];  // none of the system's: the bundled DejaVu Sans (third_party/fonts/DejaVu, in every release)
    const char *bundled = rt_resource("DejaVuSans.ttf", "third_party/fonts/DejaVu/DejaVuSans.ttf", dejavu, sizeof dejavu) ? dejavu : NULL;
    const char *paths[] = {"/System/Library/Fonts/Avenir Next.ttc", "/System/Library/Fonts/Helvetica.ttc",
                           "C:/Windows/Fonts/segoeui.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                           "/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", bundled};
    for (const char *p : paths) {
        if (!p) continue;
        if (FILE *f = fopen(p, "rb")) fclose(f);  // a missing file is an assertion in ImGui, not a NULL return
        else continue;
        if (!g_font) g_font = io.Fonts->AddFontFromFileTTF(p, 38, &cfg);
        if (g_font && !g_font_big) { ImFontConfig b = cfg; b.FontNo = 0; g_font_big = io.Fonts->AddFontFromFileTTF(p, 52, &b); }
    }
    // the menu window itself: Baloo 2 SemiBold, as on the start screen (embedded: runtime/ui/assets/fonts_data.h), at its
    // Settings window's sizes; the FPS counter, overlays and on-screen keyboard keep the fonts above
    const char *test_font = getenv("LARECOMP_MENU_FONT");  // (test) another weight / face, from a file
    ImFontConfig baloo = cfg;
    baloo.FontDataOwnedByAtlas = false;  // (the array is static)
    auto ui_font = [&](float size) {
        return test_font ? io.Fonts->AddFontFromFileTTF(test_font, size, &cfg)
                         : io.Fonts->AddFontFromMemoryTTF(kUiBaloo2, sizeof kUiBaloo2, size, &baloo);
    };
    g_menu_font = ui_font(38);
    g_menu_font_big = ui_font(52);
    g_menu_caption = ui_font(26);
    if (!g_font) g_font = io.Fonts->AddFontDefault();
    if (!g_font_big) g_font_big = g_font;
    style_init();
#ifdef __APPLE__
    ImGui_ImplMetal_Init(dev);
#else
    vk_imgui_backend_init();
#endif
    g_inited = true;
}

static void drain_events(ImGuiIO &io) {
    pthread_mutex_lock(&q_lock);
    std::vector<QEvent> ev;
    ev.swap(q_events);
    pthread_mutex_unlock(&q_lock);
    for (const QEvent &q : ev) {
        switch (q.kind) {
        case QEvent::KEY: io.AddKeyEvent(q.key, q.down); break;
        case QEvent::ANALOG: io.AddKeyAnalogEvent(q.key, q.value > 0.1f, q.value); break;
        case QEvent::MOUSE_POS: io.AddMousePosEvent(q.x, q.y); break;
        case QEvent::MOUSE_BUTTON: io.AddMouseButtonEvent(q.button, q.down); break;
        case QEvent::WHEEL: io.AddMouseWheelEvent(q.x, q.y); break;
        case QEvent::TEXT: io.AddInputCharactersUTF8(q.text); break;
        }
    }
}

extern "C" void renderer_get_scale(float *sx, float *sy);
extern "C" int input_pad_family(void);  // runtime/hle/input.c
extern "C" double output_scale_dynamic_factor(void);

static void tab_display(void) {
    float scale = ImGui::GetFontSize() / 34;
    opt_begin("##video", scale);
    opt_section("Recommended");
    {   // picking a tier applies it at once; on macOS, show Custom whenever individual rows diverge from Low/Medium/High
        static int tier = -1;
        if (tier < 0) tier = g_gpu_tier;
        int choice = tier, nopts = 3;
        const char *const *names = g_gpu_tier_names;
        char d[400];
#ifdef __APPLE__
        bool has_t = gpu_caps_best_temporal() >= 0;
        int cur = 3;  // Custom
        if (g_settings.fps_target == FPS_AUTO) {
            if (g_settings.res_mode == RES_Q75 && gpu_caps_selected_is(GPU_ENGINE_METALFX) &&
                g_settings.antialias == AA_OFF && g_settings.shadow_quality == SHADOW_DEFAULT &&
                g_settings.ao_quality == AO_SWITCH && g_settings.anisotropy == 4)
                cur = GPU_TIER_LOW;
            else if (g_settings.res_mode == RES_DYNAMIC && gpu_caps_selected_is(has_t ? GPU_ENGINE_METALFX_TEMPORAL : GPU_ENGINE_METALFX) &&
                     g_settings.antialias == (has_t ? AA_OFF : AA_SMAA) && g_settings.shadow_quality == SHADOW_DEFAULT &&
                     g_settings.ao_quality == AO_SWITCH && g_settings.anisotropy == 8)
                cur = GPU_TIER_MID;
            else if (g_settings.res_mode == RES_MATCH && gpu_caps_selected_is(has_t ? GPU_ENGINE_METALFX_AA : GPU_ENGINE_METALFX) &&
                     g_settings.antialias == (has_t ? AA_OFF : AA_SMAA) && g_settings.shadow_quality == SHADOW_HIGH &&
                     g_settings.ao_quality == AO_HIGH && g_settings.anisotropy == 16)
                cur = GPU_TIER_HIGH;
        }
        static const char *const presets[] = {"Low", "Medium", "High", "Custom"};
        names = presets, choice = cur, nopts = cur == 3 ? 4 : 3;
        snprintf(d, sizeof d, "Sets resolution, upscaler, anti-aliasing, shadows, ambient occlusion and the frame rate "
                 "in one go. This Mac's GPU is detected as %s. Low: lightest. High: sharpest. The screen filter and "
                 "the window are left as they are.",
                 g_gpu_tier_names[g_gpu_tier]);
#else
        snprintf(d, sizeof d, "Sets resolution, upscaler, anti-aliasing, shadows, ambient occlusion, anisotropic "
                 "filtering and the frame rate in one go. This PC's graphics card is detected as %s. Low: lightest. "
                 "High: sharpest, and on a card that runs AMD FSR or NVIDIA DLSS: 120 fps with frame generation on Auto. "
                 "The screen filter and the window are left as they are.",
                 g_gpu_tier_names[g_gpu_tier]);
#endif
        if (opt_choice("Quality preset", &choice, names, nopts, g_gpu_tier, d, false) && choice < 3)
            settings_apply_recommended(choice, gpu_caps_best_temporal()), settings_save();
    }
    opt_section("Display");
    const char *aspects[] = {"Unlocked", "Original 16:9"};
    opt_choice("Aspect ratio", &g_settings.aspect, aspects, 2, ASPECT_UNLOCKED,
               "Unlocked: the view fills the window, so wider windows show more - up to ultrawide. Original 16:9: "
               "the game's own framing, with bars.");
    opt_toggle("HUD at screen edges", &g_settings.hud_edges, false,
               "Experimental. Ultrawide: the HUD in play (hearts, counters, icons) moves to the sides of the screen instead of "
               "staying in the middle 16:9 area. Menus stay whole, and their bars reach the screen edges. Needs Unlocked aspect "
               "ratio.");
    bool fs = g_settings.fullscreen;
    if (opt_toggle("Fullscreen", &fs, false, "Fills the screen. Also: F11, Alt+Enter or Cmd+Ctrl+F.")) {
        g_settings.fullscreen = fs;
        g_want_fullscreen_apply.store(true);
    }
    {   // Fullscreen monitor (as Longshot's row): Auto + each display SDL lists, by name
        static char labels[9][64];
        static const char *items[9];
        static int n;
        if (!n) {
            items[n++] = "Auto";
            int nd = 0;
            SDL_DisplayID *ids = SDL_GetDisplays(&nd);
            for (int i = 0; ids && i < nd && n < 9; i++) {
                const char *name = SDL_GetDisplayName(ids[i]);
                snprintf(labels[n - 1], sizeof labels[0], "%s", name && *name ? name : "Display");
                items[n] = labels[n - 1];
                n++;
            }
            SDL_free(ids);
        }
        int mi = g_settings.fullscreen_monitor;
        if (mi < 0 || mi >= n) mi = 0;
        if (opt_choice("Fullscreen monitor", &mi, items, n, 0,
                       "The screen Fullscreen, F11 and Alt+Enter use. Auto: the window's current screen.")) {
            g_settings.fullscreen_monitor = mi;
            g_want_fullscreen_apply.store(true);
        }
    }
    opt_section("Performance");
    {
        bool vsync = __atomic_load_n(&g_settings.vsync, __ATOMIC_RELAXED);
#ifdef __APPLE__
        const bool vsync_def = true;
        const char *vsync_desc = "On: the picture waits for the display (no tearing). Off: lower latency, may tear.";
#else
        const bool vsync_def = false;
        const char *vsync_desc = "On: the picture waits for the display (no tearing). Off: as fast as the display allows.";
#endif
        if (opt_toggle("V-Sync", &vsync, vsync_def, vsync_desc)) {
            __atomic_store_n(&g_settings.vsync, vsync, __ATOMIC_RELAXED);
            settings_save();
        }
    }
#ifndef __APPLE__
    opt_restart_next();
    if (opt_toggle("AMD Anti-Lag 2", &g_settings.anti_lag, false,
                   "Lower input latency on AMD Vulkan GPUs. Applies on the next launch."))
        settings_save();
#endif
    {   // display order -> FPS_* (settings.h)
        static const char *fps[] = {"Auto", "30", "60", "90", "120", "144", "240", "Unlocked"};
        static const int fps_value[] = {FPS_AUTO, FPS_30, FPS_60, FPS_90, FPS_120, 144, 240, FPS_UNLOCKED};
        enum { NFPS = 8 };  // (the ini takes any rate in 24..240)
        int fi = 0;
        for (int i = 0; i < NFPS; i++) if (fps_value[i] == g_settings.fps_target) fi = i;
        if (opt_choice("Frame rate", &fi, fps, NFPS, 0,
                       "Auto: the game's own choice (60, or 30 when frames don't fit). 30 / 60: held there. 90 / 120 / "
                       "144 / 240: faster than the Switch, for high refresh displays. Unlocked: as fast as your PC runs, "
                       "up to 240. Over your display's refresh rate the image can tear. A PC that can't keep up shows "
                       "fewer frames, at the game's real speed.", false))
            g_settings.fps_target = fps_value[fi];
    }
    {   // First-run calibration (runtime/autocal.c) is also a row: measure again after a GPU, display or preset change
        static char why[320];
        if (!why[0] || strncmp(why, g_settings.autocal_plan, 10))
            snprintf(why, sizeof why,
                     "Measures this machine again (a few seconds, in game) and keeps the internal resolution and "
                     "anti-aliasing that hold the display's frame rate. It runs once by itself on a new install; this "
                     "repeats it, after a GPU, display or ReShade change. Last: %s, %.0f fps (p95).",
                     g_settings.autocal_plan[0] ? g_settings.autocal_plan : "-", (double)g_settings.autocal_fps);
        if (opt_action("Recalibrate video settings", "", why)) autocal_request();
    }
    // (Free camera and ZR sword rows live on the Controls tab: rows are grouped by topic, SKY-13)

    opt_section("Upscaling");
    // display order -> RES_* (the ini / enum order predates the menu order)
    // (up to 4x: 7680 x 4320, 8K - more only ran out of GPU memory, and sat next to 75% in the list)
    // (Match display in the middle: left from it 75% / 50% / 25%, right Dynamic then 1x-4x; user 2026-10-11)
    static const char *res[] = {"25%", "50%", "75%", "Match display", "Dynamic", "1x", "2x", "3x", "4x"};
    static const int res_mode[] = {RES_Q25, RES_Q50, RES_Q75, RES_MATCH, RES_DYNAMIC, 1, 2, 3, 4};
    enum { RES_MATCH_AT = 3 };
    enum { NRES = sizeof res_mode / sizeof res_mode[0] };
    bool native_aa = gpu_caps_selected_native_aa();  // the stored Native AA while this device can run it
    if (native_aa) opt_disable_next("Renders at the display's size while Native AA is on.");
    {
        int ri = RES_MATCH_AT, rdef = RES_MATCH_AT;  // (rdef: the GPU's default - Dynamic on an integrated GPU)
        for (int i = 0; i < NRES; i++) {
            if (res_mode[i] == g_settings.res_mode) ri = i;
            if (res_mode[i] == g_default_res_mode) rdef = i;
        }
        if (native_aa) ri = RES_MATCH_AT;  // show Match display while Native AA forces native resolution
        float sx, sy;
        renderer_get_scale(&sx, &sy);
        char d[400];
        int n = snprintf(d, sizeof d, "How sharp the 3D image is. Match display: your screen's own resolution. Dynamic: "
                                      "as sharp as your GPU keeps at full speed. 1x-4x: the Switch's 1080p times that%s. "
                                      "75%% / 50%% / 25%%: a share of the display, for slower machines.\n\nRendering at "
                                      "%.0f x %.0f.", g_gpu_integrated ? " (1x: 720p on this GPU)" : "", 1920.0 * sx, 1080.0 * sy);
        if (g_settings.res_mode == RES_DYNAMIC)
            snprintf(d + n, sizeof d - n, " Dynamic: %.0f%% of the display right now.", output_scale_dynamic_factor() * 100);
        if (opt_choice("Internal resolution", &ri, res, NRES, rdef, d, false))
            g_settings.res_mode = res_mode[ri], g_settings.res_auto = false;
    }
    {   // The base upscaler (bilinear, or the OS's own: MetalFX on macOS, AMD FSR 1 on Windows). The optional temporal
        // engines are separate switches below; one stored value, so only one of them is ever on.
#ifdef __APPLE__
        bool temporal = gpu_caps_selected_native_aa() ||
                        (gpu_caps_selected_is(GPU_ENGINE_METALFX_TEMPORAL) && g_settings.res_mode != RES_MATCH &&
                         g_settings.res_mode != RES_Q25);
        static const char *ups[] = {"Bilinear", "MetalFX"};
        const char *ud = temporal
            ? "How the image is scaled up to the window when it renders at a lower resolution. MetalFX Temporal is on "
              "below; turn it off to choose this one."
            : "How the image is scaled up to the window when it renders at a lower resolution. MetalFX: Apple's "
              "spatial upscaler, sharper. Bilinear: plain and soft.";
#else
        bool temporal = gpu_caps_selected_temporal();
        static const char *ups[] = {"Bilinear", "AMD FSR 1"};
        const char *ud = temporal
            ? "How the image is scaled up to the window when it renders at a lower resolution. A temporal upscaler is on "
              "below; turn it off to choose this one."
            : "How the image is scaled up to the window when it renders at a lower resolution. AMD FSR 1: edge-aware "
              "upscaling and sharpening, sharper. Bilinear: plain and soft.";
#endif
        int ui = gpu_caps_selected_is(GPU_ENGINE_BILINEAR) ? 0 : 1;
        if (temporal) opt_disable_next();
        if (g_settings.res_mode == RES_MATCH) {  // (renders at the window's size: nothing to scale up)
            static char udm[512];
            snprintf(udm, sizeof udm, "%s\n\nNot used at Match display: the game already renders at your display's resolution.", ud);
            ud = udm;
            opt_disable_next();
        }
        if (opt_choice("Upscaler", &ui, ups, 2, g_default_upscaler == (int)gpu_caps_sharp_base() ? 1 : 0, ud))
            g_settings.upscaler = ui == 0 ? UPSCALE_BILINEAR : UPSCALE_SHARP, g_settings.upscaler_auto = false;
    }
#ifdef __APPLE__
    {   // Apple's temporal upscaler (same pattern as AMD FSR / NVIDIA DLSS below)
        char d[512];
        bool inactive_res = (g_settings.res_mode == RES_Q25) || (g_settings.res_mode == RES_MATCH && !gpu_caps_selected_native_aa());
        bool on = gpu_caps_selected_is(GPU_ENGINE_METALFX_TEMPORAL) && !inactive_res;
        snprintf(d, sizeof d, "Temporal upscaling with Apple's MetalFX Temporal engine, using depth and camera motion "
                 "(falls back to spatial on 2D menus).");
        if (!gpu_caps_available(GPU_ENGINE_METALFX_TEMPORAL)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_METALFX_TEMPORAL)));
            opt_disable_next();
        } else if (g_settings.res_mode == RES_Q25) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, "\n\nNot used at 25%% (4x exceeds MetalFX Temporal's 3x limit; falls back to MetalFX Spatial).");
            opt_disable_next();
        } else if (g_settings.res_mode == RES_MATCH && !gpu_caps_selected_native_aa()) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, "\n\nNot used at Match display: use MetalFX Native AA below for 1:1 temporal AA.");
            opt_disable_next();
        }
        if (opt_toggle("MetalFX Temporal", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_METALFX_TEMPORAL : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
        }
    }
#else
    {   // the temporal engines: one switch each (the stored value is one enum, so turning one on turns the others off)
        char d[512];
        bool on = gpu_caps_selected_is(GPU_ENGINE_FSR);
        snprintf(d, sizeof d, "Temporal upscaling with AMD's FSR 3.1 / 4 engine, on top of the game's own image.");
        if (!gpu_caps_available(GPU_ENGINE_FSR)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_FSR)));
            opt_disable_next();
        }
        if (opt_toggle("AMD FSR 3.1 / 4", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_FSR : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
        }
#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
        fsr_install_menu_row();
#endif
        on = gpu_caps_selected_is(GPU_ENGINE_DLSS);
        snprintf(d, sizeof d, "NVIDIA's temporal upscaler (needs an RTX GPU). Reconstructs the image from the game's own "
                 "lower resolution.");
        if (!gpu_caps_available(GPU_ENGINE_DLSS) && gpu_caps_why(GPU_ENGINE_DLSS) == GPU_WHY_STARTS_AT_LAUNCH) {
            // (NVIDIA's NGX starts with the game, only when DLSS / DLAA is chosen: dlss.c. Usable now, applies at the next start)
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " It starts with the game: restart after choosing it.");
            opt_restart_next();
        } else if (!gpu_caps_available(GPU_ENGINE_DLSS)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_DLSS)));
            opt_disable_next();
        }
        if (opt_toggle("NVIDIA DLSS", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_DLSS : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
        }
#if (defined(__linux__) || defined(_WIN32)) && defined(__x86_64__) && !defined(__ANDROID__)
        dlss_install_menu_row();
#endif
    }
#endif
#ifndef __APPLE__
    {   // RCAS is already FSR 1's sharpening pass: expose it without adding a second sharpen shader (Vulkan only)
        static const char *sh[] = {"Off", "On"};
        int v = g_settings.sharpen ? 1 : 0;
        if (opt_choice("Sharpening", &v, sh, 2, 0, "Contrast-adaptive sharpening of the final image (RCAS)."))
            g_settings.sharpen = v != 0;
    }
#endif
    opt_section("Anti-aliasing");
    static const char *aa[] = {"Off", "SMAA"};
    {
        const char *aad = "Smooths jagged edges of the game image before it is scaled to the window. SMAA: finds the edges and "
                          "blends only along them, so textures stay sharp. Most useful at a lower internal resolution.";
#ifdef __APPLE__
        bool temporal_runs = gpu_caps_selected_native_aa() ||
                             (gpu_caps_selected_is(GPU_ENGINE_METALFX_TEMPORAL) && g_settings.res_mode != RES_MATCH &&
                              g_settings.res_mode != RES_Q25);
        if (temporal_runs) {
            aad = "Skipped while MetalFX Temporal or MetalFX Native AA is on, because temporal AA replaces SMAA.";
            opt_disable_next();
        }
#endif
        opt_choice("Anti-aliasing", &g_settings.antialias, aa, 2, AA_OFF, aad);
    }
#ifdef __APPLE__
    {   // Native AA: Apple's MetalFX Temporal at the display's size (the Internal resolution row is locked while on)
        char d[512];
        bool on = gpu_caps_selected_is(GPU_ENGINE_METALFX_AA);
        snprintf(d, sizeof d, "Apple's MetalFX Temporal at the display's size: temporal anti-aliasing without scaling the image.");
        if (!gpu_caps_available(GPU_ENGINE_METALFX_AA)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_METALFX_AA)));
            opt_disable_next();
        }
        if (opt_toggle("MetalFX Native AA", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_METALFX_AA : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
            if (on) { g_settings.res_mode = RES_MATCH; g_settings.res_auto = false; }
        }
    }
#else
    {   // Native AA: the temporal engines at the display's size (the Internal resolution row is locked while one is on)
        char d[512];
        bool on = gpu_caps_selected_is(GPU_ENGINE_DLAA);
        snprintf(d, sizeof d, "NVIDIA's DLSS at the display's size: its anti-aliasing without scaling the image.");
        if (!gpu_caps_available(GPU_ENGINE_DLAA) && gpu_caps_why(GPU_ENGINE_DLAA) == GPU_WHY_STARTS_AT_LAUNCH) {
            // (NVIDIA's NGX starts with the game, only when DLSS / DLAA is chosen: dlss.c. Usable now, applies at the next start)
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " It starts with the game: restart after choosing it.");
            opt_restart_next();
        } else if (!gpu_caps_available(GPU_ENGINE_DLAA)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_DLAA)));
            opt_disable_next();
        }
        if (opt_toggle("NVIDIA DLAA", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_DLAA : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
        }
        on = gpu_caps_selected_is(GPU_ENGINE_FSR_AA);
        snprintf(d, sizeof d, "AMD's FSR at the display's size: its temporal anti-aliasing without scaling the image.");
        if (!gpu_caps_available(GPU_ENGINE_FSR_AA)) {
            size_t l = strlen(d);
            snprintf(d + l, sizeof d - l, " Unavailable here: %s.", gpu_caps_reason_text(gpu_caps_why(GPU_ENGINE_FSR_AA)));
            opt_disable_next();
        }
        if (opt_toggle("AMD FSR Native AA", &on, false, d)) {
            g_settings.upscaler = on ? UPSCALE_FSR_AA : UPSCALE_SHARP;
            g_settings.upscaler_auto = false;
        }
    }
#endif

#ifndef __APPLE__
    opt_section("Frame generation");
    {
        static const char *fg_modes[] = {"Off", "Auto", "Fixed"};
        const char *maker = framegen_sched_maker();
        int mode = framegen_menu_mode(g_settings.framegen);
        char d[512];
        if (!framegen_sched_probed()) {
            // Nothing has asked the device yet: leave the row usable and let the engine report on the next
            // frame, instead of locking it on a state we have not measured.
            snprintf(d, sizeof d, "Fills the gap between the game's own frames with made ones. The maker is picked "
                     "when it starts; the log says why if none can run on this device.");
        } else if (maker && *maker) {
            snprintf(d, sizeof d, "Fills the gap between the game's own frames with made ones (%s). Auto follows the "
                     "display's refresh; Fixed asks for a set number, which the maker may cap.", maker);
            // Camera motion is captured only for a temporal upscaler, so with bilinear/FSR 1 there is nothing to
            // interpolate and the row would look broken. Say so instead of silently doing nothing.
            if (!gpu_caps_selected_temporal()) {
                size_t l = strlen(d);
                snprintf(d + l, sizeof d - l, " Needs a temporal upscaler (FSR 3.1, DLSS, DLAA or FSR Native AA) "
                         "for the motion it works from.");
            }
        } else {
            snprintf(d, sizeof d, "Fills the gap between the game's own frames with made ones. Not available here: "
                     "no frame generator could start on this device (the log says why).");
            opt_disable_next();
        }
        if (opt_choice("Frame generation", &mode, fg_modes, 3, 0, d))
            g_settings.framegen = framegen_menu_value(mode, g_settings.framegen);
        if (mode == 2 && maker && *maker) {   // no maker: the multiplier row would be a dead control
            static const char *mult[] = {"2x", "3x", "4x", "5x", "6x", "7x", "8x"};
            int mi = g_settings.framegen > 1 ? g_settings.framegen - 2 : 0;
            if (mi > 6) mi = 6;
            if (opt_choice("Made frames", &mi, mult, 7, 0,
                           "How many made frames follow each of the game's own: more is smoother and costs more. A "
                           "maker that caps lower than this uses its own maximum."))
                g_settings.framegen = mi + 2;
        }
    }
#endif

    opt_section("Image quality");
    static const char *shadows[] = {"Default", "High"};
    opt_choice("Shadows", &g_settings.shadow_quality, shadows, 2, SHADOW_DEFAULT,
               "The shadows that objects and characters cast. High draws them at twice the Switch's resolution, so their "
               "edges are sharper.");
    static const char *ao[] = {"Switch", "High", "Off"};  // (AO_SWITCH, AO_HIGH, AO_OFF)
    opt_choice("Ambient occlusion", &g_settings.ao_quality, ao, 3, AO_SWITCH,
               "The game's ambient occlusion at the Switch's resolution, at twice it, or off.");
#ifndef __APPLE__  // (both settings reach the GPU only through the Vulkan texture path)
    {
        static const char *aniso[] = {"Game's own", "2x", "4x", "8x", "16x"};
        static const int aniso_value[] = {0, 2, 4, 8, 16};
        int ai = 4;  // (settings.c's default is 16x)
        for (int i = 0; i < 5; i++) if (aniso_value[i] == g_settings.anisotropy) ai = i;
        if (opt_choice("Anisotropic filtering", &ai, aniso, 5, 4,
                       "Forced anisotropic filtering for mipmapped textures. Game's own: the value the game sets."))
            g_settings.anisotropy = aniso_value[ai];
    }
    opt_slider("Texture LOD bias", &g_settings.lod_bias, -2.0f, 0.0f, 0.25f, 0.0f, "%.2f",
               "Added to the game's mip level of detail. Negative is sharper, with more shimmer at a distance.");
#endif
    opt_section("Look");
    opt_choice("Screen filter", &g_settings.screen_filter, g_screen_filters, N_SCREEN_FILTERS, 0,
               "A filter over the whole picture, the HUD included.");
    opt_section("Defaults");
    if (opt_reset_page("Puts every Video row back, except Fullscreen, Fullscreen monitor and Aspect ratio."))
        settings_reset_video(), settings_save();
    opt_end();
}

static void tab_audio(void) {
    opt_begin("##audio", ImGui::GetFontSize() / 34);
    opt_section("Sound");
    float pct = roundf(g_settings.volume * 100);
    if (opt_slider("Volume", &pct, 0, 200, 5, 100, "%g%%",
                   "The game's volume. 100% is the game's own level; above it, louder."))
        g_settings.volume = pct / 100.0f;
    float music = roundf(g_settings.music_volume * 100);
    if (opt_slider("Music", &music, 0, 200, 5, 100, "%g%%",
                   "Background music, battle music and fanfares, on top of Volume. 100% is the game's own mix."))
        g_settings.music_volume = music / 100.0f;
    float effects = roundf(g_settings.effects_volume * 100);
    if (opt_slider("Effects", &effects, 0, 200, 5, 100, "%g%%",
                   "Every other sound: effects and voices, on top of Volume. 100% is the game's own mix."))
        g_settings.effects_volume = effects / 100.0f;
    opt_toggle("Battle music", &g_settings.battle_music, true,
               "Off: enemies near Link don't switch to battle music, so the area's music keeps playing. Bosses and "
               "flying keep theirs.");
    static const char *sound_out[] = {"Stereo", "Mono", "5.1 surround", "7.1 surround"};  // (AUDIO_OUT_*)
    if (opt_choice("Sound output", &g_settings.audio_output, sound_out, 4, AUDIO_OUT_STEREO,
                   "The speakers you have. 5.1 and 7.1 need an audio device with that many channels; with fewer, "
                   "stereo is used. The game mixes 5.1 at most: 7.1 spreads its surround channels over the side and "
                   "rear speakers. Applies at once."))
        audio_output_apply();
    opt_toggle("Room reverb", &g_settings.reverb, true,
               "The game's echo in caves, dungeons and big rooms.");
    opt_toggle("Movie audio", &g_settings.movie_audio, true,
               "Sound in the game's movies (the opening and the ending). Applies the next time a movie starts.");
    {
        const bool av1 = movie_av1_cpu_available();
        if (!av1) opt_disable_next();
        if (opt_toggle("Movie AV1 video (CPU)", &g_settings.movie_av1, false,
                       "Decodes AV1 video in the game's movies on the CPU (dav1d). Off: only the movie video codecs "
                       "already supported (VP9, VP8, H.264). Applies the next time a movie starts."))
            settings_save();
    }
    opt_section("Defaults");
    if (opt_reset_page("Puts the volume, music, effects, battle music, sound output, reverb and movie audio back."))
        settings_reset_audio(), settings_save(), audio_output_apply();
    opt_end();
}

// Saves (in game): a backup now and the backup folder. Restoring and importing are on the start screen (Settings >
// Prelaunch > Save data): the running game holds its saves in memory and writes them again at its next save.
static void tab_saves(void) {
    static char msg[512];
    static bool bad;
    opt_begin("##saves", ImGui::GetFontSize() / 34);
    opt_section("Save data");
    if (opt_action("Back up now", "", "Copies your saves to the backups folder. "
                   "The newest 20 are kept.", true)) {
        char made[64], why[400];
        bad = !save_backup_create(rt_data_root(), made, sizeof made, why, sizeof why);
        snprintf(msg, sizeof msg, "%s", bad ? why : "Saves backed up.");
    }
    if (opt_action("Open backups folder", "", "Shows the folder the backups are kept in.", true)) {
        std::string dir = std::string(rt_data_root()) + "/backups";
        mkdir(dir.c_str(), 0755);
        SDL_OpenURL(("file:///" + dir).c_str());
    }
    static SaveBackup list[SAVE_BACKUP_KEEP];
    int nb = save_backup_list(rt_data_root(), list, SAVE_BACKUP_KEEP);
    if (nb) opt_section("Backups");
    for (int i = 0; i < nb; i++) {
        char when[48], size[32], label[96];
        time_t t = (time_t)list[i].when;
        strftime(when, sizeof when, "%Y-%m-%d %H:%M:%S", localtime(&t));
        snprintf(size, sizeof size, "%.1f MB", list[i].bytes / 1e6);
        snprintf(label, sizeof label, "%s%s", when, strstr(list[i].name, "-auto") ? " (auto)" : "");
        opt_disable_next();
        opt_action(label, size, "To restore it: Quit to Start Screen, then Settings > Prelaunch > Save data.", false);
    }
    if (msg[0]) {
        ImGui::Dummy(ImVec2(0, ImGui::GetFontSize() * 0.5f));
        ImGui::PushTextWrapPos(0);
        ImGui::TextColored(bad ? PAL_ERR_V4 : PAL_OK_V4, "%s", msg);
        ImGui::PopTextWrapPos();
    }
    opt_end();
}

// Quit: back to the start screen (in game: the game reboots to it) or out to the desktop. Each asks first (progress
// since the last save is lost); B / Esc or Cancel backs out.
extern "C" void rt_request_reboot(int kind);  // runtime/main.c (RT_REBOOT_TITLE = 2: the start screen)
static void tab_quit(float scale, bool in_game) {
    static int ask;  // 0: the two choices; 1: start screen?; 2: desktop?
    if (ask && (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false)))
        ask = 0;
    const char *lost = in_game ? "\n\nProgress since your last save is lost." : "";
    char d1[200], d2[200];
    snprintf(d1, sizeof d1, "Leaves the game and goes back to the SkywardRecomp start screen.%s", lost);
    snprintf(d2, sizeof d2, "Closes SkywardRecomp.%s", lost);
    opt_begin("##quit", scale);
    opt_section("Quit");
    if (!ask) {
        if (!in_game) opt_disable_next();  // (already on it)
        if (opt_action("Quit to Start Screen", "", in_game ? d1 : "You're on the start screen.")) ask = 1;
        if (opt_action("Quit to Desktop", "", d2)) ask = 2;
    } else {
        if (opt_action(ask == 1 ? "Yes, quit to Start Screen" : "Yes, quit to Desktop", "", ask == 1 ? d1 : d2)) {
            settings_save();
            if (ask == 1) {
                rt_request_reboot(2);
                set_open(false);
            } else {
                SDL_Event q = {};
                q.type = SDL_EVENT_QUIT;
                SDL_PushEvent(&q);
            }
            ask = 0;
        }
        if (opt_action("Cancel", "", "Stays where you are.")) ask = 0;
    }
    opt_end();
}

// ---- reusing the overlay's last drawing (LARECOMP_OVERLAY_CACHE=0: off, a new ImGui frame every present as before)
// While only the FPS counter and / or the run timer are up (no menu, no input, nothing interactive or animated), the
// overlay draws the same thing frame after frame: ImGui's NewFrame + layout + Render then run for nothing on the
// render thread. Their drawing is described by a key (the text shown, the window size); while it stays the same, the
// last frame's draw data (ImGui keeps it until the next NewFrame) is drawn again. Only after three frames in a row
// built with that key: an auto-sized window (the FPS counter) settles over the frames after its text changes.
// The FPS counter then shows the same average as ImGui's io.Framerate (the last 60 frame times), sampled twice a
// second instead of every frame.
static int g_ov_cache = -1;
static char g_ov_key[96];
static int g_ov_same;  // frames built in a row with g_ov_key

// Reboot (runtime/main.c): the game is gone - menu and name dialog close; the ImGui context stays.
RT_ON_RESET(menu_reset) {
    set_open(false);
    g_kbd = 0;
    osk_cancel();
    pthread_mutex_lock(&q_lock);
    q_events.clear();
    pthread_mutex_unlock(&q_lock);
}

static void keyboard_draw(ImGuiIO &io, float scale) {
    ImGui::GetBackgroundDrawList()->AddRectFilled(ImVec2(0, 0), io.DisplaySize, PAL_BLACK_A(120));
    float w = fminf(io.DisplaySize.x * 0.9f, 1100 * scale);
    ImGui::SetNextWindowPos(ImVec2(io.DisplaySize.x * 0.5f, io.DisplaySize.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
    ImGui::SetNextWindowSize(ImVec2(w, 0), ImGuiCond_Always);
    ImGui::Begin("##kbd", NULL, ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_NoMove | ImGuiWindowFlags_NoSavedSettings |
                                    ImGuiWindowFlags_AlwaysAutoResize);
    ImGui::PushFont(g_font_big);
    ImGui::TextColored(PAL_TEXT_V4, "Enter your name");
    ImGui::PopFont();
    static bool was_open, was_pad;
    bool pad = g_last_pad.load(), appearing = !was_open || pad != was_pad;  // (switching device: focus the new one)
    was_open = true, was_pad = pad;
    if (!pad) {  // keyboard: type straight into the field
        if (appearing) ImGui::SetKeyboardFocusHere();
        ImGui::SetNextItemWidth(-1);
        ImGui::PushFont(g_font_big);
        ImGui::InputText("##name", g_kbd_text, (size_t)(g_kbd_max * 4 + 1 < (int)sizeof g_kbd_text ? g_kbd_max * 4 + 1 : sizeof g_kbd_text),
                         ImGuiInputTextFlags_CallbackCharFilter,
                         [](ImGuiInputTextCallbackData *d) -> int { return d->EventChar < 0x20 ? 1 : 0; });
        ImGui::PopFont();
        int units = kbd_cut(g_kbd_text, g_kbd_max);
        ImGui::TextDisabled("Enter  confirm      Esc  cancel      (%d / %d)", units, g_kbd_max);
    } else {  // controller: on-screen keyboard (osk.mm, shared with our menus' text fields)
        int r = osk_keys(g_kbd_text, sizeof g_kbd_text, g_kbd_max, appearing, scale, g_font_big);
        if (r) g_kbd = r > 0 ? 2 : 3;  // (Start / + confirms in menu_handle_event too)
    }
    ImGui::End();
    if (g_kbd.load() != 1) was_open = false;
}

// Game thread (runtime/hle/swkbd.c): show the dialog, re-present the last frame until it's answered.
// Returns 1 confirmed (out = text, UTF-8), 0 cancelled.
extern "C" int menu_keyboard_run(const char *initial, int max_len, char *out, int cap) {
    extern void backend_represent(void);
    snprintf(g_kbd_text, sizeof g_kbd_text, "%s", initial ? initial : "");
    g_kbd_max = max_len > 0 && max_len < (int)sizeof g_kbd_text / 4 ? max_len : 8;
    input_reset();
    g_kbd = 1;
    // (test) LARECOMP_KBD_AUTO=<text>: answer at once
    if (getenv("LARECOMP_KBD_AUTO")) { snprintf(g_kbd_text, sizeof g_kbd_text, "%s", getenv("LARECOMP_KBD_AUTO")); g_kbd = 2; }
    while (g_kbd.load() == 1 && !g_rt_unwind) {  // ~60 Hz (a reboot cancels)
        uint64_t t0 = SDL_GetTicks();
        backend_represent();
        uint64_t dt = SDL_GetTicks() - t0;
        if (dt < 16) SDL_Delay((uint32_t)(16 - dt));
    }
    kbd_cut(g_kbd_text, g_kbd_max);  // (whatever entered it: typed, on-screen keys, the test hook)
    bool ok = g_kbd.load() == 2 && g_kbd_text[0];
    if (ok) snprintf(out, cap, "%s", g_kbd_text);
    g_kbd = 0;
    input_reset();
    return ok;
}

// (LARECOMP_MENU_FOCUS_LOG lived on the old tab-bar bookkeeping; the shell's focus manager is the one place now.)

// The pages of each surface, into the shell (shell.mm). In game: the settings pages plus Mods and Quit. On the start
// screen: Prelaunch first, no Quit, and the launcher's own Saves page. Ids and order are the rail's.
static void add_page(unsigned surface, const char *id, const char *label, int icon, ShellBuildFn build, int flags,
                     int legacy_id, const char *group = NULL, int group_icon = SHELL_ICON_NONE) {
    ShellPage p = {id, label, icon, build, flags, legacy_id, group, group_icon};
    shell_page_add(surface, &p);
}
static void page_video(float) { tab_display(); }
static void page_audio(float) { tab_audio(); }
static void page_cheats(float scale) { cheats_draw(scale); }
static void page_saves(float) { tab_saves(); }
static void page_quit(float scale) { tab_quit(scale, true); }

static bool tabs_body(float scale, ImFont *font, ImFont *font_big, bool in_game, void (*prelaunch)(float),
                      void (*save_data)(float), void (*files)(float)) {
    unsigned surface = in_game ? SHELL_IN_GAME : SHELL_LAUNCHER;
    shell_pages_reset(surface);
    // Six rail entries (+ Quit in game): Game, Graphics, Audio, Controls, Saves, Mods. A group's pages are tabs (shell.mm);
    // each page keeps its id and legacy id (test hooks, the start screen's shortcuts). Support is the start screen's
    // own button, not a page.
    const char *game = "Game", *mods = "Mods";
    add_page(surface, "general", "General", SHELL_ICON_SLIDER, difficulty_draw, 0, 6, game, SHELL_ICON_SLIDER);
    if (!in_game && files) add_page(surface, "files", "Game Files", SHELL_ICON_FOLDER, files, 0, -2, game);
    if (!in_game && prelaunch) add_page(surface, "prelaunch", "Folders", SHELL_ICON_FOLDER, prelaunch, 0, -1, game);
    if (in_game) add_page(surface, "cheats", "Cheats", SHELL_ICON_WRENCH, page_cheats, 0, 2, game);
    if (!in_game) add_page(surface, "build", "Build", SHELL_ICON_WRENCH, build_page, 0, 12, game);
    add_page(surface, "video", "Video", SHELL_ICON_VIDEO, page_video, 0, 0, "Graphics");
    add_page(surface, "audio", "Audio", SHELL_ICON_AUDIO, page_audio, 0, 1);
    add_page(surface, "controls", "Controls", SHELL_ICON_GAMEPAD, controls_tab_draw, 0, 8);
    if (in_game) add_page(surface, "saves", "Saves", SHELL_ICON_SAVE, page_saves, 0, 10);
    else if (save_data) add_page(surface, "saves", "Saves", SHELL_ICON_SAVE, save_data, 0, 10);
    add_page(surface, "mods", "Mods", SHELL_ICON_MOD, mods_tab_draw, 0, 11, mods, SHELL_ICON_MOD);
    if (!in_game) add_page(surface, "textures", "Textures", SHELL_ICON_TEX, textures_draw, 0, 14, mods);
    add_page(surface, "visuals", "Shaders", SHELL_ICON_FX, visuals_draw, 0, 15, mods);
    add_page(surface, "randomizer", "Randomizer", SHELL_ICON_MOD, randomizer_draw, 0, 16, mods);
    if (in_game) add_page(surface, "quit", "Quit", SHELL_ICON_EXIT, page_quit, 0, 9);
    int n = 0;
    const ShellPage *pages = shell_pages(surface, &n);
    if (s_want_first_page && n) shell_select(surface, pages[0].id);
    if (s_want_tab >= 0) shell_select_legacy(surface, s_want_tab);
    if (g_tab_request_ext >= 0) {  // (test hook: LARECOMP_MENU_TAB / settings:<tab>)
        shell_select_legacy(surface, g_tab_request_ext);
        g_tab_request_ext = -1;
    }
    if (s_want_focus) sf_request_rail();  // (the cursor starts on the selected rail entry)
    s_want_tab = -1, s_want_focus = s_want_first_page = false;
    return shell_draw(surface, scale, font, font_big, SHELL_CHROME_CLOSE);
}

bool menu_tabs_draw(float scale, ImFont *font, ImFont *font_big, ImFont *font_caption, bool in_game, void (*prelaunch)(float),
                    void (*save_data)(float), void (*files)(float)) {
    mods_set_in_game(in_game);
    ImFont *f0 = g_font, *f1 = g_font_big;
    g_font = font, g_font_big = font_big, g_ui_caption = font_caption;
    ImGuiStyle saved = ImGui::GetStyle();  // the menu's look (the start screen has its own style)
    style_init();
    ImGui::GetStyle().ScaleAllSizes(scale);
    bool back = tabs_body(scale, font, font_big, in_game, prelaunch, save_data, files);
    ImGui::GetStyle() = saved;
    g_font = f0, g_font_big = f1;
    return back;
}

extern "C" const float *vk_shot_crop(void);  // device.c: the present crop {x, y, w, h} in uv, bars outside it

// Where a corner overlay goes: inside the picture, not at the window edge (with an unlocked aspect ratio, FSR scaling or
// a widescreen crop the picture is smaller than the window and a corner of the window can be a black bar). The crop's y
// origin direction is not assumed: the two vertical bars are the same size either way.
static ImVec2 overlay_corner(ImVec2 display, float scale) {
    const float *c = vk_shot_crop();
    float l = 0.0f, r = 0.0f, y = 0.0f;
    if (c && c[2] > 0.01f && c[3] > 0.01f) {
        l = c[0], r = 1.0f - (c[0] + c[2]);
        const float top = c[1], bottom = 1.0f - (c[1] + c[3]);
        y = top < bottom ? top : bottom;
        if (l < 0.0f) l = 0.0f;
        if (r < 0.0f) r = 0.0f;
        if (y < 0.0f) y = 0.0f;
    }
    const float margin = 18.0f * scale < 14.0f ? 14.0f : 18.0f * scale;  // (never tighter than 14 px at 1080p)
    return ImVec2(display.x * (1.0f - r) - margin, display.y * y + margin);
}

// Whether menu_render draws anything: the menu, the name entry, the benchmark overlay, the free-camera indicator, or a mod
// install toast.
static bool render_needed(bool open, bool kbd, bool note) {
    return open || kbd || note || g_settings.show_fps;
}

#ifdef __APPLE__
void menu_render(id<MTLDevice> dev, id<MTLCommandBuffer> cb, id<MTLTexture> target) {
    const double tw = target.width, th = target.height;
#else
void menu_render(void *cmd, uint32_t target_w, uint32_t target_h) {
    const double tw = target_w, th = target_h;
#endif
    bool open = g_open.load();
    bool note = mods_note_pending();  // an install finished: the toast needs a frame even with nothing else open
    bool kbd = g_kbd.load() == 1;
    if (!render_needed(open, kbd, note)) {
        ui_cursor_use(false);  // (the menu just closed: the system cursor comes back before the early return)
        if (g_inited) { pthread_mutex_lock(&q_lock); q_events.clear(); pthread_mutex_unlock(&q_lock); }
        g_ov_same = 0;  // (shown again: built afresh first)
        return;
    }
#ifdef __APPLE__
    if (!g_inited) init(dev);
#else
    if (!g_inited) init();
#endif
    ImGui::SetCurrentContext(g_ctx);
    ImGuiIO &io = ImGui::GetIO();
    io.DisplaySize = ImVec2((float)tw, (float)th);
    io.DisplayFramebufferScale = ImVec2(1, 1);
    static double last;
    double now = SDL_GetTicks() / 1000.0;
    io.DeltaTime = last > 0 && now > last ? (float)(now - last) : 1.0f / 60;
    last = now;
    if (g_ov_cache < 0) g_ov_cache = !getenv("LARECOMP_OVERLAY_CACHE") || atoi(getenv("LARECOMP_OVERLAY_CACHE")) != 0;
    char key[sizeof g_ov_key];
    key[0] = 0;
    // Free camera's badge: shown while the Controls tab's "Free camera look" is on. Nothing toggles it in game any more
    // (a short L / LB press used to), so there is no toggle moment to announce - the badge just says the stick steers
    // the camera, and it goes away when the setting is switched off.
    const float fc_a = g_settings.free_cam ? 1.0f : 0.0f;
    const bool fc_act = g_settings.free_cam;
    // The benchmark overlay's numbers, sampled before the cache key: they are part of it, so a new reading redraws.
    BenchHud hud = {0};
    if (g_settings.show_fps) bench_hud_frame(io.DeltaTime), bench_hud_read(&hud);
    if (g_ov_cache) {
        // (only the benchmark overlay / free-camera indicator; input only reaches ImGui while the menu or the name entry is up)
        if (!open && !kbd) {
            pthread_mutex_lock(&q_lock);
            bool events = !q_events.empty();
            pthread_mutex_unlock(&q_lock);
            if (!events) snprintf(key, sizeof key, "%.0fx%.0f fps %d %.0f cpu %.0f gpu %.0f mem %llu %llu | fc %d", tw, th,
                                  (int)g_settings.show_fps, g_settings.show_fps ? hud.fps : 0.0,
                                  g_settings.show_fps ? hud.cpu_pct : 0.0f, g_settings.show_fps ? hud.gpu_pct : 0.0f,
                                  (unsigned long long)(g_settings.show_fps ? hud.rss : 0),
                                  (unsigned long long)(g_settings.show_fps ? hud.vram : 0), (int)(fc_a * 8));
        }
        ImDrawData *dd = ImGui::GetDrawData();
        if (key[0] && g_ov_same >= 3 && !strcmp(key, g_ov_key) && dd && dd->Valid) {
            g_text_busy = false;  // (the menu is closed)
#ifdef __APPLE__
            MTLRenderPassDescriptor *rp = [MTLRenderPassDescriptor renderPassDescriptor];
            rp.colorAttachments[0].texture = target;
            rp.colorAttachments[0].loadAction = MTLLoadActionLoad;
            rp.colorAttachments[0].storeAction = MTLStoreActionStore;
            ImGui_ImplMetal_NewFrame(rp);  // (the backend's target description only)
            id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:rp];
            ImGui_ImplMetal_RenderDrawData(dd, cb, enc);
            [enc endEncoding];
#else
            void *oc = vk_overlay_begin(cmd);  // (as below)
            ImGui_ImplVulkan_RenderDrawData(dd, (VkCommandBuffer)oc);
            vk_overlay_end(cmd, oc);
#endif
            return;
        }
        if (key[0] && !strcmp(key, g_ov_key)) g_ov_same++;
        else { memcpy(g_ov_key, key, sizeof key); g_ov_same = key[0] ? 1 : 0; }
    }
    drain_events(io);
    // fonts are built at 34/56 px for a ~1080 px tall output; scale to the window
    float scale = (float)(th / 1080.0);
    if (scale < 0.45f) scale = 0.45f;
    io.FontGlobalScale = scale;

#ifdef __APPLE__
    MTLRenderPassDescriptor *rp = [MTLRenderPassDescriptor renderPassDescriptor];
    rp.colorAttachments[0].texture = target;
    rp.colorAttachments[0].loadAction = MTLLoadActionLoad;
    rp.colorAttachments[0].storeAction = MTLStoreActionStore;
#endif
    // spacing/rounding follow the output size too (style tuned for 1080 p)
    static ImGuiStyle base;
    static float style_scale = -1;
    if (style_scale < 0) base = ImGui::GetStyle();
    if (fabsf(style_scale - scale) > 0.01f) {
        ImGui::GetStyle() = base;
        ImGui::GetStyle().ScaleAllSizes(scale);
        style_scale = scale;
    }
#ifdef __APPLE__
    ImGui_ImplMetal_NewFrame(rp);
#else
    ImGui_ImplVulkan_NewFrame();
#endif
    ImGui::NewFrame();

    if (g_settings.show_fps) {
        // One small line for benchmarks: fps, the process's CPU share, the GPU's busy share, RAM, VRAM. A platform that
        // cannot report one of them prints "-" (see runtime/bench_hud.h) instead of a number that means nothing.
        char ram[16], vram[16];
        bench_size(hud.rss, ram, sizeof ram);
        bench_size(hud.vram, vram, sizeof vram);
        char line[128];
        if (hud.cpu_ready && hud.gpu_ready && hud.vram_ready)
            snprintf(line, sizeof line, "%.0f fps  cpu %.0f%%  gpu %.0f%%  ram %s  vram %s", hud.fps,
                     hud.cpu_pct < 0 ? 0.0f : hud.cpu_pct, hud.gpu_pct, ram, vram);
        else if (hud.cpu_ready && hud.gpu_ready)
            snprintf(line, sizeof line, "%.0f fps  cpu %.0f%%  gpu %.0f%%  ram %s", hud.fps,
                     hud.cpu_pct < 0 ? 0.0f : hud.cpu_pct, hud.gpu_pct, ram);
        else if (hud.cpu_ready)
            snprintf(line, sizeof line, "%.0f fps  cpu %.0f%%  ram %s", hud.fps, hud.cpu_pct < 0 ? 0.0f : hud.cpu_pct, ram);
        else snprintf(line, sizeof line, "%.0f fps  ram %s", hud.fps, ram);
        ImGui::SetNextWindowPos(overlay_corner(io.DisplaySize, scale), 0, ImVec2(1, 0));
        ImGui::SetNextWindowBgAlpha(0.45f);
        ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, ImVec2(6 * scale, 3 * scale));
        ImGui::Begin("##bench", NULL, ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_AlwaysAutoResize |
                                         ImGuiWindowFlags_NoInputs | ImGuiWindowFlags_NoNav | ImGuiWindowFlags_NoFocusOnAppearing);
        // A little smaller than the UI font, requested for this one draw (the type scale rule allows no window font
        // scaling): it sits over the picture for a whole session.
        const float bfs = ImGui::GetFontSize() * 0.85f;
        const ImVec2 bat = ImGui::GetCursorScreenPos();
        ImGui::Dummy(ImVec2(ImGui::CalcTextSize(line).x * 0.85f, bfs));
        ImGui::GetWindowDrawList()->AddText(ImGui::GetFont(), bfs, bat, PAL_TEXT, line);
        ImGui::End();
        ImGui::PopStyleVar();
    }
    // The free camera's badge is hidden while it is on (it is a default-on control now, and the badge covered the
    // corner of play): it only appears when the setting is off, to say the camera is not steering.
    (void)fc_act;

    if (note) mods_toast_draw(io.DisplaySize, g_font_big ? g_font_big : ImGui::GetFont(), scale);
    if (open) {
        // dim the game behind the menu
        ImGui::GetBackgroundDrawList()->AddRectFilled(ImVec2(0, 0), io.DisplaySize, PAL_BLACK_A(110));
        float w = fminf(io.DisplaySize.x * 0.95f, 1800 * scale), h = io.DisplaySize.y - 2 * 18 * scale;  // (all the height: a slim margin)
        ImGui::SetNextWindowPos(ImVec2(io.DisplaySize.x * 0.5f, io.DisplaySize.y * 0.5f), ImGuiCond_Always, ImVec2(0.5f, 0.5f));
        ImGui::SetNextWindowSize(ImVec2(w, h), ImGuiCond_Always);
        ImGui::Begin("##menu", NULL, ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_NoMove | ImGuiWindowFlags_NoSavedSettings);
        ImFont *keep_big = g_font_big;  // (the window in the menu's font; header() uses g_font_big)
        g_font_big = g_menu_font_big;
        g_ui_caption = g_menu_caption;
        ImGui::PushFont(g_menu_font);
        // the shell's header (title + close X) and rail, then the page
        bool back = tabs_body(scale, g_menu_font, g_menu_font_big, true, NULL, NULL, NULL);
        if (back) set_open(false);
        // B with nothing deeper open closes the menu (typing is from the frame before: still true the frame a field
        // lets go)
        bool any_popup = ImGui::IsPopupOpen("", ImGuiPopupFlags_AnyPopupId), typing = ui_text_busy();
        if (!any_popup && !typing && !shell_took_back() && !ui_text_busy() && !controls_ui_took_back() &&
            ImGui::IsWindowFocused(ImGuiFocusedFlags_RootAndChildWindows) &&
            (ImGui::IsKeyPressed(ImGuiKey_GamepadFaceRight, false) || ImGui::IsKeyPressed(ImGuiKey_Escape, false)))
            set_open(false);
        ImGui::PopFont();
        g_font_big = keep_big;
        ImGui::End();
        osk_draw(g_font_big, scale);  // (a text field activated with the controller)
    }

    if (kbd) keyboard_draw(io, scale);
    if (open) {
        ui_cursor_use(true);
    } else {
        ui_cursor_use(false);
    }
    if (open) mods_drop_overlay(scale);
    ImGui::Render();
    g_text_busy = open && ui_text_busy();
#ifdef __APPLE__
    id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:rp];
    ImGui_ImplMetal_RenderDrawData(ImGui::GetDrawData(), cb, enc);
    [enc endEncoding];
#else
    // ImGui records its commands itself. Not into cmd, the window image's command buffer, while the recorder thread
    // (record.c) may still be recording it (one thread at a time on a command buffer and its pool: f054d8b, the device
    // loss entering Mabe Village), and without waiting for the recorder to catch up every frame either (a full drain:
    // 20-30 ms a frame on the Steam Deck): into a secondary command buffer of device.c's, which the recorder executes
    // in cmd in order - after the uploads queued above (overlay icons). Decided right here, where the draw data is
    // final, so an overlay turning on during this function can't miss it. (Recorder off: into cmd directly.)
    void *oc = vk_overlay_begin(cmd);
    ImGui_ImplVulkan_RenderDrawData(ImGui::GetDrawData(), (VkCommandBuffer)oc);  // inside the window image's rendering
    vk_overlay_end(cmd, oc);
#endif
}
