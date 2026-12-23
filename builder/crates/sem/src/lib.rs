//! Instruction semantics: AArch64 words -> MIR, mirroring
//! `tools/lifter.py` per-family lowering (register semantics owned
//! here, including x31 SP-vs-ZR per instruction as in the lifter).
//! FP/SIMD/CRC (Task 6, `mod simd`) lower to `ffi_*` shim
//! `CallHelper`s (`runtime/simd_ffi.h`) plus explicit lane MIR ops,
//! mirroring `tools/simd_c.py`. Plain exclusives lower to the
//! `runtime/excl_ffi.h` shim helpers (Phase-2 Task 8); System
//! lowers per `tools/lifter.py:317-358` (Phase-2 Task 9: svc,
//! barriers/CLREX, SYS/DC ZVA, the MRS/MSR key tables on the
//! portable fpcr/fpsr path). Pair/CAS exclusives and unknown
//! System keys yield `Err(Unsupported)` (fallback).
//!
//! Operand fields not surfaced in `skyward_a64::Decoded` are extracted
//! from `Decoded.word` here, mirroring `tools/lifter.py`:
//! - DP-imm: opc/S/sh bits, move-wide hw, bitfield imms (bits 10-15).
//! - DP-reg: shift/extend type+option, adc op/S, ccmp imm-form,
//!   csel op/o2, dp1/dp2 opcode, dp3 op31/o0.
//! - Load/store: size, opc/L, pair mode, reg-offset option/S.
//! - Branch: cbz/tbnz nz bit (bit 24), tbz bit position
//!   ((bit31 << 5) | bits 19-23).
//!
//! `Decoded.imm` conventions consumed here (Task 2): ADR imm is a
//! byte offset; ADRP imm is the raw sign-extended imm21, so page math
//! shifts `<< 12` onto `pc & !0xFFF` (tools/lifter.py:205); load/store
//! imm is the byte offset (already scaled); branch imm is the byte
//! offset. Guest-register reads are emitted fresh per operand
//! (`LoadReg`, or `Const(0)` for a zero-register read) and writes as
//! `StoreReg` per instruction, mirroring the lifter's
//! `R()`/`set_reg()` statement shape; x31 means SP exactly where the
//! lifter passes `sp=True`, and is discarded (ZR) elsewhere.

pub mod patch_table;
pub mod patches;

mod simd;

use std::collections::BTreeSet;

use skyward_a64::{decode, Decoded, Family, InsnKind, Unsupported};
use skyward_cfg::CfgFunction;
use skyward_mir::{
    flag_bit, BinKind, Instr, MirBlock, MirFunction, Terminator, UnKind, Value, FLAG_C, FLAG_N, FLAG_V, FLAG_Z,
    REG_EXCL_ADDR, REG_FPCR, REG_FPSR, REG_NZCV, REG_PC, REG_SP, REG_TPIDR, REG_TPIDRRO,
};

fn bits(w: u32, lo: u32, n: u32) -> u32 {
    (w >> lo) & ((1u32 << n) - 1)
}

fn width(sf: bool) -> u8 {
    if sf {
        8
    } else {
        4
    }
}

fn size_bits(sf: bool) -> u32 {
    if sf {
        64
    } else {
        32
    }
}

fn mask_bits(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn ones(n: u32) -> u64 {
    mask_bits(n)
}

fn ror_elem(v: u64, r: u64, size: u32) -> u64 {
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

/// `decode_bit_masks` (tools/lifter.py:49-68), bitfield form
/// (`immediate=false`); the decoder already rejected reserved masks.
fn decode_bit_masks(n: u32, imms: u32, immr: u32, size: u32) -> Option<(u64, u64)> {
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
    Some((replicate(ror_elem(welem, r, esize), esize, size), replicate(telem, esize, size)))
}

struct Lowerer<'a> {
    words: &'a [u32],
    base: u64,
    blocks: BTreeSet<u64>,
    jump_tables: std::collections::BTreeMap<u64, BTreeSet<u64>>,
    next: u32,
    instrs: Vec<Instr>,
    synth_reqs: Vec<patches::SynthReq>,
}

impl Lowerer<'_> {
    fn word_at(&self, addr: u64) -> Result<u32, Unsupported> {
        if addr < self.base || !(addr - self.base).is_multiple_of(4) {
            return Err(Unsupported(0));
        }
        self.words.get(((addr - self.base) / 4) as usize).copied().ok_or(Unsupported(0))
    }

    fn in_text(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.base + 4 * self.words.len() as u64 && (addr - self.base).is_multiple_of(4)
    }

    fn def(&mut self, ins: Instr) -> Value {
        let v = Value(self.next);
        self.next += 1;
        self.instrs.push(ins);
        v
    }

    fn push(&mut self, ins: Instr) {
        self.instrs.push(ins);
    }

    fn const_(&mut self, v: u64) -> Value {
        self.def(Instr::Const(v, 8))
    }

    fn const_w(&mut self, v: u64, w: u8) -> Value {
        self.def(Instr::Const(v, w))
    }

    fn binop(&mut self, kind: BinKind, w: u8, a: Value, b: Value) -> Value {
        self.def(Instr::BinOp(kind, w, a, b))
    }

    fn unop(&mut self, kind: UnKind, w: u8, a: Value) -> Value {
        self.def(Instr::UnOp(kind, w, a))
    }

    /// Lifter `R(sf, r, sp)`: LoadReg, or zero for x31-as-ZR, or the
    /// SP slot for x31-as-SP. (Width truncation is the consuming op's
    /// job via its width parameter.)
    fn operand(&mut self, reg: u8, sp: bool) -> Value {
        if reg == 31 {
            if sp {
                self.def(Instr::LoadReg(REG_SP))
            } else {
                self.const_(0)
            }
        } else {
            self.def(Instr::LoadReg(reg))
        }
    }

    /// Lifter `set_reg(..., sp)`: StoreReg, discarded for x31-as-ZR.
    /// Callers pass values already truncated to the destination
    /// width (zero-extended) for 32-bit destinations.
    fn set_reg(&mut self, reg: u8, sp: bool, val: Value) {
        if reg == 31 && !sp {
            return;
        }
        let idx = if reg == 31 { REG_SP } else { reg };
        self.push(Instr::StoreReg(idx, val));
    }

    fn store_wb(&mut self, rn: u8, val: Value) {
        let idx = if rn == 31 { REG_SP } else { rn };
        self.push(Instr::StoreReg(idx, val));
    }

    fn z32(&mut self, v: Value) -> Value {
        let m = self.const_w(0xFFFF_FFFF, 4);
        self.binop(BinKind::And, 4, v, m)
    }

    fn sext_from(&mut self, v: Value, src_bytes: u8) -> Value {
        if src_bytes >= 8 {
            return v;
        }
        let sh = self.const_(64 - 8 * src_bytes as u64);
        let hi = self.binop(BinKind::Shl, 8, v, sh);
        self.binop(BinKind::Ashr, 8, hi, sh)
    }

    fn s32(&mut self, v: Value) -> Value {
        let t = self.z32(v);
        self.sext_from(t, 4)
    }

    /// Lifter `extend_expr` (option + shift), on the X(reg) base.
    fn extend_reg(&mut self, reg: u8, option: u32, amt: u64, trunc32: bool) -> Value {
        let (src_bytes, signed): (u8, bool) = match option {
            0 => (1, false),
            1 => (2, false),
            2 => (4, false),
            3 => (8, false),
            4 => (1, true),
            5 => (2, true),
            6 => (4, true),
            _ => (8, true),
        };
        let base = self.operand(reg, false);
        let mut v = if src_bytes >= 8 {
            base
        } else {
            let m = self.const_w(mask_bits(8 * src_bytes as u32), src_bytes);
            self.binop(BinKind::And, src_bytes, base, m)
        };
        if signed && src_bytes < 8 {
            v = self.sext_from(v, src_bytes);
        }
        if amt > 0 {
            let a = self.const_(amt);
            v = self.binop(BinKind::Shl, 8, v, a);
        }
        if trunc32 {
            v = self.z32(v);
        }
        v
    }

    /// Lifter `shift_expr` (typ 0=lsl, 1=lsr, 2=asr, 3=ror).
    fn shifted(&mut self, v: Value, typ: u32, amt: u64, sf: bool) -> Value {
        let kind = match typ {
            0 => BinKind::Shl,
            1 => BinKind::Lshr,
            2 => BinKind::Ashr,
            _ => BinKind::Ror,
        };
        let a = self.const_(amt);
        self.binop(kind, width(sf), v, a)
    }

    fn pack_flags(&mut self, n: Value, z: Value, c: Value, v: Value) -> Value {
        let sn = self.const_(flag_bit(FLAG_N).unwrap() as u64);
        let pn = self.binop(BinKind::Shl, 8, n, sn);
        let sz = self.const_(flag_bit(FLAG_Z).unwrap() as u64);
        let pz = self.binop(BinKind::Shl, 8, z, sz);
        let sc = self.const_(flag_bit(FLAG_C).unwrap() as u64);
        let pc = self.binop(BinKind::Shl, 8, c, sc);
        let sv = self.const_(flag_bit(FLAG_V).unwrap() as u64);
        let pv = self.binop(BinKind::Shl, 8, v, sv);
        let lo = self.binop(BinKind::Or, 8, pn, pz);
        let hi = self.binop(BinKind::Or, 8, pc, pv);
        self.binop(BinKind::Or, 8, lo, hi)
    }

    /// adds* (cpu.h:128-142): (result, packed nzcv).
    fn add_flags(&mut self, sf: bool, a: Value, b: Value) -> (Value, Value) {
        let w = width(sf);
        let sb = size_bits(sf) - 1;
        let r = self.binop(BinKind::Add, w, a, b);
        let c1 = self.const_(sb as u64);
        let n = self.binop(BinKind::Lshr, w, r, c1);
        let one = self.const_(1);
        let z = self.binop(BinKind::Ult, w, r, one);
        let c = self.binop(BinKind::Ult, w, r, a);
        let axr = self.binop(BinKind::Xor, w, a, r);
        let bxr = self.binop(BinKind::Xor, w, b, r);
        let both = self.binop(BinKind::And, w, axr, bxr);
        let v = self.binop(BinKind::Lshr, w, both, c1);
        let p = self.pack_flags(n, z, c, v);
        (r, p)
    }

    /// subs* (cpu.h:133-147): (result, packed nzcv).
    fn sub_flags(&mut self, sf: bool, a: Value, b: Value) -> (Value, Value) {
        let w = width(sf);
        let sb = size_bits(sf) - 1;
        let r = self.binop(BinKind::Sub, w, a, b);
        let c1 = self.const_(sb as u64);
        let n = self.binop(BinKind::Lshr, w, r, c1);
        let one = self.const_(1);
        let z = self.binop(BinKind::Ult, w, r, one);
        let lt = self.binop(BinKind::Ult, w, a, b);
        let c = self.binop(BinKind::Xor, w, lt, one);
        let axb = self.binop(BinKind::Xor, w, a, b);
        let axr = self.binop(BinKind::Xor, w, a, r);
        let both = self.binop(BinKind::And, w, axb, axr);
        let v = self.binop(BinKind::Lshr, w, both, c1);
        let p = self.pack_flags(n, z, c, v);
        (r, p)
    }

    /// logic* (cpu.h:148-149): packed nzcv for result `r`.
    fn logic_flags(&mut self, sf: bool, r: Value) -> Value {
        let w = width(sf);
        let sb = size_bits(sf) - 1;
        let c1 = self.const_(sb as u64);
        let n = self.binop(BinKind::Lshr, w, r, c1);
        let one = self.const_(1);
        let z = self.binop(BinKind::Ult, w, r, one);
        let zero = self.const_(0);
        self.pack_flags(n, z, zero, zero)
    }

    /// adcs* (cpu.h:158-166) with `b` already inverted for sbcs by the
    /// caller; carry = cin ? (r <= a) : (r < a), as Ult arithmetic.
    fn adc_flags(&mut self, sf: bool, a: Value, b: Value, cin: Value) -> (Value, Value) {
        let w = width(sf);
        let sb = size_bits(sf) - 1;
        let r0 = self.binop(BinKind::Add, w, a, b);
        let r = self.binop(BinKind::Add, w, r0, cin);
        let c1 = self.const_(sb as u64);
        let n = self.binop(BinKind::Lshr, w, r, c1);
        let one = self.const_(1);
        let z = self.binop(BinKind::Ult, w, r, one);
        let lt_ra = self.binop(BinKind::Ult, w, r, a);
        let alr = self.binop(BinKind::Ult, w, a, r);
        let not_alr = self.binop(BinKind::Xor, w, alr, one);
        let cin_term = self.binop(BinKind::And, w, cin, not_alr);
        let c = self.binop(BinKind::Or, w, lt_ra, cin_term);
        let axr = self.binop(BinKind::Xor, w, a, r);
        let bxr = self.binop(BinKind::Xor, w, b, r);
        let both = self.binop(BinKind::And, w, axr, bxr);
        let v = self.binop(BinKind::Lshr, w, both, c1);
        let p = self.pack_flags(n, z, c, v);
        (r, p)
    }

    fn emit_flags(&mut self, sf: bool, sub: bool, a: Value, b: Value) -> Value {
        let (r, p) = if sub { self.sub_flags(sf, a, b) } else { self.add_flags(sf, a, b) };
        self.push(Instr::SetNzcv(p));
        r
    }

    fn dp_imm(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        let sf = bits(w, 31, 1) == 1;
        let wd = width(sf);
        match bits(w, 23, 3) {
            0 | 1 => {
                // ADR (imm already a byte offset) / ADRP (raw imm21:
                // (pc & !0xFFF) + (imm << 12), lifter.py:202-208).
                let val = if bits(w, 31, 1) == 1 {
                    (d.pc & !0xFFF).wrapping_add((d.imm as u64) << 12)
                } else {
                    d.pc.wrapping_add(d.imm as u64)
                };
                let v = self.const_(val);
                self.set_reg(d.rd, false, v);
                Ok(())
            }
            2 => {
                let opc = bits(w, 30, 1);
                let s = bits(w, 29, 1);
                let a = self.operand(d.rn, true);
                let imm = self.const_(d.imm as u64);
                if s == 1 {
                    let r = self.emit_flags(sf, opc == 1, a, imm);
                    self.set_reg(d.rd, false, r);
                } else {
                    let r = self.binop(if opc == 1 { BinKind::Sub } else { BinKind::Add }, wd, a, imm);
                    self.set_reg(d.rd, true, r);
                }
                Ok(())
            }
            4 => {
                let opc = bits(w, 29, 2);
                let a = self.operand(d.rn, false);
                let imm = self.const_(d.imm as u64);
                let kind = match opc {
                    0 => BinKind::And,
                    1 => BinKind::Or,
                    2 => BinKind::Xor,
                    _ => BinKind::And,
                };
                let r = self.binop(kind, wd, a, imm);
                if opc == 3 {
                    let p = self.logic_flags(sf, r);
                    self.push(Instr::SetNzcv(p));
                    self.set_reg(d.rd, false, r);
                } else {
                    self.set_reg(d.rd, true, r);
                }
                Ok(())
            }
            5 => {
                let opc = bits(w, 29, 2);
                let hw = bits(w, 21, 2);
                let imm = d.imm as u64;
                let mb = mask_bits(size_bits(sf));
                match opc {
                    0 => {
                        let v = self.const_((!imm) & mb);
                        self.set_reg(d.rd, false, v);
                    }
                    2 => {
                        let v = self.const_(imm & mb);
                        self.set_reg(d.rd, false, v);
                    }
                    3 => {
                        let base = self.operand(d.rd, false);
                        let mask = (!((0xFFFFu64) << (hw * 16))) & mb;
                        let cm = self.const_w(mask, wd);
                        let kept = self.binop(BinKind::And, wd, base, cm);
                        let ci = self.const_w(imm, wd);
                        let r = self.binop(BinKind::Or, wd, kept, ci);
                        self.set_reg(d.rd, false, r);
                    }
                    _ => return Err(Unsupported(w)),
                }
                Ok(())
            }
            6 => {
                let opc = bits(w, 29, 2);
                let n = bits(w, 22, 1);
                let imms = bits(w, 10, 6);
                let immr = d.imm as u32;
                let size = size_bits(sf);
                let (wmask, tmask) = decode_bit_masks(n, imms, immr, size).ok_or(Unsupported(w))?;
                let mb = mask_bits(size);
                let src = self.operand(d.rn, false);
                let rot = if immr == 0 {
                    src
                } else {
                    let c = self.const_(immr as u64);
                    self.binop(BinKind::Ror, wd, src, c)
                };
                let wm = wmask & mb;
                let tm = tmask & mb;
                let r = match opc {
                    2 => {
                        let c = self.const_w(wm & tm, wd);
                        self.binop(BinKind::And, wd, rot, c)
                    }
                    0 => {
                        let ci = self.const_(imms as u64);
                        let sh = self.binop(BinKind::Lshr, wd, src, ci);
                        let one = self.const_(1);
                        let bit = self.binop(BinKind::And, wd, sh, one);
                        let top = self.unop(UnKind::Neg, wd, bit);
                        let ct = self.const_w((!tm) & mb, wd);
                        let hi = self.binop(BinKind::And, wd, top, ct);
                        let cw = self.const_w(wm & tm, wd);
                        let lo = self.binop(BinKind::And, wd, rot, cw);
                        self.binop(BinKind::Or, wd, hi, lo)
                    }
                    1 => {
                        let dst = self.operand(d.rd, false);
                        let cw = self.const_w((!wm) & mb, wd);
                        let keep = self.binop(BinKind::And, wd, dst, cw);
                        let cw2 = self.const_w(wm, wd);
                        let ins = self.binop(BinKind::And, wd, rot, cw2);
                        let bot = self.binop(BinKind::Or, wd, keep, ins);
                        let ct = self.const_w((!tm) & mb, wd);
                        let hi = self.binop(BinKind::And, wd, dst, ct);
                        let ct2 = self.const_w(tm, wd);
                        let lo = self.binop(BinKind::And, wd, bot, ct2);
                        self.binop(BinKind::Or, wd, hi, lo)
                    }
                    _ => return Err(Unsupported(w)),
                };
                self.set_reg(d.rd, false, r);
                Ok(())
            }
            7 => {
                let lsb = d.imm as u64;
                if lsb >= size_bits(sf) as u64 {
                    return Err(Unsupported(w));
                }
                if lsb == 0 {
                    let v = self.operand(d.rm, false);
                    let v = if sf { v } else { self.z32(v) };
                    self.set_reg(d.rd, false, v);
                } else {
                    let hi = self.operand(d.rm, false);
                    let lo = self.operand(d.rn, false);
                    let ch = self.const_(lsb);
                    let a1 = self.binop(BinKind::Lshr, wd, hi, ch);
                    let cb = self.const_(size_bits(sf) as u64 - lsb);
                    let a2 = self.binop(BinKind::Shl, wd, lo, cb);
                    let r = self.binop(BinKind::Or, wd, a1, a2);
                    self.set_reg(d.rd, false, r);
                }
                Ok(())
            }
            _ => Err(Unsupported(w)),
        }
    }

    fn dp1_op(&mut self, sf: bool, opcode: u32, a: Value) -> Value {
        let wd = width(sf);
        match opcode {
            0 => self.unop(UnKind::Rbit, wd, a),
            1 => {
                // rev16 (cpu.h:179-182): byte-swap in each 16-bit lane.
                let pat = if sf { 0x00FF_00FF_00FF_00FF } else { 0x00FF_00FF };
                let cm = self.const_w(pat, wd);
                let lo = self.binop(BinKind::And, wd, a, cm);
                let c8 = self.const_(8);
                let sh = self.binop(BinKind::Lshr, wd, a, c8);
                let hi = self.binop(BinKind::And, wd, sh, cm);
                let c8b = self.const_(8);
                let s = self.binop(BinKind::Shl, wd, lo, c8b);
                self.binop(BinKind::Or, wd, s, hi)
            }
            2 => {
                if !sf {
                    self.bswap32(a)
                } else {
                    let c32 = self.const_w(0xFFFF_FFFF, 8);
                    let lo = self.binop(BinKind::And, 8, a, c32);
                    let c32s = self.const_(32);
                    let hi0 = self.binop(BinKind::Lshr, 8, a, c32s);
                    let blo = self.bswap32(lo);
                    let bhi = self.bswap32(hi0);
                    let cb = self.const_(32);
                    let top = self.binop(BinKind::Shl, 8, bhi, cb);
                    self.binop(BinKind::Or, 8, blo, top)
                }
            }
            3 => {
                // bswap64 (sf only; decoder enforces).
                self.bswap64(a)
            }
            4 => self.unop(UnKind::Clz, wd, a),
            _ => {
                // cls (cpu.h:175-176): clz(v ^ (v >> 1 arithmetically)) - 1.
                let c1 = self.const_(1);
                let sh = self.binop(BinKind::Ashr, wd, a, c1);
                let t = self.binop(BinKind::Xor, wd, a, sh);
                let c = self.unop(UnKind::Clz, wd, t);
                let one = self.const_(1);
                self.binop(BinKind::Sub, wd, c, one)
            }
        }
    }

    fn bswap32(&mut self, v: Value) -> Value {
        let cm1 = self.const_w(0xFF00_FF00, 4);
        let c8 = self.const_(8);
        let a1 = self.binop(BinKind::Shl, 4, v, c8);
        let m1 = self.binop(BinKind::And, 4, a1, cm1);
        let cm2 = self.const_w(0x00FF_00FF, 4);
        let c8b = self.const_(8);
        let a2 = self.binop(BinKind::Lshr, 4, v, c8b);
        let m2 = self.binop(BinKind::And, 4, a2, cm2);
        let t = self.binop(BinKind::Or, 4, m1, m2);
        let c16 = self.const_(16);
        let s1 = self.binop(BinKind::Shl, 4, t, c16);
        let c16b = self.const_(16);
        let s2 = self.binop(BinKind::Lshr, 4, t, c16b);
        self.binop(BinKind::Or, 4, s1, s2)
    }

    fn bswap64(&mut self, v: Value) -> Value {
        let cm = self.const_(0xFF00_FF00_FF00_FF00);
        let c8 = self.const_(8);
        let a1 = self.binop(BinKind::Shl, 8, v, c8);
        let m1 = self.binop(BinKind::And, 8, a1, cm);
        let cm2 = self.const_(0x00FF_00FF_00FF_00FF);
        let c8b = self.const_(8);
        let a2 = self.binop(BinKind::Lshr, 8, v, c8b);
        let m2 = self.binop(BinKind::And, 8, a2, cm2);
        let t1 = self.binop(BinKind::Or, 8, m1, m2);
        let cm3 = self.const_(0xFFFF_0000_FFFF_0000);
        let c16 = self.const_(16);
        let b1 = self.binop(BinKind::Shl, 8, t1, c16);
        let m3 = self.binop(BinKind::And, 8, b1, cm3);
        let cm4 = self.const_(0x0000_FFFF_0000_FFFF);
        let c16b = self.const_(16);
        let b2 = self.binop(BinKind::Lshr, 8, t1, c16b);
        let m4 = self.binop(BinKind::And, 8, b2, cm4);
        let t2 = self.binop(BinKind::Or, 8, m3, m4);
        let c32 = self.const_(32);
        let s1 = self.binop(BinKind::Shl, 8, t2, c32);
        let c32b = self.const_(32);
        let s2 = self.binop(BinKind::Lshr, 8, t2, c32b);
        self.binop(BinKind::Or, 8, s1, s2)
    }

    fn dp_reg(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        let sf = bits(w, 31, 1) == 1;
        let wd = width(sf);
        if bits(w, 28, 1) == 0 {
            if bits(w, 24, 4) == 0b1010 {
                // Logical shifted register (lifter.py:526-537).
                let opc = bits(w, 29, 2);
                let sh = bits(w, 22, 2);
                let n = bits(w, 21, 1);
                let amt = d.imm as u64;
                let b0 = self.operand(d.rm, false);
                let mut b = self.shifted(b0, sh, amt, sf);
                if n == 1 {
                    let cm = self.const_w(mask_bits(size_bits(sf)), wd);
                    b = self.binop(BinKind::Xor, wd, b, cm);
                }
                let a = self.operand(d.rn, false);
                let kind = match opc {
                    0 => BinKind::And,
                    1 => BinKind::Or,
                    2 => BinKind::Xor,
                    _ => BinKind::And,
                };
                let r = self.binop(kind, wd, a, b);
                if opc == 3 {
                    let p = self.logic_flags(sf, r);
                    self.push(Instr::SetNzcv(p));
                }
                self.set_reg(d.rd, false, r);
                return Ok(());
            }
            if bits(w, 24, 4) == 0b1011 {
                // Add/sub shifted or extended register (lifter.py:538-559).
                let op = bits(w, 30, 1);
                let s = bits(w, 29, 1);
                let (a, b, sp_ok) = if bits(w, 21, 1) == 0 {
                    let a = self.operand(d.rn, false);
                    let b0 = self.operand(d.rm, false);
                    let b = self.shifted(b0, bits(w, 22, 2), d.imm as u64, sf);
                    (a, b, false)
                } else {
                    let a = self.operand(d.rn, true);
                    let b = self.extend_reg(d.rm, bits(w, 13, 3), bits(w, 10, 3) as u64, !sf);
                    (a, b, s == 0)
                };
                if s == 1 {
                    let r = self.emit_flags(sf, op == 1, a, b);
                    self.set_reg(d.rd, false, r);
                } else {
                    let r = self.binop(if op == 1 { BinKind::Sub } else { BinKind::Add }, wd, a, b);
                    self.set_reg(d.rd, sp_ok, r);
                }
                return Ok(());
            }
            return Err(Unsupported(w));
        }
        if bits(w, 24, 4) == 0b1011 {
            // Three-source (lifter.py:562-578).
            let op31 = bits(w, 21, 3);
            let o0 = bits(w, 15, 1);
            let ra = d.imm as u8;
            let sub = o0 == 1;
            let r = match op31 {
                0 => {
                    let rn = self.operand(d.rn, false);
                    let rm = self.operand(d.rm, false);
                    let prod = self.binop(BinKind::Mul, wd, rn, rm);
                    let rav = self.operand(ra, false);
                    self.binop(if sub { BinKind::Sub } else { BinKind::Add }, wd, rav, prod)
                }
                1 => {
                    let rn = self.operand(d.rn, false);
                    let sn = self.s32(rn);
                    let rm = self.operand(d.rm, false);
                    let sm = self.s32(rm);
                    let prod = self.binop(BinKind::Mul, 8, sn, sm);
                    let rav = self.operand(ra, false);
                    self.binop(if sub { BinKind::Sub } else { BinKind::Add }, 8, rav, prod)
                }
                5 => {
                    let rn = self.operand(d.rn, false);
                    let zn = self.z32(rn);
                    let rm = self.operand(d.rm, false);
                    let zm = self.z32(rm);
                    let prod = self.binop(BinKind::Mul, 8, zn, zm);
                    let rav = self.operand(ra, false);
                    self.binop(if sub { BinKind::Sub } else { BinKind::Add }, 8, rav, prod)
                }
                2 => {
                    let rn = self.operand(d.rn, false);
                    let rm = self.operand(d.rm, false);
                    self.binop(BinKind::MulHiS, 8, rn, rm)
                }
                6 => {
                    let rn = self.operand(d.rn, false);
                    let rm = self.operand(d.rm, false);
                    self.binop(BinKind::MulHiU, 8, rn, rm)
                }
                _ => return Err(Unsupported(w)),
            };
            self.set_reg(d.rd, false, r);
            return Ok(());
        }
        match bits(w, 21, 4) {
            0 => {
                // ADC/SBC (lifter.py:579-582; sbcs = adcs(a, ~b)).
                let op = bits(w, 30, 1);
                let s = bits(w, 29, 1);
                let a = self.operand(d.rn, false);
                let b0 = self.operand(d.rm, false);
                let b = if op == 1 {
                    let cm = self.const_w(mask_bits(size_bits(sf)), wd);
                    self.binop(BinKind::Xor, wd, b0, cm)
                } else {
                    b0
                };
                let cin = self.def(Instr::GetFlag(FLAG_C));
                if s == 1 {
                    let (r, p) = self.adc_flags(sf, a, b, cin);
                    self.push(Instr::SetNzcv(p));
                    self.set_reg(d.rd, false, r);
                } else {
                    let r0 = self.binop(BinKind::Add, wd, a, b);
                    let r = self.binop(BinKind::Add, wd, r0, cin);
                    self.set_reg(d.rd, false, r);
                }
                Ok(())
            }
            2 => {
                // Conditional compare (lifter.py:583-588).
                let op = bits(w, 30, 1);
                let imm_form = bits(w, 11, 1);
                let a = self.operand(d.rn, false);
                let b = if imm_form == 1 { self.const_(d.rm as u64) } else { self.operand(d.rm, false) };
                let (_r, cand) = if op == 1 { self.sub_flags(sf, a, b) } else { self.add_flags(sf, a, b) };
                let fb = self.const_(((d.imm as u64) & 0xF) << 28);
                let chosen = self.def(Instr::Select { cond: d.cond, a: cand, b: fb });
                self.push(Instr::SetNzcv(chosen));
                Ok(())
            }
            4 => {
                // Conditional select (lifter.py:589-595).
                let op = bits(w, 30, 1);
                let o2 = bits(w, 10, 2);
                let a0 = self.operand(d.rn, false);
                let a = if sf { a0 } else { self.z32(a0) };
                let b0 = self.operand(d.rm, false);
                let alt = match (op, o2) {
                    (0, 0) => {
                        if sf {
                            b0
                        } else {
                            self.z32(b0)
                        }
                    }
                    (0, 1) => {
                        let one = self.const_(1);
                        self.binop(BinKind::Add, wd, b0, one)
                    }
                    (1, 0) => self.unop(UnKind::Not, wd, b0),
                    (1, 1) => self.unop(UnKind::Neg, wd, b0),
                    _ => return Err(Unsupported(w)),
                };
                let r = self.def(Instr::Select { cond: d.cond, a, b: alt });
                self.set_reg(d.rd, false, r);
                Ok(())
            }
            6 => {
                if bits(w, 30, 1) == 1 {
                    // One-source (lifter.py:598-612).
                    let a = self.operand(d.rn, false);
                    let r = self.dp1_op(sf, d.imm as u32, a);
                    self.set_reg(d.rd, false, r);
                    return Ok(());
                }
                // Two-source div / variable shifts (lifter.py:618-629);
                // CRC opcodes 16..=23 decode as Family::Crc (Task 6).
                let opcode = d.imm as u32;
                let a = self.operand(d.rn, false);
                let b = self.operand(d.rm, false);
                let r = match opcode {
                    2 => self.binop(BinKind::Udiv, wd, a, b),
                    3 => self.binop(BinKind::Sdiv, wd, a, b),
                    8..=11 => {
                        let cm = self.const_w(size_bits(sf) as u64 - 1, wd);
                        let amt = self.binop(BinKind::And, wd, b, cm);
                        let kind = match opcode {
                            8 => BinKind::Shl,
                            9 => BinKind::Lshr,
                            10 => BinKind::Ashr,
                            _ => BinKind::Ror,
                        };
                        self.binop(kind, wd, a, amt)
                    }
                    _ => return Err(Unsupported(w)),
                };
                self.set_reg(d.rd, false, r);
                Ok(())
            }
            _ => Err(Unsupported(w)),
        }
    }

    fn ldst(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        if bits(w, 24, 6) == 0b001000 {
            return self.ldst_excl(d);
        }
        if bits(w, 27, 3) == 0b011 && bits(w, 24, 2) == 0 {
            // Literal (lifter.py:370-379).
            let opc = bits(w, 30, 2);
            let addr = d.pc.wrapping_add(d.imm as u64);
            match opc {
                0 => {
                    let ea = self.const_(addr);
                    let v = self.def(Instr::MemLoad { width: 4, addr: ea });
                    self.set_reg(d.rd, false, v);
                }
                1 => {
                    let ea = self.const_(addr);
                    let v = self.def(Instr::MemLoad { width: 8, addr: ea });
                    self.set_reg(d.rd, false, v);
                }
                2 => {
                    let ea = self.const_(addr);
                    let v = self.def(Instr::MemLoad { width: 4, addr: ea });
                    let sv = self.sext_from(v, 4);
                    self.set_reg(d.rd, false, sv);
                }
                _ => {} // prfm literal: no-op
            }
            return Ok(());
        }
        if bits(w, 27, 3) == 0b101 {
            return self.ldst_pair(d);
        }
        if bits(w, 27, 3) == 0b111 {
            return self.ldst_single(d);
        }
        Err(Unsupported(w))
    }

    /// Exclusive load/store (tools/lifter.py:386-399), lowered to
    /// the `runtime/excl_ffi.h` shim helpers (`excl_ldx<N>`, ...).
    /// Pair/CAS forms (o1 == 1) stay `Unsupported` (fallback,
    /// census-counted) and are never lowered; the a64 decoder
    /// already rejects them, so this guard is belt-and-braces.
    /// `d.rd` = Rt, `d.rn` = Rn, `d.rm` = Rs (status reg for stx).
    fn ldst_excl(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        let size = bits(w, 30, 2);
        let o2 = bits(w, 23, 1);
        let l = bits(w, 22, 1) == 1;
        let o1 = bits(w, 21, 1);
        if o1 == 1 {
            // Exclusive pair (ldxp/stxp, 32 or 64 bit; size 2 = 32, 3 = 64): the runtime's pair monitor holds both
            // words (excl_val / excl_val2) and its shim locks around them, so acquire/release variants share one
            // seq_cst helper set. ldxp returns lo and leaves hi in the monitor; stxp compares and stores both.
            if size != 2 && size != 3 {
                return Err(Unsupported(w));
            }
            let nbits = 8 << size;
            let rt2 = bits(w, 10, 5) as u8;
            let addr = self.operand(d.rn, true);
            if l {
                let lo = self.def(Instr::CallHelper { symbol: format!("excl_ldxp{nbits}"), args: vec![addr] });
                let hi = self.def(Instr::CallHelper { symbol: format!("excl_ldxp{nbits}_hi"), args: vec![] });
                self.set_reg(d.rd, false, lo);
                self.set_reg(rt2, false, hi);
            } else {
                let vlo = self.operand(d.rd, false);
                let vhi = self.operand(rt2, false);
                let st =
                    self.def(Instr::CallHelper { symbol: format!("excl_stxp{nbits}"), args: vec![addr, vlo, vhi] });
                self.set_reg(d.rm, false, st);
            }
            return Ok(());
        }
        let nbits = 8 << size;
        let addr = self.operand(d.rn, true); // XS(rn): sp for x31
        if o2 == 0 {
            if l {
                // ldx: result to Rt (x31 discarded via set_reg).
                let v = self.def(Instr::CallHelper { symbol: format!("excl_ldx{nbits}"), args: vec![addr] });
                self.set_reg(d.rd, false, v);
            } else {
                // stx: status to Rs (32-bit dest; the writer
                // zero-extends the I32 helper result, cf. crc).
                let val = self.operand(d.rd, false);
                let st = self.def(Instr::CallHelper { symbol: format!("excl_stx{nbits}"), args: vec![addr, val] });
                self.set_reg(d.rm, false, st);
            }
        } else if l {
            // lda: result to Rt, monitor untouched.
            let v = self.def(Instr::CallHelper { symbol: format!("excl_lda{nbits}"), args: vec![addr] });
            self.set_reg(d.rd, false, v);
        } else {
            // stl: unconditional store, monitor untouched.
            let val = self.operand(d.rd, false);
            self.def(Instr::CallHelper { symbol: format!("excl_stl{nbits}"), args: vec![addr, val] });
        }
        Ok(())
    }

    fn ldst_pair(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        let opc = bits(w, 30, 2);
        let mode = bits(w, 23, 2);
        let l = bits(w, 22, 1);
        let off = d.imm;
        let post = mode == 1;
        let wb = mode == 1 || mode == 3;
        let base = self.operand(d.rn, true);
        let ea = if post {
            base
        } else {
            let c = self.const_(off as u64);
            self.binop(BinKind::Add, 8, base, c)
        };
        let step: u64 = if opc == 2 { 8 } else { 4 };
        let cs = self.const_(step);
        let ea2 = self.binop(BinKind::Add, 8, ea, cs);
        let wb_value = |s: &mut Self| -> Value {
            if post {
                let c = s.const_(off as u64);
                s.binop(BinKind::Add, 8, base, c)
            } else {
                ea
            }
        };
        if l == 0 {
            let sw = if opc == 2 { 8 } else { 4 };
            let v1 = self.operand(d.rd, false);
            self.push(Instr::MemStore { width: sw, addr: ea, val: v1 });
            let v2 = self.operand(d.rm, false);
            self.push(Instr::MemStore { width: sw, addr: ea2, val: v2 });
            if wb {
                let wv = wb_value(self);
                self.store_wb(d.rn, wv);
            }
        } else {
            let lw = if opc == 2 { 8 } else { 4 };
            let av = self.def(Instr::MemLoad { width: lw, addr: ea });
            let bv = self.def(Instr::MemLoad { width: lw, addr: ea2 });
            let (a2, b2) = if opc == 1 {
                let sa = self.sext_from(av, 4);
                let sb = self.sext_from(bv, 4);
                (sa, sb)
            } else {
                (av, bv)
            };
            // Writeback before the destination stores (lifter.py:425-433):
            // a load into the base register wins.
            if wb {
                let wv = wb_value(self);
                self.store_wb(d.rn, wv);
            }
            self.set_reg(d.rd, false, a2);
            self.set_reg(d.rm, false, b2);
        }
        Ok(())
    }

    fn ldst_single(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        let size = bits(w, 30, 2);
        let opc = bits(w, 22, 2);
        if size == 3 && opc >= 2 {
            return Ok(()); // prfm register form: lifter emits nothing, no wb
        }
        let base = self.operand(d.rn, true);
        let (ea, wbv): (Value, Option<Value>) = if bits(w, 24, 2) == 1 {
            let c = self.const_(d.imm as u64);
            (self.binop(BinKind::Add, 8, base, c), None)
        } else if bits(w, 21, 1) == 1 {
            let amt = if bits(w, 12, 1) == 1 { size as u64 } else { 0 };
            let off = self.extend_reg(d.rm, bits(w, 13, 3), amt, false);
            (self.binop(BinKind::Add, 8, base, off), None)
        } else {
            let kind2 = bits(w, 10, 2);
            let c = self.const_(d.imm as u64);
            match kind2 {
                1 => {
                    // post-index: EA = base, writeback base + imm9
                    let wb = self.binop(BinKind::Add, 8, base, c);
                    (base, Some(wb))
                }
                3 => {
                    // pre-index: EA = base + imm9, writeback EA
                    let e = self.binop(BinKind::Add, 8, base, c);
                    (e, Some(e))
                }
                _ => {
                    let e = self.binop(BinKind::Add, 8, base, c);
                    (e, None)
                }
            }
        };
        let loadw: u8 = 1u8 << size;
        match opc {
            0 => {
                let v = self.operand(d.rd, false);
                self.push(Instr::MemStore { width: loadw, addr: ea, val: v });
                if let Some(wbv) = wbv {
                    self.store_wb(d.rn, wbv);
                }
            }
            1 => {
                let v = self.def(Instr::MemLoad { width: loadw, addr: ea });
                if let Some(wbv) = wbv {
                    self.store_wb(d.rn, wbv);
                }
                self.set_reg(d.rd, false, v);
            }
            _ => {
                let v = self.def(Instr::MemLoad { width: loadw, addr: ea });
                let sv = self.sext_from(v, loadw);
                if let Some(wbv) = wbv {
                    self.store_wb(d.rn, wbv);
                }
                if opc == 2 {
                    self.set_reg(d.rd, false, sv);
                } else {
                    let t = self.z32(sv);
                    self.set_reg(d.rd, false, t);
                }
            }
        }
        Ok(())
    }

    fn fallthrough_term(&mut self, next: u64) -> Terminator {
        if self.blocks.contains(&next) {
            Terminator::Fallthrough(next)
        } else if self.in_text(next) {
            Terminator::TailCall(next)
        } else {
            let v = self.const_(next);
            self.push(Instr::StoreReg(REG_PC, v));
            Terminator::Indirect(v)
        }
    }

    fn direct_branch(&mut self, target: u64) -> Terminator {
        if self.blocks.contains(&target) {
            Terminator::Branch(target)
        } else if self.in_text(target) {
            Terminator::TailCall(target)
        } else {
            let v = self.const_(target);
            self.push(Instr::StoreReg(REG_PC, v));
            Terminator::Indirect(v)
        }
    }

    fn cond_val_term(&self, pred: Value, taken: u64, fall: u64) -> Result<Terminator, Unsupported> {
        // Task 7: either side may lie outside this function's
        // blocks (external -> dispatch at write time; `verify`
        // enforces the locked rule: block, or outside
        // [entry, highest block]).
        Ok(Terminator::CondBranchVal(pred, taken, fall))
    }

    fn branch(&mut self, d: &Decoded) -> Result<Terminator, Unsupported> {
        let w = d.word;
        let target = d.pc.wrapping_add(d.imm as u64);
        Ok(match d.kind {
            InsnKind::B => self.direct_branch(target),
            InsnKind::Bl => {
                // Fallthrough is always the next instruction's guest
                // address (pc+4), even when it is not a block of this
                // function (mir::verify treats it as external then).
                let lr = self.const_(d.pc.wrapping_add(4));
                self.push(Instr::StoreReg(30, lr));
                Terminator::Call(target, d.pc.wrapping_add(4))
            }
            InsnKind::Bcond => {
                let fall = d.pc.wrapping_add(4);
                if bits(w, 25, 7) == 0b0101010 {
                    // B.cond: condition code reads NZCV in the writer.
                    // Task 7: external taken/fall allowed (dispatch
                    // at write time; `verify` enforces the rule).
                    Terminator::CondBranch(d.cond, target, fall)
                } else if bits(w, 25, 6) == 0b011010 {
                    // CBZ/CBNZ: nz is word bit 24 (word-only field).
                    let sf = bits(w, 31, 1) == 1;
                    let nz = bits(w, 24, 1);
                    let v = self.operand(d.rd, false);
                    let one = self.const_(1);
                    let iszero = self.binop(BinKind::Ult, width(sf), v, one);
                    let pred = if nz == 1 {
                        let o = self.const_(1);
                        self.binop(BinKind::Xor, width(sf), iszero, o)
                    } else {
                        iszero
                    };
                    self.cond_val_term(pred, target, fall)?
                } else if bits(w, 25, 6) == 0b011011 {
                    // TBZ/TBNZ: bit position and nz from the raw word.
                    let nz = bits(w, 24, 1);
                    let bitpos = ((bits(w, 31, 1) << 5) | bits(w, 19, 5)) as u64;
                    let v = self.operand(d.rd, false);
                    let cb = self.const_(bitpos);
                    let sh = self.binop(BinKind::Lshr, 8, v, cb);
                    let one = self.const_(1);
                    let bit = self.binop(BinKind::And, 8, sh, one);
                    let pred = if nz == 1 {
                        bit
                    } else {
                        let o = self.const_(1);
                        self.binop(BinKind::Xor, 8, bit, o)
                    };
                    self.cond_val_term(pred, target, fall)?
                } else {
                    return Err(Unsupported(w));
                }
            }
            InsnKind::Br => {
                let tv = self.operand(d.rn, false);
                self.push(Instr::StoreReg(REG_PC, tv));
                // Resolved jump table (Task 10): Switch over the
                // in-function targets; pc is already stored, so
                // external/missed targets take the default
                // Indirect dispatch (gen.py:610-614 shape).
                // Unresolved: Indirect (lift demotes IndirectBr).
                if self.jump_tables.is_empty() {
                    // No table in this function: plain dispatch.
                    Terminator::Indirect(tv)
                } else {
                    // all_labels = bool(tables): every br in a function with a table dispatches through
                    // the switch over every block (resolved table cases included), default rt_dispatch.
                    let map: std::collections::BTreeMap<u64, u64> = self.blocks.iter().map(|&t| (t, t)).collect();
                    Terminator::Switch(tv, map)
                }
            }
            InsnKind::Blr => {
                let tv = self.operand(d.rn, false);
                self.push(Instr::StoreReg(REG_PC, tv));
                let lr = self.const_(d.pc.wrapping_add(4));
                self.push(Instr::StoreReg(30, lr));
                self.push(Instr::CallGuest(tv));
                self.fallthrough_term(d.pc.wrapping_add(4))
            }
            InsnKind::Ret => Terminator::Ret,
            _ => return Err(Unsupported(w)),
        })
    }

    /// System family, mirroring `tools/lifter.py:306-358` exactly
    /// (portable path: fpcr/fpsr live in Cpu slots). Exception
    /// generation reaches here only as svc (`brk` is the Trap path
    /// in `lower_insn`); the decoder already rejects the other
    /// exception forms and every unknown MRS/MSR key, and the
    /// guards below keep those `Err(Unsupported)` paths explicit.
    fn system(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        if bits(w, 24, 8) == 0b1101_0100 {
            // Exception generation (lifter.py:306-312): svc only.
            if bits(w, 21, 3) == 0 && bits(w, 0, 5) == 1 {
                let imm = self.const_w(bits(w, 5, 16) as u64, 4);
                let pc = self.const_(d.pc);
                self.def(Instr::CallHelper { symbol: "rt_svc".to_string(), args: vec![imm, pc] });
                return Ok(());
            }
            return Err(Unsupported(w));
        }
        let l = bits(w, 21, 1) == 1;
        let op0 = bits(w, 19, 2);
        let op1 = bits(w, 16, 3);
        let crn = bits(w, 12, 4);
        let crm = bits(w, 8, 4);
        let op2 = bits(w, 5, 3);
        let rt = bits(w, 0, 5) as u8;
        if op0 == 0 && !l {
            if crn == 2 && op1 == 3 && rt == 31 {
                return Ok(()); // hint: nop (lifter.py:322-323)
            }
            if crn == 3 && op1 == 3 && rt == 31 {
                // Barriers (lifter.py:324-327): CLREX clears the
                // exclusive monitor; every other barrier form is a
                // SEQ_CST thread fence.
                if op2 == 2 {
                    let v = self.const_(u64::MAX);
                    self.push(Instr::StoreReg(REG_EXCL_ADDR, v));
                } else {
                    self.def(Instr::CallHelper { symbol: "ffi_fence".to_string(), args: vec![] });
                }
                return Ok(());
            }
            return Err(Unsupported(w));
        }
        if op0 == 1 {
            // SYS (lifter.py:329-332): DC ZVA zeroes the 64-byte
            // block at X(rt) aligned down; every other SYS form
            // (including L=1) is a nop.
            if !l && op1 == 3 && crn == 7 && crm == 4 && op2 == 1 {
                let base = self.operand(rt, false); // X(rt): xzr = 0
                let mask = self.const_(!63u64);
                let aligned = self.binop(BinKind::And, 8, base, mask);
                let zero = self.const_(0);
                for i in 0..8u64 {
                    let addr = if i == 0 {
                        aligned
                    } else {
                        let off = self.const_(8 * i);
                        self.binop(BinKind::Add, 8, aligned, off)
                    };
                    self.push(Instr::MemStore { width: 8, addr, val: zero });
                }
            }
            return Ok(());
        }
        let key = (op0, op1, crn, crm, op2);
        if l {
            // MRS (lifter.py:334-349): source into Rt via
            // set_reg(1, rt, ..) -- 64-bit, x31 discarded (ZR).
            let val = match key {
                (3, 3, 13, 0, 3) => self.def(Instr::LoadReg(REG_TPIDRRO)),
                (3, 3, 13, 0, 2) => self.def(Instr::LoadReg(REG_TPIDR)),
                (3, 3, 14, 0, 0) => self.const_(19200000),
                (3, 3, 14, 0, 1) | (3, 3, 14, 0, 2) => {
                    self.def(Instr::CallHelper { symbol: "rt_ticks".to_string(), args: vec![] })
                }
                (3, 3, 4, 2, 0) => self.def(Instr::LoadReg(REG_NZCV)),
                (3, 3, 4, 4, 0) => self.def(Instr::LoadReg(REG_FPCR)),
                (3, 3, 4, 4, 1) => self.def(Instr::LoadReg(REG_FPSR)),
                (3, 3, 0, 0, 7) => self.const_(4),
                (3, 3, 0, 0, 1) => self.const_(0x8444_C004),
                _ => return Err(Unsupported(w)),
            };
            self.set_reg(rt, false, val);
            return Ok(());
        }
        // MSR (lifter.py:350-358): X(rt) masked into the slot
        // (tpidr unmasked); unknown key -> fallback.
        let (reg, mask): (u8, Option<u64>) = match key {
            (3, 3, 13, 0, 2) => (REG_TPIDR, None),
            (3, 3, 4, 2, 0) => (REG_NZCV, Some(0xF000_0000)),
            (3, 3, 4, 4, 0) => (REG_FPCR, Some(0x07C0_0000)),
            (3, 3, 4, 4, 1) => (REG_FPSR, Some(0xF800_009F)),
            _ => return Err(Unsupported(w)),
        };
        let src = self.operand(rt, false); // X(rt): xzr = 0
        let val = match mask {
            Some(m) => {
                let mc = self.const_(m);
                self.binop(BinKind::And, 8, src, mc)
            }
            None => src,
        };
        self.push(Instr::StoreReg(reg, val));
        Ok(())
    }

    fn lower_insn(&mut self, d: &Decoded) -> Result<Option<Terminator>, Unsupported> {
        if d.kind == InsnKind::Trap {
            // brk is the only System/Trap form (a64 exception
            // generation, opc==1/ll==0): carry its imm16 so the
            // writer emits rt_brk(cpu, imm, pc). Other/Trap
            // fallthrough words (zero/padding) stay pc-only rt_udf.
            let brk = if d.family == Family::System { Some(d.imm as u32) } else { None };
            return Ok(Some(Terminator::Trap { pc: d.pc, brk }));
        }
        match d.family {
            Family::DataProcImm => {
                self.dp_imm(d)?;
                Ok(None)
            }
            Family::DataProcReg => {
                self.dp_reg(d)?;
                Ok(None)
            }
            Family::LoadStore => {
                self.ldst(d)?;
                Ok(None)
            }
            Family::Branch => Ok(Some(self.branch(d)?)),
            Family::System => {
                self.system(d)?;
                Ok(None)
            }
            Family::SimdFp => {
                self.simd_dp(d)?;
                Ok(None)
            }
            Family::Crc => {
                self.crc(d)?;
                Ok(None)
            }
            _ => Err(Unsupported(d.word)),
        }
    }
}

/// Lower one CFG function. `words` are the module text words indexed
/// by `(addr - base) / 4`; `base` is the guest address of `words[0]`.
/// Instructions outside integer/mem/branch/NZCV/FP-SIMD/CRC/
/// plain-exclusive/System coverage (pair/CAS exclusives, unknown
/// System keys) yield `Err(Unsupported(word))`.
pub fn lower_function(cfg: &CfgFunction, words: &[u32], base: u64) -> Result<MirFunction, Unsupported> {
    lower_function_patched(cfg, words, base, &std::collections::BTreeMap::new())
}

/// Lower one CFG function with MIR patch substitution: at every
/// address in `patches` (the applied set from
/// [`patches::resolve_patches`]), the patch's MIR sequence replaces
/// the instruction's own lowering. CFG blocks are pre-split at
/// applied patch addresses (and at the instruction after the two
/// conditional patches, whose fallthrough must be a block head) so
/// each patch starts its own block. The conditional patches
/// branch to synthetic blocks appended after the real blocks
/// (producer ids stay in block order); SsInvincible's
/// `sp -= 0x160` runs in its own fall synth block, reached only
/// by the patch's fallthrough edge, so a direct branch to the
/// next instruction bypasses it and the taken synthetic return
/// leaves sp untouched. With an empty map this is exactly
/// [`lower_function`].
pub fn lower_function_patched(
    cfg: &CfgFunction,
    words: &[u32],
    base: u64,
    patches: &std::collections::BTreeMap<u64, patches::ResolvedPatch>,
) -> Result<MirFunction, Unsupported> {
    use patch_table::PatchKind;

    // Split points: patch addresses, plus pc+4 after the two
    // conditional patches (their successor must be a block head).
    let mut split: BTreeSet<u64> = patches.keys().copied().collect();
    for (addr, rp) in patches {
        if matches!(rp.kind, PatchKind::SsInvincible | PatchKind::SsHitRange) {
            split.insert(addr.wrapping_add(4));
        }
        if let PatchKind::Hook { targets, .. } = rp.kind {
            split.insert(addr.wrapping_add(4));
            for &t in targets {
                split.insert(t);
            }
        }
    }

    // Pre-split the cfg blocks at the split points.
    let mut split_blocks: Vec<(u64, Vec<u64>)> = Vec::new();
    for (&baddr, insns) in &cfg.blocks {
        if insns.is_empty() {
            split_blocks.push((baddr, Vec::new()));
            continue;
        }
        let mut cur: Vec<u64> = Vec::new();
        let mut cur_start = baddr;
        for &a in insns {
            if split.contains(&a) && !cur.is_empty() {
                split_blocks.push((cur_start, std::mem::take(&mut cur)));
            }
            if cur.is_empty() {
                cur_start = a;
            }
            cur.push(a);
        }
        if !cur.is_empty() {
            split_blocks.push((cur_start, cur));
        }
    }

    let mut lo = Lowerer {
        words,
        base,
        blocks: split_blocks.iter().map(|(a, _)| *a).collect(),
        jump_tables: cfg.jump_tables.clone(),
        next: 0,
        instrs: Vec::new(),
        synth_reqs: Vec::new(),
    };
    let addrs: Vec<u64> = split_blocks.iter().map(|(a, _)| *a).collect();
    let mut out: Vec<MirBlock> = Vec::new();
    for (bi, (baddr, insns)) in split_blocks.iter().enumerate() {
        lo.instrs.clear();
        let mut term: Option<Terminator> = None;
        for &a in insns {
            if let Some(rp) = patches.get(&a) {
                if let Some(t) = lo.lower_patch(rp.kind, a)? {
                    term = Some(t);
                    break;
                }
                continue;
            }
            let word = lo.word_at(a)?;
            let d = decode(word, a)?;
            if let Some(t) = lo.lower_insn(&d)? {
                term = Some(t);
                break;
            }
        }
        let terminator = match term {
            Some(t) => t,
            None => {
                if insns.is_empty() {
                    match addrs.get(bi + 1) {
                        Some(&nx) => Terminator::Fallthrough(nx),
                        None => lo.fallthrough_term(*baddr),
                    }
                } else {
                    let next = insns[insns.len() - 1] + 4;
                    lo.fallthrough_term(next)
                }
            }
        };
        out.push(MirBlock { addr: *baddr, instrs: std::mem::take(&mut lo.instrs), terminator });
    }
    let reqs = std::mem::take(&mut lo.synth_reqs);
    for req in reqs {
        out.extend(lo.emit_synth(req)?);
    }
    Ok(MirFunction { entry: cfg.entry, blocks: out })
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyward_mir::{BinKind, Instr, Terminator, Value};

    const BASE: u64 = 0x1000;
    const RET: u32 = 0xD65F_03C0;
    const NOP: u32 = 0xD503_201F;

    fn cfg_fn(words: &[u32], blocks: &[(u64, &[u64])]) -> CfgFunction {
        let map = blocks.iter().map(|(a, insns)| (*a, insns.to_vec())).collect();
        CfgFunction {
            entry: BASE,
            end: BASE + 4 * words.len() as u64,
            blocks: map,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        }
    }

    fn has_binop(f: &MirFunction, kind: BinKind) -> bool {
        f.blocks.iter().any(|b| b.instrs.iter().any(|i| matches!(i, Instr::BinOp(k, ..) if *k == kind)))
    }

    fn has_set_nzcv(f: &MirFunction) -> bool {
        f.blocks.iter().any(|b| b.instrs.iter().any(|i| matches!(i, Instr::SetNzcv(_))))
    }

    #[test]
    fn lowers_adds_sets_nzcv() {
        let words = [0xB100_0420, RET]; // adds x0, x1, #1; ret
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(has_binop(&f, BinKind::Add), "adds must produce an Add");
        assert!(has_set_nzcv(&f), "adds must produce SetNzcv");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_ldr_str_pair() {
        let words = [
            0xA901_7BFD, // stp x29, x30, [sp, #16]
            0xA940_0440, // ldp x0, x1, [x2]
            RET,
        ];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4, BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let stores = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::MemStore { width: 8, .. })).count();
        let loads = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::MemLoad { width: 8, .. })).count();
        assert_eq!((stores, loads), (2, 2), "stp/ldp must lower to 2x8B accesses");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_bcond_reads_flags() {
        let words = [0x5400_0040, NOP, RET]; // b.eq BASE+8; nop; ret
        let cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4]), (BASE + 8, &[BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(
            f.blocks[0].terminator,
            Terminator::CondBranch(0, BASE + 8, BASE + 4),
            "b.eq must terminator-branch on condition 0 (EQ reads Z)"
        );
        // EQ (cond 0) is true exactly when Z is set (cpu.h COND_EQ).
        let z_set = skyward_mir::mkflags(0, 1, 0, 0);
        assert!(skyward_mir::eval_cond(0, z_set));
        assert!(!skyward_mir::eval_cond(0, 0));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_bcond_external_taken() {
        // b.eq BASE+0x100 ; nop ; ret — the taken target is outside
        // the function's blocks (and outside [entry, highest block
        // BASE+8]): external -> dispatch lowering, not a
        // whole-function reject (Phase-2 Task 7).
        let words = [0x5400_0800, NOP, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4]), (BASE + 8, &[BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(
            f.blocks[0].terminator,
            Terminator::CondBranch(0, BASE + 0x100, BASE + 4),
            "external taken must stay in the CondBranch (dispatch at write time)"
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_cbz_external_fallthrough() {
        // cbz x0, +8 / tbnz x0, #40, +8 as the only block:
        // fallthrough BASE+4 lies beyond the highest block (BASE)
        // — external. The taken BASE+8 is external here too; both
        // sides dispatch (tbz shares the `cond_val_term` path).
        for word in [0xB400_0040u32, 0xB740_0040] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE])]);
            let f = lower_function(&cfg, &words, BASE).unwrap();
            match &f.blocks[0].terminator {
                Terminator::CondBranchVal(_, taken, fall) => {
                    assert_eq!((*taken, *fall), (BASE + 8, BASE + 4));
                }
                t => panic!("expected CondBranchVal, got {t:?}"),
            }
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn lowers_adc_reads_carry_flag() {
        let words = [0x9A02_0020, RET]; // adc x0, x1, x2; ret
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::GetFlag(i) if *i == skyward_mir::FLAG_C)),
            "adc must read the C flag via GetFlag(FLAG_C)"
        );
        assert_eq!(skyward_mir::FLAG_C, 0);
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_adrp_page_math() {
        // adrp x0, +0x1000 at BASE: page = (BASE & !0xFFF) + (1 << 12).
        let words = [0xB000_0000, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(0x2000, 8))),
            "adrp imm21 must be shifted <<12 onto the masked pc"
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_adr_byte_offset() {
        let words = [0x1000_0040, RET]; // adr x0, BASE+8
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let expect = BASE + 8;
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == expect)),
            "adr imm is already a byte offset"
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_cbz_and_tbnz_predicates() {
        // cbz x0, +8 ; nop ; ret  /  tbnz x0, #40, +8 ; nop ; ret
        for (word, bit_imm) in [(0xB400_0040u32, None), (0xB740_0040u32, Some(40u64))] {
            let words = [word, NOP, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4]), (BASE + 8, &[BASE + 8])]);
            let f = lower_function(&cfg, &words, BASE).unwrap();
            match &f.blocks[0].terminator {
                Terminator::CondBranchVal(pred, taken, fall) => {
                    assert_eq!((*taken, *fall), (BASE + 8, BASE + 4));
                    let _ = pred;
                }
                t => panic!("expected CondBranchVal, got {t:?}"),
            }
            if let Some(bit) = bit_imm {
                assert!(
                    f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, _) if *v == bit)),
                    "tbz/tbnz bit position must come from the raw word"
                );
            }
            let _ = Value(0);
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn lowers_blr_callguest_and_bl_call() {
        // blr x1 ; ret
        let words = [0xD63F_0020, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::CallGuest(_))));
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(30, _))), "blr sets LR");
        assert_eq!(f.blocks[0].terminator, Terminator::Fallthrough(BASE + 4));
        skyward_mir::verify(&f).unwrap();

        // bl +8 ; ret-at-fallthrough(+4) ; ret-at-target(+8):
        // target and fallthrough differ, both explicit in Call.
        let words = [0x9400_0002, RET, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4]), (BASE + 8, &[BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(f.blocks[0].terminator, Terminator::Call(BASE + 8, BASE + 4));
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(30, _))), "bl sets LR");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_bl_last_instruction_external_fallthrough() {
        // bl +4 as the function's only/last instruction: the
        // fallthrough (BASE+4) is not a block of this function and
        // must be carried explicitly as external.
        let words = [0x9400_0001];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(f.blocks[0].terminator, Terminator::Call(BASE + 4, BASE + 4));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_csel_select() {
        let words = [0x9A82_0020, RET]; // csel x0, x1, x2, eq
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Select { cond: 0, .. })));
        skyward_mir::verify(&f).unwrap();
    }

    /// Simulate a block's pure BinOp/Const/LoadReg/StoreReg/SetNzcv
    /// stream with `mir::eval_binop` as the arithmetic oracle; this
    /// pins the flag *sequence* sem emits, end to end.
    fn simulate(f: &MirFunction, regs_in: &[(u8, u64)]) -> (std::collections::BTreeMap<u8, u64>, u32) {
        use skyward_mir::eval_binop;
        let mut env: std::collections::BTreeMap<Value, u64> = Default::default();
        let mut regs: std::collections::BTreeMap<u8, u64> = regs_in.iter().copied().collect();
        let mut nzcv: u32 = 0;
        let mut next: u32 = 0;
        for ins in &f.blocks[0].instrs {
            let id = Value(next);
            if ins.is_producer() {
                let val = match ins {
                    Instr::Const(v, w) => {
                        let bits = *w as u32 * 8;
                        if bits >= 64 {
                            *v
                        } else {
                            v & ((1u64 << bits) - 1)
                        }
                    }
                    Instr::LoadReg(r) => regs[r],
                    Instr::BinOp(k, w, a, b) => eval_binop(*k, *w, env[a], env[b]),
                    Instr::GetFlag(i) => u64::from((nzcv >> skyward_mir::flag_bit(*i).unwrap()) & 1),
                    other => panic!("simulator: unhandled producer {other:?}"),
                };
                env.insert(id, val);
                next += 1;
            } else {
                match ins {
                    Instr::StoreReg(r, v) => {
                        regs.insert(*r, env[v]);
                    }
                    Instr::SetNzcv(v) => {
                        nzcv = env[v] as u32;
                    }
                    other => panic!("simulator: unhandled instr {other:?}"),
                }
            }
        }
        (regs, nzcv)
    }

    #[test]
    fn adds_subs_flag_arithmetic() {
        // adds x0, x1, #1 with x1 = u64::MAX: result 0, C=1, Z=1, N=0, V=0.
        let words = [0xB100_0420, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let (regs, nzcv) = simulate(&f, &[(1, u64::MAX)]);
        assert_eq!(regs[&0], 0);
        assert_eq!(nzcv, skyward_mir::mkflags(0, 1, 1, 0), "adds overflow flags");

        // subs x0, x1, #1 with x1 = 0: result -1, borrow C=0, N=1.
        let words = [0xF100_0420, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let (regs, nzcv) = simulate(&f, &[(1, 0)]);
        assert_eq!(regs[&0], u64::MAX);
        assert_eq!(nzcv, skyward_mir::mkflags(1, 0, 0, 0), "subs borrow flags");
    }

    #[test]
    fn lowers_extended_reg_and_reg_offset() {
        // adds x0, x1, w2, uxtw #2 ; ldr x0, [x1, x2] ; ret
        let words = [0xAB22_4820, 0xF862_7820, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4, BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(has_set_nzcv(&f));
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::MemLoad { width: 8, .. })));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_ccmp_and_sbcs() {
        // ccmp x1, x2, #0, eq ; sbcs x0, x1, x2 ; ret
        let words = [0xBA42_0020, 0xFA02_0020, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4, BASE + 8])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Select { cond: 0, .. })));
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::GetFlag(i) if *i == skyward_mir::FLAG_C)));
        skyward_mir::verify(&f).unwrap();
    }

    fn helper_symbols(f: &MirFunction) -> Vec<String> {
        f.blocks[0]
            .instrs
            .iter()
            .filter_map(|i| match i {
                Instr::CallHelper { symbol, .. } => Some(symbol.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lowers_fadd_to_shim_call() {
        let words = [0x1E22_2820, RET]; // fadd s0, s1, s2
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["ffi_fp_op_s"]);
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_crc_and_dup_to_shim_calls() {
        let words = [0x1AC2_4020, RET]; // crc32b w0, w1, w2
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["ffi_simd_crc32"]);
        skyward_mir::verify(&f).unwrap();

        let words = [0x4E04_0420, RET]; // dup v0.4s, v1.s[0]
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["ffi_dup_elem"]);
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn brk_carries_imm16_and_other_traps_do_not() {
        // brk #0x1234 (a64: System/Trap, imm16 in Decoded.imm): the
        // imm must survive to the MIR Trap so the writer can emit
        // rt_brk(c, imm, pc) like tools/lifter.py:311.
        let words = [0xD422_4680u32];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(f.blocks[0].terminator, Terminator::Trap { pc: BASE, brk: Some(0x1234) });
        skyward_mir::verify(&f).unwrap();

        // Other/Trap fallthrough words (zero word) stay pc-only udf.
        let words = [0x0000_0000u32];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(f.blocks[0].terminator, Terminator::Trap { pc: BASE, brk: None });
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn lowers_ldxr_stxr_lda_stl() {
        // Phase-2 Task 8: plain (non-pair) exclusives lower to the
        // excl_* shim helpers (tools/lifter.py:386-399 forms).
        // size<<30 | 001000<<24 | o2<<23 | L<<22 | Rs<<16 | o0<<15 |
        // Rn<<5 | Rt, with Rn=1, Rt=0, Rs=2 below.
        let cases: &[(u32, &str)] = &[
            (0xC842_0020, "excl_ldx64"), // ldxr x0, [x1]
            (0xC802_0020, "excl_stx64"), // stxr w2, x0, [x1]
            (0xC8C2_0020, "excl_lda64"), // ldaxr x0, [x1]
            (0xC882_0020, "excl_stl64"), // stlxr x0, [x1]
            (0x0842_0020, "excl_ldx8"),  // ldxrb w0, [x1]
            (0x4842_0020, "excl_ldx16"), // ldxrh w0, [x1]
            (0x8842_0020, "excl_ldx32"), // ldxr w0, [x1]
            (0x0802_0020, "excl_stx8"),  // stxrb w2, w0, [x1]
            (0x08C2_0020, "excl_lda8"),  // ldaxrb w0, [x1]
            (0x0882_0020, "excl_stl8"),  // stlxrb w0, [x1]
        ];
        for &(word, sym) in cases {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            assert_eq!(helper_symbols(&f), [sym], "word {word:#010x}");
            skyward_mir::verify(&f).unwrap();
        }
        // x31 discard: ldxr xzr, [x1] still calls the helper (the
        // monitor side effect must run) but stores nowhere (ZR).
        let words = [0xC842_003F, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["excl_ldx64"]);
        assert!(
            !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(31, _))),
            "ldxr to x31 must discard the result"
        );
        skyward_mir::verify(&f).unwrap();
        // stxr with Rs=31: status discarded, store still attempted.
        let words = [0xC81F_0020, RET]; // stxr wzr, x0, [x1]
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["excl_stx64"]);
        assert!(
            !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(31, _))),
            "stxr status to w31 must discard"
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn exclusive_pairs_lower_to_the_pair_helpers() {
        // ldxp x0, x1, [x1]: lo to x0, hi from the monitor (excl_ldxp64_hi) to x1.
        let words = [0xC87F0420u32, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["excl_ldxp64", "excl_ldxp64_hi"]);
        skyward_mir::verify(&f).unwrap();
        // stxp w2, x0, x1, [x1]: status to w2, addr + both values to the helper.
        let words = [0xC8220420u32, RET];
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(helper_symbols(&f), ["excl_stxp64"]);
        // cas (Rt2 = 31) is not a pair and stays unsupported.
        let words = [0xC8A07C21u32, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        assert_eq!(lower_function(&cfg, &words, BASE), Err(Unsupported(0xC8A07C21)));
    }

    // Phase-2 Task 9: System beyond hints, mirroring
    // tools/lifter.py:317-358 (portable path). Register indices are
    // the locked mir numbering: 34 excl_addr, 35 tpidr, 36 tpidrro,
    // 37 fpcr, 38 fpsr (33 = nzcv).
    #[test]
    fn mrs_tpidr() {
        // mrs x0, TPIDR_EL0 / TPIDRO? (tpidrro): LoadReg of the
        // system slot into Rt (lifter.py:336-337,349).
        for (word, reg) in [(0xD53B_D040u32, 35u8), (0xD53B_D060, 36u8)] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(r) if *r == reg)),
                "word {word:#010x} must load system reg {reg}"
            );
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(0, _))),
                "word {word:#010x} must store to x0"
            );
            skyward_mir::verify(&f).unwrap();
        }
        // mrs xzr, TPIDR_EL0: set_reg(1, 31, ..) discards (ZR, not
        // SP) but the load is still emitted (lifter.py:99-107,349).
        let words = [0xD53B_D05F, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(35))));
        assert!(
            !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(31, _))),
            "mrs to x31 must discard (ZR semantics)"
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn mrs_nzcv() {
        // mrs x0, NZCV (lifter.py:341) plus the rest of the MRS table
        // (:335-346): fpcr/fpsr slots, the 19200000 const, both
        // rt_ticks keys, and the 4 / 0x8444c004 consts.
        let words = [0xD53B_4200, RET]; // mrs x0, nzcv
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(r) if *r == skyward_mir::REG_NZCV)),
            "mrs nzcv must load REG_NZCV"
        );
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(0, _))));
        skyward_mir::verify(&f).unwrap();

        // fpcr -> 37, fpsr (x1) -> 38.
        for (word, reg, rt) in [(0xD53B_4400u32, 37u8, 0u8), (0xD53B_4421, 38u8, 1u8)] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap();
            assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(r) if *r == reg)));
            assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == rt)));
            skyward_mir::verify(&f).unwrap();
        }
        // Const sources and rt_ticks keys store to x0.
        for (word, expect_const) in [
            (0xD53B_E000u32, Some(19200000u64)),
            (0xD53B_00E0, Some(4)),
            (0xD53B_0020, Some(0x8444_C004)),
            (0xD53B_E020, None), // rt_ticks()
            (0xD53B_E040, None), // rt_ticks()
        ] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap();
            assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(0, _))));
            match expect_const {
                Some(c) => assert!(
                    f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == c)),
                    "word {word:#010x} must materialize const {c}"
                ),
                None => assert_eq!(helper_symbols(&f), ["rt_ticks"], "word {word:#010x} must call rt_ticks"),
            }
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn mrs_unknown_stays_unsupported() {
        // Keys outside the lifter MRS table stay whole-function
        // fallback (lifter.py:347-348; the a64 decoder rejects them).
        for word in [0xD53B_D0C0u32, 0xD53B_D020] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            assert_eq!(lower_function(&cfg, &words, BASE), Err(Unsupported(word)));
        }
        // Unknown MSR key likewise (lifter.py:356-358).
        let words = [0xD51B_D060, RET]; // msr (3,3,13,0,3), x0
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        assert_eq!(lower_function(&cfg, &words, BASE), Err(Unsupported(0xD51B_D060)));
    }

    #[test]
    fn msr_nzcv_masks() {
        // msr nzcv, x0: c->nzcv = X(x0) & 0xf0000000 (lifter.py:352).
        // fpcr/fpsr carry their masks (:353-354); tpidr is unmasked
        // (:351). x31 source reads as 0 (X(rt), lifter.py:77-78).
        let cases: &[(u32, u8, u64)] = &[
            (0xD51B_4200, skyward_mir::REG_NZCV, 0xF000_0000), // nzcv
            (0xD51B_4400, 37, 0x07C0_0000),                    // fpcr
            (0xD51B_4420, 38, 0xF800_009F),                    // fpsr
        ];
        for &(word, reg, mask) in cases {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(0))),
                "word {word:#010x} must read x0"
            );
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == mask)),
                "word {word:#010x} must materialize mask {mask:#x}"
            );
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::BinOp(BinKind::And, 8, ..))),
                "word {word:#010x} must And with the mask"
            );
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == reg)),
                "word {word:#010x} must store reg {reg}"
            );
            skyward_mir::verify(&f).unwrap();
        }
        // msr tpidr, x0: unmasked direct store of the loaded value.
        let words = [0xD51B_D040, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let mut next = 0u32;
        let mut load_val = None;
        for ins in &f.blocks[0].instrs {
            if matches!(ins, Instr::LoadReg(0)) {
                load_val = Some(Value(next));
            }
            if ins.is_producer() {
                next += 1;
            }
        }
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(35, v) if Some(*v) == load_val)),
            "msr tpidr must store the x0 load unmasked"
        );
        skyward_mir::verify(&f).unwrap();
        // msr nzcv, xzr: X(31) is literal 0, no register load.
        let words = [0xD51B_421F, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(
            !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(_))),
            "msr from xzr must not load a register"
        );
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == skyward_mir::REG_NZCV)));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn clrex_clears_excl_addr() {
        // clrex: StoreReg(REG_EXCL_ADDR=34, ~0) (lifter.py:325-326).
        let words = [0xD503_305F, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let mut next = 0u32;
        let mut max_val = None;
        for ins in &f.blocks[0].instrs {
            if matches!(ins, Instr::Const(u64::MAX, 8)) {
                max_val = Some(Value(next));
            }
            if ins.is_producer() {
                next += 1;
            }
        }
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(34, v) if Some(*v) == max_val)),
            "clrex must store ~0 to excl_addr"
        );
        assert!(helper_symbols(&f).is_empty(), "clrex must not call a helper");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn barrier_fences() {
        // Non-CLREX barriers (crn==3, op1==3, rt==31, op2!=2):
        // ffi_fence() (lifter.py:327). DSB-ish op2=4 and ISB-ish
        // op2=6 words both take this path.
        for word in [0xD503_3F9Fu32, 0xD503_3FDF] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            assert_eq!(helper_symbols(&f), ["ffi_fence"], "word {word:#010x}");
            assert!(
                !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(34, _))),
                "word {word:#010x} must not clear excl_addr"
            );
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn dc_zva_stores_64_zero_bytes() {
        // dc zva, x0: 8x MemStore{8} of 0 at (x0 & ~63) + 8*i
        // (lifter.py:330-331 memset shape).
        let words = [0xD50B_7420, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let stores: Vec<&Instr> =
            f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::MemStore { width: 8, .. })).collect();
        assert_eq!(stores.len(), 8, "dc zva must emit 8 eight-byte stores");
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(0))));
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == !63u64)),
            "dc zva must align down with ~63"
        );
        for off in [8u64, 16, 24, 32, 40, 48, 56] {
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == off)),
                "dc zva must step by {off}"
            );
        }
        // Every store value is the Const(0) definition.
        let mut next = 0u32;
        let mut zero_vals: Vec<Value> = Vec::new();
        for ins in &f.blocks[0].instrs {
            if matches!(ins, Instr::Const(0, 8)) {
                zero_vals.push(Value(next));
            }
            if ins.is_producer() {
                next += 1;
            }
        }
        for s in &stores {
            if let Instr::MemStore { val, .. } = s {
                assert!(zero_vals.contains(val), "dc zva store value must be a zero const");
            }
        }
        skyward_mir::verify(&f).unwrap();

        // dc zva, xzr: X(31) is 0 (no register load), still 8 stores.
        let words = [0xD50B_743F, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert_eq!(f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::MemStore { width: 8, .. })).count(), 8);
        assert!(
            !f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadReg(_))),
            "dc zva xzr must not load a register"
        );
        skyward_mir::verify(&f).unwrap();

        // Other SYS (op0==1, not the DC ZVA key) is a nop
        // (lifter.py:332), with L=0 or L=1.
        for word in [0xD50B_7100u32, 0xD52B_7420] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            assert!(
                f.blocks[0].instrs.iter().all(|i| !matches!(i, Instr::MemStore { .. })),
                "word {word:#010x} (other SYS) must be a nop"
            );
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn svc_calls_rt_svc() {
        // svc #imm: CallHelper rt_svc(imm32, pc) (lifter.py:308-309;
        // sig seeded Phase 1: [CpuPtr, I32, I64] -> Void).
        for (word, imm) in [(0xD400_0001u32, 0u64), (0xD402_4681, 0x1234)] {
            let words = [word, RET];
            let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
            let f = lower_function(&cfg, &words, BASE).unwrap_or_else(|e| panic!("word {word:#010x}: {e:?}"));
            let calls: Vec<&Vec<Value>> = f.blocks[0]
                .instrs
                .iter()
                .filter_map(|i| match i {
                    Instr::CallHelper { symbol, args } if symbol == "rt_svc" => Some(args),
                    _ => None,
                })
                .collect();
            assert_eq!(calls.len(), 1, "word {word:#010x} must call rt_svc once");
            assert_eq!(calls[0].len(), 2, "rt_svc takes (imm, pc) explicit args");
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 4) if *v == imm)),
                "word {word:#010x} must materialize imm32 {imm}"
            );
            assert!(
                f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::Const(v, 8) if *v == BASE)),
                "word {word:#010x} must pass pc"
            );
            skyward_mir::verify(&f).unwrap();
        }
    }

    #[test]
    fn fmov_lane_accesses_are_lane_mir() {
        // fmov s0, w1: GP lane store into v0 (no shim call)
        let words = [0x1E27_0020, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(helper_symbols(&f).is_empty(), "fmov s0,w1 must not call a helper");
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreV(0, _))));
        skyward_mir::verify(&f).unwrap();

        // fmov w0, s1: lane load from v1
        let words = [0x1E26_0020, RET];
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::LoadLane { reg: 1, offset: 0, width: 4 })));
        skyward_mir::verify(&f).unwrap();
    }

    // Task 10: a `br` whose pc is in `cfg.jump_tables` lowers to a
    // `Switch` over the in-function targets (pc stored first, the
    // Indirect shape); without a table it stays `Indirect` and lift
    // demotes the function (IndirectBr census).
    #[test]
    fn br_with_jump_table_lowers_switch() {
        // cmp w1,#2; b.hi +0x18; adr x10,table; ldrsw x9,[x10,w1,uxtw#2];
        // add x9,x9,x10; br x9   (fallthrough-fixture words, BASE=0x1000)
        let words = [
            0x7100_083F,
            0x5400_00A8,
            0x1000_00AA,
            0xB8A1_5949,
            0x8B0A_0129,
            0xD61F_0120,
            RET,
            0xC,
            0x10,
            0x14,
            RET,
            RET,
            RET,
        ];
        let mut cfg = cfg_fn(
            &words,
            &[
                (BASE, &[BASE, BASE + 4]),
                (BASE + 8, &[BASE + 8, BASE + 12, BASE + 16, BASE + 20]),
                (BASE + 0x18, &[BASE + 0x18]),
                (BASE + 0x28, &[BASE + 0x28]),
                (BASE + 0x2c, &[BASE + 0x2c]),
                (BASE + 0x30, &[BASE + 0x30]),
            ],
        );
        cfg.jump_tables.insert(BASE + 0x14, BTreeSet::from([BASE + 0x28, BASE + 0x2c, BASE + 0x30]));
        let f = lower_function(&cfg, &words, BASE).unwrap();
        let sw = f
            .blocks
            .iter()
            .find(|b| matches!(b.terminator, Terminator::Switch(..)))
            .expect("resolved br must lower to Switch");
        match &sw.terminator {
            Terminator::Switch(tv, map) => {
                // old generator all_labels: a function with a table switches over every block.
                let expect: std::collections::BTreeMap<u64, u64> = cfg.blocks.keys().map(|&a| (a, a)).collect();
                assert_eq!(*map, expect);
                assert!(
                    sw.instrs.iter().any(|i| matches!(i, Instr::StoreReg(REG_PC, v) if v == tv)),
                    "pc must be stored before the Switch (default dispatch)"
                );
            }
            other => panic!("resolved br must lower to Switch, got {other:?}"),
        }
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn unresolved_br_in_function_with_table_switches_all_blocks() {
        // A function with any jump table has the old generator's all_labels: an unresolved br becomes a Switch over every
        // block (so an in-function target is reached), not Indirect.
        let words = [0xD61F_0120, RET]; // br x9; ret
        let mut cfg = cfg_fn(&words, &[(BASE, &[BASE]), (BASE + 4, &[BASE + 4])]);
        cfg.jump_tables.insert(BASE + 0x20, BTreeSet::from([BASE + 4]));
        let f = lower_function(&cfg, &words, BASE).unwrap();
        match &f.blocks[0].terminator {
            Terminator::Switch(_, map) => {
                let expect: std::collections::BTreeMap<u64, u64> = cfg.blocks.keys().map(|&a| (a, a)).collect();
                assert_eq!(*map, expect);
            }
            other => panic!("expected Switch over all blocks, got {other:?}"),
        }
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn br_without_jump_table_stays_indirect() {
        let words = [0xD61F_0120, RET]; // br x9; ret
        let cfg = cfg_fn(&words, &[(BASE, &[BASE, BASE + 4])]);
        let f = lower_function(&cfg, &words, BASE).unwrap();
        assert!(matches!(f.blocks[0].terminator, Terminator::Indirect(_)));
        skyward_mir::verify(&f).unwrap();
    }
}
