//! The C ABI of runtime/crash_class.h over [`crate::crash_class`].

use core::ffi::{c_char, c_int, c_ulonglong, CStr};

use crate::crash_class::crash_classify as port;

/// The crash classifier (runtime/crash_class.h): the same checks as runtime/crash_class.c.
///
/// # Safety
/// `line` is a NUL-terminated string that stays valid for the call, or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crash_classify(
    line: *const c_char,
    pc_in_game: c_int,
    pc_in_driver: c_int,
    romfs_files: c_int,
    romfs_want: c_int,
    romfs_missing: c_int,
    romfs_bytes: c_ulonglong,
    romfs_want_bytes: c_ulonglong,
    cheats_on: c_int,
    suspicious_ptr: c_int,
) -> c_int {
    // SAFETY: the C header's `const char *line` is a NUL-terminated string for the call, or NULL.
    let line = if line.is_null() { None } else { Some(unsafe { CStr::from_ptr(line) }.to_bytes()) };
    port(
        line,
        pc_in_game,
        pc_in_driver,
        romfs_files,
        romfs_want,
        romfs_missing,
        romfs_bytes,
        romfs_want_bytes,
        cheats_on,
        suspicious_ptr,
    )
}
