#include "crash_class.h"

#include <stddef.h>

static int has(const char *s, const char *sub) {
    if (!s || !sub) return 0;
    for (; *s; s++) {
        const char *a = s, *b = sub;
        while (*a && *b && *a == *b) a++, b++;
        if (!*b) return 1;
    }
    return 0;
}

int crash_classify(const char *line, int pc_in_game, int pc_in_driver, int romfs_files, int romfs_want,
                   int romfs_missing, unsigned long long romfs_bytes, unsigned long long romfs_want_bytes,
                   int cheats_on, int suspicious_ptr) {
    if (romfs_want && romfs_files >= 0 && romfs_files < romfs_want) return CRASH_ROMFS_INCOMPLETE;
    if (has(line, "doesn't fit its language")) return CRASH_TEXT_CHANGED;
    if (has(line, "built for another version")) return CRASH_BUILT_FOR_OTHER;
    if (has(line, "unsupported version of the game")) return CRASH_WRONG_VERSION;
    if (has(line, "no font for the game's text")) return CRASH_NO_FONT;
    if (romfs_want && romfs_files >= romfs_want &&
        (romfs_missing > 0 || (romfs_want_bytes && romfs_bytes != romfs_want_bytes))) return CRASH_ROMFS_DAMAGED;
    if (has(line, "get_terminate") || has(line, "uncaught C++ exception")) return CRASH_GAME_EXCEPTION;
    if (pc_in_driver) return CRASH_GPU_DRIVER;
    if (has(line, "VK_") || has(line, "Vulkan")) return CRASH_VULKAN;
    if (has(line, "out of memory") || has(line, "cannot allocate") || has(line, "alloc failed")) return CRASH_OUT_OF_MEMORY;
    if (pc_in_game && cheats_on && suspicious_ptr) return CRASH_CHEAT_CORRUPTED;
    if (pc_in_game) return CRASH_GAME;
    return CRASH_UNKNOWN;
}
