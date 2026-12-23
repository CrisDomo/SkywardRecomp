//! Restore Alink's external texture blob from the player's vanilla ObjectPack into the Linkle archive.
//!
//! Linkle's custom `model.brres` references shared Alink skin textures, but the mod's `Alink.arc` omits
//! `g3d/model.xtx`. Its embedded `al_face` TEX0 contains only the skin base; the absent external blob leaves
//! the face overlays unavailable. This command adds the vanilla blob while preserving the repaired Linkle BRRES.
use crate::linkle_mod_fix::{lz11_decode, lz11_encode, u8_entries};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const U8_MAGIC: [u8; 4] = [0x55, 0xaa, 0x38, 0x2d];
const NODE_START: usize = 0x20;
const DATA_ALIGN: usize = 0x20;

pub fn main(args: &[String]) -> Result<(), String> {
    let input = args.first().ok_or("restore-xtx needs a repaired Linkle ObjectPack.arc.LZ")?;
    let mut vanilla: Option<&str> = None;
    let mut output: Option<&str> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--vanilla" => {
                i += 1;
                vanilla = Some(args.get(i).ok_or("--vanilla needs a vanilla ObjectPack.arc.LZ")?);
            }
            "--output" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output needs a path")?);
            }
            other => return Err(format!("unexpected restore-xtx argument: {other}")),
        }
        i += 1;
    }
    let vanilla = vanilla.ok_or("restore-xtx needs --vanilla <vanilla ObjectPack.arc.LZ>")?;
    let output = Path::new(output.ok_or("restore-xtx needs --output <path>")?);
    if output == Path::new(input) {
        return Err("restore-xtx output must be a different path from its input".into());
    }
    if output.exists() {
        return Err(format!("output already exists; choose a fresh path: {}", output.display()));
    }

    let mod_packed = fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let vanilla_packed = fs::read(vanilla).map_err(|e| format!("{vanilla}: {e}"))?;
    let mod_raw = lz11_decode(&mod_packed)?;
    let vanilla_raw = lz11_decode(&vanilla_packed)?;
    let restored_raw = restore_model_xtx(&mod_raw, &vanilla_raw)?;
    let encoded = lz11_encode(&restored_raw);
    if lz11_decode(&encoded)? != restored_raw {
        return Err("internal error: LZ11 round-trip mismatch".into());
    }
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let temp = PathBuf::from(format!("{}.tmp-linkle-xtx", output.display()));
    fs::write(&temp, &encoded).map_err(|e| format!("{}: {e}", temp.display()))?;
    fs::rename(&temp, output).map_err(|e| format!("install {}: {e}", output.display()))?;
    println!(
        "restored Alink/g3d/model.xtx from vanilla: {} ({} -> {} bytes)",
        output.display(),
        mod_packed.len(),
        encoded.len()
    );
    Ok(())
}

fn read_entry<'a>(archive: &'a [u8], path: &str) -> Result<&'a [u8], String> {
    let entry = u8_entries(archive)?
        .into_iter()
        .find(|e| e.name == path)
        .ok_or_else(|| format!("U8 entry not found: {path}"))?;
    archive.get(entry.start..entry.end).ok_or_else(|| format!("U8 entry outside archive: {path}"))
}

/// Add/replace the external Alink texture blob without changing any other file payload.
pub(crate) fn restore_model_xtx(mod_pack: &[u8], vanilla_pack: &[u8]) -> Result<Vec<u8>, String> {
    let vanilla_alink = read_entry(vanilla_pack, "oarc/Alink.arc")?;
    let vanilla_xtx = read_entry(vanilla_alink, "g3d/model.xtx")?;
    let mod_alink = read_entry(mod_pack, "oarc/Alink.arc")?;
    let mod_brres = read_entry(mod_alink, "g3d/model.brres")?.to_vec();

    let new_alink = replace_u8_entry(mod_alink, "g3d/model.xtx", vanilla_xtx)?;
    let new_pack = replace_u8_entry(mod_pack, "oarc/Alink.arc", &new_alink)?;
    let restored_alink = read_entry(&new_pack, "oarc/Alink.arc")?;
    let restored_xtx = read_entry(restored_alink, "g3d/model.xtx")?;
    if restored_xtx != vanilla_xtx {
        return Err("internal error: restored model.xtx differs from vanilla".into());
    }
    if read_entry(restored_alink, "g3d/model.brres")? != mod_brres {
        return Err("internal error: Linkle model.brres changed while restoring model.xtx".into());
    }
    Ok(new_pack)
}

pub(crate) fn replace_u8_entry(archive: &[u8], target: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut files = BTreeMap::new();
    for entry in u8_entries(archive)? {
        let payload =
            archive.get(entry.start..entry.end).ok_or_else(|| format!("U8 entry outside archive: {}", entry.name))?;
        if files.insert(entry.name.clone(), payload.to_vec()).is_some() {
            return Err(format!("duplicate U8 entry: {}", entry.name));
        }
    }
    files.insert(target.to_owned(), data.to_vec());
    build_u8(&files)
}

enum Tree {
    Directory(BTreeMap<String, Tree>),
    File(Vec<u8>),
}

fn insert_file(tree: &mut Tree, parts: &[&str], data: &[u8]) -> Result<(), String> {
    let Some((name, rest)) = parts.split_first() else {
        return Err("empty U8 path".into());
    };
    if name.is_empty() || *name == "." || *name == ".." || name.contains('/') {
        return Err(format!("invalid U8 path component: {name:?}"));
    }
    let Tree::Directory(children) = tree else {
        return Err(format!("U8 file blocks a parent directory: {name}"));
    };
    if rest.is_empty() {
        if children.contains_key(*name) {
            return Err(format!("duplicate or conflicting U8 path: {}", parts.join("/")));
        }
        children.insert((*name).to_owned(), Tree::File(data.to_vec()));
        return Ok(());
    }
    let child = children.entry((*name).to_owned()).or_insert_with(|| Tree::Directory(BTreeMap::new()));
    insert_file(child, rest, data)
}

struct Node {
    name: String,
    parent: usize,
    dir_end: Option<usize>,
    data: Option<Vec<u8>>,
    name_offset: usize,
    data_offset: usize,
}

fn collect_nodes(tree: &Tree, name: String, parent: usize, nodes: &mut Vec<Node>) -> usize {
    let index = nodes.len();
    match tree {
        Tree::Directory(children) => {
            nodes.push(Node { name, parent, dir_end: Some(0), data: None, name_offset: 0, data_offset: 0 });
            for (child_name, child) in children {
                collect_nodes(child, child_name.clone(), index, nodes);
            }
            nodes[index].dir_end = Some(nodes.len());
        }
        Tree::File(data) => {
            nodes.push(Node { name, parent, dir_end: None, data: Some(data.clone()), name_offset: 0, data_offset: 0 })
        }
    }
    index
}

fn align_up(value: usize, align: usize) -> Result<usize, String> {
    value.checked_add(align - 1).map(|n| n & !(align - 1)).ok_or("U8 archive size overflow".into())
}

/// Rebuild a canonical U8 from its file entries, with aligned payloads and correct directory spans.
fn build_u8(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    if files.is_empty() {
        return Err("cannot build an empty U8 archive".into());
    }
    let mut tree = Tree::Directory(BTreeMap::new());
    for (path, data) in files {
        insert_file(&mut tree, &path.split('/').collect::<Vec<_>>(), data)?;
    }
    let mut nodes = Vec::new();
    collect_nodes(&tree, String::new(), 0, &mut nodes);
    if nodes.len() > 100_000 {
        return Err(format!("too many U8 nodes: {}", nodes.len()));
    }

    let mut names = vec![0]; // root directory name
    for node in nodes.iter_mut().skip(1) {
        node.name_offset = names.len();
        names.extend_from_slice(node.name.as_bytes());
        names.push(0);
        if node.name_offset > 0x00ff_ffff {
            return Err("U8 name table exceeds 24-bit offsets".into());
        }
    }
    let node_bytes = nodes.len().checked_mul(12).ok_or("U8 node table overflow")?;
    let header_size = node_bytes.checked_add(names.len()).ok_or("U8 header size overflow")?;
    let data_start = align_up(NODE_START.checked_add(header_size).ok_or("U8 header size overflow")?, DATA_ALIGN)?;
    if header_size > u32::MAX as usize || data_start > u32::MAX as usize {
        return Err("U8 archive exceeds 32-bit offsets".into());
    }
    let mut end = data_start;
    for node in &mut nodes {
        if let Some(data) = &node.data {
            end = align_up(end, DATA_ALIGN)?;
            node.data_offset = end;
            end = end.checked_add(data.len()).ok_or("U8 payload size overflow")?;
            if end > u32::MAX as usize {
                return Err("U8 archive exceeds 32-bit offsets".into());
            }
        }
    }

    let mut out = vec![0u8; end];
    out[..4].copy_from_slice(&U8_MAGIC);
    put_be32(&mut out, 4, NODE_START as u32);
    put_be32(&mut out, 8, header_size as u32);
    put_be32(&mut out, 12, data_start as u32);
    let names_at = NODE_START + node_bytes;
    out[names_at..names_at + names.len()].copy_from_slice(&names);
    for (index, node) in nodes.iter().enumerate() {
        let at = NODE_START + index * 12;
        let is_dir = node.dir_end.is_some();
        put_be32(&mut out, at, (if is_dir { 0x0100_0000 } else { 0 }) | node.name_offset as u32);
        put_be32(&mut out, at + 4, node.parent as u32);
        let size_or_end = if let Some(dir_end) = node.dir_end {
            dir_end as u32
        } else {
            node.data.as_ref().map_or(0, |d| d.len() as u32)
        };
        if !is_dir {
            put_be32(&mut out, at + 4, node.data_offset as u32);
        }
        put_be32(&mut out, at + 8, size_or_end);
        if let Some(data) = &node.data {
            out[node.data_offset..node.data_offset + data.len()].copy_from_slice(data);
        }
    }
    Ok(out)
}

fn put_be32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(files: &[(&str, &[u8])]) -> Vec<u8> {
        let map = files.iter().map(|(p, d)| ((*p).to_owned(), d.to_vec())).collect();
        build_u8(&map).unwrap()
    }

    #[test]
    fn restore_model_xtx_preserves_linkle_payloads_and_other_outer_files() {
        let vanilla_alink = packed(&[
            ("g3d/model.brres", b"vanilla model"),
            ("g3d/model.xtx", b"vanilla external textures"),
            ("dat/other.bin", b"other"),
        ]);
        let mod_alink = packed(&[("g3d/model.brres", b"Linkle model"), ("dat/custom.bin", b"keep me")]);
        let vanilla = packed(&[("oarc/Alink.arc", &vanilla_alink), ("other.arc", b"vanilla outer")]);
        let linkle = packed(&[("oarc/Alink.arc", &mod_alink), ("other.arc", b"Linkle outer")]);

        let fixed = restore_model_xtx(&linkle, &vanilla).unwrap();
        let alink = read_entry(&fixed, "oarc/Alink.arc").unwrap();
        assert_eq!(read_entry(alink, "g3d/model.xtx").unwrap(), b"vanilla external textures");
        assert_eq!(read_entry(alink, "g3d/model.brres").unwrap(), b"Linkle model");
        assert_eq!(read_entry(alink, "dat/custom.bin").unwrap(), b"keep me");
        assert_eq!(read_entry(&fixed, "other.arc").unwrap(), b"Linkle outer");
    }

    #[test]
    fn u8_rebuild_rejects_conflicting_paths() {
        let mut files = BTreeMap::new();
        files.insert("a".to_owned(), b"file".to_vec());
        files.insert("a/b".to_owned(), b"child".to_vec());
        assert!(build_u8(&files).unwrap_err().contains("blocks a parent"));
    }
}
