//! The crash classifier (runtime/crash_class.c): what a fatal error is, from the fatal line, where it happened, the
//! game files and the cheats. Ported with rust-anything from runtime/crash_class.c (313 recorded cases, gate passed).
const CRASH_ROMFS_INCOMPLETE: std::ffi::c_int = 0;
const CRASH_TEXT_CHANGED: std::ffi::c_int = 1;
const CRASH_BUILT_FOR_OTHER: std::ffi::c_int = 2;
const CRASH_WRONG_VERSION: std::ffi::c_int = 3;
const CRASH_NO_FONT: std::ffi::c_int = 4;
const CRASH_ROMFS_DAMAGED: std::ffi::c_int = 5;
const CRASH_GAME_EXCEPTION: std::ffi::c_int = 6;
const CRASH_GPU_DRIVER: std::ffi::c_int = 7;
const CRASH_VULKAN: std::ffi::c_int = 8;
const CRASH_OUT_OF_MEMORY: std::ffi::c_int = 9;
const CRASH_CHEAT_CORRUPTED: std::ffi::c_int = 10;
const CRASH_GAME: std::ffi::c_int = 11;
const CRASH_UNKNOWN: std::ffi::c_int = 12;

fn has(s: Option<&[u8]>, sub: &[u8]) -> bool {
    let Some(s) = s else { return false };
    if sub.is_empty() {
        return true;
    }
    s.windows(sub.len()).any(|w| w == sub)
}

#[allow(clippy::too_many_arguments)]
pub fn crash_classify(
    line: Option<&[u8]>,
    pc_in_game: std::ffi::c_int,
    pc_in_driver: std::ffi::c_int,
    romfs_files: std::ffi::c_int,
    romfs_want: std::ffi::c_int,
    romfs_missing: std::ffi::c_int,
    romfs_bytes: std::ffi::c_ulonglong,
    romfs_want_bytes: std::ffi::c_ulonglong,
    cheats_on: std::ffi::c_int,
    suspicious_ptr: std::ffi::c_int,
) -> std::ffi::c_int {
    if romfs_want != 0 && romfs_files >= 0 && romfs_files < romfs_want {
        return CRASH_ROMFS_INCOMPLETE;
    }
    if has(line, b"doesn't fit its language") {
        return CRASH_TEXT_CHANGED;
    }
    if has(line, b"built for another version") {
        return CRASH_BUILT_FOR_OTHER;
    }
    if has(line, b"unsupported version of the game") {
        return CRASH_WRONG_VERSION;
    }
    if has(line, b"no font for the game's text") {
        return CRASH_NO_FONT;
    }
    if romfs_want != 0
        && romfs_files >= romfs_want
        && (romfs_missing > 0 || (romfs_want_bytes != 0 && romfs_bytes != romfs_want_bytes))
    {
        return CRASH_ROMFS_DAMAGED;
    }
    if has(line, b"get_terminate") || has(line, b"uncaught C++ exception") {
        return CRASH_GAME_EXCEPTION;
    }
    if pc_in_driver != 0 {
        return CRASH_GPU_DRIVER;
    }
    if has(line, b"VK_") || has(line, b"Vulkan") {
        return CRASH_VULKAN;
    }
    if has(line, b"out of memory") || has(line, b"cannot allocate") || has(line, b"alloc failed") {
        return CRASH_OUT_OF_MEMORY;
    }
    if pc_in_game != 0 && cheats_on != 0 && suspicious_ptr != 0 {
        return CRASH_CHEAT_CORRUPTED;
    }
    if pc_in_game != 0 {
        return CRASH_GAME;
    }
    CRASH_UNKNOWN
}
