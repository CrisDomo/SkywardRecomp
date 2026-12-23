// A fatal error, explained to the player: the crash dialog (plat_fatal_notice) says what went wrong in plain words
// and what to do about it; the technical lines (FATAL / signal, backtrace, registers) stay in the log for bug reports.
// Known causes are recognised from what the runtime knows when it stops: the fatal line, where the crash was (the
// game code, SkywardRecomp itself, the graphics driver), and the game files.
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <ctype.h>

#include "game_addresses.h"
#include "platform.h"
#include "rt.h"
#include "settings.h"
#include "crash_class.h"

static char g_line[512];   // the first fatal line (FATAL message / "signal 11 accessing 0x10")
static uint64_t g_pc;      // a crash's host pc (0: a FATAL)
static uint64_t g_x[31];   // the crashing thread's guest registers (rt_crash_regs)
void rt_crash_regs(const uint64_t *x) { memcpy(g_x, x, sizeof g_x); }
const char *rt_crash_line(void) { return g_line[0] ? g_line : "fatal"; }

// The Charged Skyward Strike cheat's constant over the top of a pointer (0x01200070064fb880: a player's crash in 0.9.0).
// Nothing else makes such a value. Not looked for: pointers into the game's code, which every crash has (x30).
static bool any_cheat_corrupted_pointer(void) {
    for (int i = 0; i < 30; i++)
        if (g_x[i] >> 48 == 0x0120 && (g_x[i] & 0xffffffffffffull) >= GUEST_LO && (g_x[i] & 0xffffffffffffull) < GUEST_HI) return true;
    return false;
}
static bool ram_cheats_on(void) {
    return g_settings.cheat_hearts || g_settings.cheat_rupees || g_settings.cheat_stamina || g_settings.cheat_loftwing ||
           g_settings.cheat_skyward_strike || g_settings.cheat_moonjump;
}
int rt_romfs_files = -1;   // the game's own RomFS files (runtime/services/fs.c; -1: not read yet)
uint64_t rt_romfs_bytes;   // their sizes summed (issue #391: one damaged file, every file there)
int rt_romfs_missing;      // the game's files not found by name and size (#391: a renamed file keeps count and bytes)

void rt_fatal_msg(const char *fmt, ...) {
    char b[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(b, sizeof b, fmt, ap);
    va_end(ap);
    fprintf(stderr, "FATAL: %s", b);
    if (!g_line[0]) snprintf(g_line, sizeof g_line, "%s", b);
}

void rt_crash_fault(const char *what, uint64_t fa, uint64_t pc) {
    if (!g_line[0]) snprintf(g_line, sizeof g_line, "%s accessing %#llx", what, (unsigned long long)fa);
    if (!g_pc) g_pc = pc;
}

static bool has(const char *s) { return strstr(g_line, s) != NULL; }

const char *rt_host_fn_name(uint64_t pc, uint64_t *offset);  // runtime/dispatch.c: inside the game code?

static bool contains_nocase(const char *hay, const char *needle) {  // (no strcasestr on Windows)
    for (; *hay; hay++) {
        size_t i = 0;
        while (needle[i] && tolower((unsigned char)hay[i]) == tolower((unsigned char)needle[i])) i++;
        if (!needle[i]) return true;
    }
    return false;
}

// The graphics driver's own code (the crash was inside it, not in SkywardRecomp): Vulkan drivers on Windows / Linux,
// Apple's Metal driver
static bool in_gpu_driver(uint64_t pc) {
    char m[512];
    if (!pc || !plat_module_name(pc, m, sizeof m)) return false;
    static const char *const drivers[] = {"nvoglv", "nvgpucomp", "nvwgf", "libnvidia", "amdvlk", "amdxc", "atiumd",
                                          "atig6", "igvk", "igc64", "igd", "libvulkan_radeon", "libvulkan_intel",
                                          "libvulkan_nouveau", "libvulkan_lvp", "libvulkan_virtio", "AGXMetal",
                                          "MTLCompiler", "libLLVM", "radeonsi"};
    for (size_t i = 0; i < sizeof drivers / sizeof *drivers; i++)
        if (contains_nocase(m, drivers[i])) return true;
    return false;
}

void rt_crash_explain(char *out, size_t n, const char *log_path) {
    static const char *const report = "Please report it as a GitHub issue and attach the log file below. "
                                      "Your progress up to your last save or autosave is safe.";
    char head[160], what[400];
    int romfs_want = game_romfs_files(game_version());  // (0: unknown, the count says nothing)
    const int pc_in_game = g_pc && rt_host_fn_name(g_pc, NULL);
    const int cls = crash_classify(g_line, pc_in_game, in_gpu_driver(g_pc), rt_romfs_files, romfs_want, rt_romfs_missing,
                                   rt_romfs_bytes, romfs_want ? game_romfs_bytes(game_version()) : 0, ram_cheats_on(),
                                   any_cheat_corrupted_pointer());
    switch (cls) {
    case CRASH_ROMFS_INCOMPLETE:
        snprintf(head, sizeof head, "Your game files are incomplete");
        snprintf(what, sizeof what, "SkywardRecomp found %d of the game's %d files, and the game stopped when it needed "
                 "one that's missing. Copy your game files again so none are missing, then set them up again on the "
                 "start screen (Game Files).", rt_romfs_files, romfs_want);
        break;
    case CRASH_TEXT_CHANGED:
        snprintf(head, sizeof head, "Your game files' text has been changed");
        snprintf(what, sizeof what, "The game's text for this language comes from another language (a translation "
                 "patch), and the game stopped at a question it can't show that way. Set up unmodified game files on "
                 "the start screen (Game Files). To play in another language, pick it in Settings (Language).");
        break;
    case CRASH_BUILT_FOR_OTHER:
        snprintf(head, sizeof head, "The game code was built for other game files or another version of SkywardRecomp");
        snprintf(what, sizeof what, "Start SkywardRecomp again: the start screen rebuilds the game code for these game "
                 "files by itself.");
        break;
    case CRASH_WRONG_VERSION:
        snprintf(head, sizeof head, "Wrong version of the game");
        snprintf(what, sizeof what, "SkywardRecomp needs version 1.0.0 of the game, or 1.0.1 with its update. Set up those game "
                 "files on the start screen (Game Files).");
        break;
    case CRASH_NO_FONT:
        snprintf(head, sizeof head, "No font for the game's text");
        snprintf(what, sizeof what, "Import the Switch fonts in Settings (Game font), or reinstall SkywardRecomp - it "
                 "comes with a font of its own.");
        break;
    case CRASH_ROMFS_DAMAGED:
        snprintf(head, sizeof head, "Your game files are damaged or changed");
        snprintf(what, sizeof what, "All of the game's files are there, but some don't match the game, and the game "
                 "stopped when it needed one of them. Copy your game files again, then set them up again on the start "
                 "screen (Game Files).");
        break;
    case CRASH_GAME_EXCEPTION:
        snprintf(head, sizeof head, "The game ran into an error it couldn't recover from");
        snprintf(what, sizeof what, "This is a bug in SkywardRecomp, not a problem with your game files or PC. %s", report);
        break;
    case CRASH_GPU_DRIVER:
        snprintf(head, sizeof head, "Your graphics driver crashed");
        snprintf(what, sizeof what, "Update your graphics driver (NVIDIA, AMD or Intel) and try again. If it keeps "
                 "happening, please report it with the log file below.");
        break;
    case CRASH_VULKAN:
        snprintf(head, sizeof head, "Graphics driver error");
        snprintf(what, sizeof what, "SkywardRecomp needs a graphics driver with Vulkan 1.3: install the latest driver for "
                 "your GPU (NVIDIA, AMD or Intel). If it keeps happening, please report it with the log file below.");
        break;
    case CRASH_OUT_OF_MEMORY:
        snprintf(head, sizeof head, "Out of memory");
        snprintf(what, sizeof what, "Close other programs and try again.");
        break;
    case CRASH_CHEAT_CORRUPTED:
        snprintf(head, sizeof head, "A cheat corrupted the game's memory");
        snprintf(what, sizeof what, "A RAM cheat wrote over a pointer in the game's memory, and the game stopped when it "
                 "used it. Turn off the RAM cheats (Cheats page: infinite hearts, rupees, stamina, Loftwing charges, "
                 "Charged Skyward Strike, Moonjump), start the game again and load your last save. If it still happens "
                 "with cheats off, please report it as a GitHub issue and attach the log file below.");
        break;
    case CRASH_GAME:
        snprintf(head, sizeof head, "The game crashed");
        if (ram_cheats_on())
            snprintf(what, sizeof what, "This is a bug in SkywardRecomp, not a problem with your game files or PC. RAM "
                     "cheats were on: some can corrupt the game's memory, so turn them off and load your last save if it "
                     "happens again. %s", report);
        else
            snprintf(what, sizeof what, "This is a bug in SkywardRecomp, not a problem with your game files or PC. %s", report);
        break;
    default:
        snprintf(head, sizeof head, "SkywardRecomp stopped because of an error");
        snprintf(what, sizeof what, "%s", report);
        break;
    }
    fprintf(stderr, "[crash] %s\n", head);
    if (log_path && *log_path) snprintf(out, n, "%s\n\n%s\n\nLog file:\n%s", head, what, log_path);
    else snprintf(out, n, "%s\n\n%s", head, what);
}
