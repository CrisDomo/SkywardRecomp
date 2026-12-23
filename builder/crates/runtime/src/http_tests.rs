//! The downloader against a local server that misbehaves on purpose: drops, stalls, crawls, lies, damages.

use super::*;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};

/// What the server does with one request: `n` counts the requests so far, `range` is what was asked.
type Script = dyn Fn(usize, Option<(u64, u64)>, &mut TcpStream, &[u8]) + Send + Sync;

struct Server {
    url: String,
    hits: Arc<AtomicUsize>,
    sent: Arc<AtomicU64>,
}

fn serve(body: Vec<u8>, script: Box<Script>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mod.zip", listener.local_addr().unwrap());
    let (hits, sent) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicU64::new(0)));
    let (h, s) = (Arc::clone(&hits), Arc::clone(&sent));
    let (body, script) = (Arc::new(body), Arc::new(script));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (h, s, body, script) = (Arc::clone(&h), Arc::clone(&s), Arc::clone(&body), Arc::clone(&script));
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut out = stream;
                let mut range: Option<(u64, u64)> = None;
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = v.trim().split_once('-').unwrap();
                        range = Some((a.parse().unwrap(), b.parse().unwrap()));
                    }
                    line.clear();
                }
                let n = h.fetch_add(1, SeqCst);
                if let Some((a, b)) = range {
                    s.fetch_add(b.min(body.len() as u64 - 1) + 1 - a, SeqCst);
                }
                script(n, range, &mut out, &body);
            });
        }
    });
    Server { url, hits, sent }
}

/// The honest answer, cut after `limit` bytes.
fn answer(range: Option<(u64, u64)>, out: &mut TcpStream, body: &[u8], limit: usize, tag: &str) {
    let len = body.len();
    let (status, slice, extra) = match range {
        Some((a, b)) => {
            let b = (b as usize).min(len - 1);
            ("206 Partial Content", &body[a as usize..=b], format!("Content-Range: bytes {a}-{b}/{len}\r\n"))
        }
        None => ("200 OK", body, String::new()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: \"{tag}\"\r\n{extra}Connection: close\r\n\r\n",
        slice.len()
    );
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(&slice[..limit.min(slice.len())]);
}

fn status(out: &mut TcpStream, line: &str) {
    let _ = out.write_all(format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
}

fn pattern(len: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut v = Vec::with_capacity(len + 8);
    while v.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(len);
    v
}

fn quick() -> Timing {
    Timing {
        stall: Duration::from_millis(400),
        give_up: Duration::from_millis(2500),
        backoff: Duration::from_millis(20),
        ramp: Duration::from_millis(100),
        slow_window: Duration::from_millis(400),
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("skyward-http-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self) -> PathBuf {
        self.0.join("mod.arc")
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> =
            fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn opts(body: &[u8]) -> Opts {
    Opts { md5: hex(&Md5::digest(body)), expect_size: body.len() as u64, timing: quick(), ..Opts::default() }
}

fn run(url: &str, dir: &Dir, o: &Opts) -> Result<(), Error> {
    download_with(&new_agent(false, o.timing.stall), url, &dir.file(), o, &mut |_, _| true)
}

const MB: usize = 1 << 20;

#[test]
fn whole_file_in_slices_with_true_progress() {
    let body = pattern(21 * MB + 123);
    let s = serve(body.clone(), Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "v1")));
    let dir = Dir::new("plain");
    let o = opts(&body);
    let mut seen = Vec::new();
    download_with(&new_agent(false, o.timing.stall), &s.url, &dir.file(), &o, &mut |d, t| {
        seen.push((d, t));
        true
    })
    .unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert_eq!(dir.names(), ["mod.arc"], "nothing is left beside the file");
    assert_eq!(s.hits.load(SeqCst), chunks(body.len() as u64), "one request a slice, the first answer is used");
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "progress never goes back");
    assert_eq!(seen.last(), Some(&(body.len() as u64, body.len() as u64)));
}

#[test]
fn small_file_takes_one_request() {
    let body = pattern(5000);
    let s = serve(body.clone(), Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "v1")));
    let dir = Dir::new("small");
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert_eq!(s.hits.load(SeqCst), 1);
}

#[test]
fn dropped_connections_continue_where_they_stopped() {
    let body = pattern(18 * MB);
    // two of every three answers break off after 1 MB
    let s =
        serve(body.clone(), Box::new(|n, r, out, b| answer(r, out, b, if n % 3 == 2 { usize::MAX } else { MB }, "v1")));
    let dir = Dir::new("drops");
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert!(s.hits.load(SeqCst) > 5);
}

#[test]
fn a_silent_connection_is_replaced() {
    let body = pattern(9 * MB);
    let s = serve(
        body.clone(),
        Box::new(|n, r, out, b| {
            answer(r, out, b, if n < 2 { 1000 } else { usize::MAX }, "v1");
            if n < 2 {
                thread::sleep(Duration::from_secs(20)); // open, but nothing comes
            }
        }),
    );
    let dir = Dir::new("stall");
    let t = Instant::now();
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_long_download_has_no_time_limit() {
    let body = pattern(2 * MB);
    // slower as a whole than every wait in quick(), but never silent
    let s = serve(
        body.clone(),
        Box::new(|_, r, out, b| {
            answer(r, out, b, 0, "v1");
            let (a, z) = r.unwrap();
            for part in b[a as usize..=(z as usize).min(b.len() - 1)].chunks(MB / 8) {
                let _ = out.write_all(part);
                thread::sleep(Duration::from_millis(200));
            }
        }),
    );
    let dir = Dir::new("long");
    let t = Instant::now();
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(t.elapsed() > quick().give_up);
    assert!(fs::read(dir.file()).unwrap() == body);
}

#[test]
fn one_crawling_connection_does_not_hold_up_the_end() {
    let body = pattern(40 * MB);
    let s = serve(
        body.clone(),
        Box::new(|n, r, out, b| {
            if n != 1 {
                thread::sleep(Duration::from_millis(60));
                return answer(r, out, b, usize::MAX, "v1");
            }
            answer(r, out, b, 0, "v1");
            for i in 0..200 {
                if out.write_all(&b[r.unwrap().0 as usize + i * 100..][..100]).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }),
    );
    let dir = Dir::new("crawl");
    let t = Instant::now();
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

#[test]
fn a_busy_server_is_asked_again() {
    let body = pattern(9 * MB);
    let s =
        serve(
            body.clone(),
            Box::new(|n, r, out, b| {
                if n % 2 == 0 {
                    status(out, "503 Service Unavailable")
                } else {
                    answer(r, out, b, usize::MAX, "v1")
                }
            }),
        );
    let dir = Dir::new("busy");
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
}

#[test]
fn a_stopped_download_continues_later() {
    let body = pattern(24 * MB);
    let s = serve(body.clone(), Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "v1")));
    let dir = Dir::new("resume");
    let o = Opts { keep_partial: true, ..opts(&body) };
    let r = download_with(&new_agent(false, o.timing.stall), &s.url, &dir.file(), &o, &mut |d, _| {
        thread::sleep(Duration::from_millis(1));
        d < 10 * MB as u64
    });
    assert_eq!(r, Err(Error::Cancelled));
    assert_eq!(dir.names(), ["mod.arc.part", "mod.arc.part.map"]);
    thread::sleep(Duration::from_millis(300)); // (the stopped workers are gone)
    let kept = fs::read_to_string(dir.0.join("mod.arc.part.map")).unwrap().lines().count() as u64 - 1;
    assert!(kept >= 1);
    let sent = s.sent.load(SeqCst);
    let mut first = None;
    download_with(&new_agent(false, o.timing.stall), &s.url, &dir.file(), &o, &mut |d, _| {
        if d > 0 {
            first.get_or_insert(d);
        }
        true
    })
    .unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    // (the size question asks for slice 0 once more; everything else kept is not fetched again)
    assert!(s.sent.load(SeqCst) - sent <= body.len() as u64 - (kept - 1) * CHUNK);
    assert!(first.unwrap() >= kept * CHUNK, "progress starts from what is on disk");
}

#[test]
fn cancel_answers_at_once_while_the_server_is_silent() {
    let s = serve(pattern(10), Box::new(|_, _, _, _| thread::sleep(Duration::from_secs(20))));
    let dir = Dir::new("cancel");
    let o = Opts { timing: Timing::default(), ..Opts::default() };
    let t = Instant::now();
    let r = download_with(&new_agent(false, o.timing.stall), &s.url, &dir.file(), &o, &mut |_, _| {
        t.elapsed() < Duration::from_millis(300)
    });
    assert_eq!(r, Err(Error::Cancelled));
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(dir.names().is_empty());
}

#[test]
fn damage_is_caught_and_fetched_again_once() {
    let body = pattern(6 * MB);
    let damaged = |heal_after: usize| -> Box<Script> {
        Box::new(move |n, r, out, b| {
            let mut b = b.to_vec();
            if n < heal_after {
                b[5 * MB] ^= 1;
            }
            answer(r, out, &b, usize::MAX, "v1");
        })
    };
    let dir = Dir::new("damage");
    let s = serve(body.clone(), damaged(2));
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    fs::remove_file(dir.file()).unwrap();
    let s = serve(body.clone(), damaged(usize::MAX));
    let e = run(&s.url, &dir, &opts(&body)).unwrap_err();
    assert!(e.to_string().contains("damaged"), "{e}");
    assert!(dir.names().is_empty(), "a damaged file is not kept");
}

#[test]
fn another_version_never_mixes_with_kept_bytes() {
    let (old, new) = (pattern(12 * MB), pattern(12 * MB).into_iter().map(|b| !b).collect::<Vec<u8>>());
    let dir = Dir::new("version");
    let o = Opts { keep_partial: true, timing: quick(), ..Opts::default() }; // no MD5: only the tag tells
    let s = serve(old, Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "old")));
    let _ = download_with(&new_agent(false, o.timing.stall), &s.url, &dir.file(), &o, &mut |d, _| d < 6 * MB as u64);
    thread::sleep(Duration::from_millis(300));
    let s = serve(new.clone(), Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "new")));
    run(&s.url, &dir, &o).unwrap();
    assert!(fs::read(dir.file()).unwrap() == new);
}

#[test]
fn a_server_without_slices_still_works() {
    let body = pattern(9 * MB);
    let s = serve(body.clone(), Box::new(|n, _, out, b| answer(None, out, b, if n == 0 { MB } else { b.len() }, "v1")));
    let dir = Dir::new("whole");
    run(&s.url, &dir, &opts(&body)).unwrap();
    assert!(fs::read(dir.file()).unwrap() == body);
    assert_eq!(s.hits.load(SeqCst), 2);
}

#[test]
fn a_page_in_place_of_the_file_and_an_oversized_file_are_refused_at_once() {
    let s = serve(pattern(4000), Box::new(|_, r, out, b| answer(r, out, b, usize::MAX, "v1")));
    let dir = Dir::new("page");
    let e = run(&s.url, &dir, &Opts { expect_size: 5000, timing: quick(), ..Opts::default() }).unwrap_err();
    assert!(e.to_string().contains("other than the file"), "{e}");
    let e = run(&s.url, &dir, &Opts { max_bytes: 3999, timing: quick(), ..Opts::default() }).unwrap_err();
    assert!(e.to_string().contains("too large"), "{e}");
    assert_eq!(s.hits.load(SeqCst), 2);
    assert!(dir.names().is_empty());
}

#[test]
fn a_dead_line_gives_up_with_a_reason_and_keeps_the_bytes() {
    let body = pattern(16 * MB);
    let s = serve(
        body.clone(),
        Box::new(|n, r, out, b| {
            if n < 3 {
                answer(r, out, b, usize::MAX, "v1")
            } // later: closed without a word
        }),
    );
    let dir = Dir::new("dead");
    let o = Opts { keep_partial: true, ..opts(&body) };
    let e = run(&s.url, &dir, &o).unwrap_err();
    assert!(matches!(&e, Error::Transient(why) if !why.is_empty()), "{e:?}");
    assert_eq!(dir.names(), ["mod.arc.part", "mod.arc.part.map"]);
    forget(&dir.file());
    assert!(dir.names().is_empty());
}

#[test]
fn a_missing_file_is_not_asked_for_again() {
    let s = serve(pattern(10), Box::new(|_, _, out, _| status(out, "404 Not Found")));
    let dir = Dir::new("missing");
    let e = run(&s.url, &dir, &Opts { timing: quick(), ..Opts::default() }).unwrap_err();
    assert!(e.to_string().contains("no longer on the server"), "{e}");
    assert_eq!(s.hits.load(SeqCst), 1);
}

#[test]
fn a_small_get_retries_and_keeps_its_limits() {
    let body = pattern(3000);
    let agent = new_agent(false, quick().stall);
    let o = Opts { timing: quick(), ..Opts::default() };
    let s = serve(body.clone(), Box::new(|n, r, out, b| answer(r, out, b, if n == 0 { 100 } else { b.len() }, "v1")));
    assert!(get_with(&agent, &s.url, &o, &mut |_, _| true).unwrap() == body);
    assert_eq!(s.hits.load(SeqCst), 2);
    let e = get_with(&agent, &s.url, &Opts { max_bytes: 10, ..o.clone() }, &mut |_, _| true).unwrap_err();
    assert!(e.to_string().contains("too large"));
    assert_eq!(get_with(&agent, &s.url, &o, &mut |_, _| false), Err(Error::Cancelled));
}

#[test]
fn only_https_is_spoken() {
    let dir = Dir::new("https");
    let o = Opts::default();
    assert!(get("http://gamebanana.com/", &o, &mut |_, _| true).unwrap_err().to_string().contains("HTTPS"));
    let e = download("http://gamebanana.com/", &dir.file(), &o, &mut |_, _| true).unwrap_err();
    assert!(e.to_string().contains("HTTPS"));
    // (a redirect to plain HTTP is refused by the agent itself)
    let e = request(&new_agent(true, quick().stall), "http://127.0.0.1:1/", None).err().unwrap();
    assert!(e.to_string().contains("HTTPS"), "{e}");
}
