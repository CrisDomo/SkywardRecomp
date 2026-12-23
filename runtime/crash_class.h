// What a fatal error is, from what the runtime knows when it stops: the fatal line, where it happened (game code,
// SkywardRecomp, the graphics driver), the game files and the cheats. Pure string and number logic (no OS calls):
// crash_explain.c turns the class into the player's words; the same function is the Rust runtime's (Makefile RUST_RT).
#pragma once
#ifdef __cplusplus
extern "C" {
#endif
enum {
    CRASH_ROMFS_INCOMPLETE = 0,  // fewer game files than the game has
    CRASH_TEXT_CHANGED,          // a translation patch's text the game can't show
    CRASH_BUILT_FOR_OTHER,       // the game code was built for other game files / app version
    CRASH_WRONG_VERSION,         // not the supported game version
    CRASH_NO_FONT,               // no font for the game's text
    CRASH_ROMFS_DAMAGED,         // all files there, some not the game's
    CRASH_GAME_EXCEPTION,        // a C++ exception the game threw (get_terminate / uncaught)
    CRASH_GPU_DRIVER,            // the crash was inside the graphics driver's own code
    CRASH_VULKAN,                // a Vulkan / driver error
    CRASH_OUT_OF_MEMORY,         // out of memory / allocation failed
    CRASH_CHEAT_CORRUPTED,       // a RAM cheat wrote over a pointer in the game's memory
    CRASH_GAME,                  // the crash was in the game code
    CRASH_UNKNOWN                // anything else
};
// line: the fatal line ("signal 11 accessing 0x10", "exception c0000005 accessing 0x0", a FATAL message).
// pc_in_game: the crashing host pc is inside the recompiled game code; pc_in_driver: inside the graphics driver's module.
// romfs_want: how many files the game's RomFS has for this version (0: unknown); romfs_files: how many were found
// (-1: not checked); romfs_missing: files not found by name and size; romfs_bytes / romfs_want_bytes: their sizes.
int crash_classify(const char *line, int pc_in_game, int pc_in_driver, int romfs_files, int romfs_want,
                   int romfs_missing, unsigned long long romfs_bytes, unsigned long long romfs_want_bytes,
                   int cheats_on, int suspicious_ptr);
#ifdef __cplusplus
}
#endif
