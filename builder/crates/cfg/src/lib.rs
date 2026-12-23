//! Function-boundary / basic-block discovery (subset, no Unicorn),
//! mirroring `tools/gen.py` boundary sources (gen.py:73-85), the
//! split-at-targets fixpoint (gen.py:707-756) and the ADR/ADRP+ADD
//! materialized-address scan (gen.py:715-736). Jump tables are
//! recovered statically (Task 10): see `resolve_jump_table`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use skyward_a64::{decode, Decoded, Family, InsnKind};
use skyward_image::NsoImage;

// AArch64 RELATIVE relocation type (tools/nso.py:8).
const R_AARCH64_RELATIVE: u32 = 1027;

fn sext(v: u32, n: u32) -> i64 {
    let v = v as u64 as i64;
    (v << (64 - n)) >> (64 - n)
}

/// `pc + imm` as a guest address, if it fits in u64.
fn add_offset(pc: u64, imm: i64) -> Option<u64> {
    u64::try_from(pc as i128 + imm as i128).ok()
}

/// Decode, or the lifter's trap outcome for unsupported words
/// (tools/gen.py:62-71 catches Unsupported into a trap Insn).
fn decode_or_trap(word: u32, pc: u64) -> Decoded {
    decode(word, pc).unwrap_or(Decoded {
        word,
        pc,
        family: Family::Other,
        kind: InsnKind::Trap,
        rd: 31,
        rn: 0,
        rm: 0,
        imm: 0,
        cond: 15,
    })
}

/// True if the ADR at word `i` feeds a `br xN` within 8 words
/// (a jump table's base; its target is data, not code).
/// Port of `table_base_ahead` (tools/gen.py:89-107), with its ADD step fixed: an ADD (shifted register, 64-bit) with
/// a tracked source makes its destination tracked (`adr x10, base; add x11, x10, x12, lsl #2; br x11`). gen.py's mask
/// (`& 0xFE000000 == 0x8B000000`) never matched and it tracked Rm instead of Rd; on SSHD 1.0.1 main and sdk the fix
/// finds the same functions (byte-identical .ll), its tables all branching through the ADR's own register.
fn table_base_ahead(words: &[u32], i: usize, rd: u8) -> bool {
    let mut regs: BTreeSet<u8> = BTreeSet::from([rd]);
    for k in 1..=8usize {
        let Some(&w2) = words.get(i + k) else { break };
        if (w2 & 0xFFFF_FC1F) == 0xD61F_0000 {
            // br xN
            let rn = ((w2 >> 5) & 31) as u8;
            return regs.contains(&rn);
        }
        let rd = (w2 & 31) as u8;
        let rn = ((w2 >> 5) & 31) as u8;
        let rm = ((w2 >> 16) & 31) as u8;
        if (w2 & 0xFF20_0000) == 0x8B00_0000 && (regs.contains(&rn) || regs.contains(&rm)) {
            regs.insert(rd);
        }
    }
    false
}

#[derive(Clone)]
struct Scan {
    labels: BTreeSet<u64>,
    ext: BTreeSet<u64>,
    jump_tables: BTreeMap<u64, BTreeSet<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfgFunction {
    pub entry: u64,
    pub end: u64,
    pub blocks: BTreeMap<u64, Vec<u64>>, // block addr -> insn addrs
    pub call_targets: BTreeSet<u64>,
    pub branch_targets: BTreeSet<u64>,
    /// Resolved jump tables (Task 10): br pc -> target set, for
    /// every `br` in this function that static recovery resolved
    /// (gen.py `scan` tables). Unresolved `br`s are absent.
    pub jump_tables: BTreeMap<u64, BTreeSet<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfgModule {
    pub module: String,
    pub base: u64,
    pub functions: BTreeMap<u64, CfgFunction>,
}

// ---- Static jump-table recovery (Task 10, gen.py:163-435) ----
//
// No-emulation counterpart of gen.py's Unicorn jump_table(): the
// guard/cmp/mask scans are the same backward scans, and the table
// address math is evaluated by a small concrete interpreter
// (`JtInterp`) instead of Unicorn. Per form, gen.py first replays
// only the ADR/ADRP/ADD-imm words of entry..set_at (the
// `_replay_addrs` set, gen.py:163-171) so table bases computed
// earlier are known, then runs the window set_at..br per index.
// We mirror that: replay words initialize regs, then the window
// executes per index with the index register(s) preset. A replay
// ADD-imm whose source was never materialized stays unknown in
// our regs (gen.py would read its RESET_VALUE scratch preset);
// any load depending on an unknown register, any instruction the
// interpreter does not model exactly, and any undecidable branch
// yields None (function stays fallback) — recovery never guesses.
// Entry encodings are whatever the modelled load reads (spike
// fixtures cross-checked vs Unicorn): s32 table-relative offsets
// (`ldrsw`+`add`), u64 absolute (`ldr`), u8 offsets (`ldrb`+`add`).

fn bits32(w: u32, lo: u32, n: u32) -> u32 {
    (w >> lo) & ((1u32 << n) - 1)
}

fn mask_sz(sz: u32) -> u64 {
    if sz >= 64 {
        u64::MAX
    } else {
        (1u64 << sz) - 1
    }
}

/// `decode_bit_masks` (tools/lifter.py:49-68), bitfield form,
/// mirroring builder/crates/a64 (immediate=false).
fn jt_decode_bit_masks(n: u32, imms: u32, immr: u32, size: u32) -> Option<(u64, u64)> {
    fn ones(n: u32) -> u64 {
        if n >= 64 {
            u64::MAX
        } else {
            (1u64 << n) - 1
        }
    }
    fn ror(v: u64, r: u64, size: u32) -> u64 {
        let r = r % size as u64;
        if r == 0 {
            v
        } else {
            ((v >> r) | (v << (size as u64 - r))) & ones(size)
        }
    }
    fn replicate(v: u64, esize: u32, size: u32) -> u64 {
        let mut out = 0u64;
        let mut i = 0;
        while i < size {
            out |= v << i;
            i += esize;
        }
        out
    }
    let x = (n << 6) | (!imms & 0x3F);
    if x == 0 {
        return None;
    }
    let length = 31 - x.leading_zeros();
    if length < 1 {
        return None;
    }
    let levels = ones(length);
    let s = imms as u64 & levels;
    let r = immr as u64 & levels;
    let diff = s.wrapping_sub(r) & 0x3F;
    let esize = 1u32 << length;
    let d = diff & levels;
    let welem = ones(s as u32 + 1);
    let telem = ones(d as u32 + 1);
    Some((replicate(ror(welem, r, esize), esize, size), replicate(telem, esize, size)))
}

#[derive(Clone)]
struct JtCtx<'a> {
    words: &'a [u32],
    lo: u64,
    hi: u64,
    image: &'a [u8],
    img_base: u64,
}

type JtRegs = [Option<u64>; 32];

enum JtFlow {
    Next,
    Jump(u64),
}

impl<'a> JtCtx<'a> {
    fn word_at(&self, a: u64) -> Option<u32> {
        if !a.is_multiple_of(4) || a < self.lo || a >= self.hi {
            return None;
        }
        self.words.get(((a - self.lo) / 4) as usize).copied()
    }
    fn in_text(&self, a: u64) -> bool {
        self.lo <= a && a < self.hi && a.is_multiple_of(4)
    }
    /// Little-endian read from the mapped module image (the same
    /// bytes gen.py's Unicorn map holds), bounds-checked.
    fn mem_read(&self, a: u64, size: usize) -> Option<u64> {
        let off = a.checked_sub(self.img_base)?;
        let off = usize::try_from(off).ok()?;
        let b = self.image.get(off..off + size)?;
        let mut v = 0u64;
        for (i, &x) in b.iter().enumerate() {
            v |= (x as u64) << (8 * i);
        }
        Some(v)
    }
    fn sign_extend(v: u64, bits: u32) -> u64 {
        if bits >= 64 {
            v
        } else {
            let sh = 64 - bits;
            (((v & mask_sz(bits)) << sh) as i64 >> sh) as u64
        }
    }
    fn reg_read(regs: &JtRegs, r: u8, sp: bool) -> Option<u64> {
        if r == 31 {
            if sp {
                regs[31]
            } else {
                Some(0)
            }
        } else {
            regs[r as usize]
        }
    }
    fn reg_write(regs: &mut JtRegs, r: u8, sp: bool, v: Option<u64>) {
        if r == 31 && !sp {
            return; // writes to XZR are discarded
        }
        regs[r as usize] = v;
    }
    fn shift_val(v: u64, typ: u32, amt: u64, sz: u32) -> u64 {
        let amt = amt % sz as u64;
        let v = v & mask_sz(sz);
        let r = match typ {
            0 => v << amt,
            1 => v >> amt,
            2 => {
                if sz == 64 {
                    (v as i64 >> amt) as u64
                } else {
                    ((v as u32 as i32) >> amt) as u32 as u64
                }
            }
            _ => {
                if amt == 0 {
                    v
                } else {
                    ((v >> amt) | (v << (sz as u64 - amt))) & mask_sz(sz)
                }
            }
        };
        r & mask_sz(sz)
    }
    /// sem `extend_reg` value semantics (option decoding there).
    fn extend_val(v: u64, option: u32, amt: u64, trunc32: bool) -> u64 {
        let (src_bytes, signed): (u32, bool) = match option {
            0 => (1, false),
            1 => (2, false),
            2 => (4, false),
            3 => (8, false),
            4 => (1, true),
            5 => (2, true),
            6 => (4, true),
            _ => (8, true),
        };
        let mut x = if src_bytes >= 8 { v } else { v & mask_sz(8 * src_bytes) };
        if signed && src_bytes < 8 {
            x = Self::sign_extend(x, 8 * src_bytes);
        }
        x = x.wrapping_shl(amt as u32);
        if trunc32 {
            x &= 0xFFFF_FFFF;
        }
        x
    }
    fn binop2(a: Option<u64>, b: Option<u64>, sz: u32, sub: bool) -> Option<u64> {
        let (a, b) = (a?, b?);
        let (a, b) = (a & mask_sz(sz), b & mask_sz(sz));
        Some(if sub { a.wrapping_sub(b) } else { a.wrapping_add(b) } & mask_sz(sz))
    }

    /// Execute a pc-loop from `from` until pc == `stop` (the br).
    /// `skip_next_at` names one pc to fall through (the fallthrough
    /// form's guard, not taken for in-range indices by
    /// construction). Err(()) = cannot model exactly -> None.
    fn run_to(&self, regs: &mut JtRegs, from: u64, stop: u64, skip_next_at: Option<u64>) -> Result<(), ()> {
        let mut pc = from;
        // gen.py step_to caps each segment at 64 single-steps.
        for _ in 0..64 {
            if pc == stop {
                return Ok(());
            }
            let w = self.word_at(pc).ok_or(())?;
            if skip_next_at == Some(pc) {
                pc += 4;
                continue;
            }
            match self.exec(regs, w, pc)? {
                JtFlow::Next => pc += 4,
                JtFlow::Jump(t) => pc = t,
            }
        }
        Err(())
    }

    /// Replay phase (gen.py `_replay_addrs`): execute only the
    /// ADR/ADRP/ADD-imm64 words of entry..upto, in order.
    fn replay(&self, regs: &mut JtRegs, entry: u64, upto: u64) {
        let mut a = entry;
        while a < upto {
            if let Some(w) = self.word_at(a) {
                if (w & 0x1F00_0000) == 0x1000_0000 || (w & 0xFF80_0000) == 0x9100_0000 {
                    let _ = self.exec(regs, w, a);
                }
            }
            a += 4;
        }
    }

    /// One instruction under concrete regs. Err(()) means the word
    /// is outside the exactly-modelled subset (or undecidable):
    /// the caller abandons this table (None).
    fn exec(&self, regs: &mut JtRegs, w: u32, pc: u64) -> Result<JtFlow, ()> {
        let d = decode(w, pc).map_err(|_| ())?;
        let rd = d.rd;
        match d.family {
            Family::DataProcImm => {
                let sf = bits32(w, 31, 1) == 1;
                let sz: u32 = if sf { 64 } else { 32 };
                match bits32(w, 23, 3) {
                    0 | 1 => {
                        let val = if bits32(w, 31, 1) == 1 {
                            (pc & !0xFFF).wrapping_add((d.imm as u64) << 12)
                        } else {
                            pc.wrapping_add(d.imm as u64)
                        };
                        Self::reg_write(regs, rd, false, Some(val));
                    }
                    2 => {
                        let sub = bits32(w, 30, 1) == 1;
                        let s = bits32(w, 29, 1) == 1;
                        let a = Self::reg_read(regs, d.rn, true);
                        let r = Self::binop2(a, Some(d.imm as u64), sz, sub);
                        Self::reg_write(regs, rd, !s, r);
                    }
                    4 => {
                        let opc = bits32(w, 29, 2);
                        let a = Self::reg_read(regs, d.rn, false);
                        let imm = d.imm as u64 & mask_sz(sz);
                        let r = a.map(|a| {
                            let a = a & mask_sz(sz);
                            (match opc {
                                0 => a & imm,
                                1 => a | imm,
                                2 => a ^ imm,
                                _ => a & imm,
                            }) & mask_sz(sz)
                        });
                        Self::reg_write(regs, rd, false, r);
                    }
                    5 => {
                        let opc = bits32(w, 29, 2);
                        let hw = bits32(w, 21, 2);
                        let imm = d.imm as u64 & mask_sz(sz);
                        let v = match opc {
                            0 => Some(!imm & mask_sz(sz)),
                            2 => Some(imm),
                            3 => Self::reg_read(regs, rd, false)
                                .map(|b| (b & !(0xFFFFu64 << (hw * 16)) | imm) & mask_sz(sz)),
                            _ => None,
                        };
                        Self::reg_write(regs, rd, false, v);
                    }
                    6 => {
                        let opc = bits32(w, 29, 2);
                        let n = bits32(w, 22, 1);
                        let imms = bits32(w, 10, 6);
                        let immr = d.imm as u32;
                        let v = (|| {
                            let src = Self::reg_read(regs, d.rn, false)? & mask_sz(sz);
                            let (wmask, tmask) = jt_decode_bit_masks(n, imms, immr, sz)?;
                            let rot = if immr == 0 { src } else { Self::shift_val(src, 3, immr as u64, sz) };
                            let mb = mask_sz(sz);
                            Some(match opc {
                                2 => rot & (wmask & tmask) & mb,
                                0 => {
                                    let bit = (src >> (imms as u64)) & 1;
                                    let top = if bit == 1 { u64::MAX } else { 0 };
                                    ((top & !tmask) | (rot & wmask & tmask)) & mb
                                }
                                _ => return None,
                            })
                        })();
                        Self::reg_write(regs, rd, false, v);
                    }
                    7 => {
                        let lsb = d.imm as u64;
                        let v = if lsb >= sz as u64 {
                            None
                        } else if lsb == 0 {
                            Self::reg_read(regs, d.rm, false).map(|x| x & mask_sz(sz))
                        } else {
                            match (Self::reg_read(regs, d.rm, false), Self::reg_read(regs, d.rn, false)) {
                                (Some(hi), Some(lo)) => Some(
                                    (Self::shift_val(hi, 1, lsb, sz) | Self::shift_val(lo, 0, sz as u64 - lsb, sz))
                                        & mask_sz(sz),
                                ),
                                _ => None,
                            }
                        };
                        Self::reg_write(regs, rd, false, v);
                    }
                    _ => return Err(()),
                }
                Ok(JtFlow::Next)
            }
            Family::DataProcReg => {
                self.exec_dp_reg(regs, w, &d)?;
                Ok(JtFlow::Next)
            }
            Family::LoadStore => {
                self.exec_ldst(regs, w, &d)?;
                Ok(JtFlow::Next)
            }
            Family::Branch => match d.kind {
                InsnKind::B => Ok(JtFlow::Jump(pc.wrapping_add(d.imm as u64))),
                InsnKind::Bcond => {
                    // CBZ/CBNZ/TBZ/TBNZ are decidable when the
                    // tested reg is known; B.cond needs NZCV
                    // (the guard is skipped by the caller).
                    if bits32(w, 25, 6) == 0b011010 {
                        let sf = bits32(w, 31, 1) == 1;
                        let nz = bits32(w, 24, 1) == 1;
                        let v = Self::reg_read(regs, rd, false).ok_or(())?;
                        let iszero = if sf { v } else { v & 0xFFFF_FFFF } == 0;
                        let taken = iszero != nz;
                        Ok(if taken { JtFlow::Jump(pc.wrapping_add(d.imm as u64)) } else { JtFlow::Next })
                    } else if bits32(w, 25, 6) == 0b011011 {
                        let nz = bits32(w, 24, 1) == 1;
                        let bitpos = (bits32(w, 31, 1) << 5) | bits32(w, 19, 5);
                        let v = Self::reg_read(regs, rd, false).ok_or(())?;
                        let taken = ((v >> bitpos) & 1 == 1) != nz;
                        Ok(if taken { JtFlow::Jump(pc.wrapping_add(d.imm as u64)) } else { JtFlow::Next })
                    } else {
                        Err(())
                    }
                }
                _ => Err(()),
            },
            Family::System => {
                let hint = bits32(w, 21, 1) == 0
                    && bits32(w, 19, 2) == 0
                    && bits32(w, 12, 4) == 2
                    && bits32(w, 16, 3) == 3
                    && bits32(w, 0, 5) == 31;
                if hint {
                    Ok(JtFlow::Next)
                } else {
                    Err(())
                }
            }
            Family::SimdFp => {
                // FP/SIMD results live in V registers. Only an instruction that returns to a GP register (fmov to
                // W/X, FCVT to W/X: opcode bits 15..10 = 0) can change the integer file; an FP-dest op must not drop a
                // GP value the table math holds. A `fneg s10, s15` scheduled between the table load and `br x10`
                // used to clear x10 here and made the switch unresolvable (its br became a runtime dispatch).
                if bits32(w, 10, 6) == 0 && rd < 31 {
                    regs[rd as usize] = None;
                }
                Ok(JtFlow::Next)
            }
            Family::Crc => {
                // CRC dest is unknown here: conservatively drop the encoded dest reg.
                if rd < 31 {
                    regs[rd as usize] = None;
                }
                Ok(JtFlow::Next)
            }
            Family::Other => Err(()),
        }
    }

    fn exec_dp_reg(&self, regs: &mut JtRegs, w: u32, d: &Decoded) -> Result<(), ()> {
        let sf = bits32(w, 31, 1) == 1;
        let sz: u32 = if sf { 64 } else { 32 };
        let rd = d.rd;
        if bits32(w, 28, 1) == 0 {
            if bits32(w, 24, 4) == 0b1010 {
                // Logical shifted register.
                let opc = bits32(w, 29, 2);
                let sh = bits32(w, 22, 2);
                let n = bits32(w, 21, 1) == 1;
                let b = Self::reg_read(regs, d.rm, false).map(|x| Self::shift_val(x, sh, d.imm as u64, sz));
                let b = if n { b.map(|x| !x & mask_sz(sz)) } else { b };
                let a = Self::reg_read(regs, d.rn, false);
                let r = match (a, b) {
                    (Some(a), Some(b)) => {
                        let (a, b) = (a & mask_sz(sz), b & mask_sz(sz));
                        Some(
                            (match opc {
                                0 => a & b,
                                1 => a | b,
                                2 => a ^ b,
                                _ => a & b,
                            }) & mask_sz(sz),
                        )
                    }
                    _ => None,
                };
                Self::reg_write(regs, rd, false, r);
                return Ok(());
            }
            if bits32(w, 24, 4) == 0b1011 {
                // Add/sub shifted or extended register.
                let op_sub = bits32(w, 30, 1) == 1;
                let s = bits32(w, 29, 1) == 1;
                let (a, b, sp_ok) = if bits32(w, 21, 1) == 0 {
                    let a = Self::reg_read(regs, d.rn, false);
                    let b = Self::reg_read(regs, d.rm, false)
                        .map(|x| Self::shift_val(x, bits32(w, 22, 2), d.imm as u64, sz));
                    (a, b, false)
                } else {
                    let a = Self::reg_read(regs, d.rn, true);
                    let b = Self::reg_read(regs, d.rm, false)
                        .map(|x| Self::extend_val(x, bits32(w, 13, 3), bits32(w, 10, 3) as u64, !sf));
                    (a, b, true)
                };
                let r = Self::binop2(a, b, sz, op_sub);
                // Shifted: rd31 is XZR. Extended with S=0: rd31 is
                // SP. S=1 (ADDS/SUBS): rd31 is XZR.
                Self::reg_write(regs, rd, sp_ok && !s, r);
                return Ok(());
            }
            // ADC/SBC-class: dest unknown (carry unmodelled).
            if rd < 31 {
                regs[rd as usize] = None;
            }
            return Ok(());
        }
        if bits32(w, 24, 4) == 0b1011 {
            // Three-source (MADD family).
            let op31 = bits32(w, 21, 3);
            let o0 = bits32(w, 15, 1) == 1;
            let ra = d.imm as u8;
            let rn = Self::reg_read(regs, d.rn, false);
            let rm = Self::reg_read(regs, d.rm, false);
            let rav = Self::reg_read(regs, ra, false);
            let v = match op31 {
                0 => Self::binop2(rav, Self::binop2(rn, rm, sz, false), sz, o0),
                1 => match (rn, rm, rav) {
                    (Some(a), Some(b), Some(c)) => {
                        let prod = ((a as u32 as i32 as i64).wrapping_mul(b as u32 as i32 as i64)) as u64;
                        Some(if o0 { c.wrapping_sub(prod) } else { c.wrapping_add(prod) })
                    }
                    _ => None,
                },
                5 => match (rn, rm, rav) {
                    (Some(a), Some(b), Some(c)) => {
                        let prod = (a as u32 as u64).wrapping_mul(b as u32 as u64);
                        Some(if o0 { c.wrapping_sub(prod) } else { c.wrapping_add(prod) })
                    }
                    _ => None,
                },
                2 => match (rn, rm) {
                    (Some(a), Some(b)) => Some((((a as i64 as i128) * (b as i64 as i128)) >> 64) as u64),
                    _ => None,
                },
                6 => match (rn, rm) {
                    (Some(a), Some(b)) => Some((((a as u128) * (b as u128)) >> 64) as u64),
                    _ => None,
                },
                _ => None,
            };
            Self::reg_write(regs, rd, false, v);
            return Ok(());
        }
        match bits32(w, 21, 4) {
            6 => {
                if bits32(w, 30, 1) == 1 {
                    // One-source: rbit/rev/clz/cls.
                    let opcode = d.imm as u32;
                    let a = Self::reg_read(regs, d.rn, false);
                    let v = if matches!(opcode, 0..=5) {
                        a.map(|x| {
                            let x = x & mask_sz(sz);
                            match opcode {
                                // Reverse within sz bits: x is
                                // already masked to sz, so a plain
                                // 64-bit reversal would push every
                                // bit above bit sz-1 for sz=32.
                                0 => x.reverse_bits() >> (64 - sz),
                                4 => {
                                    if sz == 64 {
                                        x.leading_zeros() as u64
                                    } else {
                                        (x as u32).leading_zeros() as u64
                                    }
                                }
                                5 => {
                                    let t = (x ^ Self::shift_val(x, 2, 1, sz)) & mask_sz(sz);
                                    let c = if sz == 64 {
                                        t.leading_zeros() as u64
                                    } else {
                                        (t as u32).leading_zeros() as u64
                                    };
                                    c.wrapping_sub(1) & mask_sz(sz)
                                }
                                1 => {
                                    let mut r = 0u64;
                                    let mut i = 0;
                                    while i < sz {
                                        let lane = ((x >> i) & 0xFFFF) as u32;
                                        r |= (lane.swap_bytes() as u64 & 0xFFFF) << i;
                                        i += 16;
                                    }
                                    r & mask_sz(sz)
                                }
                                2 => {
                                    if sz == 64 {
                                        ((x as u32).swap_bytes() as u64)
                                            | (((x >> 32) as u32).swap_bytes() as u64) << 32
                                    } else {
                                        (x as u32).swap_bytes() as u64
                                    }
                                }
                                _ => x.swap_bytes(),
                            }
                        })
                    } else {
                        None
                    };
                    Self::reg_write(regs, rd, false, v);
                } else {
                    // Two-source div / variable shifts.
                    let opcode = d.imm as u32;
                    let a = Self::reg_read(regs, d.rn, false);
                    let b = Self::reg_read(regs, d.rm, false);
                    let v = match opcode {
                        2 => match (a, b) {
                            (Some(x), Some(y)) => Some(
                                (if y & mask_sz(sz) == 0 {
                                    0
                                } else if sz == 64 {
                                    x / y
                                } else {
                                    ((x as u32) / (y as u32)) as u64
                                }) & mask_sz(sz),
                            ),
                            _ => None,
                        },
                        3 => match (a, b) {
                            (Some(x), Some(y)) => Some(if y & mask_sz(sz) == 0 {
                                x & mask_sz(sz)
                            } else if sz == 64 {
                                ((x as i64).wrapping_div(y as i64)) as u64
                            } else {
                                ((x as u32 as i32).wrapping_div(y as u32 as i32)) as u32 as u64
                            }),
                            _ => None,
                        },
                        8..=11 => match (a, b) {
                            (Some(x), Some(y)) => {
                                let amt = y & (sz as u64 - 1);
                                Some(Self::shift_val(x, opcode - 8, amt, sz))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    Self::reg_write(regs, rd, false, v);
                }
                Ok(())
            }
            _ => {
                // ADC/SBC (carry), CCMP (no dest), CSEL: dest unknown.
                if rd < 31 {
                    regs[rd as usize] = None;
                }
                Ok(())
            }
        }
    }

    fn exec_ldst(&self, regs: &mut JtRegs, w: u32, d: &Decoded) -> Result<(), ()> {
        let rd = d.rd;
        // Pair (bits27-29 = 101): dests unknown. No memory model:
        // a store with a concrete EA abandons recovery (a later
        // load of that EA would read stale image bytes here but
        // the stored value under Unicorn); stores with unknown EA
        // are ignored (their aliasing load would also be unknown).
        if bits32(w, 27, 3) == 0b101 {
            let load = bits32(w, 22, 1) == 1;
            if !load {
                if Self::reg_read(regs, d.rn, true).is_some() {
                    return Err(());
                }
            } else {
                if rd < 31 {
                    regs[rd as usize] = None;
                }
                let rt2 = bits32(w, 10, 5) as u8;
                if rt2 < 31 {
                    regs[rt2 as usize] = None;
                }
            }
            regs[d.rn as usize] = None; // possible writeback (incl. SP)
            return Ok(());
        }
        // Literal (bits27-29 = 011, bits24-25 = 00).
        if bits32(w, 27, 3) == 0b011 && bits32(w, 24, 2) == 0 {
            let opc = bits32(w, 30, 2);
            let (width, sext) = match opc {
                0 => (4usize, false),
                1 => (8usize, false),
                2 => (4usize, true),
                _ => return Ok(()), // PRFM literal: no dest
            };
            let ea = d.pc.wrapping_add(d.imm as u64);
            let v = self.mem_read(ea, width).map(|x| if sext { Self::sign_extend(x, (width * 8) as u32) } else { x });
            Self::reg_write(regs, rd, false, v);
            return Ok(());
        }
        // Single register (bits27-29 = 111).
        if bits32(w, 27, 3) != 0b111 {
            return Err(());
        }
        if bits32(w, 26, 1) == 1 {
            // SIMD/FP structure load/store: Rt lives outside the
            // GP file as far as table math is concerned. A store
            // (L=0) abandons recovery (no memory model; see pair).
            if bits32(w, 22, 1) == 0 {
                return Err(());
            }
            if rd < 31 {
                regs[rd as usize] = None;
            }
            return Ok(());
        }
        let size = bits32(w, 30, 2);
        let opc = bits32(w, 22, 2);
        if size == 3 && opc >= 2 {
            return Ok(()); // PRFM register form: nothing emitted
        }
        let base = Self::reg_read(regs, d.rn, true);
        let (ea, wb): (Option<u64>, Option<Option<u64>>) = if bits32(w, 24, 2) == 1 {
            (base.map(|b| b.wrapping_add(d.imm as u64)), None)
        } else if bits32(w, 21, 1) == 1 {
            let amt = if bits32(w, 12, 1) == 1 { size as u64 } else { 0 };
            let off = Self::reg_read(regs, d.rm, false).map(|x| Self::extend_val(x, bits32(w, 13, 3), amt, false));
            (
                match (base, off) {
                    (Some(b), Some(o)) => Some(b.wrapping_add(o)),
                    _ => None,
                },
                None,
            )
        } else {
            let kind2 = bits32(w, 10, 2);
            let imm = d.imm as u64;
            match kind2 {
                1 => (base, Some(base.map(|b| b.wrapping_add(imm)))),
                3 => {
                    let e = base.map(|b| b.wrapping_add(imm));
                    (e, Some(e))
                }
                _ => (base.map(|b| b.wrapping_add(imm)), None),
            }
        };
        let loadw = 1usize << size;
        match opc {
            0 => {
                // Store: any concrete-EA store abandons recovery
                // (no memory model — a later load of that EA would
                // read stale image bytes here but the stored value
                // under Unicorn). Unknown-EA stores are ignored:
                // a load aliasing them would compute an unknown
                // EA too and abandon at the br read.
                if ea.is_some() {
                    return Err(());
                }
            }
            1 => {
                let v = ea.and_then(|a| self.mem_read(a, loadw));
                Self::reg_write(regs, rd, false, v);
            }
            _ => {
                let v = ea.and_then(|a| self.mem_read(a, loadw)).map(|x| {
                    let s = Self::sign_extend(x, (loadw * 8) as u32);
                    if opc == 2 {
                        s
                    } else {
                        s & 0xFFFF_FFFF
                    }
                });
                Self::reg_write(regs, rd, false, v);
            }
        }
        if let Some(wbv) = wb {
            Self::reg_write(regs, d.rn, true, wbv);
        }
        Ok(())
    }
}

fn jt_kind(ctx: &JtCtx, a: u64) -> InsnKind {
    match ctx.word_at(a) {
        Some(w) => decode_or_trap(w, a).kind,
        None => InsnKind::Trap,
    }
}

fn jt_is_terminator(kind: InsnKind) -> bool {
    matches!(kind, InsnKind::B | InsnKind::Bl | InsnKind::Blr | InsnKind::Br | InsnKind::Ret | InsnKind::Trap)
}

/// gen.py `_index_regs`: the index reg plus regs holding the same
/// value in start..at (copies via AND-imm / MOV-reg / UBFM-SBFM).
fn jt_index_regs(ctx: &JtCtx, start: u64, at: u64, idx: u8) -> Vec<u8> {
    fn copy_src(w: u32) -> Option<u8> {
        if (w & 0x7F80_0000) == 0x1200_0000 {
            Some(bits32(w, 5, 5) as u8)
        } else if (w & 0x7FE0_FFE0) == 0x2A00_03E0 {
            Some(bits32(w, 16, 5) as u8)
        } else if matches!(w & 0x7F80_0000, 0x5300_0000 | 0x1300_0000) {
            Some(bits32(w, 5, 5) as u8)
        } else {
            None
        }
    }
    let mut regs: BTreeSet<u8> = BTreeSet::from([idx]);
    loop {
        let mut changed = false;
        let mut a = start;
        while a < at {
            if let Some(w) = ctx.word_at(a) {
                let rd = (w & 31) as u8;
                if let Some(src) = copy_src(w) {
                    if src < 31 && rd < 31 {
                        for (x, y) in [(rd, src), (src, rd)] {
                            if regs.contains(&x) && !regs.contains(&y) {
                                regs.insert(y);
                                changed = true;
                            }
                        }
                    }
                }
            }
            a += 4;
        }
        if !changed {
            break;
        }
    }
    regs.into_iter().collect()
}

/// gen.py `_emulate_table` shared by the taken form: replay
/// entry..s, preset idx=i at s, run s..br per index; every target
/// must lie in [entry, end) aligned, else None.
fn jt_emulate(ctx: &JtCtx, br_pc: u64, entry: u64, end: u64, s: u64, idx: u8, count: u32) -> Option<BTreeSet<u64>> {
    let rn = {
        let w = ctx.word_at(br_pc)?;
        bits32(w, 5, 5) as u8
    };
    let mut targets = BTreeSet::new();
    for i in 0..count {
        let mut regs: JtRegs = [None; 32];
        ctx.replay(&mut regs, entry, s);
        if idx < 31 {
            regs[idx as usize] = Some(i as u64);
        }
        ctx.run_to(&mut regs, s, br_pc, None).ok()?;
        let t = JtCtx::reg_read(&regs, rn, false)?;
        if !(entry <= t && t < end) || t % 4 != 0 {
            return None;
        }
        targets.insert(t);
    }
    Some(targets)
}

/// gen.py `_jump_table_fallthrough` (gen.py:341-435). Returns
/// (resolved, stop): stop=true means a guard was found but
/// recovery failed (gen.py returns None without trying masked);
/// stop=false with resolved=None means no guard: try masked.
fn jt_fallthrough(ctx: &JtCtx, br_pc: u64, entry: u64, _end: u64) -> (Option<BTreeSet<u64>>, bool) {
    let rn = match ctx.word_at(br_pc) {
        Some(w) => bits32(w, 5, 5) as u8,
        None => return (None, true),
    };
    // Guard scan (gen.py:344-354).
    let mut guard: Option<u64> = None;
    let mut a = br_pc.wrapping_sub(4);
    while a >= entry && br_pc - a <= 4 * 64 {
        let w = match ctx.word_at(a) {
            Some(w) => w,
            None => return (None, true),
        };
        if (w & 0xFF00_0010) == 0x5400_0000 && matches!(bits32(w, 0, 4), 8 | 2) {
            guard = Some(a);
            break;
        }
        if jt_is_terminator(jt_kind(ctx, a)) {
            return (None, true);
        }
        if a < entry + 4 {
            break;
        }
        a -= 4;
    }
    let guard = match guard {
        Some(g) => g,
        None => return (None, false),
    };
    // Cmp scan (gen.py:356-368).
    let mut cmp: Option<u64> = None;
    let mut a = guard.wrapping_sub(4);
    while a >= entry && guard - a <= 4 * 8 {
        let w = match ctx.word_at(a) {
            Some(w) => w,
            None => return (None, true),
        };
        if (w & 0x7F80_001F) == 0x7100_001F {
            cmp = Some(a);
            break;
        }
        if jt_kind(ctx, a) != InsnKind::Op {
            return (None, true);
        }
        if a < entry + 4 {
            break;
        }
        a -= 4;
    }
    let cmp = match cmp {
        Some(c) => c,
        None => return (None, true),
    };
    let cw = ctx.word_at(cmp).unwrap();
    if bits32(cw, 22, 1) == 1 {
        return (None, true);
    }
    let limit = bits32(cw, 10, 12);
    let gw = ctx.word_at(guard).unwrap();
    let count = if bits32(gw, 0, 4) == 8 { limit + 1 } else { limit };
    if count == 0 || count > 4096 {
        return (None, true);
    }
    let idx = bits32(cw, 5, 5) as u8;
    // Window start (gen.py:380-382).
    let mut start = cmp;
    while start >= entry + 4 && cmp - (start - 4) <= 4 * 12 && jt_kind(ctx, start - 4) == InsnKind::Op {
        start -= 4;
    }
    // Index-adjust special case (gen.py:388-394): `add/sub wIdx,
    // wSrc, #imm0` right before the cmp: preset wSrc so the
    // emulated adjust reproduces each index. shift==0 falls back
    // to the normal preset-after (gen.py `if shift:`).
    let mut shift: i64 = 0;
    let mut idx_regs = jt_index_regs(ctx, start, cmp, idx);
    let w0 = ctx.word_at(start).unwrap_or(0);
    if start + 4 == cmp
        && (w0 & 31) as u8 == idx
        && matches!(w0 & 0x7F80_0000, 0x1100_0000 | 0x5100_0000)
        && ((w0 >> 5) & 31) as u8 != (w0 & 31) as u8
    {
        let imm0 = bits32(w0, 10, 12) as i64;
        shift = if (w0 & 0x7F80_0000) == 0x5100_0000 { imm0 } else { -imm0 };
        if shift != 0 {
            idx_regs = vec![((w0 >> 5) & 31) as u8];
        } else {
            shift = 0;
        }
    }
    let mut targets = BTreeSet::new();
    for i in 0..count {
        let mut regs: JtRegs = [None; 32];
        ctx.replay(&mut regs, entry, start);
        if shift != 0 {
            for &r in &idx_regs {
                if r < 31 {
                    regs[r as usize] = Some((i as i64 + shift) as u64);
                }
            }
            if ctx.run_to(&mut regs, start, cmp, None).is_err() {
                return (None, true);
            }
        } else {
            if ctx.run_to(&mut regs, start, cmp, None).is_err() {
                return (None, true);
            }
            for &r in &idx_regs {
                if r < 31 {
                    regs[r as usize] = Some(i as u64);
                }
            }
        }
        // cmp..br through the guard (not taken for i<count).
        if ctx.run_to(&mut regs, cmp, br_pc, Some(guard)).is_err() {
            return (None, true);
        }
        let t = match JtCtx::reg_read(&regs, rn, false) {
            Some(t) => t,
            None => return (None, true),
        };
        if t % 4 != 0 || !ctx.in_text(t) {
            return (None, true);
        }
        targets.insert(t);
    }
    (Some(targets), true)
}

/// The usual switch, `cmp wI, #n; b.hi default; adrp / add table; adr base; ldrb / ldrh; add; br`, from the compare on
/// and from nothing but the index: what the code did before the compare (a store the emulation can't follow, say)
/// doesn't matter to it. Every register but the index starts unknown, so a target only comes out when the
/// instructions in between make it by themselves.
fn jt_self_contained(ctx: &JtCtx, br_pc: u64, entry: u64, end: u64) -> Option<BTreeSet<u64>> {
    let back = |from: u64, n: u64| {
        (1..=n).map(move |i| from.wrapping_sub(4 * i)).take_while(move |a| *a >= entry && *a < from)
    };
    let guard = back(br_pc, 24).find(|&a| jt_kind(ctx, a) != InsnKind::Op)?;
    let gw = ctx.word_at(guard)?;
    if (gw & 0xFF00_0010) != 0x5400_0000 || !matches!(bits32(gw, 0, 4), 8 | 2 | 0) {
        return None;
    }
    // the flags' last writer: a compare of a W register with a constant
    // (a conditional branch in between leaves them alone on the way down to the guard)
    let passes = |w: u32| (w & 0xFF00_0010) == 0x5400_0000 || (w & 0x7C00_0000) == 0x3400_0000;
    let cmp = back(guard, 16).find(|&a| {
        ctx.word_at(a).is_none_or(|w| !passes(w) && (jt_sets_flags(w) || jt_kind(ctx, a) != InsnKind::Op))
    })?;
    let cw = ctx.word_at(cmp)?;
    if (cw & 0xFFC0_001F) != 0x7100_001F {
        return None;
    }
    let limit = bits32(cw, 10, 12);
    let count = if bits32(gw, 0, 4) == 8 { limit + 1 } else { limit };
    if bits32(gw, 0, 4) == 0 {
        // b.eq bounds nothing by itself, but `lsr wI, wX, #s; cmp wI, #(the most that leaves)` does
        let lsr = if cmp > entry { ctx.word_at(cmp - 4)? } else { return None };
        let shift = bits32(lsr, 16, 6);
        let same = (lsr & 0xFFC0_FC00) == 0x5300_7C00 && (lsr ^ (cw >> 5)) & 31 == 0 && (20..32).contains(&shift);
        if !same || limit != (1 << (32 - shift)) - 1 {
            return None;
        }
    }
    let (idx, rn) = (bits32(cw, 5, 5) as u8, bits32(ctx.word_at(br_pc)?, 5, 5) as u8);
    if count == 0 || idx == 31 {
        return None;
    }
    // Start after the guard, unless something between the compare and the guard may write the index: then it has to be
    // run too. (Any register field naming it counts as a write.)
    let names_idx = |w: u32| [0, 5, 10].iter().any(|at| bits32(w, *at, 5) == u32::from(idx));
    let between = || (cmp + 4..guard).step_by(4).filter_map(|a| ctx.word_at(a));
    let start = if between().any(|w| !passes(w) && names_idx(w)) {
        if between().any(passes) {
            return None;
        }
        cmp
    } else {
        guard + 4
    };
    let mut targets = BTreeSet::new();
    for i in 0..count {
        let mut regs: JtRegs = [None; 32];
        regs[idx as usize] = Some(u64::from(i));
        ctx.run_to(&mut regs, start, br_pc, Some(guard)).ok()?;
        let t = JtCtx::reg_read(&regs, rn, false)?;
        if !(entry <= t && t < end) || t % 4 != 0 {
            return None;
        }
        targets.insert(t);
    }
    Some(targets)
}

/// ADDS / SUBS / ANDS / BICS / CCMP / FCMP ... : anything that may write NZCV.
fn jt_sets_flags(w: u32) -> bool {
    let s = bits32(w, 29, 1) == 1;
    match bits32(w, 24, 5) {
        0b10001 | 0b01011 => s, // add / sub (immediate; shifted, extended)
        0b10010 => bits32(w, 29, 2) == 3 && bits32(w, 23, 1) == 0, // ands (immediate)
        0b01010 => bits32(w, 29, 2) == 3, // ands / bics (register)
        0b11010 => s && bits32(w, 21, 3) != 0b110, // adcs / sbcs / ccmp
        0b11110 => bits32(w, 10, 2) == 1 || bits32(w, 10, 6) == 0b001000, // fccmp / fcmp
        0b10101 => true,        // msr
        _ => false,
    }
}

/// gen.py `_jump_table_taken` (gen.py:318-339).
fn jt_taken(ctx: &JtCtx, br_pc: u64, entry: u64, end: u64) -> Option<BTreeSet<u64>> {
    let mut s = br_pc;
    while s >= entry + 4 && br_pc - (s - 4) <= 4 * 12 && jt_kind(ctx, s - 4) == InsnKind::Op {
        s -= 4;
    }
    let mut g = entry;
    while g < end {
        let w = ctx.word_at(g)?;
        if (w & 0xFF00_0010) == 0x5400_0000 && matches!(bits32(w, 0, 4), 9 | 3) {
            let t = (g as i128 + sext(bits32(w, 5, 19), 19) as i128 * 4) as u64;
            if t == s {
                let cw = if g >= entry + 4 { ctx.word_at(g - 4).unwrap_or(0) } else { 0 };
                if (cw & 0x7F80_001F) == 0x7100_001F && bits32(cw, 22, 1) == 0 {
                    let limit = bits32(cw, 10, 12);
                    let count = if bits32(w, 0, 4) == 9 { limit + 1 } else { limit };
                    if (1..=4096).contains(&count) {
                        return jt_emulate(ctx, br_pc, entry, end, s, bits32(cw, 5, 5) as u8, count);
                    }
                }
            }
        }
        g += 4;
    }
    None
}

/// gen.py `_jump_table_masked` (gen.py:246-316).
fn jt_masked(ctx: &JtCtx, br_pc: u64, entry: u64) -> Option<BTreeSet<u64>> {
    // LDRB scan (gen.py:250-259).
    let mut ld: Option<u64> = None;
    let mut a = br_pc.wrapping_sub(4);
    while a >= entry {
        let w = ctx.word_at(a)?;
        if (w & 0xFFC0_0000) == 0x3940_0000 || (w & 0xFFE0_FC00) == 0x3860_6800 {
            ld = Some(a);
            break;
        }
        if jt_is_terminator(jt_kind(ctx, a)) {
            return None;
        }
        if a < entry + 4 {
            break;
        }
        a -= 4;
    }
    let ld = ld?;
    let idx_reg = bits32(ctx.word_at(ld)?, 16, 5) as u8;
    // Mask chain scan (gen.py:265-282).
    let mut mask: Option<(u32, u8, bool, u64)> = None; // (field, src, is_shift, at)
    let mut a = ld.wrapping_sub(4);
    while a >= entry {
        let w = ctx.word_at(a)?;
        if (w & 31) as u8 == idx_reg {
            if matches!(w & 0x7F80_0000, 0x5300_0000 | 0x1300_0000) {
                mask = Some((bits32(w, 16, 6), bits32(w, 5, 5) as u8, true, a));
                break;
            }
            if (w & 0x7F80_0000) == 0x1200_0000 {
                mask = Some((bits32(w, 10, 6), bits32(w, 5, 5) as u8, false, a));
                break;
            }
        }
        if a < entry + 4 {
            break;
        }
        a -= 4;
    }
    let (field, src_reg, is_shift, mask_at) = mask?;
    // Compute in u64 before narrowing: field=0 gives 2^32, which
    // the bound check rejects (None, matching gen.py:284-286)
    // instead of overflowing a u32 shift.
    let count64: u64 = if is_shift {
        if field >= 32 {
            return None;
        }
        1u64 << (32 - field)
    } else {
        field.count_ones() as u64
    };
    if count64 == 0 || count64 > 4096 || src_reg == 31 {
        return None;
    }
    let count = count64 as u32;
    let rn = bits32(ctx.word_at(br_pc)?, 5, 5) as u8;
    let mut targets = BTreeSet::new();
    for i in 0..count {
        let mut regs: JtRegs = [None; 32];
        ctx.replay(&mut regs, entry, br_pc);
        let preset = if is_shift { (i as u64) << field } else { i as u64 };
        if src_reg < 31 {
            regs[src_reg as usize] = Some(preset);
        }
        ctx.run_to(&mut regs, mask_at, br_pc, None).ok()?;
        let t = JtCtx::reg_read(&regs, rn, false)?;
        if t % 4 != 0 || !ctx.in_text(t) {
            return None;
        }
        targets.insert(t);
    }
    if targets.is_empty() {
        None
    } else {
        Some(targets)
    }
}

/// Resolve a `br` jump table without Unicorn, mirroring gen.py
/// `jump_table` (fallthrough, then taken) and the masked fallback
/// inside the fallthrough form. None = unresolved (fallback).
/// the old generator's `computed_target(br_pc, entry)`: True if the br register comes from address arithmetic (a table) rather than
/// a load (a register-writing ADD/SUB shifted/extended register or ADR seen within 16 instructions before the br,
/// and no branch/trap between; the lifter's `op` and `asm` kinds are `InsnKind::Op` here).
fn computed_target(words: &[u32], lo: u64, br_pc: u64, entry: u64) -> bool {
    let word = |pc: u64| -> Option<u32> {
        if pc < lo || !(pc - lo).is_multiple_of(4) {
            return None;
        }
        words.get(((pc - lo) / 4) as usize).copied()
    };
    let Some(w_br) = word(br_pc) else { return false };
    let rn = (w_br >> 5) & 31;
    let mut a = match br_pc.checked_sub(4) {
        Some(v) => v,
        None => return false,
    };
    while a >= entry && br_pc - a <= 4 * 16 {
        let Some(w) = word(a) else { return false };
        if decode_or_trap(w, a).kind != InsnKind::Op {
            return false;
        }
        if (w & 31) == rn {
            if (w & 0x1F00_0000) == 0x0B00_0000 {
                return true; // ADD/SUB (shifted or extended register)
            }
            if (w & 0x9F00_0000) == 0x1000_0000 {
                return true; // ADR
            }
            return false;
        }
        a -= 4;
    }
    false
}

#[expect(clippy::too_many_arguments, reason = "the scan's inputs; a struct would only rename them")]
fn resolve_jump_table(
    br_pc: u64,
    entry: u64,
    end: u64,
    words: &[u32],
    lo: u64,
    hi: u64,
    image: &[u8],
    img_base: u64,
) -> Option<BTreeSet<u64>> {
    let ctx = JtCtx { words, lo, hi, image, img_base };
    let (r, stop) = jt_fallthrough(&ctx, br_pc, entry, end);
    if stop {
        if r.is_some() {
            return r;
        }
        if let Some(r) = jt_self_contained(&ctx, br_pc, entry, end) {
            return Some(r);
        }
        // Guard found but recovery failed: gen.py tries taken next
        // (jump_table order fallthrough -> taken).
        return jt_taken(&ctx, br_pc, entry, end);
    }
    // No guard: gen.py's fallthrough falls back to masked before
    // jump_table() tries taken.
    if let Some(r) = jt_masked(&ctx, br_pc, entry) {
        return Some(r);
    }
    jt_taken(&ctx, br_pc, entry, end)
}

/// Discover functions/blocks in `img`. `eh_starts` are image offsets
/// (module-relative), as returned by a port of
/// `tools/analyze.py:eh_frame_functions`; `img.base` is added,
/// mirroring `tools/gen.py:76-77`.
pub fn discover(img: &NsoImage, eh_starts: &[u64]) -> CfgModule {
    let lo = u64::try_from(img.base as u128 + img.text.0 as u128).expect("text range overflows u64");
    let hi = lo + img.text.1 as u64;
    let in_text = |a: u64| lo <= a && a < hi && a.is_multiple_of(4);
    let add_base = |off: i128| -> Option<u64> {
        let g = img.base as i128 + off;
        let g = u64::try_from(g).ok()?;
        in_text(g).then_some(g)
    };

    // Text words (gen.py Module.words, tools/gen.py:50).
    let nwords = (img.text.1 / 4) as usize;
    let words: Vec<u32> = (0..nwords).map(|i| img.word(lo + 4 * i as u64)).collect();

    // Boundary sources (tools/gen.py:73-85): EH starts, FUNC dynsyms,
    // RELATIVE reloc addends — all image offsets, base added here.
    let mut starts: BTreeSet<u64> = BTreeSet::new();
    for &a in eh_starts {
        if let Some(g) = add_base(a as i128) {
            starts.insert(g);
        }
    }
    for sym in &img.syms {
        if sym.shndx != 0 && (sym.info & 0xF) == 2 {
            if let Some(g) = add_base(sym.value as i128) {
                starts.insert(g);
            }
        }
    }
    for reloc in &img.relocs {
        if reloc.typ == R_AARCH64_RELATIVE {
            if let Some(g) = add_base(reloc.addend as i128) {
                starts.insert(g);
            }
        }
    }

    // Seed scan over all text words: BL targets (gen.py:710-714)
    // and the ADR/ADRP+ADD materialized-address scan
    // (gen.py:717-736). No LDR-literal seed: its target is a
    // literal-pool data address, not code (gen.py:710-736).
    let mut adrp_regs: HashMap<u8, (i128, usize)> = HashMap::new();
    for (i, &w) in words.iter().enumerate() {
        let pc = lo + 4 * i as u64;
        if (w & 0xFC00_0000) == 0x9400_0000 {
            if let Some(t) = add_offset(pc, sext(w & 0x03FF_FFFF, 26) * 4).filter(|&t| in_text(t)) {
                starts.insert(t);
            }
        }
        if (w & 0x9F00_0000) == 0x1000_0000 {
            // ADR: imm is a byte offset (Task 2 Decoded).
            if let Ok(d) = decode(w, pc) {
                if d.family == Family::DataProcImm {
                    if let Some(t) = add_offset(pc, d.imm).filter(|&t| in_text(t)) {
                        if !table_base_ahead(&words, i, d.rd) {
                            starts.insert(t);
                        }
                    }
                }
            }
        } else if (w & 0x9F00_0000) == 0x9000_0000 {
            // ADRP: imm is raw imm21; page = (pc & ~0xFFF) + (imm << 12)
            // (tools/lifter.py:205).
            if let Ok(d) = decode(w, pc) {
                let page = (pc & !0xFFF) as i128 + ((d.imm << 12) as i128);
                adrp_regs.insert(d.rd, (page, i));
            }
        } else if (w & 0xFFC0_0000) == 0x9100_0000 {
            // ADD (imm, 64-bit, no shift) on an ADRP register, shortly after.
            let rn = ((w >> 5) & 31) as u8;
            if let Some(&(page, adrp_i)) = adrp_regs.get(&rn) {
                if i - adrp_i <= 8 {
                    let t = page + (((w >> 10) & 0xFFF) as i128);
                    if let Some(t) = u64::try_from(t).ok().filter(|&t| in_text(t)) {
                        starts.insert(t);
                    }
                }
            }
        }
    }

    // Fixpoint (gen.py:737-751, with static jump-table recovery
    // replacing Unicorn): a direct branch/call target outside its
    // function's range becomes a new boundary; repeat until stable.
    let scan_range = |entry: u64, end: u64| -> Scan {
        let mut labels: BTreeSet<u64> = BTreeSet::from([entry]);
        let mut ext: BTreeSet<u64> = BTreeSet::new();
        let mut jump_tables: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut terminated = false;
        let mut a = entry;
        while a + 4 <= end {
            let d = decode_or_trap(img.word(a), a);
            match d.kind {
                InsnKind::B | InsnKind::Bcond => {
                    if let Some(t) = add_offset(a, d.imm) {
                        if entry <= t && t < end {
                            labels.insert(t);
                        } else if in_text(t) {
                            ext.insert(t);
                        }
                    }
                }
                InsnKind::Bl => {
                    if let Some(t) = add_offset(a, d.imm).filter(|&t| in_text(t)) {
                        ext.insert(t);
                    }
                }
                InsnKind::Br => {
                    // gen.py scan: resolved table targets in-range
                    // are labels; out-of-range in-text targets are
                    // new boundaries via the fixpoint (gen.py:478-479).
                    if let Some(jt) = resolve_jump_table(a, entry, end, &words, lo, hi, &img.image, img.base) {
                        for &t in &jt {
                            if entry <= t && t < end {
                                labels.insert(t);
                            } else if in_text(t) {
                                ext.insert(t);
                            }
                        }
                        jump_tables.insert(a, jt);
                    } else if computed_target(&words, lo, a, entry) {
                        // generator scan: unresolved table jump whose register comes from address arithmetic ->
                        // tables[a] = 'all': every instruction of the function is a label and the switch
                        // covers all of them (emit_function's L_dispatch), default rt_dispatch.
                        let all: BTreeSet<u64> = (entry..end).step_by(4).collect();
                        labels.extend(all.iter().copied());
                        jump_tables.insert(a, all);
                    }
                }
                _ => {}
            }
            terminated = matches!(d.kind, InsnKind::B | InsnKind::Br | InsnKind::Ret | InsnKind::Trap);
            a += 4;
        }
        if !terminated && end < hi {
            ext.insert(end);
        }
        Scan { labels, ext, jump_tables }
    };

    let mut scanned: HashMap<(u64, u64), Scan> = HashMap::new();
    loop {
        let order: Vec<u64> = starts.iter().copied().collect();
        let mut new: BTreeSet<u64> = BTreeSet::new();
        for (idx, &a) in order.iter().enumerate() {
            let end = order.get(idx + 1).copied().unwrap_or(hi);
            let scan = scanned.entry((a, end)).or_insert_with(|| scan_range(a, end));
            new.extend(scan.ext.difference(&starts).copied());
        }
        if new.is_empty() {
            break;
        }
        starts.extend(new);
    }

    // Per-function blocks: leaders are the entry, in-range branch
    // targets (scan labels, incl. resolved jump-table targets),
    // and the insn after any terminator
    // (b/bcond/bl/blr/br/ret/trap). Indirect blr contributes no
    // static target.
    let order: Vec<u64> = starts.iter().copied().collect();
    let mut functions: BTreeMap<u64, CfgFunction> = BTreeMap::new();
    for (idx, &entry) in order.iter().enumerate() {
        let end = order.get(idx + 1).copied().unwrap_or(hi);
        let scan = scan_range(entry, end);
        let mut leaders = scan.labels;
        let mut call_targets: BTreeSet<u64> = BTreeSet::new();
        let mut branch_targets: BTreeSet<u64> = BTreeSet::new();
        let mut a = entry;
        while a + 4 <= end {
            let d = decode_or_trap(img.word(a), a);
            let target = add_offset(a, d.imm);
            match d.kind {
                InsnKind::B | InsnKind::Bcond => {
                    if let Some(t) = target {
                        branch_targets.insert(t);
                    }
                }
                InsnKind::Bl => {
                    if let Some(t) = target {
                        call_targets.insert(t);
                    }
                }
                _ => {}
            }
            if !matches!(d.kind, InsnKind::Op) && a + 4 < end {
                leaders.insert(a + 4);
            }
            a += 4;
        }
        let ordered: Vec<u64> = leaders.iter().copied().collect();
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (j, &b) in ordered.iter().enumerate() {
            let bend = ordered.get(j + 1).copied().unwrap_or(end);
            let mut insns = Vec::new();
            let mut x = b;
            while x + 4 <= bend {
                insns.push(x);
                x += 4;
            }
            blocks.insert(b, insns);
        }
        functions.insert(
            entry,
            CfgFunction { entry, end, blocks, call_targets, branch_targets, jump_tables: scan.jump_tables },
        );
    }

    CfgModule { module: img.name.clone(), base: img.base, functions }
}

#[cfg(test)]
mod tests {
    /// table_base_ahead: the ADR's register reaching `br` directly or through ADDs (shifted register) counts as a
    /// table base; an ADD from other registers, or a branch on another register, does not.
    #[test]
    fn table_base_follows_add() {
        const ADR_X10: u32 = 0x1000_010A; // adr x10, #0x20
        const BR_X10: u32 = 0xD61F_0140;
        const BR_X11: u32 = 0xD61F_0160;
        const ADD_X10_X10_X12: u32 = 0x8B0C_094A; // add x10, x10, x12, lsl #2
        const ADD_X11_X10_X12: u32 = 0x8B0C_094B; // add x11, x10, x12, lsl #2
        const ADD_X11_X12_X10: u32 = 0x8B0A_098B; // add x11, x12, x10
        const ADD_X11_X13_X12: u32 = 0x8B0C_09AB; // add x11, x13, x12, lsl #2
        const NOP: u32 = 0xD503_201F;
        assert!(table_base_ahead(&[ADR_X10, NOP, BR_X10], 0, 10));
        assert!(table_base_ahead(&[ADR_X10, ADD_X10_X10_X12, BR_X10], 0, 10));
        assert!(table_base_ahead(&[ADR_X10, ADD_X11_X10_X12, BR_X11], 0, 10), "add into another register");
        assert!(table_base_ahead(&[ADR_X10, ADD_X11_X12_X10, BR_X11], 0, 10), "base as the second operand");
        assert!(!table_base_ahead(&[ADR_X10, ADD_X11_X13_X12, BR_X11], 0, 10), "add from untracked registers");
        assert!(!table_base_ahead(&[ADR_X10, NOP, BR_X11], 0, 10), "br on another register");
        let mut far = vec![ADR_X10];
        far.extend([NOP; 8]);
        far.push(BR_X10);
        assert!(!table_base_ahead(&far, 0, 10), "br beyond 8 words");
    }

    use super::*;
    use skyward_image::{Reloc, Sym};

    const BASE: u64 = 0x7000_0000_0000;
    const NOP: u32 = 0xD503_201F;
    const RET: u32 = 0xD65F_03C0;

    fn image(words: &[u32], syms: Vec<Sym>, relocs: Vec<Reloc>) -> NsoImage {
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        NsoImage {
            name: "synthetic".to_string(),
            base: BASE,
            build_id: String::new(),
            text: (0, (words.len() * 4) as u32),
            image: bytes,
            syms,
            relocs,
        }
    }

    fn sym(name: &str, info: u8, shndx: u16, value: u64) -> Sym {
        Sym { name: name.to_string(), info, shndx, value, size: 0 }
    }

    /// Diamond (b.eq over one insn at +4), bl forward to RET at +0x10,
    /// RET at the branch target +0x0c. Blocks: {entry, fallthrough, target}.
    #[test]
    fn discover_synthetic() {
        let words = [
            0x5400_0060, // b.eq BASE+0x0c
            NOP,         // fallthrough insn (skipped when eq)
            0x9400_0002, // bl BASE+0x10
            RET,         // BASE+0x0c branch target
            RET,         // BASE+0x10 callee
        ];
        let syms = vec![
            sym("entry", 0x12, 1, 0),      // GLOBAL FUNC at offset 0
            sym("notfunc", 0x10, 1, 0x0c), // NOTYPE: must not seed +0x0c
        ];
        let relocs = vec![
            Reloc {
                offset: 0x200,
                typ: 1027, // RELATIVE
                sym: 0,
                addend: 0x10,
            },
            Reloc {
                offset: 0x208,
                typ: 257, // ABS64: must not seed +0x0c
                sym: 0,
                addend: 0x0c,
            },
        ];
        let img = image(&words, syms, relocs);
        let cfg = discover(&img, &[0]);

        assert_eq!(cfg.module, "synthetic");
        assert_eq!(cfg.base, BASE);
        let keys: BTreeSet<u64> = cfg.functions.keys().copied().collect();
        assert_eq!(keys, BTreeSet::from([BASE, BASE + 0x10]));

        let f = &cfg.functions[&BASE];
        assert_eq!(f.entry, BASE);
        assert_eq!(f.end, BASE + 0x10);
        let bkeys: BTreeSet<u64> = f.blocks.keys().copied().collect();
        assert_eq!(bkeys, BTreeSet::from([BASE, BASE + 4, BASE + 0x0c]));
        assert_eq!(f.blocks[&BASE], vec![BASE]);
        assert_eq!(f.blocks[&(BASE + 4)], vec![BASE + 4, BASE + 8]);
        assert_eq!(f.blocks[&(BASE + 0x0c)], vec![BASE + 0x0c]);
        assert_eq!(f.branch_targets, BTreeSet::from([BASE + 0x0c]));
        assert_eq!(f.call_targets, BTreeSet::from([BASE + 0x10]));

        let callee = &cfg.functions[&(BASE + 0x10)];
        assert_eq!(callee.end, BASE + 0x14);
        assert_eq!(callee.blocks[&(BASE + 0x10)], vec![BASE + 0x10]);
        assert!(callee.call_targets.is_empty());
        assert!(callee.branch_targets.is_empty());
    }

    /// b target outside the current range becomes a new boundary via
    /// the fixpoint (the bl at +4 splits the range first).
    #[test]
    fn discover_fixpoint_external_branch() {
        let words = [
            0x1400_0005, // b BASE+0x14
            0x9400_0001, // bl BASE+0x08
            RET,         // BASE+0x08
            NOP,         // BASE+0x0c
            NOP,         // BASE+0x10
            RET,         // BASE+0x14
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);

        let keys: BTreeSet<u64> = cfg.functions.keys().copied().collect();
        assert_eq!(keys, BTreeSet::from([BASE, BASE + 8, BASE + 0x14]));

        let f = &cfg.functions[&BASE];
        assert_eq!(f.end, BASE + 8);
        assert_eq!(f.blocks[&BASE], vec![BASE]);
        assert_eq!(f.blocks[&(BASE + 4)], vec![BASE + 4]);
        assert_eq!(f.branch_targets, BTreeSet::from([BASE + 0x14]));
        assert_eq!(f.call_targets, BTreeSet::from([BASE + 8]));

        let mid = &cfg.functions[&(BASE + 8)];
        assert_eq!(mid.end, BASE + 0x14);
        assert_eq!(mid.blocks[&(BASE + 8)], vec![BASE + 8]);
        assert_eq!(mid.blocks[&(BASE + 0x0c)], vec![BASE + 0x0c, BASE + 0x10]);

        let last = &cfg.functions[&(BASE + 0x14)];
        assert_eq!(last.end, BASE + 0x18);
        assert_eq!(last.blocks[&(BASE + 0x14)], vec![BASE + 0x14]);
    }

    /// ADR and ADRP+ADD materialized code addresses seed boundaries
    /// (pure word scan, gen.py:715-736; no syms/relocs/bl involved).
    #[test]
    fn discover_materialized_targets() {
        let words = [
            0x9000_0000, // adrp x0, BASE page
            0x9100_5000, // add x0, x0, #0x14
            0x1000_0081, // adr x1, BASE+0x18 (pc+0x10)
            RET,         // BASE+0x0c
            NOP,         // BASE+0x10
            RET,         // BASE+0x14 (ADRP+ADD target)
            RET,         // BASE+0x18 (ADR target)
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);

        let keys: BTreeSet<u64> = cfg.functions.keys().copied().collect();
        assert_eq!(keys, BTreeSet::from([BASE, BASE + 0x14, BASE + 0x18]));

        let f = &cfg.functions[&BASE];
        assert_eq!(f.end, BASE + 0x14);
        assert_eq!(f.blocks[&BASE], vec![BASE, BASE + 4, BASE + 8, BASE + 0x0c]);
        assert_eq!(f.blocks[&(BASE + 0x10)], vec![BASE + 0x10]);
    }

    /// LDR-literal target is a literal-pool data address, not code:
    /// it must not seed a boundary (spec parity with gen.py:710-736).
    #[test]
    fn discover_ldr_literal_no_seed() {
        let words = [
            0x5800_0080, // ldr x0, literal BASE+0x10
            RET,         // BASE+0x04
            NOP,         // BASE+0x08
            NOP,         // BASE+0x0c
            RET,         // BASE+0x10
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);

        assert!(!cfg.functions.contains_key(&(BASE + 0x10)));
        let keys: BTreeSet<u64> = cfg.functions.keys().copied().collect();
        assert_eq!(keys, BTreeSet::from([BASE]));
        assert_eq!(cfg.functions[&BASE].end, BASE + 0x14);
    }

    // ---- Task 10 synthetic jump-table spike fixtures ----
    // Word fixtures hand-assembled with llvm-mc (aarch64) and
    // cross-checked against gen.py `Module.jump_table()` (Unicorn)
    // with the gudang-venv python; expected sets hand-computed from
    // the layouts below. Entry encodings per form:
    // - fallthrough: s32 target-table offsets (`ldrsw`+`add` base),
    // - taken: u64 absolute targets (`ldr` [base+idx lsl #3]),
    // - masked: u8 target-table offsets (`ldrb`+`add` base).

    /// Fallthrough guard (gen.py:341-435): `cmp w1,#2; b.hi def;
    /// adr x10,table; ldrsw x9,[x10,w1,uxtw#2]; add x9,x9,x10; br x9`.
    /// Table at +0x1c holds s32 offsets to cases at +0x28/+0x2c/+0x30.
    #[test]
    fn cfg_jump_table_fallthrough_form() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x5400_00A8, // b.hi BASE+0x18 (default)
            0x1000_00AA, // adr x10, BASE+0x1c (table)
            0xB8A1_5949, // ldrsw x9, [x10, w1, uxtw #2]
            0x8B0A_0129, // add x9, x9, x10
            0xD61F_0120, // br x9
            RET,         // BASE+0x18 default
            0x0000_000C, // entry0: case0(+0x28) - table(+0x1c)
            0x0000_0010, // entry1: case1(+0x2c) - table
            0x0000_0014, // entry2: case2(+0x30) - table
            RET,         // BASE+0x28 case0
            RET,         // BASE+0x2c case1
            RET,         // BASE+0x30 case2
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(f.jump_tables[&(BASE + 0x14)], BTreeSet::from([BASE + 0x28, BASE + 0x2c, BASE + 0x30]));
        // The ADR feeds `br x9` through `add x9, x9, x10`, so the table is not a function start (it is data), and
        // the in-range cases are labels of this function, like the taken form's.
        assert!(!cfg.functions.contains_key(&(BASE + 0x1c)), "table is not a function");
        assert_eq!(f.end, BASE + 0x34);
        for c in [BASE + 0x28, BASE + 0x2c, BASE + 0x30] {
            assert!(f.blocks.contains_key(&c) && !cfg.functions.contains_key(&c), "case {c:#x} is a label");
        }
    }

    /// The same with a branch that leaves the flags alone between the compare and its guard.
    #[test]
    fn cfg_jump_table_compare_before_another_branch() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x3600_00C0, // tbz w0, #0, BASE+0x1c
            0x5400_00A8, // b.hi BASE+0x1c (default)
            0x1000_00AA, // adr x10, BASE+0x20 (table)
            0xB8A1_5949, // ldrsw x9, [x10, w1, uxtw #2]
            0x8B0A_0129, // add x9, x9, x10
            0xD61F_0120, // br x9
            RET,         // BASE+0x1c default
            0x0000_000C,
            0x0000_0010,
            0x0000_0014,
            RET, // BASE+0x2c case0
            RET, // BASE+0x30 case1
            RET, // BASE+0x34 case2
        ];
        let cfg = discover(&image(&words, vec![], vec![]), &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(f.jump_tables[&(BASE + 0x18)], BTreeSet::from([BASE + 0x2c, BASE + 0x30, BASE + 0x34]));
    }

    /// Taken guard (gen.py:318-339): `cmp w1,#2; b.ls sblock; ret;
    /// sblock: adr x9,table; add x9,x9,x1,lsl#3; ldr x9,[x9]; br x9`.
    /// Table at +0x24 holds u64 absolute case addresses +0x3c/+0x40/+0x44.
    #[test]
    fn cfg_jump_table_taken_form() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x5400_0049, // b.ls BASE+0x0c (sblock)
            RET,         // BASE+0x08 default
            0x1000_00C9, // adr x9, BASE+0x24 (table)
            0x8B01_0D29, // add x9, x9, x1, lsl #3
            0xF940_0129, // ldr x9, [x9]
            0xD61F_0120, // br x9
            NOP,         // BASE+0x1c
            NOP,         // BASE+0x20
            0x0000_003C,
            0x0000_7000, // u64 BASE+0x3c (case0)
            0x0000_0040,
            0x0000_7000, // u64 BASE+0x40 (case1)
            0x0000_0044,
            0x0000_7000, // u64 BASE+0x44 (case2)
            RET,         // BASE+0x3c case0
            RET,         // BASE+0x40 case1
            RET,         // BASE+0x44 case2
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(f.jump_tables[&(BASE + 0x18)], BTreeSet::from([BASE + 0x3c, BASE + 0x40, BASE + 0x44]));
        // In-range targets are labels: the single function owns the
        // case blocks (ADR seed suppressed by table_base_ahead here).
        assert_eq!(f.end, BASE + 0x48);
        for c in [BASE + 0x3c, BASE + 0x40, BASE + 0x44] {
            assert!(f.blocks.contains_key(&c), "case {c:#x} block");
        }
    }

    /// Masked form (gen.py:246-316): `adr x9,table; lsr w8,w23,#30;
    /// eor w8,w8,#2; ldrb w16,[x9,x8]; add x16,x9,x16; br x16`.
    /// Byte entries at +0x1c permute cases +0x24/+0x28/+0x2c/+0x30:
    /// indices 0..3 (after eor #2) read entries [2,3,0,1] of the table.
    #[test]
    fn cfg_jump_table_masked_form() {
        let words = [
            0x1000_00E9, // adr x9, BASE+0x1c (table)
            0x531E_7EE8, // lsr w8, w23, #30
            0x521F_0108, // eor w8, w8, #2
            0x3868_6930, // ldrb w16, [x9, x8]
            0x8B10_0130, // add x16, x9, x16
            0xD61F_0200, // br x16
            NOP,         // BASE+0x18
            0x0C08_1410, // bytes: +0x10,+0x14,+0x08,+0x0c (cases2,3,0,1 - table)
            0x0000_0000,
            RET, // BASE+0x24 case0
            RET, // BASE+0x28 case1
            RET, // BASE+0x2c case2
            RET, // BASE+0x30 case3
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(f.jump_tables[&(BASE + 0x14)], BTreeSet::from([BASE + 0x24, BASE + 0x28, BASE + 0x2c, BASE + 0x30]));
        // `add x16, x9, x16; br x16`: the table is data, not a function, and the cases are labels of this function.
        assert!(!cfg.functions.contains_key(&(BASE + 0x1c)), "table is not a function");
        assert_eq!(f.end, BASE + 0x34);
        for c in [BASE + 0x24, BASE + 0x28, BASE + 0x2c, BASE + 0x30] {
            assert!(f.blocks.contains_key(&c) && !cfg.functions.contains_key(&c), "case {c:#x} is a label");
        }
    }

    /// Fallthrough shape whose table base comes from an unknown
    /// register (x0 argument, no ADR materialization): static
    /// recovery must yield None, leaving the br unresolved
    /// (gen.py jump_table() also returns None here).
    #[test]
    fn cfg_unresolved_table_stays_fallback() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x5400_0088, // b.hi BASE+0x14 (default)
            0xB8A1_5809, // ldrsw x9, [x0, w1, uxtw #2]
            0x8B00_0129, // add x9, x9, x0
            0xD61F_0120, // br x9
            RET,         // BASE+0x14 default
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        // computed_target: tables[br] = 'all' (every instruction of the function), as the generator scan.
        let all: BTreeSet<u64> = (BASE..f.end).step_by(4).collect();
        assert_eq!(f.jump_tables.get(&(BASE + 0x10)), Some(&all));
    }

    // Review fix 1 (RBIT-32): `rbit w2,w1; lsr w2,w2,#30` in the
    // fallthrough window maps indices 0,1,2 -> 0,2,1 (bit-reverse
    // within 32 bits, then top two bits). Hand-computed set = all
    // three cases; a 64-bit reversal masked to 32 bits would yield
    // index 0 for every i (single stale target). Fixture assembled
    // with llvm-mc; Unicorn jump_table() agrees {+0x30,+0x34,+0x38}.
    #[test]
    fn cfg_jump_table_rbit_w_form() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x5400_00E8, // b.hi BASE+0x20 (default)
            0x5AC0_0022, // rbit w2, w1
            0x531E_7C42, // lsr w2, w2, #30
            0x1000_00AA, // adr x10, BASE+0x24 (table)
            0xB8A2_5949, // ldrsw x9, [x10, w2, uxtw #2]
            0x8B0A_0129, // add x9, x9, x10
            0xD61F_0120, // br x9
            RET,         // BASE+0x20 default
            0x0000_000C, // entry0 (+0x30 case0)
            0x0000_0010, // entry1 (+0x34 case1)
            0x0000_0014, // entry2 (+0x38 case2)
            RET,         // BASE+0x30 case0
            RET,         // BASE+0x34 case1
            RET,         // BASE+0x38 case2
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(f.jump_tables[&(BASE + 0x1c)], BTreeSet::from([BASE + 0x30, BASE + 0x34, BASE + 0x38]));
    }

    // Review fix 2 (masked LSR immr=0): count = 2^(32-0) > 4096 ->
    // Python returns None (gen.py:284-286); recovery must yield no
    // jump table, never count=1 (shift-overflow wrap) or a panic.
    #[test]
    fn cfg_masked_lsr_zero_shift_stays_unresolved() {
        let words = [
            0x1000_00C9, // adr x9, BASE+0x18 (table)
            0x5300_7EE8, // lsr w8, w23, #0
            0x3868_6930, // ldrb w16, [x9, x8]
            0x8B10_0130, // add x16, x9, x16
            0xD61F_0200, // br x16
            NOP,         // BASE+0x14
            0x0000_0804, // bytes: entry offsets +4 (case0), +8 (case1)
            RET,         // BASE+0x1c case0
            RET,         // BASE+0x20 case1
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        // computed_target (ADR + ADD): the generator set tables[br] = 'all' even though recovery failed.
        let all: BTreeSet<u64> = (BASE..f.end).step_by(4).collect();
        assert_eq!(f.jump_tables.get(&(BASE + 0x10)), Some(&all));
    }

    // An FP instruction scheduled between the table load and `br xN` (SS HD main+5c2d9c: `fneg s11, s10; fneg s10, s15;
    // br x10`) writes a V register, not x10. Dropping GP reg 10 there hid the computed target and left the switch
    // unresolved (its br became a runtime dispatch, which fataled: no function at 70005c2dac).
    #[test]
    fn cfg_jump_table_survives_fp_op_between_load_and_br() {
        let words = [
            0x1100_0421, // add w1, w1, #1
            0x7100_0C3F, // cmp w1, #3
            0x5400_0168, // b.hi BASE+0x34 (default)
            0x1000_0169, // adr x9, BASE+0x38 (table)
            0x1000_00AA, // adr x10, BASE+0x24 (first case)
            0x1E21_41EA, // fneg s10, s15   (writes V10, must not clear x10)
            0x3861_692B, // ldrb w11, [x9, x1]
            0x8B0B_094A, // add x10, x10, w11, lsl #2
            0xD61F_0140, // br x10
            RET,         // BASE+0x24 case0
            RET,         // BASE+0x28 case1
            RET,         // BASE+0x2C case2
            RET,         // BASE+0x30 case3
            RET,         // BASE+0x34 default
            0x0302_0100, // BASE+0x38 table bytes: offsets 0,1,2,3
        ];
        let img = image(&words, vec![], vec![]);
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        assert_eq!(
            f.jump_tables.get(&(BASE + 0x20)),
            Some(&BTreeSet::from([BASE + 0x24, BASE + 0x28, BASE + 0x2C, BASE + 0x30]))
        );
    }

    // Review fix 3 (concrete-EA store): the window stores w11=-8
    // over table entry i (rodata at BASE+0x30, outside text but in
    // the image) then loads it back. Unicorn resolves {case1}
    // (+0x28) from the stored value; a stale-bytes read would give
    // {case0,case1,case2}. Recovery must abandon (None), never a
    // target computed from stale image bytes.
    #[test]
    fn cfg_store_to_table_ea_abandons_recovery() {
        let words = [
            0x7100_083F, // cmp w1, #2
            0x5400_00E8, // b.hi BASE+0x20 (default)
            0x1000_014A, // adr x10, BASE+0x30 (rodata table)
            0x1280_00EB, // mov w11, #-8
            0xB821_594B, // str w11, [x10, w1, uxtw #2]
            0xB8A1_5949, // ldrsw x9, [x10, w1, uxtw #2]
            0x8B0A_0129, // add x9, x9, x10
            0xD61F_0120, // br x9
            RET,         // BASE+0x20 default
            RET,         // BASE+0x24 case0
            RET,         // BASE+0x28 case1
            RET,         // BASE+0x2c case2
            0xFFFF_FFF4, // rodata entry0: case0(+0x24) - table(+0x30) = -12
            0xFFFF_FFF8, // entry1: case1(+0x28) - table = -8
            0xFFFF_FFFC, // entry2: case2(+0x2c) - table = -4
        ];
        // Text ends after case2 (0x30); the table bytes live in the
        // image beyond the text range (rodata), as in a real NSO.
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        let img = NsoImage {
            name: "synthetic".to_string(),
            base: BASE,
            build_id: String::new(),
            text: (0, 0x30),
            image: bytes,
            syms: vec![],
            relocs: vec![],
        };
        let cfg = discover(&img, &[0]);
        let f = &cfg.functions[&BASE];
        // computed-target shape: the generator set tables[br] = 'all'.
        let all: BTreeSet<u64> = (BASE..f.end).step_by(4).collect();
        assert_eq!(f.jump_tables.get(&(BASE + 0x1c)), Some(&all));
    }
}
