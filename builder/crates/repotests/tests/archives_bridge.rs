//! Mod archive unpackers (zip, 7z/rar) and the guest-memory bridge on a real loopback socket. Game-free.

use skyward_repotests::*;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

fn probe(exe: &Path, args: &[String]) -> (Option<i32>, String) {
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = run_env(exe, &argv, &[], &[], 60);
    (r.code, r.stdout.trim().to_string())
}
fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

// ------------------------------------------------------------------------------------------------ zip

/// Safe zip extraction (runtime/zip_safe.h): refusals leave nothing behind; a normal archive extracts.
#[test]
fn zip_safe() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("zipsafe");
    let exe = compile(
        &dir,
        "test_zip_safe",
        &["-std=gnu11", "-O1", "-Iruntime", "tools/test_zip_safe.c", "runtime/zip_safe.c", "-lz"],
    );
    let zips = dir.path("zips");
    fs::create_dir_all(&zips).unwrap();
    let run_z = |zip: &Path, staging: &Path, max_bytes: u64, max_files: u64| {
        probe(&exe, &[s(zip), s(staging), max_bytes.to_string(), max_files.to_string()])
    };
    let refused = |zip: &Path, staging: &Path, reason_part: &str, max_bytes: u64, max_files: u64| {
        let (code, reason) = run_z(zip, staging, max_bytes, max_files);
        assert_eq!(code, Some(1), "expected a refusal, got: {reason:?}");
        assert!(reason.contains(reason_part), "reason {reason:?} should mention {reason_part:?}");
        assert!(!staging.exists(), "the staging folder must be gone after a refusal ({reason:?})");
    };
    let (big_b, big_f) = (1u64 << 40, 100000u64);
    let file_bin: Vec<u8> = (0..=255u8).cycle().take(1024).collect();
    let zeros_1m = vec![0u8; 1 << 20];
    let normal = || {
        zip_bytes(&[
            ZipEntry::stored("readme.txt", b"hello mod"),
            ZipEntry::stored("data/file.bin", &file_bin),
            ZipEntry::stored("stored.txt", b"stored payload"),
            // all its compressed bytes fit one read, its output many: the last read must not end the stream early
            ZipEntry::deflated("data/zeros.bin", &zeros_1m),
        ])
    };
    // A normal archive: both methods, nested folders, extracted and left in staging for the caller.
    let good = zips.join("good.zip");
    fs::write(&good, normal()).unwrap();
    let staging = dir.path("stage-good");
    assert_eq!(run_z(&good, &staging, big_b, big_f), (Some(0), "OK".to_string()));
    assert_eq!(fs::read_to_string(staging.join("readme.txt")).unwrap(), "hello mod");
    assert_eq!(fs::read(staging.join("data/file.bin")).unwrap(), file_bin);
    assert_eq!(fs::read(staging.join("stored.txt")).unwrap(), b"stored payload");
    assert_eq!(fs::read(staging.join("data/zeros.bin")).unwrap(), zeros_1m);
    // A deflate entry that expands far past the I/O chunk: zlib answers Z_BUF_ERROR when the output buffer fills
    // before the stream ends, which is not damage. Reported as 'damaged' on real 4K packs.
    let big = zips.join("big.zip");
    let five_m = vec![0u8; 5_000_000];
    fs::write(&big, zip_bytes(&[ZipEntry::deflated("flat.bin", &five_m)])).unwrap();
    let staging = dir.path("stage-big");
    assert_eq!(run_z(&big, &staging, big_b, big_f), (Some(0), "OK".to_string()));
    assert_eq!(fs::read(staging.join("flat.bin")).unwrap(), five_m);
    // Path traversal, absolute path and nested ".." never leave the staging folder.
    for (name, entry) in [
        ("traversal", "../evil.txt"),
        ("absolute", "/abs.txt"),
        ("nested-traversal", "mod/../../up.txt"),
        ("device", "sub/CON.txt"),
    ] {
        let bad = zips.join(format!("{name}.zip"));
        fs::write(&bad, zip_bytes(&[ZipEntry::stored(entry, b"nope")])).unwrap();
        let staging = dir.path(&format!("stage-{name}"));
        refused(
            &bad,
            &staging,
            if name != "device" { "escapes the staging folder" } else { "isn't allowed" },
            big_b,
            big_f,
        );
    }
    // A zip bomb (one entry expanding past the byte cap) and an entry whose central-directory size was patched down.
    let bomb = zips.join("bomb.zip");
    fs::write(&bomb, zip_bytes(&[ZipEntry::stored("big.bin", &zeros_1m)])).unwrap();
    refused(&bomb, &dir.path("stage-bomb"), "expands to more data than allowed", 1 << 16, big_f);
    let lying = zips.join("lying.zip");
    let mut data = normal();
    let central = data.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    le32(&mut data, central + 24, 0); // declares 0 bytes, stores more
    fs::write(&lying, &data).unwrap();
    refused(&lying, &dir.path("stage-lying"), "damaged", big_b, big_f);
    // More entries than the file-count cap.
    let many = zips.join("many.zip");
    fs::write(
        &many,
        zip_bytes(&[
            ZipEntry::stored("f0.txt", b"x"),
            ZipEntry::stored("f1.txt", b"x"),
            ZipEntry::stored("f2.txt", b"x"),
        ]),
    )
    .unwrap();
    refused(&many, &dir.path("stage-many"), "too many files", big_b, 2);
    // A symlink entry (Unix mode in the high half of the external attributes).
    let link = zips.join("link.zip");
    let mut e = ZipEntry::stored("link", b"../../etc/passwd");
    e.unix_mode = 0o120777;
    fs::write(&link, zip_bytes(&[e])).unwrap();
    refused(&link, &dir.path("stage-link"), "contains a link", big_b, big_f);
    // A compression method this launcher does not support (patched into the headers).
    let method = zips.join("method.zip");
    let mut data = normal();
    let local = data.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
    le16(&mut data, local + 8, 99);
    let central = data.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    le16(&mut data, central + 10, 99);
    fs::write(&method, &data).unwrap();
    refused(&method, &dir.path("stage-method"), "compression method", big_b, big_f);
    // Not a zip at all.
    let broken = zips.join("broken.bin");
    fs::write(&broken, b"this is not a zip archive").unwrap();
    refused(&broken, &dir.path("stage-broken"), "isn't a zip archive", big_b, big_f);
}

// ------------------------------------------------------------------------------------------------ 7z / rar

/// 7z/rar/zip unpacker (runtime/mods/arch_safe.c): sniffing, extraction, caps and staging cleanup on refusal.
/// Fixtures tools/fixtures/hello.{7z,rar} and multi.partN.rar are synthetic. Needs libarchive.
#[test]
fn arch_safe() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("archsafe");
    let exe = match compile_with(
        &cc(),
        &dir,
        "arch_probe",
        &[
            "-std=gnu11",
            "-O1",
            "-D_FILE_OFFSET_BITS=64",
            "-Iruntime",
            "tools/test_arch_safe.c",
            "runtime/mods/arch_safe.c",
            "runtime/zip_safe.c",
            "-larchive",
            "-lz",
        ],
    ) {
        Ok(e) => e,
        Err(msg) => panic!("{msg}"),
    };
    let fixtures = root().join("tools/fixtures");
    let run_a = |args: &[String]| probe(&exe, args);
    let caps =
        |a: &Path, st: &Path, bytes: u64, files: u64| run_a(&[s(a), s(st), bytes.to_string(), files.to_string()]);
    // Both formats are sniffed from the file's first bytes, not its extension.
    for ext in ["7z", "rar"] {
        let src = fixtures.join(format!("hello.{ext}"));
        assert!(src.exists(), "missing fixture {}", src.display());
        let staging = dir.path(&format!("out-{ext}"));
        let (code, out) = caps(&src, &staging, 1 << 20, 100);
        assert_eq!(code, Some(0), "{out}");
        assert_eq!(fs::read(staging.join("romfs/test.txt")).unwrap(), b"hello");
        assert_eq!(caps(&src, &staging, 1 << 20, 100).0, Some(0)); // staging may be re-created over an existing tree
    }
    // A size cap refuses the whole archive and leaves no staging folder behind.
    let staging = dir.path("over-cap");
    let (code, out) = caps(&fixtures.join("hello.7z"), &staging, 1, 100);
    assert!(code == Some(1) && out.contains("more data than allowed"), "{out}");
    assert!(!staging.exists(), "a refusal must remove the staging folder");
    // Too many entries is refused the same way.
    let staging = dir.path("too-many");
    let (code, out) = caps(&fixtures.join("hello.rar"), &staging, 1 << 20, 1);
    assert!(code == Some(1) && out.contains("too many files"), "{out}");
    assert!(!staging.exists());
    // A file that is not an archive at all fails cleanly instead of crashing the unpacker.
    let junk = dir.path("junk.bin");
    fs::write(&junk, b"not an archive at all").unwrap();
    let staging = dir.path("junk-out");
    let (code, out) = caps(&junk, &staging, 1 << 20, 100);
    assert!(code == Some(1) && !out.is_empty(), "{out}");
    assert!(!staging.exists());
    // Multi-part rar (SKY-62): libarchive does not follow the volumes, so the manager joins them in part order.
    let content = b"skywardrecomp multi-part fixture\n".repeat(1200);
    let parts: Vec<PathBuf> =
        ["part1", "part2", "part3"].iter().map(|p| fixtures.join(format!("multi.{p}.rar"))).collect();
    let joined = dir.path("joined.rar");
    let mut join_args = vec!["join".to_string(), s(&joined)];
    join_args.extend(parts.iter().map(|p| s(p)));
    let (code, out) = run_a(&join_args);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(fs::read(&joined).unwrap(), parts.iter().flat_map(|p| fs::read(p).unwrap()).collect::<Vec<u8>>());
    let staging = dir.path("set-out");
    let (code, out) = caps(&joined, &staging, 1 << 20, 100);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(fs::read(staging.join("romfs/test.txt")).unwrap(), content);
    // One volume on its own, or a set with a part missing, is refused whole and leaves nothing behind.
    let staging = dir.path("one-out");
    let (code, out) = caps(&parts[0], &staging, 1 << 20, 100);
    assert!(code == Some(1) && !out.is_empty(), "{out}");
    assert!(!staging.exists());
    let broken = dir.path("broken.rar");
    assert_eq!(run_a(&["join".into(), s(&broken), s(&parts[0]), s(&parts[2])]).0, Some(0));
    let staging = dir.path("broken-out");
    let (code, out) = caps(&broken, &staging, 1 << 20, 100);
    assert!(code == Some(1) && !out.is_empty(), "{out}");
    assert!(!staging.exists());
}

// ------------------------------------------------------------------------------------------------ bridge

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Harness {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    base: u64,
    token: String,
}
impl Harness {
    fn new(exe: &Path, mode: &str, port: u16, dir: &Path) -> Harness {
        let mut child = Command::new(exe)
            .arg(port.to_string())
            .arg(dir)
            .arg(mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let f: Vec<&str> = line.split_whitespace().collect();
        assert!(f.first() == Some(&"READY"), "{f:?}");
        let base = u64::from_str_radix(f[1], 16).unwrap();
        let token = f.get(2).map(|t| t.to_string()).unwrap_or_default();
        Harness { child, stdin, out, base, token }
    }
    fn mem(&mut self) -> (Vec<u8>, Vec<String>) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(b"mem\n").unwrap();
        stdin.flush().unwrap();
        let (mut m, mut st) = (String::new(), String::new());
        self.out.read_line(&mut m).unwrap();
        self.out.read_line(&mut st).unwrap();
        (
            m.split_whitespace().skip(1).map(|x| u8::from_str_radix(x, 16).unwrap()).collect(),
            st.split_whitespace().map(str::to_string).collect(),
        )
    }
    fn close(mut self) {
        drop(self.stdin.take());
        let start = std::time::Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed().as_secs() < 10, "the bridge harness did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
    hello: Option<String>,
}
impl Client {
    fn new(port: u16) -> Client {
        let addr = ("127.0.0.1", port).to_socket_addrs().unwrap().next().unwrap();
        for _ in 0..200 {
            // (the harness opens the port on its first poll)
            if let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut c = Client { s, buf: Vec::new(), hello: None };
                c.hello = c.line();
                return c;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("could not connect");
    }
    fn line(&mut self) -> Option<String> {
        while !self.buf.contains(&b'\n') {
            let mut d = [0u8; 4096];
            let n = self.s.read(&mut d).expect("read");
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&d[..n]);
        }
        let at = self.buf.iter().position(|&b| b == b'\n').unwrap();
        let l: Vec<u8> = self.buf.drain(..=at).collect();
        Some(String::from_utf8_lossy(&l[..l.len() - 1]).into_owned())
    }
    fn ask(&mut self, text: &str) -> String {
        self.s.write_all(format!("{text}\n").as_bytes()).unwrap();
        self.line().unwrap_or_default()
    }
    fn closed(&mut self) -> bool {
        self.s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut b = [0u8; 1];
        match self.s.read(&mut b) {
            Ok(n) => n == 0,
            Err(_) => true, // (a reset or a timeout, as the original treated both)
        }
    }
}

/// The guest-memory bridge on a real loopback socket (runtime/bridge.c + runtime/bridge_proto.h, SKY-93).
#[cfg(unix)]
#[test]
fn bridge() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("bridge");
    let exe = compile(&dir, "bridge-test", &["-std=gnu11", "-I.", "-Iruntime", "tools/test_bridge.c"]);
    // off by default: the setting off means no port at all
    let port = free_port();
    let h = Harness::new(&exe, "off", port, &dir.0);
    let addr = ("127.0.0.1", port).to_socket_addrs().unwrap().next().unwrap();
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err(),
        "the bridge listened with the setting off"
    );
    h.close();
    // on: the whole conversation
    let port = free_port();
    let mut h = Harness::new(&exe, "on", port, &dir.0);
    assert!(h.token.len() == 32 && h.token.chars().all(|c| "0123456789abcdef".contains(c)), "{}", h.token);
    let a = h.base;
    let mut c = Client::new(port);
    assert_eq!(c.hello.as_deref(), Some("SKYBRIDGE 1 1.0.1_/_1.1.0"));
    assert!(c.ask("STATUS").starts_with("err auth"));
    assert!(c.ask(&format!("READ {a:x} 4")).starts_with("err auth"));
    assert!(c.ask("AUTH wrong").starts_with("err auth"));
    assert_eq!(c.ask(&format!("AUTH {}", h.token)), "ok");
    assert_eq!(c.ask("status"), format!("ok proto=1 game=1.0.1_/_1.1.0 base={a:x} ranges=2"));
    assert_eq!(c.ask("RANGES"), format!("ok {a:x}-{:x}:r {:x}-{:x}:rw", a + 0x100, a + 0x100, a + 0x200));
    assert_eq!(c.ask(&format!("READ {a:x} 4")), "ok 05080b0e"); // (i * 3 + 5)
    assert!(c.ask(&format!("READ {:x} 4", a + 0xfe)).starts_with("err range")); // (spans the two ranges)
    assert!(c.ask(&format!("READ {:x} 4", a + 0x300)).starts_with("err range"));
    assert!(c.ask(&format!("WRITE {a:x} aa")).starts_with("err readonly"));
    assert_eq!(c.ask(&format!("WRITE {:x} deadbeef", a + 0x100)), "ok");
    assert_eq!(c.ask(&format!("READ {:x} 4", a + 0x100)), "ok deadbeef");
    let (mem, state) = h.mem();
    assert_eq!(&mem[..4], &[0xde, 0xad, 0xbe, 0xef], "{mem:?}"); // (the write reached the memory itself)
    assert_eq!(state, ["LISTEN", "1", "CLIENT", "1"], "{state:?}");
    // two commands in one packet, and one command in two packets
    c.s.write_all(b"PING\nPING\n").unwrap();
    assert_eq!((c.line().unwrap(), c.line().unwrap()), ("ok".to_string(), "ok".to_string()));
    c.s.write_all(b"RE").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    c.s.write_all(format!("AD {a:x} 2\n").as_bytes()).unwrap();
    assert_eq!(c.line().unwrap(), "ok 0508");
    // a second client replaces the first (and must authenticate again)
    let mut d = Client::new(port);
    assert!(d.hello.as_deref().unwrap().starts_with("SKYBRIDGE"));
    assert!(c.closed());
    assert!(d.ask("PING").starts_with("err auth"));
    assert_eq!(d.ask(&format!("AUTH {}", h.token)), "ok");
    assert_eq!(d.ask("QUIT"), "ok bye");
    assert!(d.closed());
    // three wrong tokens close the connection
    let mut e = Client::new(port);
    assert!(e.ask("AUTH 1").starts_with("err auth") && e.ask("AUTH 2").starts_with("err auth"));
    assert!(e.ask("AUTH 3").starts_with("err auth"));
    assert!(e.closed());
    // a line that never ends is cut off, and the server serves the next client
    let mut f = Client::new(port);
    f.s.write_all(&vec![b'x'; 5000]).unwrap();
    assert!(f.line().unwrap_or_default().starts_with("err size"));
    assert!(f.closed());
    let mut g = Client::new(port);
    assert_eq!(g.ask(&format!("AUTH {}", h.token)), "ok");
    drop(g);
    h.close();
    // a bridge.txt with a range outside the modules allows nothing at all
    let port = free_port();
    let h = Harness::new(&exe, "badfile", port, &dir.0);
    let mut c = Client::new(port);
    assert_eq!(c.ask(&format!("AUTH {}", h.token)), "ok");
    assert!(c.ask("status").ends_with("ranges=0"));
    assert!(c.ask(&format!("READ {:x} 4", h.base)).starts_with("err range"));
    h.close();
}
