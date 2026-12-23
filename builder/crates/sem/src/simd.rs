//! FP/SIMD/CRC lowering (Task 6): mirrors `tools/simd_c.py` method
//! by method. Emissions that are calls to the `runtime/simd.h`
//! helpers become `Instr::CallHelper` `ffi_*` shim calls with the
//! emitted argument order (`CpuPtr` implicit, supplied by the LLVM
//! writer); macro/vector-expression emissions become the
//! whole-instruction `ffi_*` wrappers declared in
//! `runtime/simd_ffi.h`; bare lane/register accesses (`VS*` views,
//! `c->v[d] = ...`, `set_reg` of a lane) become explicit
//! `LoadLane`/`StoreLane`/`LoadV`/`StoreV` MIR ops. SIMD load/store
//! (literal/pair/reg) is MIR-native via `MemLoad`/`MemStore` +
//! lane ops; structure forms with `selem > 1` (and single-structure)
//! call the `ffi_sl_*` helpers with the effective address as an
//! ordinary MIR value. Acceptance was already gated by `skyward_a64`
//! (`simd_dp_accepts`/`simd_ldst_accepts` parity); the guards below
//! mirror simd_c.py's `raise Unsupported` sites defensively and
//! yield `Err(Unsupported)` (C fallback) if ever hit.
//!
//! FOP_*/LOP_* numeric values are the enum order in
//! `runtime/simd.h:55-56` (FOP) and `:451-466` (LOP, `LOP_U = 256`),
//! verified against the headers at authoring time.

use super::*;

const FOP_ADD: i64 = 0;
const FOP_SUB: i64 = 1;
const FOP_MUL: i64 = 2;
const FOP_MULX: i64 = 3;
const FOP_NMUL: i64 = 4;
const FOP_DIV: i64 = 5;
const FOP_ABD: i64 = 6;
const FOP_SQRT: i64 = 7;
const FOP_RECPS: i64 = 9;
const FOP_RSQRTS: i64 = 10;
const FOP_MAX: i64 = 11;
const FOP_MIN: i64 = 12;
const FOP_MAXNM: i64 = 13;
const FOP_MINNM: i64 = 14;

const LOP_SQADD: i64 = 0;
const LOP_UQADD: i64 = 1;
const LOP_SQSUB: i64 = 2;
const LOP_UQSUB: i64 = 3;
const LOP_SUQADD: i64 = 4;
const LOP_USQADD: i64 = 5;
const LOP_SHL: i64 = 6;
const LOP_RSHL: i64 = 7;
const LOP_QSHL: i64 = 8;
const LOP_QRSHL: i64 = 9;
const LOP_QSHLI: i64 = 11;
const LOP_QSHLUI: i64 = 12;
const LOP_RSHRI: i64 = 14;
const LOP_RSRAI: i64 = 16;
const LOP_SRI: i64 = 17;
const LOP_SLI: i64 = 18;
const LOP_SQDMULH: i64 = 19;
const LOP_SQRDMULH: i64 = 20;
const LOP_PMUL: i64 = 21;
const LOP_SQABS: i64 = 22;
const LOP_SQNEG: i64 = 23;
const LOP_CLS: i64 = 26;
const LOP_CLZ: i64 = 27;
const LOP_CNT: i64 = 28;
const LOP_RBIT: i64 = 29;
const LOP_URECPE: i64 = 30;
const LOP_URSQRTE: i64 = 31;
const LOP_HADD: i64 = 32;
const LOP_RHADD: i64 = 33;
const LOP_HSUB: i64 = 34;
const LOP_ADDL: i64 = 37;
const LOP_SUBL: i64 = 38;
const LOP_ABDL: i64 = 39;
const LOP_ABAL: i64 = 40;
const LOP_MLAL: i64 = 41;
const LOP_MLSL: i64 = 42;
const LOP_MULL: i64 = 43;
const LOP_ADDW: i64 = 44;
const LOP_SUBW: i64 = 45;
const LOP_SQDMULL: i64 = 46;
const LOP_SQDMLAL: i64 = 47;
const LOP_SQDMLSL: i64 = 48;
const LOP_PMULL: i64 = 49;
const LOP_SHLL: i64 = 50;
const LOP_XTN: i64 = 51;
const LOP_SQXTN: i64 = 52;
const LOP_UQXTN: i64 = 53;
const LOP_SQXTUN: i64 = 54;
const LOP_SHRN: i64 = 55;
const LOP_RSHRN: i64 = 56;
const LOP_QSHRN: i64 = 57;
const LOP_QRSHRN: i64 = 58;
const LOP_QSHRUN: i64 = 59;
const LOP_QRSHRUN: i64 = 60;
const LOP_ADDHN: i64 = 61;
const LOP_RADDHN: i64 = 62;
const LOP_SUBHN: i64 = 63;
const LOP_RSUBHN: i64 = 64;
const LOP_SHLLI: i64 = 65;
const LOP_U: i64 = 256;

fn lop(name: i64, u: bool) -> i64 {
    name + if u { LOP_U } else { 0 }
}

fn vfp_expand_imm(imm8: u64, n: u32) -> u64 {
    // simd_c.py:81-88
    let e: u32 = if n == 32 { 8 } else { 11 };
    let f = n - e - 1;
    let sign = imm8 >> 7;
    let b6 = (imm8 >> 6) & 1;
    let exp = ((b6 ^ 1) << (e - 1)) | (if b6 != 0 { ((1u64 << (e - 3)) - 1) << 2 } else { 0 }) | ((imm8 >> 4) & 3);
    let frac = (imm8 & 15) << (f - 4);
    (sign << (n - 1)) | (exp << f) | frac
}

fn simd_expand_imm(op: u32, cmode: u32, imm8: u64) -> u64 {
    // simd_c.py:91-121
    let c = cmode >> 1;
    match c {
        0 => (imm8 << 32) | imm8,
        1 => ((imm8 << 8) << 32) | (imm8 << 8),
        2 => ((imm8 << 16) << 32) | (imm8 << 16),
        3 => ((imm8 << 24) << 32) | (imm8 << 24),
        4 => (0..4).map(|i| imm8 << (16 * i)).sum(),
        5 => (0..4).map(|i| (imm8 << 8) << (16 * i)).sum(),
        6 => {
            let v = if cmode & 1 == 0 { (imm8 << 8) | 0xFF } else { (imm8 << 16) | 0xFFFF };
            (v << 32) | v
        }
        _ => {
            if cmode & 1 == 0 && op == 0 {
                (0..8).map(|i| imm8 << (8 * i)).sum()
            } else if cmode & 1 == 0 {
                let mut imm = 0u64;
                for i in 0..8 {
                    if (imm8 >> i) & 1 != 0 {
                        imm |= 0xFFu64 << (8 * i);
                    }
                }
                imm
            } else if op == 0 {
                let v = vfp_expand_imm(imm8, 32);
                (v << 32) | v
            } else {
                vfp_expand_imm(imm8, 64)
            }
        }
    }
}

impl Lowerer<'_> {
    fn ic(&mut self, v: i64) -> Value {
        self.const_w(v as u64, 4)
    }

    fn ffi(&mut self, symbol: &str, args: Vec<Value>) -> Value {
        self.def(Instr::CallHelper { symbol: symbol.to_string(), args })
    }

    fn load_lane(&mut self, reg: u8, offset: u8, width: u8) -> Value {
        self.def(Instr::LoadLane { reg, offset, width })
    }

    fn store_lane(&mut self, reg: u8, offset: u8, width: u8, val: Value) {
        self.push(Instr::StoreLane { reg, offset, width, val });
    }

    fn store_v(&mut self, reg: u8, val: Value) {
        self.push(Instr::StoreV(reg, val));
    }

    fn add_const(&mut self, v: Value, off: i64) -> Value {
        if off == 0 {
            v
        } else {
            let c = self.const_(off as u64);
            self.binop(BinKind::Add, 8, v, c)
        }
    }

    /// `gen(...)` (simd_c.py:44-46) via ffi_sl_gen.
    #[allow(clippy::too_many_arguments)]
    fn ffi_gen(
        &mut self,
        op: i64,
        sz: i64,
        ne: i64,
        d: u8,
        szd: i64,
        offd: i64,
        keep: i64,
        n: u8,
        szn: i64,
        offn: i64,
        m: i64,
        szm: i64,
        offm: i64,
        bidx: i64,
        bimm: u64,
    ) {
        let args = vec![
            self.ic(op),
            self.ic(sz),
            self.ic(ne),
            self.ic(d as i64),
            self.ic(szd),
            self.ic(offd),
            self.ic(keep),
            self.ic(n as i64),
            self.ic(szn),
            self.ic(offn),
            self.ic(m),
            self.ic(szm),
            self.ic(offm),
            self.ic(bidx),
            self.const_(bimm),
        ];
        self.ffi("ffi_sl_gen", args);
    }

    /// `same(...)` (simd_c.py:49-51): all operands the same size.
    #[expect(
        clippy::too_many_arguments,
        reason = "instruction fields straight from the encoding, as simd_c.py took them"
    )]
    fn ffi_same(&mut self, op: i64, sz: i64, ne: i64, d: u8, n: u8, m: i64, bimm: u64, bidx: i64) {
        self.ffi_gen(op, sz, ne, d, sz, 0, 0, n, sz, 0, m, sz, 0, bidx, bimm);
    }

    fn lanes(q: i64, sz: i64) -> i64 {
        (8 << q) >> sz
    }

    // ------------------------------------------------------------ CRC
    pub(crate) fn crc(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        // SimdC.crc (simd_c.py:1149-1155): set_reg(0, rd, CRC32(W(rn), val, 1<<sz)).
        let w = d.word;
        let sz = bits(w, 10, 2) as i64;
        let cbit = bits(w, 12, 1);
        let acc0 = self.operand(d.rn, false);
        let acc = self.z32(acc0);
        let v0 = self.operand(d.rm, false);
        let v = if sz == 3 { v0 } else { self.z32(v0) };
        let nb = self.ic(1i64 << sz);
        let r = self.ffi(if cbit == 1 { "ffi_simd_crc32c" } else { "ffi_simd_crc32" }, vec![acc, v, nb]);
        self.set_reg(d.rd, false, r);
        Ok(())
    }

    // ------------------------------------------------------------ top level
    pub(crate) fn simd_dp(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        let w = d.word;
        // SIMD load/store class (a64 dispatch op0&0101==0100, V=1).
        if bits(w, 25, 4) & 0b0101 == 0b0100 {
            return self.simd_ldst(d);
        }
        self.fp_simd_dp(w)
    }

    fn fp_simd_dp(&mut self, w: u32) -> Result<(), Unsupported> {
        // SimdC.dp (simd_c.py:129-199), dispatch order preserved.
        let op0 = bits(w, 28, 4);
        let op1 = bits(w, 23, 2);
        let op2 = bits(w, 19, 4);
        let op3 = bits(w, 10, 9);
        if op0 == 0b0100 && op1 & 2 == 0 && op2 & 7 == 5 && op3 & 0b110000011 == 0b10 {
            return self.crypto_aes(w);
        }
        if op0 == 0b0101 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 0 {
            return self.crypto_sha3(w);
        }
        if op0 == 0b0101 && op1 & 2 == 0 && op2 & 7 == 5 && op3 & 0b110000011 == 0b10 {
            return self.crypto_sha2(w);
        }
        if op0 & 0b1101 == 0b0101 {
            // AdvSIMD scalar
            if op1 == 0 && op2 & 0b1100 == 0 && op3 & 0b000100001 == 1 {
                return self.scalar_copy(w);
            }
            if op1 & 2 == 0 && op2 & 7 == 4 && op3 & 0b110000011 == 0b10 {
                return self.misc2(w, true);
            }
            if op1 & 2 == 0 && op2 & 7 == 6 && op3 & 0b110000011 == 0b10 {
                return self.scalar_pairwise(w);
            }
            if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 3 == 0 {
                return self.three_diff(w, true);
            }
            if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 1 != 0 {
                return self.three_same(w, true);
            }
            if op1 == 2 && op3 & 1 != 0 {
                return self.shift_imm(w, true);
            }
            if op1 & 2 != 0 && op3 & 1 == 0 {
                return self.indexed(w, true);
            }
            return Err(Unsupported(w));
        }
        if op0 & 0b1011 == 0 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 0 {
            return self.tbl(w);
        }
        if op0 & 0b1011 == 0 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100011 == 2 {
            return self.permute(w);
        }
        if op0 & 0b1011 == 0b0010 && op1 & 2 == 0 && op2 & 4 == 0 && op3 & 0b000100001 == 0 {
            return self.ext(w);
        }
        if op0 & 0b1001 == 0 {
            // AdvSIMD vector
            if op1 == 0 && op2 & 0b1100 == 0 && op3 & 0b000100001 == 1 {
                return self.copy(w);
            }
            if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 1 != 0 {
                return self.three_same(w, false);
            }
            if op1 & 2 == 0 && op2 & 4 != 0 && op3 & 3 == 0 {
                return self.three_diff(w, false);
            }
            if op1 & 2 == 0 && op2 & 7 == 4 && op3 & 0b110000011 == 0b10 {
                return self.misc2(w, false);
            }
            if op1 & 2 == 0 && op2 & 7 == 6 && op3 & 0b110000011 == 0b10 {
                return self.across(w);
            }
            if op1 == 2 && op2 == 0 && op3 & 1 != 0 {
                return self.modimm(w);
            }
            if op1 == 2 && op2 != 0 && op3 & 1 != 0 {
                return self.shift_imm(w, false);
            }
            if op1 & 2 != 0 && op3 & 1 == 0 {
                return self.indexed(w, false);
            }
            return Err(Unsupported(w));
        }
        if op0 & 0b0101 == 0b0001 {
            // Scalar FP (simd_c.py:177-198)
            if bits(w, 29, 1) == 1 || (bits(w, 31, 1) == 1 && (op1 & 2 != 0 || (op2 & 4 != 0 && op3 & 0b111111 != 0))) {
                return Err(Unsupported(w));
            }
            if op1 & 2 != 0 {
                return self.fp_dp3(w);
            }
            if op2 & 4 == 0 {
                return self.fp_fixed(w);
            }
            if op3 & 0b111111 == 0 {
                return self.fp_int(w);
            }
            if op3 & 0b11111 == 0b10000 {
                return self.fp_dp1(w);
            }
            if op3 & 0b1111 == 0b1000 {
                return self.fp_cmp(w);
            }
            if op3 & 0b111 == 0b100 {
                return self.fp_imm(w);
            }
            if op3 & 3 == 1 {
                return self.fp_ccmp(w);
            }
            if op3 & 3 == 2 {
                return self.fp_dp2(w);
            }
            if op3 & 3 == 3 {
                return self.fp_csel(w);
            }
            return Err(Unsupported(w));
        }
        Err(Unsupported(w))
    }

    // ------------------------------------------------------------ crypto
    fn crypto_aes(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:203-209
        if bits(w, 22, 2) != 0 {
            return Err(Unsupported(w));
        }
        let opc = bits(w, 12, 5);
        if !(4..=7).contains(&opc) {
            return Err(Unsupported(w));
        }
        let d = bits(w, 0, 5) as u8;
        let n = bits(w, 5, 5) as u8;
        let args = vec![self.ic((opc - 4) as i64), self.ic(d as i64), self.ic(n as i64)];
        self.ffi("ffi_sv_aes", args);
        Ok(())
    }

    fn crypto_sha3(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:211-223
        if bits(w, 22, 2) != 0 {
            return Err(Unsupported(w));
        }
        let opc = bits(w, 12, 3);
        let (d, n, m) = (bits(w, 0, 5) as u8, bits(w, 5, 5) as u8, bits(w, 16, 5) as u8);
        match opc {
            0..=2 => {
                let a = vec![self.ic(opc as i64), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi("ffi_sv_sha1hash", a);
            }
            3 => {
                let a = vec![self.ic(0), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi("ffi_sv_sha_misc", a);
            }
            4 | 5 => {
                let a = vec![
                    self.ic(if opc == 4 { 1 } else { 0 }),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(m as i64),
                ];
                self.ffi("ffi_sv_sha256hash", a);
            }
            6 => {
                let a = vec![self.ic(3), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi("ffi_sv_sha_misc", a);
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn crypto_sha2(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:225-232
        if bits(w, 22, 2) != 0 {
            return Err(Unsupported(w));
        }
        let opc = bits(w, 12, 5);
        let op = match opc {
            0 => 4,
            1 => 1,
            2 => 2,
            _ => return Err(Unsupported(w)),
        };
        let (d, n) = (bits(w, 0, 5) as u8, bits(w, 5, 5) as u8);
        let a = vec![self.ic(op), self.ic(d as i64), self.ic(n as i64), self.ic(0)];
        self.ffi("ffi_sv_sha_misc", a);
        Ok(())
    }

    // ------------------------------------------------------------ copy
    fn imm5(w: u32) -> Result<(i64, i64), Unsupported> {
        // SimdC._imm5 (simd_c.py:236-241)
        let imm5 = bits(w, 16, 5);
        if imm5 & 15 == 0 {
            return Err(Unsupported(w));
        }
        let sz = imm5.trailing_zeros() as i64;
        Ok((sz, (imm5 >> (sz + 1)) as i64))
    }

    fn scalar_copy(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:243-250: c->v[d] = lane(sz, idx, n)
        if bits(w, 29, 1) == 1 || bits(w, 11, 4) != 0 {
            return Err(Unsupported(w));
        }
        let (sz, idx) = Self::imm5(w)?;
        if sz > 3 {
            return Err(Unsupported(w));
        }
        let (d, n) = (bits(w, 0, 5) as u8, bits(w, 5, 5) as u8);
        let v = self.load_lane(n, (idx << sz) as u8, (1u32 << sz) as u8);
        self.store_v(d, v);
        Ok(())
    }

    fn copy(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:252-286
        let q = bits(w, 30, 1) as i64;
        let op = bits(w, 29, 1);
        let imm4 = bits(w, 11, 4);
        let (d, n) = (bits(w, 0, 5) as u8, bits(w, 5, 5) as u8);
        let (sz, idx) = Self::imm5(w)?;
        if sz > 3 {
            return Err(Unsupported(w));
        }
        let esz = (1u32 << sz) as u8;
        if op == 1 {
            // INS (element)
            if q == 0 {
                return Err(Unsupported(w));
            }
            let idx2 = (imm4 >> sz) as i64;
            let v = self.load_lane(n, (idx2 << sz) as u8, esz);
            self.store_lane(d, (idx << sz) as u8, esz, v);
            return Ok(());
        }
        match imm4 {
            0 => {
                // DUP (element)
                if sz == 3 && q == 0 {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(sz), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(idx)];
                self.ffi("ffi_dup_elem", a);
            }
            1 => {
                // DUP (general)
                if sz == 3 && q == 0 {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(sz), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_dup_gp", a);
            }
            3 => {
                // INS (general)
                if q == 0 {
                    return Err(Unsupported(w));
                }
                let v = self.operand(n, false);
                self.store_lane(d, (idx << sz) as u8, esz, v);
            }
            5 => {
                // SMOV: sign-extended lane to GP (set_reg(Q, ...))
                if sz >= 2 + q {
                    return Err(Unsupported(w));
                }
                let v = self.load_lane(n, (idx << sz) as u8, esz);
                let sv = self.sext_from(v, esz);
                let r = if q == 0 { self.z32(sv) } else { sv };
                self.set_reg(d, false, r);
            }
            7 => {
                // UMOV
                if (q == 1 && sz != 3) || (q == 0 && sz == 3) {
                    return Err(Unsupported(w));
                }
                let v = self.load_lane(n, (idx << sz) as u8, esz);
                let r = if q == 0 { self.z32(v) } else { v };
                self.set_reg(d, false, r);
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn permute(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:288-307
        let q = bits(w, 30, 1) as i64;
        let sz = bits(w, 22, 2) as i64;
        let m = bits(w, 16, 5) as u8;
        let opc = bits(w, 12, 3) as i64;
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if opc == 0 || opc == 4 || (sz == 3 && q == 0) {
            return Err(Unsupported(w));
        }
        let a = vec![self.ic(sz), self.ic(opc), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
        self.ffi("ffi_permute", a);
        Ok(())
    }

    fn ext(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:309-317
        let q = bits(w, 30, 1) as i64;
        let m = bits(w, 16, 5) as u8;
        let imm4 = bits(w, 11, 4) as i64;
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if bits(w, 22, 2) != 0 || (q == 0 && imm4 >= 8) {
            return Err(Unsupported(w));
        }
        let a = vec![self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64), self.ic(imm4)];
        self.ffi("ffi_ext", a);
        Ok(())
    }

    fn tbl(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:319-323
        if bits(w, 22, 2) != 0 {
            return Err(Unsupported(w));
        }
        let q = bits(w, 30, 1) as i64;
        let m = bits(w, 16, 5) as u8;
        let ln = bits(w, 13, 2) as i64;
        let op = bits(w, 12, 1) as i64;
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let a = vec![self.ic(q), self.ic(ln), self.ic(op), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
        self.ffi("ffi_sv_tbl", a);
        Ok(())
    }
}

impl Lowerer<'_> {
    fn three_same(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:327-399
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2) as i64;
        let m = bits(w, 16, 5) as u8;
        let opc = bits(w, 11, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if opc >= 0b11000 {
            return self.three_same_fp(w, scalar);
        }
        if scalar {
            return self.three_same_scalar(w, u, sz, opc, d, n, m);
        }
        if sz == 3 && q == 0 && opc != 3 {
            return Err(Unsupported(w));
        }
        if matches!(opc, 0 | 2 | 4 | 12 | 13 | 14 | 15) && sz == 3 {
            return Err(Unsupported(w));
        }
        let ne = Self::lanes(q, sz);
        let ub = u == 1;
        let same = |s: &mut Self, op: i64| s.ffi_same(op, sz, ne, d, n, m as i64, 0, -1);
        let tsi = |s: &mut Self, o: i64| {
            let a = vec![s.ic(u as i64), s.ic(sz), s.ic(o), s.ic(q), s.ic(d as i64), s.ic(n as i64), s.ic(m as i64)];
            s.ffi("ffi_three_same_int", a);
        };
        match opc {
            0 => same(self, lop(LOP_HADD, ub)),
            1 => tsi(self, 1),
            2 => same(self, lop(LOP_RHADD, ub)),
            3 => {
                let a = vec![
                    self.ic(u as i64),
                    self.ic(sz),
                    self.ic(q),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(m as i64),
                ];
                self.ffi("ffi_logic3", a);
            }
            4 => same(self, lop(LOP_HSUB, ub)),
            5 => tsi(self, 5),
            6 => tsi(self, 6),
            7 => tsi(self, 7),
            8..=11 => {
                let base = [LOP_SHL, LOP_QSHL, LOP_RSHL, LOP_QRSHL][(opc - 8) as usize];
                same(self, lop(base, ub))
            }
            12 => tsi(self, 12),
            13 => tsi(self, 13),
            14 => tsi(self, 14),
            15 => tsi(self, 15),
            16 => tsi(self, 16),
            17 => tsi(self, 17),
            18 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                tsi(self, 18)
            }
            19 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                if ub {
                    if sz != 0 {
                        return Err(Unsupported(w));
                    }
                    same(self, lop(LOP_PMUL, false))
                } else {
                    tsi(self, 19)
                }
            }
            20 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                tsi(self, 20)
            }
            21 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                tsi(self, 21)
            }
            22 => {
                if sz != 1 && sz != 2 {
                    return Err(Unsupported(w));
                }
                same(self, lop(if ub { LOP_SQRDMULH } else { LOP_SQDMULH }, false))
            }
            23 => {
                if ub {
                    return Err(Unsupported(w));
                }
                tsi(self, 23)
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "instruction fields straight from the encoding, as simd_c.py took them"
    )]
    fn three_same_scalar(&mut self, w: u32, u: u32, sz: i64, opc: u32, d: u8, n: u8, m: u8) -> Result<(), Unsupported> {
        // simd_c.py:411-435
        let ub = u == 1;
        match opc {
            1 => self.ffi_same(lop(if ub { LOP_UQADD } else { LOP_SQADD }, false), sz, 1, d, n, m as i64, 0, -1),
            5 => self.ffi_same(lop(if ub { LOP_UQSUB } else { LOP_SQSUB }, false), sz, 1, d, n, m as i64, 0, -1),
            9 => self.ffi_same(lop(LOP_QSHL, ub), sz, 1, d, n, m as i64, 0, -1),
            11 => self.ffi_same(lop(LOP_QRSHL, ub), sz, 1, d, n, m as i64, 0, -1),
            22 => {
                if sz != 1 && sz != 2 {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(if ub { LOP_SQRDMULH } else { LOP_SQDMULH }, false), sz, 1, d, n, m as i64, 0, -1)
            }
            6 | 7 | 16 | 17 => {
                // simd_c.py:420-421: the scalar cmp64/add64 group
                // requires sz==3 (defense in depth; a64 gate
                // already enforces it today).
                if sz != 3 {
                    return Err(Unsupported(w));
                }
                let a = vec![
                    self.ic(u as i64),
                    self.ic(opc as i64),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(m as i64),
                ];
                self.ffi("ffi_scalar_cmp64", a);
            }
            8 => {
                if sz != 3 {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(LOP_SHL, ub), 3, 1, d, n, m as i64, 0, -1)
            }
            10 => {
                if sz != 3 {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(LOP_RSHL, ub), 3, 1, d, n, m as i64, 0, -1)
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn three_same_fp(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:437-467; FT[sz] picks the s/d wrapper family.
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let a_ = bits(w, 23, 1);
        let sz = bits(w, 22, 1);
        let m = bits(w, 16, 5) as u8;
        let opc = bits(w, 11, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if !scalar && sz != 0 && q == 0 {
            return Err(Unsupported(w));
        }
        let sfx = if sz == 0 { "s" } else { "d" };
        let key = (u, a_, opc);
        // FCMP3 (simd_c.py:78, 444-449)
        let fcmp3: Option<i64> = match key {
            (0, 0, 0b11100) => Some(0),
            (1, 0, 0b11100) => Some(1),
            (1, 1, 0b11100) => Some(2),
            (1, 0, 0b11101) => Some(3),
            (1, 1, 0b11101) => Some(4),
            _ => None,
        };
        if let Some(cop) = fcmp3 {
            if scalar {
                let a = vec![self.ic(cop), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi(&format!("ffi_vcmp_{sfx}_scalar"), a);
            } else {
                let a = vec![self.ic(cop), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi(&format!("ffi_vcmp_{sfx}"), a);
            }
            return Ok(());
        }
        if scalar {
            // simd_c.py:450-455
            let (fop, neg): (i64, i64) = match key {
                (0, 0, 0b11011) => (FOP_MULX, 0),
                (0, 0, 0b11111) => (FOP_RECPS, 1),
                (0, 1, 0b11111) => (FOP_RSQRTS, 1),
                (1, 1, 0b11010) => (FOP_ABD, 0),
                _ => return Err(Unsupported(w)),
            };
            let a = vec![self.ic(fop), self.ic(neg), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
            self.ffi(&format!("ffi_fp3_op_{sfx}"), a);
            return Ok(());
        }
        // FPAIRV (simd_c.py:76-77, 457-459)
        let fpairv: Option<i64> = match key {
            (1, 0, 0b11000) => Some(FOP_MAXNM),
            (1, 1, 0b11000) => Some(FOP_MINNM),
            (1, 0, 0b11010) => Some(FOP_ADD),
            (1, 0, 0b11110) => Some(FOP_MAX),
            (1, 1, 0b11110) => Some(FOP_MIN),
            _ => None,
        };
        if let Some(fop) = fpairv {
            let a = vec![self.ic(fop), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
            self.ffi(&format!("ffi_sv_fop_pair_{sfx}"), a);
            return Ok(());
        }
        if u == 0 && opc == 0b11001 {
            // FMLA/FMLS (simd_c.py:460-461)
            let a = vec![self.ic(a_ as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
            self.ffi(&format!("ffi_sv_fop_madd_{sfx}"), a);
            return Ok(());
        }
        // FOP3 (simd_c.py:70-75, 462-467)
        let fop = match key {
            (0, 0, 0b11000) => FOP_MAXNM,
            (0, 0, 0b11010) => FOP_ADD,
            (0, 0, 0b11011) => FOP_MULX,
            (0, 0, 0b11110) => FOP_MAX,
            (0, 0, 0b11111) => FOP_RECPS,
            (0, 1, 0b11000) => FOP_MINNM,
            (0, 1, 0b11010) => FOP_SUB,
            (0, 1, 0b11110) => FOP_MIN,
            (0, 1, 0b11111) => FOP_RSQRTS,
            (1, 0, 0b11011) => FOP_MUL,
            (1, 0, 0b11111) => FOP_DIV,
            (1, 1, 0b11010) => FOP_ABD,
            _ => return Err(Unsupported(w)),
        };
        let neg = if fop == FOP_RECPS || fop == FOP_RSQRTS { 1 } else { 0 };
        let a = vec![self.ic(fop), self.ic(neg), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
        self.ffi(&format!("ffi_sv_fop_{sfx}"), a);
        Ok(())
    }

    fn three_diff(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:471-502
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2) as i64;
        let m = bits(w, 16, 5) as u8;
        let opc = bits(w, 12, 4);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let ub = u == 1;
        if scalar {
            if ub || !matches!(opc, 9 | 11 | 13) || !matches!(sz, 1 | 2) {
                return Err(Unsupported(w));
            }
            let op = match opc {
                9 => LOP_SQDMLAL,
                11 => LOP_SQDMLSL,
                _ => LOP_SQDMULL,
            };
            self.ffi_gen(op, sz, 1, d, sz + 1, 0, 0, n, sz, 0, m as i64, sz, 0, -1, 0);
            return Ok(());
        }
        if opc == 14 {
            // PMULL (simd_c.py:479-485)
            if ub {
                return Err(Unsupported(w));
            }
            if sz == 3 {
                let a = vec![self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
                self.ffi("ffi_sl_pmull64", a);
                return Ok(());
            }
            if sz != 0 {
                return Err(Unsupported(w));
            }
        }
        if sz == 3 || opc == 15 {
            return Err(Unsupported(w));
        }
        let ne = 8 >> sz;
        let off = q * ne;
        if opc == 4 || opc == 6 {
            // ADDHN/RADDHN/SUBHN/RSUBHN (simd_c.py:490-492)
            let op = [LOP_ADDHN, LOP_RADDHN, LOP_SUBHN, LOP_RSUBHN][((opc == 6) as usize) * 2 + u as usize];
            self.ffi_gen(op, sz, ne, d, sz, off, q, n, sz + 1, 0, m as i64, sz + 1, 0, -1, 0);
            return Ok(());
        }
        if opc == 1 || opc == 3 {
            // ADDW/SUBW wide (simd_c.py:493-495)
            let op = lop(if opc == 1 { LOP_ADDW } else { LOP_SUBW }, ub);
            self.ffi_gen(op, sz, ne, d, sz + 1, 0, 0, n, sz + 1, 0, m as i64, sz, off, -1, 0);
            return Ok(());
        }
        let op = match opc {
            0 => LOP_ADDL,
            2 => LOP_SUBL,
            5 => LOP_ABAL,
            7 => LOP_ABDL,
            8 => LOP_MLAL,
            10 => LOP_MLSL,
            12 => LOP_MULL,
            9 => LOP_SQDMLAL,
            11 => LOP_SQDMLSL,
            13 => LOP_SQDMULL,
            14 => LOP_PMULL,
            _ => return Err(Unsupported(w)),
        };
        let is_sq = matches!(opc, 9 | 11 | 13);
        if is_sq && (ub || !matches!(sz, 1 | 2)) {
            return Err(Unsupported(w));
        }
        self.ffi_gen(lop(op, ub && !is_sq && opc != 14), sz, ne, d, sz + 1, 0, 0, n, sz, off, m as i64, sz, off, -1, 0);
        Ok(())
    }
}

impl Lowerer<'_> {
    fn misc2(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:506-572
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2) as i64;
        let opc = bits(w, 12, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let ub = u == 1;
        if opc >= 0b11000 || opc == 0b10110 || opc == 0b10111 || (0b01100..=0b01111).contains(&opc) {
            return self.misc2_fp(w, scalar);
        }
        if scalar {
            return self.misc2_scalar(w, u, sz, opc, d, n);
        }
        let ne = Self::lanes(q, sz);
        if opc == 0 || (opc == 1 && !ub) {
            // REV64/REV32/REV16 (simd_c.py:514-525)
            let gsz = match (u, opc) {
                (0, 0) => 3,
                (1, 0) => 2,
                (0, 1) => 1,
                _ => return Err(Unsupported(w)),
            };
            if sz >= gsz {
                return Err(Unsupported(w));
            }
            let a = vec![self.ic(gsz), self.ic(sz), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
            self.ffi("ffi_rev", a);
            return Ok(());
        }
        if sz == 3 && q == 0 && !matches!(opc, 0b10010..=0b10100) {
            return Err(Unsupported(w));
        }
        match opc {
            2 | 6 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                let a = vec![
                    self.ic(u as i64),
                    self.ic(if opc == 6 { 1 } else { 0 }),
                    self.ic(q),
                    self.ic(sz),
                    self.ic(d as i64),
                    self.ic(n as i64),
                ];
                self.ffi("ffi_sl_addlp", a);
            }
            3 => {
                let op = if ub { lop(LOP_USQADD, false) } else { lop(LOP_SUQADD, false) };
                self.ffi_same(op, sz, ne, d, n, -1, 0, -1);
            }
            4 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(if ub { LOP_CLZ } else { LOP_CLS }, false), sz, ne, d, n, -1, 0, -1);
            }
            5 => {
                if !ub {
                    if sz != 0 {
                        return Err(Unsupported(w));
                    }
                    self.ffi_same(lop(LOP_CNT, false), 0, ne, d, n, -1, 0, -1);
                } else if sz == 0 {
                    let a = vec![self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi("ffi_not64", a);
                } else if sz == 1 {
                    self.ffi_same(lop(LOP_RBIT, false), 0, Self::lanes(q, 0), d, n, -1, 0, -1);
                } else {
                    return Err(Unsupported(w));
                }
            }
            7 => self.ffi_same(lop(if ub { LOP_SQNEG } else { LOP_SQABS }, false), sz, ne, d, n, -1, 0, -1),
            8 => {
                let kind = if ub { 1 } else { 0 }; // ge / gt
                let a = vec![self.ic(sz), self.ic(kind), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_cmp0_int", a);
            }
            9 => {
                let kind = if ub { 3 } else { 2 }; // le / eq
                let a = vec![self.ic(sz), self.ic(kind), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_cmp0_int", a);
            }
            10 if !ub => {
                let a = vec![
                    self.ic(sz),
                    self.ic(4), // lt
                    self.ic(q),
                    self.ic(d as i64),
                    self.ic(n as i64),
                ];
                self.ffi("ffi_cmp0_int", a);
            }
            11 => {
                let a = vec![self.ic(sz), self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_abs_int", a);
            }
            0b10010 | 0b10100 => {
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                let op = match (opc, u) {
                    (0b10010, 0) => LOP_XTN,
                    (0b10010, 1) => LOP_SQXTUN,
                    (0b10100, 0) => LOP_SQXTN,
                    _ => LOP_UQXTN,
                };
                let ne2 = 8 >> sz;
                self.ffi_gen(op, sz, ne2, d, sz, q * ne2, q, n, sz + 1, 0, -1, 0, 0, -1, 0);
            }
            0b10011 if ub => {
                // SHLL (simd_c.py:567-571)
                if sz == 3 {
                    return Err(Unsupported(w));
                }
                let ne2 = 8 >> sz;
                self.ffi_gen(lop(LOP_SHLL, false), sz, ne2, d, sz + 1, 0, 0, n, sz, q * ne2, -1, 0, 0, -1, 0);
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn misc2_scalar(&mut self, w: u32, u: u32, sz: i64, opc: u32, d: u8, n: u8) -> Result<(), Unsupported> {
        // simd_c.py:574-595
        let ub = u == 1;
        match opc {
            3 => {
                let op = if ub { LOP_USQADD } else { LOP_SUQADD };
                self.ffi_same(op, sz, 1, d, n, -1, 0, -1);
            }
            7 => {
                let op = if ub { LOP_SQNEG } else { LOP_SQABS };
                self.ffi_same(op, sz, 1, d, n, -1, 0, -1);
            }
            0b10010 | 0b10100 => {
                if sz == 3 || (opc == 0b10010 && !ub) {
                    return Err(Unsupported(w));
                }
                let op = match (opc, u) {
                    (0b10010, 1) => LOP_SQXTUN,
                    (0b10100, 0) => LOP_SQXTN,
                    _ => LOP_UQXTN,
                };
                self.ffi_gen(op, sz, 1, d, sz, 0, 0, n, sz + 1, 0, -1, 0, 0, -1, 0);
            }
            8 | 9 | 11 => {
                if sz != 3 {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(u as i64), self.ic(opc as i64), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_scalar_misc64", a);
            }
            10 if !ub => {
                if sz != 3 {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(u as i64), self.ic(opc as i64), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_scalar_misc64", a);
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn misc2_fp(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:597-676
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let a_ = bits(w, 23, 1);
        let sz = bits(w, 22, 1);
        let opc = bits(w, 12, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let ub = u == 1;
        let sfx = if sz == 0 { "s" } else { "d" };
        if opc == 0b10110 || opc == 0b10111 {
            // FCVTN/FCVTL/FCVTXN (simd_c.py:602-615)
            if a_ == 1 {
                return Err(Unsupported(w));
            }
            if opc == 0b10110 && ub {
                if sz == 0 {
                    return Err(Unsupported(w));
                }
                if scalar {
                    let a = vec![self.ic(d as i64), self.ic(n as i64)];
                    self.ffi("ffi_fcvt_d2s_odd", a);
                } else {
                    let a = vec![self.ic(1), self.ic(q), self.ic(1), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi("ffi_sv_fcvtn", a);
                }
                return Ok(());
            }
            if scalar || ub {
                return Err(Unsupported(w));
            }
            if opc == 0b10110 {
                let a = vec![self.ic(sz as i64), self.ic(q), self.ic(0), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_sv_fcvtn", a);
            } else {
                let a = vec![self.ic(sz as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi("ffi_sv_fcvtl", a);
            }
            return Ok(());
        }
        if !scalar && sz != 0 && q == 0 {
            return Err(Unsupported(w));
        }
        if (0b01100..=0b01111).contains(&opc) {
            if a_ == 0 {
                return Err(Unsupported(w));
            }
            if opc == 0b01111 {
                // FABS/FNEG (simd_c.py:622-626)
                if scalar {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_fabs_{sfx}"), a);
                return Ok(());
            }
            // FCMEQ/FCMGE/FCMGT/FACGE/FACGT vs zero (simd_c.py:627-640)
            let (op, swap): (i64, bool) = match (opc, u) {
                (0b01100, 0) => (2, false),
                (0b01100, 1) => (1, false),
                (0b01101, 0) => (0, false),
                (0b01101, 1) => (1, true),
                (0b01110, 0) => (2, true),
                _ => return Err(Unsupported(w)),
            };
            if scalar {
                let a = vec![self.ic(op), self.ic(swap as i64), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_vcmp0_{sfx}_scalar"), a);
            } else {
                let a = vec![self.ic(op), self.ic(swap as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_vcmp0_{sfx}"), a);
            }
            return Ok(());
        }
        if opc == 0b11111 {
            // FSQRT / FRECPSX scalar (simd_c.py:641-650)
            if a_ == 0 {
                return Err(Unsupported(w));
            }
            if ub {
                if scalar {
                    return Err(Unsupported(w));
                }
                let a = vec![
                    self.ic(FOP_SQRT),
                    self.ic(0),
                    self.ic(q),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(n as i64),
                ];
                self.ffi(&format!("ffi_sv_fop_{sfx}"), a);
            } else {
                if !scalar {
                    return Err(Unsupported(w));
                }
                let a = vec![self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_recpx_{sfx}"), a);
            }
            return Ok(());
        }
        if opc == 0b11000 || opc == 0b11001 {
            // FRINT* (simd_c.py:651-658)
            if scalar {
                return Err(Unsupported(w));
            }
            let rm = match (u, a_, opc & 1) {
                (0, 0, 0) => 0,
                (0, 0, 1) => 2,
                (0, 1, 0) => 1,
                (0, 1, 1) => 3,
                (1, 0, 0) => 4,
                (1, 0, 1) => 5,
                (1, 1, 1) => 6,
                _ => return Err(Unsupported(w)),
            };
            let a = vec![self.ic(rm), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
            self.ffi(&format!("ffi_vfrint_{sfx}"), a);
            return Ok(());
        }
        if opc == 0b11010 || opc == 0b11011 || (opc == 0b11100 && a_ == 0) {
            // FCVT[NPMZA][SU] (simd_c.py:659-663)
            let rm = match (opc, a_) {
                (0b11010, 0) => 0,
                (0b11010, 1) => 1,
                (0b11011, 0) => 2,
                (0b11011, 1) => 3,
                (0b11100, 0) => 4,
                _ => return Err(Unsupported(w)),
            };
            if scalar {
                let ib = 32i64 << sz;
                let cast32 = if sz == 0 { 1 } else { 0 };
                let a = vec![
                    self.ic(rm),
                    self.ic(0),
                    self.ic(ib),
                    self.ic(u as i64),
                    self.ic(cast32),
                    self.ic(d as i64),
                    self.ic(n as i64),
                ];
                self.ffi(&format!("ffi_toint_{sfx}_v"), a);
            } else {
                let a =
                    vec![self.ic(rm), self.ic(0), self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_vtoint_{sfx}"), a);
            }
            return Ok(());
        }
        if opc == 0b11100 {
            // URECPE/URSQRTE (simd_c.py:664-667)
            if scalar || sz != 0 {
                return Err(Unsupported(w));
            }
            self.ffi_same(lop(if ub { LOP_URSQRTE } else { LOP_URECPE }, false), 2, Self::lanes(q, 2), d, n, -1, 0, -1);
            return Ok(());
        }
        if opc == 0b11101 {
            // SCVTF/UCVTF or FRECPE/FRSQRTE (simd_c.py:668-675)
            if a_ == 0 {
                if scalar {
                    let ib = 32i64 << sz;
                    let a = vec![self.ic(ib), self.ic(u as i64), self.ic(0), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi(&format!("ffi_fromint_{sfx}_v"), a);
                } else {
                    let a = vec![self.ic(0), self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi(&format!("ffi_vfromint_{sfx}"), a);
                }
            } else if scalar {
                let name = if ub { format!("ffi_rsqrte_{sfx}") } else { format!("ffi_recpe_{sfx}") };
                let a = vec![self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&name, a);
            } else {
                let name = if ub { format!("ffi_vrsqrte_{sfx}") } else { format!("ffi_vrecpe_{sfx}") };
                let a = vec![self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&name, a);
            }
            return Ok(());
        }
        Err(Unsupported(w))
    }

    fn across(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:680-693
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2) as i64;
        let opc = bits(w, 12, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if opc == 0b01100 || opc == 0b01111 {
            if u == 0 {
                return Err(Unsupported(w));
            }
            if q == 0 || sz & 1 != 0 {
                return Err(Unsupported(w));
            }
            let fop = match (opc, sz >> 1) {
                (0b01100, 0) => FOP_MAXNM,
                (0b01100, 1) => FOP_MINNM,
                (0b01111, 0) => FOP_MAX,
                _ => FOP_MIN,
            };
            let a = vec![self.ic(fop), self.ic(d as i64), self.ic(n as i64)];
            self.ffi("ffi_sv_fred_s", a);
            return Ok(());
        }
        let op = match opc {
            0b00011 => 1,
            0b01010 => 2,
            0b11010 => 3,
            0b11011 => 0,
            _ => return Err(Unsupported(w)),
        };
        if (op == 0 && u == 1) || sz == 3 || (sz == 2 && q == 0) {
            return Err(Unsupported(w));
        }
        let a = vec![self.ic(op), self.ic(u as i64), self.ic(q), self.ic(sz), self.ic(d as i64), self.ic(n as i64)];
        self.ffi("ffi_sl_across", a);
        Ok(())
    }

    fn scalar_pairwise(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:695-706
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2);
        let opc = bits(w, 12, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if u == 0 {
            if opc == 0b11011 && sz == 3 {
                let a = self.load_lane(n, 0, 8);
                let b = self.load_lane(n, 8, 8);
                let s = self.binop(BinKind::Add, 8, a, b);
                self.store_v(d, s);
                return Ok(());
            }
            return Err(Unsupported(w));
        }
        let fop = match (opc, sz >> 1) {
            (0b01100, 0) => FOP_MAXNM,
            (0b01100, 1) => FOP_MINNM,
            (0b01101, 0) => FOP_ADD,
            (0b01111, 0) => FOP_MAX,
            (0b01111, 1) => FOP_MIN,
            _ => return Err(Unsupported(w)),
        };
        let sfx = if sz & 1 == 0 { "s" } else { "d" };
        let a = vec![self.ic(fop), self.ic(d as i64), self.ic(n as i64)];
        self.ffi(&format!("ffi_pair_{sfx}"), a);
        Ok(())
    }

    fn modimm(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:710-727
        let q = bits(w, 30, 1) as i64;
        let op = bits(w, 29, 1);
        let cmode = bits(w, 12, 4);
        let o2 = bits(w, 11, 1);
        let d = bits(w, 0, 5) as u8;
        let imm8 = ((bits(w, 16, 3) << 5) | bits(w, 5, 5)) as u64;
        if o2 == 1 {
            return Err(Unsupported(w));
        }
        if cmode == 15 && op == 1 && q == 0 {
            return Err(Unsupported(w));
        }
        let mut imm = simd_expand_imm(op, cmode, imm8);
        let c4 = cmode;
        if (c4 < 8 && c4 & 1 != 0) || ((8..12).contains(&c4) && c4 & 1 != 0) {
            // ORR (immediate) / BIC (immediate) on the old value
            if op == 1 {
                imm = !imm;
            }
            let kind = if op == 1 { BinKind::And } else { BinKind::Or };
            let lo = self.load_lane(d, 0, 8);
            let ci = self.const_(imm);
            let r = self.binop(kind, 8, lo, ci);
            self.store_lane(d, 0, 8, r);
            if q == 1 {
                let hi = self.load_lane(d, 8, 8);
                let ci2 = self.const_(imm);
                let r2 = self.binop(kind, 8, hi, ci2);
                self.store_lane(d, 8, 8, r2);
            } else {
                let z = self.const_(0);
                self.store_lane(d, 8, 8, z);
            }
            return Ok(());
        }
        if op == 1 && c4 != 14 && c4 != 15 {
            imm = !imm;
        }
        let lo = self.const_(imm);
        self.store_lane(d, 0, 8, lo);
        let hi = self.const_(if q == 1 { imm } else { 0 });
        self.store_lane(d, 8, 8, hi);
        Ok(())
    }
}

impl Lowerer<'_> {
    fn shift_imm(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:731-804
        let q0 = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let immh = bits(w, 19, 4);
        let immb = bits(w, 16, 3) as i64;
        let opc = bits(w, 11, 5);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let ub = u == 1;
        if immh == 0 {
            return Err(Unsupported(w));
        }
        let sz = (31 - immh.leading_zeros()) as i64;
        let es = 8i64 << sz;
        let ih = ((immh as i64) << 3) | immb;
        let rsh = 2 * es - ih;
        let lsh = ih - es;
        let q = if scalar { 1 } else { q0 };
        let ne = if scalar { 1 } else { Self::lanes(q, sz) };
        let narrow = (0b10000..=0b10011).contains(&opc);
        if opc == 0b11100 || opc == 0b11111 {
            // Fixed-point conversions (simd_c.py:744-757)
            if sz < 2 {
                return Err(Unsupported(w));
            }
            if sz == 3 && q == 0 {
                return Err(Unsupported(w));
            }
            let fsz = sz - 2;
            let sfx = if fsz == 0 { "s" } else { "d" };
            if opc == 0b11100 {
                if scalar {
                    let a = vec![self.ic(es), self.ic(u as i64), self.ic(rsh), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi(&format!("ffi_fromint_{sfx}_v"), a);
                } else {
                    let a = vec![self.ic(rsh), self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                    self.ffi(&format!("ffi_vfromint_{sfx}"), a);
                }
            } else if scalar {
                let cast32 = if sz == 2 { 1 } else { 0 };
                let a = vec![
                    self.ic(3),
                    self.ic(rsh),
                    self.ic(es),
                    self.ic(u as i64),
                    self.ic(cast32),
                    self.ic(d as i64),
                    self.ic(n as i64),
                ];
                self.ffi(&format!("ffi_toint_{sfx}_v"), a);
            } else {
                let a =
                    vec![self.ic(3), self.ic(rsh), self.ic(u as i64), self.ic(q), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_vtoint_{sfx}"), a);
            }
            return Ok(());
        }
        if narrow {
            if sz == 3 {
                return Err(Unsupported(w));
            }
            let ne2 = if scalar { 1 } else { 8 >> sz };
            let (opname, uflag) = match (opc, u) {
                (0b10000, 0) => (LOP_SHRN, false),
                (0b10001, 0) => (LOP_RSHRN, false),
                (0b10000, 1) => (LOP_QSHRUN, false),
                (0b10001, 1) => (LOP_QRSHRUN, false),
                (0b10010, 0) => (LOP_QSHRN, false),
                (0b10010, 1) => (LOP_QSHRN, true),
                (0b10011, 0) => (LOP_QRSHRN, false),
                _ => (LOP_QRSHRN, true),
            };
            if scalar && (opname == LOP_SHRN || opname == LOP_RSHRN) {
                return Err(Unsupported(w));
            }
            let part = if scalar { 0 } else { q };
            self.ffi_gen(lop(opname, uflag), sz, ne2, d, sz, part * ne2, part, n, sz + 1, 0, -1, 0, 0, -1, rsh as u64);
            return Ok(());
        }
        if opc == 0b10100 {
            // SSHLL/USHLL (simd_c.py:769-773)
            if scalar || sz == 3 {
                return Err(Unsupported(w));
            }
            let ne2 = 8 >> sz;
            self.ffi_gen(lop(LOP_SHLLI, ub), sz, ne2, d, sz + 1, 0, 0, n, sz, q * ne2, -1, 0, 0, -1, lsh as u64);
            return Ok(());
        }
        if sz == 3 && q == 0 {
            return Err(Unsupported(w));
        }
        if scalar && sz != 3 && opc != 0b01100 && opc != 0b01110 {
            return Err(Unsupported(w));
        }
        match opc {
            0 | 2 => {
                // SSHR/USHR, SSRA/USRA (simd_c.py:779-786)
                let a = vec![
                    self.ic(sz),
                    self.ic(q),
                    self.ic(scalar as i64),
                    self.ic(if opc == 2 { 1 } else { 0 }),
                    self.ic(if ub { 0 } else { 1 }),
                    self.ic(rsh),
                    self.ic(d as i64),
                    self.ic(n as i64),
                ];
                self.ffi("ffi_shr_expr", a);
            }
            4 | 6 => {
                let op = lop(if opc == 4 { LOP_RSHRI } else { LOP_RSRAI }, ub);
                self.ffi_same(op, sz, ne, d, n, -1, rsh as u64, -1);
            }
            8 => {
                if !ub {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(LOP_SRI, false), sz, ne, d, n, -1, rsh as u64, -1);
            }
            10 => {
                if ub {
                    self.ffi_same(lop(LOP_SLI, false), sz, ne, d, n, -1, lsh as u64, -1);
                } else {
                    let a = vec![
                        self.ic(sz),
                        self.ic(q),
                        self.ic(scalar as i64),
                        self.ic(lsh),
                        self.ic(d as i64),
                        self.ic(n as i64),
                    ];
                    self.ffi("ffi_sli_expr", a);
                }
            }
            12 => {
                if !ub {
                    return Err(Unsupported(w));
                }
                self.ffi_same(lop(LOP_QSHLUI, false), sz, ne, d, n, -1, lsh as u64, -1);
            }
            14 => {
                self.ffi_same(lop(LOP_QSHLI, ub), sz, ne, d, n, -1, lsh as u64, -1);
            }
            _ => return Err(Unsupported(w)),
        }
        Ok(())
    }

    fn indexed(&mut self, w: u32, scalar: bool) -> Result<(), Unsupported> {
        // simd_c.py:808-865
        let q = bits(w, 30, 1) as i64;
        let u = bits(w, 29, 1);
        let sz = bits(w, 22, 2) as i64;
        let l = bits(w, 21, 1);
        let mb = bits(w, 20, 1);
        let rm4 = bits(w, 16, 4);
        let opc = bits(w, 12, 4);
        let h = bits(w, 11, 1);
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let ub = u == 1;
        let fp = matches!(opc, 1 | 5 | 9) && !(ub && opc != 9);
        if fp {
            if sz < 2 {
                return Err(Unsupported(w));
            }
            let fsz = sz & 1;
            let idx = if fsz == 1 {
                if l == 1 {
                    return Err(Unsupported(w));
                }
                h as i64
            } else {
                ((h << 1) | l) as i64
            };
            let m = ((mb << 4) | rm4) as u8;
            if !scalar && fsz == 1 && q == 0 {
                return Err(Unsupported(w));
            }
            let sfx = if fsz == 0 { "s" } else { "d" };
            if scalar {
                if opc == 9 {
                    let op = if ub { FOP_MULX } else { FOP_MUL };
                    let a = vec![self.ic(op), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64), self.ic(idx)];
                    self.ffi(&format!("ffi_fp_idx_mul_{sfx}_scalar"), a);
                } else {
                    let a = vec![
                        self.ic(if opc == 5 { 1 } else { 0 }),
                        self.ic(d as i64),
                        self.ic(n as i64),
                        self.ic(m as i64),
                        self.ic(idx),
                    ];
                    self.ffi(&format!("ffi_fp_idx_madd_{sfx}_scalar"), a);
                }
            } else if opc == 9 {
                let op = if ub { FOP_MULX } else { FOP_MUL };
                let a = vec![
                    self.ic(op),
                    self.ic(q),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(m as i64),
                    self.ic(idx),
                ];
                self.ffi(&format!("ffi_fp_idx_mul_{sfx}"), a);
            } else {
                let a = vec![
                    self.ic(if opc == 5 { 1 } else { 0 }),
                    self.ic(q),
                    self.ic(d as i64),
                    self.ic(n as i64),
                    self.ic(m as i64),
                    self.ic(idx),
                ];
                self.ffi(&format!("ffi_fp_idx_madd_{sfx}"), a);
            }
            return Ok(());
        }
        let (idx, m): (i64, u8) = if sz == 1 {
            (((h << 2) | (l << 1) | mb) as i64, rm4 as u8)
        } else if sz == 2 {
            (((h << 1) | l) as i64, ((mb << 4) | rm4) as u8)
        } else {
            return Err(Unsupported(w));
        };
        if scalar {
            let op = match (u, opc) {
                (0, 3) => LOP_SQDMLAL,
                (0, 7) => LOP_SQDMLSL,
                (0, 11) => LOP_SQDMULL,
                (0, 12) => LOP_SQDMULH,
                (0, 13) => LOP_SQRDMULH,
                _ => return Err(Unsupported(w)),
            };
            if op == LOP_SQDMULH || op == LOP_SQRDMULH {
                self.ffi_gen(op, sz, 1, d, sz, 0, 0, n, sz, 0, m as i64, sz, 0, idx, 0);
            } else {
                self.ffi_gen(op, sz, 1, d, sz + 1, 0, 0, n, sz, 0, m as i64, sz, 0, idx, 0);
            }
            return Ok(());
        }
        let ne = Self::lanes(q, sz);
        if (u, opc) == (0, 8) {
            let a =
                vec![self.ic(sz), self.ic(q), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64), self.ic(idx)];
            self.ffi("ffi_mul_idx", a);
            return Ok(());
        }
        if (u, opc) == (1, 0) || (u, opc) == (1, 4) {
            let sub = if opc == 4 { 1 } else { 0 };
            let a = vec![
                self.ic(sub),
                self.ic(sz),
                self.ic(q),
                self.ic(d as i64),
                self.ic(n as i64),
                self.ic(m as i64),
                self.ic(idx),
            ];
            self.ffi("ffi_mla_idx", a);
            return Ok(());
        }
        if (u, opc) == (0, 12) || (u, opc) == (0, 13) {
            let op = if opc == 12 { LOP_SQDMULH } else { LOP_SQRDMULH };
            self.ffi_gen(op, sz, ne, d, sz, 0, 0, n, sz, 0, m as i64, sz, 0, idx, 0);
            return Ok(());
        }
        let lng = match opc {
            2 => LOP_MLAL,
            6 => LOP_MLSL,
            10 => LOP_MULL,
            3 => LOP_SQDMLAL,
            7 => LOP_SQDMLSL,
            11 => LOP_SQDMULL,
            _ => return Err(Unsupported(w)),
        };
        let is_sq = matches!(opc, 3 | 7 | 11);
        if ub && is_sq {
            return Err(Unsupported(w));
        }
        let ne2 = 8 >> sz;
        self.ffi_gen(lop(lng, ub && !is_sq), sz, ne2, d, sz + 1, 0, 0, n, sz, q * ne2, m as i64, sz, 0, idx, 0);
        Ok(())
    }

    // ------------------------------------------------------------ scalar FP
    fn ftype(w: u32) -> Result<i64, Unsupported> {
        // SimdC._ftype (simd_c.py:869-874): 0 = s, 1 = d
        let t = bits(w, 22, 2) as i64;
        if t > 1 {
            Err(Unsupported(w))
        } else {
            Ok(t)
        }
    }

    fn fp_dp3(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:876-882
        let t = Self::ftype(w)?;
        let sfx = if t == 0 { "s" } else { "d" };
        let o1 = bits(w, 21, 1) as i64;
        let o0 = bits(w, 15, 1) as i64;
        let d = bits(w, 0, 5) as u8;
        let n = bits(w, 5, 5) as u8;
        let m = bits(w, 16, 5) as u8;
        let a = bits(w, 10, 5) as u8;
        let a2 = vec![
            self.ic(o1),
            self.ic(o1 ^ o0),
            self.ic(d as i64),
            self.ic(n as i64),
            self.ic(m as i64),
            self.ic(a as i64),
        ];
        self.ffi(&format!("ffi_fp_fma_{sfx}"), a2);
        Ok(())
    }

    fn fp_dp2(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:884-891
        let t = Self::ftype(w)?;
        let sfx = if t == 0 { "s" } else { "d" };
        let opc = bits(w, 12, 4) as usize;
        let fops = [FOP_MUL, FOP_DIV, FOP_ADD, FOP_SUB, FOP_MAX, FOP_MIN, FOP_MAXNM, FOP_MINNM, FOP_NMUL];
        if opc > 8 {
            return Err(Unsupported(w));
        }
        let d = bits(w, 0, 5) as u8;
        let n = bits(w, 5, 5) as u8;
        let m = bits(w, 16, 5) as u8;
        let a = vec![self.ic(fops[opc]), self.ic(d as i64), self.ic(n as i64), self.ic(m as i64)];
        self.ffi(&format!("ffi_fp_op_{sfx}"), a);
        Ok(())
    }

    fn fp_dp1(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:893-924
        let t = bits(w, 22, 2);
        let opc = bits(w, 15, 6);
        let d = bits(w, 0, 5) as u8;
        let n = bits(w, 5, 5) as u8;
        if t == 3 {
            let name = match opc {
                4 => "ffi_fcvt_h2s",
                5 => "ffi_fcvt_h2d",
                _ => return Err(Unsupported(w)),
            };
            let a = vec![self.ic(d as i64), self.ic(n as i64)];
            self.ffi(name, a);
            return Ok(());
        }
        if t == 2 {
            return Err(Unsupported(w));
        }
        let sfx = if t == 0 { "s" } else { "d" };
        let width: u8 = if t == 0 { 4 } else { 8 };
        let sign: u64 = if t == 0 { 0x8000_0000 } else { 0x8000_0000_0000_0000 };
        match opc {
            0 => {
                let v = self.load_lane(n, 0, width);
                self.store_v(d, v);
            }
            1 => {
                let v = self.load_lane(n, 0, width);
                let cm = self.const_(!sign);
                let r = self.binop(BinKind::And, 8, v, cm);
                self.store_v(d, r);
            }
            2 => {
                let v = self.load_lane(n, 0, width);
                let cm = self.const_(sign);
                let r = self.binop(BinKind::Xor, 8, v, cm);
                self.store_v(d, r);
            }
            3 => {
                let a = vec![self.ic(FOP_SQRT), self.ic(d as i64), self.ic(n as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_fp_op_{sfx}"), a);
            }
            4 | 5 | 7 => {
                let to: u32 = match opc {
                    4 => 0,
                    5 => 1,
                    _ => 3,
                };
                if to == t {
                    return Err(Unsupported(w));
                }
                let name = if to == 3 {
                    if t == 0 {
                        "ffi_fcvt_s2h"
                    } else {
                        "ffi_fcvt_dd2h"
                    }
                } else if to == 1 {
                    "ffi_fcvt_s2d"
                } else {
                    "ffi_fcvt_d2s"
                };
                let a = vec![self.ic(d as i64), self.ic(n as i64)];
                self.ffi(name, a);
            }
            _ => {
                let rm = match opc {
                    8 => 0,
                    9 => 1,
                    10 => 2,
                    11 => 3,
                    12 => 4,
                    14 => 5,
                    15 => 6,
                    _ => return Err(Unsupported(w)),
                };
                let a = vec![self.ic(rm), self.ic(d as i64), self.ic(n as i64)];
                self.ffi(&format!("ffi_frint_{sfx}"), a);
            }
        }
        Ok(())
    }

    fn fp_cmp(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:926-933
        let t = Self::ftype(w)?;
        if bits(w, 14, 2) != 0 || bits(w, 0, 3) != 0 {
            return Err(Unsupported(w));
        }
        let sfx = if t == 0 { "s" } else { "d" };
        let n = bits(w, 5, 5) as u8;
        let m = bits(w, 16, 5) as u8;
        let zero = bits(w, 3, 1) as i64;
        let a = vec![self.ic(zero), self.ic(n as i64), self.ic(m as i64)];
        self.ffi(&format!("ffi_fcmp_{sfx}"), a);
        Ok(())
    }

    fn fp_ccmp(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:935-939
        let t = Self::ftype(w)?;
        let sfx = if t == 0 { "s" } else { "d" };
        let n = bits(w, 5, 5) as u8;
        let m = bits(w, 16, 5) as u8;
        let cnd = bits(w, 12, 4) as i64;
        let nzcv = bits(w, 0, 4) as i64;
        let a = vec![self.ic(cnd), self.ic(nzcv), self.ic(n as i64), self.ic(m as i64)];
        self.ffi(&format!("ffi_fccmp_{sfx}"), a);
        Ok(())
    }

    fn fp_csel(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:941-945: c->v[d] = COND ? SU(n) : SU(m)
        let t = Self::ftype(w)?;
        let width: u8 = if t == 0 { 4 } else { 8 };
        let d = bits(w, 0, 5) as u8;
        let n = bits(w, 5, 5) as u8;
        let m = bits(w, 16, 5) as u8;
        let cnd = bits(w, 12, 4) as u8;
        let av = self.load_lane(n, 0, width);
        let bv = self.load_lane(m, 0, width);
        let r = self.def(Instr::Select { cond: cnd, a: av, b: bv });
        self.store_v(d, r);
        Ok(())
    }

    fn fp_imm(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:947-952
        let t = Self::ftype(w)?;
        if bits(w, 5, 5) != 0 {
            return Err(Unsupported(w));
        }
        let imm8 = bits(w, 13, 8) as u64;
        let d = bits(w, 0, 5) as u8;
        let v = self.const_(vfp_expand_imm(imm8, 32 << t));
        self.store_v(d, v);
        Ok(())
    }

    fn fp_fixed(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:954-968
        let sf = bits(w, 31, 1) as i64;
        let t = bits(w, 22, 2) as i64;
        let rmode = bits(w, 19, 2);
        let opc = bits(w, 16, 3) as i64;
        let scale = bits(w, 10, 6) as i64;
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        if t > 1 {
            return Err(Unsupported(w));
        }
        if sf == 0 && scale < 32 {
            return Err(Unsupported(w));
        }
        let sfx = if t == 0 { "s" } else { "d" };
        let fb = 64 - scale;
        let ib = if sf == 1 { 64 } else { 32 };
        if rmode == 0 && (opc == 2 || opc == 3) {
            let a = vec![self.ic(sf), self.ic(ib), self.ic(opc & 1), self.ic(fb), self.ic(d as i64), self.ic(n as i64)];
            self.ffi(&format!("ffi_fromint_{sfx}_gp"), a);
            return Ok(());
        }
        if rmode == 3 && (opc == 0 || opc == 1) {
            let a = vec![
                self.ic(sf),
                self.ic(3),
                self.ic(fb),
                self.ic(ib),
                self.ic(opc),
                self.ic(d as i64),
                self.ic(n as i64),
            ];
            self.ffi(&format!("ffi_toint_{sfx}_x"), a);
            return Ok(());
        }
        Err(Unsupported(w))
    }

    fn fp_int(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:970-994
        let sf = bits(w, 31, 1) as i64;
        let t = bits(w, 22, 2) as i64;
        let rmode = bits(w, 19, 2);
        let opc = bits(w, 16, 3) as i64;
        let n = bits(w, 5, 5) as u8;
        let d = bits(w, 0, 5) as u8;
        let width: u8 = if sf == 1 { 8 } else { 4 };
        if opc == 6 || opc == 7 {
            if t == 2 && sf == 1 && rmode == 1 {
                // FMOV (top half)
                if opc == 6 {
                    let v = self.load_lane(n, 8, 8);
                    self.set_reg(d, false, v);
                } else {
                    let v = self.operand(n, false);
                    self.store_lane(d, 8, 8, v);
                }
                return Ok(());
            }
            if rmode != 0 || t != sf || t > 1 {
                return Err(Unsupported(w));
            }
            if opc == 6 {
                let v = self.load_lane(n, 0, width);
                let r = if sf == 1 { v } else { self.z32(v) };
                self.set_reg(d, false, r);
            } else {
                let v0 = self.operand(n, false);
                let v = if sf == 1 { v0 } else { self.z32(v0) };
                self.store_v(d, v);
            }
            return Ok(());
        }
        if t > 1 {
            return Err(Unsupported(w));
        }
        let sfx = if t == 0 { "s" } else { "d" };
        let ib = if sf == 1 { 64 } else { 32 };
        if opc == 2 || opc == 3 {
            if rmode != 0 {
                return Err(Unsupported(w));
            }
            let a = vec![self.ic(sf), self.ic(ib), self.ic(opc & 1), self.ic(0), self.ic(d as i64), self.ic(n as i64)];
            self.ffi(&format!("ffi_fromint_{sfx}_gp"), a);
            return Ok(());
        }
        let rm = if opc == 4 || opc == 5 {
            if rmode != 0 {
                return Err(Unsupported(w));
            }
            4
        } else {
            rmode as i64
        };
        let a = vec![
            self.ic(sf),
            self.ic(rm),
            self.ic(0),
            self.ic(ib),
            self.ic(opc & 1),
            self.ic(d as i64),
            self.ic(n as i64),
        ];
        self.ffi(&format!("ffi_toint_{sfx}_x"), a);
        Ok(())
    }
}

impl Lowerer<'_> {
    /// `c->v[rt] = LD<width>(ea)` with zero-extension (simd_c.py
    /// literal/pair/reg load sites): 16-byte loads go through two
    /// 8-byte MemLoads into the two lane halves.
    fn load_v_at(&mut self, rt: u8, ea: Value, width: u8) {
        if width == 16 {
            let lo = self.def(Instr::MemLoad { width: 8, addr: ea });
            let ea8 = self.add_const(ea, 8);
            let hi = self.def(Instr::MemLoad { width: 8, addr: ea8 });
            self.store_lane(rt, 0, 8, lo);
            self.store_lane(rt, 8, 8, hi);
        } else {
            let v = self.def(Instr::MemLoad { width, addr: ea });
            self.store_v(rt, v);
        }
    }

    /// `<width>`-byte store of v[rt]'s low lane(s) to `ea`.
    fn store_v_at(&mut self, rt: u8, ea: Value, width: u8) {
        if width == 16 {
            let lo = self.load_lane(rt, 0, 8);
            self.push(Instr::MemStore { width: 8, addr: ea, val: lo });
            let ea8 = self.add_const(ea, 8);
            let hi = self.load_lane(rt, 8, 8);
            self.push(Instr::MemStore { width: 8, addr: ea8, val: hi });
        } else {
            let v = self.load_lane(rt, 0, width);
            self.push(Instr::MemStore { width, addr: ea, val: v });
        }
    }

    fn simd_ldst(&mut self, d: &Decoded) -> Result<(), Unsupported> {
        // SimdC.ldst (simd_c.py:998-1145)
        let w = d.word;
        let rt = bits(w, 0, 5) as u8;
        if bits(w, 27, 3) == 0b011 && bits(w, 24, 2) == 0 {
            // Literal (simd_c.py:1000-1005); a64 imm = pc-relative byte offset
            let opc = bits(w, 30, 2);
            if opc == 3 {
                return Err(Unsupported(w));
            }
            let addr = d.pc.wrapping_add(d.imm as u64);
            let ea = self.const_(addr);
            let width: u8 = [4, 8, 16][opc as usize];
            self.load_v_at(rt, ea, width);
            return Ok(());
        }
        if bits(w, 31, 1) == 0 && matches!(bits(w, 24, 6), 0b001100 | 0b001101) {
            return self.ldst_struct(w);
        }
        if bits(w, 27, 3) == 0b101 {
            return self.ldst_pair_simd(w);
        }
        if bits(w, 27, 3) == 0b111 {
            return self.ldst_reg_simd(w);
        }
        Err(Unsupported(w))
    }

    fn ldst_pair_simd(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:1014-1040; a64 imm = scaled byte offset.
        let opc = bits(w, 30, 2);
        if opc == 3 {
            return Err(Unsupported(w));
        }
        let mode = bits(w, 23, 2);
        let l = bits(w, 22, 1);
        let rt2 = bits(w, 10, 5) as u8;
        let rn = bits(w, 5, 5) as u8;
        let rt = bits(w, 0, 5) as u8;
        let scale = 2 + opc as i64;
        let off = sext_from_word(w, 15, 7) << scale;
        let post = mode == 1;
        let wb = mode == 1 || mode == 3;
        let width: u8 = (1u32 << scale) as u8;
        let base = self.operand(rn, true);
        let ea = if post { base } else { self.add_const(base, off) };
        if l == 1 {
            // loads into temps first, then dest stores, then writeback
            let mut vals: Vec<Value> = Vec::new();
            let mut addrs: Vec<Value> = Vec::new();
            for i in 0..2 {
                let a = if i == 0 { ea } else { self.add_const(ea, width as i64) };
                addrs.push(a);
            }
            if width == 16 {
                for (i, a) in addrs.iter().enumerate() {
                    let lo = self.def(Instr::MemLoad { width: 8, addr: *a });
                    let a8 = self.add_const(*a, 8);
                    let hi = self.def(Instr::MemLoad { width: 8, addr: a8 });
                    vals.push(lo);
                    vals.push(hi);
                    let _ = i;
                }
                self.store_lane(rt, 0, 8, vals[0]);
                self.store_lane(rt, 8, 8, vals[1]);
                self.store_lane(rt2, 0, 8, vals[2]);
                self.store_lane(rt2, 8, 8, vals[3]);
            } else {
                let va = self.def(Instr::MemLoad { width, addr: addrs[0] });
                let vb = self.def(Instr::MemLoad { width, addr: addrs[1] });
                self.store_v(rt, va);
                self.store_v(rt2, vb);
            }
        } else {
            let ea2 = self.add_const(ea, width as i64);
            self.store_v_at(rt, ea, width);
            self.store_v_at(rt2, ea2, width);
        }
        if wb {
            let wbv = if post { self.add_const(base, off) } else { ea };
            self.store_wb(rn, wbv);
        }
        Ok(())
    }

    fn ldst_reg_simd(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:1042-1085
        let size = bits(w, 30, 2);
        let opc = bits(w, 22, 2);
        let rn = bits(w, 5, 5) as u8;
        let rt = bits(w, 0, 5) as u8;
        let scale: i64 = if opc & 2 != 0 {
            if size != 0 {
                return Err(Unsupported(w));
            }
            4
        } else {
            size as i64
        };
        let l = opc & 1;
        let base = self.operand(rn, true);
        let mut wbv: Option<Value> = None;
        let ea: Value = if bits(w, 24, 2) == 1 {
            let off = (bits(w, 10, 12) as i64) << scale;
            self.add_const(base, off)
        } else if bits(w, 24, 2) == 0 {
            if bits(w, 21, 1) == 1 {
                if bits(w, 10, 2) != 2 {
                    return Err(Unsupported(w));
                }
                let rm = bits(w, 16, 5) as u8;
                let option = bits(w, 13, 3);
                if !matches!(option, 2 | 3 | 6 | 7) {
                    return Err(Unsupported(w));
                }
                let amt = if bits(w, 12, 1) == 1 { scale as u64 } else { 0 };
                let off = self.extend_reg(rm, option, amt, false);
                self.binop(BinKind::Add, 8, base, off)
            } else {
                let imm9 = sext_from_word(w, 12, 9);
                let kind = bits(w, 10, 2);
                match kind {
                    0 => self.add_const(base, imm9),
                    1 => {
                        wbv = Some(self.add_const(base, imm9));
                        base
                    }
                    3 => {
                        let e = self.add_const(base, imm9);
                        wbv = Some(e);
                        e
                    }
                    _ => return Err(Unsupported(w)),
                }
            }
        } else {
            return Err(Unsupported(w));
        };
        let width: u8 = (1u32 << scale) as u8;
        if l == 1 {
            self.load_v_at(rt, ea, width);
        } else {
            self.store_v_at(rt, ea, width);
        }
        if let Some(wbv) = wbv {
            self.store_wb(rn, wbv);
        }
        Ok(())
    }

    fn ldst_struct(&mut self, w: u32) -> Result<(), Unsupported> {
        // simd_c.py:1087-1145
        let q = bits(w, 30, 1) as i64;
        let l = bits(w, 22, 1);
        let post = bits(w, 23, 1);
        let rm = bits(w, 16, 5) as u8;
        let rn = bits(w, 5, 5) as u8;
        let rt = bits(w, 0, 5) as u8;
        if post == 0 && rm != 0 {
            return Err(Unsupported(w));
        }
        let base = self.operand(rn, true);
        let ea = base;
        let total: i64;
        if bits(w, 24, 1) == 0 {
            // Multiple structures (simd_c.py:1093-1113)
            if bits(w, 21, 1) == 1 {
                return Err(Unsupported(w));
            }
            let opc = bits(w, 12, 4);
            let (selem, rpt): (i64, i64) = match opc {
                0 => (4, 1),
                2 => (1, 4),
                4 => (3, 1),
                6 => (1, 3),
                7 => (1, 1),
                8 => (2, 1),
                10 => (1, 2),
                _ => return Err(Unsupported(w)),
            };
            let sz = bits(w, 10, 2) as i64;
            if sz == 3 && q == 0 && selem > 1 {
                return Err(Unsupported(w));
            }
            if selem == 1 {
                // Whole registers, MIR-native (simd_c.py:1104-1111)
                let step: i64 = if q == 1 { 16 } else { 8 };
                for i in 0..rpt {
                    let reg = ((rt as i64 + i) & 31) as u8;
                    let a = self.add_const(ea, i * step);
                    if l == 1 {
                        self.load_v_at(reg, a, step as u8);
                    } else {
                        self.store_v_at(reg, a, step as u8);
                    }
                }
            } else if l == 1 {
                let a = vec![self.ic(q), self.ic(sz), self.ic(selem), self.ic(rpt), self.ic(rt as i64), ea];
                self.ffi("ffi_sl_ldm", a);
            } else {
                let a = vec![self.ic(q), self.ic(sz), self.ic(selem), self.ic(rpt), self.ic(rt as i64), ea];
                self.ffi("ffi_sl_stm", a);
            }
            total = (8 << q) * selem * rpt;
        } else {
            // Single structure (simd_c.py:1114-1140)
            let opc = bits(w, 13, 3);
            let s = bits(w, 12, 1);
            let r = bits(w, 21, 1);
            let sz = bits(w, 10, 2) as i64;
            let scale0 = (opc >> 1) as i64;
            let selem = (((opc & 1) << 1) | r) as i64 + 1;
            if scale0 == 3 {
                if l == 0 || s == 1 {
                    return Err(Unsupported(w));
                }
                total = selem << sz;
                let a = vec![self.ic(q), self.ic(sz), self.ic(selem), self.ic(rt as i64), ea];
                self.ffi("ffi_sl_ldr", a);
            } else {
                let (idx, scale): (i64, i64) = if scale0 == 0 {
                    ((q << 3) | ((s as i64) << 2) | sz, 0)
                } else if scale0 == 1 {
                    if sz & 1 != 0 {
                        return Err(Unsupported(w));
                    }
                    ((q << 2) | ((s as i64) << 1) | (sz >> 1), 1)
                } else if sz & 2 != 0 {
                    return Err(Unsupported(w));
                } else if sz & 1 != 0 {
                    if s == 1 {
                        return Err(Unsupported(w));
                    }
                    (q, 3)
                } else {
                    ((q << 1) | s as i64, 2)
                };
                total = selem << scale;
                let a = vec![self.ic(scale), self.ic(selem), self.ic(idx), self.ic(rt as i64), ea];
                if l == 1 {
                    self.ffi("ffi_sl_lds", a);
                } else {
                    self.ffi("ffi_sl_sts", a);
                }
            }
        }
        if post == 1 {
            // simd_c.py:1142-1144: dst = ea + total (rm==31) else ea + X(rm)
            let wbv = if rm == 31 {
                self.add_const(ea, total)
            } else {
                let v = self.operand(rm, false);
                self.binop(BinKind::Add, 8, ea, v)
            };
            self.store_wb(rn, wbv);
        }
        Ok(())
    }
}

fn sext_from_word(w: u32, lo: u32, n: u32) -> i64 {
    let v = ((w >> lo) & ((1u32 << n) - 1)) as u64 as i64;
    (v << (64 - n)) >> (64 - n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn bare_lowerer() -> Lowerer<'static> {
        Lowerer {
            words: &[],
            base: 0,
            blocks: BTreeSet::new(),
            jump_tables: Default::default(),
            next: 0,
            instrs: Vec::new(),
            synth_reqs: Vec::new(),
        }
    }

    #[test]
    fn three_same_scalar_cmp64_rejects_sz_ne_3() {
        // Defense in depth: unreachable via the a64 decode gate
        // today, but the oracle raises Unsupported unless sz==3
        // for the scalar cmp64/add64 group (simd_c.py:420-421,
        // opc 6/7/16/17 at :425-434). Call the helper directly.
        for sz in [0i64, 1, 2] {
            for opc in [6u32, 7, 16, 17] {
                let mut lo = bare_lowerer();
                assert_eq!(
                    lo.three_same_scalar(0xDEAD_BEEF, 0, sz, opc, 0, 1, 2),
                    Err(Unsupported(0xDEAD_BEEF)),
                    "sz={sz} opc={opc} must be rejected"
                );
            }
        }
        // sz==3 still lowers.
        let mut lo = bare_lowerer();
        assert!(lo.three_same_scalar(0x1234, 0, 3, 6, 0, 1, 2).is_ok());
    }
}
