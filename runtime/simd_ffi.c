// Extern shim TU for Rust-builder (.ll) units: noinline wrappers
// around the always_inline helpers in simd.h/simd_fp.h (design 5.4).
// Each wrapper cites the tools/simd.rs emission site whose
// statement it reproduces; register-number parameters index
// c->v[]/c->x[] exactly as the emitted statement did.
#include "simd_ffi.h"

#include "simd.h"

#define NI __attribute__((noinline))

// Port of SimdC._pair_idx (simd.rs:401-409): shuffle lane indices
// into the concatenated (a, b) lane source.
static void pair_idx(int Q, int sz, int *ev, int *od) {
    int ne = (8 << Q) >> sz, NL = 16 >> sz;
    int src[32];
    for (int i = 0; i < ne; i++) src[i] = i;
    for (int i = 0; i < ne; i++) src[ne + i] = NL + i;
    for (int k = 0; k < ne; k++) ev[k] = src[2 * k];
    for (int k = 0; k < ne; k++) od[k] = src[2 * k + 1];
}

// Lane `idx` of the concatenated (a, b) sources (SHUF(a, b, idx) semantics).
static uint64_t concat_lane(const u128 *a, const u128 *b, int sz, int idx) {
    int NL = 16 >> sz;
    return idx < NL ? lget(a, sz, idx) : lget(b, sz, idx - NL);
}

// cond_expr (simd.rs:40-41) over the COND_* macros (cpu.h:110-123).
static int ffi_cond(Cpu *c, int cond) {
    switch (cond) {
    case 0: return COND_EQ(c);
    case 1: return COND_NE(c);
    case 2: return COND_CS(c);
    case 3: return COND_CC(c);
    case 4: return COND_MI(c);
    case 5: return COND_PL(c);
    case 6: return COND_VS(c);
    case 7: return COND_VC(c);
    case 8: return COND_HI(c);
    case 9: return COND_LS(c);
    case 10: return COND_GE(c);
    case 11: return COND_LT(c);
    case 12: return COND_GT(c);
    case 13: return COND_LE(c);
    default: return 1;
    }
}

// ---- identical-signature wrappers (simd.h helpers)
NI void ffi_fp_op_s(Cpu *c, int op, int d, int n, int m) { fp_op_s(c, op, d, n, m); } // simd.rs:891
NI void ffi_fp_op_d(Cpu *c, int op, int d, int n, int m) { fp_op_d(c, op, d, n, m); } // simd.rs:891
NI void ffi_fp_fma_s(Cpu *c, int na, int nn, int d, int n, int m, int a) { fp_fma_s(c, na, nn, d, n, m, a); } // simd.rs:882
NI void ffi_fp_fma_d(Cpu *c, int na, int nn, int d, int n, int m, int a) { fp_fma_d(c, na, nn, d, n, m, a); } // simd.rs:882
NI void ffi_sl_gen(Cpu *c, int op, int sz, int ne, int d, int szd, int offd, int keep, int n, int szn, int offn,
                   int m, int szm, int offm, int bidx, uint64_t bimm) {
    sl_gen(c, op, sz, ne, d, szd, offd, keep, n, szn, offn, m, szm, offm, bidx, bimm);
} // simd.rs:44-46 (gen/same call sites throughout)
NI void ffi_sl_addlp(Cpu *c, int u, int acc, int Q, int sz, int d, int n) { sl_addlp(c, u, acc, Q, sz, d, n); } // simd.rs:531
NI void ffi_sl_across(Cpu *c, int op, int u, int Q, int sz, int d, int n) { sl_across(c, op, u, Q, sz, d, n); } // simd.rs:693
NI void ffi_sl_pmull64(Cpu *c, int part, int d, int n, int m) { sl_pmull64(c, part, d, n, m); } // simd.rs:483
NI void ffi_sv_tbl(Cpu *c, int Q, int len, int tbx, int d, int n, int m) { sv_tbl(c, Q, len, tbx, d, n, m); } // simd.rs:323
NI void ffi_sv_aes(Cpu *c, int op, int d, int n) { sv_aes(c, op, d, n); } // simd.rs:209
NI void ffi_sv_sha1hash(Cpu *c, int op, int d, int n, int m) { sv_sha1hash(c, op, d, n, m); } // simd.rs:216
NI void ffi_sv_sha256hash(Cpu *c, int part1, int d, int n, int m) { sv_sha256hash(c, part1, d, n, m); } // simd.rs:220
NI void ffi_sv_sha_misc(Cpu *c, int op, int d, int n, int m) { sv_sha_misc(c, op, d, n, m); } // simd.rs:218,222,232
NI void ffi_sv_fred_s(Cpu *c, int op, int d, int n) { sv_fred_s(c, op, d, n); } // simd.rs:689
NI void ffi_sv_fcvtl(Cpu *c, int sz, int part, int d, int n) { sv_fcvtl(c, sz, part, d, n); } // simd.rs:615
NI void ffi_sv_fcvtn(Cpu *c, int sz, int part, int odd, int d, int n) { sv_fcvtn(c, sz, part, odd, d, n); } // simd.rs:610,614
NI void ffi_sl_ldm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea) { sl_ldm(c, Q, sz, selem, rpt, t, ea); } // simd.rs:1113
NI void ffi_sl_stm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea) { sl_stm(c, Q, sz, selem, rpt, t, ea); } // simd.rs:1113
NI void ffi_sl_lds(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea) { sl_lds(c, sz, selem, idx, t, ea); } // simd.rs:1140
NI void ffi_sl_sts(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea) { sl_sts(c, sz, selem, idx, t, ea); } // simd.rs:1140
NI void ffi_sl_ldr(Cpu *c, int Q, int sz, int selem, int t, uint64_t ea) { sl_ldr(c, Q, sz, selem, t, ea); } // simd.rs:1122

// ---- SV_FOP_* macro equivalents (simd.h:603-604 SV_FOP_S/D)
NI void ffi_sv_fop_s(Cpu *c, int op, int neg, int Q, int d, int n, int m) {
    vf32 a = VQ(vf32, Q, n);
    if (neg) a = vneg_s(a);
    SV_FOP_S(op, Q, d, a, VQ(vf32, Q, m), (vf32){});
} // simd.rs:465-467 (RECPS/RSQRTS negates first operand, :466)
NI void ffi_sv_fop_d(Cpu *c, int op, int neg, int Q, int d, int n, int m) {
    vf64 a = VQ(vf64, Q, n);
    if (neg) a = vneg_d(a);
    SV_FOP_D(op, Q, d, a, VQ(vf64, Q, m), (vf64){});
} // simd.rs:465-467
NI void ffi_sv_fop_madd_s(Cpu *c, int neg, int Q, int d, int n, int m) {
    vf32 a = VQ(vf32, Q, n);
    if (neg) a = vneg_s(a);
    SV_FOP_S(FOP_MADD, Q, d, VQ(vf32, Q, d), a, VQ(vf32, Q, m));
} // simd.rs:460-461 (FMLA/FMLS)
NI void ffi_sv_fop_madd_d(Cpu *c, int neg, int Q, int d, int n, int m) {
    vf64 a = VQ(vf64, Q, n);
    if (neg) a = vneg_d(a);
    SV_FOP_D(FOP_MADD, Q, d, VQ(vf64, Q, d), a, VQ(vf64, Q, m));
} // simd.rs:460-461
NI void ffi_sv_fop_pair_s(Cpu *c, int op, int Q, int d, int n, int m) {
    int ev[16], od[16];
    pair_idx(Q, 2, ev, od); // _pair_idx(Q, 2 + sz), sz = 0 for s
    vf32 A = {}, B = {};
    u128 a = c->v[n], b = c->v[m];
    int ne = (8 << Q) >> 2;
    for (int i = 0; i < ne; i++) {
        A[i] = fv_s((uint32_t)concat_lane(&a, &b, 2, ev[i]));
        B[i] = fv_s((uint32_t)concat_lane(&a, &b, 2, od[i]));
    }
    SV_FOP_S(op, Q, d, A, B, (vf32){});
} // simd.rs:457-459 (FPAIRV)
NI void ffi_sv_fop_pair_d(Cpu *c, int op, int Q, int d, int n, int m) {
    int ev[16], od[16];
    pair_idx(Q, 3, ev, od);
    vf64 A = {}, B = {};
    u128 a = c->v[n], b = c->v[m];
    int ne = (8 << Q) >> 3;
    for (int i = 0; i < ne; i++) {
        A[i] = fv_d(concat_lane(&a, &b, 3, ev[i]));
        B[i] = fv_d(concat_lane(&a, &b, 3, od[i]));
    }
    SV_FOP_D(op, Q, d, A, B, (vf64){});
} // simd.rs:457-459
NI void ffi_fp_idx_mul_s(Cpu *c, int op, int Q, int d, int n, int m, int idx) {
    SV_FOP_S(op, Q, d, VQ(vf32, Q, n), vsplat_s(VREG(vf32, m), idx, Q), (vf32){});
} // simd.rs:833-835 (indexed FP mul)
NI void ffi_fp_idx_mul_d(Cpu *c, int op, int Q, int d, int n, int m, int idx) {
    SV_FOP_D(op, Q, d, VQ(vf64, Q, n), vsplat_d(VREG(vf64, m), idx, Q), (vf64){});
} // simd.rs:833-835
NI void ffi_fp_idx_madd_s(Cpu *c, int neg, int Q, int d, int n, int m, int idx) {
    vf32 a = VQ(vf32, Q, n);
    if (neg) a = vneg_s(a);
    SV_FOP_S(FOP_MADD, Q, d, VQ(vf32, Q, d), a, vsplat_s(VREG(vf32, m), idx, Q));
} // simd.rs:836-837 (indexed FP madd)
NI void ffi_fp_idx_madd_d(Cpu *c, int neg, int Q, int d, int n, int m, int idx) {
    vf64 a = VQ(vf64, Q, n);
    if (neg) a = vneg_d(a);
    SV_FOP_D(FOP_MADD, Q, d, VQ(vf64, Q, d), a, vsplat_d(VREG(vf64, m), idx, Q));
} // simd.rs:836-837
NI void ffi_fp3_op_s(Cpu *c, int op, int neg, int d, int n, int m) {
    float x = neg ? neg_s(VSF32(n)) : VSF32(n);
    FP_SETS(d, op_s(c, op, x, VSF32(m), 0));
} // simd.rs:454-455 (three_same_fp scalar)
NI void ffi_fp3_op_d(Cpu *c, int op, int neg, int d, int n, int m) {
    double x = neg ? neg_d(VSF64(n)) : VSF64(n);
    FP_SETD(d, op_d(c, op, x, VSF64(m), 0));
} // simd.rs:454-455
NI void ffi_fp_idx_mul_s_scalar(Cpu *c, int op, int d, int n, int m, int idx) {
    FP_SETS(d, op_s(c, op, VSF32(n), VREG(vf32, m)[idx], 0));
} // simd.rs:828-830 (indexed scalar FP mul)
NI void ffi_fp_idx_mul_d_scalar(Cpu *c, int op, int d, int n, int m, int idx) {
    FP_SETD(d, op_d(c, op, VSF64(n), VREG(vf64, m)[idx], 0));
} // simd.rs:828-830
NI void ffi_fp_idx_madd_s_scalar(Cpu *c, int neg, int d, int n, int m, int idx) {
    float x = neg ? neg_s(VSF32(n)) : VSF32(n);
    FP_SETS(d, op_s(c, FOP_MADD, VSF32(d), x, VREG(vf32, m)[idx]));
} // simd.rs:831-832 (indexed scalar FP madd; addend is old v[d])
NI void ffi_fp_idx_madd_d_scalar(Cpu *c, int neg, int d, int n, int m, int idx) {
    double x = neg ? neg_d(VSF64(n)) : VSF64(n);
    FP_SETD(d, op_d(c, FOP_MADD, VSF64(d), x, VREG(vf64, m)[idx]));
} // simd.rs:831-832

// ---- vcmp_* / pair_* whole-instruction forms
NI void ffi_vcmp_s(Cpu *c, int cop, int Q, int d, int n, int m) {
    VW(vu32, Q, d, vcmp_s(c, cop, VQ(vf32, Q, n), VQ(vf32, Q, m)));
} // simd.rs:444-449 (FCMP3 vector)
NI void ffi_vcmp_d(Cpu *c, int cop, int Q, int d, int n, int m) {
    VW(vu64, Q, d, vcmp_d(c, cop, VQ(vf64, Q, n), VQ(vf64, Q, m)));
} // simd.rs:444-449
NI void ffi_vcmp0_s(Cpu *c, int op, int swap, int Q, int d, int n) {
    vf32 x = VQ(vf32, Q, n), z = (vf32){};
    VW(vu32, Q, d, vcmp_s(c, op, swap ? z : x, swap ? x : z));
} // simd.rs:631-640 (FCMEQ/GE/GT with zero)
NI void ffi_vcmp0_d(Cpu *c, int op, int swap, int Q, int d, int n) {
    vf64 x = VQ(vf64, Q, n), z = (vf64){};
    VW(vu64, Q, d, vcmp_d(c, op, swap ? z : x, swap ? x : z));
} // simd.rs:631-640
NI void ffi_vcmp_s_scalar(Cpu *c, int cop, int d, int n, int m) {
    c->v[d] = (uint32_t)vcmp_s(c, cop, (vf32){VSF32(n)}, (vf32){VSF32(m)})[0];
} // simd.rs:447-448 (FCMP3 scalar)
NI void ffi_vcmp_d_scalar(Cpu *c, int cop, int d, int n, int m) {
    c->v[d] = (uint64_t)vcmp_d(c, cop, (vf64){VSF64(n)}, (vf64){VSF64(m)})[0];
} // simd.rs:447-448
NI void ffi_vcmp0_s_scalar(Cpu *c, int op, int swap, int d, int n) {
    vf32 a = (vf32){VSF32(n)}, b = (vf32){};
    if (swap) { vf32 t = a; a = b; b = t; }
    c->v[d] = (uint32_t)vcmp_s(c, op, a, b)[0];
} // simd.rs:632-636 (FCM with zero, scalar)
NI void ffi_vcmp0_d_scalar(Cpu *c, int op, int swap, int d, int n) {
    vf64 a = (vf64){VSF64(n)}, b = (vf64){};
    if (swap) { vf64 t = a; a = b; b = t; }
    c->v[d] = (uint64_t)vcmp_d(c, op, a, b)[0];
} // simd.rs:632-636
NI void ffi_pair_s(Cpu *c, int fop, int d, int n) {
    FP_SETS(d, pair_s(c, fop, VREG(vf32, n)[0], VREG(vf32, n)[1]));
} // simd.rs:705-706 (scalar_pairwise FP)
NI void ffi_pair_d(Cpu *c, int fop, int d, int n) {
    FP_SETD(d, pair_d(c, fop, VREG(vf64, n)[0], VREG(vf64, n)[1]));
} // simd.rs:705-706

// ---- FP conversion / rounding whole-instruction forms
NI void ffi_vtoint_s(Cpu *c, int rm, int fbits, int uns, int Q, int d, int n) {
    VW(vu32, Q, d, vtoint_s(c, VQ(vf32, Q, n), rm, fbits, uns));
} // simd.rs:663, 757
NI void ffi_vtoint_d(Cpu *c, int rm, int fbits, int uns, int Q, int d, int n) {
    VW(vu64, Q, d, vtoint_d(c, VQ(vf64, Q, n), rm, fbits, uns));
} // simd.rs:663, 757
NI void ffi_vfromint_s(Cpu *c, int fbits, int uns, int Q, int d, int n) {
    VW(vf32, Q, d, vfromint_s(c, VREG(vu32, n), fbits, uns));
} // simd.rs:672, 754
NI void ffi_vfromint_d(Cpu *c, int fbits, int uns, int Q, int d, int n) {
    VW(vf64, Q, d, vfromint_d(c, VREG(vu64, n), fbits, uns));
} // simd.rs:672, 754
NI void ffi_vfrint_s(Cpu *c, int rm, int Q, int d, int n) {
    VW(vf32, Q, d, vfrint_s(c, VQ(vf32, Q, n), rm));
} // simd.rs:658
NI void ffi_vfrint_d(Cpu *c, int rm, int Q, int d, int n) {
    VW(vf64, Q, d, vfrint_d(c, VQ(vf64, Q, n), rm));
} // simd.rs:658
NI void ffi_vrecpe_s(Cpu *c, int Q, int d, int n) {
    VW(vf32, Q, d, vrecpe_s(c, VQ(vf32, Q, n)));
} // simd.rs:675
NI void ffi_vrecpe_d(Cpu *c, int Q, int d, int n) {
    VW(vf64, Q, d, vrecpe_d(c, VQ(vf64, Q, n)));
} // simd.rs:675
NI void ffi_vrsqrte_s(Cpu *c, int Q, int d, int n) {
    VW(vf32, Q, d, vrsqrte_s(c, VQ(vf32, Q, n)));
} // simd.rs:675
NI void ffi_vrsqrte_d(Cpu *c, int Q, int d, int n) {
    VW(vf64, Q, d, vrsqrte_d(c, VQ(vf64, Q, n)));
} // simd.rs:675
NI void ffi_recpe_s(Cpu *c, int d, int n) { FP_SETS(d, recpe_s(c, VSF32(n))); } // simd.rs:674
NI void ffi_recpe_d(Cpu *c, int d, int n) { FP_SETD(d, recpe_d(c, VSF64(n))); } // simd.rs:674
NI void ffi_rsqrte_s(Cpu *c, int d, int n) { FP_SETS(d, rsqrte_s(c, VSF32(n))); } // simd.rs:674
NI void ffi_rsqrte_d(Cpu *c, int d, int n) { FP_SETD(d, rsqrte_d(c, VSF64(n))); } // simd.rs:674
NI void ffi_frint_s(Cpu *c, int rm, int d, int n) { FP_SETS(d, frint_s(c, VSF32(n), rm)); } // simd.rs:924
NI void ffi_frint_d(Cpu *c, int rm, int d, int n) { FP_SETD(d, frint_d(c, VSF64(n), rm)); } // simd.rs:924
NI void ffi_recpx_s(Cpu *c, int d, int n) { FP_SETS(d, recpx_s(c, VSF32(n))); } // simd.rs:650
NI void ffi_recpx_d(Cpu *c, int d, int n) { FP_SETD(d, recpx_d(c, VSF64(n))); } // simd.rs:650
NI void ffi_toint_s_x(Cpu *c, int sf, int rm, int fb, int ib, int uns, int d, int n) {
    uint64_t r = toint_s(c, VSF32(n), rm, fb, ib, uns);
    if (d == 31) return; // set_reg discards ZR writes for both widths (lifter.py:99-106, sp always false here)
    c->x[d] = sf ? r : (uint32_t)r;
} // simd.rs:994, 967
NI void ffi_toint_d_x(Cpu *c, int sf, int rm, int fb, int ib, int uns, int d, int n) {
    uint64_t r = toint_d(c, VSF64(n), rm, fb, ib, uns);
    if (d == 31) return; // set_reg discards ZR writes for both widths (lifter.py:99-106, sp always false here)
    c->x[d] = sf ? r : (uint32_t)r;
} // simd.rs:994, 967
NI void ffi_toint_s_v(Cpu *c, int rm, int fb, int ib, int uns, int cast32, int d, int n) {
    c->v[d] = cast32 ? (uint32_t)toint_s(c, VSF32(n), rm, fb, ib, uns) : toint_s(c, VSF32(n), rm, fb, ib, uns);
} // simd.rs:662, 756
NI void ffi_toint_d_v(Cpu *c, int rm, int fb, int ib, int uns, int cast32, int d, int n) {
    c->v[d] = cast32 ? (uint32_t)toint_d(c, VSF64(n), rm, fb, ib, uns) : toint_d(c, VSF64(n), rm, fb, ib, uns);
} // simd.rs:662, 756
NI void ffi_fromint_s_gp(Cpu *c, int sf, int ib, int uns, int fb, int d, int n) {
    uint64_t v = n == 31 ? 0 : (sf ? c->x[n] : (uint32_t)c->x[n]);
    FP_SETS(d, fromint_s(c, v, ib, uns, fb));
} // simd.rs:987, 965
NI void ffi_fromint_d_gp(Cpu *c, int sf, int ib, int uns, int fb, int d, int n) {
    uint64_t v = n == 31 ? 0 : (sf ? c->x[n] : (uint32_t)c->x[n]);
    FP_SETD(d, fromint_d(c, v, ib, uns, fb));
} // simd.rs:987, 965
NI void ffi_fromint_s_v(Cpu *c, int ib, int uns, int fb, int d, int n) {
    FP_SETS(d, fromint_s(c, VS32(n), ib, uns, fb));
} // simd.rs:671, 753
NI void ffi_fromint_d_v(Cpu *c, int ib, int uns, int fb, int d, int n) {
    FP_SETD(d, fromint_d(c, VS64(n), ib, uns, fb));
} // simd.rs:671, 753
NI void ffi_fcmp_s(Cpu *c, int zero, int n, int m) { c->nzcv = cmp_s(c, VSF32(n), zero ? 0.0f : VSF32(m)); } // simd.rs:932-933
NI void ffi_fcmp_d(Cpu *c, int zero, int n, int m) { c->nzcv = cmp_d(c, VSF64(n), zero ? 0.0 : VSF64(m)); } // simd.rs:932-933
NI void ffi_fccmp_s(Cpu *c, int cond, int nzcv, int n, int m) {
    c->nzcv = ffi_cond(c, cond) ? cmp_s(c, VSF32(n), VSF32(m)) : ((uint64_t)(uint32_t)nzcv << 28);
} // simd.rs:939
NI void ffi_fccmp_d(Cpu *c, int cond, int nzcv, int n, int m) {
    c->nzcv = ffi_cond(c, cond) ? cmp_d(c, VSF64(n), VSF64(m)) : ((uint64_t)(uint32_t)nzcv << 28);
} // simd.rs:939
NI void ffi_fcvt_h2s(Cpu *c, int d, int n) { FP_SETS(d, simd_h2s(c, VS16(n))); } // simd.rs:898
NI void ffi_fcvt_h2d(Cpu *c, int d, int n) { FP_SETD(d, simd_h2d(c, VS16(n))); } // simd.rs:900
NI void ffi_fcvt_s2h(Cpu *c, int d, int n) { c->v[d] = simd_s2h(c, VSF32(n)); } // simd.rs:919
NI void ffi_fcvt_dd2h(Cpu *c, int d, int n) { c->v[d] = simd_dd2h(c, VSF64(n)); } // simd.rs:919
NI void ffi_fcvt_s2d(Cpu *c, int d, int n) { FP_SETD(d, simd_s2d(c, VSF32(n))); } // simd.rs:920
NI void ffi_fcvt_d2s(Cpu *c, int d, int n) { FP_SETS(d, simd_d2s(c, VSF64(n))); } // simd.rs:920
NI void ffi_fcvt_d2s_odd(Cpu *c, int d, int n) { FP_SETS(d, simd_d2s_odd(c, VSF64(n))); } // simd.rs:609

// ---- vector-expression whole-instruction forms
static void three_same_pairwise_int(Cpu *c, int U, int sz, int opc, int Q, int d, int n, int m) {
    int ev[16], od[16];
    pair_idx(Q, sz, ev, od);
    int ne = (8 << Q) >> sz;
    int sgn = !U && opc != 23; // simd.rs:390: signed unless U or ADDP
    u128 A = c->v[n], B = c->v[m], r = 0;
    for (int i = 0; i < ne; i++) {
        uint64_t av = concat_lane(&A, &B, sz, ev[i]);
        uint64_t bv = concat_lane(&A, &B, sz, od[i]);
        uint64_t res;
        if (opc == 23) res = av + bv;
        else if (sgn) {
            int64_t x = lsx(av, sz), y = lsx(bv, sz);
            res = (uint64_t)(opc == 20 ? (x > y ? x : y) : (x < y ? x : y));
        } else {
            res = opc == 20 ? (av > bv ? av : bv) : (av < bv ? av : bv);
        }
        lset(&r, sz, i, res);
    }
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:386-394 (pairwise max/min/addp via _pair_idx shuffles)

#define TSI_CASE(T, S)                                                                                 \
    do {                                                                                               \
        T va = VREG(T, n), vb = VREG(T, m), vo = VREG(T, d);                                           \
        S sa = VREG(S, n), sb = VREG(S, m);                                                            \
        switch (opc) {                                                                                 \
        case 1: VW(T, Q, d, U ? (T)__builtin_elementwise_add_sat(va, vb)                               \
                              : (T)__builtin_elementwise_add_sat(sa, sb)); break;                      \
        case 5: VW(T, Q, d, U ? (T)__builtin_elementwise_sub_sat(va, vb)                               \
                              : (T)__builtin_elementwise_sub_sat(sa, sb)); break;                      \
        case 6: VW(T, Q, d, U ? (T)(va > vb) : (T)(sa > sb)); break;                                    \
        case 7: VW(T, Q, d, U ? (T)(va >= vb) : (T)(sa >= sb)); break;                                  \
        case 12: VW(T, Q, d, U ? (T)__builtin_elementwise_max(va, vb)                                   \
                               : (T)__builtin_elementwise_max(sa, sb)); break;                          \
        case 13: VW(T, Q, d, U ? (T)__builtin_elementwise_min(va, vb)                                   \
                               : (T)__builtin_elementwise_min(sa, sb)); break;                          \
        case 14: VW(T, Q, d, U ? (T)(__builtin_elementwise_max(va, vb) - __builtin_elementwise_min(va, vb)) \
                               : (T)(__builtin_elementwise_max(sa, sb) - __builtin_elementwise_min(sa, sb))); break; \
        case 15: VW(T, Q, d, vo + (U ? (T)(__builtin_elementwise_max(va, vb) - __builtin_elementwise_min(va, vb)) \
                                    : (T)(__builtin_elementwise_max(sa, sb) - __builtin_elementwise_min(sa, sb)))); break; \
        case 16: VW(T, Q, d, U ? va - vb : va + vb); break;                                             \
        case 17: VW(T, Q, d, U ? (T)(va == vb) : (T)((va & vb) != 0)); break;                           \
        case 18: VW(T, Q, d, U ? vo - va * vb : vo + va * vb); break;                                   \
        case 19: VW(T, Q, d, va * vb); break;                                                          \
        }                                                                                              \
    } while (0)

NI void ffi_three_same_int(Cpu *c, int U, int sz, int opc, int Q, int d, int n, int m) {
    if (opc == 20 || opc == 21 || opc == 23) {
        three_same_pairwise_int(c, U, sz, opc, Q, d, n, m);
        return;
    }
    switch (sz) {
    case 0: TSI_CASE(vu8, vs8); break;
    case 1: TSI_CASE(vu16, vs16); break;
    case 2: TSI_CASE(vu32, vs32); break;
    default: TSI_CASE(vu64, vs64); break;
    }
} // simd.rs:343-394 (three_same integer vector expressions)

NI void ffi_logic3(Cpu *c, int U, int sz, int Q, int d, int n, int m) {
    vu64 a = VREG(vu64, n), b = VREG(vu64, m), o = VREG(vu64, d);
    vu64 e[2][4] = {
        {a & b, a & ~b, a | b, a | ~b},
        {a ^ b, (o & a) | (~o & b), (o & ~b) | (a & b), (o & b) | (a & ~b)},
    };
    VW(vu64, Q, d, e[U][sz]);
} // simd.rs:349-354 (BIF/BIT/BSL)

NI void ffi_rev(Cpu *c, int gsz, int sz, int Q, int d, int n) {
    u128 a = c->v[n], r = 0;
    int es = 1 << sz, gb = 1 << gsz;
    for (int i = 0; i < 16; i++) {
        int g = i / gb * gb, o = i % gb;
        int e = o / es, b = o % es;
        int idx = g + (gb / es - 1 - e) * es + b;
        lset(&r, 0, i, lget(&a, 0, idx));
    }
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:514-525 (REV16/32/64 byte shuffle)

NI void ffi_not64(Cpu *c, int Q, int d, int n) { VW(vu64, Q, d, ~VREG(vu64, n)); } // simd.rs:544

#define CMP0_CASE(T, S)                                                                                    \
    do {                                                                                                   \
        S sa = VREG(S, n);                                                                                 \
        T r = (T)(kind == 0 ? (sa > 0) : kind == 1 ? (sa >= 0) : kind == 2 ? (sa == 0)                     \
                  : kind == 3 ? (sa <= 0) : (sa < 0));                                                     \
        VW(T, Q, d, r);                                                                                    \
    } while (0)

NI void ffi_cmp0_int(Cpu *c, int sz, int kind, int Q, int d, int n) {
    switch (sz) {
    case 0: CMP0_CASE(vu8, vs8); break;
    case 1: CMP0_CASE(vu16, vs16); break;
    case 2: CMP0_CASE(vu32, vs32); break;
    default: CMP0_CASE(vu64, vs64); break;
    }
} // simd.rs:551-556 (CMHI/CMEQ/... vs zero; kind maps U/opc per header)

#define ABS_CASE(T, S, ESB)                                                              \
    do {                                                                                 \
        T a = VREG(T, n);                                                                \
        S sa = VREG(S, n);                                                               \
        if (U) VW(T, Q, d, -a);                                                          \
        else VW(T, Q, d, ((T)sa ^ (T)(sa >> ((ESB) - 1))) - (T)(sa >> ((ESB) - 1)));     \
    } while (0)

NI void ffi_abs_int(Cpu *c, int sz, int U, int Q, int d, int n) {
    switch (sz) {
    case 0: ABS_CASE(vu8, vs8, 8); break;
    case 1: ABS_CASE(vu16, vs16, 16); break;
    case 2: ABS_CASE(vu32, vs32, 32); break;
    default: ABS_CASE(vu64, vs64, 64); break;
    }
} // simd.rs:557-560 (ABS)

NI void ffi_fabs_s(Cpu *c, int U, int Q, int d, int n) {
    VW(vu32, Q, d, U ? (VREG(vu32, n) ^ 0x80000000u) : (VREG(vu32, n) & ~0x80000000u));
} // simd.rs:622-626 (FABS/FNEG)
NI void ffi_fabs_d(Cpu *c, int U, int Q, int d, int n) {
    VW(vu64, Q, d, U ? (VREG(vu64, n) ^ 0x8000000000000000ull) : (VREG(vu64, n) & ~0x8000000000000000ull));
} // simd.rs:622-626

NI void ffi_dup_elem(Cpu *c, int sz, int Q, int d, int n, int idx) {
    u128 a = c->v[n], r = 0;
    int ne = (8 << Q) >> sz;
    for (int i = 0; i < ne; i++) lset(&r, sz, i, lget(&a, sz, idx));
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:264-268 (DUP element shuffle splat)

NI void ffi_dup_gp(Cpu *c, int sz, int Q, int d, int n) {
    uint64_t v = n == 31 ? 0 : (uint64_t)c->x[n] & lmask(sz);
    u128 r = 0;
    int ne = (8 << Q) >> sz;
    for (int i = 0; i < ne; i++) lset(&r, sz, i, v);
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:269-272 (DUP general, (ut(sz))X(n) splat)

NI void ffi_permute(Cpu *c, int sz, int opc, int Q, int d, int n, int m) {
    int ne = (8 << Q) >> sz, NL = 16 >> sz;
    int part = opc >> 2, kind = opc & 3;
    u128 A = c->v[n], B = c->v[m], r = 0;
    for (int i = 0; i < ne; i++) {
        int idx;
        if (kind == 1) { // UZP
            int j = 2 * i + part;
            idx = j < ne ? j : NL + j - ne;
        } else if (kind == 2) { // TRN
            int p = i & ~1;
            idx = (i & 1) ? NL + p + part : p + part;
        } else { // ZIP
            int base = part * ne / 2;
            idx = (i & 1) ? NL + base + i / 2 : base + i / 2;
        }
        lset(&r, sz, i, concat_lane(&A, &B, sz, idx));
    }
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:288-307 (UZP/TRN/ZIP shuffles)

NI void ffi_ext(Cpu *c, int Q, int d, int n, int m, int imm4) {
    u128 A = c->v[n], B = c->v[m], r = 0;
    int ne = Q ? 16 : 8;
    for (int i = 0; i < ne; i++) {
        int idx = Q ? imm4 + i : (imm4 + i < 8 ? imm4 + i : 16 + imm4 + i - 8);
        lset(&r, 0, i, concat_lane(&A, &B, 0, idx));
    }
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:309-317 (EXT byte shuffle)

NI void ffi_mul_idx(Cpu *c, int sz, int Q, int d, int n, int m, int idx) {
    u128 A = c->v[n], B = c->v[m], r = 0;
    int ne = (8 << Q) >> sz;
    uint64_t el = lget(&B, sz, idx);
    for (int i = 0; i < ne; i++) lset(&r, sz, i, lget(&A, sz, i) * el);
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:854-856 (indexed vector mul by splat)

NI void ffi_mla_idx(Cpu *c, int sub, int sz, int Q, int d, int n, int m, int idx) {
    u128 A = c->v[n], B = c->v[m], O = c->v[d], r = 0;
    int ne = (8 << Q) >> sz;
    uint64_t el = lget(&B, sz, idx);
    for (int i = 0; i < ne; i++) {
        uint64_t p = lget(&A, sz, i) * el;
        lset(&r, sz, i, sub ? lget(&O, sz, i) - p : lget(&O, sz, i) + p);
    }
    c->v[d] = Q ? r : (u128)(uint64_t)r;
} // simd.rs:857-858 (indexed vector MLA/MLS accumulation)

NI void ffi_shr_expr(Cpu *c, int sz, int Q, int scalar, int acc, int is_signed, int rsh, int d, int n) {
    u128 A = c->v[n], O = c->v[d], r = 0;
    int es = 8 << sz;
    int ne = scalar ? 1 : (8 << Q) >> sz;
    for (int i = 0; i < ne; i++) {
        uint64_t a = lget(&A, sz, i), e;
        if (is_signed) {
            int s = rsh < es - 1 ? rsh : es - 1;
            e = (uint64_t)(lsx(a, sz) >> s);
        } else {
            e = rsh >= es ? 0 : a >> rsh;
        }
        if (acc) e = lget(&O, sz, i) + e;
        lset(&r, sz, i, e);
    }
    c->v[d] = scalar ? r : (Q ? r : (u128)(uint64_t)r);
} // simd.rs:779-786 (SSHR/USHR/SSRA/USRA shift expressions)

NI void ffi_sli_expr(Cpu *c, int sz, int Q, int scalar, int lsh, int d, int n) {
    u128 A = c->v[n], r = 0;
    int ne = scalar ? 1 : (8 << Q) >> sz;
    for (int i = 0; i < ne; i++) lset(&r, sz, i, lget(&A, sz, i) << lsh);
    c->v[d] = scalar ? r : (Q ? r : (u128)(uint64_t)r);
} // simd.rs:793-797 (SLI signed form shift expression)

NI void ffi_scalar_cmp64(Cpu *c, int U, int opc, int d, int n, int m) {
    uint64_t a = VS64(n), b = VS64(m);
    int64_t sa = (int64_t)a, sb = (int64_t)b;
    switch (opc) {
    case 6: c->v[d] = (U ? a > b : sa > sb) ? ~0ull : 0; break;
    case 7: c->v[d] = (U ? a >= b : sa >= sb) ? ~0ull : 0; break;
    case 16: c->v[d] = (uint64_t)(U ? a - b : a + b); break;
    case 17: c->v[d] = (U ? a == b : (a & b) != 0) ? ~0ull : 0; break;
    }
} // simd.rs:422-434 (scalar three_same 64-bit forms)

NI void ffi_scalar_misc64(Cpu *c, int U, int opc, int d, int n) {
    uint64_t a = VS64(n);
    int64_t sa = (int64_t)a;
    switch (opc) {
    case 8: c->v[d] = (U ? sa >= 0 : sa > 0) ? ~0ull : 0; break;
    case 9: c->v[d] = (U ? sa <= 0 : sa == 0) ? ~0ull : 0; break;
    case 10: c->v[d] = sa < 0 ? ~0ull : 0; break;
    case 11: c->v[d] = U ? (uint64_t)-a : (sa < 0 ? (uint64_t)-a : a); break;
    }
} // simd.rs:586-594 (scalar misc2 64-bit forms)

// ---- CRC32 / CRC32C (simd.h:689-690 over simd_crc :685-688)
NI uint32_t ffi_simd_crc32(uint32_t acc, uint64_t v, int bytes) { return CRC32(acc, v, bytes); } // simd.rs:1155
NI uint32_t ffi_simd_crc32c(uint32_t acc, uint64_t v, int bytes) { return CRC32C(acc, v, bytes); } // simd.rs:1155
