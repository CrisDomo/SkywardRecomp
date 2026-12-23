//! The app's downloader (runtime/mods/mods_http.h): HTTPS GETs and file downloads that survive a bad line.
//!
//! A file is fetched in [`CHUNK`]-sized slices over a few connections. A slice whose connection drops or goes quiet is
//! picked up from the byte it stopped at, on a new connection; the other slices never notice. There is no limit on how
//! long a whole transfer may take, only on how long the line may stay silent. What arrived is kept beside the file
//! (`<path>.part`, with the finished slices listed in `<path>.part.map`), so a later attempt continues it.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use md5::{Digest, Md5};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, ResponseExt};

/// One slice of a file: small enough that a lost one costs little, big enough that the request per slice is nothing.
const CHUNK: u64 = 4 << 20;
/// Connections at the start, and the most the ramp-up goes to.
const WORKERS_START: usize = 4;
const WORKERS_MAX: usize = 8;
const MAX_REDIRECTS: u32 = 5;
/// The whole of a small response is held in memory before its caller sees a byte, so a retry never repeats any.
const GET_TRIES: u32 = 3;
const BUF: usize = 64 << 10;

/// The waits a test shortens.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// A connection this long without a byte is given up and replaced.
    pub stall: Duration,
    /// No byte on any connection for this long: the line is down, the download fails (what arrived stays).
    pub give_up: Duration,
    /// The first wait before a new attempt; it doubles up to 16 times this.
    pub backoff: Duration,
    /// How often another connection is tried while they still make the download faster.
    pub ramp: Duration,
    /// A connection is judged slow over this long.
    pub slow_window: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            stall: Duration::from_secs(15),
            give_up: Duration::from_secs(90),
            backoff: Duration::from_millis(500),
            ramp: Duration::from_secs(3),
            slow_window: Duration::from_secs(8),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Opts {
    /// Refuse a response larger than this (0: no limit).
    pub max_bytes: u64,
    /// The file's size when the host told it beforehand (0: unknown). Anything else is not the file.
    pub expect_size: u64,
    /// The file's MD5 in hex when the host told it (empty: unknown).
    pub md5: String,
    /// Keep what arrived when the download fails or is stopped, so the next attempt continues it.
    pub keep_partial: bool,
    pub timing: Timing,
}

/// Why a download ended, in words for the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The same request may work a moment later: a dropped line, a timeout, a busy server.
    Transient(String),
    /// Asking again gives the same answer.
    Fatal(String),
    Cancelled,
    /// The file on the server is not the one the kept bytes came from.
    Changed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Transient(why) | Error::Fatal(why) => f.write_str(why),
            Error::Cancelled => f.write_str("download was cancelled"),
            Error::Changed => f.write_str("the file on the server changed during the download"),
        }
    }
}

fn fatal<T>(why: &str) -> Result<T, Error> {
    Err(Error::Fatal(why.to_owned()))
}

/// A poisoned lock only means another thread stopped; the data here is valid after every statement.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ transport

#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange; aws-lc-rs has, but doesn't link here (Cargo.toml)"
)]
fn new_agent(https_only: bool, stall: Duration) -> Agent {
    let connect = stall.min(Duration::from_secs(15));
    Agent::config_builder()
        .https_only(https_only)
        .max_redirects(MAX_REDIRECTS)
        .http_status_as_error(false)
        .user_agent("SkywardRecomp/1 (mod browser)")
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(stall.max(Duration::from_secs(1)) * 2))
        .timeout_per_read(Some(stall))
        .max_idle_connections(16)
        .max_idle_connections_per_host(WORKERS_MAX)
        .build()
        .new_agent()
}

/// The app's one agent: thumbnails, lists and slices reuse its open connections.
fn shared_agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| new_agent(true, Timing::default().stall))
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

fn transport_error(url: &str, e: &ureq::Error) -> Error {
    let host = host_of(url);
    match e {
        ureq::Error::RequireHttpsOnly(_) => Error::Fatal("only HTTPS downloads are allowed".into()),
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => Error::Fatal("the download address isn't valid".into()),
        ureq::Error::TooManyRedirects => Error::Fatal("too many redirects".into()),
        ureq::Error::HostNotFound => {
            Error::Transient(format!("couldn't find {host} (check your internet connection or DNS)"))
        }
        ureq::Error::Timeout(_) => Error::Transient(format!("{host} stopped answering")),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            Error::Fatal(format!("couldn't make a secure connection to {host} ({e})"))
        }
        // (a certificate refused during the handshake arrives wrapped in an I/O error)
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::InvalidData => {
            Error::Fatal(format!("couldn't make a secure connection to {host} ({io})"))
        }
        _ => Error::Transient(format!("couldn't connect to {host} ({e})")),
    }
}

struct Response {
    /// Where the redirects ended.
    url: String,
    /// The whole file's size, when the server told.
    total: Option<u64>,
    /// 206: the body is the slice that was asked for.
    ranged: bool,
    /// What tells this version of the file from another.
    tag: String,
    body: Box<dyn Read + Send>,
}

/// One GET. `range` is (first byte, last byte).
fn request(agent: &Agent, url: &str, range: Option<(u64, u64)>) -> Result<Response, Error> {
    let mut req = agent.get(url).header("Accept-Encoding", "identity");
    if let Some((a, b)) = range {
        req = req.header("Range", format!("bytes={a}-{b}"));
    }
    let res = req.call().map_err(|e| transport_error(url, &e))?;
    let status = res.status().as_u16();
    let header = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    match status {
        200 | 206 => {}
        416 => return Err(Error::Changed),
        408 | 425 | 429 | 500..=599 => {
            return Err(Error::Transient(format!("{} is busy (HTTP {status})", host_of(url))));
        }
        404 | 410 => return fatal(&format!("the file is no longer on the server (HTTP {status})")),
        _ => return fatal(&format!("the download wasn't available (HTTP {status})")),
    }
    let ranged = status == 206;
    let total = if ranged {
        // "bytes 0-99/1234": the slice must be the one asked for
        let cr = header("content-range");
        let (span, total) = cr.rsplit_once('/').unwrap_or(("", ""));
        let first = span.trim_start_matches("bytes").trim().split('-').next().and_then(|s| s.parse::<u64>().ok());
        if range.map(|r| r.0) != first {
            return Err(Error::Transient(format!("{} sent the wrong part of the file", host_of(url))));
        }
        total.trim().parse().ok()
    } else {
        header("content-length").parse().ok()
    };
    let etag = header("etag");
    let tag = if etag.is_empty() { header("last-modified") } else { etag };
    let url = res.get_uri().to_string();
    Ok(Response { url, total, ranged, tag, body: Box::new(res.into_body().into_reader()) })
}

fn https(url: &str) -> bool {
    url.len() > 8 && url.starts_with("https://")
}

/// GET a small response whole. `progress(done, total)` returns false to cancel.
pub fn get(url: &str, opts: &Opts, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<Vec<u8>, Error> {
    if !https(url) {
        return fatal("only HTTPS downloads are allowed");
    }
    get_with(shared_agent(), url, opts, progress)
}

fn get_with(
    agent: &Agent,
    url: &str,
    opts: &Opts,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Vec<u8>, Error> {
    let mut wait = opts.timing.backoff;
    for attempt in 1.. {
        match get_once(agent, url, opts, progress) {
            Err(Error::Transient(_)) if attempt < GET_TRIES => {
                thread::sleep(wait);
                wait *= 2;
            }
            other => return other,
        }
    }
    Err(Error::Cancelled) // (the loop only ends by returning)
}

fn get_once(
    agent: &Agent,
    url: &str,
    opts: &Opts,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Vec<u8>, Error> {
    let mut res = request(agent, url, None)?;
    let total = res.total.unwrap_or(0);
    let over = |n: u64| opts.max_bytes > 0 && n > opts.max_bytes;
    if over(total) {
        return fatal("the download is too large");
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; BUF];
    loop {
        let n = res.body.read(&mut buf).map_err(|e| read_error(url, &e))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if over(out.len() as u64) {
            return fatal("the download is too large");
        }
        if !progress(out.len() as u64, total) {
            return Err(Error::Cancelled);
        }
    }
    if total > 0 && (out.len() as u64) < total {
        return Err(Error::Transient("the connection was lost".into()));
    }
    Ok(out)
}

fn read_error(url: &str, e: &std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::TimedOut {
        return Error::Transient(format!("{} stopped sending", host_of(url)));
    }
    Error::Transient(format!("the connection was lost ({e})"))
}

// ------------------------------------------------------------------ the kept part file

fn beside(path: &Path, ext: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ext);
    name.into()
}

/// `<path>.part` (the file at its full length, slices in place) and `<path>.part.map` (a header naming the file, then
/// one line per finished slice, appended after its bytes were written).
struct Partial {
    data: PathBuf,
    map: PathBuf,
}

impl Partial {
    fn new(path: &Path) -> Self {
        Partial { data: beside(path, ".part"), map: beside(path, ".part.map") }
    }

    fn remove(&self) {
        let _ = fs::remove_file(&self.map);
        let _ = fs::remove_file(&self.data);
    }

    /// With an MD5 the finished file is checked, so mirrors may disagree on the tag; without one the tag must match.
    fn header(total: u64, tag: &str, md5: &str) -> String {
        let id = if md5.is_empty() { tag } else { md5 };
        let id: String = id.chars().filter(|c| !c.is_control()).collect();
        format!("skyward-part 1 {total} {CHUNK} {id}")
    }

    /// The slices already on disk, when they belong to this same file.
    fn load(&self, header: &str, total: u64) -> Option<Vec<bool>> {
        if fs::metadata(&self.data).ok()?.len() != total {
            return None;
        }
        let text = fs::read_to_string(&self.map).ok()?;
        let mut lines = text.split_inclusive('\n');
        // (a header that ends in a space names no version: nothing says the kept bytes are of the same file)
        if header.ends_with(' ') || lines.next()?.trim_end_matches('\n') != header {
            return None;
        }
        let mut done = vec![false; chunks(total)];
        for line in lines {
            // (a line cut short by a crash has no newline: that slice is fetched again)
            if let Some(i) = line.strip_suffix('\n').and_then(|s| s.parse::<usize>().ok()) {
                if let Some(slot) = done.get_mut(i) {
                    *slot = true;
                }
            }
        }
        Some(done)
    }

    fn create(&self, header: &str, total: u64) -> Result<(), Error> {
        self.remove();
        let f = File::create(&self.data).map_err(|e| save_error(&e))?;
        f.set_len(total).map_err(|e| save_error(&e))?;
        fs::write(&self.map, format!("{header}\n")).map_err(|e| save_error(&e))
    }
}

fn save_error(e: &std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            Error::Fatal("there isn't enough free disk space".into())
        }
        _ => Error::Fatal(format!("the download couldn't be saved ({e})")),
    }
}

fn chunks(total: u64) -> usize {
    total.div_ceil(CHUNK) as usize
}

fn chunk_len(i: usize, total: u64) -> u64 {
    CHUNK.min(total - i as u64 * CHUNK)
}

// ------------------------------------------------------------------ the parallel download

/// What the workers share. The caller's thread watches it, reports progress and decides when to stop.
struct Shared {
    agent: Agent,
    /// The address the player's link leads to, and the one its redirects ended at (slices skip the redirects).
    origin: String,
    direct: Mutex<String>,
    total: u64,
    tag: String,
    /// The finished file is checked by MD5, so another mirror's tag may differ.
    checked: bool,
    timing: Timing,
    data: PathBuf,
    map: Mutex<File>,
    queue: Mutex<VecDeque<usize>>,
    /// Bytes on disk, partly fetched slices included.
    done: AtomicU64,
    chunks_left: AtomicUsize,
    live: AtomicUsize,
    stop: AtomicBool,
    started: Instant,
    /// When a byte last arrived, in ms since `started`.
    last_byte: AtomicU64,
    /// The last transient reason: what the player reads if the line never comes back.
    why: Mutex<String>,
    failed: Mutex<Option<Error>>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }

    fn fail(&self, e: Error) {
        lock(&self.failed).get_or_insert(e);
        self.stop.store(true, SeqCst);
    }

    /// Sleeps in short steps, so a stop is seen at once.
    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        while !self.stopped() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20).min(d));
        }
    }

    fn quiet(&self) -> Duration {
        self.started.elapsed().saturating_sub(Duration::from_millis(self.last_byte.load(SeqCst)))
    }

    fn worker(&self, mut first: Option<Response>) {
        while !self.stopped() {
            let Some(i) = lock(&self.queue).pop_front() else { break };
            if let Err(e) = self.fetch_chunk(i, first.take()) {
                self.fail(e);
            }
        }
        self.live.fetch_sub(1, SeqCst);
    }

    /// One slice, over as many connections as it takes. Only an error that a new attempt can't mend comes back.
    fn fetch_chunk(&self, i: usize, mut open: Option<Response>) -> Result<(), Error> {
        let start = i as u64 * CHUNK;
        let len = chunk_len(i, self.total);
        let mut file = OpenOptions::new().write(true).open(&self.data).map_err(|e| save_error(&e))?;
        file.seek(SeekFrom::Start(start)).map_err(|e| save_error(&e))?;
        let mut got = 0u64;
        let mut wait = self.timing.backoff;
        let mut refused = 0;
        while got < len {
            if self.stopped() {
                return Ok(());
            }
            let before = got;
            let res = match open.take() {
                Some(r) => Ok(r),
                None => self.open(start + got, start + len - 1),
            };
            match res.and_then(|r| self.read_into(&mut file, r, &mut got, len)) {
                Ok(()) => {}
                Err(Error::Transient(why)) => *lock(&self.why) = why,
                // a mirror may lose the file while another has it: back to the link's own redirect, twice
                Err(Error::Fatal(_)) if refused < 2 && !self.on_origin() => {
                    refused += 1;
                    lock(&self.direct).clone_from(&self.origin);
                    continue;
                }
                Err(e) => return Err(e),
            }
            if got >= len {
                break;
            }
            if got > before {
                wait = self.timing.backoff; // the line works: no reason to wait longer each time
            } else {
                lock(&self.direct).clone_from(&self.origin); // maybe only that mirror is down
            }
            self.sleep(wait);
            wait = (wait * 2).min(self.timing.backoff * 16);
        }
        // the slice is whole: on disk first, then in the list
        file.flush().map_err(|e| save_error(&e))?;
        writeln!(lock(&self.map), "{i}").map_err(|e| save_error(&e))?;
        self.chunks_left.fetch_sub(1, SeqCst);
        Ok(())
    }

    fn on_origin(&self) -> bool {
        *lock(&self.direct) == self.origin
    }

    fn open(&self, a: u64, b: u64) -> Result<Response, Error> {
        let url = lock(&self.direct).clone();
        let res = request(&self.agent, &url, Some((a, b)))?;
        if !res.ranged {
            return Err(Error::Transient(format!("{} sent the whole file instead of a part", host_of(&url))));
        }
        if res.total != Some(self.total) || (!self.checked && res.tag != self.tag) {
            return Err(Error::Changed);
        }
        lock(&self.direct).clone_from(&res.url);
        Ok(res)
    }

    fn read_into(&self, file: &mut File, mut res: Response, got: &mut u64, len: u64) -> Result<(), Error> {
        let mut buf = vec![0u8; BUF];
        let (mut since, mut seen) = (Instant::now(), 0u64);
        let mut all_then = self.done.load(SeqCst);
        while *got < len {
            let want = buf.len().min((len - *got) as usize);
            let n = res.body.read(&mut buf[..want]).map_err(|e| read_error(&res.url, &e))?;
            if n == 0 {
                return Err(Error::Transient("the connection was lost".into()));
            }
            if self.stopped() {
                return Ok(());
            }
            file.write_all(&buf[..n]).map_err(|e| save_error(&e))?;
            *got += n as u64;
            seen += n as u64;
            self.done.fetch_add(n as u64, SeqCst);
            self.last_byte.store(self.started.elapsed().as_millis() as u64, SeqCst);
            // One connection far behind the others holds up the end of the file: it is swapped for a new one.
            if since.elapsed() >= self.timing.slow_window {
                let all = self.done.load(SeqCst).saturating_sub(all_then);
                let share = all / self.live.load(SeqCst).max(1) as u64;
                if seen * 8 < share {
                    return Err(Error::Transient(format!("{} was very slow", host_of(&res.url))));
                }
                (since, seen, all_then) = (Instant::now(), 0, self.done.load(SeqCst));
            }
        }
        // read the end of the body, so the connection can carry the next slice
        let _ = res.body.read(&mut buf[..1]);
        Ok(())
    }
}

fn spawn_worker(sh: &Arc<Shared>, first: Option<Response>) -> bool {
    sh.live.fetch_add(1, SeqCst);
    let me = Arc::clone(sh);
    let ok = thread::Builder::new().name("download".into()).spawn(move || me.worker(first)).is_ok();
    if !ok {
        sh.live.fetch_sub(1, SeqCst);
    }
    ok
}

/// GET `url` into `path`. `progress(done, total)` runs on this thread about ten times a second, also while no byte
/// arrives; false stops the download at once.
pub fn download(url: &str, path: &Path, opts: &Opts, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), Error> {
    if !https(url) {
        return fatal("only HTTPS downloads are allowed");
    }
    download_with(shared_agent(), url, path, opts, progress)
}

fn download_with(
    agent: &Agent,
    url: &str,
    path: &Path,
    opts: &Opts,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(), Error> {
    let part = Partial::new(path);
    let mut result = Err(Error::Changed);
    for attempt in 0..2 {
        result = attempt_download(agent, url, path, opts, &part, progress);
        match &result {
            // the kept bytes were of another version, or damaged: once more from nothing
            Err(Error::Changed) if attempt == 0 => part.remove(),
            _ => break,
        }
    }
    match &result {
        Err(Error::Changed) => {
            part.remove();
            if !opts.md5.is_empty() {
                return fatal("the file arrived damaged twice (its checksum doesn't match)");
            }
        }
        Err(_) if !opts.keep_partial => part.remove(),
        _ => {}
    }
    result
}

/// The first answer says how large the file is and whether slices work. Waiting for it happens on a thread of its own,
/// so Cancel answers at once also while a server doesn't.
fn first_response(
    agent: &Agent,
    url: &str,
    opts: &Opts,
    range: Option<(u64, u64)>,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Response, Error> {
    let started = Instant::now();
    let mut wait = opts.timing.backoff;
    loop {
        let (tx, rx) = std::sync::mpsc::channel();
        let (a, u) = (agent.clone(), url.to_owned());
        thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                let _ = tx.send(request(&a, &u, range));
            })
            .map_err(|_| Error::Fatal("the download couldn't start".into()))?;
        let answer = loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(r) => break r,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if !progress(0, opts.expect_size) {
                        return Err(Error::Cancelled);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return fatal("the download couldn't start");
                }
            }
        };
        match answer {
            Err(Error::Transient(why)) => {
                if started.elapsed() >= opts.timing.give_up {
                    return Err(Error::Transient(why));
                }
                let end = Instant::now() + wait;
                while Instant::now() < end {
                    if !progress(0, opts.expect_size) {
                        return Err(Error::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                wait = (wait * 2).min(opts.timing.backoff * 16);
            }
            other => return other,
        }
    }
}

fn attempt_download(
    agent: &Agent,
    url: &str,
    path: &Path,
    opts: &Opts,
    part: &Partial,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(), Error> {
    let first = first_response(agent, url, opts, Some((0, CHUNK - 1)), progress)?;
    if let Some(total) = first.total {
        if opts.max_bytes > 0 && total > opts.max_bytes {
            return fatal("the download is too large");
        }
        if opts.expect_size > 0 && total != opts.expect_size {
            return fatal("the server sent something other than the file (it may have been replaced or moved)");
        }
    }
    let total = match first.total {
        Some(total) if first.ranged && total > 0 => total,
        _ => {
            let mut res = Some(first);
            for _ in 1..GET_TRIES {
                let open = match res.take() {
                    Some(r) => r,
                    None => first_response(agent, url, opts, None, progress)?,
                };
                match stream_whole(open, path, opts, part, progress) {
                    Err(Error::Transient(_)) => {}
                    other => return other,
                }
            }
            return stream_whole(first_response(agent, url, opts, None, progress)?, path, opts, part, progress);
        }
    };

    let header = Partial::header(total, &first.tag, &opts.md5);
    let done = match part.load(&header, total) {
        Some(done) => done,
        None => {
            part.create(&header, total)?;
            vec![false; chunks(total)]
        }
    };
    let queue: VecDeque<usize> = (0..done.len()).filter(|&i| !done[i]).collect();
    let have: u64 = (0..done.len()).filter(|&i| done[i]).map(|i| chunk_len(i, total)).sum();
    let left = queue.len();
    let first_is_next = queue.front() == Some(&0);
    let sh = Arc::new(Shared {
        agent: agent.clone(),
        origin: url.to_owned(),
        direct: Mutex::new(first.url.clone()),
        total,
        tag: first.tag.clone(),
        checked: !opts.md5.is_empty(),
        timing: opts.timing,
        data: part.data.clone(),
        map: Mutex::new(OpenOptions::new().append(true).open(&part.map).map_err(|e| save_error(&e))?),
        queue: Mutex::new(queue),
        done: AtomicU64::new(have),
        chunks_left: AtomicUsize::new(left),
        live: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
        started: Instant::now(),
        last_byte: AtomicU64::new(0),
        why: Mutex::new(String::new()),
        failed: Mutex::new(None),
    });
    // The answer already open carries slice 0: its worker starts before the others can take that slice.
    let mut first = if first_is_next { Some(first) } else { None };
    if let Some(open) = first.take() {
        lock(&sh.queue).pop_front();
        sh.live.fetch_add(1, SeqCst);
        let me = Arc::clone(&sh);
        thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                if let Err(e) = me.fetch_chunk(0, Some(open)) {
                    me.fail(e);
                }
                me.worker(None);
            })
            .map_err(|_| Error::Fatal("the download couldn't start".into()))?;
    }
    for _ in sh.live.load(SeqCst)..WORKERS_START.min(left) {
        spawn_worker(&sh, None);
    }
    if left > 0 && sh.live.load(SeqCst) == 0 && sh.chunks_left.load(SeqCst) > 0 {
        return fatal("the download couldn't start");
    }
    let watched = watch(&sh, progress);
    // The workers let go of the file before anyone renames, deletes or continues it (Windows refuses while it is open).
    // One that waits on a silent line only sees the stop when its read ends: not waited for longer than a second.
    sh.stop.store(true, SeqCst);
    let end = Instant::now() + Duration::from_secs(1);
    while sh.live.load(SeqCst) > 0 && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    watched?;

    if !opts.md5.is_empty() && !md5_of(&part.data)?.eq_ignore_ascii_case(&opts.md5) {
        return Err(Error::Changed);
    }
    finish(part, path)
}

/// The caller's thread while the workers fetch: progress, one more connection while that still helps, giving up.
fn watch(sh: &Arc<Shared>, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), Error> {
    let (mut mark, mut mark_done) = (Instant::now(), sh.done.load(SeqCst));
    let (mut best, mut ramping) = (0u64, true);
    loop {
        let left = sh.chunks_left.load(SeqCst);
        if let Some(e) = lock(&sh.failed).clone() {
            return Err(e);
        }
        if !progress(sh.done.load(SeqCst).min(sh.total), sh.total) {
            sh.stop.store(true, SeqCst);
            return Err(Error::Cancelled);
        }
        if left == 0 {
            return Ok(());
        }
        if sh.quiet() >= sh.timing.give_up {
            sh.stop.store(true, SeqCst);
            let why = lock(&sh.why).clone();
            let why = if why.is_empty() { "the connection was lost".to_owned() } else { why };
            return Err(Error::Transient(why));
        }
        if ramping && mark.elapsed() >= sh.timing.ramp {
            let done = sh.done.load(SeqCst);
            let rate = done.saturating_sub(mark_done) * 1000 / (mark.elapsed().as_millis() as u64).max(1);
            ramping = rate > best + best / 10
                && sh.live.load(SeqCst) < WORKERS_MAX
                && !lock(&sh.queue).is_empty()
                && spawn_worker(sh, None);
            best = best.max(rate);
            (mark, mark_done) = (Instant::now(), done);
        }
        thread::sleep(if sh.total <= CHUNK { Duration::from_millis(5) } else { Duration::from_millis(50) });
    }
}

/// A server without slices: one stream, started over when it breaks (there is no way to continue it).
fn stream_whole(
    first: Response,
    path: &Path,
    opts: &Opts,
    part: &Partial,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(), Error> {
    part.remove();
    let total = first.total.unwrap_or(0);
    let mut res = first;
    let mut out = File::create(&part.data).map_err(|e| save_error(&e))?;
    let mut hash = Md5::new();
    let mut buf = vec![0u8; BUF];
    let mut done = 0u64;
    loop {
        let n = match res.body.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                part.remove();
                return Err(read_error(&res.url, &e));
            }
        };
        if n == 0 {
            break;
        }
        done += n as u64;
        if opts.max_bytes > 0 && done > opts.max_bytes {
            part.remove();
            return fatal("the download is too large");
        }
        out.write_all(&buf[..n]).map_err(|e| save_error(&e))?;
        hash.update(&buf[..n]);
        if !progress(done, total) {
            part.remove();
            return Err(Error::Cancelled);
        }
    }
    drop(out);
    let short = (total > 0 && done != total) || (opts.expect_size > 0 && done != opts.expect_size);
    if short {
        part.remove();
        return Err(Error::Transient("the connection was lost".into()));
    }
    if !opts.md5.is_empty() && !hex(&hash.finalize()).eq_ignore_ascii_case(&opts.md5) {
        return Err(Error::Changed);
    }
    finish(part, path)
}

fn finish(part: &Partial, path: &Path) -> Result<(), Error> {
    let _ = fs::remove_file(path); // (Windows does not rename over a file)
    fs::rename(&part.data, path).map_err(|e| save_error(&e))?;
    let _ = fs::remove_file(&part.map);
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn md5_of(path: &Path) -> Result<String, Error> {
    let mut f = File::open(path).map_err(|e| save_error(&e))?;
    let mut hash = Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| save_error(&e))?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

/// Removes what a stopped download of `path` kept.
pub fn forget(path: &Path) {
    Partial::new(path).remove();
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
