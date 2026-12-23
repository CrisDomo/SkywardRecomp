//! Shader preparation checks on made-up game files (a synthetic U8 shader archive, a BNSH container, a RomFS image):
//! no game files are used. The production parser text is cut out of runtime/nvn/shader_prep.c and compiled.

use skyward_repotests::*;
use std::fs;

macro_rules! h {
    ($f:literal) => {
        include_str!(concat!("../harness/", $f))
    };
}

fn zeros(n: usize) -> Vec<u8> {
    vec![0; n]
}

/// Skyward Sword HD's shader archive: the stage codes of its program files are found where the game hands them to NVN.
#[test]
fn ss_shader_arc() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/shader_prep.c");
    let part = between(
        &source,
        "// ------------------------------------------------------------------ SS shader archive",
        "// (end of the archive parser",
    );

    // a program file: header, stage table at 0x90, one block per stage (code at +0x880)
    fn program(codes: &[&[u8]]) -> Vec<u8> {
        let mut f = zeros(0x90 + 0x90 * codes.len());
        le32(&mut f, 0, 0x19866891);
        le32(&mut f, 0x4c, codes.len() as u32);
        for (i, c) in codes.iter().enumerate() {
            let boff = f.len();
            f.extend(zeros(0x880));
            f.extend_from_slice(c);
            let e = 0x90 + 0x90 * i;
            le32(&mut f, e, (0x880 + c.len()) as u32);
            le32(&mut f, e + 4, boff as u32);
            le32(&mut f, e + 0x38, c.len() as u32);
            le32(&mut f, e + 0x3c, 0x880);
        }
        f
    }
    // U8: header, node table (root + files), data
    fn u8(files: &[Vec<u8>]) -> (Vec<u8>, Vec<usize>) {
        let nodes = 1 + files.len();
        let root = 0x20;
        let data = (root + 12 * nodes + 0x1f) & !0x1f;
        let mut a = zeros(data);
        put(&mut a, 0, &[0x55, 0xaa, 0x38, 0x2d]);
        be32(&mut a, 4, root as u32);
        a[root] = 1;
        be32(&mut a, root + 8, nodes as u32);
        let mut offs = Vec::new();
        for (i, f) in files.iter().enumerate() {
            offs.push(a.len());
            let at = root + 12 * (i + 1);
            let here = a.len() as u32;
            be32(&mut a, at + 4, here);
            be32(&mut a, at + 8, f.len() as u32);
            a.extend_from_slice(f);
            a.extend(zeros(pad_to(f.len(), 0x20)));
        }
        (a, offs)
    }
    let hdr = |fill: u8, n: usize| {
        let mut v = vec![0x78, 0x56, 0x34, 0x12];
        v.extend(zeros(0x2c));
        v.extend(vec![fill; n]);
        v
    };
    let (vs, fs_, cs) = (hdr(b'V', 0xd0), hdr(b'F', 0x1d0), hdr(b'C', 0x50));
    let mut other = 2u32.to_le_bytes().to_vec();
    other.extend(zeros(0x100)); // (the archive's other files: not programs)
    let (arc, offs) = u8(&[program(&[&vs, &fs_]), other, program(&[&cs])]);
    let mut want = vec![
        (offs[0] + 0x90 * 3 + 0x880, vs.len()),
        (offs[0] + 0x90 * 3 + 0x880 * 2 + vs.len(), fs_.len()),
        (offs[2] + 0x90 * 2 + 0x880, cs.len()),
    ];
    want.sort();

    let dir = Scratch::new("ssarc");
    fs::write(dir.path("arc.bin"), &arc).unwrap();
    let text = format!("#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n{part}{}", h!("ss_arc_main.c"));
    let asan = if cfg!(windows) { "-O1" } else { "-fsanitize=address" };
    let exe = compile_text(&dir, "t.c", &text, &["-std=gnu11", asan], &[]);
    let arc_path = dir.path("arc.bin");
    let r = run(&exe, &[&arc_path.to_string_lossy()]);
    assert!(r.ok(), "{}", r.both());
    let out: Vec<&str> = r.stdout.split('\n').collect();
    let n3 = out.iter().position(|l| *l == "n 3").expect("n 3 line");
    let full = &out[..=n3];
    let mut got: Vec<(usize, usize)> = full[..full.len() - 1]
        .iter()
        .map(|l| {
            let mut it = l.split_whitespace().map(|x| x.parse::<usize>().unwrap());
            (it.next().unwrap(), it.next().unwrap())
        })
        .collect();
    got.sort();
    assert_eq!(got, want, "{out:?}");
    assert!(out.contains(&"cut 1"), "{out:?}");
    for (off, _) in got {
        assert_eq!(&arc[off..off + 4], &[0x78, 0x56, 0x34, 0x12], "the NVN code header starts each stage at {off}");
    }
}

/// Shader preparation's index of the game files' shaders, on a made-up RomFS image.
#[test]
fn shader_index() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/shader_prep.c");
    let start = source.find("uint64_t shader_code_hash(").expect("shader_code_hash");
    let hash_fn = &source[start..start + source[start..].find("\n}\n").unwrap() + 3];
    let index = between(
        &source,
        "// ------------------------------------------------------------------ index of the game files",
        "// ------------------------------------------------------------------ cache tags",
    );

    // One BNSH container with one program whose vertex stage's code is 0x60 bytes (0x40 code + 0x20 constants).
    fn bnsh(seed: u32) -> (Vec<u8>, Vec<u8>) {
        let mut d = zeros(0x1100);
        put(&mut d, 0, b"BNSH\0\0\0\0");
        put(&mut d, 0xC, &[0xff, 0xfe]);
        le16(&mut d, 0x16, 0x20);
        let len = d.len() as u32;
        le32(&mut d, 0x1C, len);
        put(&mut d, 0x20, b"grsc");
        le32(&mut d, 0x3C, 1);
        le64(&mut d, 0x40, 0x80);
        le64(&mut d, 0x90, 0x100);
        le64(&mut d, 0x108, 0x140);
        le64(&mut d, 0x148, 0x200);
        le64(&mut d, 0x150, 0x1000);
        le32(&mut d, 0x158, 0x100);
        le32(&mut d, 0x200 + 0x6FC, 0x20);
        le32(&mut d, 0x200 + 0x700, 0x40);
        let code: Vec<u8> = (0..0x60u32).map(|i| ((i * 7 + seed) & 0xFF) as u8).collect();
        put(&mut d, 0x1000, &code);
        (d, code)
    }
    // One GLSLC output: a header, then one GPU-code section: control (0x880 bytes), then the 0x60-byte code.
    fn glslc(code: &[u8]) -> Vec<u8> {
        let mut ctl = zeros(0x880);
        le32(&mut ctl, 0x6FC, 0x20);
        le32(&mut ctl, 0x700, 0x40);
        let mut sec = ctl.clone();
        sec.extend_from_slice(code);
        let mut head = zeros(0x120);
        put(&mut head, 0, &[0x91, 0x68, 0x86, 0x19]);
        let total = (head.len() + sec.len()) as u32;
        le32(&mut head, 0x44, total);
        le32(&mut head, 0x4C, 1);
        le32(&mut head, 0x90, sec.len() as u32);
        le32(&mut head, 0x94, 0x120);
        le32(&mut head, 0x98, 0);
        le32(&mut head, 0xC0, 0);
        le32(&mut head, 0xC4, ctl.len() as u32);
        le32(&mut head, 0xC8, code.len() as u32);
        le32(&mut head, 0xCC, ctl.len() as u32);
        head.extend(sec);
        head
    }
    // A Wii U U8 archive (big-endian): header, root node, one node per file, names, then the files (32-byte aligned).
    fn u8_archive(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut strings = vec![0u8];
        let mut names = Vec::new();
        for (name, _) in files {
            names.push(strings.len() as u32);
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
        }
        let count = files.len() as u32 + 1;
        let table = count as usize * 12 + strings.len();
        let data_off = (0x20 + table + 0x1F) & !0x1F;
        let mut nodes: Vec<u8> = [0x01000000u32, 0, count].iter().flat_map(|v| v.to_be_bytes()).collect();
        let mut data = Vec::new();
        for ((_, body), name) in files.iter().zip(&names) {
            data.extend(zeros(pad_to(data.len(), 0x20)));
            nodes.extend([*name, data.len() as u32, body.len() as u32].iter().flat_map(|v| v.to_be_bytes()));
            data.extend_from_slice(body);
        }
        let mut arc: Vec<u8> =
            [0x55AA382Du32, 0x20, table as u32, data_off as u32].iter().flat_map(|v| v.to_be_bytes()).collect();
        arc.extend(zeros(16));
        arc.extend(nodes);
        arc.extend(strings);
        arc.extend(zeros(data_off - arc.len()));
        arc.extend(data);
        arc
    }
    // A RomFS image: header, one directory, the files' table, then their data (16-byte aligned).
    fn romfs_image(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let (mut data, mut meta) = (Vec::new(), Vec::new());
        for (name, body) in files {
            data.extend(zeros(pad_to(data.len(), 16)));
            let n = name.as_bytes();
            meta.extend(0u32.to_le_bytes());
            meta.extend(0xFFFFFFFFu32.to_le_bytes());
            meta.extend((data.len() as u64).to_le_bytes());
            meta.extend((body.len() as u64).to_le_bytes());
            meta.extend(0xFFFFFFFFu32.to_le_bytes());
            meta.extend((n.len() as u32).to_le_bytes());
            meta.extend_from_slice(n);
            meta.extend(zeros(pad_to(n.len(), 4)));
            data.extend_from_slice(body);
        }
        let dmeta: Vec<u8> =
            [0u32, 0xFFFFFFFF, 0xFFFFFFFF, 0, 0xFFFFFFFF, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let fmeta_off = 0x50 + dmeta.len();
        let data_off = (fmeta_off + meta.len() + 0xF) & !0xF;
        let head: Vec<u8> = [
            0x50u64,
            0x50,
            0,
            0x50,
            dmeta.len() as u64,
            fmeta_off as u64,
            0,
            fmeta_off as u64,
            meta.len() as u64,
            data_off as u64,
        ]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
        let mut img = head;
        img.extend(dmeta);
        img.extend(meta);
        img.extend(zeros(data_off - img.len()));
        img.extend(data);
        img
    }

    let dir = Scratch::new("shaderindex");
    let (a, code_a) = bnsh(1);
    let (b, code_b) = bnsh(2);
    let code_c: Vec<u8> = (0..0x60u32).map(|i| ((i * 11 + 5) & 0xFF) as u8).collect();
    let mut cache_file = zeros(0x10);
    cache_file.extend(glslc(&code_c));
    let arc = u8_archive(&[("Shaders/cache/c.bin", cache_file), ("Shaders/Dummy.frag", b"not a shader".repeat(50))]);
    let half = arc.len() / 2;
    let mut packed = gzip(&arc[..half]);
    packed.extend(gzip(&arc[half..])); // two gzip members, one archive
    let mut layout = zeros(0x38);
    layout.extend_from_slice(&b);
    let mut other_bin = b"BNSH\0\0\0\0".to_vec();
    other_bin.extend(zeros(0x100));
    fs::write(
        dir.path("romfs.bin"),
        romfs_image(&[
            ("Readme.txt", b"not a shader".repeat(50)),
            ("Object.bfsha", a),
            ("Other.bin", other_bin), // (not a shader file by name: skipped)
            ("Layout.arc", layout),
            ("Shaders.arc.gz", packed.clone()),
            ("Damaged.arc.gz", packed[..packed.len() - 4].to_vec()), // (a truncated stream: nothing of it is indexed)
        ]),
    )
    .unwrap();
    for (n, c) in [("code_a", &code_a), ("code_b", &code_b), ("code_c", &code_c)] {
        fs::write(dir.path(n), c).unwrap();
    }
    let text = format!(
        "#include <dirent.h>\n#include <inttypes.h>\n#include <stdbool.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <sys/stat.h>\n#include <zlib.h>\n#include \"nvn/shader_prep.h\"\n{hash_fn}{index}#include \"test_shader_index.c\"\n"
    );
    let exe = compile_text(&dir, "index.c", &text, &["-std=gnu11", "-Iruntime", "-Itools"], &["-lz"]);
    let p = |n: &str| dir.path(n).to_string_lossy().replace('\\', "/");
    let args = [
        p("romfs"),
        format!("{:016x}", fnv64(&code_a)),
        format!("{:016x}", fnv64(&code_b)),
        p("code_a"),
        p("code_b"),
        format!("{:016x}", fnv64(&code_c)),
        p("code_c"),
    ];
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = run(&exe, &argv);
    assert!(r.ok(), "{}", r.both());
}
