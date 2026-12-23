// Exercise the actual parser/resolver/save path with isolated configuration files.
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "settings.h"
#include "nvn/gpu_caps.h"

bool bind_settings_load(const char *key, const char *val) { (void)key; (void)val; return false; }
void bind_settings_save(FILE *file) { (void)file; }

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "upscaler-auto")) {  // "upscaler = auto" / no upscaler line: the GPU's default
        settings_load();
        assert(g_settings.upscaler_auto);
        settings_resolve_defaults(true);
        assert(g_settings.upscaler == UPSCALE_BILINEAR && g_default_upscaler == UPSCALE_BILINEAR);
        settings_resolve_defaults(false);
        assert(g_settings.upscaler == UPSCALE_SHARP);
        settings_save();  // (still "auto")
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "recommended")) {  // issue #46: the High preset takes the best temporal engine
        settings_load();
        assert(g_settings.recommended_pending);  // (the start screen queued it)
        settings_resolve_defaults(false);
        g_gpu_tier = GPU_TIER_HIGH;
        settings_apply_pending(UPSCALE_FSR);  // (a High card that runs FSR 4: Native AA at the display's size)
        assert(!g_settings.recommended_pending);
#ifdef __APPLE__  // (Apple Silicon has presets of its own: MetalFX, always the game's own rate)
        assert(g_settings.upscaler == UPSCALE_METALFX_AA && !g_settings.upscaler_auto && g_settings.antialias == AA_OFF);
        assert(g_settings.fps_target == FPS_AUTO && g_settings.framegen == FRAMEGEN_OFF);
        assert(g_settings.shadow_quality == SHADOW_HIGH && g_settings.ao_quality == AO_HIGH && g_settings.anisotropy == 16);
        settings_apply_recommended(GPU_TIER_HIGH, -1);  // (no MetalFX Temporal here: Spatial and SMAA)
        assert(g_settings.upscaler == UPSCALE_METALFX && g_settings.antialias == AA_SMAA);
        settings_apply_recommended(GPU_TIER_MID, UPSCALE_METALFX_TEMPORAL);
        assert(g_settings.upscaler == UPSCALE_METALFX_TEMPORAL && g_settings.antialias == AA_OFF);
        settings_apply_pending(UPSCALE_METALFX_TEMPORAL);  // (nothing queued now: unchanged)
        assert(g_settings.upscaler == UPSCALE_METALFX_TEMPORAL);
#else
        assert(g_settings.upscaler == UPSCALE_FSR_AA && !g_settings.upscaler_auto && g_settings.antialias == AA_OFF);
        assert(g_settings.fps_target == FPS_120 && g_settings.framegen == FRAMEGEN_AUTO);
        assert(g_settings.shadow_quality == SHADOW_HIGH && g_settings.ao_quality == AO_HIGH && g_settings.anisotropy == 16);
        settings_apply_recommended(GPU_TIER_HIGH, UPSCALE_DLSS);  // (DLSS keeps its scaling mode; the frame rate is the same)
        assert(g_settings.upscaler == UPSCALE_DLSS && g_settings.fps_target == FPS_120 && g_settings.framegen == FRAMEGEN_AUTO);
        settings_apply_recommended(GPU_TIER_HIGH, -1);  // (no temporal engine here: the default upscaler, SMAA, the game's own rate)
        assert(g_settings.upscaler == g_default_upscaler && g_settings.upscaler_auto && g_settings.antialias == AA_SMAA);
        assert(g_settings.fps_target == FPS_AUTO && g_settings.framegen == FRAMEGEN_OFF);
        settings_apply_recommended(GPU_TIER_HIGH, UPSCALE_FSR);  // (then a player picks a lower tier: both reset)
        settings_apply_recommended(GPU_TIER_MID, UPSCALE_DLSS);  // (only High takes the temporal engine)
        assert(g_settings.upscaler == g_default_upscaler && g_settings.antialias == AA_SMAA);
        assert(g_settings.fps_target == FPS_AUTO && g_settings.framegen == FRAMEGEN_OFF);
        settings_apply_pending(UPSCALE_FSR);  // (nothing queued now: unchanged)
        assert(g_settings.upscaler == g_default_upscaler);
#endif
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "temporal-default")) {  // "auto" is the best temporal engine on a High card, every start
        settings_load();
        settings_resolve_defaults(false);
        const bool chosen = atoi(argv[2]) != 0;  // (1: the ini named an upscaler; 0: auto, or none)
        assert(g_settings.upscaler_auto == !chosen);
        const int def = g_settings.upscaler;  // (what "auto" resolved to: the default upscaler; or the chosen value)
        g_gpu_tier = GPU_TIER_HIGH;
        settings_resolve_temporal_default(-1);  // (no engine runs here: nothing changes)
        assert(g_settings.upscaler == def);
        settings_resolve_temporal_default(UPSCALE_FSR);  // (FSR 4 / 3.1: Native AA at the display's size, as the preset picks it)
        assert(g_settings.upscaler == (chosen ? def : UPSCALE_FSR_AA));
        assert(g_settings.upscaler_auto == !chosen);  // (still "auto": a later change - the library installed - resolves again)
        settings_resolve_defaults(false);
        settings_resolve_temporal_default(UPSCALE_DLSS);  // (DLSS keeps its scaling mode)
        assert(g_settings.upscaler == (chosen ? def : UPSCALE_DLSS));
        settings_resolve_defaults(false);
        g_gpu_tier = GPU_TIER_MID;  // (only High takes it, as the recommended preset)
        settings_resolve_temporal_default(UPSCALE_DLSS);
        assert(g_settings.upscaler == def);
        g_gpu_tier = GPU_TIER_LOW;
        settings_resolve_temporal_default(UPSCALE_FSR);
        assert(g_settings.upscaler == def);
        settings_save();  // (what the player chose stays what the file says: "auto" stays "auto", a named upscaler stays)
        // "Reset this page" goes back to auto and, on a High card whose engine runs, to that engine
        g_gpu_tier = GPU_TIER_HIGH;
        gpu_caps_set_available(GPU_ENGINE_FSR, true, GPU_WHY_OK);
        g_settings.hud_edges = true;  // (SKY-85: a Video page row)
        settings_reset_video();
        assert(!g_settings.hud_edges);
        assert(g_settings.upscaler_auto && g_settings.upscaler == UPSCALE_FSR_AA);
        gpu_caps_set_available(GPU_ENGINE_FSR, false, GPU_WHY_NO_RUNTIME);
        settings_reset_video();
        assert(g_settings.upscaler_auto && g_settings.upscaler == g_default_upscaler);
        // (the reset is the one place that sets "auto" itself: not saved here)
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "res-auto")) {  // "resolution = auto" / none: 1x on every GPU (settings.c g_default_res_mode)
        settings_load();
        assert(g_settings.res_auto);
        settings_resolve_defaults(true);
        assert(g_settings.res_mode == 1 && g_default_res_mode == 1 && g_gpu_integrated);
        settings_resolve_defaults(false);
        assert(g_settings.res_mode == 1 && !g_gpu_integrated);
        settings_save();  // (still "auto")
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "res-chosen")) {  // a saved resolution is kept on an integrated GPU
        settings_load();
        assert(!g_settings.res_auto);
        int mode = g_settings.res_mode;
        settings_resolve_defaults(true);
        assert(g_settings.res_mode == mode);
        settings_save();
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "upscaler-chosen")) {  // a choice is kept on an integrated GPU
        settings_load();
        assert(!g_settings.upscaler_auto);
        settings_resolve_defaults(true);
        assert(g_settings.upscaler == UPSCALE_SHARP);
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "upscaler-clamp")) {  // a value this OS's gate replaces is kept and said once
        settings_load();
        settings_log_upscaler_clamp();  // (the Metal backend's gate-time call: must not repeat the load line)
        assert(!g_settings.upscaler_auto);
        assert(g_settings.upscaler == atoi(argv[2]));  // kept as saved: the ini is not rewritten
        printf("stored=%d\n", g_settings.upscaler);
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "removed-keys")) {  // lines of removed features (builder/crates/repotests/tests/source_rules.rs REMOVED_KEYS)
        settings_load();
        assert(g_settings.show_fps && g_settings.zr_attack);  // (the lines before and after the removed ones still apply)
        settings_save();  // rewrite for the test to check: the removed keys are not written back
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "zr-attack")) {  // the ZR sword jab toggle
        settings_load();
        assert(g_settings.zr_attack == (atoi(argv[2]) != 0));
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 6 && !strcmp(argv[1], "stick")) {  // stick deadzones, outer range and calibrated centre
        settings_load();
        assert(fabsf(g_settings.lstick_deadzone - (float)atof(argv[2])) < 0.005f);
        assert(fabsf(g_settings.rstick_deadzone - (float)atof(argv[3])) < 0.005f);
        assert(fabsf(g_settings.stick_outer_range - (float)atof(argv[4])) < 0.005f);
        char b[64];
        snprintf(b, sizeof b, "%d,%d,%d,%d", g_settings.stick_center[0], g_settings.stick_center[1],
                 g_settings.stick_center[2], g_settings.stick_center[3]);
        assert(!strcmp(b, argv[5]));
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "fps")) {  // the frame rate setting (FPS_*)
        settings_load();
        assert(g_settings.fps_target == atoi(argv[2]));
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "screen-filter")) {  // the Cosmetics screen filter (index into g_screen_filters)
        settings_load();
        assert(g_settings.screen_filter == atoi(argv[2]));
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "free-cam")) {  // free camera: persisted toggle and clamped right-stick scale
        settings_load();
        assert(g_settings.free_cam == (atoi(argv[2]) != 0));
        assert(fabsf(g_settings.free_cam_sens - (float)atof(argv[3])) < 0.005f);
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "free-cam-mouse")) {  // the mouse camera exists only on top of the free camera
        settings_load();
        assert(g_settings.free_cam == (atoi(argv[2]) != 0));
        assert(g_settings.mouse_camera == (atoi(argv[3]) != 0));  // (a file with a mouse camera and no free camera loads off)
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 5 && !strcmp(argv[1], "mouse")) {  // keyboard+mouse: camera / combat toggles and clamped sensitivity
        settings_load();
        assert(g_settings.mouse_camera == (atoi(argv[2]) != 0));
        assert(g_settings.mouse_combat == (atoi(argv[3]) != 0));
        assert(fabsf(g_settings.mouse_sens - (float)atof(argv[4])) < 0.005f);
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 5 && !strcmp(argv[1], "mouse-combat")) {  // mouse combat deadzone, diagonal snap, and RMB shield bash
        settings_load();
        assert(fabsf(g_settings.mouse_deadzone - (float)atof(argv[2])) < 0.05f);
        assert(fabsf(g_settings.mouse_diag_snap - (float)atof(argv[3])) < 0.005f);
        assert(g_settings.mouse_rmb_bash == (atoi(argv[4]) != 0));
        settings_save();  // rewrite for the test to check
        return 0;
    }
    if (argc == 3 && strcmp(argv[1], "skip-launcher") == 0) { // saved skip-start-screen bool
        settings_load();
        assert(g_settings.skip_launcher == (atoi(argv[2]) != 0));
        settings_save(); // rewrite for the Python check
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "resets")) {  // the menu's "Reset this page": the page's rows only
        settings_load();
        const bool vsync = g_settings.vsync;  // (the default: on on macOS, off elsewhere)
        g_settings.volume = 0.5f, g_settings.reverb = false, g_settings.vsync = !vsync, g_settings.anisotropy = 4;
        g_settings.music_volume = 0.25f, g_settings.effects_volume = 1.5f, g_settings.battle_music = false;  // (#66, #67)
        g_settings.audio_output = AUDIO_OUT_71;  // (SKY-84)
        g_settings.lod_bias = -1.0f, g_settings.res_mode = 3, g_settings.res_auto = false, g_settings.fullscreen = true;
        g_settings.mouse_sens = 2.0f, g_settings.mouse_combat = true, g_settings.rumble = false, g_settings.motion_sens = 200;
        g_settings.stick_center[0] = 123, g_settings.motion_bias[1] = 0.5f;
        g_settings.cheat_hearts = true, g_settings.cheat_stamina = true, g_settings.cheat_invincible = true;
        g_settings.cheat_move_speed = 2.0f, g_settings.cheat_run_speed = 1.75f, g_settings.cheat_game_speed = 1.5f;
        settings_reset_cheats();
        assert(!g_settings.cheat_hearts && !g_settings.cheat_stamina && !g_settings.cheat_invincible);
        assert(g_settings.cheat_move_speed == 1.0f && g_settings.cheat_run_speed == 1.0f && g_settings.cheat_game_speed == 1.0f);
        assert(g_settings.volume == 0.5f && g_settings.vsync != vsync && g_settings.mouse_sens == 2.0f);  // (cheats left the other pages alone)
        settings_reset_audio();
        assert(g_settings.volume == 1.0f && g_settings.reverb && g_settings.movie_audio && !g_settings.movie_av1);
        assert(g_settings.music_volume == 1.0f && g_settings.effects_volume == 1.0f && g_settings.battle_music);
        assert(g_settings.audio_output == AUDIO_OUT_STEREO);
        assert(g_settings.vsync != vsync && g_settings.anisotropy == 4);  // (audio left the video rows alone)
        settings_reset_video();
        assert(g_settings.vsync == vsync && g_settings.anisotropy == 16 && g_settings.lod_bias == 0.0f);
        assert(g_settings.res_auto && g_settings.upscaler_auto);
        assert(g_settings.fullscreen);  // (the window's own state stays)
        assert(g_settings.mouse_combat && g_settings.mouse_sens == 2.0f);  // (video left the controls alone)
        settings_reset_controls();
        assert(!g_settings.mouse_combat && g_settings.mouse_sens == 1.0f && g_settings.rumble && g_settings.motion_sens == 100);
        assert(g_settings.stick_center[0] == 123 && g_settings.motion_bias[1] == 0.5f);  // (what the player measured stays)
        return 0;
    }
    if (argc == 6 && !strcmp(argv[1], "ss-cheats")) {  // the SS HD cheats: toggles round-trip, speeds clamp to 1.0x..2.0x
        settings_load();
        assert(g_settings.cheat_stamina == (atoi(argv[2]) != 0));
        assert(fabsf(g_settings.cheat_move_speed - (float)atof(argv[3])) < 0.005f);
        assert(fabsf(g_settings.cheat_run_speed - (float)atof(argv[4])) < 0.005f);
        assert(fabsf(g_settings.cheat_game_speed - (float)atof(argv[5])) < 0.005f);
        settings_save();
        return 0;
    }
    if (argc == 5 && !strcmp(argv[1], "audio-mix")) {  // #66 / #67: music and effects levels clamp to 0..2, the switch round-trips
        settings_load();
        assert(fabsf(g_settings.music_volume - (float)atof(argv[2])) < 0.005f);
        assert(fabsf(g_settings.effects_volume - (float)atof(argv[3])) < 0.005f);
        assert(g_settings.battle_music == (atoi(argv[4]) != 0));
        settings_save();
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "bridge")) {  // SKY-93: the localhost bridge, off by default; a bad port reads as the default
        settings_load();
        assert(g_settings.bridge == (atoi(argv[2]) != 0));
        assert(g_settings.bridge_port == atoi(argv[3]));
        settings_save();
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "hud-edges")) {  // SKY-85: HUD at the screen edges, default off, round-trips
        settings_load();
        assert(g_settings.hud_edges == (atoi(argv[2]) != 0));
        settings_save();
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "audio-output")) {  // SKY-84: the sound output (0 stereo, 1 mono, 2 5.1, 3 7.1) round-trips
        settings_load();
        assert(g_settings.audio_output == atoi(argv[2]));
        settings_save();
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "texpack")) {  // the global texture-pack switch and its PNG size cap (0 = full)
        settings_load();
        assert(g_settings.texpack == (atoi(argv[2]) != 0));
        assert(g_settings.texpack_max == atoi(argv[3]));
        settings_save();
        return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "framegen")) {  // the frame-generation axis and the migrated latency axis
        settings_load();
        assert(g_settings.framegen == atoi(argv[2]));
        assert(g_settings.latency == atoi(argv[3]));
        settings_save();  // rewrite for the Python check
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "isa")) {  // CPU baseline: v3 (0) default, v2 (1) round-trips
        settings_load();
        assert(g_settings.game_isa == atoi(argv[2]));
        settings_save();
        return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "movie-av1")) {  // AV1 CPU option: default off, 0/1/cpu/on round-trip
        settings_load();
        assert(g_settings.movie_av1 == (atoi(argv[2]) != 0));
        settings_save();
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "reload")) {  // in-place reboot rereads the ini (e.g. a changed language)
        settings_load();
        assert(!strcmp(settings_language(), "es"));
        const char *path = getenv("LARECOMP_SETTINGS");
        assert(path && *path);
        FILE *f = fopen(path, "w");
        assert(f);
        fputs("language = de\n", f);
        assert(fclose(f) == 0);
        settings_load();
        assert(!strcmp(settings_language(), "de"));
        f = fopen(path, "w");
        assert(f);
        fputs("language = es-419\n", f);
        assert(fclose(f) == 0);
        settings_load();
        assert(!strcmp(settings_language(), "es"));  // #47: LatAm Spanish is selectable; the game still reads plain "es"
        assert(!strcmp(settings_language_name(), "Spanish (LatAm)"));
        f = fopen(path, "w");
        assert(f);
        fputs("language = de\n", f);
        assert(fclose(f) == 0);
        settings_load();
        assert(!strcmp(settings_language(), "de"));
        return 0;
    }
    assert(argc == 2);
    settings_load();
    assert(!g_settings.upscaler_auto);
    assert(!strcmp(settings_language(), argv[1]));
    assert(g_settings.aspect == ASPECT_ORIGINAL);
    assert(g_settings.upscaler == UPSCALE_BILINEAR);
    assert(g_settings.prompts == PROMPTS_XBOX);
    assert(g_settings.volume == 1.25f);
    settings_save();
    return 0;
}
