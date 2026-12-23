//! Typed SSA MIR over guest CPU state.
//!
//! Design (Task 4): instructions are a linear SSA sequence per basic
//! block. A value-producing instruction (`Const`, `LoadReg`, `LoadV`,
//! `BinOp`, `UnOp`, `GetFlag`, `MemLoad`, `Select`, `CallHelper`)
//! defines the next implicit `Value` id; ids are allocated in emission
//! order across the whole function (see [`Instr::is_producer`]). Guest
//! registers/memory are accessed explicitly (`LoadReg`/`StoreReg`,
//! `MemLoad`/`MemStore`); the LLVM writer (Task 5) promotes them to
//! SSA values with store-at-sync-points lazily.
//!
//! Guest register index encoding for `LoadReg`/`StoreReg`:
//! `0..=30` = x0..x30, [`REG_SP`] (31) = sp, [`REG_PC`] (32) = pc,
//! [`REG_NZCV`] (33) = nzcv, [`REG_EXCL_ADDR`] (34) = excl_addr,
//! [`REG_TPIDR`] (35) = tpidr, [`REG_TPIDRRO`] (36) = tpidrro,
//! [`REG_FPCR`] (37) = fpcr, [`REG_FPSR`] (38) = fpsr (the Phase-2
//! Task 9 system slots; Cpu offsets per `runtime/cpu.h:10-24`).
//! x31 is never encoded as a register: semantics (`sem`) emit
//! `Const(0)` for a zero-register read or the SP index where the
//! encoding means SP, per instruction.
//!
//! NZCV packed model (mirrors `runtime/cpu.h:105-126` MKFLAGS): the
//! packed u32 value carries N at bit 31, Z at bit 30, C at bit 29 and
//! V at bit 28; all other bits are zero in values `sem` produces.
//! `GetFlag(idx)` extracts one flag as a 0/1 SSA value. Index mapping
//! (Task 4 ruling P4; index 0 = C is fixed by the brief so that
//! adc/sbc carry reads `GetFlag(0)`):
//!
//! | idx | flag | packed bit |
//! |-----|------|-----------|
//! | 0 ([`FLAG_C`]) | C (carry) | 29 |
//! | 1 ([`FLAG_V`]) | V (overflow) | 28 |
//! | 2 ([`FLAG_Z`]) | Z (zero) | 30 |
//! | 3 ([`FLAG_N`]) | N (negative) | 31 |
//!
//! Condition codes 0..=15 follow `COND_*` in `runtime/cpu.h:110-123`
//! for 0..=13; 14 (AL) and 15 (NV) evaluate true, mirroring
//! `cond_expr` in `tools/lifter.py:676-677` (conditions >= 14 are
//! unconditional). [`eval_cond`] is the single semantic definition
//! used by `Select`, conditional-branch terminators and the writer.
//!
//! `BinOp`/`UnOp` width (bytes, one of 1/2/4/8): operands are taken
//! modulo 2^(8*width) (low bits), the operation runs at that width,
//! and the result is zero-extended to a 64-bit SSA value. Shift
//! amounts are taken modulo 8*width. `Udiv`/`Sdiv` by zero yield 0
//! and `Sdiv` of INT_MIN / -1 yields INT_MIN, mirroring the helpers
//! in `runtime/cpu.h:186-197`. `Ult` is unsigned less-than yielding
//! 0/1. `MulHiU`/`MulHiS` (width 8 only) yield bits 127..64 of the
//! 64x64 product. `Const(v, w)` defines `v` masked to 8*w bits.
//! `MemLoad` zero-extends to 64 bits; `MemStore` stores the low
//! `width` bytes. Control flow is carried by [`Terminator`]:
//! `Terminator::Call` (direct `bl`) carries its fallthrough guest
//! address explicitly (the address of the next instruction after
//! the `bl`); `verify` requires an internal fallthrough — one in
//! `[entry, highest block address]` — to name an existing block,
//! and allows an external fallthrough (e.g. `bl` as the function's
//! last instruction), which the LLVM writer dispatches returns to
//! explicitly. The `Instr::Branch`/`CondBranch`/`Ret` variants
//! retained from the Shared-types sketch are not emitted by `sem`.

pub const REG_SP: u8 = 31;
pub const REG_PC: u8 = 32;
pub const REG_NZCV: u8 = 33;
/// Exclusive-monitor address slot (`Cpu.excl_addr`, byte offset 296
/// in `runtime/cpu.h:17`); CLREX stores `~0` here.
pub const REG_EXCL_ADDR: u8 = 34;
/// `Cpu.tpidr` (byte offset 280, `runtime/cpu.h:15`).
pub const REG_TPIDR: u8 = 35;
/// `Cpu.tpidrro` (byte offset 288, `runtime/cpu.h:16`).
pub const REG_TPIDRRO: u8 = 36;
/// `Cpu.fpcr` (byte offset 320, `runtime/cpu.h:20`; portable path).
pub const REG_FPCR: u8 = 37;
/// `Cpu.fpsr` (byte offset 328, `runtime/cpu.h:21`; portable path).
pub const REG_FPSR: u8 = 38;

/// `GetFlag` index of the C (carry) flag, packed bit 29.
pub const FLAG_C: u8 = 0;
/// `GetFlag` index of the V (overflow) flag, packed bit 28.
pub const FLAG_V: u8 = 1;
/// `GetFlag` index of the Z (zero) flag, packed bit 30.
pub const FLAG_Z: u8 = 2;
/// `GetFlag` index of the N (negative) flag, packed bit 31.
pub const FLAG_N: u8 = 3;

/// Packed-u32 bit position of a `GetFlag` index (see module docs).
pub fn flag_bit(idx: u8) -> Option<u32> {
    match idx {
        FLAG_C => Some(29),
        FLAG_V => Some(28),
        FLAG_Z => Some(30),
        FLAG_N => Some(31),
        _ => None,
    }
}

/// Pack flags the `MKFLAGS` way (runtime/cpu.h:125-126): N<<31, Z<<30,
/// C<<29, V<<28. Arguments are expected to be 0/1.
pub fn mkflags(n: u32, z: u32, c: u32, v: u32) -> u32 {
    (n << 31) | (z << 30) | (c << 29) | (v << 28)
}

/// Evaluate condition code `cond` (0..=15) against a packed NZCV word,
/// per `COND_*` (runtime/cpu.h:110-123) and module docs for 14/15.
/// Codes above 15 are rejected by [`verify`]; here they yield false.
pub fn eval_cond(cond: u8, nzcv: u32) -> bool {
    let flag = |idx: u8| -> bool {
        let bit = flag_bit(idx).unwrap_or(0);
        (nzcv >> bit) & 1 == 1
    };
    let (n, z, c, v) = (flag(FLAG_N), flag(FLAG_Z), flag(FLAG_C), flag(FLAG_V));
    match cond {
        0 => z,
        1 => !z,
        2 => c,
        3 => !c,
        4 => n,
        5 => !n,
        6 => v,
        7 => !v,
        8 => c && !z,
        9 => !(c && !z),
        10 => n == v,
        11 => n != v,
        12 => !z && n == v,
        13 => !(!z && n == v),
        14 | 15 => true,
        _ => false,
    }
}

/// LLVM-level type kind of a [`Instr::CallHelper`] argument or result.
///
/// The signature registry ([`HELPER_SIGS`]) is the mir-side source the
/// LLVM writer declares helper symbols from (Task 6 populates the
/// `ffi_*` shim entries; Task 5 seeds the `runtime/cpu.h` runtime
/// helpers). [`HelperTy::CpuPtr`] parameters are implicit: they do
/// not consume a MIR argument -- the writer supplies the `Cpu*`
/// function argument at that position. All other parameters consume
/// `CallHelper.args` in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperTy {
    Void,
    I8,
    I16,
    I32,
    I64,
    I128,
    F32,
    F64,
    CpuPtr,
}

/// Declared signature of one helper symbol: result type plus the
/// parameter types in declaration order (see [`HelperTy`]), and
/// whether the callee never returns (`noreturn` in the LLVM
/// declaration; `runtime/cpu.h:41-42` for `rt_brk`/`rt_udf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelperSig {
    pub ret: HelperTy,
    pub params: &'static [HelperTy],
    pub noreturn: bool,
}

/// Helper signature registry: symbol -> signature. Seeded in Task 5
/// with the `runtime/cpu.h:36-43` runtime helpers; Task 6 adds the
/// `ffi_*` FP/SIMD shim symbols (`runtime/simd_ffi.h` inventory).
pub const HELPER_SIGS: &[(&str, HelperSig)] = &[
    ("rt_dispatch", HelperSig { ret: HelperTy::Void, params: &[HelperTy::CpuPtr], noreturn: false }),
    ("rt_hook", HelperSig { ret: HelperTy::I32, params: &[HelperTy::CpuPtr, HelperTy::I64], noreturn: false }),
    (
        "rt_svc",
        HelperSig { ret: HelperTy::Void, params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I64], noreturn: false },
    ),
    (
        "rt_brk",
        HelperSig { ret: HelperTy::Void, params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I64], noreturn: true },
    ),
    ("rt_udf", HelperSig { ret: HelperTy::Void, params: &[HelperTy::CpuPtr, HelperTy::I64], noreturn: true }),
    (
        "fnprof_hit",
        HelperSig { ret: HelperTy::Void, params: &[HelperTy::I64, HelperTy::I64, HelperTy::I64], noreturn: false },
    ),
    ("rt_ticks", HelperSig { ret: HelperTy::I64, params: &[], noreturn: false }),
    // ---- Task 6: runtime/simd_ffi.h shim symbols. `CpuPtr` params
    // are implicit (writer-supplied); every other param consumes one
    // MIR arg in order. Shared shapes by explicit-param count (all
    // `int` -> I32 unless noted): P<n> = CpuPtr + n x I32,
    // PE4/PE5 = CpuPtr + n x I32 + I64(ea), PGEN = CpuPtr + 14 x I32
    // + I64(bimm). Signatures mirror runtime/simd_ffi.h exactly.
    ("ffi_fp_op_s", P4),
    ("ffi_fp_op_d", P4),
    ("ffi_fp_fma_s", P6),
    ("ffi_fp_fma_d", P6),
    ("ffi_sl_gen", PGEN),
    ("ffi_sl_addlp", P6),
    ("ffi_sl_across", P6),
    ("ffi_sl_pmull64", P4),
    ("ffi_sv_tbl", P6),
    ("ffi_sv_aes", P3),
    ("ffi_sv_sha1hash", P4),
    ("ffi_sv_sha256hash", P4),
    ("ffi_sv_sha_misc", P4),
    ("ffi_sv_fred_s", P3),
    ("ffi_sv_fcvtl", P4),
    ("ffi_sv_fcvtn", P5),
    ("ffi_sv_fop_s", P6),
    ("ffi_sv_fop_d", P6),
    ("ffi_sv_fop_madd_s", P5),
    ("ffi_sv_fop_madd_d", P5),
    ("ffi_sv_fop_pair_s", P5),
    ("ffi_sv_fop_pair_d", P5),
    ("ffi_fp_idx_mul_s", P6),
    ("ffi_fp_idx_mul_d", P6),
    ("ffi_fp_idx_madd_s", P6),
    ("ffi_fp_idx_madd_d", P6),
    ("ffi_fp_idx_mul_s_scalar", P5),
    ("ffi_fp_idx_mul_d_scalar", P5),
    ("ffi_fp_idx_madd_s_scalar", P5),
    ("ffi_fp_idx_madd_d_scalar", P5),
    ("ffi_fp3_op_s", P5),
    ("ffi_fp3_op_d", P5),
    ("ffi_sl_ldm", PE5),
    ("ffi_sl_stm", PE5),
    ("ffi_sl_lds", PE4),
    ("ffi_sl_sts", PE4),
    ("ffi_sl_ldr", PE4),
    ("ffi_vcmp_s", P5),
    ("ffi_vcmp_d", P5),
    ("ffi_vcmp0_s", P5),
    ("ffi_vcmp0_d", P5),
    ("ffi_vcmp_s_scalar", P4),
    ("ffi_vcmp_d_scalar", P4),
    ("ffi_vcmp0_s_scalar", P4),
    ("ffi_vcmp0_d_scalar", P4),
    ("ffi_pair_s", P3),
    ("ffi_pair_d", P3),
    ("ffi_vtoint_s", P6),
    ("ffi_vtoint_d", P6),
    ("ffi_vfromint_s", P5),
    ("ffi_vfromint_d", P5),
    ("ffi_vfrint_s", P4),
    ("ffi_vfrint_d", P4),
    ("ffi_vrecpe_s", P3),
    ("ffi_vrecpe_d", P3),
    ("ffi_vrsqrte_s", P3),
    ("ffi_vrsqrte_d", P3),
    ("ffi_recpe_s", P2),
    ("ffi_recpe_d", P2),
    ("ffi_rsqrte_s", P2),
    ("ffi_rsqrte_d", P2),
    ("ffi_frint_s", P3),
    ("ffi_frint_d", P3),
    ("ffi_recpx_s", P2),
    ("ffi_recpx_d", P2),
    ("ffi_toint_s_x", P7),
    ("ffi_toint_d_x", P7),
    ("ffi_toint_s_v", P7),
    ("ffi_toint_d_v", P7),
    ("ffi_fromint_s_gp", P6),
    ("ffi_fromint_d_gp", P6),
    ("ffi_fromint_s_v", P5),
    ("ffi_fromint_d_v", P5),
    ("ffi_fcmp_s", P3),
    ("ffi_fcmp_d", P3),
    ("ffi_fccmp_s", P4),
    ("ffi_fccmp_d", P4),
    ("ffi_fcvt_h2s", P2),
    ("ffi_fcvt_h2d", P2),
    ("ffi_fcvt_s2h", P2),
    ("ffi_fcvt_dd2h", P2),
    ("ffi_fcvt_s2d", P2),
    ("ffi_fcvt_d2s", P2),
    ("ffi_fcvt_d2s_odd", P2),
    ("ffi_three_same_int", P7),
    ("ffi_logic3", P6),
    ("ffi_rev", P5),
    ("ffi_not64", P3),
    ("ffi_cmp0_int", P5),
    ("ffi_abs_int", P5),
    ("ffi_fabs_s", P4),
    ("ffi_fabs_d", P4),
    ("ffi_dup_elem", P5),
    ("ffi_dup_gp", P4),
    ("ffi_permute", P6),
    ("ffi_ext", P5),
    ("ffi_mul_idx", P6),
    ("ffi_mla_idx", P7),
    ("ffi_shr_expr", P8),
    ("ffi_sli_expr", P6),
    ("ffi_scalar_cmp64", P5),
    ("ffi_scalar_misc64", P4),
    (
        "ffi_simd_crc32",
        HelperSig { ret: HelperTy::I32, params: &[HelperTy::I32, HelperTy::I64, HelperTy::I32], noreturn: false },
    ),
    (
        "ffi_simd_crc32c",
        HelperSig { ret: HelperTy::I32, params: &[HelperTy::I32, HelperTy::I64, HelperTy::I32], noreturn: false },
    ),
    // ---- Phase-2 Task 3: rt_* patch helpers (MIR patch
    // substitution). Signatures verified against the C definitions:
    // runtime/hle/framepace.c (frame trio), widescreen.c (cull
    // aspects), sound_list.c (walks + npc append), sound_mix.c
    // (player seen/gain, battle music), hooks.c (ss cheats). No
    // CpuPtr params: float helpers take plain F32 args.
    ("rt_frame_interval_avg", HelperSig { ret: HelperTy::F32, params: &[HelperTy::F32], noreturn: false }),
    ("rt_frame_timestep", HelperSig { ret: HelperTy::F32, params: &[HelperTy::F32], noreturn: false }),
    ("rt_frame_period", HelperSig { ret: HelperTy::F32, params: &[HelperTy::F32], noreturn: false }),
    ("rt_g3d_cull_aspect", HelperSig { ret: HelperTy::F32, params: &[HelperTy::F32], noreturn: false }),
    ("rt_actor_cull_aspect", HelperSig { ret: HelperTy::F32, params: &[HelperTy::F32], noreturn: false }),
    ("rt_sound_list_first", HelperSig { ret: HelperTy::I64, params: &[HelperTy::I64, HelperTy::I64], noreturn: false }),
    ("rt_sound_list_next", HelperSig { ret: HelperTy::I64, params: &[HelperTy::I64, HelperTy::I64], noreturn: false }),
    (
        "rt_sound_info_append_check",
        HelperSig { ret: HelperTy::Void, params: &[HelperTy::I64, HelperTy::I64, HelperTy::I64], noreturn: false },
    ),
    ("rt_sound_player_seen", HelperSig { ret: HelperTy::Void, params: &[HelperTy::I64], noreturn: false }),
    ("rt_sound_player_gain", HelperSig { ret: HelperTy::F32, params: &[HelperTy::I64], noreturn: false }),
    (
        "rt_battle_music_level",
        HelperSig { ret: HelperTy::I32, params: &[HelperTy::I32, HelperTy::I64], noreturn: false },
    ),
    ("rt_ss_invincible", HelperSig { ret: HelperTy::I32, params: &[], noreturn: false }),
    ("rt_ss_move_speed", HelperSig { ret: HelperTy::F32, params: &[], noreturn: false }),
    ("rt_ss_run_speed", HelperSig { ret: HelperTy::F32, params: &[], noreturn: false }),
    ("rt_ss_beetle", HelperSig { ret: HelperTy::I32, params: &[], noreturn: false }),
    ("rt_ss_hit_range", HelperSig { ret: HelperTy::I32, params: &[], noreturn: false }),
    ("rt_ss_game_speed", HelperSig { ret: HelperTy::F32, params: &[], noreturn: false }),
    // ---- Phase-2 Task 8: runtime/excl_ffi.h shim symbols (plain
    // exclusives only; pair/CAS stay fallback). Signatures mirror
    // the C prototypes exactly: ldx [CpuPtr, I64] -> I64, stx
    // [CpuPtr, I64, I64] -> I32, lda [I64] -> I64, stl [I64, I64]
    // -> Void. `CpuPtr` params are implicit (writer-supplied).
    ("excl_ldx8", EXCL_LDX),
    ("excl_ldx16", EXCL_LDX),
    ("excl_ldx32", EXCL_LDX),
    ("excl_ldx64", EXCL_LDX),
    ("excl_stx8", EXCL_STX),
    ("excl_stx16", EXCL_STX),
    ("excl_stx32", EXCL_STX),
    ("excl_stx64", EXCL_STX),
    // Exclusive pairs (ldxp/stxp): the lo word is returned, the hi word is read back with the _hi helper (the monitor
    // holds both), and the store takes addr + both words and returns the status to Rs.
    ("excl_ldxp64", EXCL_LDX),
    ("excl_ldxp64_hi", EXCL_PAIR_HI),
    ("excl_stxp64", EXCL_STX_PAIR),
    ("excl_ldxp32", EXCL_LDX),
    ("excl_ldxp32_hi", EXCL_PAIR_HI),
    ("excl_stxp32", EXCL_STX_PAIR),
    ("excl_lda8", EXCL_LDA),
    ("excl_lda16", EXCL_LDA),
    ("excl_lda32", EXCL_LDA),
    ("excl_lda64", EXCL_LDA),
    ("excl_stl8", EXCL_STL),
    ("excl_stl16", EXCL_STL),
    ("excl_stl32", EXCL_STL),
    ("excl_stl64", EXCL_STL),
    // ---- Phase-2 Task 9: runtime/excl_ffi.c barrier fence
    // (`__atomic_thread_fence(SEQ_CST)`, the lifter barrier op).
    // `rt_ticks` (MRS cntpct/cntvct keys) was seeded in Phase 1.
    ("ffi_fence", HelperSig { ret: HelperTy::Void, params: &[], noreturn: false }),
];

/// excl_ldx<N>: CpuPtr + I64(addr) -> I64(loaded value).
const EXCL_LDX: HelperSig =
    HelperSig { ret: HelperTy::I64, params: &[HelperTy::CpuPtr, HelperTy::I64], noreturn: false };
/// excl_stx<N>: CpuPtr + I64(addr) + I64(val) -> I32(status).
const EXCL_STX: HelperSig =
    HelperSig { ret: HelperTy::I32, params: &[HelperTy::CpuPtr, HelperTy::I64, HelperTy::I64], noreturn: false };
/// excl_ldxp*_hi: CpuPtr -> I64(the second word of the pair the monitor just loaded).
const EXCL_PAIR_HI: HelperSig = HelperSig { ret: HelperTy::I64, params: &[HelperTy::CpuPtr], noreturn: false };
/// excl_stxp*: CpuPtr + I64(addr) + I64(lo) + I64(hi) -> I32(status).
const EXCL_STX_PAIR: HelperSig = HelperSig {
    ret: HelperTy::I32,
    params: &[HelperTy::CpuPtr, HelperTy::I64, HelperTy::I64, HelperTy::I64],
    noreturn: false,
};
/// excl_lda<N>: I64(addr) -> I64(loaded value).
const EXCL_LDA: HelperSig = HelperSig { ret: HelperTy::I64, params: &[HelperTy::I64], noreturn: false };
/// excl_stl<N>: I64(addr) + I64(val) -> Void.
const EXCL_STL: HelperSig = HelperSig { ret: HelperTy::Void, params: &[HelperTy::I64, HelperTy::I64], noreturn: false };
const P2: HelperSig =
    HelperSig { ret: HelperTy::Void, params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32], noreturn: false };
const P3: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32, HelperTy::I32],
    noreturn: false,
};
const P4: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I32],
    noreturn: false,
};
const P5: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I32],
    noreturn: false,
};
const P6: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[
        HelperTy::CpuPtr,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
    ],
    noreturn: false,
};
const P7: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[
        HelperTy::CpuPtr,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
    ],
    noreturn: false,
};
const P8: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[
        HelperTy::CpuPtr,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
    ],
    noreturn: false,
};
/// ffi_sl_lds/sts/ldr: CpuPtr + 4 x I32 + I64(ea).
const PE4: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I64],
    noreturn: false,
};
/// ffi_sl_ldm/stm: CpuPtr + 5 x I32 + I64(ea).
const PE5: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[
        HelperTy::CpuPtr,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I64,
    ],
    noreturn: false,
};
/// ffi_sl_gen: CpuPtr + 14 x I32 + I64(bimm).
const PGEN: HelperSig = HelperSig {
    ret: HelperTy::Void,
    params: &[
        HelperTy::CpuPtr,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I32,
        HelperTy::I64,
    ],
    noreturn: false,
};

/// Look up a helper symbol's declared signature, if registered.
pub fn helper_sig(symbol: &str) -> Option<HelperSig> {
    HELPER_SIGS.iter().find(|(name, _)| *name == symbol).map(|(_, sig)| *sig)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Value(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinKind {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Shl,
    Lshr,
    Ashr,
    Ror,
    Mul,
    Udiv,
    Sdiv,
    Ult,
    MulHiU,
    MulHiS,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnKind {
    Not,
    Neg,
    Clz,
    Rbit,
}

/// Evaluate a `BinOp` at `width` bytes on already-masked-to-width
/// operands `a`/`b` (callers mask; out-of-range bits are masked here
/// too). This is the single definition of `BinOp` semantics, shared
/// by constant folding in `passes` and documented for the writer.
pub fn eval_binop(kind: BinKind, width: u8, a: u64, b: u64) -> u64 {
    let bits = width as u32 * 8;
    if bits == 0 || bits > 64 {
        return 0;
    }
    let mask: u64 = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let (a, b) = (a & mask, b & mask);
    let sext = |v: u64| -> i64 {
        let sh = 64 - bits;
        ((v << sh) as i64) >> sh
    };
    match kind {
        BinKind::Add => a.wrapping_add(b) & mask,
        BinKind::Sub => a.wrapping_sub(b) & mask,
        BinKind::And => a & b,
        BinKind::Or => a | b,
        BinKind::Xor => a ^ b,
        BinKind::Shl => (a << ((b as u32) % bits)) & mask,
        BinKind::Lshr => a >> ((b as u32) % bits),
        BinKind::Ashr => ((sext(a) >> ((b as u32) % bits)) as u64) & mask,
        BinKind::Ror => {
            let s = (b as u32) % bits;
            if s == 0 {
                a
            } else {
                ((a >> s) | (a << (bits - s))) & mask
            }
        }
        BinKind::Mul => a.wrapping_mul(b) & mask,
        BinKind::Udiv => a.checked_div(b).unwrap_or(0),
        BinKind::Sdiv => {
            let (x, y) = (sext(a), sext(b));
            let min = if bits >= 64 { i64::MIN } else { -(1i64 << (bits - 1)) };
            if y == 0 {
                0
            } else if x == min && y == -1 {
                a & mask
            } else {
                ((x / y) as u64) & mask
            }
        }
        BinKind::Ult => u64::from(a < b),
        BinKind::MulHiU => (((a as u128) * (b as u128)) >> 64) as u64,
        BinKind::MulHiS => {
            let (x, y) = (sext(a) as i128, sext(b) as i128);
            ((x * y) >> 64) as u64
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instr {
    LoadReg(u8),
    StoreReg(u8, Value),
    LoadV(u8),
    StoreV(u8, Value),
    /// Zero-extended lane load from a V register: bytes
    /// `[offset, offset + width)` of `v[reg]` (Task 6 explicit
    /// lane access mirroring the `VS*` views in runtime/simd.h).
    /// Producer (zero-extends to the i64 SSA value).
    LoadLane {
        reg: u8,
        offset: u8,
        width: u8,
    },
    /// Lane store of the low `width` bytes of `val` into bytes
    /// `[offset, offset + width)` of `v[reg]`; other bytes kept.
    StoreLane {
        reg: u8,
        offset: u8,
        width: u8,
        val: Value,
    },
    Const(u64, u8),
    BinOp(BinKind, u8, Value, Value),
    UnOp(UnKind, u8, Value),
    SetNzcv(Value),
    GetFlag(u8),
    MemLoad {
        width: u8,
        addr: Value,
    },
    MemStore {
        width: u8,
        addr: Value,
        val: Value,
    },
    CallGuest(Value),
    CallDispatch,
    CallHelper {
        symbol: String,
        args: Vec<Value>,
    },
    Select {
        cond: u8,
        a: Value,
        b: Value,
    },
    Branch(Value),
    CondBranch {
        cond: u8,
        target: Value,
    },
    Ret,
}

impl Instr {
    /// True if this instruction defines the next implicit SSA value.
    pub fn is_producer(&self) -> bool {
        matches!(
            self,
            Instr::LoadReg(_)
                | Instr::LoadV(_)
                | Instr::LoadLane { .. }
                | Instr::Const(..)
                | Instr::BinOp(..)
                | Instr::UnOp(..)
                | Instr::GetFlag(_)
                | Instr::MemLoad { .. }
                | Instr::Select { .. }
                | Instr::CallHelper { .. }
        )
    }

    /// SSA values this instruction reads, in operand order.
    pub fn operands(&self) -> Vec<Value> {
        match self {
            Instr::LoadReg(_)
            | Instr::LoadV(_)
            | Instr::LoadLane { .. }
            | Instr::Const(..)
            | Instr::GetFlag(_)
            | Instr::CallDispatch
            | Instr::Ret => Vec::new(),
            Instr::StoreReg(_, v)
            | Instr::StoreV(_, v)
            | Instr::StoreLane { val: v, .. }
            | Instr::SetNzcv(v)
            | Instr::UnOp(_, _, v)
            | Instr::CallGuest(v)
            | Instr::Branch(v) => vec![*v],
            Instr::BinOp(_, _, a, b) => vec![*a, *b],
            Instr::MemLoad { addr, .. } => vec![*addr],
            Instr::MemStore { addr, val, .. } => vec![*addr, *val],
            Instr::CallHelper { args, .. } => args.clone(),
            Instr::Select { a, b, .. } => vec![*a, *b],
            Instr::CondBranch { target, .. } => vec![*target],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminator {
    Branch(u64),
    CondBranch(u8, u64, u64),
    /// Direct `bl`: `(target guest function, fallthrough guest
    /// address)`. The fallthrough is the next instruction after the
    /// `bl`; it is internal (must name a block) when inside
    /// `[entry, highest block address]`, otherwise external and
    /// allowed explicitly (see module docs / `verify`).
    Call(u64, u64),
    Ret,
    Fallthrough(u64),
    /// `br Xn`: tail-dispatch through the value (sem stores it to pc
    /// first). No in-function successor.
    Indirect(Value),
    /// Resolved jump-table `br Xn` (Task 10): `(br-register value,
    /// value -> target-block map)`. Sem stores the value to pc
    /// first, so the default path falls through to Indirect-style
    /// dispatch with pc already stored (mirroring gen.py's
    /// `switch {cases} default: break; pc=target; dispatch`).
    /// Map values are in-function blocks (`verify` rejects others,
    /// via `block_targets`); targets outside the function are not
    /// in the map and reach the default dispatch.
    Switch(Value, std::collections::BTreeMap<u64, u64>),
    /// Direct `b` to a target outside this function's blocks (a tail
    /// call to another guest function). No successor.
    TailCall(u64),
    /// Taken when the predicate value != 0 (cbz/tbz/cbnz/tbnz tests).
    CondBranchVal(Value, u64, u64),
    /// Trap at the guest pc. Noreturn. `brk: Some(imm16)` is a
    /// `brk` (writer emits `rt_brk(cpu, imm, pc)`, oracle
    /// `tools/lifter.py:311`); `brk: None` is a fallthrough trap
    /// word (writer emits `rt_udf(cpu, pc)`).
    Trap {
        pc: u64,
        brk: Option<u32>,
    },
}

impl Terminator {
    /// In-function block addresses this terminator can fall into.
    ///
    /// `Call` is excluded wholesale: neither its guest-function
    /// target nor its fallthrough appears here, even when the
    /// fallthrough names an in-function block. That in-function
    /// edge comes from the explicit fallthrough field
    /// (`Terminator::Call(_, fallthrough)`), which `verify`
    /// checks separately (an internal fallthrough must name a
    /// block; an external one is allowed and dispatches at
    /// write time). Consumers building CFG edges must add that
    /// field themselves; do not rely on `block_targets()` alone
    /// for `Call`.
    ///
    /// `CondBranch`/`CondBranchVal` targets may be external
    /// (outside the function's blocks, Task 7): such an entry names
    /// no block and dispatches at write time. `verify` accepts it
    /// only outside `[entry, highest block address]`; in-range
    /// non-block cond targets are `BadTerminatorTarget`. CFG-edge
    /// consumers must filter to existing blocks.
    pub fn block_targets(&self) -> Vec<u64> {
        match self {
            Terminator::Branch(t) | Terminator::Fallthrough(t) => vec![*t],
            Terminator::CondBranch(_, taken, fall) | Terminator::CondBranchVal(_, taken, fall) => {
                vec![*taken, *fall]
            }
            Terminator::Switch(_, map) => map.values().copied().collect(),
            // `Call`'s fallthrough may be external; `verify` checks
            // it separately (internal fallthroughs must name a block).
            Terminator::Call(..)
            | Terminator::Ret
            | Terminator::Indirect(_)
            | Terminator::TailCall(_)
            | Terminator::Trap { .. } => Vec::new(),
        }
    }

    /// SSA values this terminator reads.
    pub fn operands(&self) -> Vec<Value> {
        match self {
            Terminator::Indirect(v) | Terminator::CondBranchVal(v, _, _) | Terminator::Switch(v, _) => vec![*v],
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirBlock {
    pub addr: u64,
    pub instrs: Vec<Instr>,
    pub terminator: Terminator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirFunction {
    pub entry: u64,
    pub blocks: Vec<MirBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirError {
    EmptyFunction,
    DuplicateBlock(u64),
    EntryMismatch { entry: u64, first: u64 },
    UseBeforeDef { block: u64, value: Value },
    BadTerminatorTarget { block: u64, target: u64 },
    InvalidWidth { block: u64, width: u8 },
    InvalidReg { block: u64, reg: u8 },
    InvalidFlag(u8),
    InvalidCond(u8),
}

impl std::fmt::Display for MirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MirError::EmptyFunction => write!(f, "function has no blocks"),
            MirError::DuplicateBlock(a) => write!(f, "duplicate block {a:#x}"),
            MirError::EntryMismatch { entry, first } => {
                write!(f, "entry {entry:#x} is not first block {first:#x}")
            }
            MirError::UseBeforeDef { block, value } => {
                write!(f, "value {} used in block {block:#x} before/outside its definition", value.0)
            }
            MirError::BadTerminatorTarget { block, target } => {
                write!(f, "block {block:#x} terminates to nonexistent block {target:#x}")
            }
            MirError::InvalidWidth { block, width } => {
                write!(f, "block {block:#x} has invalid width {width}")
            }
            MirError::InvalidReg { block, reg } => {
                write!(f, "block {block:#x} has invalid register index {reg}")
            }
            MirError::InvalidFlag(i) => write!(f, "invalid GetFlag index {i}"),
            MirError::InvalidCond(c) => write!(f, "invalid condition code {c}"),
        }
    }
}

impl std::error::Error for MirError {}

/// The dominator tree of a graph entered at node 0 (Cooper, Harvey and Kennedy's algorithm), numbered so that a query
/// is two comparisons. Functions here reach thousands of blocks: a set of dominators per block took seconds.
struct Dominators {
    /// Tree entry and exit times; `(0, 0)` for a node that can't be reached.
    span: Vec<(u32, u32)>,
}

impl Dominators {
    fn new(succs: &[Vec<usize>]) -> Self {
        const NONE: usize = usize::MAX;
        let n = succs.len();
        // reverse postorder of what node 0 reaches
        let mut order = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some((x, next)) = stack.last_mut() {
            if let Some(&s) = succs[*x].get(*next) {
                *next += 1;
                if !seen[s] {
                    seen[s] = true;
                    stack.push((s, 0));
                }
            } else {
                order.push(*x);
                stack.pop();
            }
        }
        order.reverse();
        let mut rank = vec![NONE; n];
        for (i, &x) in order.iter().enumerate() {
            rank[x] = i;
        }
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
        for (i, &x) in order.iter().enumerate() {
            for &s in &succs[x] {
                preds[rank[s]].push(i);
            }
        }
        // immediate dominators, all in ranks (a node's idom always has a smaller one)
        let mut idom = vec![NONE; order.len()];
        idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for i in 1..order.len() {
                let mut new = NONE;
                for &p in &preds[i] {
                    if idom[p] == NONE {
                        continue;
                    }
                    if new == NONE {
                        new = p;
                        continue;
                    }
                    let mut q = p;
                    while q != new {
                        while q > new {
                            q = idom[q];
                        }
                        while new > q {
                            new = idom[new];
                        }
                    }
                }
                if idom[i] != new {
                    idom[i] = new;
                    changed = true;
                }
            }
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
        for i in 1..order.len() {
            children[idom[i]].push(i);
        }
        let mut span = vec![(0, 0); n];
        let mut time = 1;
        let mut stack = vec![(0usize, 0usize)];
        span[order[0]].0 = time;
        while let Some((i, next)) = stack.last_mut() {
            time += 1;
            if let Some(&c) = children[*i].get(*next) {
                *next += 1;
                span[order[c]].0 = time;
                stack.push((c, 0));
            } else {
                span[order[*i]].1 = time;
                stack.pop();
            }
        }
        Dominators { span }
    }

    /// Whether every path from node 0 to `b` goes through `a` (false when `b` can't be reached).
    fn dominates(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.span[a], self.span[b]);
        a.0 != 0 && b.0 != 0 && a.0 <= b.0 && b.1 <= a.1
    }
}

/// Verify SSA dominance of uses, terminator target existence and
/// operand-width/index validity. A use is valid when its definition
/// precedes it in the same block or lies in a dominating block.
/// For `Terminator::Call`, an internal fallthrough (in `[entry,
/// highest block address]`) must name an existing block; an
/// external fallthrough (outside that span, e.g. `bl` last in the
/// function) is allowed explicitly — the writer dispatches the
/// return to it. The same rule applies per-side to
/// `CondBranch`/`CondBranchVal` targets (Task 7): a cond target
/// must name a block or lie outside that span (external →
/// dispatch at write time); an in-range non-block cond target is
/// `BadTerminatorTarget`.
pub fn verify(f: &MirFunction) -> Result<(), MirError> {
    use std::collections::BTreeMap;

    if f.blocks.is_empty() {
        return Err(MirError::EmptyFunction);
    }
    let mut index_of: BTreeMap<u64, usize> = BTreeMap::new();
    for (i, b) in f.blocks.iter().enumerate() {
        if index_of.insert(b.addr, i).is_some() {
            return Err(MirError::DuplicateBlock(b.addr));
        }
    }
    if f.blocks[0].addr != f.entry {
        return Err(MirError::EntryMismatch { entry: f.entry, first: f.blocks[0].addr });
    }
    let highest = f.blocks.iter().map(|x| x.addr).max().unwrap();
    let valid_width = |w: u8| matches!(w, 1 | 2 | 4 | 8);
    // Structural checks: widths, register/flag/cond indices, targets.
    for b in &f.blocks {
        for ins in &b.instrs {
            match ins {
                Instr::LoadReg(r) | Instr::StoreReg(r, _) => {
                    if *r > REG_FPSR {
                        return Err(MirError::InvalidReg { block: b.addr, reg: *r });
                    }
                }
                Instr::LoadV(r) | Instr::StoreV(r, _) => {
                    if *r >= 32 {
                        return Err(MirError::InvalidReg { block: b.addr, reg: *r });
                    }
                }
                Instr::LoadLane { reg, offset, width } | Instr::StoreLane { reg, offset, width, .. } => {
                    if *reg >= 32 {
                        return Err(MirError::InvalidReg { block: b.addr, reg: *reg });
                    }
                    if !valid_width(*width) || *offset as u16 + *width as u16 > 16 {
                        return Err(MirError::InvalidWidth { block: b.addr, width: *width });
                    }
                }
                Instr::Const(_, w) => {
                    if !valid_width(*w) {
                        return Err(MirError::InvalidWidth { block: b.addr, width: *w });
                    }
                }
                Instr::BinOp(kind, w, ..) => {
                    let bad = !valid_width(*w) || (matches!(kind, BinKind::MulHiU | BinKind::MulHiS) && *w != 8);
                    if bad {
                        return Err(MirError::InvalidWidth { block: b.addr, width: *w });
                    }
                }
                Instr::UnOp(_, w, _) => {
                    if !valid_width(*w) {
                        return Err(MirError::InvalidWidth { block: b.addr, width: *w });
                    }
                }
                Instr::MemLoad { width, .. } | Instr::MemStore { width, .. } => {
                    if !valid_width(*width) {
                        return Err(MirError::InvalidWidth { block: b.addr, width: *width });
                    }
                }
                Instr::GetFlag(i) => {
                    if flag_bit(*i).is_none() {
                        return Err(MirError::InvalidFlag(*i));
                    }
                }
                Instr::Select { cond, .. } | Instr::CondBranch { cond, .. } if *cond > 15 => {
                    return Err(MirError::InvalidCond(*cond));
                }
                _ => {}
            }
        }
        if let Terminator::CondBranch(cond, ..) = &b.terminator {
            if *cond > 15 {
                return Err(MirError::InvalidCond(*cond));
            }
        }
        let cond_term = matches!(b.terminator, Terminator::CondBranch(..) | Terminator::CondBranchVal(..));
        for t in b.terminator.block_targets() {
            if index_of.contains_key(&t) {
                continue;
            }
            // Task 7 locked rule: a cond target must name a block
            // or lie outside [entry, highest block] (external ->
            // dispatch at write time). In-range non-blocks reject.
            let external = cond_term && !(f.entry <= t && t <= highest);
            if !external {
                return Err(MirError::BadTerminatorTarget { block: b.addr, target: t });
            }
        }
        if let Terminator::Call(_, fall) = &b.terminator {
            let internal = f.entry <= *fall && *fall <= highest;
            if internal && !index_of.contains_key(fall) {
                return Err(MirError::BadTerminatorTarget { block: b.addr, target: *fall });
            }
        }
    }

    // SSA definition locations under implicit producer numbering.
    let mut def_loc: Vec<(usize, usize)> = Vec::new(); // (by value number)
    for (bi, b) in f.blocks.iter().enumerate() {
        for (ii, ins) in b.instrs.iter().enumerate() {
            if ins.is_producer() {
                def_loc.push((bi, ii));
            }
        }
    }

    // Reachable CFG + dominators. A `Call` terminator's explicit
    // fallthrough is a successor only when it names a block here
    // (internal); an external fallthrough has no in-function edge.
    let succ = |b: &MirBlock| -> Vec<usize> {
        let mut v: Vec<usize> = b.terminator.block_targets().iter().filter_map(|t| index_of.get(t).copied()).collect();
        if let Terminator::Call(_, fall) = &b.terminator {
            if let Some(&idx) = index_of.get(fall) {
                v.push(idx);
            }
        }
        v
    };
    let succs: Vec<Vec<usize>> = f.blocks.iter().map(succ).collect();
    let dom = Dominators::new(&succs);

    let check_use = |v: Value, bi: usize, ii: usize| -> Result<(), MirError> {
        let bad = || MirError::UseBeforeDef { block: f.blocks[bi].addr, value: v };
        match def_loc.get(v.0 as usize) {
            None => Err(bad()),
            Some(&(db, di)) => {
                if db == bi {
                    if di < ii {
                        Ok(())
                    } else {
                        Err(bad())
                    }
                } else if dom.dominates(db, bi) {
                    Ok(())
                } else {
                    Err(bad())
                }
            }
        }
    };
    for (bi, b) in f.blocks.iter().enumerate() {
        for (ii, ins) in b.instrs.iter().enumerate() {
            for v in ins.operands() {
                check_use(v, bi, ii)?;
            }
        }
        for v in b.terminator.operands() {
            check_use(v, bi, b.instrs.len())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dominators against the definition (remove `a`: can `b` still be reached?), on random graphs with loops,
    /// self-edges, repeated edges and unreachable nodes.
    #[test]
    fn dominators_match_the_definition() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let reach = |succs: &[Vec<usize>], without: Option<usize>| {
            let mut seen = vec![false; succs.len()];
            let mut stack = if without == Some(0) { vec![] } else { vec![0] };
            while let Some(x) = stack.pop() {
                if !std::mem::replace(&mut seen[x], true) {
                    stack.extend(succs[x].iter().copied().filter(|&s| Some(s) != without));
                }
            }
            seen
        };
        for _ in 0..400 {
            let n = 1 + rnd(14);
            let succs: Vec<Vec<usize>> = (0..n).map(|_| (0..rnd(4)).map(|_| rnd(n)).collect()).collect();
            let dom = Dominators::new(&succs);
            let reached = reach(&succs, None);
            for a in 0..n {
                let without = reach(&succs, Some(a));
                for b in 0..n {
                    assert_eq!(dom.dominates(a, b), reached[b] && !without[b], "{a} over {b} in {succs:?}");
                }
            }
        }
    }

    fn wellformed() -> MirFunction {
        // v0 = const 2; v1 = const 3; v2 = v0 + v1; x0 = v2; ret block
        // 0x1000 cond-branches to 0x1008, falls through to 0x1004.
        MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock {
                    addr: 0x1000,
                    instrs: vec![
                        Instr::Const(2, 8),
                        Instr::Const(3, 8),
                        Instr::BinOp(BinKind::Add, 8, Value(0), Value(1)),
                        Instr::StoreReg(0, Value(2)),
                    ],
                    terminator: Terminator::CondBranch(0, 0x1008, 0x1004),
                },
                MirBlock {
                    addr: 0x1004,
                    instrs: vec![Instr::LoadReg(1), Instr::StoreReg(2, Value(3))],
                    terminator: Terminator::Branch(0x1008),
                },
                MirBlock { addr: 0x1008, instrs: vec![], terminator: Terminator::Ret },
            ],
        }
    }

    #[test]
    fn verify_accepts_wellformed() {
        verify(&wellformed()).unwrap();
    }

    #[test]
    fn verify_rejects_use_before_def() {
        let mut f = wellformed();
        // v2 is stored before the BinOp defining it.
        f.blocks[0].instrs =
            vec![Instr::Const(2, 8), Instr::StoreReg(0, Value(2)), Instr::BinOp(BinKind::Add, 8, Value(0), Value(0))];
        assert!(matches!(verify(&f), Err(MirError::UseBeforeDef { block: 0x1000, value: Value(2) })));
    }

    #[test]
    fn verify_rejects_bad_target() {
        let mut f = wellformed();
        f.blocks[0].terminator = Terminator::Branch(0xdead);
        assert!(matches!(verify(&f), Err(MirError::BadTerminatorTarget { block: 0x1000, target: 0xdead })));
    }

    #[test]
    fn verify_rejects_call_internal_fallthrough_no_block() {
        // Call fallthrough 0x1004 is internal (entry..=highest block
        // 0x1008) but names no block.
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock { addr: 0x1000, instrs: vec![], terminator: Terminator::Call(0x2000, 0x1004) },
                MirBlock { addr: 0x1008, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        assert!(matches!(verify(&f), Err(MirError::BadTerminatorTarget { block: 0x1000, target: 0x1004 })));
    }

    #[test]
    fn verify_accepts_call_external_fallthrough() {
        // `bl` as the function's last instruction: fallthrough
        // 0x1004 is beyond the highest (only) block 0x1000, hence
        // external and allowed explicitly.
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock { addr: 0x1000, instrs: vec![], terminator: Terminator::Call(0x2000, 0x1004) }],
        };
        verify(&f).unwrap();
    }

    #[test]
    fn verify_accepts_external_cond_target() {
        // CondBranch taken 0x2000 lies outside [entry, highest
        // block] (0x1000..=0x1004): external -> dispatch, allowed
        // explicitly (Phase-2 Task 7, locked verify rule).
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock { addr: 0x1000, instrs: vec![], terminator: Terminator::CondBranch(0, 0x2000, 0x1004) },
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        verify(&f).unwrap();
        // CondBranchVal fallthrough beyond the only block (0x1000)
        // is external too; the taken side names the entry block.
        let f2 = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![Instr::Const(1, 8)],
                terminator: Terminator::CondBranchVal(Value(0), 0x1000, 0x1004),
            }],
        };
        verify(&f2).unwrap();
    }

    #[test]
    fn verify_rejects_inrange_nonblock_cond_target() {
        // Taken 0x1008 is inside [0x1000, highest block 0x1010] but
        // names no block: still BadTerminatorTarget (locked rule).
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock { addr: 0x1000, instrs: vec![], terminator: Terminator::CondBranch(0, 0x1008, 0x1004) },
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
                MirBlock { addr: 0x1010, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        assert!(matches!(verify(&f), Err(MirError::BadTerminatorTarget { block: 0x1000, target: 0x1008 })));
    }

    #[test]
    fn verify_rejects_bad_store_width() {
        let mut f = wellformed();
        f.blocks[0].instrs.push(Instr::MemStore { width: 3, addr: Value(0), val: Value(1) });
        assert!(matches!(verify(&f), Err(MirError::InvalidWidth { .. })));
    }

    #[test]
    fn verify_accepts_switch_to_blocks() {
        // v0 = const; entry switch {v0 -> 0x1004} default dispatch;
        // target block rets.
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock {
                    addr: 0x1000,
                    instrs: vec![Instr::Const(0x1004, 8)],
                    terminator: Terminator::Switch(Value(0), std::collections::BTreeMap::from([(0x1004, 0x1004)])),
                },
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        verify(&f).unwrap();
        // block_targets are the map values; operands() is the switch
        // value (passes/DCE must treat it as a read).
        assert_eq!(f.blocks[0].terminator.block_targets(), vec![0x1004]);
        assert_eq!(f.blocks[0].terminator.operands(), vec![Value(0)]);
    }

    #[test]
    fn verify_rejects_switch_nonblock_target() {
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![Instr::Const(0x1004, 8)],
                terminator: Terminator::Switch(Value(0), std::collections::BTreeMap::from([(0x1004, 0x1004)])),
            }],
        };
        assert!(matches!(verify(&f), Err(MirError::BadTerminatorTarget { .. })));
    }

    #[test]
    fn flag_mapping_matches_mkflags() {
        // GetFlag indices map to MKFLAGS bits (cpu.h:125-126):
        // C=0 at bit 29, V=1 at bit 28, Z=2 at bit 30, N=3 at bit 31.
        assert_eq!((FLAG_C, flag_bit(FLAG_C)), (0, Some(29)));
        assert_eq!((FLAG_V, flag_bit(FLAG_V)), (1, Some(28)));
        assert_eq!((FLAG_Z, flag_bit(FLAG_Z)), (2, Some(30)));
        assert_eq!((FLAG_N, flag_bit(FLAG_N)), (3, Some(31)));
        assert_eq!(flag_bit(4), None);
        // mkflags layout: each flag alone lands on its GetFlag bit.
        assert_eq!(mkflags(1, 0, 0, 0), 1 << flag_bit(FLAG_N).unwrap());
        assert_eq!(mkflags(0, 1, 0, 0), 1 << flag_bit(FLAG_Z).unwrap());
        assert_eq!(mkflags(0, 0, 1, 0), 1 << flag_bit(FLAG_C).unwrap());
        assert_eq!(mkflags(0, 0, 0, 1), 1 << flag_bit(FLAG_V).unwrap());
    }

    #[test]
    fn eval_cond_all_conditions() {
        // Oracle written directly from COND_* (cpu.h:110-123) plus
        // cond>=14 unconditional (lifter.py:676-677), extracting bits
        // at their MKFLAGS positions 31/30/29/28.
        for nibble in 0..16u32 {
            let nzcv = nibble << 28;
            let n = (nzcv >> 31) & 1 == 1;
            let z = (nzcv >> 30) & 1 == 1;
            let c = (nzcv >> 29) & 1 == 1;
            let v = (nzcv >> 28) & 1 == 1;
            let expected = [
                z,               // 0 eq
                !z,              // 1 ne
                c,               // 2 cs
                !c,              // 3 cc
                n,               // 4 mi
                !n,              // 5 pl
                v,               // 6 vs
                !v,              // 7 vc
                c && !z,         // 8 hi
                !(c && !z),      // 9 ls
                n == v,          // 10 ge
                n != v,          // 11 lt
                !z && n == v,    // 12 gt
                !(!z && n == v), // 13 le
                true,            // 14 al
                true,            // 15 nv (lifter treats >=14 as unconditional)
            ];
            for cond in 0..16u8 {
                assert_eq!(eval_cond(cond, nzcv), expected[cond as usize], "cond {cond} nzcv {nzcv:#010x}");
            }
        }
    }

    #[test]
    fn helper_registry_has_runtime_sigs() {
        // Seeded from runtime/cpu.h:36-67 prototypes; Task 6 adds ffi_*.
        let d = helper_sig("rt_dispatch").expect("rt_dispatch registered");
        assert_eq!(d.ret, HelperTy::Void);
        assert_eq!(d.params, &[HelperTy::CpuPtr]);
        let h = helper_sig("rt_hook").expect("rt_hook registered");
        assert_eq!(h.ret, HelperTy::I32);
        assert_eq!(h.params, &[HelperTy::CpuPtr, HelperTy::I64]);
        let u = helper_sig("rt_udf").expect("rt_udf registered");
        assert_eq!(u.ret, HelperTy::Void);
        assert_eq!(u.params, &[HelperTy::CpuPtr, HelperTy::I64]);
        assert!(u.noreturn, "rt_udf is noreturn (cpu.h:42)");
        let b = helper_sig("rt_brk").expect("rt_brk registered");
        assert_eq!(b.ret, HelperTy::Void);
        assert_eq!(b.params, &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I64]);
        assert!(b.noreturn, "rt_brk is noreturn (cpu.h:41)");
        let s = helper_sig("rt_svc").expect("rt_svc registered");
        assert_eq!(s.params, &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I64]);
        assert!(!s.noreturn);
        assert!(!d.noreturn && !h.noreturn);
        let f = helper_sig("ffi_fp_op_s").expect("ffi_fp_op_s registered");
        assert_eq!(f.params, &[HelperTy::CpuPtr, HelperTy::I32, HelperTy::I32, HelperTy::I32, HelperTy::I32]);
        assert_eq!(helper_sig("ffi_sl_gen").unwrap().params.len(), 16);
        assert_eq!(helper_sig("ffi_simd_crc32").unwrap().ret, HelperTy::I32);
        let p = helper_sig("fnprof_hit").expect("fnprof_hit registered");
        assert_eq!(p.ret, HelperTy::Void);
        assert_eq!(p.params, &[HelperTy::I64, HelperTy::I64, HelperTy::I64]);
        assert_eq!(helper_sig("no_such_helper"), None);
    }

    #[test]
    fn patch_helper_registry_has_rt_sigs() {
        // Phase-2 Task 3: the 17 rt_* patch helpers, signatures
        // verified against runtime/hle/{framepace,widescreen,
        // sound_list,sound_mix,hooks}.c definitions.
        let f32_to_f32 = [
            "rt_frame_interval_avg",
            "rt_frame_timestep",
            "rt_frame_period",
            "rt_g3d_cull_aspect",
            "rt_actor_cull_aspect",
        ];
        for sym in f32_to_f32 {
            let sig = helper_sig(sym).unwrap_or_else(|| panic!("{sym} registered"));
            assert_eq!(sig.ret, HelperTy::F32, "{sym}");
            assert_eq!(sig.params, &[HelperTy::F32], "{sym}");
        }
        let s = helper_sig("rt_sound_list_first").unwrap();
        assert_eq!(s.ret, HelperTy::I64);
        assert_eq!(s.params, &[HelperTy::I64, HelperTy::I64]);
        let s = helper_sig("rt_sound_list_next").unwrap();
        assert_eq!(s.ret, HelperTy::I64);
        assert_eq!(s.params, &[HelperTy::I64, HelperTy::I64]);
        let s = helper_sig("rt_sound_info_append_check").unwrap();
        assert_eq!(s.ret, HelperTy::Void);
        assert_eq!(s.params, &[HelperTy::I64, HelperTy::I64, HelperTy::I64]);
        let s = helper_sig("rt_sound_player_seen").unwrap();
        assert_eq!(s.ret, HelperTy::Void);
        assert_eq!(s.params, &[HelperTy::I64]);
        let s = helper_sig("rt_sound_player_gain").unwrap();
        assert_eq!(s.ret, HelperTy::F32);
        assert_eq!(s.params, &[HelperTy::I64]);
        let s = helper_sig("rt_battle_music_level").unwrap();
        assert_eq!(s.ret, HelperTy::I32);
        assert_eq!(s.params, &[HelperTy::I32, HelperTy::I64]);
        for (sym, ret) in [
            ("rt_ss_invincible", HelperTy::I32),
            ("rt_ss_move_speed", HelperTy::F32),
            ("rt_ss_run_speed", HelperTy::F32),
            ("rt_ss_beetle", HelperTy::I32),
            ("rt_ss_hit_range", HelperTy::I32),
            ("rt_ss_game_speed", HelperTy::F32),
        ] {
            let sig = helper_sig(sym).unwrap_or_else(|| panic!("{sym} registered"));
            assert_eq!(sig.ret, ret, "{sym}");
            assert!(sig.params.is_empty(), "{sym}");
        }
    }
}
