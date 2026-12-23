//! The C ABI of runtime/mods/mods_json.h over [`crate::mods_json`]: `mods_json_parse`, `mods_json_get`,
//! `mods_json_has`, `mods_json_free`, with the header's `ModsJson` and `ModsJsonItem` layouts (callers keep them on
//! their stack and read `items` / `n`). The items array is allocated here and freed only by `mods_json_free`.

use core::ffi::{c_char, c_int, CStr};
use core::ptr;

use crate::mods_json::{self, Item, MAX_INPUT, PATH_CAP, VALUE_CAP};

/// `ModsJsonItem` (mods_json.h): NUL-terminated copies.
#[repr(C)]
pub struct ModsJsonItem {
    pub path: [c_char; PATH_CAP],
    pub value: [c_char; VALUE_CAP],
    pub is_string: bool,
}

/// `ModsJson` (mods_json.h).
#[repr(C)]
pub struct ModsJson {
    pub items: *mut ModsJsonItem,
    pub n: c_int,
    pub cap: c_int,
}

const _: () = assert!(core::mem::size_of::<ModsJsonItem>() == PATH_CAP + VALUE_CAP + 1);
const _: () = assert!(core::mem::align_of::<ModsJsonItem>() == 1);

fn c_item(item: &Item) -> ModsJsonItem {
    let mut out = ModsJsonItem { path: [0; PATH_CAP], value: [0; VALUE_CAP], is_string: item.is_string };
    // mods_json::Item holds at most cap - 1 bytes and no NUL, so the terminator stays
    for (d, &s) in out.path.iter_mut().zip(&item.path) {
        *d = s as c_char;
    }
    for (d, &s) in out.value.iter_mut().zip(&item.value) {
        *d = s as c_char;
    }
    out
}

/// `snprintf(err, err_size, "%s", why)`.
///
/// # Safety
/// `err` is null or writable for `err_size` bytes.
unsafe fn write_err(err: *mut c_char, err_size: usize, why: &str) {
    if err.is_null() || err_size == 0 {
        return;
    }
    let n = why.len().min(err_size - 1);
    // SAFETY: the caller's buffer holds err_size >= n + 1 bytes; `why` is a distinct Rust string.
    unsafe {
        ptr::copy_nonoverlapping(why.as_ptr().cast::<c_char>(), err, n);
        *err.add(n) = 0;
    }
}

/// `bool mods_json_parse(const char *text, size_t len, ModsJson *out, char *err, size_t err_size)`.
///
/// # Safety
/// `text` is null or readable for `len` bytes; `out` is null or writable; `err` is null or writable for `err_size`.
#[no_mangle]
pub unsafe extern "C" fn mods_json_parse(
    text: *const c_char,
    len: usize,
    out: *mut ModsJson,
    err: *mut c_char,
    err_size: usize,
) -> bool {
    // SAFETY: per this function's contract.
    unsafe {
        write_err(err, err_size, "");
        let Some(out) = out.as_mut() else { return false };
        *out = ModsJson { items: ptr::null_mut(), n: 0, cap: 0 };
        if text.is_null() || len > MAX_INPUT {
            write_err(err, err_size, "the mod list is too large");
            return false;
        }
        let text = core::slice::from_raw_parts(text.cast::<u8>(), len);
        match mods_json::parse(text) {
            Ok(items) => {
                if !items.is_empty() {
                    let boxed: Box<[ModsJsonItem]> = items.iter().map(c_item).collect();
                    let n = boxed.len() as c_int; // at most MAX_ITEMS (20000)
                    out.items = Box::into_raw(boxed).cast::<ModsJsonItem>();
                    out.n = n;
                    out.cap = n;
                }
                true
            }
            Err(why) => {
                write_err(err, err_size, why);
                false
            }
        }
    }
}

/// `const char *mods_json_get(const ModsJson *j, const char *path)`: the value of the first item with that path.
///
/// # Safety
/// `j` is null or a `ModsJson` filled by `mods_json_parse` (or zeroed); `path` is null or a C string.
#[no_mangle]
pub unsafe extern "C" fn mods_json_get(j: *const ModsJson, path: *const c_char) -> *const c_char {
    // SAFETY: per this function's contract: `items` holds `n` items when `n > 0`.
    unsafe {
        let Some(j) = j.as_ref() else { return ptr::null() };
        if path.is_null() || j.n <= 0 || j.items.is_null() {
            return ptr::null();
        }
        let want = CStr::from_ptr(path).to_bytes();
        let items = core::slice::from_raw_parts(j.items, j.n as usize);
        for it in items {
            if CStr::from_ptr(it.path.as_ptr()).to_bytes() == want {
                return it.value.as_ptr();
            }
        }
        ptr::null()
    }
}

/// `bool mods_json_has(const ModsJson *j, const char *path)`.
///
/// # Safety
/// As [`mods_json_get`].
#[no_mangle]
pub unsafe extern "C" fn mods_json_has(j: *const ModsJson, path: *const c_char) -> bool {
    // SAFETY: per this function's contract.
    unsafe { !mods_json_get(j, path).is_null() }
}

/// `void mods_json_free(ModsJson *j)`: frees the items and empties `j` (a second call does nothing).
///
/// # Safety
/// `j` is null, zeroed, or filled by `mods_json_parse` and not freed since.
#[no_mangle]
pub unsafe extern "C" fn mods_json_free(j: *mut ModsJson) {
    // SAFETY: per this function's contract: `items` came from `Box<[ModsJsonItem]>` of `cap` items.
    unsafe {
        let Some(j) = j.as_mut() else { return };
        if !j.items.is_null() && j.cap > 0 {
            drop(Box::from_raw(ptr::slice_from_raw_parts_mut(j.items, j.cap as usize)));
        }
        *j = ModsJson { items: ptr::null_mut(), n: 0, cap: 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(doc: &[u8]) -> (bool, ModsJson, String) {
        let mut j = ModsJson { items: ptr::null_mut(), n: 7, cap: 7 };
        let mut err = [1 as c_char; 64];
        // SAFETY: valid buffers of the stated sizes.
        let ok = unsafe { mods_json_parse(doc.as_ptr().cast(), doc.len(), &mut j, err.as_mut_ptr(), err.len()) };
        // SAFETY: write_err always terminates within the buffer.
        let e = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
        (ok, j, e)
    }

    #[test]
    fn parse_get_has_free() {
        let (ok, mut j, e) = parse(br#"{"a":{"b":[1,"x"]},"c":""}"#);
        assert!(ok && e.is_empty(), "{e}");
        assert_eq!(j.n, 3);
        let get = |j: &ModsJson, p: &CStr| {
            // SAFETY: j comes from mods_json_parse; p is a C string.
            let v = unsafe { mods_json_get(j, p.as_ptr()) };
            // SAFETY: a non-null result points at an item's terminated value.
            (!v.is_null()).then(|| unsafe { CStr::from_ptr(v) }.to_string_lossy().into_owned())
        };
        assert_eq!(get(&j, c"a/b[1]").as_deref(), Some("x"));
        assert_eq!(get(&j, c"c").as_deref(), Some(""));
        assert_eq!(get(&j, c"a/b").as_deref(), None);
        // SAFETY: as above.
        assert!(unsafe { mods_json_has(&j, c"a/b[0]".as_ptr()) && !mods_json_has(&j, c"zz".as_ptr()) });
        // SAFETY: j was filled by mods_json_parse; freeing twice empties then does nothing.
        unsafe {
            mods_json_free(&mut j);
            mods_json_free(&mut j);
        }
        assert!(j.items.is_null() && j.n == 0 && j.cap == 0);
    }

    #[test]
    fn errors_and_empty() {
        let (ok, j, e) = parse(b"[1,");
        assert!(!ok && j.items.is_null() && j.n == 0, "{e}");
        assert_eq!(e, "the mod list wasn't understood");
        let (ok, j, e) = parse(b"[]");
        assert!(ok && j.items.is_null() && j.n == 0 && e.is_empty());
        // a short err buffer gets the reason cut, still terminated
        let mut j = ModsJson { items: ptr::null_mut(), n: 0, cap: 0 };
        let mut err = [1 as c_char; 8];
        // SAFETY: valid buffers of the stated sizes.
        let ok = unsafe { mods_json_parse(c"x".as_ptr(), 1, &mut j, err.as_mut_ptr(), err.len()) };
        // SAFETY: terminated within the buffer.
        assert!(!ok && unsafe { CStr::from_ptr(err.as_ptr()) }.to_bytes() == b"the mod");
        // SAFETY: null text and null pointers are refused like the C does.
        unsafe {
            assert!(!mods_json_parse(ptr::null(), 0, &mut j, ptr::null_mut(), 0));
            assert!(!mods_json_parse(c"1".as_ptr(), 1, ptr::null_mut(), ptr::null_mut(), 0));
            assert!(mods_json_get(ptr::null(), c"a".as_ptr()).is_null());
            mods_json_free(ptr::null_mut());
        }
    }
}
