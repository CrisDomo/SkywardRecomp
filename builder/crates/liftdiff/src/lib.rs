//! Does a change to the lifter keep every game function's behaviour? Loads two game code libraries built from the same
//! game files and runs each function of both on the same made-up registers and memory, then compares everything the
//! game could see: the registers, the memory written, and the state at each call out of the library.
//!
//! Memory is made up on demand: a page nobody mapped yet is filled from its address (or from the module's own image)
//! when the function first touches it, so a random pointer leads somewhere, the same place in both runs. Calls out
//! (`rt_dispatch`, `rt_svc` ...) are recorded, then clobber what a real callee may clobber. A run that loops, touches
//! too much memory or leaves the mapped world is cut off: only its calls out are compared.
//!
//! NZCV is not compared where a function ends or calls out: AAPCS64 leaves it undefined there. `--flags` checks that
//! assumption itself: the flags at the start and after each call then differ between the runs, so code that reads them
//! shows up.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![allow(clippy::missing_safety_doc)]

use skyward_image::NsoImage;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};

#[repr(C, align(16))]
#[derive(Clone)]
pub struct Cpu {
    x: [u64; 32],
    sp: u64,
    pc: u64,
    nzcv: u64,
    tpidr: u64,
    tpidrro: u64,
    excl_addr: u64,
    excl_val: u64,
    thread: u64,
    fpcr: u64,
    fpsr: u64,
    excl_pair_addr: u64,
    excl_val2: u64,
    pad: [u8; 512 - 352],
    v: [[u64; 2]; 32],
}

type GuestFn = extern "C" fn(*mut Cpu);
#[repr(C)]
struct Tables {
    abi: u32,
    id: *const c_char,
    main_addrs: *const u64,
    sdk_addrs: *const u64,
    main_fns: *const GuestFn,
    sdk_fns: *const GuestFn,
    main_count: *const u64,
    sdk_count: *const u64,
    extra: [*const u64; 3],
    sub0_addrs: *const u64,
    sub1_addrs: *const u64,
    sub0_fns: *const GuestFn,
    sub1_fns: *const GuestFn,
    sub0_count: *const u64,
    sub1_count: *const u64,
}

extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
    fn sigaltstack(ss: *const StackT, old: *mut StackT) -> c_int;
    fn setitimer(which: c_int, new: *const [i64; 4], old: *mut [i64; 4]) -> c_int;
}
#[repr(C)]
struct SigAction {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}
#[repr(C)]
struct StackT {
    sp: *mut c_void,
    flags: c_int,
    size: usize,
}

// Runs fn(cpu); returns 0, or 1 when the signal handler sent the thread to liftdiff_cut.
std::arch::global_asm!(
    ".globl liftdiff_guarded",
    "liftdiff_guarded:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 8",
    "mov rax, rdi",
    "mov rdi, rsi",
    "mov [rdx], rsp",
    "mov rbx, rdx",
    "call rax",
    "xor eax, eax",
    "jmp 2f",
    ".globl liftdiff_cut",
    "liftdiff_cut:", // rsp was restored by the handler
    "cld",
    "mov eax, 1",
    "2:",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
);
extern "C" {
    fn liftdiff_guarded(f: GuestFn, cpu: *mut Cpu, saved_sp: *mut u64) -> c_int;
    fn liftdiff_cut();
}

const PAGE: u64 = 4096;
const MAX_PAGES: usize = 600;
const MAX_EVENTS: usize = 48;
const ARENA: u64 = 0x50_0000_0000;

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
/// A made-up 64-bit value: mostly pointers into the arena and small numbers, some floats and noise.
fn value(h: u64) -> u64 {
    let r = mix(h);
    match r & 15 {
        0..=9 => ARENA + ((r >> 8) & 0x3ff_fff0),
        10 => (r >> 8) & 0x3f,
        11 => ((r >> 8) & 0x1ff) | if r & 16 != 0 { 0 } else { 0xffff_ffff_ffff_fe00 },
        12 => u64::from(((((r >> 8) & 0xffff) as f32 - 32768.0) / 256.0).to_bits()) * 0x1_0000_0001,
        13 => ((((r >> 8) & 0xffff) as f64 - 32768.0) / 256.0).to_bits(),
        14 => 0,
        _ => mix(r),
    }
}

struct World {
    seed: u64,
    modules: Vec<(u64, Vec<u8>)>,
    pages: Vec<u64>,
    events: Vec<(u64, u64)>, // (what, state)
    ticks: u64,
    saved_sp: u64,
    why: u32, // why the run was cut: 1 time, 2 pages, 3 outside, 4 events, 5 trap
    running: bool,
    flag_noise: u64,
}
static mut WORLD: *mut World = std::ptr::null_mut();
#[allow(static_mut_refs)]
fn world() -> &'static mut World {
    unsafe { &mut *WORLD }
}

fn fill(w: &World, page: u64, out: &mut [u8]) {
    for (base, image) in &w.modules {
        if page >= *base && page < base + image.len() as u64 {
            let at = (page - base) as usize;
            let n = image.len().saturating_sub(at).min(PAGE as usize);
            out[..n].copy_from_slice(&image[at..at + n]);
            out[n..].fill(0);
            return;
        }
    }
    for (i, c) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        *c = value(w.seed ^ (page + i as u64 * 8)).to_le_bytes();
    }
}

fn cut_from_handler(ctx: *mut c_void, why: u32) {
    let w = world();
    w.why = why;
    w.running = false;
    unsafe {
        let gregs = (ctx as *mut u64).add(5);
        *gregs.add(15) = w.saved_sp;
        *gregs.add(16) = liftdiff_cut as *const () as u64;
        // the alarm signal is masked only while its handler runs; nothing else to restore
    }
}

extern "C" fn on_signal(sig: c_int, info: *mut c_void, ctx: *mut c_void) {
    let w = world();
    if !w.running {
        if sig == 14 {
            return;
        }
        let at = unsafe { *(info as *const u64).add(2) };
        eprintln!("liftdiff: signal {sig} at {at:#x} outside a run");
        std::process::exit(3);
    }
    if sig == 14 {
        return cut_from_handler(ctx, 1);
    }
    if sig != 11 && sig != 7 {
        return cut_from_handler(ctx, 5);
    }
    let at = unsafe { *(info as *const u64).add(2) };
    let page = at & !(PAGE - 1);
    if !(0x10000..0x100_0000_0000).contains(&page) {
        return cut_from_handler(ctx, 3);
    }
    if w.pages.len() >= MAX_PAGES {
        return cut_from_handler(ctx, 2);
    }
    const FIXED_NOREPLACE_ANON_PRIVATE: c_int = 0x10_0000 | 0x20 | 0x02;
    let p = unsafe { mmap(page as *mut c_void, PAGE as usize, 3, FIXED_NOREPLACE_ANON_PRIVATE, -1, 0) };
    if p as u64 != page {
        return cut_from_handler(ctx, 3);
    }
    w.pages.push(page);
    fill(w, page, unsafe { std::slice::from_raw_parts_mut(page as *mut u8, PAGE as usize) });
}

/// Cut the run from inside a host function: a trap the handler turns into the same exit.
fn cut_here(why: u32) -> ! {
    let w = world();
    w.why = why;
    w.running = false;
    unsafe {
        std::arch::asm!("mov rsp, {sp}", "jmp {cut}", sp = in(reg) w.saved_sp, cut = sym liftdiff_cut, options(noreturn))
    }
}

fn state(c: &Cpu) -> u64 {
    let mut h = 0u64;
    let mut add = |v: u64| h = mix(h ^ v).wrapping_add(0x9E37_79B9_7F4A_7C15);
    c.x[..31].iter().for_each(|v| add(*v));
    [c.sp, c.pc, c.tpidr, c.tpidrro, c.fpcr, c.fpsr].iter().for_each(|v| add(*v));
    c.v.iter().flatten().for_each(|v| add(*v));
    h
}
fn event(what: u64, state: u64) {
    let w = world();
    if w.events.len() >= MAX_EVENTS {
        cut_here(4);
    }
    w.events.push((what, state));
}
/// What a callee may leave behind: x0-x18, v0-v7, v16-v31 and the flags.
fn clobber(c: &mut Cpu) {
    let w = world();
    let h = mix(w.seed ^ (w.events.len() as u64) << 32 ^ c.pc);
    for (i, x) in c.x.iter_mut().enumerate().take(18) {
        *x = value(h ^ (i as u64 + 1) << 20);
    }
    for i in (0..8).chain(16..32) {
        c.v[i] = [value(h ^ (i as u64 + 40) << 20), if i & 1 == 0 { 0 } else { value(h ^ (i as u64 + 80) << 20) }];
    }
    c.nzcv = (mix(h ^ 77 ^ w.flag_noise) & 15) << 28;
}

#[no_mangle]
pub static g_fnprof: AtomicI32 = AtomicI32::new(0);
#[no_mangle]
pub extern "C" fn fnprof_hit(_: u64, _: u64, _: u64) {}
#[no_mangle]
pub extern "C" fn rt_dispatch(c: &mut Cpu) {
    event(1, state(c));
    clobber(c);
}
#[no_mangle]
pub extern "C" fn rt_svc(c: &mut Cpu, imm: u32, pc: u64) {
    event(2 ^ (u64::from(imm) << 8) ^ (pc << 24), state(c));
    clobber(c);
}
#[no_mangle]
pub extern "C" fn rt_hook(c: &mut Cpu, site: u64) -> c_int {
    event(3 ^ (site << 8), state(c));
    (mix(site ^ world().seed) & 1) as c_int
}
#[no_mangle]
pub extern "C" fn rt_udf(c: &mut Cpu, pc: u64) -> ! {
    event(4 ^ (pc << 8), state(c));
    cut_here(5)
}
#[no_mangle]
pub extern "C" fn rt_brk(c: &mut Cpu, imm: u32, pc: u64) -> ! {
    event(5 ^ (u64::from(imm) << 8) ^ (pc << 24), state(c));
    cut_here(5)
}
#[no_mangle]
pub extern "C" fn rt_ticks() -> u64 {
    let w = world();
    w.ticks += 1000;
    w.ticks
}
macro_rules! host {
    ($($id:literal $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)*) => {$(
        #[no_mangle]
        pub extern "C" fn $name($($a: $t),*) $(-> $r)? {
            let h = $id as u64;
            $( let h = mix(h ^ Word::word($a)); )*
            event($id, h);
            Made::made(h)
        }
    )*};
}
trait Word {
    fn word(self) -> u64;
}
impl Word for u64 {
    fn word(self) -> u64 {
        self
    }
}
impl Word for c_int {
    fn word(self) -> u64 {
        self as u32 as u64
    }
}
impl Word for f32 {
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
}
trait Made {
    fn made(h: u64) -> Self;
}
impl Made for () {
    fn made(_: u64) {}
}
impl Made for u64 {
    fn made(h: u64) -> u64 {
        value(h)
    }
}
impl Made for c_int {
    fn made(h: u64) -> c_int {
        (h & 3) as c_int
    }
}
impl Made for f32 {
    fn made(h: u64) -> f32 {
        (h & 0xffff) as f32 / 256.0
    }
}
host! {
    10 rt_frame_interval_avg(a: f32) -> f32;
    11 rt_frame_timestep(a: f32) -> f32;
    12 rt_frame_period(a: f32) -> f32;
    13 rt_g3d_cull_aspect(a: f32) -> f32;
    14 rt_actor_cull_aspect(a: f32) -> f32;
    15 rt_sound_list_first(a: u64, b: u64) -> u64;
    16 rt_sound_list_next(a: u64, b: u64) -> u64;
    17 rt_sound_info_append_check(a: u64, b: u64, c: u64);
    18 rt_sound_player_seen(a: u64);
    19 rt_sound_player_gain(a: u64) -> f32;
    20 rt_battle_music_level(a: c_int, b: u64) -> c_int;
    21 rt_ss_invincible() -> c_int;
    22 rt_ss_move_speed() -> f32;
    23 rt_ss_run_speed() -> f32;
    24 rt_ss_beetle() -> c_int;
    25 rt_ss_hit_range() -> c_int;
    26 rt_ss_game_speed() -> f32;
}

struct Outcome {
    cut: u32,
    cpu: Cpu,
    events: Vec<(u64, u64)>,
    written: Vec<(u64, Box<[u8]>)>,
}

fn run(f: GuestFn, start: &Cpu, noise: u64) -> Outcome {
    let w = world();
    (w.why, w.ticks, w.flag_noise) = (0, 0, noise);
    w.events.clear();
    let mut cpu = Box::new(start.clone());
    let timer = |usec: i64| unsafe { setitimer(0, &[0, 0, 0, usec], std::ptr::null_mut()) };
    timer(20_000);
    w.running = true;
    unsafe { liftdiff_guarded(f, &mut *cpu, &mut w.saved_sp) };
    w.running = false;
    timer(0);
    let mut fresh = [0u8; PAGE as usize];
    let mut written = Vec::new();
    for page in std::mem::take(&mut w.pages) {
        let now = unsafe { std::slice::from_raw_parts(page as *const u8, PAGE as usize) };
        fill(w, page, &mut fresh);
        if now != fresh {
            written.push((page, now.into()));
        }
        unsafe { munmap(page as *mut c_void, PAGE as usize) };
    }
    written.sort_unstable_by_key(|(p, _)| *p);
    Outcome { cut: w.why, cpu: *cpu, events: w.events.clone(), written }
}

fn start_state(seed: u64, entry: u64) -> Cpu {
    let h = mix(seed ^ entry);
    let mut c: Cpu = unsafe { std::mem::zeroed() };
    for (i, x) in c.x.iter_mut().enumerate().take(31) {
        *x = value(h ^ (i as u64) << 8);
    }
    c.sp = ARENA + 0x800_0000 + ((h & 0xffff) << 4);
    c.x[30] = 0x70_0000_1000;
    c.nzcv = (h >> 20 & 15) << 28;
    c.tpidrro = ARENA + 0x900_0000;
    c.tpidr = ARENA + 0x910_0000;
    c.excl_addr = !0;
    c.excl_pair_addr = !0;
    for (i, v) in c.v.iter_mut().enumerate() {
        *v = [value(h ^ (i as u64 + 1) << 40), value(h ^ (i as u64 + 1) << 48)];
    }
    c
}

/// The first difference the game could see, if any.
fn difference(a: &Outcome, b: &Outcome) -> Option<String> {
    for (i, (x, y)) in a.events.iter().zip(&b.events).enumerate() {
        if x != y {
            let kind = if x.0 == y.0 { "state" } else { "kind" };
            return Some(format!("call out #{i}: {kind} differs ({:#x} / {:#x})", x.0, y.0));
        }
    }
    // A run cut off by the clock or by an address nothing can be put at stops at no particular instruction (a load
    // nobody needs may be gone from one library): only the calls both reached count.
    if [a.cut, b.cut].iter().any(|c| (1..=3).contains(c)) {
        return None;
    }
    if a.events.len() != b.events.len() || a.cut != b.cut {
        return Some(format!("{} / {} calls out, cut {} / {}", a.events.len(), b.events.len(), a.cut, b.cut));
    }
    if a.cut != 0 {
        return None;
    }
    for i in 0..31 {
        if a.cpu.x[i] != b.cpu.x[i] {
            return Some(format!("x{i}: {:#x} / {:#x}", a.cpu.x[i], b.cpu.x[i]));
        }
    }
    for i in 0..32 {
        if a.cpu.v[i] != b.cpu.v[i] {
            return Some(format!("v{i}: {:x?} / {:x?}", a.cpu.v[i], b.cpu.v[i]));
        }
    }
    let rest = |c: &Cpu| [c.sp, c.pc, c.tpidr, c.tpidrro, c.excl_addr, c.excl_val, c.fpcr, c.fpsr];
    if rest(&a.cpu) != rest(&b.cpu) {
        return Some(format!("sp, pc or a system register: {:x?} / {:x?}", rest(&a.cpu), rest(&b.cpu)));
    }
    if a.written != b.written {
        for (x, y) in a.written.iter().zip(&b.written) {
            if x.0 != y.0 {
                break;
            }
            if let Some(at) = x.1.iter().zip(&y.1).position(|(p, q)| p != q) {
                return Some(format!("memory at {:#x}: {:#x} / {:#x}", x.0 + at as u64, x.1[at], y.1[at]));
            }
        }
        return Some("different pages written".into());
    }
    None
}

fn load(path: &str) -> &'static Tables {
    // (the game library takes fma and its like from the app, which links libm)
    let m = unsafe { dlopen(c"libm.so.6".as_ptr(), 0x102) }; // RTLD_NOW | RTLD_GLOBAL
    assert!(!m.is_null(), "libm");
    let c = CString::new(path).unwrap();
    let h = unsafe { dlopen(c.as_ptr(), 2) }; // RTLD_NOW | RTLD_LOCAL
    assert!(!h.is_null(), "{}", unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy());
    let f = unsafe { dlsym(h, c"skywardgame_tables".as_ptr()) };
    assert!(!f.is_null(), "{path}: not a game code library");
    let f: extern "C" fn() -> &'static Tables = unsafe { std::mem::transmute(f) };
    f()
}
fn functions(t: &Tables) -> Vec<(u64, GuestFn)> {
    let mut out = Vec::new();
    for (a, f, n) in [
        (t.main_addrs, t.main_fns, t.main_count),
        (t.sdk_addrs, t.sdk_fns, t.sdk_count),
        (t.sub0_addrs, t.sub0_fns, t.sub0_count),
        (t.sub1_addrs, t.sub1_fns, t.sub1_count),
    ] {
        for i in 0..unsafe { *n } as usize {
            out.push(unsafe { (*a.add(i), *f.add(i)) });
        }
    }
    out
}

#[no_mangle]
pub extern "C" fn liftdiff_run() -> c_int {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |name: &str| -> Option<String> {
        let i = args.iter().position(|a| a == name)?;
        args.remove(i);
        Some(args.remove(i))
    };
    let seeds: u64 = take("--seeds").map_or(4, |s| s.parse().expect("--seeds"));
    let only = take("--only").map(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).expect("--only"));
    let shard: Option<(usize, usize)> =
        take("--shard").map(|s| s.split_once('/').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())).unwrap());
    let flags = args.iter().position(|a| a == "--flags").map(|i| args.remove(i)).is_some();
    let [old, new, exefs] = &args[..] else {
        eprintln!("liftdiff <old library> <new library> <exefs folder> [--seeds N] [--only <hex address>] [--flags]");
        return 2;
    };
    if shard.is_none() && only.is_none() {
        return all_shards();
    }
    let modules = [
        ("main", 0x70_0000_0000u64),
        ("sdk", 0x70_4000_0000),
        ("subsdk0", 0x70_2D03_3000),
        ("subsdk1", 0x70_2D9F_B000),
    ];
    let modules = modules
        .iter()
        .filter_map(|(n, base)| Some((*base, NsoImage::load(&Path::new(exefs).join(n), n, *base).ok()?.image)))
        .collect();
    let w = World {
        seed: 0,
        modules,
        pages: Vec::with_capacity(MAX_PAGES),
        events: Vec::with_capacity(MAX_EVENTS),
        ticks: 0,
        saved_sp: 0,
        why: 0,
        running: false,
        flag_noise: 0,
    };
    unsafe {
        WORLD = Box::into_raw(Box::new(w));
        let stack = vec![0u8; 256 << 10].leak();
        sigaltstack(&StackT { sp: stack.as_mut_ptr().cast(), flags: 0, size: stack.len() }, std::ptr::null_mut());
        // SA_SIGINFO | SA_ONSTACK | SA_NODEFER: a cut run never returns from the handler's frame
        let act = SigAction {
            handler: on_signal as *const () as usize,
            mask: [0; 16],
            flags: 4 | 0x0800_0000 | 0x4000_0000,
            restorer: 0,
        };
        for sig in [11, 7, 8, 4, 5, 14] {
            sigaction(sig, &act, std::ptr::null_mut());
        }
    }
    let (old, new) = (functions(load(old)), functions(load(new)));
    assert!(old.iter().map(|f| f.0).eq(new.iter().map(|f| f.0)), "the libraries hold different functions");
    let (mut compared, mut whole, mut bad) = (0u64, 0u64, 0u64);
    for (i, (a, b)) in old.iter().zip(&new).enumerate() {
        if shard.is_some_and(|(k, n)| i % n != k) || only.is_some_and(|o| o != a.0) {
            continue;
        }
        compared += 1;
        let mut finished = false;
        for seed in 1..=seeds {
            world().seed = mix(seed);
            let start = start_state(world().seed, a.0);
            let mut other = start.clone();
            if flags {
                other.nzcv ^= 15 << 28;
            }
            let x = run(a.1, &start, 0);
            let y = run(b.1, &other, u64::from(flags));
            finished |= x.cut == 0 && y.cut == 0;
            if let Some(d) = difference(&x, &y) {
                // (a function that keeps a count of its own in the library, or a clock: not a difference if it isn't
                // the same with itself)
                let steady = (0..3).all(|_| {
                    difference(&x, &run(a.1, &start, 0)).is_none()
                        && difference(&x, &run(b.1, &other, u64::from(flags))).is_some()
                });
                if !steady {
                    continue;
                }
                println!("DIFF {:#x} seed {seed}: {d}", a.0);
                bad += 1;
                break;
            }
        }
        whole += u64::from(finished);
    }
    println!("SHARD {compared} {whole} {bad}");
    (bad > 0) as c_int
}

/// One process per processor (the signal handling is per process), the results added up.
fn all_shards() -> c_int {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get());
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..n)
        .map(|k| {
            std::process::Command::new(&exe)
                .args(std::env::args().skip(1))
                .args(["--shard", &format!("{k}/{n}")])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("start a shard")
        })
        .collect();
    let (mut sum, mut dead) = ([0u64; 3], 0);
    for c in children {
        let out = c.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let mut done = false;
        for l in text.lines() {
            if let Some(s) = l.strip_prefix("SHARD ") {
                done = true;
                s.split(' ').zip(&mut sum).for_each(|(v, t)| *t += v.parse::<u64>().unwrap());
            } else {
                println!("{l}");
            }
        }
        dead += !done as u32;
    }
    println!("{} functions compared ({} of them to the end), {} differ", sum[0], sum[1], sum[2]);
    if dead > 0 {
        println!("{dead} of {n} shards died");
    }
    (sum[2] > 0 || dead > 0) as c_int
}

const _: () = assert!(std::mem::size_of::<Cpu>() == 1024);
#[allow(dead_code)]
fn unused() {
    g_fnprof.load(Ordering::Relaxed);
}
