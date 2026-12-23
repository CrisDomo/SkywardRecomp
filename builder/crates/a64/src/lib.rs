//! AArch64 decoder subset: classification parity vs `tools/lifter.py`
//! (oracle `Lifter(0, simd='c')`) and `tools/simd_c.py` acceptance.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    DataProcImm,
    DataProcReg,
    LoadStore,
    Branch,
    SimdFp,
    Crc,
    System,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsnKind {
    Op,
    B,
    Bcond,
    Bl,
    Blr,
    Br,
    Ret,
    Trap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    pub word: u32,
    pub pc: u64,
    pub family: Family,
    pub kind: InsnKind,
    pub rd: u8,
    pub rn: u8,
    pub rm: u8,
    pub imm: i64,
    pub cond: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub u32);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported instruction word {:#010x}", self.0)
    }
}

impl std::error::Error for Unsupported {}

fn bits(w: u32, lo: u32, n: u32) -> u32 {
    (w >> lo) & ((1u32 << n) - 1)
}

fn sext(v: u32, n: u32) -> i64 {
    let v = v as u64 as i64;
    (v << (64 - n)) >> (64 - n)
}

fn ones(n: u32) -> u64 {
    // Python ints do not overflow at width 64 (lifter.py:33-34); mirror that.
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

/// `decode_bit_masks` (tools/lifter.py:49-68). Returns (wmask, tmask), or
/// None where the lifter raises Unsupported('reserved bitmask').
fn decode_bit_masks(n: u32, imms: u32, immr: u32, size: u32, immediate: bool) -> Option<(u64, u64)> {
    let x = (n << 6) | (!imms & 0x3F);
    if x == 0 {
        return None;
    }
    let length = 31 - x.leading_zeros();
    if length < 1 {
        return None;
    }
    let levels = ones(length);
    if immediate && (imms as u64 & levels) == levels {
        return None;
    }
    let s = imms as u64 & levels;
    let r = immr as u64 & levels;
    let diff = s.wrapping_sub(r) & 0x3F;
    let esize = 1u32 << length;
    let d = diff & levels;
    let welem = ones(s as u32 + 1);
    let telem = ones(d as u32 + 1);
    let wmask = replicate(ror(welem, r, esize), esize, size);
    let tmask = replicate(telem, esize, size);
    Some((wmask, tmask))
}

fn base(word: u32, pc: u64, family: Family, kind: InsnKind) -> Decoded {
    Decoded { word, pc, family, kind, rd: 31, rn: 0, rm: 0, imm: 0, cond: 15 }
}

fn err(word: u32) -> Unsupported {
    Unsupported(word)
}

/// Decode one AArch64 instruction word at guest `pc`.
///
/// Parity oracle: `Lifter(0, simd='c').lift(word, pc)` in `tools/lifter.py`
/// (dispatch at :180-194) plus the `tools/simd_c.py` acceptance predicates
/// for the FP/SIMD classes. `Err(Unsupported)` mirrors every `raise
/// Unsupported(...)` site in the lifter; words the lifter instead turns
/// into `Insn('trap', rt_udf(...))` (lifter.py:194) decode Ok with
/// `Family::Other, InsnKind::Trap`.
///
/// Operand fields (canonical per plan ruling P2; defaults rd=31, rn=0,
/// rm=0, imm=0, cond=15=AL, overridden per class below; the raw `word` is
/// always retained for fields a class does not surface):
/// - DataProcImm: rd, rn as encoded; imm = adr/adrp sign-extended imm21,
///   add/sub shifted imm12, logical-imm decoded bitmask pattern, move-wide
///   shifted imm16, bitfield immr (imms in word bits 10-15), extr lsb (rm set).
/// - DataProcReg: rd, rn, rm as encoded; imm = shift/extend amount, or the
///   3-source Ra register, or the dp1/dp2 opcode, or (ccmp) nzcv bits 0-3;
///   cond set for ccmp/csel.
/// - Crc: rd, rn, rm as encoded; imm = dp2 opcode (16..=23; sz = imm&3).
/// - LoadStore: rd = Rt, rn = base; rm = Rm (reg-offset), Rt2 (pair) or Rs
///   (exclusive); imm = byte offset (unsigned-imm scaled, unscaled imm9,
///   pair imm7 scaled, literal imm19*4).
/// - Branch: imm = byte branch offset; cond = encoded condition for
///   b.cond (15 otherwise); rd = Rt for cbz/tbz; rn = branch register for
///   br/blr/ret.
/// - SimdFp: rd, rn, rm raw fields (bits 0-4, 5-9, 16-20); for SIMD
///   load/store as LoadStore above. imm/cond default.
/// - System: rd = Rt; imm = imm16 for svc/brk, else packed sysreg key
///   (op0<<14 | op1<<11 | crn<<7 | crm<<3 | op2, lifter.py:319-320).
pub fn decode(word: u32, pc: u64) -> Result<Decoded, Unsupported> {
    // Dispatch order mirrors Lifter.lift (tools/lifter.py:182-194).
    let op0 = bits(word, 25, 4);
    if op0 & 0b1110 == 0b1000 {
        dp_imm(word, pc)
    } else if op0 & 0b1110 == 0b1010 {
        branch_sys(word, pc)
    } else if op0 & 0b0101 == 0b0100 {
        ldst(word, pc)
    } else if op0 & 0b0111 == 0b0101 {
        dp_reg(word, pc)
    } else if op0 & 0b0111 == 0b0111 {
        fp_simd(word, pc)
    } else {
        // Padding / trap words: lifter returns Insn('trap', rt_udf) here.
        Ok(base(word, pc, Family::Other, InsnKind::Trap))
    }
}

/// Data-processing (immediate), tools/lifter.py:198-272.
fn dp_imm(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    let op = bits(w, 23, 3);
    let sf = bits(w, 31, 1);
    let rd = bits(w, 0, 5) as u8;
    let rn = bits(w, 5, 5) as u8;
    let mut d = base(w, pc, Family::DataProcImm, InsnKind::Op);
    d.rd = rd;
    match op {
        0 | 1 => {
            // PC-relative (adr/adrp), lifter.py:202-208.
            d.imm = sext((bits(w, 5, 19) << 2) | bits(w, 29, 2), 21);
            Ok(d)
        }
        2 => {
            // Add/sub immediate, lifter.py:209-216.
            d.rn = rn;
            d.imm = (bits(w, 10, 12) << if bits(w, 22, 1) == 1 { 12 } else { 0 }) as i64;
            Ok(d)
        }
        4 => {
            // Logical immediate, lifter.py:217-230.
            let n = bits(w, 22, 1);
            if sf == 0 && n == 1 {
                return Err(err(w));
            }
            let size = if sf == 1 { 64 } else { 32 };
            let (wmask, _) = decode_bit_masks(n, bits(w, 10, 6), bits(w, 16, 6), size, true).ok_or_else(|| err(w))?;
            d.rn = rn;
            d.imm = wmask as i64;
            Ok(d)
        }
        5 => {
            // Move wide, lifter.py:231-243.
            let opc = bits(w, 29, 2);
            let hw = bits(w, 21, 2);
            if sf == 0 && hw > 1 {
                return Err(err(w));
            }
            match opc {
                0 | 2 | 3 => {}
                _ => return Err(err(w)),
            }
            d.imm = ((bits(w, 5, 16) as u64) << (hw * 16)) as i64;
            Ok(d)
        }
        6 => {
            // Bitfield, lifter.py:244-264.
            let opc = bits(w, 29, 2);
            let n = bits(w, 22, 1);
            if n != sf {
                return Err(err(w));
            }
            let size = if sf == 1 { 64 } else { 32 };
            decode_bit_masks(n, bits(w, 10, 6), bits(w, 16, 6), size, false).ok_or_else(|| err(w))?;
            match opc {
                0..=2 => {}
                _ => return Err(err(w)),
            }
            d.rn = rn;
            d.imm = bits(w, 16, 6) as i64;
            Ok(d)
        }
        7 => {
            // Extract, lifter.py:265-271.
            d.rn = rn;
            d.rm = bits(w, 16, 5) as u8;
            d.imm = bits(w, 10, 6) as i64;
            Ok(d)
        }
        _ => Err(err(w)),
    }
}

/// Branches and system, tools/lifter.py:276-358.
fn branch_sys(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    if bits(w, 26, 5) == 0b00101 {
        // B / BL, lifter.py:277-279.
        let mut d = base(w, pc, Family::Branch, if bits(w, 31, 1) == 1 { InsnKind::Bl } else { InsnKind::B });
        d.imm = sext(bits(w, 0, 26), 26) * 4;
        return Ok(d);
    }
    if bits(w, 25, 7) == 0b0101010 && bits(w, 4, 1) == 0 {
        // B.cond, lifter.py:280-285 (cond>=14 decodes as unconditional b).
        let cond = bits(w, 0, 4) as u8;
        let kind = if cond >= 14 { InsnKind::B } else { InsnKind::Bcond };
        let mut d = base(w, pc, Family::Branch, kind);
        d.imm = sext(bits(w, 5, 19), 19) * 4;
        d.cond = cond;
        return Ok(d);
    }
    if bits(w, 25, 6) == 0b011010 {
        // CBZ/CBNZ, lifter.py:286-289.
        let mut d = base(w, pc, Family::Branch, InsnKind::Bcond);
        d.rd = bits(w, 0, 5) as u8;
        d.imm = sext(bits(w, 5, 19), 19) * 4;
        return Ok(d);
    }
    if bits(w, 25, 6) == 0b011011 {
        // TBZ/TBNZ, lifter.py:290-294.
        let mut d = base(w, pc, Family::Branch, InsnKind::Bcond);
        d.rd = bits(w, 0, 5) as u8;
        d.imm = sext(bits(w, 5, 14), 14) * 4;
        return Ok(d);
    }
    if bits(w, 25, 7) == 0b1101011 {
        // Branch register, lifter.py:295-305.
        let opc = bits(w, 21, 4);
        if bits(w, 16, 5) != 31 || bits(w, 10, 6) != 0 || bits(w, 0, 5) != 0 {
            return Err(err(w));
        }
        let kind = match opc {
            0 => InsnKind::Br,
            1 => InsnKind::Blr,
            2 => InsnKind::Ret,
            _ => return Err(err(w)),
        };
        let mut d = base(w, pc, Family::Branch, kind);
        d.rn = bits(w, 5, 5) as u8;
        return Ok(d);
    }
    if bits(w, 24, 8) == 0b11010100 {
        // Exception generation, lifter.py:306-312.
        let opc = bits(w, 21, 3);
        let ll = bits(w, 0, 5);
        let mut d = base(w, pc, Family::System, InsnKind::Op);
        d.imm = bits(w, 5, 16) as i64;
        if opc == 0 && ll == 1 {
            return Ok(d); // svc
        }
        if opc == 1 && ll == 0 {
            d.kind = InsnKind::Trap; // brk
            return Ok(d);
        }
        return Err(err(w));
    }
    if bits(w, 22, 10) == 0b1101010100 {
        return system_class(w, pc);
    }
    Err(err(w))
}

/// System instructions, tools/lifter.py:317-358. All accepted forms are
/// 'op' in the lifter; Family::System distinguishes them.
fn system_class(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    let l = bits(w, 21, 1);
    let op0 = bits(w, 19, 2);
    let op1 = bits(w, 16, 3);
    let crn = bits(w, 12, 4);
    let crm = bits(w, 8, 4);
    let op2 = bits(w, 5, 3);
    let rt = bits(w, 0, 5) as u8;
    let mut d = base(w, pc, Family::System, InsnKind::Op);
    d.rd = rt;
    d.imm = ((op0 << 14) | (op1 << 11) | (crn << 7) | (crm << 3) | op2) as i64;
    if op0 == 0 && l == 0 {
        // Hints / barriers, lifter.py:321-328.
        if (crn == 2 && op1 == 3 && rt == 31) || (crn == 3 && op1 == 3 && rt == 31) {
            return Ok(d);
        }
        return Err(err(w));
    }
    if op0 == 1 {
        // SYS / DC ZVA, lifter.py:329-332.
        return Ok(d);
    }
    let key = (op0, op1, crn, crm, op2);
    if l == 1 {
        // MRS whitelist, lifter.py:334-349.
        const MRS: &[(u32, u32, u32, u32, u32)] = &[
            (3, 3, 13, 0, 3),
            (3, 3, 13, 0, 2),
            (3, 3, 14, 0, 0),
            (3, 3, 14, 0, 1),
            (3, 3, 14, 0, 2),
            (3, 3, 4, 2, 0),
            (3, 3, 4, 4, 0),
            (3, 3, 4, 4, 1),
            (3, 3, 0, 0, 7),
            (3, 3, 0, 0, 1),
        ];
        if MRS.contains(&key) {
            Ok(d)
        } else {
            Err(err(w))
        }
    } else {
        // MSR whitelist, lifter.py:350-358.
        const MSR: &[(u32, u32, u32, u32, u32)] =
            &[(3, 3, 13, 0, 2), (3, 3, 4, 2, 0), (3, 3, 4, 4, 0), (3, 3, 4, 4, 1)];
        if MSR.contains(&key) {
            Ok(d)
        } else {
            Err(err(w))
        }
    }
}

/// Loads/stores, tools/lifter.py:362-482 (integer) and the V=1 SIMD path
/// through `SimdC.ldst` (tools/simd_c.py:998-1145), classified SimdFp.
fn ldst(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    if bits(w, 26, 1) == 1 {
        if !simd_ldst_accepts(w) {
            return Err(err(w));
        }
        let mut d = base(w, pc, Family::SimdFp, InsnKind::Op);
        d.rd = bits(w, 0, 5) as u8;
        d.rn = bits(w, 5, 5) as u8;
        if bits(w, 27, 3) == 0b011 && bits(w, 24, 2) == 0 {
            d.imm = sext(bits(w, 5, 19), 19) * 4;
        } else if bits(w, 27, 3) == 0b101 {
            d.rm = bits(w, 10, 5) as u8;
            let opc = bits(w, 30, 2);
            d.imm = sext(bits(w, 15, 7), 7) << (2 + opc);
        } else if bits(w, 27, 3) == 0b111 {
            let size = bits(w, 30, 2);
            let opc = bits(w, 22, 2);
            let scale = if opc & 2 != 0 { 4 } else { size };
            if bits(w, 24, 2) == 1 {
                d.imm = (bits(w, 10, 12) << scale) as i64;
            } else if bits(w, 21, 1) == 1 {
                d.rm = bits(w, 16, 5) as u8;
            } else {
                d.imm = sext(bits(w, 12, 9), 9);
            }
        }
        return Ok(d);
    }
    if bits(w, 24, 6) == 0b001000 {
        // Exclusives, lifter.py:386-399. Bit 21 = 1 is the pair form (ldxp/stxp): same family and kind, with the second
        // data register in bits 10..14 (Rd2) and the acquire/release bit in bit 23 (o2). It is decoded here so the
        // semantic layer can lower it; a lone pair word is no longer "unsupported".
        let mut d = base(w, pc, Family::LoadStore, InsnKind::Op);
        d.rd = bits(w, 0, 5) as u8;
        d.rn = bits(w, 5, 5) as u8;
        d.rm = bits(w, 16, 5) as u8;
        if bits(w, 21, 1) == 1 {
            // Exclusive pair (ldxp/stxp) only: bits 10..14 hold the second data register (never 31) and the size is 32
            // or 64 bit. CAS / CASP (Rt2 = 11111, CASP with size bit 31 = 0) stay unsupported.
            let rt2 = bits(w, 10, 5);
            let size = bits(w, 30, 2);
            if rt2 == 31 || (size != 2 && size != 3) {
                return Err(err(w));
            }
            d.imm = rt2 as i64; // Rt2 (second data register)
        }
        return Ok(d);
    }
    if bits(w, 27, 3) == 0b011 && bits(w, 24, 2) == 0 {
        // Literal, lifter.py:370-379 (all opc accepted; opc=3 is prfm).
        let mut d = base(w, pc, Family::LoadStore, InsnKind::Op);
        d.rd = bits(w, 0, 5) as u8;
        d.imm = sext(bits(w, 5, 19), 19) * 4;
        return Ok(d);
    }
    if bits(w, 27, 3) == 0b101 {
        // Pair, lifter.py:401-434.
        let opc = bits(w, 30, 2);
        if opc == 3 {
            return Err(err(w));
        }
        let scale = if opc == 2 { 3 } else { 2 };
        let mut d = base(w, pc, Family::LoadStore, InsnKind::Op);
        d.rd = bits(w, 0, 5) as u8;
        d.rn = bits(w, 5, 5) as u8;
        d.rm = bits(w, 10, 5) as u8;
        d.imm = sext(bits(w, 15, 7), 7) << scale;
        return Ok(d);
    }
    if bits(w, 27, 3) == 0b111 {
        // Single register, lifter.py:436-482.
        let size = bits(w, 30, 2);
        let opc = bits(w, 22, 2);
        let mut d = base(w, pc, Family::LoadStore, InsnKind::Op);
        d.rd = bits(w, 0, 5) as u8;
        d.rn = bits(w, 5, 5) as u8;
        if bits(w, 24, 2) == 1 {
            d.imm = (bits(w, 10, 12) << size) as i64;
        } else if bits(w, 21, 1) == 1 {
            if bits(w, 10, 2) != 2 {
                return Err(err(w));
            }
            let option = bits(w, 13, 3);
            if !matches!(option, 2 | 3 | 6 | 7) {
                return Err(err(w));
            }
            d.rm = bits(w, 16, 5) as u8;
        } else {
            d.imm = sext(bits(w, 12, 9), 9);
        }
        if size == 2 && opc == 3 {
            return Err(err(w));
        }
        return Ok(d);
    }
    Err(err(w))
}

/// Data-processing (register), tools/lifter.py:520-630.
fn dp_reg(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    let sf = bits(w, 31, 1);
    let rd = bits(w, 0, 5) as u8;
    let rn = bits(w, 5, 5) as u8;
    let rm = bits(w, 16, 5) as u8;
    let mut d = base(w, pc, Family::DataProcReg, InsnKind::Op);
    d.rd = rd;
    d.rn = rn;
    d.rm = rm;
    if bits(w, 28, 1) == 0 {
        if bits(w, 24, 4) == 0b1010 {
            // Logical shifted, lifter.py:526-537.
            let amt = bits(w, 10, 6);
            if sf == 0 && amt >= 32 {
                return Err(err(w));
            }
            d.imm = amt as i64;
            return Ok(d);
        }
        if bits(w, 24, 4) == 0b1011 {
            // Add/sub shifted or extended, lifter.py:538-559.
            if bits(w, 21, 1) == 0 {
                if bits(w, 22, 2) == 3 {
                    return Err(err(w));
                }
                d.imm = bits(w, 10, 6) as i64;
            } else {
                if bits(w, 22, 2) != 0 {
                    return Err(err(w));
                }
                d.imm = bits(w, 10, 3) as i64;
            }
            return Ok(d);
        }
        return Err(err(w));
    }
    if bits(w, 24, 4) == 0b1011 {
        // Three-source, lifter.py:562-578 (checked before op2 below).
        if bits(w, 29, 2) != 0 {
            return Err(err(w));
        }
        match bits(w, 21, 3) {
            0 | 1 | 2 | 5 | 6 => {}
            _ => return Err(err(w)),
        }
        d.imm = bits(w, 10, 5) as i64; // Ra
        return Ok(d);
    }
    match bits(w, 21, 4) {
        0 => Ok(d), // adc/sbc, lifter.py:579-582
        2 => {
            // Conditional compare, lifter.py:583-588.
            d.rd = 31;
            d.imm = bits(w, 0, 4) as i64; // nzcv
            d.cond = bits(w, 12, 4) as u8;
            Ok(d)
        }
        4 => {
            // Conditional select, lifter.py:589-595: the (op,o2) map covers
            // o2=bits10-11 in {0,1} only; o2>=2 raises 'csel variant'.
            if bits(w, 10, 2) > 1 {
                return Err(err(w));
            }
            d.cond = bits(w, 12, 4) as u8;
            Ok(d)
        }
        6 => {
            let opcode = bits(w, 10, 6);
            if bits(w, 30, 1) == 1 {
                // One-source, lifter.py:598-612.
                if rm != 0 {
                    return Err(err(w));
                }
                match opcode {
                    0 | 1 | 2 | 4 | 5 => {}
                    3 => {
                        if sf == 0 {
                            return Err(err(w));
                        }
                    }
                    _ => return Err(err(w)),
                }
                d.rm = 0;
                d.imm = opcode as i64;
                return Ok(d);
            }
            if (16..=23).contains(&opcode) {
                // CRC32, lifter.py:613-617 + simd_c.py:1150-1155.
                let sz = bits(w, 10, 2);
                if (sz == 3) != (sf == 1) {
                    return Err(err(w));
                }
                d.family = Family::Crc;
                d.imm = opcode as i64;
                return Ok(d);
            }
            // Two-source div/shift-variable, lifter.py:618-629.
            match opcode {
                2 | 3 | 8 | 9 | 10 | 11 => {}
                _ => return Err(err(w)),
            }
            d.imm = opcode as i64;
            Ok(d)
        }
        _ => Err(err(w)),
    }
}

/// FP/SIMD data-processing: classification only. Acceptance is exactly
/// `SimdC.dp` (tools/simd_c.py:129-199); semantics are Task 6's.
fn fp_simd(w: u32, pc: u64) -> Result<Decoded, Unsupported> {
    if !simd_dp_accepts(w) {
        return Err(err(w));
    }
    let mut d = base(w, pc, Family::SimdFp, InsnKind::Op);
    d.rd = bits(w, 0, 5) as u8;
    d.rn = bits(w, 5, 5) as u8;
    d.rm = bits(w, 16, 5) as u8;
    Ok(d)
}

// ---------------------------------------------------------------------
// simd_c acceptance predicates. Each mirrors the `raise Unsupported`
// conditions of the named SimdC method in tools/simd_c.py, in dispatch
// order; the emitted C is Task 6's concern, only acceptance is ported.

fn _imm5_sz(w: u32) -> Option<u32> {
    // SimdC._imm5 (simd_c.py:236-241).
    let imm5 = bits(w, 16, 5);
    if imm5 & 15 == 0 {
        return None;
    }
    Some(imm5.trailing_zeros())
}

fn simd_dp_accepts(w: u32) -> bool {
    // SimdC.dp (simd_c.py:129-199).
    let op0 = bits(w, 28, 4);
    let op1 = bits(w, 23, 2);
    let op2 = bits(w, 19, 4);
    let op3 = bits(w, 10, 9);
    if op0 == 0b0100 && op1 & 2 == 0 && op2 & 7 == 5 && op3 & 0b110000011 == 0b10 {
        return crypto_aes_accepts(w);
    }
    if op0 == 0b0101 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 0 {
        return crypto_sha3_accepts(w);
    }
    if op0 == 0b0101 && op1 & 2 == 0 && op2 & 7 == 5 && op3 & 0b110000011 == 0b10 {
        return crypto_sha2_accepts(w);
    }
    if op0 & 0b1101 == 0b0101 {
        // AdvSIMD scalar (simd_c.py:137-152).
        if op1 == 0 && op2 & 0b1100 == 0 && op3 & 0b000100001 == 1 {
            return scalar_copy_accepts(w);
        }
        if op1 & 2 == 0 && op2 & 7 == 4 && op3 & 0b110000011 == 0b10 {
            return misc2_accepts(w, true);
        }
        if op1 & 2 == 0 && op2 & 7 == 6 && op3 & 0b110000011 == 0b10 {
            return scalar_pairwise_accepts(w);
        }
        if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 3 == 0 {
            return three_diff_accepts(w, true);
        }
        if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 1 != 0 {
            return three_same_accepts(w, true);
        }
        if op1 == 2 && op3 & 1 != 0 {
            return shift_imm_accepts(w, true);
        }
        if op1 & 2 != 0 && op3 & 1 == 0 {
            return indexed_accepts(w, true);
        }
        return false;
    }
    if op0 & 0b1011 == 0 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 0 {
        return tbl_accepts(w);
    }
    if op0 & 0b1011 == 0 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 2 {
        return permute_accepts(w);
    }
    if op0 & 0b1011 == 0b0010 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100001 == 0 {
        return ext_accepts(w);
    }
    if op0 & 0b1001 == 0 {
        // AdvSIMD vector (simd_c.py:159-176).
        if op1 == 0 && op2 & 0b1100 == 0 && op3 & 0b000100001 == 1 {
            return copy_accepts(w);
        }
        if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 1 != 0 {
            return three_same_accepts(w, false);
        }
        if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 3 == 0 {
            return three_diff_accepts(w, false);
        }
        if op1 & 2 == 0 && op2 & 7 == 4 && op3 & 0b110000011 == 0b10 {
            return misc2_accepts(w, false);
        }
        if op1 & 2 == 0 && op2 & 7 == 6 && op3 & 0b110000011 == 0b10 {
            return across_accepts(w);
        }
        if op1 == 2 && op2 == 0 && op3 & 1 != 0 {
            return modimm_accepts(w);
        }
        if op1 == 2 && op2 != 0 && op3 & 1 != 0 {
            return shift_imm_accepts(w, false);
        }
        if op1 & 2 != 0 && op3 & 1 == 0 {
            return indexed_accepts(w, false);
        }
        return false;
    }
    if op0 & 0b0101 == 0b0001 {
        return scalar_fp_accepts(w, op1, op2, op3);
    }
    false
}

fn crypto_aes_accepts(w: u32) -> bool {
    // simd_c.py:203-209.
    bits(w, 22, 2) == 0 && matches!(bits(w, 12, 5), 4..=7)
}

fn crypto_sha3_accepts(w: u32) -> bool {
    // simd_c.py:211-223 (opc<3, 3, 4, 5, 6 accept; 7 raises).
    bits(w, 22, 2) == 0 && bits(w, 12, 3) <= 6
}

fn crypto_sha2_accepts(w: u32) -> bool {
    // simd_c.py:225-232.
    bits(w, 22, 2) == 0 && matches!(bits(w, 12, 5), 0..=2)
}

fn scalar_copy_accepts(w: u32) -> bool {
    // simd_c.py:243-250.
    if bits(w, 29, 1) == 1 || bits(w, 11, 4) != 0 {
        return false;
    }
    match _imm5_sz(w) {
        Some(sz) => sz <= 3,
        None => false,
    }
}

fn copy_accepts(w: u32) -> bool {
    // SimdC.copy (simd_c.py:252-286).
    let q = bits(w, 30, 1);
    let op = bits(w, 29, 1);
    let imm4 = bits(w, 11, 4);
    let sz = match _imm5_sz(w) {
        Some(s) if s <= 3 => s,
        _ => return false,
    };
    if op == 1 {
        return q == 1;
    }
    match imm4 {
        0 | 1 => !(sz == 3 && q == 0),
        3 => q == 1,
        5 => sz < 2 + q,
        7 => !((q == 1 && sz != 3) || (q == 0 && sz == 3)),
        _ => false,
    }
}

fn tbl_accepts(w: u32) -> bool {
    // simd_c.py:319-323.
    bits(w, 22, 2) == 0
}

fn permute_accepts(w: u32) -> bool {
    // simd_c.py:288-307.
    let opc = bits(w, 12, 3);
    let sz = bits(w, 22, 2);
    let q = bits(w, 30, 1);
    if opc == 0 || opc == 4 {
        return false;
    }
    !(sz == 3 && q == 0)
}

fn ext_accepts(w: u32) -> bool {
    // simd_c.py:309-317.
    bits(w, 22, 2) == 0 && !(bits(w, 30, 1) == 0 && bits(w, 11, 4) >= 8)
}

fn three_same_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.three_same (simd_c.py:327-399).
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 11, 5);
    if opc >= 0b11000 {
        return three_same_fp_accepts(w, scalar);
    }
    if scalar {
        return three_same_scalar_accepts(u, sz, opc);
    }
    if sz == 3 && q == 0 && opc != 3 {
        return false;
    }
    if matches!(opc, 0 | 2 | 4 | 12 | 13 | 14 | 15) && sz == 3 {
        return false;
    }
    match opc {
        0..=17 => true,
        18 => sz != 3,
        19 => sz != 3 && (u == 0 || sz == 0),
        20 | 21 => sz != 3,
        22 => sz == 1 || sz == 2,
        23 => u == 0,
        _ => false,
    }
}

fn three_same_scalar_accepts(_u: u32, sz: u32, opc: u32) -> bool {
    // simd_c.py:411-435.
    if matches!(opc, 1 | 5 | 9 | 11) {
        return true;
    }
    if opc == 22 {
        return sz == 1 || sz == 2;
    }
    if sz != 3 {
        return false;
    }
    matches!(opc, 6 | 7 | 8 | 10 | 16 | 17)
}

fn three_same_fp_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.three_same_fp (simd_c.py:437-467); FCMP3 checked first.
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let a = bits(w, 23, 1);
    let sz = bits(w, 22, 1);
    let opc = bits(w, 11, 5);
    if !scalar && sz != 0 && q == 0 {
        return false;
    }
    let key = (u, a, opc);
    if matches!(key, (0, 0, 0b11100) | (1, 0, 0b11100) | (1, 1, 0b11100) | (1, 0, 0b11101) | (1, 1, 0b11101)) {
        return true;
    }
    if scalar {
        return matches!(key, (0, 0, 0b11011) | (0, 0, 0b11111) | (0, 1, 0b11111) | (1, 1, 0b11010));
    }
    if matches!(
        key,
        (1, 0, 0b11000) | (1, 1, 0b11000) | (1, 0, 0b11010) | (1, 1, 0b11010) | (1, 0, 0b11110) | (1, 1, 0b11110)
    ) {
        return true;
    }
    if u == 0 && opc == 0b11001 {
        return true; // FMLA/FMLS
    }
    matches!(
        key,
        (0, 0, 0b11000)
            | (0, 0, 0b11010)
            | (0, 0, 0b11011)
            | (0, 0, 0b11110)
            | (0, 0, 0b11111)
            | (0, 1, 0b11000)
            | (0, 1, 0b11010)
            | (0, 1, 0b11110)
            | (0, 1, 0b11111)
            | (1, 0, 0b11011)
            | (1, 0, 0b11111)
            | (1, 1, 0b11010)
    )
}

fn three_diff_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.three_diff (simd_c.py:471-502).
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 4);
    if scalar {
        return u == 0 && matches!(opc, 9 | 11 | 13) && matches!(sz, 1 | 2);
    }
    if opc == 14 {
        if u == 1 {
            return false;
        }
        return sz == 3 || sz == 0;
    }
    if sz == 3 || opc == 15 {
        return false;
    }
    match opc {
        9 | 11 | 13 => u == 0 && matches!(sz, 1 | 2),
        _ => true,
    }
}

fn misc2_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.misc2 (simd_c.py:506-572).
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 5);
    if opc >= 0b11000 || opc == 0b10110 || opc == 0b10111 || (0b01100..=0b01111).contains(&opc) {
        return misc2_fp_accepts(w, scalar);
    }
    if scalar {
        return misc2_scalar_accepts(u, sz, opc);
    }
    if opc == 0 || (opc == 1 && u == 0) {
        let gsz = match (u, opc) {
            (0, 0) => 3,
            (1, 0) => 2,
            (0, 1) => 1,
            _ => return false,
        };
        return sz < gsz;
    }
    if sz == 3 && q == 0 && !matches!(opc, 0b10010..=0b10100) {
        return false;
    }
    match opc {
        2 | 6 => sz != 3,
        3 => true,
        4 => sz != 3,
        5 => {
            if u == 0 {
                sz == 0
            } else {
                sz <= 1
            }
        }
        7 | 8 | 9 | 11 => true,
        10 => u == 0,
        0b10010 | 0b10100 => sz != 3,
        0b10011 => u == 1 && sz != 3,
        _ => false,
    }
}

fn misc2_scalar_accepts(u: u32, sz: u32, opc: u32) -> bool {
    // simd_c.py:574-595.
    if opc == 3 || opc == 7 {
        return true;
    }
    if opc == 0b10010 || opc == 0b10100 {
        if sz == 3 {
            return false;
        }
        return !(opc == 0b10010 && u == 0);
    }
    if sz != 3 {
        return false;
    }
    match opc {
        8 | 9 | 11 => true,
        10 => u == 0,
        _ => false,
    }
}

fn misc2_fp_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.misc2_fp (simd_c.py:597-676).
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let a = bits(w, 23, 1);
    let sz = bits(w, 22, 1);
    let opc = bits(w, 12, 5);
    if opc == 0b10110 || opc == 0b10111 {
        if a == 1 {
            return false;
        }
        if opc == 0b10110 && u == 1 {
            return sz != 0;
        }
        if scalar || u == 1 {
            return false;
        }
        return true;
    }
    if !scalar && sz != 0 && q == 0 {
        return false;
    }
    if (0b01100..=0b01111).contains(&opc) {
        if a == 0 {
            return false;
        }
        if opc == 0b01111 {
            return !scalar;
        }
        return matches!((opc, u), (0b01100, 0) | (0b01100, 1) | (0b01101, 0) | (0b01101, 1) | (0b01110, 0));
    }
    if opc == 0b11111 {
        if a == 0 {
            return false;
        }
        if u == 1 {
            return !scalar;
        }
        return scalar;
    }
    if opc == 0b11000 || opc == 0b11001 {
        if scalar {
            return false;
        }
        return matches!(
            (u, a, opc & 1),
            (0, 0, 0) | (0, 0, 1) | (0, 1, 0) | (0, 1, 1) | (1, 0, 0) | (1, 0, 1) | (1, 1, 1)
        );
    }
    if opc == 0b11010 || opc == 0b11011 || (opc == 0b11100 && a == 0) {
        return true;
    }
    if opc == 0b11100 {
        return !scalar && sz == 0;
    }
    opc == 0b11101
}

fn across_accepts(w: u32) -> bool {
    // SimdC.across (simd_c.py:680-693).
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 5);
    if opc == 0b01100 || opc == 0b01111 {
        return u == 1 && q == 1 && sz & 1 == 0;
    }
    let op = match opc {
        0b00011 => 1,
        0b01010 => 2,
        0b11010 => 3,
        0b11011 => 0,
        _ => return false,
    };
    if op == 0 && u == 1 {
        return false;
    }
    if sz == 3 {
        return false;
    }
    !(sz == 2 && q == 0)
}

fn scalar_pairwise_accepts(w: u32) -> bool {
    // SimdC.scalar_pairwise (simd_c.py:695-706).
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 5);
    if u == 0 {
        return opc == 0b11011 && sz == 3;
    }
    matches!((opc, sz >> 1), (0b01100, 0) | (0b01100, 1) | (0b01101, 0) | (0b01111, 0) | (0b01111, 1))
}

fn modimm_accepts(w: u32) -> bool {
    // SimdC.modimm (simd_c.py:710-727).
    if bits(w, 11, 1) == 1 {
        return false;
    }
    !(bits(w, 12, 4) == 15 && bits(w, 29, 1) == 1 && bits(w, 30, 1) == 0)
}

fn shift_imm_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.shift_imm (simd_c.py:731-804).
    let mut q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let immh = bits(w, 19, 4);
    let opc = bits(w, 11, 5);
    if immh == 0 {
        return false;
    }
    let sz = 31 - immh.leading_zeros();
    if scalar {
        q = 1;
    }
    if opc == 0b11100 || opc == 0b11111 {
        if sz < 2 {
            return false;
        }
        return !(sz == 3 && q == 0);
    }
    if (0b10000..=0b10011).contains(&opc) {
        if sz == 3 {
            return false;
        }
        if scalar && u == 0 && (opc == 0b10000 || opc == 0b10001) {
            return false;
        }
        return true;
    }
    if opc == 0b10100 {
        return !scalar && sz != 3;
    }
    if sz == 3 && q == 0 {
        return false;
    }
    if scalar && sz != 3 && opc != 0b01100 && opc != 0b01110 {
        return false;
    }
    match opc {
        0 | 2 | 4 | 6 | 10 | 14 => true,
        8 | 12 => u == 1,
        _ => false,
    }
}

fn indexed_accepts(w: u32, scalar: bool) -> bool {
    // SimdC.indexed (simd_c.py:808-865).
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1);
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 4);
    let fp = matches!(opc, 1 | 5 | 9) && !(u == 1 && opc != 9);
    if fp {
        if sz < 2 {
            return false;
        }
        let fsz = sz & 1;
        if fsz == 1 && bits(w, 21, 1) == 1 {
            return false; // 'indexed L', simd_c.py:818-819
        }
        return !(!scalar && fsz == 1 && q == 0);
    }
    if sz != 1 && sz != 2 {
        return false;
    }
    if scalar {
        return matches!((u, opc), (0, 3) | (0, 7) | (0, 11) | (0, 12) | (0, 13));
    }
    if matches!((u, opc), (0, 8) | (1, 0) | (1, 4) | (0, 12) | (0, 13)) {
        return true;
    }
    if !matches!(opc, 2 | 6 | 10 | 3 | 7 | 11) {
        return false;
    }
    !(u == 1 && matches!(opc, 3 | 7 | 11))
}

fn scalar_fp_accepts(w: u32, op1: u32, op2: u32, op3: u32) -> bool {
    // Scalar FP dispatch (simd_c.py:177-198).
    if bits(w, 29, 1) == 1 || (bits(w, 31, 1) == 1 && (op1 & 2 != 0 || (op2 & 4 != 0 && op3 & 0b111111 != 0))) {
        return false;
    }
    if op1 & 2 != 0 {
        return bits(w, 22, 2) <= 1; // fp_dp3 _ftype (876-882)
    }
    if op2 & 4 == 0 {
        return fp_fixed_accepts(w);
    }
    if op3 & 0b111111 == 0 {
        return fp_int_accepts(w);
    }
    if op3 & 0b11111 == 0b10000 {
        return fp_dp1_accepts(w);
    }
    if op3 & 0b1111 == 0b1000 {
        return bits(w, 22, 2) <= 1 && bits(w, 14, 2) == 0 && bits(w, 0, 3) == 0;
        // fp_cmp
    }
    if op3 & 0b111 == 0b100 {
        return bits(w, 22, 2) <= 1 && bits(w, 5, 5) == 0; // fp_imm
    }
    if op3 & 3 == 1 {
        return bits(w, 22, 2) <= 1; // fp_ccmp (935-939)
    }
    if op3 & 3 == 2 {
        return bits(w, 22, 2) <= 1 && bits(w, 12, 4) <= 8; // fp_dp2 (884-891)
    }
    if op3 & 3 == 3 {
        return bits(w, 22, 2) <= 1; // fp_csel (941-945)
    }
    false
}

fn fp_fixed_accepts(w: u32) -> bool {
    // SimdC.fp_fixed (simd_c.py:954-968).
    let sf = bits(w, 31, 1);
    let t = bits(w, 22, 2);
    let rmode = bits(w, 19, 2);
    let opc = bits(w, 16, 3);
    let scale = bits(w, 10, 6);
    if t > 1 {
        return false;
    }
    if sf == 0 && scale < 32 {
        return false;
    }
    (rmode == 0 && matches!(opc, 2 | 3)) || (rmode == 3 && matches!(opc, 0 | 1))
}

fn fp_int_accepts(w: u32) -> bool {
    // SimdC.fp_int (simd_c.py:970-994).
    let sf = bits(w, 31, 1);
    let t = bits(w, 22, 2);
    let rmode = bits(w, 19, 2);
    let opc = bits(w, 16, 3);
    if opc == 6 || opc == 7 {
        if t == 2 && sf == 1 && rmode == 1 {
            return true;
        }
        return rmode == 0 && t == sf && t <= 1;
    }
    if t > 1 {
        return false;
    }
    if opc == 2 || opc == 3 || opc == 4 || opc == 5 {
        return rmode == 0;
    }
    true
}

fn fp_dp1_accepts(w: u32) -> bool {
    // SimdC.fp_dp1 (simd_c.py:893-924).
    let t = bits(w, 22, 2);
    let opc = bits(w, 15, 6);
    if t == 3 {
        return opc == 4 || opc == 5;
    }
    if t == 2 {
        return false;
    }
    match opc {
        0 | 1 | 2 | 3 | 8 | 9 | 10 | 11 | 12 | 14 | 15 => true,
        4 => t != 0,
        5 => t != 1,
        7 => true,
        _ => false,
    }
}

fn simd_ldst_accepts(w: u32) -> bool {
    // SimdC.ldst (simd_c.py:998-1012): literal / structures / pair / reg.
    if bits(w, 27, 3) == 0b011 && bits(w, 24, 2) == 0 {
        return bits(w, 30, 2) != 3;
    }
    if bits(w, 31, 1) == 0 && matches!(bits(w, 24, 6), 0b001100 | 0b001101) {
        return ldst_struct_accepts(w);
    }
    if bits(w, 27, 3) == 0b101 {
        return bits(w, 30, 2) != 3; // ldst_pair opc==3 raises (1017-1018)
    }
    if bits(w, 27, 3) == 0b111 {
        return ldst_reg_simd_accepts(w);
    }
    false
}

fn ldst_reg_simd_accepts(w: u32) -> bool {
    // SimdC.ldst_reg (simd_c.py:1042-1085).
    let size = bits(w, 30, 2);
    let opc = bits(w, 22, 2);
    if opc & 2 != 0 && size != 0 {
        return false;
    }
    if bits(w, 24, 2) == 1 {
        return true;
    }
    if bits(w, 24, 2) != 0 {
        return false;
    }
    let kind = bits(w, 10, 2);
    if bits(w, 21, 1) == 1 {
        if kind != 2 {
            return false;
        }
        return matches!(bits(w, 13, 3), 2 | 3 | 6 | 7);
    }
    kind != 2 // unprivileged (kind 2, bit21=0) raises (1073-1074)
}

fn ldst_struct_accepts(w: u32) -> bool {
    // SimdC.ldst_struct (simd_c.py:1087-1145).
    let q = bits(w, 30, 1);
    let post = bits(w, 23, 1);
    let rm = bits(w, 16, 5);
    let sz = bits(w, 10, 2);
    if post == 0 && rm != 0 {
        return false;
    }
    if bits(w, 24, 1) == 0 {
        // Multiple structures (1093-1113).
        if bits(w, 21, 1) == 1 {
            return false;
        }
        let sel = match bits(w, 12, 4) {
            0 => (4, 1),
            2 => (1, 4),
            4 => (3, 1),
            6 => (1, 3),
            7 => (1, 1),
            8 => (2, 1),
            10 => (1, 2),
            _ => return false,
        };
        !(sz == 3 && q == 0 && sel.0 > 1)
    } else {
        // Single structure (1114-1139).
        let l = bits(w, 22, 1);
        let s = bits(w, 12, 1);
        let opc = bits(w, 13, 3);
        let scale = opc >> 1;
        if scale == 3 {
            return l == 1 && s == 0;
        }
        if scale == 1 {
            return sz & 1 == 0;
        }
        if scale == 2 {
            if sz & 2 != 0 {
                return false;
            }
            if sz & 1 != 0 && s == 1 {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PC: u64 = 0x1000;

    // Expected (Family, InsnKind) generated from the Python oracle at authoring
    // time: `Lifter(0, simd='c').lift(word, 0x1000)` (tools/lifter.py:180,
    // tools/simd_c.py). Family is the brief's class for the lifter dispatch path
    // that produced the Insn; `None` = lifter raised Unsupported.
    type Vector = (u32, Option<(Family, InsnKind)>, &'static str);
    const VECTORS: &[Vector] = &[
        (0xD2800020, Some((Family::DataProcImm, InsnKind::Op)), "movz x0, #1"),
        (0x92800020, Some((Family::DataProcImm, InsnKind::Op)), "movn x0, #1"),
        (0xF2A00020, Some((Family::DataProcImm, InsnKind::Op)), "movk x0, #1, lsl #16"),
        (0x91000420, Some((Family::DataProcImm, InsnKind::Op)), "add x0, x1, #1"),
        (0xB1000420, Some((Family::DataProcImm, InsnKind::Op)), "adds x0, x1, #1"),
        (0xD1000820, Some((Family::DataProcImm, InsnKind::Op)), "sub x0, x1, #2"),
        (0x11400420, Some((Family::DataProcImm, InsnKind::Op)), "add x0, x1, #0x1000 (sh)"),
        (0x92400020, Some((Family::DataProcImm, InsnKind::Op)), "and x0, x1, #1 (logical imm)"),
        (0xF2401C20, Some((Family::DataProcImm, InsnKind::Op)), "tst x1, #0xff (ands imm)"),
        (0x10000040, Some((Family::DataProcImm, InsnKind::Op)), "adr x0, #8"),
        (0x70000000, Some((Family::DataProcImm, InsnKind::Op)), "adrp x0, imm21=1"),
        (0xD3401C20, Some((Family::DataProcImm, InsnKind::Op)), "ubfm x0, x1, #0, #7"),
        (0x93401C20, Some((Family::DataProcImm, InsnKind::Op)), "sbfm x0, x1, #0, #7"),
        (0x93C22020, Some((Family::DataProcImm, InsnKind::Op)), "extr x0, x1, x2, #8"),
        (0x8B020020, Some((Family::DataProcReg, InsnKind::Op)), "add x0, x1, x2"),
        (0xAB020020, Some((Family::DataProcReg, InsnKind::Op)), "adds x0, x1, x2"),
        (0xCB021020, Some((Family::DataProcReg, InsnKind::Op)), "sub x0, x1, x2, lsl #4"),
        (0x0A020020, Some((Family::DataProcReg, InsnKind::Op)), "and w0, w1, w2"),
        (0x8A420820, Some((Family::DataProcReg, InsnKind::Op)), "orr x0, x1, x2, lsr #2"),
        (0xAB224820, Some((Family::DataProcReg, InsnKind::Op)), "adds x0, x1, w2, uxtw #2 (extended)"),
        (0x2AE20420, Some((Family::DataProcReg, InsnKind::Op)), "bic x0, x1, x2, ror #1"),
        (0x9A020020, Some((Family::DataProcReg, InsnKind::Op)), "adc x0, x1, x2"),
        (0xDA020020, Some((Family::DataProcReg, InsnKind::Op)), "sbc x0, x1, x2"),
        (0xBA420020, Some((Family::DataProcReg, InsnKind::Op)), "ccmp x1, x2, #0, eq"),
        (0xBA451820, Some((Family::DataProcReg, InsnKind::Op)), "ccmp x1, #5, #0, ne (imm form)"),
        (0x9A820020, Some((Family::DataProcReg, InsnKind::Op)), "csel x0, x1, x2, eq"),
        (0x9A821420, Some((Family::DataProcReg, InsnKind::Op)), "csinc x0, x1, x2, ne"),
        (0xDAC00820, Some((Family::DataProcReg, InsnKind::Op)), "rev x0, x1 (dp1)"),
        (0xDAC01020, Some((Family::DataProcReg, InsnKind::Op)), "clz x0, x1 (dp1)"),
        (0x9AC20820, Some((Family::DataProcReg, InsnKind::Op)), "udiv x0, x1, x2 (dp2)"),
        (0x9AC20C20, Some((Family::DataProcReg, InsnKind::Op)), "sdiv x0, x1, x2 (dp2)"),
        (0x9AC22020, Some((Family::DataProcReg, InsnKind::Op)), "lslv x0, x1, x2 (dp2)"),
        (0x9B020C20, Some((Family::DataProcReg, InsnKind::Op)), "madd x0, x1, x2, x3"),
        (0x9B028C20, Some((Family::DataProcReg, InsnKind::Op)), "msub x0, x1, x2, x3"),
        (0x9B220C20, Some((Family::DataProcReg, InsnKind::Op)), "smull x0, w1, w2, x3"),
        (0x9BA20C20, Some((Family::DataProcReg, InsnKind::Op)), "umull x0, w1, w2, x3"),
        (0x9B427C20, Some((Family::DataProcReg, InsnKind::Op)), "smulh x0, x1, x2"),
        (0x1AC24020, Some((Family::Crc, InsnKind::Op)), "crc32b w0, w1, w2"),
        (0x1AC24420, Some((Family::Crc, InsnKind::Op)), "crc32h w0, w1, w2"),
        (0x9AC24C20, Some((Family::Crc, InsnKind::Op)), "crc32x w0, w1, x2"),
        (0x1AC25020, Some((Family::Crc, InsnKind::Op)), "crc32cb w0, w1, w2"),
        (0xF9400020, Some((Family::LoadStore, InsnKind::Op)), "ldr x0, [x1]"),
        (0xF9000022, Some((Family::LoadStore, InsnKind::Op)), "str x2, [x1]"),
        (0xB9400420, Some((Family::LoadStore, InsnKind::Op)), "ldr w0, [x1, #4]"),
        (0x39000420, Some((Family::LoadStore, InsnKind::Op)), "strb w0, [x1, #1]"),
        (0xF85F8020, Some((Family::LoadStore, InsnKind::Op)), "ldur x0, [x1, #-8]"),
        (0xB8008020, Some((Family::LoadStore, InsnKind::Op)), "stur w0, [x1, #8]"),
        (0xF8408C20, Some((Family::LoadStore, InsnKind::Op)), "ldr x0, [x1, #8]! (pre)"),
        (0xF8008420, Some((Family::LoadStore, InsnKind::Op)), "str x0, [x1], #8 (post)"),
        (0xF8627820, Some((Family::LoadStore, InsnKind::Op)), "ldr x0, [x1, x2] (reg offset)"),
        (0xB8225820, Some((Family::LoadStore, InsnKind::Op)), "str w0, [x1, w2, uxtw #2]"),
        (0xA9400440, Some((Family::LoadStore, InsnKind::Op)), "ldp x0, x1, [x2]"),
        (0xA9017BFD, Some((Family::LoadStore, InsnKind::Op)), "stp x29, x30, [sp, #16]"),
        (0x29408440, Some((Family::LoadStore, InsnKind::Op)), "ldp w0, w1, [x2, #4]"),
        (0x58000020, Some((Family::LoadStore, InsnKind::Op)), "ldr x0, literal +4"),
        (0x18000040, Some((Family::LoadStore, InsnKind::Op)), "ldr w0, literal +8"),
        (0x98000020, Some((Family::LoadStore, InsnKind::Op)), "ldrsw x0, literal +4"),
        (0xC8420020, Some((Family::LoadStore, InsnKind::Op)), "ldxr x0, [x1]"),
        (0xC8020020, Some((Family::LoadStore, InsnKind::Op)), "stxr w2, x0, [x1]"),
        (0xBD405101, Some((Family::SimdFp, InsnKind::Op)), "ldr s1, [x8, #4] (simd ldst unsigned)"),
        (0x5C000022, Some((Family::SimdFp, InsnKind::Op)), "ldr q2, literal +4 (simd ldst literal)"),
        (0x14000001, Some((Family::Branch, InsnKind::B)), "b .+4"),
        (0x94000001, Some((Family::Branch, InsnKind::Bl)), "bl .+4"),
        (0x54000020, Some((Family::Branch, InsnKind::Bcond)), "b.eq .+4"),
        (0x5400002E, Some((Family::Branch, InsnKind::B)), "b.al .+4 (cond=14 -> b)"),
        (0xB4000040, Some((Family::Branch, InsnKind::Bcond)), "cbz x0, .+8"),
        (0x35000040, Some((Family::Branch, InsnKind::Bcond)), "cbnz w0, .+8"),
        (0x36080040, Some((Family::Branch, InsnKind::Bcond)), "tbz x0, #1, .+8"),
        (0xB7400040, Some((Family::Branch, InsnKind::Bcond)), "tbnz x0, #40, .+8"),
        (0xD61F0000, Some((Family::Branch, InsnKind::Br)), "br x0"),
        (0xD63F0020, Some((Family::Branch, InsnKind::Blr)), "blr x1"),
        (0xD65F03C0, Some((Family::Branch, InsnKind::Ret)), "ret"),
        (0x1E222820, Some((Family::SimdFp, InsnKind::Op)), "fadd s0, s1, s2"),
        (0x1E220820, Some((Family::SimdFp, InsnKind::Op)), "fmul s0, s1, s2"),
        (0x1E221820, Some((Family::SimdFp, InsnKind::Op)), "fdiv s0, s1, s2"),
        (0x1F020C20, Some((Family::SimdFp, InsnKind::Op)), "fmadd s0, s1, s2, s3"),
        (0x1E204020, Some((Family::SimdFp, InsnKind::Op)), "fmov s0, s1"),
        (0x1E20C020, Some((Family::SimdFp, InsnKind::Op)), "fabs s0, s1"),
        (0x1E270020, Some((Family::SimdFp, InsnKind::Op)), "fmov s0, w1"),
        (0x1E2E1000, Some((Family::SimdFp, InsnKind::Op)), "fmov s0, #1.0"),
        (0x1E624020, Some((Family::SimdFp, InsnKind::Op)), "fcvt s0, d1"),
        (0x1E260020, Some((Family::SimdFp, InsnKind::Op)), "fmov w0, s1 (fp_int)"),
        (0x1E220020, Some((Family::SimdFp, InsnKind::Op)), "scvtf s0, w1 (fp_int)"),
        (0x4E228420, Some((Family::SimdFp, InsnKind::Op)), "add v0.16b, v1.16b, v2.16b (three-same)"),
        (0x4E22CC20, Some((Family::SimdFp, InsnKind::Op)), "fmla v0.4s, v1.4s, v2.4s (three-same fp)"),
        (0x4E040420, Some((Family::SimdFp, InsnKind::Op)), "dup v0.16b, w1.b[0]"),
        (0x4F00E420, Some((Family::SimdFp, InsnKind::Op)), "movi v0.16b, #1 (modimm)"),
        (0xD4024681, Some((Family::System, InsnKind::Op)), "svc #0x1234"),
        (0xD4224680, Some((Family::System, InsnKind::Trap)), "brk #0x1234"),
        (0xD503201F, Some((Family::System, InsnKind::Op)), "nop (hint)"),
        (0xD5033BBF, Some((Family::System, InsnKind::Op)), "dmb ish (barrier)"),
        (0xD53BD040, Some((Family::System, InsnKind::Op)), "mrs x0, tpidr_el0"),
        (0xD51B4200, Some((Family::System, InsnKind::Op)), "msr nzcv, x0"),
        (0xD50B7420, Some((Family::System, InsnKind::Op)), "dc zva, x0 (sys)"),
        (0x00000000, Some((Family::Other, InsnKind::Trap)), "zero word -> trap"),
        (0xE7FFDEFE, Some((Family::Other, InsnKind::Trap)), "trap padding word"),
        (0xFFFFFFFF, None, "all-ones -> Unsupported"),
    ];

    const UNSUPPORTED_WORDS: &[(u32, &str)] = &[
        (0xFFFFFFFF, "fp/simd all-ones"),
        (0x91800000, "dp_imm op==3"),
        (0x12400020, "logical imm sf=0 N=1"),
        (0x52C00020, "movw sf=0 hw=2"),
        (0xD3000020, "bitfield N!=sf"),
        (0xD61F0001, "branch reg variant bits0-4!=0"),
        (0xD67F0000, "branch reg opc=3"),
        (0xD4000000, "exception opc=0 ll=0 (udf)"),
        (0xD53B0040, "mrs unknown sysreg"),
        (0xE9400440, "ldst pair opc=3"),
        (0x8BC20020, "add shifted ror"),
        (0x0A028020, "logical shifted sf=0 amt=32"),
        (0xBB020C20, "dp3 op54!=0"),
        (0xDAC10820, "dp1 rm field nonzero"),
        (0xF8620820, "ldst reg-offset option=0"),
        (0x1EA22820, "fp dp2 type=2"),
        (0x9AC24020, "crc sf=1 sz=0 mismatch"),
        (0xDC000022, "simd ldst literal opc=3"),
        (0xB9C00420, "ldst size=2 opc=3"),
    ];

    // Generated at authoring time from the Python oracle `Lifter(0, simd='c')`
    // (tools/lifter.py + tools/simd_c.py): full data-processing space
    // (bits 31-28/24-10 enumerated, rn=1 rd=0) bucketed by SimdC.dp dispatch,
    // stride-sampled 16 accepts + 16 rejects per bucket, plus structured
    // SIMD ldst (literal/pair/reg/structures) and CRC32 grids. `true` =
    // oracle lifts, `false` = oracle raises Unsupported. The a64
    // predicates must agree on every entry.
    const SIMD_VECTORS: &[(u32, bool, &str)] = &[
        (0x0C000C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=0 sz=3"),
        (0x0C001C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=1 sz=3"),
        (0x0C002022, true, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C002422, true, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C002822, true, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C002C22, true, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=2 sz=3"),
        (0x0C003C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=3 sz=3"),
        (0x0C004C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=4 sz=3"),
        (0x0C005C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=5 sz=3"),
        (0x0C006C22, true, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=6 sz=3"),
        (0x0C007C22, true, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=7 sz=3"),
        (0x0C008C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=8 sz=3"),
        (0x0C009C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=9 sz=3"),
        (0x0C00AC22, true, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=10 sz=3"),
        (0x0C00BC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=11 sz=3"),
        (0x0C00C022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C00C422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C00C822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C00CC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=12 sz=3"),
        (0x0C00DC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=13 sz=3"),
        (0x0C00EC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=14 sz=3"),
        (0x0C00FC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=0 opc=15 sz=3"),
        (0x0C010C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=0 sz=3"),
        (0x0C011C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=1 sz=3"),
        (0x0C012022, false, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C012422, false, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C012822, false, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C012C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=2 sz=3"),
        (0x0C013C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=3 sz=3"),
        (0x0C014C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=4 sz=3"),
        (0x0C015C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=5 sz=3"),
        (0x0C016C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=6 sz=3"),
        (0x0C017C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=7 sz=3"),
        (0x0C018C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=8 sz=3"),
        (0x0C019C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=9 sz=3"),
        (0x0C01AC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=10 sz=3"),
        (0x0C01BC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=11 sz=3"),
        (0x0C01C022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C01C422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C01C822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C01CC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=12 sz=3"),
        (0x0C01DC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=13 sz=3"),
        (0x0C01EC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=14 sz=3"),
        (0x0C01FC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=1 opc=15 sz=3"),
        (0x0C1F0C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=0 sz=3"),
        (0x0C1F1C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=1 sz=3"),
        (0x0C1F2022, false, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C1F2422, false, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C1F2822, false, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C1F2C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=2 sz=3"),
        (0x0C1F3C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=3 sz=3"),
        (0x0C1F4C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=4 sz=3"),
        (0x0C1F5C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=5 sz=3"),
        (0x0C1F6C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=6 sz=3"),
        (0x0C1F7C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=7 sz=3"),
        (0x0C1F8C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=8 sz=3"),
        (0x0C1F9C22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=9 sz=3"),
        (0x0C1FAC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=10 sz=3"),
        (0x0C1FBC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=11 sz=3"),
        (0x0C1FC022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C1FC422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C1FC822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C1FCC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=12 sz=3"),
        (0x0C1FDC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=13 sz=3"),
        (0x0C1FEC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=14 sz=3"),
        (0x0C1FFC22, false, "simd ldst struct single=0 Q=0 L=0 post=0 rm=31 opc=15 sz=3"),
        (0x0C400C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=0 sz=3"),
        (0x0C401C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=1 sz=3"),
        (0x0C402022, true, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0C402422, true, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0C402822, true, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0C402C22, true, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=2 sz=3"),
        (0x0C403C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=3 sz=3"),
        (0x0C404C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=4 sz=3"),
        (0x0C405C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=5 sz=3"),
        (0x0C406C22, true, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=6 sz=3"),
        (0x0C407C22, true, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=7 sz=3"),
        (0x0C408C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=8 sz=3"),
        (0x0C409C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=9 sz=3"),
        (0x0C40AC22, true, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=10 sz=3"),
        (0x0C40BC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=11 sz=3"),
        (0x0C40C022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0C40C422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0C40C822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0C40CC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=12 sz=3"),
        (0x0C40DC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=13 sz=3"),
        (0x0C40EC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=14 sz=3"),
        (0x0C40FC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=0 opc=15 sz=3"),
        (0x0C410C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=0 sz=3"),
        (0x0C411C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=1 sz=3"),
        (0x0C412022, false, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0C412422, false, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0C412822, false, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0C412C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=2 sz=3"),
        (0x0C413C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=3 sz=3"),
        (0x0C414C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=4 sz=3"),
        (0x0C415C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=5 sz=3"),
        (0x0C416C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=6 sz=3"),
        (0x0C417C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=7 sz=3"),
        (0x0C418C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=8 sz=3"),
        (0x0C419C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=9 sz=3"),
        (0x0C41AC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=10 sz=3"),
        (0x0C41BC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=11 sz=3"),
        (0x0C41C022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0C41C422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0C41C822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0C41CC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=12 sz=3"),
        (0x0C41DC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=13 sz=3"),
        (0x0C41EC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=14 sz=3"),
        (0x0C41FC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=1 opc=15 sz=3"),
        (0x0C5F0C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=0 sz=3"),
        (0x0C5F1C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=1 sz=3"),
        (0x0C5F2022, false, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0C5F2422, false, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0C5F2822, false, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0C5F2C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=2 sz=3"),
        (0x0C5F3C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=3 sz=3"),
        (0x0C5F4C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=4 sz=3"),
        (0x0C5F5C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=5 sz=3"),
        (0x0C5F6C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=6 sz=3"),
        (0x0C5F7C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=7 sz=3"),
        (0x0C5F8C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=8 sz=3"),
        (0x0C5F9C22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=9 sz=3"),
        (0x0C5FAC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=10 sz=3"),
        (0x0C5FBC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=11 sz=3"),
        (0x0C5FC022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0C5FC422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0C5FC822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0C5FCC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=12 sz=3"),
        (0x0C5FDC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=13 sz=3"),
        (0x0C5FEC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=14 sz=3"),
        (0x0C5FFC22, false, "simd ldst struct single=0 Q=0 L=1 post=0 rm=31 opc=15 sz=3"),
        (0x0C800C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=0 sz=3"),
        (0x0C801C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=1 sz=3"),
        (0x0C802022, true, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C802422, true, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C802822, true, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C802C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=2 sz=3"),
        (0x0C803C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=3 sz=3"),
        (0x0C804C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=4 sz=3"),
        (0x0C805C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=5 sz=3"),
        (0x0C806C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=6 sz=3"),
        (0x0C807C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=7 sz=3"),
        (0x0C808C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=8 sz=3"),
        (0x0C809C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=9 sz=3"),
        (0x0C80AC22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=10 sz=3"),
        (0x0C80BC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=11 sz=3"),
        (0x0C80C022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C80C422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C80C822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C80CC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=12 sz=3"),
        (0x0C80DC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=13 sz=3"),
        (0x0C80EC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=14 sz=3"),
        (0x0C80FC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=0 opc=15 sz=3"),
        (0x0C810C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=0 sz=3"),
        (0x0C811C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=1 sz=3"),
        (0x0C812022, true, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C812422, true, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C812822, true, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C812C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=2 sz=3"),
        (0x0C813C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=3 sz=3"),
        (0x0C814C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=4 sz=3"),
        (0x0C815C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=5 sz=3"),
        (0x0C816C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=6 sz=3"),
        (0x0C817C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=7 sz=3"),
        (0x0C818C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=8 sz=3"),
        (0x0C819C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=9 sz=3"),
        (0x0C81AC22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=10 sz=3"),
        (0x0C81BC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=11 sz=3"),
        (0x0C81C022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C81C422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C81C822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C81CC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=12 sz=3"),
        (0x0C81DC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=13 sz=3"),
        (0x0C81EC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=14 sz=3"),
        (0x0C81FC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=1 opc=15 sz=3"),
        (0x0C9F0C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=0 sz=3"),
        (0x0C9F1C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=1 sz=3"),
        (0x0C9F2022, true, "simd ldst struct1 single=0 Q=0 L=0 sz=0 opc2=1"),
        (0x0C9F2422, true, "simd ldst struct1 single=0 Q=0 L=0 sz=1 opc2=1"),
        (0x0C9F2822, true, "simd ldst struct1 single=0 Q=0 L=0 sz=2 opc2=1"),
        (0x0C9F2C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=2 sz=3"),
        (0x0C9F3C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=3 sz=3"),
        (0x0C9F4C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=4 sz=3"),
        (0x0C9F5C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=5 sz=3"),
        (0x0C9F6C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=6 sz=3"),
        (0x0C9F7C22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=7 sz=3"),
        (0x0C9F8C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=8 sz=3"),
        (0x0C9F9C22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=9 sz=3"),
        (0x0C9FAC22, true, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=10 sz=3"),
        (0x0C9FBC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=11 sz=3"),
        (0x0C9FC022, false, "simd ldst struct3 single=0 Q=0 L=0 sz=0"),
        (0x0C9FC422, false, "simd ldst struct3 single=0 Q=0 L=0 sz=1"),
        (0x0C9FC822, false, "simd ldst struct3 single=0 Q=0 L=0 sz=2"),
        (0x0C9FCC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=12 sz=3"),
        (0x0C9FDC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=13 sz=3"),
        (0x0C9FEC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=14 sz=3"),
        (0x0C9FFC22, false, "simd ldst struct single=0 Q=0 L=0 post=1 rm=31 opc=15 sz=3"),
        (0x0CC00C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=0 sz=3"),
        (0x0CC01C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=1 sz=3"),
        (0x0CC02022, true, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0CC02422, true, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0CC02822, true, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0CC02C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=2 sz=3"),
        (0x0CC03C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=3 sz=3"),
        (0x0CC04C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=4 sz=3"),
        (0x0CC05C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=5 sz=3"),
        (0x0CC06C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=6 sz=3"),
        (0x0CC07C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=7 sz=3"),
        (0x0CC08C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=8 sz=3"),
        (0x0CC09C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=9 sz=3"),
        (0x0CC0AC22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=10 sz=3"),
        (0x0CC0BC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=11 sz=3"),
        (0x0CC0C022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0CC0C422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0CC0C822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0CC0CC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=12 sz=3"),
        (0x0CC0DC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=13 sz=3"),
        (0x0CC0EC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=14 sz=3"),
        (0x0CC0FC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=0 opc=15 sz=3"),
        (0x0CC10C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=0 sz=3"),
        (0x0CC11C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=1 sz=3"),
        (0x0CC12022, true, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0CC12422, true, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0CC12822, true, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0CC12C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=2 sz=3"),
        (0x0CC13C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=3 sz=3"),
        (0x0CC14C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=4 sz=3"),
        (0x0CC15C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=5 sz=3"),
        (0x0CC16C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=6 sz=3"),
        (0x0CC17C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=7 sz=3"),
        (0x0CC18C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=8 sz=3"),
        (0x0CC19C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=9 sz=3"),
        (0x0CC1AC22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=10 sz=3"),
        (0x0CC1BC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=11 sz=3"),
        (0x0CC1C022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0CC1C422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0CC1C822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0CC1CC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=12 sz=3"),
        (0x0CC1DC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=13 sz=3"),
        (0x0CC1EC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=14 sz=3"),
        (0x0CC1FC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=1 opc=15 sz=3"),
        (0x0CDF0C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=0 sz=3"),
        (0x0CDF1C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=1 sz=3"),
        (0x0CDF2022, true, "simd ldst struct1 single=0 Q=0 L=1 sz=0 opc2=1"),
        (0x0CDF2422, true, "simd ldst struct1 single=0 Q=0 L=1 sz=1 opc2=1"),
        (0x0CDF2822, true, "simd ldst struct1 single=0 Q=0 L=1 sz=2 opc2=1"),
        (0x0CDF2C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=2 sz=3"),
        (0x0CDF3C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=3 sz=3"),
        (0x0CDF4C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=4 sz=3"),
        (0x0CDF5C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=5 sz=3"),
        (0x0CDF6C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=6 sz=3"),
        (0x0CDF7C22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=7 sz=3"),
        (0x0CDF8C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=8 sz=3"),
        (0x0CDF9C22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=9 sz=3"),
        (0x0CDFAC22, true, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=10 sz=3"),
        (0x0CDFBC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=11 sz=3"),
        (0x0CDFC022, false, "simd ldst struct3 single=0 Q=0 L=1 sz=0"),
        (0x0CDFC422, false, "simd ldst struct3 single=0 Q=0 L=1 sz=1"),
        (0x0CDFC822, false, "simd ldst struct3 single=0 Q=0 L=1 sz=2"),
        (0x0CDFCC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=12 sz=3"),
        (0x0CDFDC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=13 sz=3"),
        (0x0CDFEC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=14 sz=3"),
        (0x0CDFFC22, false, "simd ldst struct single=0 Q=0 L=1 post=1 rm=31 opc=15 sz=3"),
        (0x0D000C22, true, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=0 sz=3"),
        (0x0D001C22, true, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=1 sz=3"),
        (0x0D002022, true, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D002422, true, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D002822, true, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D002C22, true, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=2 sz=3"),
        (0x0D003C22, true, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=3 sz=3"),
        (0x0D004C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=4 sz=3"),
        (0x0D005C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=5 sz=3"),
        (0x0D006C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=6 sz=3"),
        (0x0D007C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=7 sz=3"),
        (0x0D008C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=8 sz=3"),
        (0x0D009C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=9 sz=3"),
        (0x0D00AC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=10 sz=3"),
        (0x0D00BC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=11 sz=3"),
        (0x0D00C022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D00C422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D00C822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D00CC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=12 sz=3"),
        (0x0D00DC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=13 sz=3"),
        (0x0D00EC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=14 sz=3"),
        (0x0D00FC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=0 opc=15 sz=3"),
        (0x0D010C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=0 sz=3"),
        (0x0D011C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=1 sz=3"),
        (0x0D012022, false, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D012422, false, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D012822, false, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D012C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=2 sz=3"),
        (0x0D013C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=3 sz=3"),
        (0x0D014C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=4 sz=3"),
        (0x0D015C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=5 sz=3"),
        (0x0D016C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=6 sz=3"),
        (0x0D017C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=7 sz=3"),
        (0x0D018C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=8 sz=3"),
        (0x0D019C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=9 sz=3"),
        (0x0D01AC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=10 sz=3"),
        (0x0D01BC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=11 sz=3"),
        (0x0D01C022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D01C422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D01C822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D01CC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=12 sz=3"),
        (0x0D01DC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=13 sz=3"),
        (0x0D01EC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=14 sz=3"),
        (0x0D01FC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=1 opc=15 sz=3"),
        (0x0D1F0C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=0 sz=3"),
        (0x0D1F1C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=1 sz=3"),
        (0x0D1F2022, false, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D1F2422, false, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D1F2822, false, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D1F2C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=2 sz=3"),
        (0x0D1F3C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=3 sz=3"),
        (0x0D1F4C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=4 sz=3"),
        (0x0D1F5C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=5 sz=3"),
        (0x0D1F6C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=6 sz=3"),
        (0x0D1F7C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=7 sz=3"),
        (0x0D1F8C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=8 sz=3"),
        (0x0D1F9C22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=9 sz=3"),
        (0x0D1FAC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=10 sz=3"),
        (0x0D1FBC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=11 sz=3"),
        (0x0D1FC022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D1FC422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D1FC822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D1FCC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=12 sz=3"),
        (0x0D1FDC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=13 sz=3"),
        (0x0D1FEC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=14 sz=3"),
        (0x0D1FFC22, false, "simd ldst struct single=1 Q=0 L=0 post=0 rm=31 opc=15 sz=3"),
        (0x0D400C22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=0 sz=3"),
        (0x0D401C22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=1 sz=3"),
        (0x0D402022, true, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0D402422, true, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0D402822, true, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0D402C22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=2 sz=3"),
        (0x0D403C22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=3 sz=3"),
        (0x0D404C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=4 sz=3"),
        (0x0D405C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=5 sz=3"),
        (0x0D406C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=6 sz=3"),
        (0x0D407C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=7 sz=3"),
        (0x0D408C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=8 sz=3"),
        (0x0D409C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=9 sz=3"),
        (0x0D40AC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=10 sz=3"),
        (0x0D40BC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=11 sz=3"),
        (0x0D40C022, true, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0D40C422, true, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0D40C822, true, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0D40CC22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=12 sz=3"),
        (0x0D40DC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=13 sz=3"),
        (0x0D40EC22, true, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=14 sz=3"),
        (0x0D40FC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=0 opc=15 sz=3"),
        (0x0D410C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=0 sz=3"),
        (0x0D411C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=1 sz=3"),
        (0x0D412022, false, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0D412422, false, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0D412822, false, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0D412C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=2 sz=3"),
        (0x0D413C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=3 sz=3"),
        (0x0D414C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=4 sz=3"),
        (0x0D415C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=5 sz=3"),
        (0x0D416C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=6 sz=3"),
        (0x0D417C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=7 sz=3"),
        (0x0D418C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=8 sz=3"),
        (0x0D419C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=9 sz=3"),
        (0x0D41AC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=10 sz=3"),
        (0x0D41BC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=11 sz=3"),
        (0x0D41C022, false, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0D41C422, false, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0D41C822, false, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0D41CC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=12 sz=3"),
        (0x0D41DC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=13 sz=3"),
        (0x0D41EC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=14 sz=3"),
        (0x0D41FC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=1 opc=15 sz=3"),
        (0x0D5F0C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=0 sz=3"),
        (0x0D5F1C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=1 sz=3"),
        (0x0D5F2022, false, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0D5F2422, false, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0D5F2822, false, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0D5F2C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=2 sz=3"),
        (0x0D5F3C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=3 sz=3"),
        (0x0D5F4C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=4 sz=3"),
        (0x0D5F5C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=5 sz=3"),
        (0x0D5F6C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=6 sz=3"),
        (0x0D5F7C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=7 sz=3"),
        (0x0D5F8C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=8 sz=3"),
        (0x0D5F9C22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=9 sz=3"),
        (0x0D5FAC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=10 sz=3"),
        (0x0D5FBC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=11 sz=3"),
        (0x0D5FC022, false, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0D5FC422, false, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0D5FC822, false, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0D5FCC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=12 sz=3"),
        (0x0D5FDC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=13 sz=3"),
        (0x0D5FEC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=14 sz=3"),
        (0x0D5FFC22, false, "simd ldst struct single=1 Q=0 L=1 post=0 rm=31 opc=15 sz=3"),
        (0x0D800C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=0 sz=3"),
        (0x0D801C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=1 sz=3"),
        (0x0D802022, true, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D802422, true, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D802822, true, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D802C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=2 sz=3"),
        (0x0D803C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=3 sz=3"),
        (0x0D804C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=4 sz=3"),
        (0x0D805C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=5 sz=3"),
        (0x0D806C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=6 sz=3"),
        (0x0D807C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=7 sz=3"),
        (0x0D808C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=8 sz=3"),
        (0x0D809C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=9 sz=3"),
        (0x0D80AC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=10 sz=3"),
        (0x0D80BC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=11 sz=3"),
        (0x0D80C022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D80C422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D80C822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D80CC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=12 sz=3"),
        (0x0D80DC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=13 sz=3"),
        (0x0D80EC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=14 sz=3"),
        (0x0D80FC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=0 opc=15 sz=3"),
        (0x0D810C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=0 sz=3"),
        (0x0D811C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=1 sz=3"),
        (0x0D812022, true, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D812422, true, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D812822, true, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D812C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=2 sz=3"),
        (0x0D813C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=3 sz=3"),
        (0x0D814C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=4 sz=3"),
        (0x0D815C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=5 sz=3"),
        (0x0D816C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=6 sz=3"),
        (0x0D817C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=7 sz=3"),
        (0x0D818C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=8 sz=3"),
        (0x0D819C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=9 sz=3"),
        (0x0D81AC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=10 sz=3"),
        (0x0D81BC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=11 sz=3"),
        (0x0D81C022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D81C422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D81C822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D81CC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=12 sz=3"),
        (0x0D81DC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=13 sz=3"),
        (0x0D81EC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=14 sz=3"),
        (0x0D81FC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=1 opc=15 sz=3"),
        (0x0D9F0C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=0 sz=3"),
        (0x0D9F1C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=1 sz=3"),
        (0x0D9F2022, true, "simd ldst struct1 single=1 Q=0 L=0 sz=0 opc2=1"),
        (0x0D9F2422, true, "simd ldst struct1 single=1 Q=0 L=0 sz=1 opc2=1"),
        (0x0D9F2822, true, "simd ldst struct1 single=1 Q=0 L=0 sz=2 opc2=1"),
        (0x0D9F2C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=2 sz=3"),
        (0x0D9F3C22, true, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=3 sz=3"),
        (0x0D9F4C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=4 sz=3"),
        (0x0D9F5C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=5 sz=3"),
        (0x0D9F6C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=6 sz=3"),
        (0x0D9F7C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=7 sz=3"),
        (0x0D9F8C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=8 sz=3"),
        (0x0D9F9C22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=9 sz=3"),
        (0x0D9FAC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=10 sz=3"),
        (0x0D9FBC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=11 sz=3"),
        (0x0D9FC022, false, "simd ldst struct3 single=1 Q=0 L=0 sz=0"),
        (0x0D9FC422, false, "simd ldst struct3 single=1 Q=0 L=0 sz=1"),
        (0x0D9FC822, false, "simd ldst struct3 single=1 Q=0 L=0 sz=2"),
        (0x0D9FCC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=12 sz=3"),
        (0x0D9FDC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=13 sz=3"),
        (0x0D9FEC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=14 sz=3"),
        (0x0D9FFC22, false, "simd ldst struct single=1 Q=0 L=0 post=1 rm=31 opc=15 sz=3"),
        (0x0DC00C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=0 sz=3"),
        (0x0DC01C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=1 sz=3"),
        (0x0DC02022, true, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0DC02422, true, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0DC02822, true, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0DC02C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=2 sz=3"),
        (0x0DC03C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=3 sz=3"),
        (0x0DC04C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=4 sz=3"),
        (0x0DC05C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=5 sz=3"),
        (0x0DC06C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=6 sz=3"),
        (0x0DC07C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=7 sz=3"),
        (0x0DC08C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=8 sz=3"),
        (0x0DC09C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=9 sz=3"),
        (0x0DC0AC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=10 sz=3"),
        (0x0DC0BC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=11 sz=3"),
        (0x0DC0C022, true, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0DC0C422, true, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0DC0C822, true, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0DC0CC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=12 sz=3"),
        (0x0DC0DC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=13 sz=3"),
        (0x0DC0EC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=14 sz=3"),
        (0x0DC0FC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=0 opc=15 sz=3"),
        (0x0DC10C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=0 sz=3"),
        (0x0DC11C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=1 sz=3"),
        (0x0DC12022, true, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0DC12422, true, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0DC12822, true, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0DC12C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=2 sz=3"),
        (0x0DC13C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=3 sz=3"),
        (0x0DC14C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=4 sz=3"),
        (0x0DC15C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=5 sz=3"),
        (0x0DC16C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=6 sz=3"),
        (0x0DC17C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=7 sz=3"),
        (0x0DC18C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=8 sz=3"),
        (0x0DC19C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=9 sz=3"),
        (0x0DC1AC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=10 sz=3"),
        (0x0DC1BC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=11 sz=3"),
        (0x0DC1C022, true, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0DC1C422, true, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0DC1C822, true, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0DC1CC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=12 sz=3"),
        (0x0DC1DC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=13 sz=3"),
        (0x0DC1EC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=14 sz=3"),
        (0x0DC1FC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=1 opc=15 sz=3"),
        (0x0DDF0C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=0 sz=3"),
        (0x0DDF1C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=1 sz=3"),
        (0x0DDF2022, true, "simd ldst struct1 single=1 Q=0 L=1 sz=0 opc2=1"),
        (0x0DDF2422, true, "simd ldst struct1 single=1 Q=0 L=1 sz=1 opc2=1"),
        (0x0DDF2822, true, "simd ldst struct1 single=1 Q=0 L=1 sz=2 opc2=1"),
        (0x0DDF2C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=2 sz=3"),
        (0x0DDF3C22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=3 sz=3"),
        (0x0DDF4C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=4 sz=3"),
        (0x0DDF5C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=5 sz=3"),
        (0x0DDF6C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=6 sz=3"),
        (0x0DDF7C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=7 sz=3"),
        (0x0DDF8C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=8 sz=3"),
        (0x0DDF9C22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=9 sz=3"),
        (0x0DDFAC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=10 sz=3"),
        (0x0DDFBC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=11 sz=3"),
        (0x0DDFC022, true, "simd ldst struct3 single=1 Q=0 L=1 sz=0"),
        (0x0DDFC422, true, "simd ldst struct3 single=1 Q=0 L=1 sz=1"),
        (0x0DDFC822, true, "simd ldst struct3 single=1 Q=0 L=1 sz=2"),
        (0x0DDFCC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=12 sz=3"),
        (0x0DDFDC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=13 sz=3"),
        (0x0DDFEC22, true, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=14 sz=3"),
        (0x0DDFFC22, false, "simd ldst struct single=1 Q=0 L=1 post=1 rm=31 opc=15 sz=3"),
        (0x0E000020, true, "tbl accept"),
        (0x0E000420, false, "copy reject"),
        (0x0E000820, false, "permute reject"),
        (0x0E001820, true, "permute accept"),
        (0x0E008020, false, "vector_other reject"),
        (0x0E010420, true, "copy accept"),
        (0x0E040020, true, "tbl accept"),
        (0x0E065420, false, "copy reject"),
        (0x0E080020, true, "tbl accept"),
        (0x0E0C0020, true, "tbl accept"),
        (0x0E0D1C20, false, "copy reject"),
        (0x0E0D2C20, true, "copy accept"),
        (0x0E0E1820, true, "permute accept"),
        (0x0E100020, true, "tbl accept"),
        (0x0E136C20, false, "copy reject"),
        (0x0E140020, true, "tbl accept"),
        (0x0E160820, false, "permute reject"),
        (0x0E180020, true, "tbl accept"),
        (0x0E1A3C20, true, "copy accept"),
        (0x0E1A4420, false, "copy reject"),
        (0x0E1C0020, true, "tbl accept"),
        (0x0E1C1820, true, "permute accept"),
        (0x0E200020, true, "three_diff accept"),
        (0x0E200420, true, "three_same accept"),
        (0x0E200820, true, "misc2 accept"),
        (0x0E209020, false, "three_diff reject"),
        (0x0E20B420, false, "three_same reject"),
        (0x0E20C820, false, "misc2 reject"),
        (0x0E218820, true, "misc2 accept"),
        (0x0E300820, false, "across reject"),
        (0x0E303820, true, "across accept"),
        (0x0E31A820, true, "across accept"),
        (0x0E388020, true, "three_diff accept"),
        (0x0E38BC20, true, "three_same accept"),
        (0x0E400020, false, "tbl reject"),
        (0x0E4A1820, true, "permute accept"),
        (0x0E4C0020, false, "tbl reject"),
        (0x0E4C0820, false, "permute reject"),
        (0x0E580020, false, "tbl reject"),
        (0x0E581820, true, "permute accept"),
        (0x0E5D4420, false, "vector_other reject"),
        (0x0E60F820, false, "misc2 reject"),
        (0x0E612820, true, "misc2 accept"),
        (0x0E6EC020, true, "three_diff accept"),
        (0x0E701820, false, "across reject"),
        (0x0E703820, true, "across accept"),
        (0x0E71B820, true, "across accept"),
        (0x0E75A420, true, "three_same accept"),
        (0x0E7BD420, false, "three_same reject"),
        (0x0E820820, false, "permute reject"),
        (0x0E840020, false, "tbl reject"),
        (0x0E861820, true, "permute accept"),
        (0x0E900020, false, "tbl reject"),
        (0x0E941820, true, "permute accept"),
        (0x0E980820, false, "permute reject"),
        (0x0E9C0020, false, "tbl reject"),
        (0x0EA0F820, true, "misc2 accept"),
        (0x0EA11820, false, "misc2 reject"),
        (0x0EA40020, true, "three_diff accept"),
        (0x0EACE020, false, "three_diff reject"),
        (0x0EB03820, false, "across reject"),
        (0x0EB12C20, true, "three_same accept"),
        (0x0EB92020, true, "three_diff accept"),
        (0x0EC34820, false, "permute reject"),
        (0x0EC68020, false, "vector_other reject"),
        (0x0EC80020, false, "tbl reject"),
        (0x0EC90820, false, "permute reject"),
        (0x0ECE4820, false, "permute reject"),
        (0x0ED40020, false, "tbl reject"),
        (0x0ED40820, false, "permute reject"),
        (0x0ED94820, false, "permute reject"),
        (0x0EDF0820, false, "permute reject"),
        (0x0EE08820, false, "misc2 reject"),
        (0x0EE18820, false, "misc2 reject"),
        (0x0EE4CC20, false, "three_same reject"),
        (0x0EEBB020, false, "three_diff reject"),
        (0x0EEDE420, false, "three_same reject"),
        (0x0EF00820, false, "across reject"),
        (0x0EF1E820, false, "across reject"),
        (0x0EF6FC20, false, "three_same reject"),
        (0x0EFA2020, false, "three_diff reject"),
        (0x0F000020, false, "indexed reject"),
        (0x0F000420, true, "modimm accept"),
        (0x0F000C20, false, "modimm reject"),
        (0x0F01F420, true, "modimm accept"),
        (0x0F020C20, false, "modimm reject"),
        (0x0F03F420, true, "modimm accept"),
        (0x0F041C20, false, "modimm reject"),
        (0x0F05E420, true, "modimm accept"),
        (0x0F061C20, false, "modimm reject"),
        (0x0F07E420, true, "modimm accept"),
        (0x0F080420, true, "shift_imm accept"),
        (0x0F080C20, false, "shift_imm reject"),
        (0x0F1F3420, true, "shift_imm accept"),
        (0x0F2AAC20, false, "shift_imm reject"),
        (0x0F2F8020, false, "indexed reject"),
        (0x0F331420, true, "shift_imm accept"),
        (0x0F402020, true, "indexed accept"),
        (0x0F494420, false, "shift_imm reject"),
        (0x0F5D7020, true, "indexed accept"),
        (0x0F5F4420, false, "shift_imm reject"),
        (0x0F754420, false, "shift_imm reject"),
        (0x0F7AB020, true, "indexed accept"),
        (0x0F8C0020, false, "indexed reject"),
        (0x0F921020, true, "indexed accept"),
        (0x0FA54420, false, "vector_other reject"),
        (0x0FA81020, true, "indexed accept"),
        (0x0FBE1020, true, "indexed accept"),
        (0x0FE28020, false, "indexed reject"),
        (0x0FFF0420, false, "vector_other reject"),
        (0x1AC20020, false, "crc sf=0 C=0 sz=0 op=0"),
        (0x1AC22020, true, "crc sf=0 C=0 sz=0 op=8"),
        (0x1AC24020, true, "crc sf=0 C=0 sz=0 op=16"),
        (0x1AC24420, true, "crc sf=0 C=0 sz=0 op=17"),
        (0x1AC25020, true, "crc sf=0 C=0 sz=0 op=20"),
        (0x1AC25C20, false, "crc sf=0 C=0 sz=0 op=23"),
        (0x1C000022, true, "simd ldst literal opc=0"),
        (0x1E000020, false, "fp_fixed reject"),
        (0x1E028020, true, "fp_fixed accept"),
        (0x1E03C020, true, "fp_fixed accept"),
        (0x1E104020, false, "fp_fixed reject"),
        (0x1E198020, true, "fp_fixed accept"),
        (0x1E200020, true, "fp_int accept"),
        (0x1E200420, true, "fp_ccmp accept"),
        (0x1E200820, true, "fp_dp2 accept"),
        (0x1E200C20, true, "fp_csel accept"),
        (0x1E201020, false, "fp_imm reject"),
        (0x1E202020, true, "fp_cmp accept"),
        (0x1E204020, true, "fp_dp1 accept"),
        (0x1E206020, false, "fp_cmp reject"),
        (0x1E208020, false, "fp_other reject"),
        (0x1E209820, false, "fp_dp2 reject"),
        (0x1E20C020, true, "fp_dp1 accept"),
        (0x1E21C020, true, "fp_dp1 accept"),
        (0x1E224020, false, "fp_dp1 reject"),
        (0x1E230020, true, "fp_int accept"),
        (0x1E23C020, true, "fp_dp1 accept"),
        (0x1E240420, true, "fp_ccmp accept"),
        (0x1E240820, true, "fp_dp2 accept"),
        (0x1E240C20, true, "fp_csel accept"),
        (0x1E242020, true, "fp_cmp accept"),
        (0x1E24C020, true, "fp_dp1 accept"),
        (0x1E254020, true, "fp_dp1 accept"),
        (0x1E260020, true, "fp_int accept"),
        (0x1E264020, true, "fp_dp1 accept"),
        (0x1E27C020, true, "fp_dp1 accept"),
        (0x1E280420, true, "fp_ccmp accept"),
        (0x1E280820, true, "fp_dp2 accept"),
        (0x1E280C20, true, "fp_csel accept"),
        (0x1E281020, false, "fp_imm reject"),
        (0x1E282020, true, "fp_cmp accept"),
        (0x1E288020, false, "fp_other reject"),
        (0x1E29A020, false, "fp_cmp reject"),
        (0x1E2A0020, false, "fp_int reject"),
        (0x1E2C0420, true, "fp_ccmp accept"),
        (0x1E2C0820, true, "fp_dp2 accept"),
        (0x1E2C0C20, true, "fp_csel accept"),
        (0x1E2C2020, true, "fp_cmp accept"),
        (0x1E2DA820, false, "fp_dp2 reject"),
        (0x1E2DC020, false, "fp_dp1 reject"),
        (0x1E300020, true, "fp_int accept"),
        (0x1E300420, true, "fp_ccmp accept"),
        (0x1E300820, true, "fp_dp2 accept"),
        (0x1E300C20, true, "fp_csel accept"),
        (0x1E301020, false, "fp_imm reject"),
        (0x1E302020, true, "fp_cmp accept"),
        (0x1E308020, false, "fp_other reject"),
        (0x1E32E020, false, "fp_cmp reject"),
        (0x1E340420, true, "fp_ccmp accept"),
        (0x1E340820, true, "fp_dp2 accept"),
        (0x1E340C20, true, "fp_csel accept"),
        (0x1E342020, true, "fp_cmp accept"),
        (0x1E34C020, false, "fp_dp1 reject"),
        (0x1E380420, true, "fp_ccmp accept"),
        (0x1E380820, true, "fp_dp2 accept"),
        (0x1E380C20, true, "fp_csel accept"),
        (0x1E381020, false, "fp_imm reject"),
        (0x1E382020, true, "fp_cmp accept"),
        (0x1E388020, false, "fp_other reject"),
        (0x1E390020, true, "fp_int accept"),
        (0x1E3A0020, false, "fp_int reject"),
        (0x1E3AB820, false, "fp_dp2 reject"),
        (0x1E3BC020, false, "fp_dp1 reject"),
        (0x1E3C0420, true, "fp_ccmp accept"),
        (0x1E3C0820, true, "fp_dp2 accept"),
        (0x1E3C0C20, true, "fp_csel accept"),
        (0x1E3C2020, true, "fp_cmp accept"),
        (0x1E3C6020, false, "fp_cmp reject"),
        (0x1E408020, false, "fp_fixed reject"),
        (0x1E42C020, true, "fp_fixed accept"),
        (0x1E50C020, false, "fp_fixed reject"),
        (0x1E588020, true, "fp_fixed accept"),
        (0x1E59C020, true, "fp_fixed accept"),
        (0x1E600420, true, "fp_ccmp accept"),
        (0x1E600820, true, "fp_dp2 accept"),
        (0x1E600C20, true, "fp_csel accept"),
        (0x1E601020, false, "fp_imm reject"),
        (0x1E602020, true, "fp_cmp accept"),
        (0x1E608020, false, "fp_other reject"),
        (0x1E60C020, true, "fp_dp1 accept"),
        (0x1E614020, true, "fp_dp1 accept"),
        (0x1E620020, true, "fp_int accept"),
        (0x1E624020, true, "fp_dp1 accept"),
        (0x1E640420, true, "fp_ccmp accept"),
        (0x1E640820, true, "fp_dp2 accept"),
        (0x1E640C20, true, "fp_csel accept"),
        (0x1E642020, true, "fp_cmp accept"),
        (0x1E644020, true, "fp_dp1 accept"),
        (0x1E654020, true, "fp_dp1 accept"),
        (0x1E65A020, false, "fp_cmp reject"),
        (0x1E65C020, true, "fp_dp1 accept"),
        (0x1E674020, true, "fp_dp1 accept"),
        (0x1E67C820, false, "fp_dp2 reject"),
        (0x1E680020, true, "fp_int accept"),
        (0x1E680420, true, "fp_ccmp accept"),
        (0x1E680820, true, "fp_dp2 accept"),
        (0x1E680C20, true, "fp_csel accept"),
        (0x1E681020, false, "fp_imm reject"),
        (0x1E682020, true, "fp_cmp accept"),
        (0x1E688020, false, "fp_other reject"),
        (0x1E69C020, false, "fp_dp1 reject"),
        (0x1E6C0420, true, "fp_ccmp accept"),
        (0x1E6C0820, true, "fp_dp2 accept"),
        (0x1E6C0C20, true, "fp_csel accept"),
        (0x1E6C2020, true, "fp_cmp accept"),
        (0x1E6EE020, false, "fp_cmp reject"),
        (0x1E6F0020, false, "fp_int reject"),
        (0x1E700420, true, "fp_ccmp accept"),
        (0x1E700820, true, "fp_dp2 accept"),
        (0x1E700C20, true, "fp_csel accept"),
        (0x1E701020, false, "fp_imm reject"),
        (0x1E702020, true, "fp_cmp accept"),
        (0x1E708020, false, "fp_other reject"),
        (0x1E70C020, false, "fp_dp1 reject"),
        (0x1E710020, true, "fp_int accept"),
        (0x1E740420, true, "fp_ccmp accept"),
        (0x1E740820, true, "fp_dp2 accept"),
        (0x1E740C20, true, "fp_csel accept"),
        (0x1E742020, true, "fp_cmp accept"),
        (0x1E74D820, false, "fp_dp2 reject"),
        (0x1E77C020, false, "fp_dp1 reject"),
        (0x1E780420, true, "fp_ccmp accept"),
        (0x1E780820, true, "fp_dp2 accept"),
        (0x1E780C20, true, "fp_csel accept"),
        (0x1E781020, false, "fp_imm reject"),
        (0x1E782020, true, "fp_cmp accept"),
        (0x1E786020, false, "fp_cmp reject"),
        (0x1E788020, false, "fp_other reject"),
        (0x1E7C0420, true, "fp_ccmp accept"),
        (0x1E7C0820, true, "fp_dp2 accept"),
        (0x1E7C0C20, true, "fp_csel accept"),
        (0x1E7C2020, true, "fp_cmp accept"),
        (0x1E7EC020, false, "fp_dp1 reject"),
        (0x1E7F0020, false, "fp_int reject"),
        (0x1E810020, false, "fp_fixed reject"),
        (0x1E904020, false, "fp_fixed reject"),
        (0x1E9F8020, false, "fp_fixed reject"),
        (0x1EA00420, false, "fp_ccmp reject"),
        (0x1EA00C20, false, "fp_csel reject"),
        (0x1EA01020, false, "fp_imm reject"),
        (0x1EA08020, false, "fp_other reject"),
        (0x1EA0C820, false, "fp_dp2 reject"),
        (0x1EA12020, false, "fp_cmp reject"),
        (0x1EA40420, false, "fp_ccmp reject"),
        (0x1EA40C20, false, "fp_csel reject"),
        (0x1EA64020, false, "fp_dp1 reject"),
        (0x1EA68820, false, "fp_dp2 reject"),
        (0x1EA80420, false, "fp_ccmp reject"),
        (0x1EA80C20, false, "fp_csel reject"),
        (0x1EA81020, false, "fp_imm reject"),
        (0x1EA82020, false, "fp_cmp reject"),
        (0x1EA88020, false, "fp_other reject"),
        (0x1EAC0020, false, "fp_int reject"),
        (0x1EAC0420, false, "fp_ccmp reject"),
        (0x1EAC0C20, false, "fp_csel reject"),
        (0x1EAC4820, false, "fp_dp2 reject"),
        (0x1EAD4020, false, "fp_dp1 reject"),
        (0x1EAF2020, false, "fp_cmp reject"),
        (0x1EB00420, false, "fp_ccmp reject"),
        (0x1EB00C20, false, "fp_csel reject"),
        (0x1EB01020, false, "fp_imm reject"),
        (0x1EB08020, false, "fp_other reject"),
        (0x1EB20820, false, "fp_dp2 reject"),
        (0x1EB40420, false, "fp_ccmp reject"),
        (0x1EB40C20, false, "fp_csel reject"),
        (0x1EB44020, false, "fp_dp1 reject"),
        (0x1EB62020, false, "fp_cmp reject"),
        (0x1EB7C820, false, "fp_dp2 reject"),
        (0x1EB80420, false, "fp_ccmp reject"),
        (0x1EB80C20, false, "fp_csel reject"),
        (0x1EB81020, false, "fp_imm reject"),
        (0x1EB88020, false, "fp_other reject"),
        (0x1EB90020, false, "fp_int reject"),
        (0x1EBB4020, false, "fp_dp1 reject"),
        (0x1EBC0420, false, "fp_ccmp reject"),
        (0x1EBC0C20, false, "fp_csel reject"),
        (0x1EBD2020, false, "fp_cmp reject"),
        (0x1EBD8820, false, "fp_dp2 reject"),
        (0x1ECEC020, false, "fp_fixed reject"),
        (0x1EDE0020, false, "fp_fixed reject"),
        (0x1EE00420, false, "fp_ccmp reject"),
        (0x1EE00C20, false, "fp_csel reject"),
        (0x1EE01020, false, "fp_imm reject"),
        (0x1EE08020, false, "fp_other reject"),
        (0x1EE24020, true, "fp_dp1 accept"),
        (0x1EE34820, false, "fp_dp2 reject"),
        (0x1EE3C020, false, "fp_dp1 reject"),
        (0x1EE40420, false, "fp_ccmp reject"),
        (0x1EE40C20, false, "fp_csel reject"),
        (0x1EE42020, false, "fp_cmp reject"),
        (0x1EE50020, false, "fp_int reject"),
        (0x1EE80420, false, "fp_ccmp reject"),
        (0x1EE80C20, false, "fp_csel reject"),
        (0x1EE81020, false, "fp_imm reject"),
        (0x1EE88020, false, "fp_other reject"),
        (0x1EE90820, false, "fp_dp2 reject"),
        (0x1EEAC020, false, "fp_dp1 reject"),
        (0x1EEB2020, false, "fp_cmp reject"),
        (0x1EEC0420, false, "fp_ccmp reject"),
        (0x1EEC0C20, false, "fp_csel reject"),
        (0x1EEEC820, false, "fp_dp2 reject"),
        (0x1EF00420, false, "fp_ccmp reject"),
        (0x1EF00C20, false, "fp_csel reject"),
        (0x1EF01020, false, "fp_imm reject"),
        (0x1EF08020, false, "fp_other reject"),
        (0x1EF1C020, false, "fp_dp1 reject"),
        (0x1EF20020, false, "fp_int reject"),
        (0x1EF22020, false, "fp_cmp reject"),
        (0x1EF40420, false, "fp_ccmp reject"),
        (0x1EF40C20, false, "fp_csel reject"),
        (0x1EF48820, false, "fp_dp2 reject"),
        (0x1EF80420, false, "fp_ccmp reject"),
        (0x1EF80C20, false, "fp_csel reject"),
        (0x1EF81020, false, "fp_imm reject"),
        (0x1EF88020, false, "fp_other reject"),
        (0x1EF8C020, false, "fp_dp1 reject"),
        (0x1EF92020, false, "fp_cmp reject"),
        (0x1EFA4820, false, "fp_dp2 reject"),
        (0x1EFC0420, false, "fp_ccmp reject"),
        (0x1EFC0C20, false, "fp_csel reject"),
        (0x1EFF0020, false, "fp_int reject"),
        (0x1F000020, true, "fp_dp3 accept"),
        (0x1F080020, true, "fp_dp3 accept"),
        (0x1F100020, true, "fp_dp3 accept"),
        (0x1F180020, true, "fp_dp3 accept"),
        (0x1F200020, true, "fp_dp3 accept"),
        (0x1F280020, true, "fp_dp3 accept"),
        (0x1F300020, true, "fp_dp3 accept"),
        (0x1F380020, true, "fp_dp3 accept"),
        (0x1F400020, true, "fp_dp3 accept"),
        (0x1F480020, true, "fp_dp3 accept"),
        (0x1F500020, true, "fp_dp3 accept"),
        (0x1F580020, true, "fp_dp3 accept"),
        (0x1F600020, true, "fp_dp3 accept"),
        (0x1F680020, true, "fp_dp3 accept"),
        (0x1F700020, true, "fp_dp3 accept"),
        (0x1F780020, true, "fp_dp3 accept"),
        (0x1F800020, false, "fp_dp3 reject"),
        (0x1F880020, false, "fp_dp3 reject"),
        (0x1F900020, false, "fp_dp3 reject"),
        (0x1F980020, false, "fp_dp3 reject"),
        (0x1FA00020, false, "fp_dp3 reject"),
        (0x1FA80020, false, "fp_dp3 reject"),
        (0x1FB00020, false, "fp_dp3 reject"),
        (0x1FB80020, false, "fp_dp3 reject"),
        (0x1FC00020, false, "fp_dp3 reject"),
        (0x1FC80020, false, "fp_dp3 reject"),
        (0x1FD00020, false, "fp_dp3 reject"),
        (0x1FD80020, false, "fp_dp3 reject"),
        (0x1FE00020, false, "fp_dp3 reject"),
        (0x1FE80020, false, "fp_dp3 reject"),
        (0x1FF00020, false, "fp_dp3 reject"),
        (0x1FF80020, false, "fp_dp3 reject"),
        (0x2C008C22, true, "simd ldst pair opc=0 mode=0 L=0"),
        (0x2C3F8C22, true, "simd ldst pair negimm opc=0 mode=0 L=0"),
        (0x2C408C22, true, "simd ldst pair opc=0 mode=0 L=1"),
        (0x2C7F8C22, true, "simd ldst pair negimm opc=0 mode=0 L=1"),
        (0x2C808C22, true, "simd ldst pair opc=0 mode=1 L=0"),
        (0x2CBF8C22, true, "simd ldst pair negimm opc=0 mode=1 L=0"),
        (0x2CC08C22, true, "simd ldst pair opc=0 mode=1 L=1"),
        (0x2CFF8C22, true, "simd ldst pair negimm opc=0 mode=1 L=1"),
        (0x2D008C22, true, "simd ldst pair opc=0 mode=2 L=0"),
        (0x2D3F8C22, true, "simd ldst pair negimm opc=0 mode=2 L=0"),
        (0x2D408C22, true, "simd ldst pair opc=0 mode=2 L=1"),
        (0x2D7F8C22, true, "simd ldst pair negimm opc=0 mode=2 L=1"),
        (0x2D808C22, true, "simd ldst pair opc=0 mode=3 L=0"),
        (0x2DBF8C22, true, "simd ldst pair negimm opc=0 mode=3 L=0"),
        (0x2DC08C22, true, "simd ldst pair opc=0 mode=3 L=1"),
        (0x2DFF8C22, true, "simd ldst pair negimm opc=0 mode=3 L=1"),
        (0x2E000020, true, "ext accept"),
        (0x2E004020, false, "ext reject"),
        (0x2E007420, false, "copy reject"),
        (0x2E060020, true, "ext accept"),
        (0x2E061420, false, "copy reject"),
        (0x2E0B3420, false, "copy reject"),
        (0x2E0C0020, true, "ext accept"),
        (0x2E105420, false, "copy reject"),
        (0x2E120020, true, "ext accept"),
        (0x2E156C20, false, "copy reject"),
        (0x2E180020, true, "ext accept"),
        (0x2E1A4020, false, "ext reject"),
        (0x2E1B0C20, false, "copy reject"),
        (0x2E1E0020, true, "ext accept"),
        (0x2E208820, true, "misc2 accept"),
        (0x2E20CC20, false, "three_same reject"),
        (0x2E215820, false, "misc2 reject"),
        (0x2E299C20, true, "three_same accept"),
        (0x2E2F3020, true, "three_diff accept"),
        (0x2E30A820, true, "across accept"),
        (0x2E31E820, false, "across reject"),
        (0x2E39E020, false, "three_diff reject"),
        (0x2E4A0020, false, "ext reject"),
        (0x2E570020, false, "ext reject"),
        (0x2E5CA020, false, "vector_other reject"),
        (0x2E605820, true, "misc2 accept"),
        (0x2E618820, false, "misc2 reject"),
        (0x2E643420, true, "three_same accept"),
        (0x2E6A2020, true, "three_diff accept"),
        (0x2E70A820, true, "across accept"),
        (0x2E71F820, false, "across reject"),
        (0x2E72F420, false, "three_same reject"),
        (0x2E840020, false, "ext reject"),
        (0x2E910020, false, "ext reject"),
        (0x2E9E0020, false, "ext reject"),
        (0x2EA0B820, true, "misc2 accept"),
        (0x2EA16820, false, "misc2 reject"),
        (0x2EA4E420, true, "three_same accept"),
        (0x2EA4F020, false, "three_diff reject"),
        (0x2EA51020, true, "three_diff accept"),
        (0x2EB1C820, false, "across reject"),
        (0x2EBE9C20, false, "three_same reject"),
        (0x2EC5C020, false, "vector_other reject"),
        (0x2ECB0020, false, "ext reject"),
        (0x2ED80020, false, "ext reject"),
        (0x2EE0C820, false, "misc2 reject"),
        (0x2EE1B820, false, "misc2 reject"),
        (0x2EE50020, false, "three_diff reject"),
        (0x2EE8CC20, false, "three_same reject"),
        (0x2EEA1C20, true, "three_same accept"),
        (0x2EF1A820, false, "across reject"),
        (0x2EF1E420, false, "three_same reject"),
        (0x2EF28020, false, "three_diff reject"),
        (0x2EFAFC20, false, "three_same reject"),
        (0x2F002C20, false, "modimm reject"),
        (0x2F01E420, true, "modimm accept"),
        (0x2F020C20, false, "modimm reject"),
        (0x2F03FC20, false, "modimm reject"),
        (0x2F041420, true, "modimm accept"),
        (0x2F05EC20, false, "modimm reject"),
        (0x2F062420, true, "modimm accept"),
        (0x2F07DC20, false, "modimm reject"),
        (0x2F0E9420, true, "shift_imm accept"),
        (0x2F120020, false, "indexed reject"),
        (0x2F1AFC20, false, "shift_imm reject"),
        (0x2F222420, true, "shift_imm accept"),
        (0x2F333420, true, "shift_imm accept"),
        (0x2F420420, false, "shift_imm reject"),
        (0x2F425020, false, "indexed reject"),
        (0x2F580420, false, "shift_imm reject"),
        (0x2F6E0420, false, "shift_imm reject"),
        (0x2F700020, true, "indexed accept"),
        (0x2F881020, false, "indexed reject"),
        (0x2F9E9020, true, "indexed accept"),
        (0x2FA44420, false, "vector_other reject"),
        (0x2FCC8020, false, "indexed reject"),
        (0x2FFC0020, false, "indexed reject"),
        (0x2FFE0420, false, "vector_other reject"),
        (0x3C005022, true, "simd ldst reg unscaled kind=0 size=0 opc=0"),
        (0x3C005422, true, "simd ldst reg unscaled kind=1 size=0 opc=0"),
        (0x3C005822, false, "simd ldst reg unscaled kind=2 size=0 opc=0"),
        (0x3C005C22, true, "simd ldst reg unscaled kind=3 size=0 opc=0"),
        (0x3C1FF022, true, "simd ldst reg unscaled size=0 opc=0"),
        (0x3C221822, false, "simd ldst reg re option=0 size=0 opc=0"),
        (0x3C223822, false, "simd ldst reg regoff size=0 opc=0"),
        (0x3C225822, true, "simd ldst reg re option=2 size=0 opc=0"),
        (0x3C227822, true, "simd ldst reg re option=3 size=0 opc=0"),
        (0x3C22D822, true, "simd ldst reg re option=6 size=0 opc=0"),
        (0x3C22F822, true, "simd ldst reg re option=7 size=0 opc=0"),
        (0x3C405022, true, "simd ldst reg unscaled kind=0 size=0 opc=1"),
        (0x3C405422, true, "simd ldst reg unscaled kind=1 size=0 opc=1"),
        (0x3C405822, false, "simd ldst reg unscaled kind=2 size=0 opc=1"),
        (0x3C405C22, true, "simd ldst reg unscaled kind=3 size=0 opc=1"),
        (0x3C5FF022, true, "simd ldst reg unscaled size=0 opc=1"),
        (0x3C621822, false, "simd ldst reg re option=0 size=0 opc=1"),
        (0x3C623822, false, "simd ldst reg regoff size=0 opc=1"),
        (0x3C625822, true, "simd ldst reg re option=2 size=0 opc=1"),
        (0x3C627822, true, "simd ldst reg re option=3 size=0 opc=1"),
        (0x3C62D822, true, "simd ldst reg re option=6 size=0 opc=1"),
        (0x3C62F822, true, "simd ldst reg re option=7 size=0 opc=1"),
        (0x3C805022, true, "simd ldst reg unscaled kind=0 size=0 opc=2"),
        (0x3C805422, true, "simd ldst reg unscaled kind=1 size=0 opc=2"),
        (0x3C805822, false, "simd ldst reg unscaled kind=2 size=0 opc=2"),
        (0x3C805C22, true, "simd ldst reg unscaled kind=3 size=0 opc=2"),
        (0x3C9FF022, true, "simd ldst reg unscaled size=0 opc=2"),
        (0x3CA21822, false, "simd ldst reg re option=0 size=0 opc=2"),
        (0x3CA23822, false, "simd ldst reg regoff size=0 opc=2"),
        (0x3CA25822, true, "simd ldst reg re option=2 size=0 opc=2"),
        (0x3CA27822, true, "simd ldst reg re option=3 size=0 opc=2"),
        (0x3CA2D822, true, "simd ldst reg re option=6 size=0 opc=2"),
        (0x3CA2F822, true, "simd ldst reg re option=7 size=0 opc=2"),
        (0x3CC05022, true, "simd ldst reg unscaled kind=0 size=0 opc=3"),
        (0x3CC05422, true, "simd ldst reg unscaled kind=1 size=0 opc=3"),
        (0x3CC05822, false, "simd ldst reg unscaled kind=2 size=0 opc=3"),
        (0x3CC05C22, true, "simd ldst reg unscaled kind=3 size=0 opc=3"),
        (0x3CDFF022, true, "simd ldst reg unscaled size=0 opc=3"),
        (0x3CE21822, false, "simd ldst reg re option=0 size=0 opc=3"),
        (0x3CE23822, false, "simd ldst reg regoff size=0 opc=3"),
        (0x3CE25822, true, "simd ldst reg re option=2 size=0 opc=3"),
        (0x3CE27822, true, "simd ldst reg re option=3 size=0 opc=3"),
        (0x3CE2D822, true, "simd ldst reg re option=6 size=0 opc=3"),
        (0x3CE2F822, true, "simd ldst reg re option=7 size=0 opc=3"),
        (0x3D000422, true, "simd ldst reg unsigned size=0 opc=0"),
        (0x3D400422, true, "simd ldst reg unsigned size=0 opc=1"),
        (0x3D800422, true, "simd ldst reg unsigned size=0 opc=2"),
        (0x3DC00422, true, "simd ldst reg unsigned size=0 opc=3"),
        (0x3E000020, false, "fp_ms_reject reject"),
        (0x3E57E020, false, "fp_ms_reject reject"),
        (0x3EAFC020, false, "fp_ms_reject reject"),
        (0x3F07A020, false, "fp_ms_reject reject"),
        (0x3F5F8020, false, "fp_ms_reject reject"),
        (0x3FB76020, false, "fp_ms_reject reject"),
        (0x4C000C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=0 sz=3"),
        (0x4C001C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=1 sz=3"),
        (0x4C002022, true, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C002422, true, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C002822, true, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C002C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=2 sz=3"),
        (0x4C003C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=3 sz=3"),
        (0x4C004C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=4 sz=3"),
        (0x4C005C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=5 sz=3"),
        (0x4C006C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=6 sz=3"),
        (0x4C007C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=7 sz=3"),
        (0x4C008C22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=8 sz=3"),
        (0x4C009C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=9 sz=3"),
        (0x4C00AC22, true, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=10 sz=3"),
        (0x4C00BC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=11 sz=3"),
        (0x4C00C022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C00C422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C00C822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C00CC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=12 sz=3"),
        (0x4C00DC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=13 sz=3"),
        (0x4C00EC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=14 sz=3"),
        (0x4C00FC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=0 opc=15 sz=3"),
        (0x4C010C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=0 sz=3"),
        (0x4C011C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=1 sz=3"),
        (0x4C012022, false, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C012422, false, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C012822, false, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C012C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=2 sz=3"),
        (0x4C013C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=3 sz=3"),
        (0x4C014C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=4 sz=3"),
        (0x4C015C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=5 sz=3"),
        (0x4C016C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=6 sz=3"),
        (0x4C017C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=7 sz=3"),
        (0x4C018C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=8 sz=3"),
        (0x4C019C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=9 sz=3"),
        (0x4C01AC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=10 sz=3"),
        (0x4C01BC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=11 sz=3"),
        (0x4C01C022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C01C422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C01C822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C01CC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=12 sz=3"),
        (0x4C01DC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=13 sz=3"),
        (0x4C01EC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=14 sz=3"),
        (0x4C01FC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=1 opc=15 sz=3"),
        (0x4C1F0C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=0 sz=3"),
        (0x4C1F1C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=1 sz=3"),
        (0x4C1F2022, false, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C1F2422, false, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C1F2822, false, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C1F2C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=2 sz=3"),
        (0x4C1F3C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=3 sz=3"),
        (0x4C1F4C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=4 sz=3"),
        (0x4C1F5C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=5 sz=3"),
        (0x4C1F6C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=6 sz=3"),
        (0x4C1F7C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=7 sz=3"),
        (0x4C1F8C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=8 sz=3"),
        (0x4C1F9C22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=9 sz=3"),
        (0x4C1FAC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=10 sz=3"),
        (0x4C1FBC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=11 sz=3"),
        (0x4C1FC022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C1FC422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C1FC822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C1FCC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=12 sz=3"),
        (0x4C1FDC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=13 sz=3"),
        (0x4C1FEC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=14 sz=3"),
        (0x4C1FFC22, false, "simd ldst struct single=0 Q=1 L=0 post=0 rm=31 opc=15 sz=3"),
        (0x4C400C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=0 sz=3"),
        (0x4C401C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=1 sz=3"),
        (0x4C402022, true, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4C402422, true, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4C402822, true, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4C402C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=2 sz=3"),
        (0x4C403C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=3 sz=3"),
        (0x4C404C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=4 sz=3"),
        (0x4C405C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=5 sz=3"),
        (0x4C406C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=6 sz=3"),
        (0x4C407C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=7 sz=3"),
        (0x4C408C22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=8 sz=3"),
        (0x4C409C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=9 sz=3"),
        (0x4C40AC22, true, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=10 sz=3"),
        (0x4C40BC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=11 sz=3"),
        (0x4C40C022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4C40C422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4C40C822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4C40CC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=12 sz=3"),
        (0x4C40DC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=13 sz=3"),
        (0x4C40EC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=14 sz=3"),
        (0x4C40FC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=0 opc=15 sz=3"),
        (0x4C410C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=0 sz=3"),
        (0x4C411C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=1 sz=3"),
        (0x4C412022, false, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4C412422, false, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4C412822, false, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4C412C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=2 sz=3"),
        (0x4C413C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=3 sz=3"),
        (0x4C414C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=4 sz=3"),
        (0x4C415C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=5 sz=3"),
        (0x4C416C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=6 sz=3"),
        (0x4C417C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=7 sz=3"),
        (0x4C418C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=8 sz=3"),
        (0x4C419C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=9 sz=3"),
        (0x4C41AC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=10 sz=3"),
        (0x4C41BC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=11 sz=3"),
        (0x4C41C022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4C41C422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4C41C822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4C41CC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=12 sz=3"),
        (0x4C41DC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=13 sz=3"),
        (0x4C41EC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=14 sz=3"),
        (0x4C41FC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=1 opc=15 sz=3"),
        (0x4C5F0C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=0 sz=3"),
        (0x4C5F1C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=1 sz=3"),
        (0x4C5F2022, false, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4C5F2422, false, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4C5F2822, false, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4C5F2C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=2 sz=3"),
        (0x4C5F3C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=3 sz=3"),
        (0x4C5F4C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=4 sz=3"),
        (0x4C5F5C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=5 sz=3"),
        (0x4C5F6C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=6 sz=3"),
        (0x4C5F7C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=7 sz=3"),
        (0x4C5F8C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=8 sz=3"),
        (0x4C5F9C22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=9 sz=3"),
        (0x4C5FAC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=10 sz=3"),
        (0x4C5FBC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=11 sz=3"),
        (0x4C5FC022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4C5FC422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4C5FC822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4C5FCC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=12 sz=3"),
        (0x4C5FDC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=13 sz=3"),
        (0x4C5FEC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=14 sz=3"),
        (0x4C5FFC22, false, "simd ldst struct single=0 Q=1 L=1 post=0 rm=31 opc=15 sz=3"),
        (0x4C800C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=0 sz=3"),
        (0x4C801C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=1 sz=3"),
        (0x4C802022, true, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C802422, true, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C802822, true, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C802C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=2 sz=3"),
        (0x4C803C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=3 sz=3"),
        (0x4C804C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=4 sz=3"),
        (0x4C805C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=5 sz=3"),
        (0x4C806C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=6 sz=3"),
        (0x4C807C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=7 sz=3"),
        (0x4C808C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=8 sz=3"),
        (0x4C809C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=9 sz=3"),
        (0x4C80AC22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=10 sz=3"),
        (0x4C80BC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=11 sz=3"),
        (0x4C80C022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C80C422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C80C822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C80CC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=12 sz=3"),
        (0x4C80DC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=13 sz=3"),
        (0x4C80EC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=14 sz=3"),
        (0x4C80FC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=0 opc=15 sz=3"),
        (0x4C810C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=0 sz=3"),
        (0x4C811C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=1 sz=3"),
        (0x4C812022, true, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C812422, true, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C812822, true, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C812C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=2 sz=3"),
        (0x4C813C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=3 sz=3"),
        (0x4C814C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=4 sz=3"),
        (0x4C815C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=5 sz=3"),
        (0x4C816C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=6 sz=3"),
        (0x4C817C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=7 sz=3"),
        (0x4C818C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=8 sz=3"),
        (0x4C819C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=9 sz=3"),
        (0x4C81AC22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=10 sz=3"),
        (0x4C81BC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=11 sz=3"),
        (0x4C81C022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C81C422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C81C822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C81CC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=12 sz=3"),
        (0x4C81DC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=13 sz=3"),
        (0x4C81EC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=14 sz=3"),
        (0x4C81FC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=1 opc=15 sz=3"),
        (0x4C9F0C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=0 sz=3"),
        (0x4C9F1C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=1 sz=3"),
        (0x4C9F2022, true, "simd ldst struct1 single=0 Q=1 L=0 sz=0 opc2=1"),
        (0x4C9F2422, true, "simd ldst struct1 single=0 Q=1 L=0 sz=1 opc2=1"),
        (0x4C9F2822, true, "simd ldst struct1 single=0 Q=1 L=0 sz=2 opc2=1"),
        (0x4C9F2C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=2 sz=3"),
        (0x4C9F3C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=3 sz=3"),
        (0x4C9F4C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=4 sz=3"),
        (0x4C9F5C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=5 sz=3"),
        (0x4C9F6C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=6 sz=3"),
        (0x4C9F7C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=7 sz=3"),
        (0x4C9F8C22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=8 sz=3"),
        (0x4C9F9C22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=9 sz=3"),
        (0x4C9FAC22, true, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=10 sz=3"),
        (0x4C9FBC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=11 sz=3"),
        (0x4C9FC022, false, "simd ldst struct3 single=0 Q=1 L=0 sz=0"),
        (0x4C9FC422, false, "simd ldst struct3 single=0 Q=1 L=0 sz=1"),
        (0x4C9FC822, false, "simd ldst struct3 single=0 Q=1 L=0 sz=2"),
        (0x4C9FCC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=12 sz=3"),
        (0x4C9FDC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=13 sz=3"),
        (0x4C9FEC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=14 sz=3"),
        (0x4C9FFC22, false, "simd ldst struct single=0 Q=1 L=0 post=1 rm=31 opc=15 sz=3"),
        (0x4CC00C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=0 sz=3"),
        (0x4CC01C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=1 sz=3"),
        (0x4CC02022, true, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4CC02422, true, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4CC02822, true, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4CC02C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=2 sz=3"),
        (0x4CC03C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=3 sz=3"),
        (0x4CC04C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=4 sz=3"),
        (0x4CC05C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=5 sz=3"),
        (0x4CC06C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=6 sz=3"),
        (0x4CC07C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=7 sz=3"),
        (0x4CC08C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=8 sz=3"),
        (0x4CC09C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=9 sz=3"),
        (0x4CC0AC22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=10 sz=3"),
        (0x4CC0BC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=11 sz=3"),
        (0x4CC0C022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4CC0C422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4CC0C822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4CC0CC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=12 sz=3"),
        (0x4CC0DC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=13 sz=3"),
        (0x4CC0EC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=14 sz=3"),
        (0x4CC0FC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=0 opc=15 sz=3"),
        (0x4CC10C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=0 sz=3"),
        (0x4CC11C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=1 sz=3"),
        (0x4CC12022, true, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4CC12422, true, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4CC12822, true, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4CC12C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=2 sz=3"),
        (0x4CC13C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=3 sz=3"),
        (0x4CC14C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=4 sz=3"),
        (0x4CC15C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=5 sz=3"),
        (0x4CC16C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=6 sz=3"),
        (0x4CC17C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=7 sz=3"),
        (0x4CC18C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=8 sz=3"),
        (0x4CC19C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=9 sz=3"),
        (0x4CC1AC22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=10 sz=3"),
        (0x4CC1BC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=11 sz=3"),
        (0x4CC1C022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4CC1C422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4CC1C822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4CC1CC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=12 sz=3"),
        (0x4CC1DC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=13 sz=3"),
        (0x4CC1EC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=14 sz=3"),
        (0x4CC1FC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=1 opc=15 sz=3"),
        (0x4CDF0C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=0 sz=3"),
        (0x4CDF1C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=1 sz=3"),
        (0x4CDF2022, true, "simd ldst struct1 single=0 Q=1 L=1 sz=0 opc2=1"),
        (0x4CDF2422, true, "simd ldst struct1 single=0 Q=1 L=1 sz=1 opc2=1"),
        (0x4CDF2822, true, "simd ldst struct1 single=0 Q=1 L=1 sz=2 opc2=1"),
        (0x4CDF2C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=2 sz=3"),
        (0x4CDF3C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=3 sz=3"),
        (0x4CDF4C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=4 sz=3"),
        (0x4CDF5C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=5 sz=3"),
        (0x4CDF6C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=6 sz=3"),
        (0x4CDF7C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=7 sz=3"),
        (0x4CDF8C22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=8 sz=3"),
        (0x4CDF9C22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=9 sz=3"),
        (0x4CDFAC22, true, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=10 sz=3"),
        (0x4CDFBC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=11 sz=3"),
        (0x4CDFC022, false, "simd ldst struct3 single=0 Q=1 L=1 sz=0"),
        (0x4CDFC422, false, "simd ldst struct3 single=0 Q=1 L=1 sz=1"),
        (0x4CDFC822, false, "simd ldst struct3 single=0 Q=1 L=1 sz=2"),
        (0x4CDFCC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=12 sz=3"),
        (0x4CDFDC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=13 sz=3"),
        (0x4CDFEC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=14 sz=3"),
        (0x4CDFFC22, false, "simd ldst struct single=0 Q=1 L=1 post=1 rm=31 opc=15 sz=3"),
        (0x4D000C22, true, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=0 sz=3"),
        (0x4D001C22, true, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=1 sz=3"),
        (0x4D002022, true, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D002422, true, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D002822, true, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D002C22, true, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=2 sz=3"),
        (0x4D003C22, true, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=3 sz=3"),
        (0x4D004C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=4 sz=3"),
        (0x4D005C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=5 sz=3"),
        (0x4D006C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=6 sz=3"),
        (0x4D007C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=7 sz=3"),
        (0x4D008C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=8 sz=3"),
        (0x4D009C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=9 sz=3"),
        (0x4D00AC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=10 sz=3"),
        (0x4D00BC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=11 sz=3"),
        (0x4D00C022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D00C422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D00C822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D00CC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=12 sz=3"),
        (0x4D00DC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=13 sz=3"),
        (0x4D00EC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=14 sz=3"),
        (0x4D00FC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=0 opc=15 sz=3"),
        (0x4D010C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=0 sz=3"),
        (0x4D011C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=1 sz=3"),
        (0x4D012022, false, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D012422, false, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D012822, false, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D012C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=2 sz=3"),
        (0x4D013C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=3 sz=3"),
        (0x4D014C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=4 sz=3"),
        (0x4D015C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=5 sz=3"),
        (0x4D016C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=6 sz=3"),
        (0x4D017C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=7 sz=3"),
        (0x4D018C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=8 sz=3"),
        (0x4D019C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=9 sz=3"),
        (0x4D01AC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=10 sz=3"),
        (0x4D01BC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=11 sz=3"),
        (0x4D01C022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D01C422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D01C822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D01CC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=12 sz=3"),
        (0x4D01DC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=13 sz=3"),
        (0x4D01EC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=14 sz=3"),
        (0x4D01FC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=1 opc=15 sz=3"),
        (0x4D1F0C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=0 sz=3"),
        (0x4D1F1C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=1 sz=3"),
        (0x4D1F2022, false, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D1F2422, false, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D1F2822, false, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D1F2C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=2 sz=3"),
        (0x4D1F3C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=3 sz=3"),
        (0x4D1F4C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=4 sz=3"),
        (0x4D1F5C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=5 sz=3"),
        (0x4D1F6C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=6 sz=3"),
        (0x4D1F7C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=7 sz=3"),
        (0x4D1F8C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=8 sz=3"),
        (0x4D1F9C22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=9 sz=3"),
        (0x4D1FAC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=10 sz=3"),
        (0x4D1FBC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=11 sz=3"),
        (0x4D1FC022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D1FC422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D1FC822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D1FCC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=12 sz=3"),
        (0x4D1FDC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=13 sz=3"),
        (0x4D1FEC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=14 sz=3"),
        (0x4D1FFC22, false, "simd ldst struct single=1 Q=1 L=0 post=0 rm=31 opc=15 sz=3"),
        (0x4D400C22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=0 sz=3"),
        (0x4D401C22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=1 sz=3"),
        (0x4D402022, true, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4D402422, true, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4D402822, true, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4D402C22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=2 sz=3"),
        (0x4D403C22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=3 sz=3"),
        (0x4D404C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=4 sz=3"),
        (0x4D405C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=5 sz=3"),
        (0x4D406C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=6 sz=3"),
        (0x4D407C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=7 sz=3"),
        (0x4D408C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=8 sz=3"),
        (0x4D409C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=9 sz=3"),
        (0x4D40AC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=10 sz=3"),
        (0x4D40BC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=11 sz=3"),
        (0x4D40C022, true, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4D40C422, true, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4D40C822, true, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4D40CC22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=12 sz=3"),
        (0x4D40DC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=13 sz=3"),
        (0x4D40EC22, true, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=14 sz=3"),
        (0x4D40FC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=0 opc=15 sz=3"),
        (0x4D410C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=0 sz=3"),
        (0x4D411C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=1 sz=3"),
        (0x4D412022, false, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4D412422, false, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4D412822, false, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4D412C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=2 sz=3"),
        (0x4D413C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=3 sz=3"),
        (0x4D414C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=4 sz=3"),
        (0x4D415C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=5 sz=3"),
        (0x4D416C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=6 sz=3"),
        (0x4D417C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=7 sz=3"),
        (0x4D418C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=8 sz=3"),
        (0x4D419C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=9 sz=3"),
        (0x4D41AC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=10 sz=3"),
        (0x4D41BC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=11 sz=3"),
        (0x4D41C022, false, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4D41C422, false, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4D41C822, false, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4D41CC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=12 sz=3"),
        (0x4D41DC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=13 sz=3"),
        (0x4D41EC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=14 sz=3"),
        (0x4D41FC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=1 opc=15 sz=3"),
        (0x4D5F0C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=0 sz=3"),
        (0x4D5F1C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=1 sz=3"),
        (0x4D5F2022, false, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4D5F2422, false, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4D5F2822, false, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4D5F2C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=2 sz=3"),
        (0x4D5F3C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=3 sz=3"),
        (0x4D5F4C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=4 sz=3"),
        (0x4D5F5C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=5 sz=3"),
        (0x4D5F6C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=6 sz=3"),
        (0x4D5F7C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=7 sz=3"),
        (0x4D5F8C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=8 sz=3"),
        (0x4D5F9C22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=9 sz=3"),
        (0x4D5FAC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=10 sz=3"),
        (0x4D5FBC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=11 sz=3"),
        (0x4D5FC022, false, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4D5FC422, false, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4D5FC822, false, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4D5FCC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=12 sz=3"),
        (0x4D5FDC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=13 sz=3"),
        (0x4D5FEC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=14 sz=3"),
        (0x4D5FFC22, false, "simd ldst struct single=1 Q=1 L=1 post=0 rm=31 opc=15 sz=3"),
        (0x4D800C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=0 sz=3"),
        (0x4D801C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=1 sz=3"),
        (0x4D802022, true, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D802422, true, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D802822, true, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D802C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=2 sz=3"),
        (0x4D803C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=3 sz=3"),
        (0x4D804C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=4 sz=3"),
        (0x4D805C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=5 sz=3"),
        (0x4D806C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=6 sz=3"),
        (0x4D807C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=7 sz=3"),
        (0x4D808C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=8 sz=3"),
        (0x4D809C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=9 sz=3"),
        (0x4D80AC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=10 sz=3"),
        (0x4D80BC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=11 sz=3"),
        (0x4D80C022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D80C422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D80C822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D80CC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=12 sz=3"),
        (0x4D80DC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=13 sz=3"),
        (0x4D80EC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=14 sz=3"),
        (0x4D80FC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=0 opc=15 sz=3"),
        (0x4D810C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=0 sz=3"),
        (0x4D811C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=1 sz=3"),
        (0x4D812022, true, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D812422, true, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D812822, true, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D812C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=2 sz=3"),
        (0x4D813C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=3 sz=3"),
        (0x4D814C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=4 sz=3"),
        (0x4D815C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=5 sz=3"),
        (0x4D816C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=6 sz=3"),
        (0x4D817C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=7 sz=3"),
        (0x4D818C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=8 sz=3"),
        (0x4D819C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=9 sz=3"),
        (0x4D81AC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=10 sz=3"),
        (0x4D81BC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=11 sz=3"),
        (0x4D81C022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D81C422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D81C822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D81CC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=12 sz=3"),
        (0x4D81DC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=13 sz=3"),
        (0x4D81EC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=14 sz=3"),
        (0x4D81FC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=1 opc=15 sz=3"),
        (0x4D9F0C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=0 sz=3"),
        (0x4D9F1C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=1 sz=3"),
        (0x4D9F2022, true, "simd ldst struct1 single=1 Q=1 L=0 sz=0 opc2=1"),
        (0x4D9F2422, true, "simd ldst struct1 single=1 Q=1 L=0 sz=1 opc2=1"),
        (0x4D9F2822, true, "simd ldst struct1 single=1 Q=1 L=0 sz=2 opc2=1"),
        (0x4D9F2C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=2 sz=3"),
        (0x4D9F3C22, true, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=3 sz=3"),
        (0x4D9F4C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=4 sz=3"),
        (0x4D9F5C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=5 sz=3"),
        (0x4D9F6C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=6 sz=3"),
        (0x4D9F7C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=7 sz=3"),
        (0x4D9F8C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=8 sz=3"),
        (0x4D9F9C22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=9 sz=3"),
        (0x4D9FAC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=10 sz=3"),
        (0x4D9FBC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=11 sz=3"),
        (0x4D9FC022, false, "simd ldst struct3 single=1 Q=1 L=0 sz=0"),
        (0x4D9FC422, false, "simd ldst struct3 single=1 Q=1 L=0 sz=1"),
        (0x4D9FC822, false, "simd ldst struct3 single=1 Q=1 L=0 sz=2"),
        (0x4D9FCC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=12 sz=3"),
        (0x4D9FDC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=13 sz=3"),
        (0x4D9FEC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=14 sz=3"),
        (0x4D9FFC22, false, "simd ldst struct single=1 Q=1 L=0 post=1 rm=31 opc=15 sz=3"),
        (0x4DC00C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=0 sz=3"),
        (0x4DC01C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=1 sz=3"),
        (0x4DC02022, true, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4DC02422, true, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4DC02822, true, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4DC02C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=2 sz=3"),
        (0x4DC03C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=3 sz=3"),
        (0x4DC04C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=4 sz=3"),
        (0x4DC05C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=5 sz=3"),
        (0x4DC06C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=6 sz=3"),
        (0x4DC07C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=7 sz=3"),
        (0x4DC08C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=8 sz=3"),
        (0x4DC09C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=9 sz=3"),
        (0x4DC0AC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=10 sz=3"),
        (0x4DC0BC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=11 sz=3"),
        (0x4DC0C022, true, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4DC0C422, true, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4DC0C822, true, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4DC0CC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=12 sz=3"),
        (0x4DC0DC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=13 sz=3"),
        (0x4DC0EC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=14 sz=3"),
        (0x4DC0FC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=0 opc=15 sz=3"),
        (0x4DC10C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=0 sz=3"),
        (0x4DC11C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=1 sz=3"),
        (0x4DC12022, true, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4DC12422, true, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4DC12822, true, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4DC12C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=2 sz=3"),
        (0x4DC13C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=3 sz=3"),
        (0x4DC14C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=4 sz=3"),
        (0x4DC15C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=5 sz=3"),
        (0x4DC16C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=6 sz=3"),
        (0x4DC17C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=7 sz=3"),
        (0x4DC18C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=8 sz=3"),
        (0x4DC19C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=9 sz=3"),
        (0x4DC1AC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=10 sz=3"),
        (0x4DC1BC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=11 sz=3"),
        (0x4DC1C022, true, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4DC1C422, true, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4DC1C822, true, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4DC1CC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=12 sz=3"),
        (0x4DC1DC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=13 sz=3"),
        (0x4DC1EC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=14 sz=3"),
        (0x4DC1FC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=1 opc=15 sz=3"),
        (0x4DDF0C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=0 sz=3"),
        (0x4DDF1C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=1 sz=3"),
        (0x4DDF2022, true, "simd ldst struct1 single=1 Q=1 L=1 sz=0 opc2=1"),
        (0x4DDF2422, true, "simd ldst struct1 single=1 Q=1 L=1 sz=1 opc2=1"),
        (0x4DDF2822, true, "simd ldst struct1 single=1 Q=1 L=1 sz=2 opc2=1"),
        (0x4DDF2C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=2 sz=3"),
        (0x4DDF3C22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=3 sz=3"),
        (0x4DDF4C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=4 sz=3"),
        (0x4DDF5C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=5 sz=3"),
        (0x4DDF6C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=6 sz=3"),
        (0x4DDF7C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=7 sz=3"),
        (0x4DDF8C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=8 sz=3"),
        (0x4DDF9C22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=9 sz=3"),
        (0x4DDFAC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=10 sz=3"),
        (0x4DDFBC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=11 sz=3"),
        (0x4DDFC022, true, "simd ldst struct3 single=1 Q=1 L=1 sz=0"),
        (0x4DDFC422, true, "simd ldst struct3 single=1 Q=1 L=1 sz=1"),
        (0x4DDFC822, true, "simd ldst struct3 single=1 Q=1 L=1 sz=2"),
        (0x4DDFCC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=12 sz=3"),
        (0x4DDFDC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=13 sz=3"),
        (0x4DDFEC22, true, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=14 sz=3"),
        (0x4DDFFC22, false, "simd ldst struct single=1 Q=1 L=1 post=1 rm=31 opc=15 sz=3"),
        (0x4E000020, true, "tbl accept"),
        (0x4E002C20, false, "copy reject"),
        (0x4E021820, true, "permute accept"),
        (0x4E040020, true, "tbl accept"),
        (0x4E070420, true, "copy accept"),
        (0x4E072420, false, "copy reject"),
        (0x4E080020, true, "tbl accept"),
        (0x4E0C0020, true, "tbl accept"),
        (0x4E0E1420, false, "copy reject"),
        (0x4E100020, true, "tbl accept"),
        (0x4E101820, true, "permute accept"),
        (0x4E120820, false, "permute reject"),
        (0x4E130C20, true, "copy accept"),
        (0x4E140020, true, "tbl accept"),
        (0x4E146420, false, "copy reject"),
        (0x4E180020, true, "tbl accept"),
        (0x4E1B6420, false, "copy reject"),
        (0x4E1C0020, true, "tbl accept"),
        (0x4E1E0C20, true, "copy accept"),
        (0x4E1E1820, true, "permute accept"),
        (0x4E200020, true, "three_diff accept"),
        (0x4E203820, true, "misc2 accept"),
        (0x4E209020, false, "three_diff reject"),
        (0x4E21C820, true, "misc2 accept"),
        (0x4E280820, false, "crypto_aes reject"),
        (0x4E284820, true, "crypto_aes accept"),
        (0x4E285820, true, "crypto_aes accept"),
        (0x4E286820, true, "crypto_aes accept"),
        (0x4E287820, true, "crypto_aes accept"),
        (0x4E28B820, false, "crypto_aes reject"),
        (0x4E293820, false, "crypto_aes reject"),
        (0x4E29B820, false, "crypto_aes reject"),
        (0x4E303820, true, "across accept"),
        (0x4E31B820, true, "across accept"),
        (0x4E31C820, false, "across reject"),
        (0x4E380420, true, "three_same accept"),
        (0x4E388020, true, "three_diff accept"),
        (0x4E400020, false, "tbl reject"),
        (0x4E480820, false, "permute reject"),
        (0x4E4C0020, false, "tbl reject"),
        (0x4E4C1820, true, "permute accept"),
        (0x4E580020, false, "tbl reject"),
        (0x4E5A1820, true, "permute accept"),
        (0x4E5CA020, false, "vector_other reject"),
        (0x4E5E0820, false, "permute reject"),
        (0x4E605820, false, "misc2 reject"),
        (0x4E618820, true, "misc2 accept"),
        (0x4E683820, false, "crypto_aes reject"),
        (0x4E68A820, false, "crypto_aes reject"),
        (0x4E692820, false, "crypto_aes reject"),
        (0x4E69A820, false, "crypto_aes reject"),
        (0x4E6EC020, true, "three_diff accept"),
        (0x4E703420, true, "three_same accept"),
        (0x4E70A820, true, "across accept"),
        (0x4E71B820, true, "across accept"),
        (0x4E71D820, false, "across reject"),
        (0x4E840020, false, "tbl reject"),
        (0x4E881820, true, "permute accept"),
        (0x4E900020, false, "tbl reject"),
        (0x4E940820, false, "permute reject"),
        (0x4E961820, true, "permute accept"),
        (0x4E9C0020, false, "tbl reject"),
        (0x4EA0C820, true, "misc2 accept"),
        (0x4EA13820, false, "misc2 reject"),
        (0x4EA40020, true, "three_diff accept"),
        (0x4EA82820, false, "crypto_aes reject"),
        (0x4EA89820, false, "crypto_aes reject"),
        (0x4EA8A420, true, "three_same accept"),
        (0x4EA91820, false, "crypto_aes reject"),
        (0x4EA99820, false, "crypto_aes reject"),
        (0x4EAADC20, false, "three_same reject"),
        (0x4EACE020, false, "three_diff reject"),
        (0x4EB1A820, true, "across accept"),
        (0x4EB1F820, false, "across reject"),
        (0x4EB92020, true, "three_diff accept"),
        (0x4EC41820, true, "permute accept"),
        (0x4EC70420, false, "vector_other reject"),
        (0x4EC80020, false, "tbl reject"),
        (0x4ECA0820, false, "permute reject"),
        (0x4ED21820, true, "permute accept"),
        (0x4ED40020, false, "tbl reject"),
        (0x4EE0B820, true, "misc2 accept"),
        (0x4EE14820, false, "misc2 reject"),
        (0x4EE3F420, true, "three_same accept"),
        (0x4EE81820, false, "crypto_aes reject"),
        (0x4EE88820, false, "crypto_aes reject"),
        (0x4EE90820, false, "crypto_aes reject"),
        (0x4EE98820, false, "crypto_aes reject"),
        (0x4EEBB020, false, "three_diff reject"),
        (0x4EEE7C20, false, "three_same reject"),
        (0x4EF1C820, false, "across reject"),
        (0x4EFA2020, false, "three_diff reject"),
        (0x4F004420, true, "modimm accept"),
        (0x4F01CC20, false, "modimm reject"),
        (0x4F023420, true, "modimm accept"),
        (0x4F03DC20, false, "modimm reject"),
        (0x4F043420, true, "modimm accept"),
        (0x4F05DC20, false, "modimm reject"),
        (0x4F062420, true, "modimm accept"),
        (0x4F07EC20, false, "modimm reject"),
        (0x4F0D9C20, true, "shift_imm accept"),
        (0x4F0E2C20, false, "shift_imm reject"),
        (0x4F245420, true, "shift_imm accept"),
        (0x4F2B8020, false, "indexed reject"),
        (0x4F314C20, false, "shift_imm reject"),
        (0x4F380420, true, "shift_imm accept"),
        (0x4F473020, true, "indexed accept"),
        (0x4F51B420, false, "shift_imm reject"),
        (0x4F530420, true, "shift_imm accept"),
        (0x4F648020, true, "indexed accept"),
        (0x4F6F0C20, false, "shift_imm reject"),
        (0x4F730420, true, "shift_imm accept"),
        (0x4F7DE020, false, "indexed reject"),
        (0x4F816020, true, "indexed accept"),
        (0x4F976020, true, "indexed accept"),
        (0x4FA74420, false, "vector_other reject"),
        (0x4FAD6020, true, "indexed accept"),
        (0x4FCD5020, true, "indexed accept"),
        (0x4FE48020, false, "indexed reject"),
        (0x5C000022, true, "simd ldst literal opc=1"),
        (0x5E000020, true, "crypto_sha3 accept"),
        (0x5E000420, false, "scalar_copy reject"),
        (0x5E000820, false, "scalar_other reject"),
        (0x5E007020, false, "crypto_sha3 reject"),
        (0x5E010420, true, "scalar_copy accept"),
        (0x5E020020, true, "crypto_sha3 accept"),
        (0x5E020420, true, "scalar_copy accept"),
        (0x5E040020, true, "crypto_sha3 accept"),
        (0x5E040420, true, "scalar_copy accept"),
        (0x5E041420, false, "scalar_copy reject"),
        (0x5E060020, true, "crypto_sha3 accept"),
        (0x5E060420, true, "scalar_copy accept"),
        (0x5E080020, true, "crypto_sha3 accept"),
        (0x5E080420, true, "scalar_copy accept"),
        (0x5E082420, false, "scalar_copy reject"),
        (0x5E0A0020, true, "crypto_sha3 accept"),
        (0x5E0A0420, true, "scalar_copy accept"),
        (0x5E0C0020, true, "crypto_sha3 accept"),
        (0x5E0C0420, true, "scalar_copy accept"),
        (0x5E0C3420, false, "scalar_copy reject"),
        (0x5E0E0020, true, "crypto_sha3 accept"),
        (0x5E0E0420, true, "scalar_copy accept"),
        (0x5E100020, true, "crypto_sha3 accept"),
        (0x5E103C20, false, "scalar_copy reject"),
        (0x5E110420, true, "scalar_copy accept"),
        (0x5E120020, true, "crypto_sha3 accept"),
        (0x5E120420, true, "scalar_copy accept"),
        (0x5E140020, true, "crypto_sha3 accept"),
        (0x5E140420, true, "scalar_copy accept"),
        (0x5E144C20, false, "scalar_copy reject"),
        (0x5E160020, true, "crypto_sha3 accept"),
        (0x5E160420, true, "scalar_copy accept"),
        (0x5E180020, true, "crypto_sha3 accept"),
        (0x5E180420, true, "scalar_copy accept"),
        (0x5E185C20, false, "scalar_copy reject"),
        (0x5E1A0020, true, "crypto_sha3 accept"),
        (0x5E1A0420, true, "scalar_copy accept"),
        (0x5E1C0020, true, "crypto_sha3 accept"),
        (0x5E1C0420, true, "scalar_copy accept"),
        (0x5E1C6C20, false, "scalar_copy reject"),
        (0x5E1E0020, true, "crypto_sha3 accept"),
        (0x5E1E0420, true, "scalar_copy accept"),
        (0x5E200020, false, "scalar_three_diff reject"),
        (0x5E200420, false, "scalar_three_same reject"),
        (0x5E200820, false, "scalar_misc2 reject"),
        (0x5E200C20, true, "scalar_three_same accept"),
        (0x5E203820, true, "scalar_misc2 accept"),
        (0x5E20D820, false, "scalar_misc2 reject"),
        (0x5E219820, false, "scalar_misc2 reject"),
        (0x5E21B820, true, "scalar_misc2 accept"),
        (0x5E280820, true, "crypto_sha2 accept"),
        (0x5E281820, true, "crypto_sha2 accept"),
        (0x5E282820, true, "crypto_sha2 accept"),
        (0x5E283820, false, "crypto_sha2 reject"),
        (0x5E28A820, false, "crypto_sha2 reject"),
        (0x5E292820, false, "crypto_sha2 reject"),
        (0x5E29A820, false, "crypto_sha2 reject"),
        (0x5E2F3C20, false, "scalar_three_same reject"),
        (0x5E2F4020, false, "scalar_three_diff reject"),
        (0x5E300820, false, "scalar_pairwise reject"),
        (0x5E30F820, false, "scalar_pairwise reject"),
        (0x5E31E820, false, "scalar_pairwise reject"),
        (0x5E32FC20, true, "scalar_three_same accept"),
        (0x5E3B8820, false, "scalar_other reject"),
        (0x5E3E7420, false, "scalar_three_same reject"),
        (0x5E3E8020, false, "scalar_three_diff reject"),
        (0x5E422020, false, "crypto_sha3 reject"),
        (0x5E484020, false, "crypto_sha3 reject"),
        (0x5E4E6020, false, "crypto_sha3 reject"),
        (0x5E550020, false, "crypto_sha3 reject"),
        (0x5E5B2020, false, "crypto_sha3 reject"),
        (0x5E5BC020, false, "scalar_other reject"),
        (0x5E609020, true, "scalar_three_diff accept"),
        (0x5E60B820, false, "scalar_misc2 reject"),
        (0x5E614820, true, "scalar_misc2 accept"),
        (0x5E617820, false, "scalar_misc2 reject"),
        (0x5E61D820, true, "scalar_misc2 accept"),
        (0x5E649020, true, "scalar_three_diff accept"),
        (0x5E650C20, true, "scalar_three_same accept"),
        (0x5E682820, false, "crypto_sha2 reject"),
        (0x5E689020, true, "scalar_three_diff accept"),
        (0x5E68A820, false, "crypto_sha2 reject"),
        (0x5E691820, false, "crypto_sha2 reject"),
        (0x5E699820, false, "crypto_sha2 reject"),
        (0x5E6C9020, true, "scalar_three_diff accept"),
        (0x5E6E3420, false, "scalar_three_same reject"),
        (0x5E709020, true, "scalar_three_diff accept"),
        (0x5E70D820, false, "scalar_pairwise reject"),
        (0x5E70F020, false, "scalar_three_diff reject"),
        (0x5E71D820, false, "scalar_pairwise reject"),
        (0x5E749020, true, "scalar_three_diff accept"),
        (0x5E75B420, true, "scalar_three_same accept"),
        (0x5E789020, true, "scalar_three_diff accept"),
        (0x5E7C9020, true, "scalar_three_diff accept"),
        (0x5E7E0420, false, "scalar_three_same reject"),
        (0x5E814020, false, "crypto_sha3 reject"),
        (0x5E876020, false, "crypto_sha3 reject"),
        (0x5E8E0020, false, "crypto_sha3 reject"),
        (0x5E915820, false, "scalar_other reject"),
        (0x5E942020, false, "crypto_sha3 reject"),
        (0x5E9A4020, false, "crypto_sha3 reject"),
        (0x5EA09020, true, "scalar_three_diff accept"),
        (0x5EA09820, false, "scalar_misc2 reject"),
        (0x5EA0E820, true, "scalar_misc2 accept"),
        (0x5EA18820, false, "scalar_misc2 reject"),
        (0x5EA1D820, true, "scalar_misc2 accept"),
        (0x5EA3A020, false, "scalar_three_diff reject"),
        (0x5EA49020, true, "scalar_three_diff accept"),
        (0x5EA80C20, true, "scalar_three_same accept"),
        (0x5EA81820, false, "crypto_sha2 reject"),
        (0x5EA89020, true, "scalar_three_diff accept"),
        (0x5EA89820, false, "crypto_sha2 reject"),
        (0x5EA91820, false, "crypto_sha2 reject"),
        (0x5EA98820, false, "crypto_sha2 reject"),
        (0x5EAC9020, true, "scalar_three_diff accept"),
        (0x5EACCC20, false, "scalar_three_same reject"),
        (0x5EB09020, true, "scalar_three_diff accept"),
        (0x5EB0C820, false, "scalar_pairwise reject"),
        (0x5EB1B820, false, "scalar_pairwise reject"),
        (0x5EB49020, true, "scalar_three_diff accept"),
        (0x5EB66020, false, "scalar_three_diff reject"),
        (0x5EB89020, true, "scalar_three_diff accept"),
        (0x5EBB7420, false, "scalar_three_same reject"),
        (0x5EBC9020, true, "scalar_three_diff accept"),
        (0x5EBE0C20, true, "scalar_three_same accept"),
        (0x5EC06020, false, "crypto_sha3 reject"),
        (0x5EC6E020, false, "scalar_other reject"),
        (0x5EC70020, false, "crypto_sha3 reject"),
        (0x5ECD2020, false, "crypto_sha3 reject"),
        (0x5ED34020, false, "crypto_sha3 reject"),
        (0x5ED96020, false, "crypto_sha3 reject"),
        (0x5EE09820, true, "scalar_misc2 accept"),
        (0x5EE0D820, true, "scalar_misc2 accept"),
        (0x5EE11820, false, "scalar_misc2 reject"),
        (0x5EE1F820, true, "scalar_misc2 accept"),
        (0x5EE78020, false, "scalar_three_diff reject"),
        (0x5EE80820, false, "crypto_sha2 reject"),
        (0x5EE88820, false, "crypto_sha2 reject"),
        (0x5EE90820, false, "crypto_sha2 reject"),
        (0x5EE98820, false, "crypto_sha2 reject"),
        (0x5EEAFC20, true, "scalar_three_same accept"),
        (0x5EEC9420, false, "scalar_three_same reject"),
        (0x5EF0B820, false, "scalar_pairwise reject"),
        (0x5EF1A820, false, "scalar_pairwise reject"),
        (0x5EF1B820, true, "scalar_pairwise accept"),
        (0x5EF38820, false, "scalar_other reject"),
        (0x5EF6C020, false, "scalar_three_diff reject"),
        (0x5EF6FC20, true, "scalar_three_same accept"),
        (0x5EFEA420, false, "scalar_three_same reject"),
        (0x5F000020, false, "scalar_indexed reject"),
        (0x5F000420, false, "scalar_shift_imm reject"),
        (0x5F087420, true, "scalar_shift_imm accept"),
        (0x5F0CFC20, false, "scalar_shift_imm reject"),
        (0x5F1AD420, false, "scalar_shift_imm reject"),
        (0x5F1C0020, false, "scalar_indexed reject"),
        (0x5F27FC20, true, "scalar_shift_imm accept"),
        (0x5F293420, false, "scalar_shift_imm reject"),
        (0x5F380020, false, "scalar_indexed reject"),
        (0x5F381420, false, "scalar_shift_imm reject"),
        (0x5F3E9420, true, "scalar_shift_imm accept"),
        (0x5F403020, true, "scalar_indexed accept"),
        (0x5F47C420, false, "scalar_shift_imm reject"),
        (0x5F4CD020, true, "scalar_indexed accept"),
        (0x5F4CE420, true, "scalar_shift_imm accept"),
        (0x5F588C20, false, "scalar_shift_imm reject"),
        (0x5F59C020, true, "scalar_indexed accept"),
        (0x5F5AE420, true, "scalar_shift_imm accept"),
        (0x5F5D1020, false, "scalar_indexed reject"),
        (0x5F66B020, true, "scalar_indexed accept"),
        (0x5F687420, true, "scalar_shift_imm accept"),
        (0x5F693C20, false, "scalar_shift_imm reject"),
        (0x5F737020, true, "scalar_indexed accept"),
        (0x5F767420, true, "scalar_shift_imm accept"),
        (0x5F79D420, false, "scalar_shift_imm reject"),
        (0x5F801020, true, "scalar_indexed accept"),
        (0x5F880020, false, "scalar_indexed reject"),
        (0x5F881020, true, "scalar_indexed accept"),
        (0x5F901020, true, "scalar_indexed accept"),
        (0x5F981020, true, "scalar_indexed accept"),
        (0x5FA01020, true, "scalar_indexed accept"),
        (0x5FA81020, true, "scalar_indexed accept"),
        (0x5FAC8420, false, "scalar_other reject"),
        (0x5FB01020, true, "scalar_indexed accept"),
        (0x5FB81020, true, "scalar_indexed accept"),
        (0x5FC00020, false, "scalar_indexed reject"),
        (0x5FC01020, true, "scalar_indexed accept"),
        (0x5FD55020, true, "scalar_indexed accept"),
        (0x5FDF4420, false, "scalar_other reject"),
        (0x5FE20020, false, "scalar_indexed reject"),
        (0x5FFE0020, false, "scalar_indexed reject"),
        (0x6C008C22, true, "simd ldst pair opc=1 mode=0 L=0"),
        (0x6C3F8C22, true, "simd ldst pair negimm opc=1 mode=0 L=0"),
        (0x6C408C22, true, "simd ldst pair opc=1 mode=0 L=1"),
        (0x6C7F8C22, true, "simd ldst pair negimm opc=1 mode=0 L=1"),
        (0x6C808C22, true, "simd ldst pair opc=1 mode=1 L=0"),
        (0x6CBF8C22, true, "simd ldst pair negimm opc=1 mode=1 L=0"),
        (0x6CC08C22, true, "simd ldst pair opc=1 mode=1 L=1"),
        (0x6CFF8C22, true, "simd ldst pair negimm opc=1 mode=1 L=1"),
        (0x6D008C22, true, "simd ldst pair opc=1 mode=2 L=0"),
        (0x6D3F8C22, true, "simd ldst pair negimm opc=1 mode=2 L=0"),
        (0x6D408C22, true, "simd ldst pair opc=1 mode=2 L=1"),
        (0x6D7F8C22, true, "simd ldst pair negimm opc=1 mode=2 L=1"),
        (0x6D808C22, true, "simd ldst pair opc=1 mode=3 L=0"),
        (0x6DBF8C22, true, "simd ldst pair negimm opc=1 mode=3 L=0"),
        (0x6DC08C22, true, "simd ldst pair opc=1 mode=3 L=1"),
        (0x6DFF8C22, true, "simd ldst pair negimm opc=1 mode=3 L=1"),
        (0x6E018020, false, "vector_other reject"),
        (0x6E020020, true, "ext accept"),
        (0x6E032C20, true, "copy accept"),
        (0x6E050020, true, "ext accept"),
        (0x6E060C20, true, "copy accept"),
        (0x6E080020, true, "ext accept"),
        (0x6E087420, true, "copy accept"),
        (0x6E0B0020, true, "ext accept"),
        (0x6E0B5420, true, "copy accept"),
        (0x6E0E0020, true, "ext accept"),
        (0x6E0E3420, true, "copy accept"),
        (0x6E110020, true, "ext accept"),
        (0x6E121420, true, "copy accept"),
        (0x6E140020, true, "ext accept"),
        (0x6E147C20, true, "copy accept"),
        (0x6E170020, true, "ext accept"),
        (0x6E175C20, true, "copy accept"),
        (0x6E1A0020, true, "ext accept"),
        (0x6E1A3C20, true, "copy accept"),
        (0x6E1D0020, true, "ext accept"),
        (0x6E1D1C20, true, "copy accept"),
        (0x6E207820, true, "misc2 accept"),
        (0x6E216820, false, "misc2 reject"),
        (0x6E26B420, false, "three_same reject"),
        (0x6E291C20, true, "three_same accept"),
        (0x6E2F3020, true, "three_diff accept"),
        (0x6E303820, true, "across accept"),
        (0x6E30F820, true, "across accept"),
        (0x6E31F820, false, "across reject"),
        (0x6E39E020, false, "three_diff reject"),
        (0x6E450020, false, "ext reject"),
        (0x6E520020, false, "ext reject"),
        (0x6E5DE020, false, "vector_other reject"),
        (0x6E5F0020, false, "ext reject"),
        (0x6E604820, true, "misc2 accept"),
        (0x6E61F820, false, "misc2 reject"),
        (0x6E62AC20, true, "three_same accept"),
        (0x6E6A2020, true, "three_diff accept"),
        (0x6E703820, true, "across accept"),
        (0x6E71F820, false, "across reject"),
        (0x6E7C4420, true, "three_same accept"),
        (0x6E8C0020, false, "ext reject"),
        (0x6E990020, false, "ext reject"),
        (0x6EA02820, true, "misc2 accept"),
        (0x6EA1B820, true, "misc2 accept"),
        (0x6EA4F020, false, "three_diff reject"),
        (0x6EA51020, true, "three_diff accept"),
        (0x6EB03820, true, "across accept"),
        (0x6EB0C820, true, "across accept"),
        (0x6EB5DC20, false, "three_same reject"),
        (0x6EB76C20, true, "three_same accept"),
        (0x6EC60020, false, "ext reject"),
        (0x6EC70420, false, "vector_other reject"),
        (0x6ED30020, false, "ext reject"),
        (0x6EE04820, false, "misc2 reject"),
        (0x6EE50020, false, "three_diff reject"),
        (0x6EEE7C20, false, "three_same reject"),
        (0x6EF02820, false, "across reject"),
        (0x6EF28020, false, "three_diff reject"),
        (0x6F002420, true, "modimm accept"),
        (0x6F01EC20, false, "modimm reject"),
        (0x6F021420, true, "modimm accept"),
        (0x6F03FC20, false, "modimm reject"),
        (0x6F041420, true, "modimm accept"),
        (0x6F05FC20, false, "modimm reject"),
        (0x6F060420, true, "modimm accept"),
        (0x6F138C20, true, "shift_imm accept"),
        (0x6F140020, false, "indexed reject"),
        (0x6F17C420, false, "shift_imm reject"),
        (0x6F266420, true, "shift_imm accept"),
        (0x6F377420, true, "shift_imm accept"),
        (0x6F400C20, false, "shift_imm reject"),
        (0x6F453020, false, "indexed reject"),
        (0x6F4CE420, true, "shift_imm accept"),
        (0x6F600C20, false, "shift_imm reject"),
        (0x6F664420, true, "shift_imm accept"),
        (0x6F696020, true, "indexed accept"),
        (0x6F8B5020, false, "indexed reject"),
        (0x6F994020, true, "indexed accept"),
        (0x6FA64420, false, "vector_other reject"),
        (0x6FCF7020, false, "indexed reject"),
        (0x7C005022, true, "simd ldst reg unscaled kind=0 size=1 opc=0"),
        (0x7C005422, true, "simd ldst reg unscaled kind=1 size=1 opc=0"),
        (0x7C005822, false, "simd ldst reg unscaled kind=2 size=1 opc=0"),
        (0x7C005C22, true, "simd ldst reg unscaled kind=3 size=1 opc=0"),
        (0x7C1FF022, true, "simd ldst reg unscaled size=1 opc=0"),
        (0x7C221822, false, "simd ldst reg re option=0 size=1 opc=0"),
        (0x7C223822, false, "simd ldst reg regoff size=1 opc=0"),
        (0x7C225822, true, "simd ldst reg re option=2 size=1 opc=0"),
        (0x7C227822, true, "simd ldst reg re option=3 size=1 opc=0"),
        (0x7C22D822, true, "simd ldst reg re option=6 size=1 opc=0"),
        (0x7C22F822, true, "simd ldst reg re option=7 size=1 opc=0"),
        (0x7C405022, true, "simd ldst reg unscaled kind=0 size=1 opc=1"),
        (0x7C405422, true, "simd ldst reg unscaled kind=1 size=1 opc=1"),
        (0x7C405822, false, "simd ldst reg unscaled kind=2 size=1 opc=1"),
        (0x7C405C22, true, "simd ldst reg unscaled kind=3 size=1 opc=1"),
        (0x7C5FF022, true, "simd ldst reg unscaled size=1 opc=1"),
        (0x7C621822, false, "simd ldst reg re option=0 size=1 opc=1"),
        (0x7C623822, false, "simd ldst reg regoff size=1 opc=1"),
        (0x7C625822, true, "simd ldst reg re option=2 size=1 opc=1"),
        (0x7C627822, true, "simd ldst reg re option=3 size=1 opc=1"),
        (0x7C62D822, true, "simd ldst reg re option=6 size=1 opc=1"),
        (0x7C62F822, true, "simd ldst reg re option=7 size=1 opc=1"),
        (0x7C805022, false, "simd ldst reg unscaled kind=0 size=1 opc=2"),
        (0x7C805422, false, "simd ldst reg unscaled kind=1 size=1 opc=2"),
        (0x7C805822, false, "simd ldst reg unscaled kind=2 size=1 opc=2"),
        (0x7C805C22, false, "simd ldst reg unscaled kind=3 size=1 opc=2"),
        (0x7C9FF022, false, "simd ldst reg unscaled size=1 opc=2"),
        (0x7CA21822, false, "simd ldst reg re option=0 size=1 opc=2"),
        (0x7CA23822, false, "simd ldst reg regoff size=1 opc=2"),
        (0x7CA25822, false, "simd ldst reg re option=2 size=1 opc=2"),
        (0x7CA27822, false, "simd ldst reg re option=3 size=1 opc=2"),
        (0x7CA2D822, false, "simd ldst reg re option=6 size=1 opc=2"),
        (0x7CA2F822, false, "simd ldst reg re option=7 size=1 opc=2"),
        (0x7CC05022, false, "simd ldst reg unscaled kind=0 size=1 opc=3"),
        (0x7CC05422, false, "simd ldst reg unscaled kind=1 size=1 opc=3"),
        (0x7CC05822, false, "simd ldst reg unscaled kind=2 size=1 opc=3"),
        (0x7CC05C22, false, "simd ldst reg unscaled kind=3 size=1 opc=3"),
        (0x7CDFF022, false, "simd ldst reg unscaled size=1 opc=3"),
        (0x7CE21822, false, "simd ldst reg re option=0 size=1 opc=3"),
        (0x7CE23822, false, "simd ldst reg regoff size=1 opc=3"),
        (0x7CE25822, false, "simd ldst reg re option=2 size=1 opc=3"),
        (0x7CE27822, false, "simd ldst reg re option=3 size=1 opc=3"),
        (0x7CE2D822, false, "simd ldst reg re option=6 size=1 opc=3"),
        (0x7CE2F822, false, "simd ldst reg re option=7 size=1 opc=3"),
        (0x7D000422, true, "simd ldst reg unsigned size=1 opc=0"),
        (0x7D400422, true, "simd ldst reg unsigned size=1 opc=1"),
        (0x7D800422, false, "simd ldst reg unsigned size=1 opc=2"),
        (0x7DC00422, false, "simd ldst reg unsigned size=1 opc=3"),
        (0x7E007C20, false, "scalar_copy reject"),
        (0x7E046C20, false, "scalar_copy reject"),
        (0x7E085C20, false, "scalar_copy reject"),
        (0x7E0C0020, false, "scalar_other reject"),
        (0x7E0C4C20, false, "scalar_copy reject"),
        (0x7E103C20, false, "scalar_copy reject"),
        (0x7E142C20, false, "scalar_copy reject"),
        (0x7E181C20, false, "scalar_copy reject"),
        (0x7E1C0C20, false, "scalar_copy reject"),
        (0x7E200820, false, "scalar_misc2 reject"),
        (0x7E20D820, false, "scalar_misc2 reject"),
        (0x7E21A820, true, "scalar_misc2 accept"),
        (0x7E21F820, false, "scalar_misc2 reject"),
        (0x7E254C20, true, "scalar_three_same accept"),
        (0x7E260020, false, "scalar_three_diff reject"),
        (0x7E2D7420, false, "scalar_three_same reject"),
        (0x7E30A820, false, "scalar_pairwise reject"),
        (0x7E30C820, true, "scalar_pairwise accept"),
        (0x7E30D820, true, "scalar_pairwise accept"),
        (0x7E30F820, true, "scalar_pairwise accept"),
        (0x7E31D820, false, "scalar_pairwise reject"),
        (0x7E354020, false, "scalar_three_diff reject"),
        (0x7E3B4C20, true, "scalar_three_same accept"),
        (0x7E3C0420, false, "scalar_three_same reject"),
        (0x7E436020, false, "scalar_other reject"),
        (0x7E5CC020, false, "scalar_other reject"),
        (0x7E603820, true, "scalar_misc2 accept"),
        (0x7E60C820, false, "scalar_misc2 reject"),
        (0x7E61A820, true, "scalar_misc2 accept"),
        (0x7E61F820, false, "scalar_misc2 reject"),
        (0x7E648020, false, "scalar_three_diff reject"),
        (0x7E6B1420, false, "scalar_three_same reject"),
        (0x7E6EEC20, true, "scalar_three_same accept"),
        (0x7E70C820, true, "scalar_pairwise accept"),
        (0x7E70D820, true, "scalar_pairwise accept"),
        (0x7E70E820, false, "scalar_pairwise reject"),
        (0x7E70F820, true, "scalar_pairwise accept"),
        (0x7E71E820, false, "scalar_pairwise reject"),
        (0x7E73C020, false, "scalar_three_diff reject"),
        (0x7E7A4420, false, "scalar_three_same reject"),
        (0x7E8F2020, false, "scalar_other reject"),
        (0x7EA03820, true, "scalar_misc2 accept"),
        (0x7EA0E820, false, "scalar_misc2 reject"),
        (0x7EA14820, true, "scalar_misc2 accept"),
        (0x7EA1B420, true, "scalar_three_same accept"),
        (0x7EA1F820, false, "scalar_misc2 reject"),
        (0x7EA30020, false, "scalar_three_diff reject"),
        (0x7EA9CC20, false, "scalar_three_same reject"),
        (0x7EB0C820, true, "scalar_pairwise accept"),
        (0x7EB0F820, true, "scalar_pairwise accept"),
        (0x7EB10820, false, "scalar_pairwise reject"),
        (0x7EB1F820, false, "scalar_pairwise reject"),
        (0x7EB20C20, true, "scalar_three_same accept"),
        (0x7EB24020, false, "scalar_three_diff reject"),
        (0x7EB9A420, false, "scalar_three_same reject"),
        (0x7EC18020, false, "scalar_other reject"),
        (0x7EDAE020, false, "scalar_other reject"),
        (0x7EE03820, true, "scalar_misc2 accept"),
        (0x7EE0C820, true, "scalar_misc2 accept"),
        (0x7EE11820, false, "scalar_misc2 reject"),
        (0x7EE15C20, true, "scalar_three_same accept"),
        (0x7EE18020, false, "scalar_three_diff reject"),
        (0x7EEB8C20, true, "scalar_three_same accept"),
        (0x7EEC0420, false, "scalar_three_same reject"),
        (0x7EF0C020, false, "scalar_three_diff reject"),
        (0x7EF0C820, true, "scalar_pairwise accept"),
        (0x7EF0F820, true, "scalar_pairwise accept"),
        (0x7EF10820, false, "scalar_pairwise reject"),
        (0x7EF5E420, true, "scalar_three_same accept"),
        (0x7F07E420, false, "scalar_shift_imm reject"),
        (0x7F0E6420, true, "scalar_shift_imm accept"),
        (0x7F173C20, false, "scalar_shift_imm reject"),
        (0x7F1A0020, false, "scalar_indexed reject"),
        (0x7F209420, true, "scalar_shift_imm accept"),
        (0x7F272C20, false, "scalar_shift_imm reject"),
        (0x7F2E8C20, true, "scalar_shift_imm accept"),
        (0x7F360020, false, "scalar_indexed reject"),
        (0x7F37EC20, false, "scalar_shift_imm reject"),
        (0x7F3C8C20, true, "scalar_shift_imm accept"),
        (0x7F482420, true, "scalar_shift_imm accept"),
        (0x7F498420, false, "scalar_shift_imm reject"),
        (0x7F520020, false, "scalar_indexed reject"),
        (0x7F534420, true, "scalar_shift_imm accept"),
        (0x7F5BAC20, false, "scalar_shift_imm reject"),
        (0x7F5E5420, true, "scalar_shift_imm accept"),
        (0x7F697420, true, "scalar_shift_imm accept"),
        (0x7F6DCC20, false, "scalar_shift_imm reject"),
        (0x7F6E0020, false, "scalar_indexed reject"),
        (0x7F74E420, true, "scalar_shift_imm accept"),
        (0x7F8AB020, false, "scalar_indexed reject"),
        (0x7F9A8420, false, "scalar_other reject"),
        (0x7FA09020, true, "scalar_indexed accept"),
        (0x7FA88020, false, "scalar_indexed reject"),
        (0x7FC66020, false, "scalar_indexed reject"),
        (0x7FCD4420, false, "scalar_other reject"),
        (0x7FE40020, false, "scalar_indexed reject"),
        (0x8E000020, false, "dp_other reject"),
        (0x8EC00020, false, "dp_other reject"),
        (0x8F800020, false, "dp_other reject"),
        (0x9AC20020, false, "crc sf=1 C=0 sz=0 op=0"),
        (0x9AC22020, true, "crc sf=1 C=0 sz=0 op=8"),
        (0x9AC24020, false, "crc sf=1 C=0 sz=0 op=16"),
        (0x9AC24420, false, "crc sf=1 C=0 sz=0 op=17"),
        (0x9AC25020, false, "crc sf=1 C=0 sz=0 op=20"),
        (0x9AC25C20, true, "crc sf=1 C=0 sz=0 op=23"),
        (0x9C000022, true, "simd ldst literal opc=2"),
        (0x9E028020, true, "fp_fixed accept"),
        (0x9E034020, true, "fp_fixed accept"),
        (0x9E0F4020, false, "fp_fixed reject"),
        (0x9E180020, true, "fp_fixed accept"),
        (0x9E18C020, true, "fp_fixed accept"),
        (0x9E198020, true, "fp_fixed accept"),
        (0x9E210020, true, "fp_int accept"),
        (0x9E240020, true, "fp_int accept"),
        (0x9E290020, true, "fp_int accept"),
        (0x9E2F8020, false, "fp_ms_reject reject"),
        (0x9E350020, false, "fp_int reject"),
        (0x9E390020, true, "fp_int accept"),
        (0x9E408020, false, "fp_fixed reject"),
        (0x9E424020, true, "fp_fixed accept"),
        (0x9E430020, true, "fp_fixed accept"),
        (0x9E43C020, true, "fp_fixed accept"),
        (0x9E51C020, false, "fp_fixed reject"),
        (0x9E588020, true, "fp_fixed accept"),
        (0x9E594020, true, "fp_fixed accept"),
        (0x9E620020, true, "fp_int accept"),
        (0x9E650020, true, "fp_int accept"),
        (0x9E690020, true, "fp_int accept"),
        (0x9E6E0020, false, "fp_int reject"),
        (0x9E780020, true, "fp_int accept"),
        (0x9E7E0020, false, "fp_int reject"),
        (0x9E830020, false, "fp_fixed reject"),
        (0x9E924020, false, "fp_fixed reject"),
        (0x9EAB0020, false, "fp_int reject"),
        (0x9EBA0020, false, "fp_int reject"),
        (0x9EC18020, false, "fp_fixed reject"),
        (0x9ED0C020, false, "fp_fixed reject"),
        (0x9EE60020, false, "fp_int reject"),
        (0x9EE8C420, false, "fp_ms_reject reject"),
        (0x9EF30020, false, "fp_int reject"),
        (0x9F410020, false, "fp_ms_reject reject"),
        (0x9F98E020, false, "fp_ms_reject reject"),
        (0x9FF0C020, false, "fp_ms_reject reject"),
        (0xAC008C22, true, "simd ldst pair opc=2 mode=0 L=0"),
        (0xAC3F8C22, true, "simd ldst pair negimm opc=2 mode=0 L=0"),
        (0xAC408C22, true, "simd ldst pair opc=2 mode=0 L=1"),
        (0xAC7F8C22, true, "simd ldst pair negimm opc=2 mode=0 L=1"),
        (0xAC808C22, true, "simd ldst pair opc=2 mode=1 L=0"),
        (0xACBF8C22, true, "simd ldst pair negimm opc=2 mode=1 L=0"),
        (0xACC08C22, true, "simd ldst pair opc=2 mode=1 L=1"),
        (0xACFF8C22, true, "simd ldst pair negimm opc=2 mode=1 L=1"),
        (0xAD008C22, true, "simd ldst pair opc=2 mode=2 L=0"),
        (0xAD3F8C22, true, "simd ldst pair negimm opc=2 mode=2 L=0"),
        (0xAD408C22, true, "simd ldst pair opc=2 mode=2 L=1"),
        (0xAD7F8C22, true, "simd ldst pair negimm opc=2 mode=2 L=1"),
        (0xAD808C22, true, "simd ldst pair opc=2 mode=3 L=0"),
        (0xADBF8C22, true, "simd ldst pair negimm opc=2 mode=3 L=0"),
        (0xADC08C22, true, "simd ldst pair opc=2 mode=3 L=1"),
        (0xADFF8C22, true, "simd ldst pair negimm opc=2 mode=3 L=1"),
        (0xAE400020, false, "dp_other reject"),
        (0xAF000020, false, "dp_other reject"),
        (0xAFC00020, false, "dp_other reject"),
        (0xBC005022, true, "simd ldst reg unscaled kind=0 size=2 opc=0"),
        (0xBC005422, true, "simd ldst reg unscaled kind=1 size=2 opc=0"),
        (0xBC005822, false, "simd ldst reg unscaled kind=2 size=2 opc=0"),
        (0xBC005C22, true, "simd ldst reg unscaled kind=3 size=2 opc=0"),
        (0xBC1FF022, true, "simd ldst reg unscaled size=2 opc=0"),
        (0xBC221822, false, "simd ldst reg re option=0 size=2 opc=0"),
        (0xBC223822, false, "simd ldst reg regoff size=2 opc=0"),
        (0xBC225822, true, "simd ldst reg re option=2 size=2 opc=0"),
        (0xBC227822, true, "simd ldst reg re option=3 size=2 opc=0"),
        (0xBC22D822, true, "simd ldst reg re option=6 size=2 opc=0"),
        (0xBC22F822, true, "simd ldst reg re option=7 size=2 opc=0"),
        (0xBC405022, true, "simd ldst reg unscaled kind=0 size=2 opc=1"),
        (0xBC405422, true, "simd ldst reg unscaled kind=1 size=2 opc=1"),
        (0xBC405822, false, "simd ldst reg unscaled kind=2 size=2 opc=1"),
        (0xBC405C22, true, "simd ldst reg unscaled kind=3 size=2 opc=1"),
        (0xBC5FF022, true, "simd ldst reg unscaled size=2 opc=1"),
        (0xBC621822, false, "simd ldst reg re option=0 size=2 opc=1"),
        (0xBC623822, false, "simd ldst reg regoff size=2 opc=1"),
        (0xBC625822, true, "simd ldst reg re option=2 size=2 opc=1"),
        (0xBC627822, true, "simd ldst reg re option=3 size=2 opc=1"),
        (0xBC62D822, true, "simd ldst reg re option=6 size=2 opc=1"),
        (0xBC62F822, true, "simd ldst reg re option=7 size=2 opc=1"),
        (0xBC805022, false, "simd ldst reg unscaled kind=0 size=2 opc=2"),
        (0xBC805422, false, "simd ldst reg unscaled kind=1 size=2 opc=2"),
        (0xBC805822, false, "simd ldst reg unscaled kind=2 size=2 opc=2"),
        (0xBC805C22, false, "simd ldst reg unscaled kind=3 size=2 opc=2"),
        (0xBC9FF022, false, "simd ldst reg unscaled size=2 opc=2"),
        (0xBCA21822, false, "simd ldst reg re option=0 size=2 opc=2"),
        (0xBCA23822, false, "simd ldst reg regoff size=2 opc=2"),
        (0xBCA25822, false, "simd ldst reg re option=2 size=2 opc=2"),
        (0xBCA27822, false, "simd ldst reg re option=3 size=2 opc=2"),
        (0xBCA2D822, false, "simd ldst reg re option=6 size=2 opc=2"),
        (0xBCA2F822, false, "simd ldst reg re option=7 size=2 opc=2"),
        (0xBCC05022, false, "simd ldst reg unscaled kind=0 size=2 opc=3"),
        (0xBCC05422, false, "simd ldst reg unscaled kind=1 size=2 opc=3"),
        (0xBCC05822, false, "simd ldst reg unscaled kind=2 size=2 opc=3"),
        (0xBCC05C22, false, "simd ldst reg unscaled kind=3 size=2 opc=3"),
        (0xBCDFF022, false, "simd ldst reg unscaled size=2 opc=3"),
        (0xBCE21822, false, "simd ldst reg re option=0 size=2 opc=3"),
        (0xBCE23822, false, "simd ldst reg regoff size=2 opc=3"),
        (0xBCE25822, false, "simd ldst reg re option=2 size=2 opc=3"),
        (0xBCE27822, false, "simd ldst reg re option=3 size=2 opc=3"),
        (0xBCE2D822, false, "simd ldst reg re option=6 size=2 opc=3"),
        (0xBCE2F822, false, "simd ldst reg re option=7 size=2 opc=3"),
        (0xBD000422, true, "simd ldst reg unsigned size=2 opc=0"),
        (0xBD400422, true, "simd ldst reg unsigned size=2 opc=1"),
        (0xBD800422, false, "simd ldst reg unsigned size=2 opc=2"),
        (0xBDC00422, false, "simd ldst reg unsigned size=2 opc=3"),
        (0xBE48A020, false, "fp_ms_reject reject"),
        (0xBEA08020, false, "fp_ms_reject reject"),
        (0xBEF86020, false, "fp_ms_reject reject"),
        (0xBF504020, false, "fp_ms_reject reject"),
        (0xBFA82020, false, "fp_ms_reject reject"),
        (0xCE800020, false, "dp_other reject"),
        (0xCF400020, false, "dp_other reject"),
        (0xDC000022, false, "simd ldst literal opc=3"),
        (0xDE000020, false, "dp_other reject"),
        (0xDEC00020, false, "dp_other reject"),
        (0xDF800020, false, "dp_other reject"),
        (0xEC008C22, false, "simd ldst pair opc=3 mode=0 L=0"),
        (0xEC3F8C22, false, "simd ldst pair negimm opc=3 mode=0 L=0"),
        (0xEC408C22, false, "simd ldst pair opc=3 mode=0 L=1"),
        (0xEC7F8C22, false, "simd ldst pair negimm opc=3 mode=0 L=1"),
        (0xEC808C22, false, "simd ldst pair opc=3 mode=1 L=0"),
        (0xECBF8C22, false, "simd ldst pair negimm opc=3 mode=1 L=0"),
        (0xECC08C22, false, "simd ldst pair opc=3 mode=1 L=1"),
        (0xECFF8C22, false, "simd ldst pair negimm opc=3 mode=1 L=1"),
        (0xED008C22, false, "simd ldst pair opc=3 mode=2 L=0"),
        (0xED3F8C22, false, "simd ldst pair negimm opc=3 mode=2 L=0"),
        (0xED408C22, false, "simd ldst pair opc=3 mode=2 L=1"),
        (0xED7F8C22, false, "simd ldst pair negimm opc=3 mode=2 L=1"),
        (0xED808C22, false, "simd ldst pair opc=3 mode=3 L=0"),
        (0xEDBF8C22, false, "simd ldst pair negimm opc=3 mode=3 L=0"),
        (0xEDC08C22, false, "simd ldst pair opc=3 mode=3 L=1"),
        (0xEDFF8C22, false, "simd ldst pair negimm opc=3 mode=3 L=1"),
        (0xEE400020, false, "dp_other reject"),
        (0xEF000020, false, "dp_other reject"),
        (0xEFC00020, false, "dp_other reject"),
        (0xFC005022, true, "simd ldst reg unscaled kind=0 size=3 opc=0"),
        (0xFC005422, true, "simd ldst reg unscaled kind=1 size=3 opc=0"),
        (0xFC005822, false, "simd ldst reg unscaled kind=2 size=3 opc=0"),
        (0xFC005C22, true, "simd ldst reg unscaled kind=3 size=3 opc=0"),
        (0xFC1FF022, true, "simd ldst reg unscaled size=3 opc=0"),
        (0xFC221822, false, "simd ldst reg re option=0 size=3 opc=0"),
        (0xFC223822, false, "simd ldst reg regoff size=3 opc=0"),
        (0xFC225822, true, "simd ldst reg re option=2 size=3 opc=0"),
        (0xFC227822, true, "simd ldst reg re option=3 size=3 opc=0"),
        (0xFC22D822, true, "simd ldst reg re option=6 size=3 opc=0"),
        (0xFC22F822, true, "simd ldst reg re option=7 size=3 opc=0"),
        (0xFC405022, true, "simd ldst reg unscaled kind=0 size=3 opc=1"),
        (0xFC405422, true, "simd ldst reg unscaled kind=1 size=3 opc=1"),
        (0xFC405822, false, "simd ldst reg unscaled kind=2 size=3 opc=1"),
        (0xFC405C22, true, "simd ldst reg unscaled kind=3 size=3 opc=1"),
        (0xFC5FF022, true, "simd ldst reg unscaled size=3 opc=1"),
        (0xFC621822, false, "simd ldst reg re option=0 size=3 opc=1"),
        (0xFC623822, false, "simd ldst reg regoff size=3 opc=1"),
        (0xFC625822, true, "simd ldst reg re option=2 size=3 opc=1"),
        (0xFC627822, true, "simd ldst reg re option=3 size=3 opc=1"),
        (0xFC62D822, true, "simd ldst reg re option=6 size=3 opc=1"),
        (0xFC62F822, true, "simd ldst reg re option=7 size=3 opc=1"),
        (0xFC805022, false, "simd ldst reg unscaled kind=0 size=3 opc=2"),
        (0xFC805422, false, "simd ldst reg unscaled kind=1 size=3 opc=2"),
        (0xFC805822, false, "simd ldst reg unscaled kind=2 size=3 opc=2"),
        (0xFC805C22, false, "simd ldst reg unscaled kind=3 size=3 opc=2"),
        (0xFC9FF022, false, "simd ldst reg unscaled size=3 opc=2"),
        (0xFCA21822, false, "simd ldst reg re option=0 size=3 opc=2"),
        (0xFCA23822, false, "simd ldst reg regoff size=3 opc=2"),
        (0xFCA25822, false, "simd ldst reg re option=2 size=3 opc=2"),
        (0xFCA27822, false, "simd ldst reg re option=3 size=3 opc=2"),
        (0xFCA2D822, false, "simd ldst reg re option=6 size=3 opc=2"),
        (0xFCA2F822, false, "simd ldst reg re option=7 size=3 opc=2"),
        (0xFCC05022, false, "simd ldst reg unscaled kind=0 size=3 opc=3"),
        (0xFCC05422, false, "simd ldst reg unscaled kind=1 size=3 opc=3"),
        (0xFCC05822, false, "simd ldst reg unscaled kind=2 size=3 opc=3"),
        (0xFCC05C22, false, "simd ldst reg unscaled kind=3 size=3 opc=3"),
        (0xFCDFF022, false, "simd ldst reg unscaled size=3 opc=3"),
        (0xFCE21822, false, "simd ldst reg re option=0 size=3 opc=3"),
        (0xFCE23822, false, "simd ldst reg regoff size=3 opc=3"),
        (0xFCE25822, false, "simd ldst reg re option=2 size=3 opc=3"),
        (0xFCE27822, false, "simd ldst reg re option=3 size=3 opc=3"),
        (0xFCE2D822, false, "simd ldst reg re option=6 size=3 opc=3"),
        (0xFCE2F822, false, "simd ldst reg re option=7 size=3 opc=3"),
        (0xFD000422, true, "simd ldst reg unsigned size=3 opc=0"),
        (0xFD400422, true, "simd ldst reg unsigned size=3 opc=1"),
        (0xFD800422, false, "simd ldst reg unsigned size=3 opc=2"),
        (0xFDC00422, false, "simd ldst reg unsigned size=3 opc=3"),
        (0xFE800020, false, "dp_other reject"),
        (0xFF400020, false, "dp_other reject"),
    ];

    #[test]
    fn simd_vectors_match_oracle() {
        assert!(SIMD_VECTORS.len() >= 1000);
        for &(word, accepted, label) in SIMD_VECTORS {
            match decode(word, PC) {
                Ok(d) => {
                    assert!(accepted, "{label} ({word:#010x}) must be Err");
                    if label.starts_with("crc ") {
                        // op<16 grid rows are ordinary dp2 (lslv/udiv/...);
                        // op 16..=23 rows are Family::Crc.
                        assert!(matches!(d.family, Family::Crc | Family::DataProcReg), "{label} ({word:#010x})");
                    } else {
                        assert_eq!(d.family, Family::SimdFp, "{label} ({word:#010x})");
                    }
                }
                Err(_) => assert!(!accepted, "{label} ({word:#010x}) must decode"),
            }
        }
    }

    #[test]
    fn decode_vectors() {
        assert!(VECTORS.iter().filter(|v| v.1.is_some()).count() >= 40);
        for &(word, expected, comment) in VECTORS {
            match expected {
                None => assert!(decode(word, PC).is_err(), "{comment} ({word:#010x}) must be Err"),
                Some((family, kind)) => {
                    let d = decode(word, PC).unwrap_or_else(|_| panic!("{comment} ({word:#010x}) must decode"));
                    assert_eq!(d.word, word, "{comment}");
                    assert_eq!(d.pc, PC, "{comment}");
                    assert_eq!((d.family, d.kind), (family, kind), "{comment} ({word:#010x})");
                }
            }
        }
    }

    #[test]
    fn unsupported_is_err() {
        for &(word, comment) in UNSUPPORTED_WORDS {
            assert!(decode(word, PC).is_err(), "{comment} ({word:#010x}) must be Err");
        }
    }

    #[test]
    fn exclusive_pairs_decode_cas_does_not() {
        // ldxp x10, x11, [x12] / stxp w13, x10, x11, [x12]: pair form, second data register in imm.
        let d = decode(0xC87F2D8A, PC).unwrap();
        assert_eq!((d.family, d.kind), (Family::LoadStore, InsnKind::Op));
        assert_eq!((d.rd, d.rn, d.imm), (10, 12, 11));
        let d = decode(0xC82D2D8A, PC).unwrap();
        assert_eq!((d.rd, d.rn, d.rm, d.imm), (10, 12, 13, 11));
        // CAS / CASP (Rt2 = 11111) are not pairs and stay unsupported.
        assert!(decode(0xC8A07C41, PC).is_err()); // cas x0, x1, [x2]
        assert!(decode(0x487C7C82, PC).is_err()); // casp x0, x1, x2, x3, [x4]
    }

    #[test]
    fn operands_extracted() {
        let d = decode(0xD2800020, PC).unwrap(); // movz x0, #1
        assert_eq!((d.rd, d.imm), (0, 1));
        let d = decode(0x91000420, PC).unwrap(); // add x0, x1, #1
        assert_eq!((d.rd, d.rn, d.imm), (0, 1, 1));
        let d = decode(0x10000040, PC).unwrap(); // adr x0, #8
        assert_eq!((d.rd, d.imm), (0, 8));
        let d = decode(0x8B020020, PC).unwrap(); // add x0, x1, x2
        assert_eq!((d.rd, d.rn, d.rm), (0, 1, 2));
        let d = decode(0x9B020C20, PC).unwrap(); // madd x0, x1, x2, x3
        assert_eq!((d.rd, d.rn, d.rm, d.imm), (0, 1, 2, 3));
        let d = decode(0x1AC24020, PC).unwrap(); // crc32b w0, w1, w2
        assert_eq!((d.rd, d.rn, d.rm), (0, 1, 2));
        let d = decode(0xF9400020, PC).unwrap(); // ldr x0, [x1]
        assert_eq!((d.rd, d.rn, d.imm), (0, 1, 0));
        let d = decode(0xA9017BFD, PC).unwrap(); // stp x29, x30, [sp, #16]
        assert_eq!((d.rd, d.rn, d.rm, d.imm), (29, 31, 30, 16));
        let d = decode(0x54000020, PC).unwrap(); // b.eq .+4
        assert_eq!((d.cond, d.imm, d.kind), (0, 4, InsnKind::Bcond));
        let d = decode(0xB4000040, PC).unwrap(); // cbz x0, .+8
        assert_eq!((d.rd, d.imm), (0, 8));
        let d = decode(0xD61F0000, PC).unwrap(); // br x0
        assert_eq!((d.rn, d.kind), (0, InsnKind::Br));
        let d = decode(0xD4024681, PC).unwrap(); // svc #0x1234
        assert_eq!(d.imm, 0x1234);
    }
}
