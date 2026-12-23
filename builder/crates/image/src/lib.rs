//! NSO0 loader mirroring `tools/nso.py`: segment table, LZ4 block
//! decompression, MOD0/dynamic parsing, dynsyms and relocations.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

#[derive(Debug)]
pub struct Sym {
    pub name: String,
    pub info: u8,
    pub shndx: u16,
    pub value: u64,
    pub size: u64,
}

#[derive(Debug)]
pub struct Reloc {
    pub offset: u64,
    pub typ: u32,
    pub sym: u32,
    pub addend: i64,
}

#[derive(Debug)]
pub struct NsoImage {
    pub name: String,
    pub base: u64,
    pub build_id: String,
    pub text: (u32, u32),
    pub image: Vec<u8>,
    pub syms: Vec<Sym>,
    pub relocs: Vec<Reloc>,
}

#[derive(Debug)]
pub enum NsoError {
    Io(std::io::Error),
    BadMagic,
    Truncated(String),
    BadMod0,
    MissingTag(u64),
    Decompress(lz4_flex::block::DecompressError),
    /// A header-controlled allocation request was refused before
    /// any resize: either it exceeds [`MAX_IMAGE_SIZE`] or the
    /// reserve itself failed. Carries the requested byte size.
    AllocTooLarge(usize),
    /// An LZ4 segment decompressed to a different length than
    /// the header's declared decompressed (memory) size for
    /// that segment (`tools/nso.py:22-23` passes that declared
    /// size as the expected `uncompressed_size`; a mismatch is
    /// a decompression failure, not a truncation).
    SizeMismatch {
        segment: usize,
        declared: usize,
        actual: usize,
    },
}

impl fmt::Display for NsoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NsoError::Io(e) => write!(f, "i/o error: {e}"),
            NsoError::BadMagic => write!(f, "bad NSO0 magic"),
            NsoError::Truncated(what) => write!(f, "truncated NSO: {what}"),
            NsoError::BadMod0 => write!(f, "bad MOD0 header"),
            NsoError::MissingTag(tag) => write!(f, "missing dynamic tag {tag}"),
            NsoError::Decompress(e) => write!(f, "lz4 decompression failed: {e}"),
            NsoError::AllocTooLarge(size) => {
                write!(f, "allocation too large: {size} bytes refused")
            }
            NsoError::SizeMismatch { segment, declared, actual } => {
                write!(f, "segment {segment} decompressed size {actual} != header declared {declared}")
            }
        }
    }
}

impl std::error::Error for NsoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NsoError::Io(e) => Some(e),
            NsoError::Decompress(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for NsoError {
    fn from(e: std::io::Error) -> Self {
        NsoError::Io(e)
    }
}

impl From<lz4_flex::block::DecompressError> for NsoError {
    fn from(e: lz4_flex::block::DecompressError) -> Self {
        NsoError::Decompress(e)
    }
}

// Dynamic tags, as in tools/nso.py.
const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_JMPREL: u64 = 23;

/// Ceiling for any single header-controlled allocation (the
/// whole guest image, or one segment's decompression buffer).
/// Real NSO module images are tens of MiB; 1 GiB is an
/// order-of-magnitude headroom above that, and refusing above
/// it deterministically avoids depending on allocator failure
/// (which Linux overcommit may not deliver for a crafted
/// multi-GiB `vec![0; size]` request).
const MAX_IMAGE_SIZE: usize = 1 << 30;

/// Allocate a zeroed buffer of `size` bytes without ever
/// aborting on a crafted header size: sizes above
/// [`MAX_IMAGE_SIZE`] and reserve failures both map to
/// [`NsoError::AllocTooLarge`] before any resize.
fn checked_vec_zeroed(size: usize) -> Result<Vec<u8>, NsoError> {
    if size > MAX_IMAGE_SIZE {
        return Err(NsoError::AllocTooLarge(size));
    }
    let mut buf: Vec<u8> = Vec::new();
    buf.try_reserve_exact(size).map_err(|_| NsoError::AllocTooLarge(size))?;
    buf.resize(size, 0);
    Ok(buf)
}

fn bytes_at<'a>(buf: &'a [u8], off: usize, len: usize, what: &str) -> Result<&'a [u8], NsoError> {
    let end = off.checked_add(len).ok_or_else(|| NsoError::Truncated(what.to_string()))?;
    buf.get(off..end).ok_or_else(|| NsoError::Truncated(what.to_string()))
}

fn u16_at(buf: &[u8], off: usize) -> Result<u16, NsoError> {
    let b = bytes_at(buf, off, 2, "u16 read out of bounds")?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(buf: &[u8], off: usize) -> Result<u32, NsoError> {
    let b = bytes_at(buf, off, 4, "u32 read out of bounds")?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn i32_at(buf: &[u8], off: usize) -> Result<i32, NsoError> {
    Ok(u32_at(buf, off)? as i32)
}

fn u64_at(buf: &[u8], off: usize) -> Result<u64, NsoError> {
    let b = bytes_at(buf, off, 8, "u64 read out of bounds")?;
    Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn cstr(image: &[u8], off: usize) -> Result<String, NsoError> {
    let tail = image.get(off..).ok_or_else(|| NsoError::Truncated("string offset out of bounds".to_string()))?;
    let end =
        tail.iter().position(|&b| b == 0).ok_or_else(|| NsoError::Truncated("unterminated string".to_string()))?;
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}

impl NsoImage {
    pub fn load(path: &Path, name: &str, base: u64) -> Result<Self, NsoError> {
        let raw = std::fs::read(path)?;
        if raw.len() < 0x6C {
            return Err(NsoError::Truncated("NSO header".to_string()));
        }
        if &raw[0..4] != b"NSO0" {
            return Err(NsoError::BadMagic);
        }
        let flags = u32_at(&raw, 0xC)?;
        let mut build_end = 0x20;
        while build_end > 0 && raw[0x40 + build_end - 1] == 0 {
            build_end -= 1;
        }
        let build_id: String = raw[0x40..0x40 + build_end].iter().map(|b| format!("{b:02x}")).collect();

        let mut segs: Vec<(u32, Vec<u8>)> = Vec::with_capacity(3);
        for i in 0..3usize {
            let hdr = 0x10 + i * 0x10;
            let file_off = u32_at(&raw, hdr)? as usize;
            let mem_off = u32_at(&raw, hdr + 4)?;
            let dec_size = u32_at(&raw, hdr + 8)? as usize;
            let comp_size = u32_at(&raw, 0x60 + i * 4)? as usize;
            let mut data = bytes_at(&raw, file_off, comp_size, "segment file range")?.to_vec();
            if flags & (1 << i) != 0 {
                // dec_size is the segment's declared decompressed
                // (memory) size: tools/nso.py:22-23 passes it as
                // the expected uncompressed size and runtime
                // loader.c decompresses into exactly that span
                // (got == seg size or fatal). Validate the
                // declared range and allocate through the checked
                // path BEFORE decompressing into it.
                (mem_off as usize).checked_add(dec_size).ok_or(NsoError::AllocTooLarge(dec_size))?;
                let mut buf = checked_vec_zeroed(dec_size)?;
                let written = lz4_flex::block::decompress_into(&data, &mut buf)?;
                if written != dec_size {
                    return Err(NsoError::SizeMismatch { segment: i, declared: dec_size, actual: written });
                }
                data = buf;
            }
            segs.push((mem_off, data));
        }

        let bss_size = u32_at(&raw, 0x3C)? as usize;
        let text = (segs[0].0, segs[0].1.len() as u32);
        // Checked sizing chain: every header-controlled sum is
        // checked_add, and the allocation itself goes through
        // checked_vec_zeroed (cap + try_reserve_exact) so a
        // crafted bss_size/segment size is a typed error, never
        // an aborting vec![0; size].
        let seg_end =
            (segs[2].0 as usize).checked_add(segs[2].1.len()).ok_or(NsoError::AllocTooLarge(segs[2].1.len()))?;
        let end = seg_end.checked_add(bss_size).ok_or(NsoError::AllocTooLarge(bss_size))?;
        let size = end.checked_add(0xFFF).ok_or(NsoError::AllocTooLarge(end))? & !0xFFF;
        let mut image = checked_vec_zeroed(size)?;
        for (off, data) in &segs {
            let start = *off as usize;
            let stop = start
                .checked_add(data.len())
                .ok_or_else(|| NsoError::Truncated("segment exceeds image".to_string()))?;
            let slot =
                image.get_mut(start..stop).ok_or_else(|| NsoError::Truncated("segment exceeds image".to_string()))?;
            slot.copy_from_slice(data);
        }

        let (syms, relocs) = parse_mod0(&image)?;
        Ok(NsoImage { name: name.to_string(), base, build_id, text, image, syms, relocs })
    }

    /// Instruction word at a guest address (`base` + image offset).
    /// Panics if the address is outside the loaded image.
    pub fn word(&self, guest_addr: u64) -> u32 {
        let rel = guest_addr.checked_sub(self.base).expect("guest address below module base");
        let off = usize::try_from(rel).expect("guest offset does not fit usize");
        let b = &self.image[off..off + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
}

fn parse_mod0(image: &[u8]) -> Result<(Vec<Sym>, Vec<Reloc>), NsoError> {
    let mod0 = u32_at(image, 4)? as usize;
    if bytes_at(image, mod0, 4, "MOD0 magic")? != b"MOD0" {
        return Err(NsoError::BadMod0);
    }
    let rel = |i: usize| -> Result<usize, NsoError> {
        let v = i32_at(image, mod0 + 4 + i * 4)? as i64;
        usize::try_from(mod0 as i64 + v).map_err(|_| NsoError::BadMod0)
    };
    let dynamic = rel(0)?;
    // Parsed for parity with tools/nso.py; only `dynamic` is used below.
    let _bss_start = rel(1)?;
    let _bss_end = rel(2)?;
    let _eh_start = rel(3)?;
    let _eh_end = rel(4)?;
    let _module_obj = rel(5)?;

    let mut dyn_tags: HashMap<u64, u64> = HashMap::new();
    let mut off = dynamic;
    loop {
        let tag = u64_at(image, off)?;
        let val = u64_at(image, off + 8)?;
        off += 16;
        if tag == DT_NULL {
            break;
        }
        dyn_tags.entry(tag).or_insert(val);
    }

    let strtab = dyn_tags.get(&DT_STRTAB).copied().unwrap_or(0) as usize;

    let mut syms = Vec::new();
    if let (Some(hash), Some(symtab)) = (dyn_tags.get(&DT_HASH).copied(), dyn_tags.get(&DT_SYMTAB).copied()) {
        let nchain = u32_at(image, hash as usize + 4)? as usize;
        for i in 0..nchain {
            let o = symtab as usize + i * 24;
            let name_off = u32_at(image, o)? as usize;
            let info = bytes_at(image, o + 4, 1, "symtab info")?[0];
            let shndx = u16_at(image, o + 6)?;
            let value = u64_at(image, o + 8)?;
            let size = u64_at(image, o + 16)?;
            let name_at =
                strtab.checked_add(name_off).ok_or_else(|| NsoError::Truncated("symtab name offset".to_string()))?;
            syms.push(Sym { name: cstr(image, name_at)?, info, shndx, value, size });
        }
    }

    let mut relocs = Vec::new();
    for &(base_tag, size_tag) in &[(DT_RELA, DT_RELASZ), (DT_JMPREL, DT_PLTRELSZ)] {
        if let Some(base) = dyn_tags.get(&base_tag).copied() {
            let size = dyn_tags.get(&size_tag).copied().ok_or(NsoError::MissingTag(size_tag))?;
            let base = base as usize;
            for i in 0..(size / 24) as usize {
                let at = base + i * 24;
                let r_off = u64_at(image, at)?;
                let r_info = u64_at(image, at + 8)?;
                let r_add = u64_at(image, at + 16)? as i64;
                relocs.push(Reloc {
                    offset: r_off,
                    typ: (r_info & 0xFFFF_FFFF) as u32,
                    sym: (r_info >> 32) as u32,
                    addend: r_add,
                });
            }
        }
    }
    Ok((syms, relocs))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_OFF: u64 = 0x0000;
    const TEXT_SIZE: u64 = 0x0200;
    const RODATA_OFF: u64 = 0x0200;
    const RODATA_SIZE: u64 = 0x0200;
    const DATA_OFF: u64 = 0x0400;
    const DATA_SIZE: u64 = 0x0800;
    const BSS_SIZE: u64 = 0x0100;
    const HEADER_SIZE: u64 = 0x0100;
    const MOD0_ADDR: u64 = 0x0080;
    const DYNAMIC_ADDR: u64 = 0x0400;
    const BSS_START: u64 = DATA_OFF + DATA_SIZE;
    const BSS_END: u64 = BSS_START + BSS_SIZE;
    const EH_START: u64 = 0x0100;
    const EH_END: u64 = 0x0100;
    const MODULE_OBJ: u64 = 0x0100;
    const HASH_ADDR: u64 = 0x0460;
    const STRTAB_ADDR: u64 = 0x0468;
    const SYMTAB_ADDR: u64 = 0x0480;
    const RELA_ADDR: u64 = 0x04C0;
    const BUILD_ID: &[u8] = b"skyward-image-parity-fixture0000";
    const SYM_VALUE: u64 = 0x120;
    const SYM_SIZE: u64 = 0x24;
    const RELA_OFFSET: u64 = 0x0500;
    const RELA_TYPE: u64 = 1027;
    const RELA_ADDEND: i64 = 0x120;

    fn put_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn synthetic_nso() -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        put_u32(&mut image, 4, MOD0_ADDR as u32);
        image[MOD0_ADDR as usize..MOD0_ADDR as usize + 4].copy_from_slice(b"MOD0");
        let targets = [DYNAMIC_ADDR, BSS_START, BSS_END, EH_START, EH_END, MODULE_OBJ];
        for (i, target) in targets.iter().enumerate() {
            let rel = (*target as i64 - MOD0_ADDR as i64) as i32;
            put_u32(&mut image, MOD0_ADDR as usize + 4 + i * 4, rel as u32);
        }
        // Dynamic table: STRTAB, HASH, SYMTAB, RELA, RELASZ, NULL.
        let dynamic: [(u64, u64); 6] =
            [(5, STRTAB_ADDR), (4, HASH_ADDR), (6, SYMTAB_ADDR), (7, RELA_ADDR), (8, 24), (0, 0)];
        for (i, (tag, val)) in dynamic.iter().enumerate() {
            put_u64(&mut image, DYNAMIC_ADDR as usize + i * 16, *tag);
            put_u64(&mut image, DYNAMIC_ADDR as usize + i * 16 + 8, *val);
        }
        put_u32(&mut image, HASH_ADDR as usize, 0);
        put_u32(&mut image, HASH_ADDR as usize + 4, 2); // nchain
        let strtab: &[u8] = b"\0test_func\0";
        image[STRTAB_ADDR as usize..STRTAB_ADDR as usize + strtab.len()].copy_from_slice(strtab);
        let sym = SYMTAB_ADDR as usize + 24; // entry 1; entry 0 stays zero
        put_u32(&mut image, sym, 1);
        image[sym + 4] = 0x12;
        image[sym + 5] = 0;
        put_u16(&mut image, sym + 6, 1);
        put_u64(&mut image, sym + 8, SYM_VALUE);
        put_u64(&mut image, sym + 16, SYM_SIZE);
        put_u64(&mut image, RELA_ADDR as usize, RELA_OFFSET);
        put_u64(&mut image, RELA_ADDR as usize + 8, RELA_TYPE);
        put_u64(&mut image, RELA_ADDR as usize + 16, RELA_ADDEND as u64);

        let segments = [
            (HEADER_SIZE, TEXT_OFF, TEXT_SIZE),
            (HEADER_SIZE + TEXT_SIZE, RODATA_OFF, RODATA_SIZE),
            (HEADER_SIZE + TEXT_SIZE + RODATA_SIZE, DATA_OFF, DATA_SIZE),
        ];
        let mut raw = vec![0u8; (HEADER_SIZE + TEXT_SIZE + RODATA_SIZE + DATA_SIZE) as usize];
        raw[0..4].copy_from_slice(b"NSO0");
        for (i, &(file_off, mem_off, size)) in segments.iter().enumerate() {
            let hdr = 0x10 + i * 0x10;
            put_u32(&mut raw, hdr, file_off as u32);
            put_u32(&mut raw, hdr + 4, mem_off as u32);
            put_u32(&mut raw, hdr + 8, size as u32);
            put_u32(&mut raw, hdr + 12, 0);
            put_u32(&mut raw, 0x60 + i * 4, size as u32);
            let (f, m, s) = (file_off as usize, mem_off as usize, size as usize);
            raw[f..f + s].copy_from_slice(&image[m..m + s]);
        }
        put_u32(&mut raw, 0xC, 0); // flags: uncompressed
        put_u32(&mut raw, 0x3C, BSS_SIZE as u32);
        raw[0x40..0x60].copy_from_slice(BUILD_ID);
        raw
    }

    fn load_patched(patch: impl Fn(&mut Vec<u8>), suffix: &str) -> Result<NsoImage, NsoError> {
        let mut raw = synthetic_nso();
        patch(&mut raw);
        let path = std::env::temp_dir().join(format!("skyward-image-test-{}-{suffix}.nso", std::process::id()));
        std::fs::write(&path, &raw).unwrap();
        let result = NsoImage::load(&path, "test", 0x7000_0000_0000);
        let _ = std::fs::remove_file(&path);
        result
    }

    #[test]
    fn absurd_bss_size_returns_err_not_abort() {
        // Crafted header: bss_size = u32::MAX would size the image
        // vec at ~4 GiB. The loader must refuse with a typed error
        // before resizing any allocation.
        let result = load_patched(|raw| put_u32(raw, 0x3C, u32::MAX), "absurd-bss");
        assert!(
            matches!(result, Err(NsoError::AllocTooLarge(_))),
            "absurd bss_size must be AllocTooLarge, got {}",
            match &result {
                Ok(_) => "Ok(image)".to_string(),
                Err(e) => e.to_string(),
            }
        );
    }

    #[test]
    fn absurd_dec_size_returns_err_not_abort() {
        // Crafted header: text segment flagged LZ4 with
        // dec_size = u32::MAX. The loader must refuse before any
        // decompression allocation, not abort/OOM.
        let result = load_patched(
            |raw| {
                put_u32(raw, 0xC, 1); // flags: text compressed
                put_u32(raw, 0x18, u32::MAX); // seg0 dec_size
            },
            "absurd-dec",
        );
        assert!(
            matches!(result, Err(NsoError::AllocTooLarge(_))),
            "absurd dec_size must be AllocTooLarge, got {}",
            match &result {
                Ok(_) => "Ok(image)".to_string(),
                Err(e) => e.to_string(),
            }
        );
    }

    #[test]
    fn error_source_delegates_io_cause() {
        use std::error::Error as _;
        let err = NsoError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "probe cause"));
        let src = err.source().expect("Io cause must be exposed via source()");
        assert!(src.to_string().contains("probe cause"), "source mismatch: {src}");
        let plain = NsoError::BadMagic;
        assert!(plain.source().is_none(), "cause-less variants stay None");
    }

    /// The synthetic fixture with every segment LZ4-block
    /// compressed (raw block bytes, no size prefix -- the shape
    /// `tools/nso.py:22-23` feeds to `lz4.block.decompress` with
    /// `uncompressed_size=dec_size`, and what
    /// `lz4_flex::block::decompress_into` consumes). Segment
    /// file offsets/comp sizes are rewritten; memory offsets
    /// and declared decompressed sizes are unchanged.
    fn synthetic_nso_compressed() -> Vec<u8> {
        let plain = synthetic_nso();
        let mut raw = plain[..HEADER_SIZE as usize].to_vec();
        put_u32(&mut raw, 0xC, 0b111); // flags: all segments compressed
        let mut off = HEADER_SIZE;
        for i in 0..3usize {
            let hdr = 0x10 + i * 0x10;
            let file_off = u32_at(&plain, hdr).unwrap() as usize;
            let size = u32_at(&plain, hdr + 8).unwrap() as usize;
            let comp = lz4_flex::block::compress(&plain[file_off..file_off + size]);
            put_u32(&mut raw, hdr, off as u32);
            put_u32(&mut raw, 0x60 + i * 4, comp.len() as u32);
            raw.extend_from_slice(&comp);
            off += comp.len() as u64;
        }
        raw
    }

    #[test]
    fn lz4_compressed_nso_parses_identically_to_uncompressed() {
        let raw = synthetic_nso_compressed();
        // The compressed path must actually be engaged: all
        // three flag bits set in the bytes we hand the loader.
        assert_eq!(u32_at(&raw, 0xC).unwrap(), 0b111);

        let comp_path = std::env::temp_dir().join(format!("skyward-image-test-{}-lz4.nso", std::process::id()));
        std::fs::write(&comp_path, &raw).unwrap();
        let comp = NsoImage::load(&comp_path, "test", 0x7000_0000_0000).unwrap();

        let plain_path = std::env::temp_dir().join(format!("skyward-image-test-{}-plain.nso", std::process::id()));
        std::fs::write(&plain_path, synthetic_nso()).unwrap();
        let plain = NsoImage::load(&plain_path, "test", 0x7000_0000_0000).unwrap();
        let _ = std::fs::remove_file(&comp_path);
        let _ = std::fs::remove_file(&plain_path);

        // Byte-identical image and identical metadata.
        assert_eq!(comp.image, plain.image);
        assert_eq!(comp.build_id, plain.build_id);
        assert_eq!(comp.text, plain.text);
        assert_eq!(comp.text, (TEXT_OFF as u32, TEXT_SIZE as u32));
        assert_eq!(comp.syms.len(), plain.syms.len());
        for (a, b) in comp.syms.iter().zip(plain.syms.iter()) {
            assert_eq!(
                (a.name.as_str(), a.info, a.shndx, a.value, a.size),
                (b.name.as_str(), b.info, b.shndx, b.value, b.size)
            );
        }
        assert_eq!(comp.relocs.len(), plain.relocs.len());
        for (a, b) in comp.relocs.iter().zip(plain.relocs.iter()) {
            assert_eq!((a.offset, a.typ, a.sym, a.addend), (b.offset, b.typ, b.sym, b.addend));
        }
        // Spot-pin the fixture values on the compressed load too.
        assert_eq!(comp.syms[1].name, "test_func");
        assert_eq!(comp.syms[1].value, SYM_VALUE);
        assert_eq!(comp.relocs[0].offset, RELA_OFFSET);
        assert_eq!(comp.word(comp.base + 4), MOD0_ADDR as u32);
    }

    #[test]
    fn synthetic_nso_parses() {
        let path = std::env::temp_dir().join(format!("skyward-image-test-{}.nso", std::process::id()));
        std::fs::write(&path, synthetic_nso()).unwrap();
        let img = NsoImage::load(&path, "test", 0x7000_0000_0000).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(img.text, (TEXT_OFF as u32, TEXT_SIZE as u32));
        assert_eq!(img.build_id, "736b79776172642d696d6167652d7061726974792d6669787475726530303030");
        assert_eq!(img.syms.len(), 2);
        let sym = &img.syms[1];
        assert_eq!(sym.name, "test_func");
        assert_eq!(sym.info, 0x12);
        assert_eq!(sym.shndx, 1);
        assert_eq!(sym.value, SYM_VALUE);
        assert_eq!(sym.size, SYM_SIZE);
        assert_eq!(img.relocs.len(), 1);
        let reloc = &img.relocs[0];
        assert_eq!(reloc.offset, RELA_OFFSET);
        assert_eq!(reloc.typ, RELA_TYPE as u32);
        assert_eq!(reloc.sym, 0);
        assert_eq!(reloc.addend, RELA_ADDEND);
        assert_eq!(img.word(img.base + 4), MOD0_ADDR as u32);
    }
}
