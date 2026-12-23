//! The C ABI of runtime/mods/mods_http.h over [`crate::http`]: `mods_http_defaults`, `mods_http_get`,
//! `mods_http_download`, `mods_http_forget`, with the header's `ModsHttpOpts` layout.

use core::ffi::{c_char, c_void, CStr};
use core::ptr;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use crate::http::{self, Error, Opts};

type Sink = Option<unsafe extern "C" fn(*const c_void, usize, u64, *mut c_void) -> bool>;
type Progress = Option<unsafe extern "C" fn(u64, u64, *mut c_void) -> bool>;

/// `ModsHttpOpts` (mods_http.h).
#[repr(C)]
pub struct ModsHttpOpts {
    pub max_bytes: u64,
    pub timeout_ms: u32,
    pub progress: Progress,
    pub user: *mut c_void,
    pub expect_size: u64,
    pub md5: *const c_char,
    pub keep_partial: bool,
}

const DEFAULTS: ModsHttpOpts = ModsHttpOpts {
    max_bytes: 64 << 20,
    timeout_ms: 30000,
    progress: None,
    user: ptr::null_mut(),
    expect_size: 0,
    md5: ptr::null(),
    keep_partial: false,
};

/// # Safety
/// `s` is null or a NUL-terminated string.
unsafe fn text(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: the caller passes a NUL-terminated string.
    unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
}

/// # Safety
/// `s` is null or a NUL-terminated string.
unsafe fn file_path(s: *const c_char) -> PathBuf {
    // (data folders hold any byte on Linux and macOS; on Windows the app's paths are UTF-8)
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        if s.is_null() {
            return PathBuf::new();
        }
        // SAFETY: the caller passes a NUL-terminated string.
        PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(s) }.to_bytes()))
    }
    #[cfg(not(unix))]
    // SAFETY: as for this function.
    PathBuf::from(unsafe { text(s) })
}

/// # Safety
/// `opts` is null or points to a `ModsHttpOpts` whose `md5` is null or NUL-terminated.
unsafe fn read_opts(opts: *const ModsHttpOpts) -> (Opts, Progress, *mut c_void) {
    // SAFETY: null or valid, as this function requires.
    let o = unsafe { opts.as_ref() }.unwrap_or(&DEFAULTS);
    let out = Opts {
        max_bytes: o.max_bytes,
        expect_size: o.expect_size,
        // SAFETY: as above.
        md5: unsafe { text(o.md5) },
        keep_partial: o.keep_partial,
        ..Opts::default()
    };
    (out, o.progress, o.user)
}

/// Runs `f`, and writes why it failed into the caller's buffer. A panic is a failed download, never an unwind into C.
///
/// # Safety
/// `err` is null or writable for `err_size` bytes.
unsafe fn finish(err: *mut c_char, err_size: usize, f: impl FnOnce() -> Result<(), Error>) -> bool {
    let result =
        catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(Error::Fatal("the download couldn't start".into())));
    let why = result.as_ref().err().map(ToString::to_string).unwrap_or_default();
    if !err.is_null() && err_size > 0 {
        let mut n = why.len().min(err_size - 1);
        while !why.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: the buffer holds err_size >= n + 1 bytes; `why` is a distinct Rust string.
        unsafe {
            ptr::copy_nonoverlapping(why.as_ptr().cast::<c_char>(), err, n);
            *err.add(n) = 0;
        }
    }
    result.is_ok()
}

/// `void mods_http_defaults(ModsHttpOpts *opts)`.
///
/// # Safety
/// `opts` is null or writable.
#[no_mangle]
pub unsafe extern "C" fn mods_http_defaults(opts: *mut ModsHttpOpts) {
    if !opts.is_null() {
        // SAFETY: writable, as this function requires.
        unsafe { opts.write(DEFAULTS) };
    }
}

/// `bool mods_http_get(const char *url, const ModsHttpOpts *opts, ModsHttpSink sink, void *user, char *err, size_t)`.
///
/// # Safety
/// The pointers are as mods_http.h describes them; the callbacks do not unwind.
#[no_mangle]
pub unsafe extern "C" fn mods_http_get(
    url: *const c_char,
    opts: *const ModsHttpOpts,
    sink: Sink,
    user: *mut c_void,
    err: *mut c_char,
    err_size: usize,
) -> bool {
    // SAFETY: the C caller's pointers, valid for this call.
    unsafe {
        let (o, progress, progress_user) = read_opts(opts);
        let url = text(url);
        finish(err, err_size, || {
            let sink = sink.ok_or_else(|| Error::Fatal("the download couldn't be saved".into()))?;
            let body = http::get(&url, &o, &mut |done, total| progress.is_none_or(|p| p(done, total, progress_user)))?;
            if !body.is_empty() && !sink(body.as_ptr().cast(), body.len(), body.len() as u64, user) {
                return Err(Error::Fatal("the download couldn't be saved".into()));
            }
            Ok(())
        })
    }
}

/// `bool mods_http_download(const char *url, const char *path, const ModsHttpOpts *opts, char *err, size_t)`.
///
/// # Safety
/// The pointers are as mods_http.h describes them; the callback does not unwind.
#[no_mangle]
pub unsafe extern "C" fn mods_http_download(
    url: *const c_char,
    path: *const c_char,
    opts: *const ModsHttpOpts,
    err: *mut c_char,
    err_size: usize,
) -> bool {
    // SAFETY: the C caller's pointers, valid for this call.
    unsafe {
        let (o, progress, user) = read_opts(opts);
        let (url, path) = (text(url), file_path(path));
        finish(err, err_size, || {
            if path.as_os_str().is_empty() {
                return Err(Error::Fatal("the download couldn't be saved".into()));
            }
            http::download(&url, &path, &o, &mut |done, total| progress.is_none_or(|p| p(done, total, user)))
        })
    }
}

/// `void mods_http_forget(const char *path)`.
///
/// # Safety
/// `path` is null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn mods_http_forget(path: *const c_char) {
    // SAFETY: as this function requires.
    let path = unsafe { file_path(path) };
    if !path.as_os_str().is_empty() {
        http::forget(&path);
    }
}
