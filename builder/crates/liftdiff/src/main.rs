//! liftdiff <old library> <new library> <exefs folder> [--seeds N] [--only <hex address>]: see lib.rs.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    use std::ffi::{c_char, c_int, c_void, CString};
    extern "C" {
        fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    let lib = std::env::current_exe().unwrap().with_file_name("libliftdiff.so");
    let path = CString::new(lib.to_string_lossy().as_bytes()).unwrap();
    let h = unsafe { dlopen(path.as_ptr(), 0x102) }; // RTLD_NOW | RTLD_GLOBAL
    assert!(!h.is_null(), "can't load {}", lib.display());
    let run: extern "C" fn() -> c_int = unsafe { std::mem::transmute(dlsym(h, c"liftdiff_run".as_ptr())) };
    std::process::exit(run());
}
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("liftdiff runs on x86-64 Linux only");
    std::process::exit(2);
}
