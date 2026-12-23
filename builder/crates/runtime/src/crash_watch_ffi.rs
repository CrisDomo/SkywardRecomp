//! The C ABI of runtime/crash_watch.h over [`crate::crash_watch`], and the helper process.

use core::ffi::{c_char, CStr};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use crate::crash_watch::{
    collect, exit_line, failed_starts, forget, message, note_ok, open, parse, read_journal, seen_before, Journal,
};

/// `CrashWatch` (crash_watch.h).
#[repr(C)]
pub struct CrashWatch {
    pub journal: isize,
    pub helper: isize,
    pub failed_starts: i32,
}

/// Set for the helper: its process does nothing else of the app's startup (main.c).
const HELPER_ENV: &str = "LARECOMP_CRASH_HELPER_PROCESS";

/// This run's journal, and what an ordinary exit writes down: the data folder and the version.
static JOURNAL: Mutex<Option<(Journal, PathBuf, String)>> = Mutex::new(None);

/// # Safety
/// `s` is null or NUL-terminated.
unsafe fn text(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: as this function requires.
    unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
}

/// # Safety
/// `out` is null or writable for `n` bytes.
unsafe fn put(out: *mut c_char, n: usize, s: &str) {
    if out.is_null() || n == 0 {
        return;
    }
    let mut k = s.len().min(n - 1);
    while !s.is_char_boundary(k) {
        k -= 1;
    }
    // SAFETY: k < n bytes are written, then the NUL; `s` is a distinct Rust string.
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr().cast::<c_char>(), out, k);
        *out.add(k) = 0;
    }
}

#[cfg(unix)]
fn raw(f: impl std::os::fd::IntoRawFd) -> isize {
    f.into_raw_fd() as isize
}
#[cfg(windows)]
fn raw(f: impl std::os::windows::io::IntoRawHandle) -> isize {
    f.into_raw_handle() as isize
}

/// The helper reads its stdin: nothing comes until this process ends, and the system closes the pipe then.
fn start_helper(journal: &Path) -> io::Result<isize> {
    let mut c = Command::new(std::env::current_exe()?);
    c.arg("--crash-helper").arg(journal).arg(std::process::id().to_string());
    c.env(HELPER_ENV, "1").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        c.process_group(0); // (Ctrl+C in a terminal ends the app, not the one that reports on it)
    }
    let mut child = c.spawn()?;
    child.stdin.take().map(raw).ok_or_else(|| io::ErrorKind::BrokenPipe.into())
}

/// # Safety
/// The strings are null or NUL-terminated, `out` is valid for a write, `previous` null or writable for `n` bytes.
#[no_mangle]
pub unsafe extern "C" fn crash_watch_begin(
    data_root: *const c_char,
    version: *const c_char,
    log_path: *const c_char,
    helper: bool,
    out: *mut CrashWatch,
    previous: *mut c_char,
    n: usize,
) {
    // SAFETY: as this function requires.
    let (data, version, log) = unsafe { (PathBuf::from(text(data_root)), text(version), text(log_path)) };
    let last = collect(&data).map(|r| r.line()).unwrap_or_default();
    let mut w = CrashWatch { journal: -1, helper: -1, failed_starts: 0 };
    w.failed_starts = i32::try_from(failed_starts(&data, &version)).unwrap_or(i32::MAX);
    if let Ok(j) = open(&data, std::process::id(), &version, &log) {
        w.journal = j.file.try_clone().map_or(-1, raw);
        if helper {
            w.helper = start_helper(&j.path).unwrap_or(-1);
        }
        if let Ok(mut slot) = JOURNAL.lock() {
            *slot = Some((j, data, version));
        }
    }
    // SAFETY: as this function requires.
    unsafe {
        put(previous, n, &last);
        out.write(w);
    }
}

#[no_mangle]
pub extern "C" fn crash_watch_end() {
    // (try_lock: an exit in the middle of begin must not hang)
    if let Ok(mut slot) = JOURNAL.try_lock() {
        if let Some((j, data, version)) = slot.take() {
            note_ok(&data, &version);
            let path = j.path.clone();
            drop(j); // (Windows: an open file can't be removed... by everyone)
            forget(&path);
        }
    }
}

#[cfg(windows)]
mod process {
    use core::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    /// A process that can still be asked how it ended once it has.
    pub struct Process(*mut c_void);
    impl Process {
        pub fn open(pid: u32) -> Self {
            // SAFETY: plain values; null when refused. SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION.
            Process(unsafe { OpenProcess(0x0010_0000 | 0x1000, 0, pid) })
        }
        pub fn exit_code(&self) -> Option<u32> {
            let mut code = 0;
            // SAFETY: the handle is ours and open; `code` is valid for the write.
            let ended = !self.0.is_null()
                && unsafe { WaitForSingleObject(self.0, 10_000) == 0 && GetExitCodeProcess(self.0, &mut code) != 0 };
            ended.then_some(code)
        }
    }
    impl Drop for Process {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle is ours, closed once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }
}
#[cfg(not(windows))]
mod process {
    /// (only a parent is told how a process ended; the journal has the crash)
    pub struct Process;
    impl Process {
        pub fn open(_pid: u32) -> Self {
            Process
        }
        pub fn exit_code(&self) -> Option<u32> {
            None
        }
    }
}

/// # Safety
/// `journal` is null or NUL-terminated, `out` null or writable for `n` bytes, `before` null or valid for a write.
#[no_mangle]
pub unsafe extern "C" fn crash_helper_wait(
    journal: *const c_char,
    pid: u32,
    out: *mut c_char,
    n: usize,
    before: *mut i32,
) -> bool {
    // SAFETY: as this function requires.
    let path = PathBuf::from(unsafe { text(journal) });
    let app = process::Process::open(pid);
    let mut b = [0u8; 1];
    // a byte: the app crashed and has written everything. The end: it is gone, one way or the other.
    let woken = matches!(io::stdin().read(&mut b), Ok(1));
    let Ok(t) = read_journal(&path) else { return false }; // (an ordinary exit removed it)
    let exit = if woken { None } else { app.exit_code() };
    let run = parse(&t);
    let data = path.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    let times = match exit_line(&run, exit) {
        // (for the next start; this message has better words for the code)
        Some(line) => {
            let _ = std::fs::OpenOptions::new().append(true).open(&path).and_then(|mut f| f.write_all(line.as_bytes()));
            seen_before(data, &parse(&(t + "\n" + &line)))
        }
        None => seen_before(data, &run),
    };
    if !before.is_null() {
        // SAFETY: as this function requires.
        unsafe { *before = i32::try_from(times).unwrap_or(i32::MAX) };
    }
    match message(&run, exit, times) {
        Some(m) => {
            // SAFETY: as this function requires.
            unsafe { put(out, n, &m) };
            true
        }
        None => false,
    }
}

#[no_mangle]
pub extern "C" fn crash_helper_restart(safe: bool) -> bool {
    // the crashed app may still be ending (a core dump, the driver): not two of them on one GPU and one save
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::stdin().read_to_end(&mut Vec::new());
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_secs(20));
    // (an AppImage's own file: the program inside it is on a mount that goes away)
    let Some(exe) = std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok()) else {
        return false;
    };
    let mut c = Command::new(exe);
    c.env_remove(HELPER_ENV).stdin(Stdio::null());
    if safe {
        c.env("LARECOMP_SAFE_START", "1");
    }
    c.spawn().is_ok()
}
