//! Runtime pieces of the app in Rust, linked into the executable as `libskyward_runtime.a` in place of the C files
//! they replace (Makefile `RUST_RT`). Each module keeps the C header's functions, names and struct layouts, so the
//! C callers do not change.
//!
//! - [`mods_json`]: runtime/mods/mods_json.c (GameBanana's JSON responses: untrusted input), ported with
//!   rust-anything: 402/402 recorded cases and ~87k fuzzed ones byte-identical to the C reader.
//! - [`crash_class`]: runtime/crash_class.c, what a fatal error is (the crash dialog's words).
//! - [`crash_watch`]: the app's journal and its crash helper process (written in Rust, no C original).
//! - [`crash_plan`]: what the crashes so far say about the next start: a crash that repeats, starts that keep failing.
//! - [`compile_pool`]: runtime/compile_pool.c, the scheduler of the game code build, with a thread per compiler.
//! - [`http`]: runtime/mods/mods_http.c (every download the app makes): resumable, retried slice by slice, checked.
//!   Not on Android, whose build has no online downloads.

#![deny(unsafe_code)]

pub mod compile_pool;
#[expect(unsafe_code, reason = "the C ABI of runtime/compile_pool.h: raw pointers from C callers")]
pub mod compile_pool_ffi;
pub mod crash_class;
#[expect(unsafe_code, reason = "the C ABI of runtime/crash_class.h: a NUL-terminated string from C callers")]
pub mod crash_class_ffi;
pub mod crash_plan;
pub mod crash_watch;
#[expect(unsafe_code, reason = "the C ABI of runtime/crash_watch.h, and Windows' exit codes")]
pub mod crash_watch_ffi;
#[cfg(not(target_os = "android"))]
pub mod http;
#[cfg(not(target_os = "android"))]
#[expect(unsafe_code, reason = "the C ABI of runtime/mods/mods_http.h: raw pointers and callbacks from C callers")]
pub mod http_ffi;
pub mod mods_json;
#[expect(unsafe_code, reason = "the C ABI of runtime/mods/mods_json.h: raw pointers from C callers")]
pub mod mods_json_ffi;
