//! Windows-only regressions of runtime/platform/windows.c, run on the production source text with a small harness:
//! the process helpers (argument quoting, child processes) and the session logs (independent writers, the latest-run alias,
//! bounded backups, inherited relaunches). On other platforms these tests compile to nothing.
//!
//! NOTE: written from the former Python tests and not run on the machine that made the port (it has no Windows); the first
//! Windows CI run is their first real run.
#![cfg(windows)]

use skyward_repotests::*;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

macro_rules! h {
    ($f:literal) => {
        include_str!(concat!("../harness/", $f))
    };
}

/// The actual Windows process implementation without the renderer/guest runtime.
#[test]
fn windows_processes() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/platform/windows.c");
    let quote = between(&source, "static void append_arg(", "// No exec() on Windows:");
    let process = between(&source, "// ---- child processes", "bool plat_remove_tree(");
    let dir = Scratch::new("las process test ");
    let exe = compile_text(
        &dir,
        "test.c",
        &format!("{}{}{}{}", h!("winproc_pre.c"), quote, process, h!("winproc_post.c")),
        &["-std=gnu11", "-Iruntime"],
        &[],
    );
    let r = run_env(&exe, &[&dir.0.to_string_lossy()], &[], &[], 20);
    assert!(r.ok(), "{:?} {}", r.code, r.both());
}

// ---- the logs test

extern "system" {
    fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        pa: *const u8,
        ta: *const u8,
        inherit: i32,
        flags: u32,
        env: *const u8,
        cwd: *const u16,
        si: *const StartupInfoW,
        pi: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn GetExitCodeProcess(h: isize, code: *mut u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
}
#[repr(C)]
struct StartupInfoW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    xs: u32,
    ys: u32,
    xc: u32,
    yc: u32,
    fill: u32,
    flags: u32,
    show: u16,
    res2: u16,
    res3: *mut u8,
    stdin: isize,
    stdout: isize,
    stderr: isize,
}
#[repr(C)]
struct ProcessInformation {
    process: isize,
    thread: isize,
    pid: u32,
    tid: u32,
}

/// A real GUI launch has invalid CRT descriptors as well as no Win32 standard handles: STARTF_USESTDHANDLES with all three
/// handles NULL, no console, hidden window. Returns (exit code, pid).
fn launch_bare(exe: &Path, label: &str, env: &[(String, String)]) -> (u32, u32) {
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let mut cmd = wide(&format!("\"{}\" {label}", exe.display()));
    let si = StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        reserved: std::ptr::null_mut(),
        desktop: std::ptr::null_mut(),
        title: std::ptr::null_mut(),
        x: 0,
        y: 0,
        xs: 0,
        ys: 0,
        xc: 0,
        yc: 0,
        fill: 0,
        flags: 0x100 | 0x1,
        show: 0,
        res2: 0,
        res3: std::ptr::null_mut(),
        stdin: 0,
        stdout: 0,
        stderr: 0,
    }; // STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW, SW_HIDE
    let mut pi = ProcessInformation { process: 0, thread: 0, pid: 0, tid: 0 };
    // an environment block: the test's own variables with the log variables removed
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in std::env::vars()
        .filter(|(k, _)| !["LASRECOMP_LOG_FILE", "LASRECOMP_LOG_APPEND"].contains(&k.to_uppercase().as_str()))
        .chain(env.iter().cloned())
    {
        block.extend(format!("{k}={v}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW | 0x400,
            block.as_ptr() as *const u8,
            std::ptr::null(),
            &si,
            &mut pi,
        )
    }; // 0x400: CREATE_UNICODE_ENVIRONMENT
    assert!(ok != 0, "CreateProcessW failed");
    unsafe { WaitForSingleObject(pi.process, 15_000) };
    let mut code = 0u32;
    unsafe {
        GetExitCodeProcess(pi.process, &mut code);
        CloseHandle(pi.process);
        CloseHandle(pi.thread);
    }
    (code, pi.pid)
}

struct Runner {
    exe: PathBuf,
    base_env: Vec<(String, String)>,
}
impl Runner {
    fn start(&self, label: &str, extra: &[(&str, &str)]) -> Child {
        let mut cmd = Command::new(&self.exe);
        cmd.arg(label).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
        cmd.env_remove("LASRECOMP_LOG_FILE").env_remove("LASRECOMP_LOG_APPEND");
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.spawn().unwrap()
    }
    fn finish(&self, child: Child) -> (u32, Vec<u8>, Vec<u8>) {
        let pid = child.id();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{:?} {:?} {:?}", out.status, out.stdout, out.stderr);
        (pid, out.stdout, out.stderr)
    }
}
fn session_lines(log: &Path) -> Vec<String> {
    let text = fs::read_to_string(log).unwrap();
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    assert!(
        !lines.is_empty() && lines[0] == format!("[session] {}", log.file_name().unwrap().to_string_lossy()),
        "{log:?}: {lines:?}"
    );
    lines[1..].to_vec()
}
fn globn(dir: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            n.starts_with(prefix) && n.ends_with(suffix)
        })
        .collect();
    v.sort();
    v
}
fn one(dir: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let v = globn(dir, prefix, suffix);
    assert_eq!(v.len(), 1, "{prefix}*{suffix}: {v:?}");
    v[0].clone()
}

/// Independent Windows logs, latest-run alias, bounded backups and inherited relaunches.
#[test]
fn windows_logs() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/platform/windows.c");
    let logging = between(&source, "static char g_log_path[MAX_PATH]", "// The app itself is built for generic x86-64");
    let dir = Scratch::new("windows-logs");
    let temporary = real(&dir.0).unwrap();
    let exe = compile_text(
        &dir,
        "logs.c",
        &format!("{}{}{}", h!("winlogs_pre.c"), logging, h!("winlogs_post.c")),
        &["-std=gnu11", "-O1"],
        &["-Wl,--subsystem,windows"],
    );
    let r = Runner { exe: exe.clone(), base_env: vec![] };
    let _ = &r.base_env;
    let s = |p: &Path| p.to_string_lossy().into_owned();
    // Filesystems and Windows timer resolutions can give simultaneous runs the same creation time. Neither run may
    // publish over the other one's log.
    let procs: Vec<Child> =
        (0..2).map(|i| r.start(&format!("independent-{i}"), &[("TEST_LOG_TIME_COLLISION", "1")])).collect();
    let pids: Vec<u32> = procs.iter().map(|c| c.id()).collect();
    for p in procs {
        r.finish(p);
    }
    for (i, pid) in pids.iter().enumerate() {
        let log = one(&temporary, "skywardrecomp-backup-", &format!("-{pid}.log"));
        assert_eq!(
            session_lines(&log),
            [format!("stdout:independent-{i}"), format!("stderr:independent-{i}")],
            "Independent GUI launches did not get separate logs"
        );
    }
    let (ppid, ..) = r.finish(r.start("parent", &[]));
    let parent_log = one(&temporary, "skywardrecomp-backup-", &format!("-{ppid}.log"));
    assert_eq!(
        session_lines(&parent_log),
        ["stdout:parent", "stderr:parent", "stdout:child", "stderr:child", "parent-after-child"]
    );
    assert_eq!(globn(&temporary, "skywardrecomp-", ".log").len(), 3, "Relaunch created another log");
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), fs::read(&parent_log).unwrap());
    let (_, out, err) = r.finish(r.start("console", &[]));
    assert_eq!((out, err), (b"stdout:console\r\n".to_vec(), b"stderr:console\r\n".to_vec()));
    r.finish(r.start("reject", &[("LASRECOMP_LOG_FILE", &"x".repeat(300))]));
    r.finish(r.start("reject", &[("LASRECOMP_LOG_FILE", &s(&temporary.join("missing/log.txt")))]));
    assert_eq!(globn(&temporary, "", ".log").len(), 4);
    // A real GUI launch has invalid CRT descriptors as well as no Win32 standard handles.
    let (code, bare_pid) = launch_bare(&exe, "bare-gui", &[]);
    assert_eq!(code, 0);
    let bare_log = one(&temporary, "skywardrecomp-backup-", &format!("-{bare_pid}.log"));
    assert_eq!(session_lines(&bare_log), ["stdout:bare-gui", "stderr:bare-gui"]);
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), fs::read(&bare_log).unwrap());
    // The alias is live while the newest session runs; pruning leaves older active sessions alone, and an older exit must
    // never replace the newest report.
    let held = |extra: &[(&str, &str)]| -> (Child, PathBuf) {
        let mut child = r.start("hold", extra);
        for _ in 0..250 {
            if let Some(ready) =
                globn(&temporary, "skywardrecomp-backup-", &format!("-{}.log.ready", child.id())).first()
            {
                let name = s(ready);
                return (child, PathBuf::from(&name[..name.len() - 6]));
            }
            assert!(child.try_wait().unwrap().is_none());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("Held process did not become ready");
    };
    let release = |child: Child, path: &Path| {
        fs::write(format!("{}.done", path.display()), b"").unwrap();
        r.finish(child);
    };
    let (live, live_log) = held(&[]);
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), fs::read(&live_log).unwrap());
    for i in 0..8 {
        r.finish(r.start(&format!("rotation-{i}"), &[]));
    }
    assert!(live_log.exists(), "Pruning removed a running session");
    let latest = fs::read(temporary.join("skywardrecomp.log")).unwrap();
    assert!(latest.windows(10).any(|w| w == b"rotation-7"));
    release(live, &live_log);
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), latest, "Older exit replaced the latest run");
    r.finish(r.start("prune-completed", &[]));
    assert_eq!(globn(&temporary, "skywardrecomp-backup-", ".log").len(), 5);
    assert!(!live_log.exists());
    // FAT/exFAT fallback copies on exit and still chooses by launch order.
    let fallback = [("TEST_NO_HARDLINK", "1"), ("TEST_LOG_TIME_COLLISION", "1")];
    let (old, old_log) = held(&fallback);
    r.finish(r.start("fallback-newest", &fallback));
    let latest = fs::read(temporary.join("skywardrecomp.log")).unwrap();
    assert!(latest.windows(15).any(|w| w == b"fallback-newest"));
    release(old, &old_log);
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), latest);
    // The relaunched game inherits valid handles and must publish on its own; the launcher exits through ExitProcess,
    // without invoking atexit.
    let (hpid, ..) = r.finish(r.start("handoff", &fallback));
    let handoff_log = one(&temporary, "skywardrecomp-backup-", &format!("-{hpid}.log"));
    assert_eq!(
        session_lines(&handoff_log),
        ["stdout:handoff", "stderr:handoff", "stdout:child-inherited", "stderr:child-inherited"]
    );
    assert_eq!(fs::read(temporary.join("skywardrecomp.log")).unwrap(), fs::read(&handoff_log).unwrap());
    // Only skywardrecomp-backup-*.log files are pruned; other logs (another tool's, unrelated names) are left alone.
    let others: Vec<PathBuf> = (0..3)
        .map(|i| temporary.join(format!("skywardrecomp-{}.log", 100 + i)))
        .chain([temporary.join("skywardrecomp-custom.log")])
        .collect();
    for o in &others {
        fs::write(o, "keep me").unwrap();
    }
    r.finish(r.start("after-others", &[]));
    assert_eq!(globn(&temporary, "skywardrecomp-backup-", ".log").len(), 5);
    assert!(others.iter().all(|o| fs::read_to_string(o).unwrap() == "keep me"));
}
