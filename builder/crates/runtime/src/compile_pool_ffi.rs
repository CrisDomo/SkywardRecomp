//! The C ABI of runtime/compile_pool.h over [`crate::compile_pool`].

use core::ffi::{c_char, c_int, c_void, CStr};
use core::ptr;
use std::time::Duration;

use crate::compile_pool::{Failure, Kind, Pool, Status, Work};

/// `CompilePoolOps` (compile_pool.h).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CompilePoolOps {
    pub ctx: *mut c_void,
    pub check: extern "C" fn(*mut c_void, c_int) -> c_int,
    pub start: extern "C" fn(*mut c_void, c_int) -> isize,
    pub poll: extern "C" fn(isize) -> c_int,
    pub stop: extern "C" fn(isize),
    pub keep: extern "C" fn(*mut c_void, c_int, *mut c_char, c_int) -> bool,
    pub no_memory: extern "C" fn(*mut c_void, c_int, c_int) -> bool,
    pub fewer: extern "C" fn(*mut c_void, c_int, c_int),
}
// SAFETY: compile_pool.h asks the owner for functions, and a ctx, that several threads may use at once.
unsafe impl Send for CompilePoolOps {}
// SAFETY: as above.
unsafe impl Sync for CompilePoolOps {}

const WHY: usize = 512;

/// `CompilePoolStatus` (compile_pool.h).
#[repr(C)]
pub struct CompilePoolStatus {
    pub done_bytes: u64,
    pub left: c_int,
    pub reused: c_int,
    pub compiled: c_int,
    pub error: c_int,
    pub unit: c_int,
    pub code: c_int,
    pub why: [c_char; WHY],
}

impl Work for CompilePoolOps {
    fn check(&self, unit: usize) -> Option<bool> {
        let r = (self.check)(self.ctx, unit as c_int);
        (r >= 0).then_some(r > 0)
    }
    fn start(&self, unit: usize) -> Option<isize> {
        Some((self.start)(self.ctx, unit as c_int)).filter(|p| *p != 0)
    }
    fn poll(&self, proc: isize) -> Option<i32> {
        Some((self.poll)(proc)).filter(|r| *r >= 0)
    }
    fn stop(&self, proc: isize) {
        (self.stop)(proc)
    }
    fn keep(&self, unit: usize) -> Result<(), String> {
        let mut why = [0 as c_char; WHY];
        if (self.keep)(self.ctx, unit as c_int, why.as_mut_ptr(), WHY as c_int) {
            return Ok(());
        }
        why[WHY - 1] = 0;
        // SAFETY: NUL-terminated just above.
        Err(unsafe { CStr::from_ptr(why.as_ptr()) }.to_string_lossy().into_owned())
    }
    fn no_memory(&self, unit: usize, code: i32) -> bool {
        (self.no_memory)(self.ctx, unit as c_int, code)
    }
    fn fewer(&self, unit: usize, jobs: usize) {
        (self.fewer)(self.ctx, unit as c_int, jobs as c_int)
    }
}

fn c_status(s: &Status) -> CompilePoolStatus {
    let (error, unit, code, why) = match &s.failure {
        None => (0, 0, 0, ""),
        Some(Failure::NoSource(u)) => (1, *u, 0, ""),
        Some(Failure::NoStart(u)) => (2, *u, 0, ""),
        Some(Failure::Failed(u, code)) => (3, *u, *code, ""),
        Some(Failure::NotKept(u, why)) => (4, *u, 0, why.as_str()),
    };
    let mut out = CompilePoolStatus {
        done_bytes: s.done_bytes,
        left: s.left as c_int,
        reused: s.reused as c_int,
        compiled: s.compiled as c_int,
        error,
        unit: unit as c_int,
        code,
        why: [0; WHY],
    };
    for (to, from) in out.why[..WHY - 1].iter_mut().zip(why.bytes()) {
        *to = from as c_char;
    }
    out
}

/// # Safety
/// `ops` points to a `CompilePoolOps` whose functions and ctx stay valid until `compile_pool_free`.
#[no_mangle]
pub unsafe extern "C" fn compile_pool_new(
    ops: *const CompilePoolOps,
    jobs: c_int,
    mem_budget: u64,
) -> *mut Pool<CompilePoolOps> {
    // SAFETY: the caller's.
    let ops = unsafe { *ops };
    Pool::new(ops, jobs.max(1) as usize, mem_budget).map_or(ptr::null_mut(), |p| Box::into_raw(Box::new(p)))
}

/// # Safety
/// `pool` came from `compile_pool_new` and wasn't freed.
#[no_mangle]
pub unsafe extern "C" fn compile_pool_add(
    pool: *mut Pool<CompilePoolOps>,
    kind: c_int,
    cost: u64,
    mem: u64,
    bytes: u64,
) {
    let kind = match kind {
        1 => Kind::Always,
        2 => Kind::Reuse,
        _ => Kind::Compile,
    };
    // SAFETY: the caller's.
    unsafe { &*pool }.add(kind, cost, mem, bytes);
}

/// # Safety
/// `pool` as for `compile_pool_add`; `status` can be written.
#[no_mangle]
pub unsafe extern "C" fn compile_pool_wait(pool: *mut Pool<CompilePoolOps>, ms: c_int, status: *mut CompilePoolStatus) {
    // SAFETY: the caller's.
    let s = unsafe { &*pool }.wait(Duration::from_millis(ms.max(0) as u64));
    // SAFETY: the caller's.
    unsafe { status.write(c_status(&s)) };
}

/// # Safety
/// `pool` came from `compile_pool_new` (or is NULL) and isn't used again.
#[no_mangle]
pub unsafe extern "C" fn compile_pool_free(pool: *mut Pool<CompilePoolOps>) {
    if !pool.is_null() {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(pool) });
    }
}
