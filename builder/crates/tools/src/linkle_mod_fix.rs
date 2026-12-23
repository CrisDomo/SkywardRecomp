//! Repair helper for the "Linkle of the Sky V2 feminine" romfs mod.
//!
//! The mod's `ObjectPack.arc.LZ` contains a BRRES (`oarc/Alink.arc/g3d/model.brres`)
//! whose MDL0 objects in the models `al`, `al_face`, `pl_body` and `pl_head`
//! have non-vanilla vertex attribute layouts: some omit COLOR0 and some include
//! extra texture-coordinate channels (`TEX1..TEX3`) that the materials never read
//! as vertex UVs (their `XF_TEX1..2` generators use `TG_NRM`).
//!
//! Crucially, the object header (`CP` lo/hi, `XF` specs, flags, attribute IDs)
//! and its primitive display list stream MUST agree byte-for-byte. Earlier
//! versions of this tool patched only the header words, which shifted vertex
//! strides and made `al_face/polygon0` read its real `TEX0` UV index byte as
//! `COLOR0` and the following `0x00` (`TEX1`) byte as `TEX0` — sampling UV `#0[0]`
//! (a flat skin-pink border texel) across the entire face.
//!
//! This repair infers the true vertex layout directly from each object's
//! primitive stream (verified against `numVerts`, zero trailing padding, and
//! every attribute array's element count), verifies that no material reads
//! dropped `TEX1..TEX7` vertex UVs, then:
//!   - rewrites the primitive stream in place to the vanilla `COLOR0 + TEX0`
//!     layout whenever it fits in the existing buffer (inserting the model's
//!     verified opaque-white `0xffffffff` COLOR0 entry when COLOR0 was absent
//!     and preserving real `COLOR0`/`TEX0` indices), zero-padding the tail; or
//!   - keeps the primitive stream untouched and aligns the header to match it
//!     exactly (removing the phantom `COLOR0`) when inserting `COLOR0` would
//!     overflow the existing buffer.
//!
//! `fix-neck` is a separate, later repair for `al/polygon1` (the merged
//! neck+wrists object bound to `al_skin_m`): it is the only skinned object in
//! the mod with a 1-byte vertex prefix (PNMTXIDX only, no TEXMTXIDX bytes) and
//! no `GX_LOAD_INDX_C` post-matrix loads, so its normal/tangent texture
//! stages sample through a stale post-matrix and the neck renders as a flat
//! purple patch. Every other skinned object uses the vanilla 3-byte prefix
//! `[pnm, pnm+30, pnm+30]` with matching `0x30` loads. `fix-neck` rewrites the
//! stream to that layout; the stream is full (2239/2240 bytes used), so the
//! larger stream is appended at the end of the BRRES and the object is
//! repointed at it (the BRRES and both enclosing U8 archives grow).
//!
//! Scope is deliberately just `al/polygon1`: `pl_body/polygon6` already uses
//! the 3-byte prefix with `0x30` loads, and `al/polygon12` is a degenerate
//! 3-vertex sliver inside the body (its positions, not its prefix, are bogus;
//! rewriting it changes proven-good bytes for no visible gain). Generalizing
//! beyond the named object was prototyped by byte-compare and rejected for
//! exactly that reason; the signature guards in `neck_rewrite` (1-byte prefix,
//! def DL agreement, back-offset) keep the targeted repair safe.
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// Models (by MDL0 name) in Alink's model.brres that carry the bad layouts.
const TARGET_MODELS: [&str; 4] = ["al", "al_face", "pl_body", "pl_head"];
/// MDL0 resource-group index of the Objects group in this file's headers.
const GROUP_DEFS: usize = 0;
const GROUP_VERTICES: usize = 2;
const GROUP_NORMALS: usize = 3;
const GROUP_COLORS: usize = 4;
const GROUP_UVS: usize = 5;
const GROUP_MATERIALS: usize = 8;
const GROUP_OBJECTS: usize = 10;

pub fn main(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("inspect") if args.len() == 2 => {
            let (raw, range) = load_brres(Path::new(&args[1]))?;
            let patches = analyze(&raw[range.0..range.1])?;
            print_patches(&patches);
            Ok(())
        }
        Some("fix") => fix(&args[1..]),
        Some("fix-face") => fix_face(&args[1..]),
        Some("fix-neck") => fix_neck(&args[1..]),
        Some("repair-all") => repair_all(&args[1..]),
        Some("restore-xtx") => crate::linkle_mod_restore::main(&args[1..]),
        _ => Err("usage: skytools linkle-v2-fix inspect <ObjectPack.arc.LZ>\n       skytools linkle-v2-fix fix <ObjectPack.arc.LZ> (--output <path> | --in-place)\n       skytools linkle-v2-fix fix-face <ObjectPack.arc.LZ> (--tex3 | --stub | --palette) (--output <path> | --in-place)\n       skytools linkle-v2-fix fix-neck <ObjectPack.arc.LZ> (--output <path> | --in-place)\n       skytools linkle-v2-fix repair-all <ObjectPack.arc.LZ> --vanilla <vanilla ObjectPack.arc.LZ> (--output <path> | --in-place)".into()),
    }
}

/// Shared `<input> (--output <path> | --in-place)` parsing for the plain repair subcommands
/// (`fix`, `fix-neck`); `fix-face` keeps its own loop because of its mode flags.
fn parse_io_args(args: &[String], cmd: &str) -> Result<(String, Option<String>, bool), String> {
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut in_place = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output needs a path")?.clone());
            }
            "--in-place" => in_place = true,
            other if !other.starts_with("--") && input.is_none() => input = Some(other.to_owned()),
            other => return Err(format!("unexpected argument: {other}")),
        }
        i += 1;
    }
    let input = input.ok_or_else(|| format!("{cmd} needs an ObjectPack.arc.LZ path"))?;
    if in_place && output.is_some() {
        return Err("--in-place and --output are mutually exclusive".into());
    }
    Ok((input, output, in_place))
}

fn fix(args: &[String]) -> Result<(), String> {
    let (input, output, in_place) = parse_io_args(args, "fix")?;
    let input = input.as_str();
    let path = Path::new(input);
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut raw = lz11_decode(&packed)?;
    let (s, e) = brres_range(&raw)?;
    let mut bres = raw[s..e].to_vec();
    let patches = analyze(&bres)?;
    if patches.ops.is_empty() {
        return Err("no affected objects found; nothing to fix (already repaired?)".into());
    }
    print_patches(&patches);
    for op in &patches.ops {
        let dst = bres.get_mut(op.at..op.at + op.bytes.len()).ok_or("patch outside BRRES")?;
        dst.copy_from_slice(&op.bytes);
    }
    if swap_al_inner_rb(&mut bres)? {
        println!("al_inner: swapped R/B channels of the embedded RGB565 payload (skin rendered grey-blue)");
    }
    // Write the patched BRRES back at the same range; sizes do not change.
    raw[s..e].copy_from_slice(&bres);
    let encoded = lz11_encode(&raw);
    // Self-check: the encoded file must decode to the patched bytes and
    // contain no remaining affected objects.
    let check = lz11_decode(&encoded)?;
    if check != raw {
        return Err("internal error: LZ11 round-trip mismatch".into());
    }
    let (cs, ce) = brres_range(&check)?;
    let remaining = analyze(&check[cs..ce])?;
    if !remaining.ops.is_empty() {
        return Err("internal error: patches still remain after repair".into());
    }

    let dest: PathBuf = if in_place {
        path.to_path_buf()
    } else {
        output.map(PathBuf::from).ok_or("fix needs --output <path> or --in-place")?
    };
    if in_place {
        let bak = PathBuf::from(format!("{}.bak", path.display()));
        if bak.exists() {
            return Err(format!("backup already exists: {}; refusing to overwrite it", bak.display()));
        }
        fs::copy(path, &bak).map_err(|e| format!("backup {}: {e}", bak.display()))?;
        println!("backup of original mod file: {}", bak.display());
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp = PathBuf::from(format!("{}.tmp-linkle-fix", dest.display()));
    fs::write(&tmp, &encoded).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("install {}: {e}", dest.display()))?;
    println!("repaired file written: {} ({} -> {} bytes)", dest.display(), packed.len(), encoded.len());
    Ok(())
}

/// Swap R and B in every texel of an RGB565 payload (in place).
fn swap_rb565_payload(data: &mut [u8]) {
    for p in data.as_chunks_mut::<2>().0 {
        let v = u16::from_be_bytes(*p);
        let swapped = ((v & 0x001f) << 11) | (v & 0x07e0) | ((v >> 11) & 0x001f);
        *p = swapped.to_be_bytes();
    }
}

/// The Hyrule Warriors variant's limb skin (`al_inner`, bound by `al/polygon6`/`al_inner_m`) is an
/// embedded RGB565 (fmt 4, version 1) texture whose peach texels arrive at the draw call with
/// R and B exchanged, rendering arms/thighs flat grey-blue while the CMPR face texture is fine.
/// Pre-swapping the payload compensates. Gated strictly on that signature (name + ver 1 + fmt 4):
/// the V2 feminine mod binds a ver-3 stub there (external HD texture, unaffected) and vanilla
/// Link likewise, so neither is touched. Returns true when a swap was applied.
fn swap_al_inner_rb(b: &mut [u8]) -> Result<bool, String> {
    if b.get(..4) != Some(b"bres") {
        return Err("expected BRRES".into());
    }
    let root_group = be_u16(b, 12)? as usize + 8;
    for (group_name, group) in group_entries(b, root_group)? {
        if group_name != "Textures(NW4R)" {
            continue;
        }
        for (tex_name, dt) in group_entries(b, group)? {
            if tex_name != "al_inner" || b.get(dt..dt + 4) != Some(b"TEX0") {
                continue;
            }
            if be_u32(b, dt + 0x08)? != 1 || be_u32(b, dt + 0x20)? != 4 {
                return Ok(false);
            }
            let data_off = be_u32(b, dt + 0x10)? as usize;
            let w = be_u16(b, dt + 0x1c)? as usize;
            let h = be_u16(b, dt + 0x1e)? as usize;
            let start = dt.checked_add(data_off).ok_or("al_inner data offset overflow")?;
            let end = start.checked_add(w * h * 2).ok_or("al_inner size overflow")?;
            let payload = b.get_mut(start..end).ok_or("al_inner payload outside BRRES")?;
            swap_rb565_payload(payload);
            return Ok(true);
        }
    }
    Ok(false)
}

fn load_brres(path: &Path) -> Result<(Vec<u8>, (usize, usize)), String> {
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw = lz11_decode(&packed)?;
    let range = brres_range(&raw)?;
    println!("{}: LZ11 -> U8, {} bytes; model.brres at {:#x}..{:#x}", path.display(), raw.len(), range.0, range.1);
    Ok((raw, range))
}

/// Absolute range of `oarc/Alink.arc/g3d/model.brres` inside the decoded U8.
fn brres_range(raw: &[u8]) -> Result<(usize, usize), String> {
    let top = u8_entries(raw)?;
    let arc = top.iter().find(|e| e.name == "oarc/Alink.arc").ok_or("oarc/Alink.arc not found in ObjectPack U8")?;
    let nested = &raw[arc.start..arc.end];
    let inner = u8_entries(nested)?;
    let m = inner.iter().find(|e| e.name == "g3d/model.brres").ok_or("g3d/model.brres not found in Alink.arc U8")?;
    Ok((arc.start + m.start, arc.start + m.end))
}

struct PatchSet {
    /// Human-readable lines, one per affected object.
    lines: Vec<String>,
    /// Byte writes at BRRES-relative offsets.
    ops: Vec<Op>,
}
struct Op {
    at: usize,
    bytes: Vec<u8>,
}

fn print_patches(p: &PatchSet) {
    for line in &p.lines {
        println!("{line}");
    }
    println!("{} affected object(s)", p.lines.len());
}

/// Scan the target models; collect the normalization patches (not applied).
fn analyze(b: &[u8]) -> Result<PatchSet, String> {
    if b.get(..4) != Some(b"bres") {
        return Err("expected BRRES".into());
    }
    if be_u32(b, 8)? as usize != b.len() {
        return Err("BRRES file size does not match its header".into());
    }
    let root_group = be_u16(b, 12)? as usize + 8;
    let mut set = PatchSet { lines: Vec::new(), ops: Vec::new() };
    let mut scanned = 0usize;
    for (group_name, group) in group_entries(b, root_group)? {
        if group_name != "3DModels(NW4R)" {
            continue;
        }
        for (model_name, model) in group_entries(b, group)? {
            if !TARGET_MODELS.iter().any(|t| t.eq_ignore_ascii_case(&model_name)) {
                continue;
            }
            if b.get(model..model + 4) != Some(b"MDL0") {
                return Err(format!("model {model_name} is not MDL0"));
            }
            let size = be_u32(b, model + 4)? as usize;
            if size < 0x50 || model.checked_add(size).is_none_or(|end| end > b.len()) {
                return Err(format!("invalid MDL0 {model_name} size {size}"));
            }
            let group_at = |gi: usize| -> Result<Option<usize>, String> {
                let rel = be_u32(b, model + 0x10 + gi * 4)? as i32;
                if rel <= 0 {
                    return Ok(None);
                }
                let g = if rel > 0 {
                    model.checked_add(rel as usize)
                } else {
                    model.checked_sub(rel.unsigned_abs() as usize)
                }
                .ok_or("MDL0 group offset overflow")?;
                if g < model || g + 8 > model + size {
                    return Ok(None);
                }
                Ok(Some(g))
            };
            let vtx_counts = array_counts(b, group_at(GROUP_VERTICES)?)?;
            let nrm_counts = array_counts(b, group_at(GROUP_NORMALS)?)?;
            let col_entries = group_at(GROUP_COLORS)?.map(|g| group_entries(b, g)).transpose()?.unwrap_or_default();
            let col_counts = entry_counts(b, &col_entries)?;
            let uv_counts = array_counts(b, group_at(GROUP_UVS)?)?;
            let white_col0 = find_opaque_white_color(b, col_entries.first().map(|(_, p)| *p))?;
            let obj_to_mat_uses_extra_uv =
                map_objects_extra_uv(b, group_at(GROUP_DEFS)?, group_at(GROUP_MATERIALS)?, group_at(GROUP_OBJECTS)?)?;
            let objects_at = group_at(GROUP_OBJECTS)?.ok_or(format!("model {model_name} has no Objects group"))?;
            for (object_name, object) in group_entries(b, objects_at)? {
                scanned += 1;
                let mat_uses_extra_uv = obj_to_mat_uses_extra_uv.get(&object_name).copied().unwrap_or(false);
                fix_object(
                    b,
                    &mut set,
                    &model_name,
                    &object_name,
                    model,
                    object,
                    size,
                    &vtx_counts,
                    &nrm_counts,
                    &col_counts,
                    &uv_counts,
                    white_col0,
                    mat_uses_extra_uv,
                )?;
            }
        }
    }
    if scanned == 0 {
        return Err("no target models/objects found in BRRES".into());
    }
    Ok(set)
}

fn entry_counts(b: &[u8], entries: &[(String, usize)]) -> Result<Vec<usize>, String> {
    let mut out = Vec::with_capacity(entries.len());
    for (_, e) in entries {
        out.push(be_u16(b, e + 0x1e)? as usize);
    }
    Ok(out)
}

fn array_counts(b: &[u8], group: Option<usize>) -> Result<Vec<usize>, String> {
    match group {
        Some(g) => entry_counts(b, &group_entries(b, g)?),
        None => Ok(Vec::new()),
    }
}

/// Find an exact opaque-white (`0xffffffff`, RGBA8) entry index in a model's first color array.
fn find_opaque_white_color(b: &[u8], entry: Option<usize>) -> Result<Option<u16>, String> {
    let Some(ce) = entry else { return Ok(None) };
    let data_off = be_u32(b, ce + 0x08)? as usize;
    let fmt = be_u32(b, ce + 0x18)?;
    let stride = *b.get(ce + 0x1c).ok_or("truncated color stride")? as usize;
    let count = be_u16(b, ce + 0x1e)? as usize;
    if fmt != 5 || stride != 4 {
        return Ok(None);
    }
    let start = ce.checked_add(data_off).ok_or("color data offset overflow")?;
    for i in 0..count {
        let p = start.checked_add(i * 4).ok_or("color entry overflow")?;
        if b.get(p..p + 4) == Some(&[0xff, 0xff, 0xff, 0xff]) {
            return Ok(u16::try_from(i).ok());
        }
    }
    Ok(None)
}

/// Map each object name (via DrawOpa) to whether its bound material's XF TexCoordGen reads
/// any vertex UV slot above TEX0 (`src_row >= 6`, i.e. `TEX1..TEX7`).
fn map_objects_extra_uv(
    b: &[u8],
    defs_group: Option<usize>,
    mats_group: Option<usize>,
    objs_group: Option<usize>,
) -> Result<std::collections::BTreeMap<String, bool>, String> {
    let mut out = std::collections::BTreeMap::new();
    let (Some(dg), Some(mg), Some(og)) = (defs_group, mats_group, objs_group) else {
        return Ok(out);
    };
    let defs = group_entries(b, dg)?;
    let Some((_, mut p)) = defs.into_iter().find(|(n, _)| n == "DrawOpa") else {
        return Ok(out);
    };
    let mats = group_entries(b, mg)?;
    let objs = group_entries(b, og)?;
    while p < b.len() {
        match b[p] {
            0x01 => break, // Done
            0x02 | 0x03 => p += 5,
            0x04 => {
                let mi = be_u16(b, p + 1)? as usize;
                let oi = be_u16(b, p + 3)? as usize;
                p += 8;
                if let (Some((_, mat)), Some((obj_name, _))) = (mats.get(mi), objs.get(oi)) {
                    let dl_off = be_u32(b, mat + 0x3c)? as i32;
                    let mut uses_extra = false;
                    if dl_off > 0 {
                        let dl_start = mat.saturating_add(dl_off as usize);
                        let dl_end = dl_start.saturating_add(0x200).min(b.len());
                        let dl = &b[dl_start..dl_end];
                        for off in 0..dl.len().saturating_sub(9) {
                            if dl[off] == 0x10
                                && dl[off + 1] == 0
                                && dl[off + 2] == 0
                                && dl[off + 3] == 0x10
                                && (0x41..=0x47).contains(&dl[off + 4])
                            {
                                let val = be_u32(dl, off + 5)?;
                                let src_row = (val >> 7) & 0x1f;
                                if src_row >= 6 {
                                    uses_extra = true;
                                    break;
                                }
                            }
                        }
                    }
                    out.insert(obj_name.clone(), uses_extra);
                }
            }
            _ => break,
        }
    }
    Ok(out)
}

#[inline]
fn attr_size(fmt: u32) -> usize {
    match fmt & 3 {
        1 | 2 => 1,
        3 => 2,
        _ => 0,
    }
}

#[inline]
fn prefix_bytes(cplo: u32) -> usize {
    (cplo & 1) as usize + (0..8).map(|i| ((cplo >> (1 + i)) & 1) as usize).sum::<usize>()
}

#[inline]
fn vertex_stride(cplo: u32, cphi: u32) -> usize {
    prefix_bytes(cplo)
        + attr_size(cplo >> 9)
        + attr_size(cplo >> 11)
        + attr_size(cplo >> 13)
        + attr_size(cplo >> 15)
        + (0..8).map(|i| attr_size(cphi >> (i * 2))).sum::<usize>()
}

#[inline]
fn read_attr_idx(v: &[u8], off: usize, fmt: u32) -> usize {
    match fmt & 3 {
        2 => v[off] as usize,
        3 => ((v[off] as usize) << 8) | (v[off + 1] as usize),
        _ => usize::MAX,
    }
}

/// Parsed GX primitive stream segment.
enum PrimCmd {
    Load(Vec<u8>),
    Draw { cmd: u8, count: u16, verts_start: usize },
}

/// Parse a GX primitive buffer at a candidate vertex stride. Returns `None` if any command is
/// malformed, truncated, overruns the buffer, or does not yield exactly `expected_verts` vertices.
fn parse_prim_stream(buf: &[u8], stride: usize, expected_verts: usize) -> Option<(Vec<PrimCmd>, usize)> {
    if stride == 0 {
        return None;
    }
    let mut cmds = Vec::new();
    let mut p = 0usize;
    let mut total = 0usize;
    let mut used = 0usize;
    while p < buf.len() {
        let cmd = buf[p];
        match cmd {
            0x00 => {
                p += 1;
            }
            0x20 | 0x28 | 0x30 | 0x38 => {
                let end = p.checked_add(5)?;
                if end > buf.len() {
                    return None;
                }
                cmds.push(PrimCmd::Load(buf[p..end].to_vec()));
                p = end;
                used = p;
            }
            0x80 | 0x90 | 0x98 | 0xa0 | 0xa8 | 0xb0 | 0xb8 => {
                if p + 3 > buf.len() {
                    return None;
                }
                let count = u16::from_be_bytes([buf[p + 1], buf[p + 2]]);
                let verts_start = p + 3;
                let end = verts_start.checked_add(count as usize * stride)?;
                if end > buf.len() {
                    return None;
                }
                cmds.push(PrimCmd::Draw { cmd, count, verts_start });
                total += count as usize;
                p = end;
                used = p;
            }
            _ => return None,
        }
    }
    if total != expected_verts {
        return None;
    }
    if !buf[used..].iter().all(|&x| x == 0) {
        return None;
    }
    Some((cmds, used))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TailLayout {
    col0_fmt: u32,      // 0, 2 (u8), or 3 (u16)
    tex_fmts: Vec<u32>, // [tex0, tex1, ...], each 2 (u8) or 3 (u16)
    stride: usize,
}

/// Verify that a parsed stream's attribute indices are all strictly in bounds.
#[allow(clippy::too_many_arguments)] // (one vertex layout, spelled out)
fn stream_bounds_ok(
    buf: &[u8],
    cmds: &[PrimCmd],
    stride: usize,
    pfx: usize,
    pos_fmt: u32,
    nrm_fmt: u32,
    col0_fmt: u32,
    tex_fmts: &[u32],
    pos_cnt: usize,
    nrm_cnt: usize,
    col_cnt: usize,
    uv_counts: &[usize],
    uv0_id: usize,
) -> bool {
    let pos_sz = attr_size(pos_fmt);
    let nrm_sz = attr_size(nrm_fmt);
    let col_sz = attr_size(col0_fmt);
    for c in cmds {
        if let PrimCmd::Draw { count, verts_start, .. } = *c {
            for vi in 0..count as usize {
                let v = &buf[verts_start + vi * stride..verts_start + (vi + 1) * stride];
                if read_attr_idx(v, pfx, pos_fmt) >= pos_cnt {
                    return false;
                }
                if read_attr_idx(v, pfx + pos_sz, nrm_fmt) >= nrm_cnt {
                    return false;
                }
                if col0_fmt != 0 && read_attr_idx(v, pfx + pos_sz + nrm_sz, col0_fmt) >= col_cnt {
                    return false;
                }
                let mut o = pfx + pos_sz + nrm_sz + col_sz;
                for (ti, &tf) in tex_fmts.iter().enumerate() {
                    let Some(&uc) = uv_counts.get(uv0_id + ti) else { return false };
                    if read_attr_idx(v, o, tf) >= uc {
                        return false;
                    }
                    o += attr_size(tf);
                }
            }
        }
    }
    true
}

/// Infer the actual `(col0_fmt, tex_fmts)` layout from the primitive stream bytes.
#[allow(clippy::too_many_arguments)]
fn infer_tail_layout(
    buf: &[u8],
    nverts: usize,
    pfx: usize,
    pos_fmt: u32,
    nrm_fmt: u32,
    pos_cnt: usize,
    nrm_cnt: usize,
    col_cnt: usize,
    uv_counts: &[usize],
    uv0_id: usize,
) -> Option<TailLayout> {
    let base = pfx + attr_size(pos_fmt) + attr_size(nrm_fmt);
    let mut best: Option<((i32, isize), TailLayout)> = None;
    for stride in (base + 1)..=(base + 10) {
        let Some((cmds, _)) = parse_prim_stream(buf, stride, nverts) else { continue };
        let tail = stride - base;
        for cf in [0u32, 2, 3] {
            let csz = attr_size(cf);
            if csz >= tail {
                continue;
            }
            if cf != 0 && col_cnt == 0 {
                continue;
            }
            let rem = tail - csz;
            let mut stacks: Vec<(usize, Vec<u32>)> = vec![(rem, Vec::new())];
            while let Some((left, cur)) = stacks.pop() {
                if left == 0 {
                    if !stream_bounds_ok(
                        buf, &cmds, stride, pfx, pos_fmt, nrm_fmt, cf, &cur, pos_cnt, nrm_cnt, col_cnt, uv_counts,
                        uv0_id,
                    ) {
                        continue;
                    }
                    let mut score = 0i32;
                    let mut o = base + csz;
                    for (ti, &tf) in cur.iter().enumerate() {
                        let uc = uv_counts[uv0_id + ti];
                        let mut mx = 0usize;
                        for c in &cmds {
                            if let PrimCmd::Draw { count, verts_start, .. } = *c {
                                for vi in 0..count as usize {
                                    let idx = read_attr_idx(&buf[verts_start + vi * stride..], o, tf);
                                    if idx > mx {
                                        mx = idx;
                                    }
                                }
                            }
                        }
                        if mx + 1 == uc {
                            score += 10;
                        }
                        if tf == 3 && uc <= 256 {
                            score -= 5;
                        }
                        o += attr_size(tf);
                    }
                    if cf == 3 && col_cnt <= 256 {
                        score -= 5;
                    }
                    // Break exact score ties in favor of the smallest stride (prevents absorbing
                    // trailing zero padding into tiny objects like `al/polygon12`).
                    let key = (score, -(stride as isize));
                    if best.as_ref().is_none_or(|(bk, _)| key > *bk) {
                        best = Some((key, TailLayout { col0_fmt: cf, tex_fmts: cur, stride }));
                    }
                    continue;
                }
                let ti = cur.len();
                if ti >= 4 || uv0_id + ti >= uv_counts.len() {
                    continue;
                }
                for tf in [2u32, 3] {
                    let sz = attr_size(tf);
                    if sz <= left {
                        let mut next = cur.clone();
                        next.push(tf);
                        stacks.push((left - sz, next));
                    }
                }
            }
        }
    }
    best.map(|(_, layout)| layout)
}

#[allow(clippy::too_many_arguments)]
fn fix_object(
    b: &[u8],
    set: &mut PatchSet,
    model_name: &str,
    object_name: &str,
    model: usize,
    object: usize,
    model_size: usize,
    vtx_counts: &[usize],
    nrm_counts: &[usize],
    col_counts: &[usize],
    uv_counts: &[usize],
    white_col0: Option<u16>,
    mat_uses_extra_uv: bool,
) -> Result<(), String> {
    let what = format!("{model_name}/{object_name}");
    if object + 0x64 > model + model_size {
        return Err(format!("truncated MDL0Object {what}"));
    }
    // Sanity: the object must point back at its MDL0 header.
    let mdl0_off = be_u32(b, object + 4)? as i32;
    if mdl0_off != (model as i64 - object as i64) as i32 {
        return Err(format!("{what}: MDL0Object back-offset mismatch ({mdl0_off:#x})"));
    }
    let cplo = be_u32(b, object + 0x0c)?;
    let cphi = be_u32(b, object + 0x10)?;
    let specs = be_u32(b, object + 0x14)?;
    let prim_sz = be_u32(b, object + 0x28)? as usize;
    let prim_off = be_u32(b, object + 0x2c)? as usize;
    let prims = object.checked_add(0x24).and_then(|p| p.checked_add(prim_off)).ok_or("prims offset overflow")?;
    if prims.checked_add(prim_sz).is_none_or(|e| e > b.len()) {
        return Err(format!("{what}: invalid primitive buffer"));
    }
    let prim_buf = &b[prims..prims + prim_sz];
    let nverts = be_u32(b, object + 0x40)? as usize;
    let flags = be_u32(b, object + 0x30)?;
    let pos_id = be_u16(b, object + 0x48)? as i16;
    let nrm_id = be_u16(b, object + 0x4a)? as i16;
    let col = (be_u16(b, object + 0x4c)? as i16, be_u16(b, object + 0x4e)? as i16);
    let mut uv = [0i16; 8];
    for (i, slot) in uv.iter_mut().enumerate() {
        *slot = be_u16(b, object + 0x50 + i * 2)? as i16;
    }
    if pos_id < 0 || pos_id as usize >= vtx_counts.len() || nrm_id < 0 || nrm_id as usize >= nrm_counts.len() {
        return Err(format!("{what}: pos/nrm id out of range"));
    }
    if uv[0] < 0 || uv[0] as usize >= uv_counts.len() {
        return Err(format!("{what}: TEX0 id {} out of range ({} UV arrays)", uv[0], uv_counts.len()));
    }
    let pos_cnt = vtx_counts[pos_id as usize];
    let nrm_cnt = nrm_counts[nrm_id as usize];
    let col_cnt = col_counts.first().copied().unwrap_or(0);
    let uv0_id = uv[0] as usize;
    let pfx = prefix_bytes(cplo);
    let pos_fmt = (cplo >> 9) & 3;
    let nrm_fmt = (cplo >> 11) & 3;
    let hdr_col0_fmt = (cplo >> 13) & 3;
    let hdr_tex_fmts: Vec<u32> = (0..8).map(|i| (cphi >> (i * 2)) & 3).take_while(|&f| f != 0).collect();

    // Check if the current header already matches the stream and is strictly in bounds.
    let hdr_stride = vertex_stride(cplo, cphi);
    let hdr_ok = (cplo >> 15) & 3 == 0
        && !hdr_tex_fmts.is_empty()
        && parse_prim_stream(prim_buf, hdr_stride, nverts).is_some_and(|(cmds, _)| {
            stream_bounds_ok(
                prim_buf,
                &cmds,
                hdr_stride,
                pfx,
                pos_fmt,
                nrm_fmt,
                hdr_col0_fmt,
                &hdr_tex_fmts,
                pos_cnt,
                nrm_cnt,
                col_cnt,
                uv_counts,
                uv0_id,
            )
        });
    let hdr_is_vanilla = hdr_ok
        && hdr_col0_fmt != 0
        && hdr_tex_fmts.len() == 1
        && col.0 == 0
        && col.1 == -1
        && uv[1..].iter().all(|&u| u == -1)
        && specs == ((specs & 0x0c) | 0x11)
        && flags == ((flags & 0x07ff) | 0x2800);
    if hdr_is_vanilla {
        return Ok(());
    }

    let actual = if hdr_ok {
        TailLayout { col0_fmt: hdr_col0_fmt, tex_fmts: hdr_tex_fmts.clone(), stride: hdr_stride }
    } else {
        infer_tail_layout(prim_buf, nverts, pfx, pos_fmt, nrm_fmt, pos_cnt, nrm_cnt, col_cnt, uv_counts, uv0_id)
            .ok_or_else(|| format!("{what}: could not infer valid vertex layout from primitive stream"))?
    };

    // Decide whether we can normalize to vanilla `COLOR0 + TEX0` inside the existing buffer.
    let (cmds, old_used) = parse_prim_stream(prim_buf, actual.stride, nverts)
        .ok_or_else(|| format!("{what}: inferred layout failed to re-parse primitive stream"))?;
    let base = pfx + attr_size(pos_fmt) + attr_size(nrm_fmt);
    let tex0_fmt = actual.tex_fmts[0];
    let can_drop_extra = actual.tex_fmts.len() > 1 && !mat_uses_extra_uv;

    // Choose target COLOR0 format for rewriting to vanilla.
    let (target_col0_fmt, insert_col_bytes): (u32, Option<Vec<u8>>) = if actual.col0_fmt != 0 {
        (actual.col0_fmt, None)
    } else if let Some(w) = white_col0 {
        if w <= u8::MAX as u16 {
            (2, Some(vec![w as u8]))
        } else {
            (3, Some(w.to_be_bytes().to_vec()))
        }
    } else {
        (0, None)
    };
    let vanilla_stride = base + attr_size(target_col0_fmt) + attr_size(tex0_fmt);
    let vanilla_used = (old_used as isize) + (nverts as isize) * (vanilla_stride as isize - actual.stride as isize);
    let rewrite_to_vanilla = target_col0_fmt != 0
        && (actual.tex_fmts.len() == 1 || can_drop_extra)
        && vanilla_used >= 0
        && (vanilla_used as usize) <= prim_sz;

    let (ncplo, ncphi, nspecs, nflags, ncol0_id, new_prim_buf): (u32, u32, u32, u32, i16, Option<Vec<u8>>) =
        if rewrite_to_vanilla {
            let mut out = vec![0u8; prim_sz];
            let mut wp = 0usize;
            for c in &cmds {
                match c {
                    PrimCmd::Load(bytes) => {
                        out[wp..wp + bytes.len()].copy_from_slice(bytes);
                        wp += bytes.len();
                    }
                    PrimCmd::Draw { cmd, count, verts_start } => {
                        out[wp] = *cmd;
                        out[wp + 1..wp + 3].copy_from_slice(&count.to_be_bytes());
                        wp += 3;
                        let old_col_sz = attr_size(actual.col0_fmt);
                        let tex0_sz = attr_size(tex0_fmt);
                        for vi in 0..*count as usize {
                            let src =
                                &prim_buf[*verts_start + vi * actual.stride..*verts_start + (vi + 1) * actual.stride];
                            // prefix + pos + nrm
                            out[wp..wp + base].copy_from_slice(&src[..base]);
                            wp += base;
                            // col0 (preserve real or insert verified opaque-white)
                            if let Some(wb) = &insert_col_bytes {
                                out[wp..wp + wb.len()].copy_from_slice(wb);
                                wp += wb.len();
                            } else {
                                out[wp..wp + old_col_sz].copy_from_slice(&src[base..base + old_col_sz]);
                                wp += old_col_sz;
                            }
                            // tex0 (preserve real UV0 index verbatim)
                            let t0 = base + old_col_sz;
                            out[wp..wp + tex0_sz].copy_from_slice(&src[t0..t0 + tex0_sz]);
                            wp += tex0_sz;
                        }
                    }
                }
            }
            let cplo_new = (cplo & !0x0001_e000) | (target_col0_fmt << 13);
            let cphi_new = tex0_fmt;
            let specs_new = (specs & 0x0c) | 0x11;
            let flags_new = (flags & 0x07ff) | 0x2800;
            // Self-check rewritten stream against the new header.
            let check_cmds = parse_prim_stream(&out, vanilla_stride, nverts)
                .ok_or_else(|| format!("{what}: internal error: rewritten stream failed to parse"))?
                .0;
            if !stream_bounds_ok(
                &out,
                &check_cmds,
                vanilla_stride,
                pfx,
                pos_fmt,
                nrm_fmt,
                target_col0_fmt,
                &[tex0_fmt],
                pos_cnt,
                nrm_cnt,
                col_cnt,
                uv_counts,
                uv0_id,
            ) {
                return Err(format!("{what}: internal error: rewritten stream index out of bounds"));
            }
            let changed = if out != prim_buf { Some(out) } else { None };
            // Keep the object's own COLOR0 array binding when the stream already carries real
            // COLOR0 indices (multi-array models such as the Hyrule Warriors variant bind
            // array #1 for skin; forcing #0 recolors it gray/blue). Only a newly inserted
            // COLOR0 (actual format 0) binds array #0, where the white entry was found.
            let keep_col_id = if actual.col0_fmt != 0 && col.0 >= 0 { col.0 } else { 0 };
            (cplo_new, cphi_new, specs_new, flags_new, keep_col_id, changed)
        } else {
            // Cannot grow the primitive buffer (or material needs extra UVs): align the header
            // exactly to the existing primitive stream so no vertex is ever misaligned.
            let cplo_new = (cplo & !0x0001_e000) | (actual.col0_fmt << 13);
            let mut cphi_new = 0u32;
            let mut tex_flag_bits = 0u32;
            for (ti, &tf) in actual.tex_fmts.iter().enumerate() {
                cphi_new |= tf << (ti * 2);
                tex_flag_bits |= 1 << (13 + ti);
            }
            let col_bit = if actual.col0_fmt != 0 { 0x0800 } else { 0 };
            let specs_new = (specs & 0x0c) | ((actual.tex_fmts.len() as u32) << 4) | u32::from(actual.col0_fmt != 0);
            let flags_new = (flags & 0x07ff) | col_bit | tex_flag_bits;
            let col0_id_new = if actual.col0_fmt != 0 {
                if col.0 >= 0 {
                    col.0
                } else {
                    0
                }
            } else {
                -1
            };
            (cplo_new, cphi_new, specs_new, flags_new, col0_id_new, None)
        };

    let mut changes: Vec<String> = Vec::new();
    let u32_op = |set: &mut PatchSet, at: usize, old: u32, new: u32, field: &str, changes: &mut Vec<String>| {
        if old != new {
            changes.push(format!("{field} {old:#x} -> {new:#x}"));
            set.ops.push(Op { at, bytes: new.to_be_bytes().to_vec() });
        }
    };
    u32_op(set, object + 0x0c, cplo, ncplo, "cplo", &mut changes);
    u32_op(set, object + 0x10, cphi, ncphi, "cphi", &mut changes);
    u32_op(set, object + 0x14, specs, nspecs, "specs", &mut changes);
    u32_op(set, object + 0x30, flags, nflags, "flags", &mut changes);
    if ncol0_id != col.0 {
        changes.push(format!("color0 id {} -> {ncol0_id}", col.0));
        set.ops.push(Op { at: object + 0x4c, bytes: ncol0_id.to_be_bytes().to_vec() });
    }
    if col.1 != -1 {
        changes.push(format!("color1 id {} -> -1", col.1));
        set.ops.push(Op { at: object + 0x4e, bytes: (-1i16).to_be_bytes().to_vec() });
    }
    let keep_tex = if rewrite_to_vanilla { 1 } else { actual.tex_fmts.len() };
    for (i, &have) in uv.iter().enumerate().take(8).skip(1) {
        let want = if i < keep_tex { (uv0_id + i) as i16 } else { -1 };
        if have != want {
            changes.push(format!("uv{i} id {have} -> {want}"));
            set.ops.push(Op { at: object + 0x50 + i * 2, bytes: want.to_be_bytes().to_vec() });
        }
    }
    if let Some(new_prims) = new_prim_buf {
        let note = if let Some(wb) = &insert_col_bytes {
            format!(
                "rewrite prims ({}B -> {}B/vtx, insert white col0={wb:?}, keep tex0)",
                actual.stride, vanilla_stride
            )
        } else {
            format!("rewrite prims ({}B -> {}B/vtx, keep col0+tex0)", actual.stride, vanilla_stride)
        };
        changes.push(note);
        set.ops.push(Op { at: prims, bytes: new_prims });
    }
    if changes.is_empty() {
        return Ok(());
    }

    // The polygon definition display list carries copies of CP lo/hi and
    // XF specs; patch them too, and refuse if they disagree with the header.
    let def_size = be_u32(b, object + 0x1c)? as usize;
    let def_off = be_u32(b, object + 0x20)? as usize;
    let defs = object.checked_add(0x18).and_then(|p| p.checked_add(def_off)).ok_or("defs offset overflow")?;
    if def_size < 0x20 || defs.checked_add(def_size).is_none_or(|e| e > b.len()) {
        return Err(format!("{what}: invalid polygon definitions"));
    }
    let (dcplo, dcphi, dspecs) = (be_u32(b, defs + 0x0c)?, be_u32(b, defs + 0x12)?, be_u32(b, defs + 0x1b)?);
    if dcplo != cplo || dcphi != cphi || dspecs != specs {
        return Err(format!("{what}: definition display list disagrees with object header; refusing to patch"));
    }
    u32_op(set, defs + 0x0c, dcplo, ncplo, "def-cplo", &mut changes);
    u32_op(set, defs + 0x12, dcphi, ncphi, "def-cphi", &mut changes);
    u32_op(set, defs + 0x1b, dspecs, nspecs, "def-specs", &mut changes);

    set.lines.push(format!("{model_name}/{object_name}: {}", changes.join(", ")));
    Ok(())
}

fn fix_face(args: &[String]) -> Result<(), String> {
    let mut input: Option<&str> = None;
    let mut output: Option<String> = None;
    let mut in_place = false;
    let mut mode: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output needs a path")?.clone());
            }
            "--in-place" => in_place = true,
            "--tex3" => {
                if mode.is_some() {
                    return Err("only one face mode allowed".into());
                }
                mode = Some("tex3");
            }
            "--stub" => {
                if mode.is_some() {
                    return Err("only one face mode allowed".into());
                }
                mode = Some("stub");
            }
            "--palette" => {
                if mode.is_some() {
                    return Err("only one face mode allowed".into());
                }
                mode = Some("palette");
            }
            other if !other.starts_with("--") && input.is_none() => input = Some(other),
            other => return Err(format!("unexpected argument: {other}")),
        }
        i += 1;
    }
    let input = input.ok_or("fix-face needs an ObjectPack.arc.LZ path")?;
    let mode = mode.ok_or("fix-face needs --tex3, --stub or --palette")?;
    if in_place && output.is_some() {
        return Err("--in-place and --output are mutually exclusive".into());
    }
    let path = Path::new(input);
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut raw = lz11_decode(&packed)?;
    let (s, e) = brres_range(&raw)?;
    let mut bres = raw[s..e].to_vec();
    let patches = face_ops(&bres, mode)?;
    if patches.ops.is_empty() {
        return Err("no face patches to apply (already in that state?)".into());
    }
    print_patches(&patches);
    for op in &patches.ops {
        let dst = bres.get_mut(op.at..op.at + op.bytes.len()).ok_or("patch outside BRRES")?;
        dst.copy_from_slice(&op.bytes);
    }
    if !face_ops(&bres, mode)?.ops.is_empty() {
        return Err("internal error: face patches remain after apply".into());
    }
    raw[s..e].copy_from_slice(&bres);
    let encoded = lz11_encode(&raw);
    if lz11_decode(&encoded)? != raw {
        return Err("internal error: LZ11 round-trip mismatch".into());
    }
    let dest: PathBuf = if in_place {
        path.to_path_buf()
    } else {
        output.map(PathBuf::from).ok_or("fix-face needs --output <path> or --in-place")?
    };
    if in_place {
        let bak = PathBuf::from(format!("{}.bak-face", path.display()));
        if bak.exists() {
            return Err(format!("backup already exists: {}; refusing to overwrite it", bak.display()));
        }
        fs::copy(path, &bak).map_err(|e| format!("backup {}: {e}", bak.display()))?;
        println!("backup of current mod file: {}", bak.display());
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp = PathBuf::from(format!("{}.tmp-linkle-fix", dest.display()));
    fs::write(&tmp, &encoded).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("install {}: {e}", dest.display()))?;
    println!("face-repaired ({mode}) file written: {} ({} -> {} bytes)", dest.display(), packed.len(), encoded.len());
    Ok(())
}

/// Rewrite a 1-byte-prefix primitive stream to the vanilla 3-byte prefix layout: insert
/// `[pnm+30, pnm+30]` TEXMTXIDX bytes after each PNMTXIDX byte and mirror every
/// `GX_LOAD_INDX_A` (0x20) with a `GX_LOAD_INDX_C` (0x30) post-matrix load whose address is
/// the A-load address + 120 (the post-matrix bank), exactly as the vanilla objects encode it.
fn rewrite_neck_stream(buf: &[u8], old_stride: usize, nverts: usize) -> Result<Vec<u8>, String> {
    let (cmds, _) = parse_prim_stream(buf, old_stride, nverts)
        .ok_or("polygon1 stream does not parse at its header stride; refusing to rewrite")?;
    let new_stride = old_stride + 2;
    let mut out = Vec::with_capacity(buf.len() + nverts * 2 + cmds.len() * 5);
    for c in &cmds {
        match c {
            PrimCmd::Load(bytes) => {
                if bytes[0] == 0x20 {
                    let val = u32::from_be_bytes(bytes[1..5].try_into().unwrap());
                    let idx = val >> 16;
                    let addr = val & 0x0fff;
                    let new_addr = addr.checked_add(120).ok_or("post-matrix load address overflow")?;
                    if new_addr > 0x0fff {
                        return Err(format!("post-matrix load address {new_addr:#x} exceeds 12 bits"));
                    }
                    let cval = (idx << 16) | ((val >> 12 & 0xf) << 12) | new_addr;
                    out.push(0x30);
                    out.extend_from_slice(&cval.to_be_bytes());
                }
                out.extend_from_slice(bytes);
            }
            PrimCmd::Draw { cmd, count, verts_start } => {
                out.push(*cmd);
                out.extend_from_slice(&count.to_be_bytes());
                for vi in 0..*count as usize {
                    let src = &buf[verts_start + vi * old_stride..verts_start + (vi + 1) * old_stride];
                    let tm = src[0].checked_add(30).ok_or("TEXMTXIDX byte overflow")?;
                    out.extend_from_slice(&[src[0], tm, tm]);
                    out.extend_from_slice(&src[1..]);
                }
            }
        }
    }
    if parse_prim_stream(&out, new_stride, nverts).is_none() {
        return Err("internal error: rewritten neck stream failed to re-parse".into());
    }
    Ok(out)
}

fn neck_object(b: &[u8]) -> Result<(usize, usize), String> {
    let root_group = be_u16(b, 12)? as usize + 8;
    for (group_name, group) in group_entries(b, root_group)? {
        if group_name != "3DModels(NW4R)" {
            continue;
        }
        for (model_name, model) in group_entries(b, group)? {
            if model_name != "al" {
                continue;
            }
            let rel = be_u32(b, model + 0x10 + GROUP_OBJECTS * 4)? as i32;
            if rel <= 0 {
                return Err("al has no Objects group".into());
            }
            let objects_at = model.checked_add(rel as usize).ok_or("objects group overflow")?;
            for (object_name, object) in group_entries(b, objects_at)? {
                if object_name == "polygon1" {
                    return Ok((model, object));
                }
            }
            return Err("al/polygon1 not found".into());
        }
    }
    Err("model al not found".into())
}

/// True when `al/polygon1` already carries the vanilla 3-byte prefix and its
/// (appended) stream parses at the header stride.
fn neck_is_fixed(b: &[u8]) -> Result<bool, String> {
    let (_, object) = neck_object(b)?;
    let cplo = be_u32(b, object + 0x0c)?;
    if cplo & 0xff != 0x0d {
        return Ok(false);
    }
    let cphi = be_u32(b, object + 0x10)?;
    let prim_sz = be_u32(b, object + 0x28)? as usize;
    let prim_off = be_u32(b, object + 0x2c)? as usize;
    let prims = object.checked_add(0x24).and_then(|p| p.checked_add(prim_off)).ok_or("prims offset overflow")?;
    let buf = b.get(prims..prims + prim_sz).ok_or("polygon1 prims outside BRRES")?;
    let nverts = be_u32(b, object + 0x40)? as usize;
    Ok(parse_prim_stream(buf, vertex_stride(cplo, cphi), nverts).is_some())
}

fn put_u32(b: &mut [u8], at: usize, val: u32) -> Result<(), String> {
    b.get_mut(at..at + 4).ok_or("patch outside BRRES")?.copy_from_slice(&val.to_be_bytes());
    Ok(())
}

/// Rewrite `al/polygon1` in place in `b` (BRRES bytes, grown by appending the new stream).
/// Returns a one-line summary of the changes.
fn neck_rewrite(b: &mut Vec<u8>) -> Result<String, String> {
    if b.get(..4) != Some(b"bres") {
        return Err("expected BRRES".into());
    }
    let (model, object) = neck_object(b)?;
    // Sanity: the object must point back at its MDL0 header.
    let mdl0_off = be_u32(b, object + 4)? as i32 as i64;
    if mdl0_off != (model as i64 - object as i64) {
        return Err(format!("al/polygon1: MDL0Object back-offset mismatch ({mdl0_off:#x})"));
    }
    let cplo = be_u32(b, object + 0x0c)?;
    let flags = be_u32(b, object + 0x30)?;
    if cplo & 0xff == 0x0d {
        return Err("al/polygon1 already has the 3-byte prefix (fix-neck already applied)".into());
    }
    if cplo & 0xff != 0x01 || prefix_bytes(cplo) != 1 {
        return Err(format!("al/polygon1: unexpected prefix low byte {:#x}; refusing to guess", cplo & 0xff));
    }
    let def_off = be_u32(b, object + 0x20)? as usize;
    let defs = object.checked_add(0x18).and_then(|p| p.checked_add(def_off)).ok_or("defs offset overflow")?;
    let dcplo = be_u32(b, defs + 0x0c)?;
    if dcplo != cplo {
        return Err("al/polygon1: definition display list disagrees with object header; refusing to patch".into());
    }
    let cphi = be_u32(b, object + 0x10)?;
    let prim_sz = be_u32(b, object + 0x28)? as usize;
    let prim_off = be_u32(b, object + 0x2c)? as usize;
    let prims = object.checked_add(0x24).and_then(|p| p.checked_add(prim_off)).ok_or("prims offset overflow")?;
    let old_buf = b.get(prims..prims + prim_sz).ok_or("al/polygon1 prims outside BRRES")?.to_vec();
    let nverts = be_u32(b, object + 0x40)? as usize;
    let new_stream = rewrite_neck_stream(&old_buf, vertex_stride(cplo, cphi), nverts)?;

    // Append the (larger) stream at the end of the BRRES and repoint the object at it.
    let new_pos = b.len().checked_add(0x1f).ok_or("BRRES size overflow")? & !0x1f;
    b.resize(new_pos, 0);
    b.extend_from_slice(&new_stream);
    while !b.len().is_multiple_of(0x20) {
        b.push(0);
    }
    if b.len() > u32::MAX as usize {
        return Err("BRRES exceeds 32-bit size after append".into());
    }
    let bres_len = b.len() as u32;
    put_u32(b, 8, bres_len)?;
    put_u32(b, object + 0x28, new_stream.len() as u32)?;
    put_u32(b, object + 0x2c, (new_pos - (object + 0x24)) as u32)?;
    let (cplo_new, flags_new) = ((cplo & !0xff) | 0x0d, (flags & !0xff) | 0x0d);
    put_u32(b, object + 0x0c, cplo_new)?;
    put_u32(b, object + 0x30, flags_new)?;
    put_u32(b, defs + 0x0c, cplo_new)?;
    Ok(format!(
        "al/polygon1: cplo {cplo:#x} -> {cplo_new:#x}, flags {flags:#x} -> {flags_new:#x}, prims {prim_sz}B @ {prims:#x} -> {}B @ {new_pos:#x} (3-byte prefix + GX_LOAD_INDX_C)",
        new_stream.len()
    ))
}

fn has_model_xtx(raw: &[u8]) -> Result<bool, String> {
    let Some(arc) = u8_entries(raw)?.into_iter().find(|e| e.name == "oarc/Alink.arc") else {
        return Ok(false);
    };
    Ok(u8_entries(&raw[arc.start..arc.end])?.iter().any(|e| e.name == "g3d/model.xtx"))
}

/// Full fresh-download pipeline in one pass: normalize vertex layouts (+ `al_inner` R/B swap),
/// rewrite the neck stream, then restore the vanilla `model.xtx` blob. Verified end to end
/// (LZ round-trip, `analyze` clean, neck fixed, xtx present) before returning the packed bytes.
///
/// The R/B swap is an involution with no detectable marker, so it is applied only when the
/// normalize stage actually patched objects in this run (the raw-download state). Running the
/// helper on an already-repaired archive is refused; running it on an intermediate archive
/// (normalize done earlier, neck/xtx still pending) finishes neck+xtx without re-swapping.
fn repair_all_packed(packed: &[u8], vanilla_packed: &[u8]) -> Result<Vec<u8>, String> {
    let raw = lz11_decode(packed)?;
    let (s, e) = brres_range(&raw)?;
    let mut bres = raw[s..e].to_vec();
    let patches = analyze(&bres)?;
    let neck_done = neck_is_fixed(&bres)?;
    if patches.ops.is_empty() && neck_done && has_model_xtx(&raw)? {
        return Err("already repaired (normalize clean, neck fixed, model.xtx present)".into());
    }
    if !patches.ops.is_empty() {
        print_patches(&patches);
        for op in &patches.ops {
            let dst = bres.get_mut(op.at..op.at + op.bytes.len()).ok_or("patch outside BRRES")?;
            dst.copy_from_slice(&op.bytes);
        }
        if swap_al_inner_rb(&mut bres)? {
            println!("al_inner: swapped R/B channels of the embedded RGB565 payload (skin rendered grey-blue)");
        }
    } else {
        println!("note: normalize already applied in an earlier run; al_inner R/B swap not re-applied (run repair-all on the raw download for the full pipeline)");
    }
    if !neck_done {
        let line = neck_rewrite(&mut bres)?;
        println!("{line}");
    }
    if !neck_is_fixed(&bres)? {
        return Err("internal error: neck still not fixed after rewrite".into());
    }
    let arc = u8_entries(&raw)?
        .into_iter()
        .find(|x| x.name == "oarc/Alink.arc")
        .ok_or("oarc/Alink.arc not found in ObjectPack U8")?;
    let new_inner = crate::linkle_mod_restore::replace_u8_entry(&raw[arc.start..arc.end], "g3d/model.brres", &bres)?;
    let new_raw = crate::linkle_mod_restore::replace_u8_entry(&raw, "oarc/Alink.arc", &new_inner)?;
    let vanilla_raw = lz11_decode(vanilla_packed)?;
    let restored = crate::linkle_mod_restore::restore_model_xtx(&new_raw, &vanilla_raw)?;
    let encoded = lz11_encode(&restored);
    let check = lz11_decode(&encoded)?;
    if check != restored {
        return Err("internal error: LZ11 round-trip mismatch".into());
    }
    let (cs, ce) = brres_range(&check)?;
    if !analyze(&check[cs..ce])?.ops.is_empty() || !neck_is_fixed(&check[cs..ce])? || !has_model_xtx(&check)? {
        return Err("internal error: repaired archive failed verification".into());
    }
    Ok(encoded)
}

fn repair_all(args: &[String]) -> Result<(), String> {
    let mut input: Option<&str> = None;
    let mut vanilla: Option<String> = None;
    let mut output: Option<String> = None;
    let mut in_place = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--vanilla" => {
                i += 1;
                vanilla = Some(args.get(i).ok_or("--vanilla needs a path")?.clone());
            }
            "--output" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output needs a path")?.clone());
            }
            "--in-place" => in_place = true,
            other if !other.starts_with("--") && input.is_none() => input = Some(other),
            other => return Err(format!("unexpected argument: {other}")),
        }
        i += 1;
    }
    let input = input.ok_or("repair-all needs an ObjectPack.arc.LZ path")?;
    let vanilla = vanilla.ok_or("repair-all needs --vanilla <vanilla ObjectPack.arc.LZ>")?;
    if in_place && output.is_some() {
        return Err("--in-place and --output are mutually exclusive".into());
    }
    let path = Path::new(input);
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let vanilla_packed = fs::read(&vanilla).map_err(|e| format!("{vanilla}: {e}"))?;
    let encoded = repair_all_packed(&packed, &vanilla_packed)?;
    let dest: PathBuf = if in_place {
        path.to_path_buf()
    } else {
        output.map(PathBuf::from).ok_or("repair-all needs --output <path> or --in-place")?
    };
    if in_place {
        let bak = PathBuf::from(format!("{}.bak-repair-all", path.display()));
        if bak.exists() {
            return Err(format!("backup already exists: {}; refusing to overwrite it", bak.display()));
        }
        fs::copy(path, &bak).map_err(|e| format!("backup {}: {e}", bak.display()))?;
        println!("backup of original mod file: {}", bak.display());
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp = PathBuf::from(format!("{}.tmp-linkle-fix", dest.display()));
    fs::write(&tmp, &encoded).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("install {}: {e}", dest.display()))?;
    println!("fully repaired file written: {} ({} -> {} bytes)", dest.display(), packed.len(), encoded.len());
    Ok(())
}

fn fix_neck(args: &[String]) -> Result<(), String> {
    let (input, output, in_place) = parse_io_args(args, "fix-neck")?;
    let input = input.as_str();
    let path = Path::new(input);
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw = lz11_decode(&packed)?;
    let (s, e) = brres_range(&raw)?;
    let mut bres = raw[s..e].to_vec();
    let line = neck_rewrite(&mut bres)?;
    println!("{line}");
    if !neck_is_fixed(&bres)? {
        return Err("internal error: polygon1 still not in vanilla layout after rewrite".into());
    }
    // The BRRES grew, so rebuild both enclosing U8 archives around it.
    let arc = u8_entries(&raw)?
        .into_iter()
        .find(|x| x.name == "oarc/Alink.arc")
        .ok_or("oarc/Alink.arc not found in ObjectPack U8")?;
    let new_inner = crate::linkle_mod_restore::replace_u8_entry(&raw[arc.start..arc.end], "g3d/model.brres", &bres)?;
    let new_raw = crate::linkle_mod_restore::replace_u8_entry(&raw, "oarc/Alink.arc", &new_inner)?;
    let encoded = lz11_encode(&new_raw);
    let check = lz11_decode(&encoded)?;
    if check != new_raw {
        return Err("internal error: LZ11 round-trip mismatch".into());
    }
    let (cs, ce) = brres_range(&check)?;
    if !neck_is_fixed(&check[cs..ce])? {
        return Err("internal error: rewritten archive failed verification".into());
    }
    // Other pending `fix` objects (on a not-yet-face-fixed archive) are fine to leave;
    // say so rather than failing the neck repair.
    let remaining = analyze(&check[cs..ce])?;
    if !remaining.ops.is_empty() {
        println!("note: {} object(s) still pending for `fix`", remaining.lines.len());
    }
    let dest: PathBuf = if in_place {
        path.to_path_buf()
    } else {
        output.map(PathBuf::from).ok_or("fix-neck needs --output <path> or --in-place")?
    };
    if in_place {
        let bak = PathBuf::from(format!("{}.bak-neck", path.display()));
        if bak.exists() {
            return Err(format!("backup already exists: {}; refusing to overwrite it", bak.display()));
        }
        fs::copy(path, &bak).map_err(|e| format!("backup {}: {e}", bak.display()))?;
        println!("backup of current mod file: {}", bak.display());
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp = PathBuf::from(format!("{}.tmp-linkle-fix", dest.display()));
    fs::write(&tmp, &encoded).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("install {}: {e}", dest.display()))?;
    println!("neck-repaired file written: {} ({} -> {} bytes)", dest.display(), packed.len(), encoded.len());
    Ok(())
}

fn face_ops(b: &[u8], mode: &str) -> Result<PatchSet, String> {
    if b.get(..4) != Some(b"bres") {
        return Err("expected BRRES".into());
    }
    let root_group = be_u16(b, 12)? as usize + 8;
    let mut set = PatchSet { lines: Vec::new(), ops: Vec::new() };
    let push = |set: &mut PatchSet, at: usize, old: u32, new: u32, field: &str, changes: &mut Vec<String>| {
        if old != new {
            changes.push(format!("{field} {old:#x} -> {new:#x}"));
            set.ops.push(Op { at, bytes: new.to_be_bytes().to_vec() });
        }
    };
    if mode == "stub" {
        // Convert TEX0 'al_face' to a v3 stub so the engine looks the real
        // texture up by name in its external blob instead of using the
        // embedded v1 data (diagnostic variant).
        for (group_name, group) in group_entries(b, root_group)? {
            if group_name != "Textures(NW4R)" {
                continue;
            }
            for (tex_name, dt) in group_entries(b, group)? {
                if tex_name != "al_face" {
                    continue;
                }
                if b.get(dt..dt + 4) != Some(b"TEX0") {
                    return Err("al_face TEX0 signature mismatch".into());
                }
                let version = be_u32(b, dt + 0x08)?;
                if version != 1 && version != 3 {
                    return Err(format!("al_face TEX0 unexpected version {version}"));
                }
                // Build a complete v3 stub header (0x80 bytes). The v3
                // user-data area (+0x40..) must hold the canonical stub
                // data; leaving the old CMPR pixels there crashes the
                // engine's texture parser. +0x0C (file-base offset) and
                // +0x14 (name offset) are file-specific and kept as-is.
                let mut tmpl = [0u8; 0x80];
                tmpl[0..4].copy_from_slice(b"TEX0");
                let words: [(usize, u32); 10] = [
                    (0x04, 0x0000_0080),
                    (0x08, 3),
                    (0x10, 0x60),
                    (0x1c, 0x0001_0001),
                    (0x20, 14),
                    (0x24, 1),
                    (0x34, 0x38),
                    (0x38, 0x1c),
                    (0x3c, 0x18),
                    (0x44, 0xffff_0000),
                ];
                for (off, val) in words {
                    tmpl[off..off + 4].copy_from_slice(&val.to_be_bytes());
                }
                tmpl[0x0c..0x10].copy_from_slice(&b[dt + 0x0c..dt + 0x10]);
                tmpl[0x14..0x18].copy_from_slice(&b[dt + 0x14..dt + 0x18]);
                let mut changes = Vec::new();
                for off in (0..0x80).step_by(4) {
                    let old = be_u32(b, dt + off)?;
                    let new = u32::from_be_bytes(tmpl[off..off + 4].try_into().unwrap());
                    let field = format!("tex0+{off:#x}");
                    push(&mut set, dt + off, old, new, &field, &mut changes);
                }
                if !changes.is_empty() {
                    set.lines.push(format!("tex0/al_face: {}", changes.join(", ")));
                }
                return Ok(set);
            }
        }
        return Err("TEX0 al_face not found".into());
    }
    if mode == "palette" {
        // Copy the vanilla white COLOR0 palette over al_face's color
        // array #0 (the mod's entries are black / yellow-transparent).
        for (group_name, group) in group_entries(b, root_group)? {
            if group_name != "3DModels(NW4R)" {
                continue;
            }
            for (model_name, model) in group_entries(b, group)? {
                if model_name != "al_face" {
                    continue;
                }
                let rel = be_u32(b, model + 0x10 + GROUP_COLORS * 4)? as i32;
                if rel <= 0 {
                    return Err("al_face has no Colors group".into());
                }
                let colors_at = model.checked_add(rel as usize).ok_or("colors group overflow")?;
                let entries = group_entries(b, colors_at)?;
                let (_name, entry) = entries.first().ok_or("al_face color array #0 missing")?;
                if be_u32(b, entry + 0x18)? != 5 {
                    return Err("al_face color array #0 unexpected format word".into());
                }
                let want: [u32; 3] = [0xffff_ff00, 0xffff_ffff, 0xffff_ff80];
                let mut changes = Vec::new();
                for (i, w) in want.iter().enumerate() {
                    let field = format!("color0[{i}]");
                    push(&mut set, entry + 0x20 + i * 4, be_u32(b, entry + 0x20 + i * 4)?, *w, &field, &mut changes);
                }
                if !changes.is_empty() {
                    set.lines.push(format!("al_face color0 palette: {}", changes.join(", ")));
                }
                return Ok(set);
            }
        }
        return Err("model al_face not found".into());
    }
    // tex3: restore TEX1/TEX2 routing for al_face/polygon0 on top of the
    // COLOR0/TEX0 normalization from `fix` (material al_face_m has three
    // texture refs: al_face, LmChaSkin, LmChaAdd).
    for (group_name, group) in group_entries(b, root_group)? {
        if group_name != "3DModels(NW4R)" {
            continue;
        }
        for (model_name, model) in group_entries(b, group)? {
            if model_name != "al_face" {
                continue;
            }
            let rel = be_u32(b, model + 0x10 + GROUP_OBJECTS * 4)? as i32;
            if rel <= 0 {
                return Err("al_face has no Objects group".into());
            }
            let objects_at = model.checked_add(rel as usize).ok_or("objects group overflow")?;
            for (object_name, object) in group_entries(b, objects_at)? {
                if object_name != "polygon0" {
                    continue;
                }
                if be_u16(b, object + 0x4c)? != 0 {
                    return Err("run `fix` first: polygon0 color0 id is not restored yet".into());
                }
                let cphi = be_u32(b, object + 0x10)?;
                let specs = be_u32(b, object + 0x14)?;
                let flags = be_u32(b, object + 0x30)?;
                let def_off = be_u32(b, object + 0x20)? as usize;
                let defs =
                    object.checked_add(0x18).and_then(|p| p.checked_add(def_off)).ok_or("defs offset overflow")?;
                let (dcphi, dspecs) = (be_u32(b, defs + 0x12)?, be_u32(b, defs + 0x1b)?);
                if dcphi != cphi || dspecs != specs {
                    return Err("polygon0 defs disagree with header; refusing".into());
                }
                let mut changes = Vec::new();
                push(&mut set, object + 0x10, cphi, 0x2a, "cphi", &mut changes);
                push(&mut set, object + 0x14, specs, 0x35, "specs", &mut changes);
                push(&mut set, object + 0x30, flags, 0xee0d, "flags", &mut changes);
                push(&mut set, defs + 0x12, dcphi, 0x2a, "def-cphi", &mut changes);
                push(&mut set, defs + 0x1b, dspecs, 0x35, "def-specs", &mut changes);
                for (i, want) in [(1usize, 1i16), (2usize, 2i16)] {
                    let at = object + 0x50 + i * 2;
                    let old = be_u16(b, at)? as i16;
                    if old != want {
                        changes.push(format!("uv{i} id {old} -> {want}"));
                        set.ops.push(Op { at, bytes: want.to_be_bytes().to_vec() });
                    }
                }
                if !changes.is_empty() {
                    set.lines.push(format!("al_face/polygon0: {}", changes.join(", ")));
                }
                return Ok(set);
            }
            return Err("al_face/polygon0 not found".into());
        }
    }
    Err("model al_face not found".into())
}

fn group_entries(b: &[u8], base: usize) -> Result<Vec<(String, usize)>, String> {
    let total = be_u32(b, base)? as usize;
    let declared = be_u32(b, base + 4)? as usize;
    let count = ((total - 0x18) / 0x10).min(declared);
    if count > 100_000 {
        return Err(format!("invalid BRRES group count {count}"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = base.checked_add(0x18 + i * 0x10).ok_or("BRRES entry overflow")?;
        if be_u16(b, p)? == 0xffff {
            break;
        }
        let raw_name = be_u32(b, p + 8)? as i32;
        if raw_name == -65536 {
            break;
        }
        let name = read_name(b, base, raw_name)
            .map_err(|e| format!("{e} at base={base:#x} entry={i} raw_name={raw_name:#x}"))?;
        let rel = be_u32(b, p + 12)? as i32;
        let data =
            if rel >= 0 { base.checked_add(rel as usize) } else { base.checked_sub(rel.unsigned_abs() as usize) }
                .ok_or("BRRES relative data offset overflow")?;
        if data >= b.len() {
            return Err("BRRES data offset outside file".into());
        }
        out.push((name, data));
    }
    Ok(out)
}

fn read_name(b: &[u8], base: usize, rel: i32) -> Result<String, String> {
    let pos = if rel >= 0 { base.checked_add(rel as usize) } else { base.checked_sub(rel.unsigned_abs() as usize) }
        .ok_or("BRRES relative name offset overflow")?;
    let tail = b.get(pos..).ok_or("BRRES name outside file")?;
    let end = tail.iter().position(|v| *v == 0).ok_or("unterminated BRRES name")?;
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}

fn be_u16(b: &[u8], p: usize) -> Result<u16, String> {
    let s = b.get(p..p + 2).ok_or("truncated BRRES u16")?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32(b: &[u8], p: usize) -> Result<u32, String> {
    let s = b.get(p..p + 4).ok_or("truncated data u32")?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Nintendo LZ11 encoder using literal runs only (always valid, just larger).
pub(crate) fn lz11_encode(data: &[u8]) -> Vec<u8> {
    let size = data.len();
    let mut out = Vec::with_capacity(size + size / 8 + 16);
    out.push(0x11);
    if size <= 0x00ff_ffff {
        out.push((size & 0xff) as u8);
        out.push(((size >> 8) & 0xff) as u8);
        out.push(((size >> 16) & 0xff) as u8);
    } else {
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(&(size as u32).to_le_bytes());
    }
    for chunk in data.chunks(8) {
        out.push(0x00);
        out.extend_from_slice(chunk);
    }
    out
}

pub(crate) fn lz11_decode(src: &[u8]) -> Result<Vec<u8>, String> {
    if src.len() < 8 || src[0] != 0x11 {
        return Err("expected Nintendo LZ11 stream (0x11 header)".into());
    }
    let mut size = (src[1] as usize) | ((src[2] as usize) << 8) | ((src[3] as usize) << 16);
    let mut pos = 4;
    if size == 0 {
        if src.len() < 8 {
            return Err("truncated extended LZ11 header".into());
        }
        size = u32::from_le_bytes(src[4..8].try_into().unwrap()) as usize;
        pos = 8;
    }
    if size == 0 || size > 512 * 1024 * 1024 {
        return Err(format!("invalid or unreasonable LZ11 output size: {size}"));
    }
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        let flags = *src.get(pos).ok_or("truncated LZ11 flags")?;
        pos += 1;
        for bit in (0..8).rev() {
            if out.len() == size {
                break;
            }
            if flags & (1 << bit) == 0 {
                out.push(*src.get(pos).ok_or("truncated LZ11 literal")?);
                pos += 1;
                continue;
            }
            let a = *src.get(pos).ok_or("truncated LZ11 back-reference")? as usize;
            let b = *src.get(pos + 1).ok_or("truncated LZ11 back-reference")? as usize;
            pos += 2;
            let hi = a >> 4;
            let (len, disp) = if hi >= 2 {
                (hi + 1, ((a & 0x0f) << 8 | b) + 1)
            } else if hi == 0 {
                let c = *src.get(pos).ok_or("truncated LZ11 long back-reference")? as usize;
                pos += 1;
                (((a & 0x0f) << 4 | (b >> 4)) + 0x11, ((b & 0x0f) << 8 | c) + 1)
            } else {
                let c = *src.get(pos).ok_or("truncated LZ11 long back-reference")? as usize;
                let d = *src.get(pos + 1).ok_or("truncated LZ11 long back-reference")? as usize;
                pos += 2;
                (((a & 0x0f) << 12 | b << 4 | (c >> 4)) + 0x111, ((c & 0x0f) << 8 | d) + 1)
            };
            if disp > out.len() || len > size - out.len() {
                return Err(format!("invalid LZ11 back-reference at input {pos:#x}: length {len}, distance {disp}"));
            }
            for _ in 0..len {
                let byte = out[out.len() - disp];
                out.push(byte);
            }
        }
    }
    Ok(out)
}

pub(crate) fn u8_entries(b: &[u8]) -> Result<Vec<Entry>, String> {
    if b.get(..4) != Some(&[0x55, 0xaa, 0x38, 0x2d]) {
        let head = b.iter().take(16).map(|v| format!("{v:02x}")).collect::<Vec<_>>().join(" ");
        return Err(format!("LZ11 output is not a U8 archive; size={} header={head}", b.len()));
    }
    let node_start = be_u32(b, 4)? as usize;
    let name_end = node_start.checked_add(be_u32(b, 8)? as usize).ok_or("U8 header size overflow")?;
    let data_start = be_u32(b, 12)? as usize;
    let count = be_u32(b, node_start + 8)? as usize;
    if count == 0 || count > 100_000 {
        return Err(format!("invalid U8 node count: {count}"));
    }
    let table_end = node_start
        .checked_add(count.checked_mul(12).ok_or("U8 node table overflow")?)
        .ok_or("U8 node table overflow")?;
    if table_end > name_end || name_end > data_start || data_start > b.len() {
        return Err(format!("invalid U8 ranges: nodes={count}, table={table_end:#x}, names_end={name_end:#x}, data={data_start:#x}, size={:#x}", b.len()));
    }
    let mut out = Vec::new();
    let mut dirs: Vec<(usize, String)> = vec![(count, String::new())];
    for i in 1..count {
        while dirs.last().is_some_and(|(end, _)| *end <= i) {
            dirs.pop();
        }
        let p = node_start + i * 12;
        let type_name = be_u32(b, p)?;
        let kind = type_name >> 24;
        let noff = (type_name & 0x00ff_ffff) as usize;
        let names = b.get(table_end..name_end).ok_or("U8 name table out of range")?;
        let tail = names.get(noff..).ok_or("U8 name offset out of range")?;
        let nul = tail.iter().position(|&v| v == 0).ok_or("unterminated U8 name")?;
        let name = String::from_utf8_lossy(&tail[..nul]).into_owned();
        let prefix = &dirs.last().ok_or("invalid U8 directory stack")?.1;
        let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let a = be_u32(b, p + 4)? as usize;
        let z = be_u32(b, p + 8)? as usize;
        match kind {
            1 => {
                if z <= i || z > count {
                    return Err(format!("invalid U8 directory end index {z} at node {i}"));
                }
                dirs.push((z, path));
            }
            0 => {
                if a < data_start || a.checked_add(z).is_none_or(|end| end > b.len()) {
                    return Err(format!("invalid U8 file range {a:#x}+{z:#x} at node {i}"));
                }
                out.push(Entry { name: path, start: a, end: a + z });
            }
            _ => return Err(format!("unknown U8 node kind {kind} at node {i}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_tail_layout_recovers_al_face_polygon0_stream() {
        // Synthetic 10-byte skinned stream matching al_face/polygon0:
        // [pnm, tm1, tm2, pos:u16, nrm:u16, tex0:u8 (0..2), tex1:u8 (0), tex2:u8 (0)], no col0.
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0x30, 0x00, 0x00, 0xb0, 0x78]); // GX_LOAD_INDX_C
        buf.extend_from_slice(&[0x90, 0x00, 0x03]); // GX_TRIANGLES count=3
        buf.extend_from_slice(&[0x00, 0x1e, 0x1e, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00]);
        buf.extend_from_slice(&[0x00, 0x1e, 0x1e, 0x00, 0x02, 0x00, 0x01, 0x01, 0x00, 0x00]);
        buf.extend_from_slice(&[0x00, 0x1e, 0x1e, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00]);
        buf.extend_from_slice(&[0x00; 4]);
        let got = infer_tail_layout(&buf, 3, 3, 3, 3, 4, 4, 2, &[3, 1, 1], 0).unwrap();
        assert_eq!(got, TailLayout { col0_fmt: 0, tex_fmts: vec![2, 2, 2], stride: 10 });
    }

    #[test]
    fn rewrite_neck_stream_inserts_texmtx_bytes_and_postmtx_loads() {
        // Synthetic 5-byte-vertex stream matching al/polygon1:
        // [pnm, pos, nrm, col, tex0] with one GX_LOAD_INDX_A (idx=58, addr=24, size=12).
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0x20, 0x00, 0x3a, 0xb0, 0x18]);
        buf.extend_from_slice(&[0x90, 0x00, 0x03]);
        buf.extend_from_slice(&[0x09, 0x0f, 0x00, 0x21, 0x00]);
        buf.extend_from_slice(&[0x00, 0x25, 0x02, 0x21, 0x02]);
        buf.extend_from_slice(&[0x18, 0x1f, 0x01, 0x21, 0x01]);
        buf.extend_from_slice(&[0x00; 4]);
        let got = rewrite_neck_stream(&buf, 5, 3).unwrap();
        let mut want = Vec::new();
        want.extend_from_slice(&[0x30, 0x00, 0x3a, 0xb0, 0x90]); // C load: addr 24+120=144
        want.extend_from_slice(&[0x20, 0x00, 0x3a, 0xb0, 0x18]); // original A load
        want.extend_from_slice(&[0x90, 0x00, 0x03]);
        want.extend_from_slice(&[0x09, 0x27, 0x27, 0x0f, 0x00, 0x21, 0x00]); // tm = 9+30
        want.extend_from_slice(&[0x00, 0x1e, 0x1e, 0x25, 0x02, 0x21, 0x02]); // tm = 0+30
        want.extend_from_slice(&[0x18, 0x36, 0x36, 0x1f, 0x01, 0x21, 0x01]); // tm = 24+30
        assert_eq!(got, want);
    }

    #[test]
    fn swap_rb565_payload_exchanges_red_and_blue() {
        // Peach texel (231,182,140) as RGB565 0xE5B1 swaps to 0x8DBC (the grey-blue it rendered as).
        let mut data = vec![0xe5, 0xb1, 0x00, 0x00];
        swap_rb565_payload(&mut data);
        assert_eq!(data, vec![0x8d, 0xbc, 0x00, 0x00]);
        swap_rb565_payload(&mut data);
        assert_eq!(data, vec![0xe5, 0xb1, 0x00, 0x00]); // involution
    }

    #[test]
    fn infer_tail_layout_prefers_smallest_valid_stride_on_ties() {
        // Synthetic 4-byte stream matching al/polygon12: [pnm, pos:u8, nrm:u8, tex0:u8].
        let mut buf = vec![0x90, 0x00, 0x03];
        buf.extend_from_slice(&[0x03, 0x01, 0x01, 0x02]);
        buf.extend_from_slice(&[0x06, 0x02, 0x01, 0x01]);
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        buf.resize(48, 0);
        let got = infer_tail_layout(&buf, 3, 1, 2, 2, 3, 2, 1058, &[3], 0).unwrap();
        assert_eq!(got, TailLayout { col0_fmt: 0, tex_fmts: vec![2], stride: 4 });
    }
}
