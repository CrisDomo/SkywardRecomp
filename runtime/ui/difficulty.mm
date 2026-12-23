// Gameplay tab (was Difficulty): the plain settings levers, as option rows (option_rows.h). Settings persist in
// skywardrecomp.ini (g_settings).
#include <stdio.h>

#include "imgui.h"
#include "option_rows.h"

extern "C" {
#include "../settings.h"
}

// Plain levers, each at the game's own value by default (Default, off), as option rows (option_rows.h).
extern "C" void difficulty_draw(float scale) {
    opt_begin("##general", scale);
    opt_section("Game");
    {
        // what the game is told the console's language is: its text follows this (runtime/settings.c)
        char autol[64];
        snprintf(autol, sizeof autol, "Auto (%s)", settings_language_name());
        const char *names[N_LANGUAGES];
        names[0] = autol;
        for (int i = 1; i < N_LANGUAGES; i++) names[i] = g_language_names[i];
        opt_restart_next();
        if (opt_choice("Language", &g_settings.language, names, N_LANGUAGES, LANG_AUTO,
                       "Arabic needs the separate language pack. Language changes apply after restart."))
            settings_save();
        opt_restart_next();
        {
            const char *isa_names[2] = {"AVX2 (x86-64-v3)", "AVX1 (x86-64-v2)"};
            if (opt_choice("CPU baseline", &g_settings.game_isa, isa_names, 2, GAME_ISA_V3,
                           "The instruction set the recompiled game code uses. AVX1 runs on older CPUs "
                           "(Sandy Bridge / 2011 or newer) at a small FP precision cost; AVX2 is the default. "
                           "Applies after restart."))
                settings_save();
        }
    }
    if (opt_toggle("Skip start screen", &g_settings.skip_launcher, false, "Start the game directly on launch."))
        settings_save();
    opt_section("On screen");
    opt_toggle("Performance overlay", &g_settings.show_fps, false,
               "One small line in the top right corner for benchmarks: frame rate, this process's CPU use, the GPU's "
               "busy share, RAM and VRAM. What this machine cannot report reads \"-\".");
    // (LA's levers - hookshot, Guardian Acorns, walk speed, damage, timer, LiveSplit - are gone: their
    // patch sites are LA addresses, 0 in SS)
    opt_end();
}
