// User settings (skywardrecomp.ini next to the executable's working directory), edited from the in-game menu.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum { ASPECT_UNLOCKED = 0, ASPECT_ORIGINAL = 1 };
enum { RES_MATCH = 0, /* 1..8 = 1x..8x */ RES_DYNAMIC = 9, RES_Q75 = 10, RES_Q25 = 11, RES_Q50 = 12 };
// (11 was 67% of the display: skywardrecomp.ini "67%" now loads as RES_Q75)
// New values go at the end: saved settings must not change meaning (SKY-24).
enum { UPSCALE_BILINEAR = 0, UPSCALE_METALFX = 1 /* macOS */, UPSCALE_FSR1 = 2 /* Windows: AMD FSR 1 */,
       UPSCALE_FSR = 3 /* Vulkan: AMD FSR 3.1 / 4, only when the DLLs are present */,
       UPSCALE_DLSS = 4 /* Vulkan: NVIDIA DLSS, only on an RTX GPU with the NGX runtime */,
       UPSCALE_DLAA = 5 /* Vulkan: NVIDIA DLAA, the same network without scaling */,
       UPSCALE_FSR_AA = 6 /* Vulkan: AMD FSR's Native AA, the same engine at the display's size */,
       UPSCALE_METALFX_TEMPORAL = 7 /* macOS: Apple MetalFX Temporal */,
       UPSCALE_METALFX_AA = 8 /* macOS: Apple MetalFX Native AA (1:1 at display's size) */ };
#ifdef __APPLE__
#define UPSCALE_SHARP UPSCALE_METALFX  // each OS's non-bilinear upscaler (the default)
#else
#define UPSCALE_SHARP UPSCALE_FSR1
#endif
enum { AA_OFF = 0, AA_SMAA = 1 };
// The frame-generation axis: Off, Auto (a maker picks), or 2..8 made frames per real frame (one stored value)
enum { FRAMEGEN_OFF = 0, FRAMEGEN_AUTO = 1, FRAMEGEN_MAX = 8 };
// The latency axis: one stored value for whichever vendor engine the machine can run
enum { LATENCY_OFF = 0, LATENCY_ANTI_LAG = 1, LATENCY_REFLEX = 2 };
// the frame rate: the game's own 60 / 30 (Auto), or a target the game's timestep follows (runtime/hle/framepace.c)
enum { FPS_AUTO = 0, FPS_30 = 30, FPS_60 = 60, FPS_90 = 90, FPS_120 = 120, FPS_UNLOCKED = -1 };
enum { AUDIO_OUT_STEREO = 0, AUDIO_OUT_MONO = 1, AUDIO_OUT_51 = 2, AUDIO_OUT_71 = 3 };  // the sound output (the Switch mixes 5.1 at most)
enum { SHADOW_DEFAULT = 0, SHADOW_HIGH = 1 };  // the game's shadow map: the Switch's size or twice it (output_scale_shadow)
enum { AO_SWITCH = 0, AO_HIGH = 1, AO_OFF = 2 };  // the game's ambient occlusion: the Switch's size, up to twice it (output_scale_ao), or none
enum { PROMPTS_AUTO = 0, PROMPTS_NINTENDO = 1, PROMPTS_XBOX = 2, PROMPTS_PLAYSTATION = 3 };
// Which face button confirms in our own menus (runtime/ui/pad_nav.mm); the game's input is never affected
enum { MENU_CONFIRM_GAME = 0, MENU_CONFIRM_CONTROLLER = 1 };
enum { CHAOS_LETTERS_OFF = 0, CHAOS_LETTERS_EXPLORED = 1, CHAOS_LETTERS_MAP = 2 /* explored, all with the Map */ };
// System language served to the game (runtime/services/am.c GetDesiredLanguage, services/hid_set.c GetLanguageCode):
// the game picks its text language from it, as it would from the Switch's own system setting. LANG_AUTO follows the
// host locale ($LC_ALL / $LC_MESSAGES / $LANG); the rest are the codes of the languages the game has text for.
enum { LANG_AUTO = 0, LANG_ARABIC_PACK = 12, LANG_ES_LATAM = 13, N_LANGUAGES };  // es-419: LatAm Spanish (#47), served to the game as "es"
extern const char *const g_language_codes[N_LANGUAGES];  // saved codes: "ja", "en-US", "es", ...
extern const char *const g_language_names[N_LANGUAGES];  // for the menu ("Auto", "Japanese", ..., "Spanish")

// The x86-64 instruction-set baseline the game code is built for (settings "game_isa"; the gamebuild
// uses it for -march): v3 = AVX2+FMA+BMI2 (default), v2 = AVX1 (Sandy Bridge / 2011 or newer).
enum { GAME_ISA_V3 = 0, GAME_ISA_V2 = 1 };
typedef struct {
    bool hud_edges;      // ultrawide: small HUD panes move toward the screen edges instead of sitting in the 16:9 box (SKY-85)
    int aspect;          // ASPECT_*: unlocked = fill the window (wider/taller views), original = 16:9 with bars
    bool fullscreen;
    int res_mode;        // RES_MATCH, 1..4 (N x the Switch's 1080p), RES_DYNAMIC, RES_Q75/50/25 (share of the display)
    bool res_auto;       // never chosen: the default for this GPU (settings_resolve_defaults); saved as "auto"
    int upscaler;        // UPSCALE_*: how a lower internal resolution reaches the window (MetalFX: macOS, FSR 1: Windows)
    bool upscaler_auto;  // never chosen: the default for this GPU (settings_resolve_defaults); saved as "auto"
    bool sharpen;        // contrast-adaptive sharpening of the final image (Vulkan RCAS), independent of upscaling
    int antialias;       // AA_*: anti-aliasing of the game image before it is scaled to the window
    int anisotropy;      // forced anisotropic filtering for mipmapped textures: 0 = the game's own, else 2/4/8/16
    float lod_bias;      // added to the game's mip LOD bias, -2..0 (negative = sharper textures)
    int ao_quality;      // AO_*: the resolution of the game's ambient occlusion
    int shadow_quality;  // SHADOW_*: the resolution of the game's shadow map
    float volume;        // master volume, 1 = 100%
    bool reverb;         // room reverb effect
    bool movie_audio;
    bool movie_av1;        // movies: decode AV1 video on the CPU (dav1d). Off: the existing video codecs only
    float music_volume;    // the game's music (BGM, battle music, fanfares), 1 = the game's own level (#66)
    float effects_volume;  // every other sound: effects and voices, 1 = the game's own level (#66)
    int audio_output;      // AUDIO_OUT_*: the speakers (live: services/audio.c audio_output_apply); 5.1 / 7.1 need a device with that many channels (SKY-84)
    bool battle_music;     // off: regular enemies near Link don't switch to battle music; bosses and flying keep it (#67)
    bool show_fps;
    bool vsync;              // Vulkan: FIFO present (next launch). Metal: CAMetalLayer.displaySyncEnabled (live; default on)
    int fullscreen_monitor;  // 0 Auto: the window's current display; else the 1-based SDL display order
    bool anti_lag;           // Vulkan AMD Anti-Lag 2 (next launch); the legacy key of the latency axis below
    int latency;             // LATENCY_*: 0 Off, 1 AMD Anti-Lag 2, 2 NVIDIA Reflex (settings.c migrates anti_lag)
    int framegen;            // FRAMEGEN_*: 0 Off, 1 Auto, 2..8 a fixed made-frames multiplier
    bool texpack;            // Vulkan: a pack in <data root>/textures replaces matching game textures (LARECOMP_TEXPACK=0/1, next launch)
    int texpack_max;         // its PNG size cap: 0 = full, 1024 or 2048 (LARECOMP_TEXPACK_MAX)
    int fps_target;      // FPS_*: the frame rate (Auto: the game's own choice)
    bool dpad_move;      // the d-pad (and arrow keys) move Link like the stick
    bool free_cam;       // free camera without holding L
    bool zr_attack;      // a ZR tap jabs with the sword (runtime/hle/zr_tap.h)
    float free_cam_sens; /* camera-only right-stick scale, 0.25..2.0 */
    bool mouse_camera;   // the mouse turns the camera (runtime/hle/mouse_sword.h)
    bool mouse_combat;   // the mouse swings / aims the sword
    float mouse_sens;    // mouse sensitivity, 0.25..4.0
    bool mouse_invert_x; // negate the mouse's horizontal camera motion
    bool mouse_invert_y; // negate the mouse's vertical camera motion
    float mouse_deadzone;  // slash direction deadzone in px (MS_DEFAULT_DEADZONE 4.0, MS_MIN..MAX 2..32)
    float mouse_diag_snap; // diagonal snap ratio (MS_DEFAULT_DIAG_SNAP 0.4142, 0.25..0.80; higher = stricter diagonals)
    bool mouse_rmb_bash;   // RMB press triggers timed shield bash / parry pulse (LS click)
    bool point_toggle;     // the sword pointing key toggles the mode instead of holding it
    float lstick_deadzone; // left pad stick: radial deadzone as a share of the range (0..0.5, runtime/stick.h)
    float rstick_deadzone; // right pad stick: the same
    float stick_outer_range;  // radius mapped to full stick output (0.7..1.0; a worn stick saturates sooner)
    int32_t stick_center[4];  // resting values of the sticks (lx, ly, rx, ry; game sign: up = +y), from "Calibrate sticks"
    bool motion_controls;  // gyro swings the sword (runtime/motion.h; a controller with sensors)
    int motion_sens;       // swing threshold: percent of 150 deg/s (50..300)
    bool gyro_aim;         // six-axis gyro aiming for bow, slingshot, beetle, first-person view
    float gyro_sens;       // six-axis gyro aim sensitivity (0.1..2.0, runtime/hle/sixaxis_motion.h)
    float motion_bias[3];  // the gyro's resting values (gravity-free rotation bias), from "Calibrate motion"
    bool dsu_enabled;      // a DSU (Cemuhook UDP) server's gyro swings the sword too (runtime/dsu.c; needs motion_controls)
    char dsu_host[64];     // the DSU server's address ("127.0.0.1")
    bool bridge;           // the localhost guest-memory bridge for tools such as the Archipelago client (SKY-93; off)
    int bridge_port;       // its TCP port, 127.0.0.1 only
    int dsu_port;          // its UDP port (26760 is Cemuhook's)
    bool rumble;         // controller vibration from the game (runtime/hle/input.c)
    bool skip_launcher; // Skip the start screen on launch; menu toggle restores it.
    int rumble_strength; // its intensity, percent (25 / 50 / 75 / 100)
    bool controller_light; // the controller's light bar shows Link's health (runtime/led.h, hle/input.c)
    bool bg_input;       // controllers keep working while the window isn't in front (SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS)
    bool move_360;       // no effect: an LA leftover (its hle/qol.c went in 7bf4881e; SS moves in any direction). Kept: frozen ini key
    int language;        // LANG_AUTO or an index into g_language_codes: the game's text language
    int game_isa;        // GAME_ISA_*: the CPU baseline the game code is built for (restart)
    int prompts;         // PROMPTS_*: button glyphs (auto = follow the controller SDL reports): runtime/nvn/texpatch.c
    int menu_confirm;    // MENU_CONFIRM_*: game layout (right confirms, bottom goes back) or the controller's convention
    bool inv_keys;       // randomizer: show every dungeon's keys on the pause menu's Items page
    bool tracker;        // randomizer: check tracker on the pause menu's Map page
    int tracker_filters; // its filter bar (runtime/ui/tracker_overlay.mm bits), -1 = the defaults; no menu row
    int chaos_letters;   // CHAOS_LETTERS_*: room-shuffle doorway letters on the dungeon map
    bool aspect_asked;   // the start screen's one-time "authentic 16:9 or unlocked?" question was answered
    bool look_asked;     // the start screen's one-time "original or Vivid?" question was answered (also queues the recommended video settings)
    // The first-run calibration's record (runtime/autocal.c): the version it ran for, the plan it chose and the p95 it
    // measured. Appended keys: autocal_version / autocal_plan / autocal_fps.
    int autocal_version;
    char autocal_plan[16];
    float autocal_fps;
    bool recommended_pending;  // the recommended video settings wait for the GPU: the start screen runs before it is known (settings_apply_pending)
    bool menu_tip_seen;  // the start screen's one-time "how to open the menu" note was shown (first PLAY ever)
    bool onedrive_kept;  // the start screen's OneDrive warning (Windows) was answered with Keep here
    // cheats (runtime/ui/cheats.mm), applied every presented frame (SS has no in-play signal yet: hle/warp.c)
    bool cheat_hearts;   // health kept at 20 hearts (RAM)
    bool cheat_ammo;     // kept for saved files: the community catalog has no ammo code (no row)
    bool cheat_rupees;   // rupees kept at 9999 (RAM)
    bool cheat_stamina;        // stamina kept full (RAM)
    bool cheat_invincible;     // the damage function is skipped (code patch)
    bool cheat_skyward_strike; // the Skyward Strike stays charged (RAM)
    bool cheat_hit_range;      // sword reach (no verified site yet: the row is greyed)
    bool cheat_moonjump;       // hold L + A to float up (RAM)
    bool cheat_loftwing;       // Loftwing charges stay at 3 (RAM)
    bool cheat_beetle;         // Beetle flight timer stays full (code patch)
    float cheat_move_speed;    // walk speed, 1.0x..2.0x (code patch)
    float cheat_run_speed;     // sprint speed, 1.0x..2.0x (code patch)
    float cheat_game_speed;    // game speed, 1.0x..2.0x (frame timestep)
    int screen_filter;        // 0 Off, 1 Grayscale, 2 Vivid (runtime/nvn/screen_filter.h)
} Settings;


enum { N_SCREEN_FILTERS = 3 };
extern const char *const g_screen_filters[N_SCREEN_FILTERS];  // (the menu's names)

extern Settings g_settings;

void settings_load(void);
void settings_save(void);
// When a changed setting takes effect (the menu's restart bar, ui/shell.mm). Most at once. Some when the game boots, which
// reads them then (Language, Sound output): a reboot of the game in place. Some only in a new process, since the GPU
// device and NVIDIA's NGX start once (AMD Anti-Lag 2, DLSS / DLAA): a relaunch.
enum { RESTART_NONE, RESTART_GAME, RESTART_APP };
void settings_note_launch(void);        // main: the values this process started with
void settings_note_boot(bool running);  // main: the game booted (true) or was torn down (false)
int settings_restart_needed(char *labels, size_t n);  // RESTART_* for the changes since; labels: their menu names
// A stored upscaler this OS's gate replaces (a Vulkan-only value saved on Windows, read on macOS) is kept in the ini
// and answered by gpu_caps_gate(): say it once, with the reason and the value actually used, so the picture is never
// silently different from the menu row. No line when the gate keeps the stored value. Called by settings_load (the
// stored value's own path) and the Metal backend's init (the renderer's gate use); a guard keeps it to one line.
void settings_log_upscaler_clamp(void);
// "Reset this page" in the menu: the page's settings back to the build's defaults (after settings_load)
void settings_reset_video(void);
void settings_reset_audio(void);
void settings_reset_controls(void);
void settings_reset_cheats(void);
// At device init: the defaults that depend on the GPU. integrated (Vulkan: an integrated GPU; never on macOS): plain
// bilinear upscaling instead of the sharp upscaler, whose pass at the window's size costs as much as the game's frame
// there (UHD 770: FSR 1 + SMAA 8 ms of GPU per frame at 1080p, 20 ms at 4K), and Dynamic resolution instead of Match
// display. A player's own choice is kept. Anti-aliasing is off by default everywhere. LARECOMP_INTEGRATED=0/1 (test):
// treat the GPU as dedicated / integrated.
void settings_resolve_defaults(bool integrated);
// The GPU's class for the "Recommended" video settings: from integrated / dedicated memory (GPU_TIER_*). Unknown: mid.
enum { GPU_TIER_LOW = 0, GPU_TIER_MID = 1, GPU_TIER_HIGH = 2 };
void settings_set_gpu(const char *name, bool integrated, unsigned long long vram_mb);
extern int g_gpu_tier;
extern const char *const g_gpu_tier_names[3];  // "Low", "Mid", "High"
// Puts the video rows that cost GPU time (anti-aliasing, shadows, ambient occlusion, anisotropy, resolution, upscaler,
// frame rate, frame generation) at what this GPU's tier handles, replacing the player's own pick of those rows; the
// screen filter and the window's own state stay as they are. High + a temporal engine: Native AA (FSR) or DLSS,
// 120 fps, frame generation Auto; every other case: the game's own rate, frame generation off.
void settings_apply_recommended(int tier, int best_temporal);  // GPU_TIER_*; best_temporal: UPSCALE_DLSS / UPSCALE_FSR the GPU runs, or -1
// Applies the recommended settings once, when the start screen queued them (recommended_pending) and the GPU is known.
void settings_apply_pending(int best_temporal);
// "auto" upscaler on a High card that runs a temporal engine: that engine, on every start (see settings.c). A named one stays.
void settings_resolve_temporal_default(int best_temporal);
extern int g_default_upscaler;  // UPSCALE_*: what the menu shows as the default
extern int g_default_res_mode;  // RES_*: likewise
// An integrated GPU (as settings_resolve_defaults was told): the fixed 1x renders 1280x720 there, what the game itself
// picked on such a GPU (runtime/nvn/output_scale.c)
extern bool g_gpu_integrated;
// The language code to serve the game ("es", "en-US", ...): the setting, or the host locale for LANG_AUTO
const char *settings_language(void);
// That code's name for the menu ("Spanish")
const char *settings_isa_march(void);  // the -march for the selected CPU baseline (gamebuild)
const char *settings_language_name(void);
