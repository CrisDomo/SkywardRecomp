// Extern FP/SIMD shim for Rust-builder (.ll) units (design 5.4 / C3).
//
// Every prototype mirrors a call or statement shape emitted by
// tools/simd_c.py (cited per-function in simd_ffi.c): helpers that
// already take `Cpu *` keep their exact argument lists from
// runtime/simd.h / simd_fp.h; whole-instruction wrappers for
// vector-expression emissions take the register numbers and
// constant fields the emission used. Implementations are `noinline`
// wrappers in simd_ffi.c calling the always_inline originals, so
// semantics are bit-exact by construction. The pre-existing C
// fallback path (always_inline helpers in .c units) is unchanged.
#pragma once

#include "cpu.h"

// ---- identical-signature wrappers (runtime/simd.h helpers)
void ffi_fp_op_s(Cpu *c, int op, int d, int n, int m);
void ffi_fp_op_d(Cpu *c, int op, int d, int n, int m);
void ffi_fp_fma_s(Cpu *c, int na, int nn, int d, int n, int m, int a);
void ffi_fp_fma_d(Cpu *c, int na, int nn, int d, int n, int m, int a);
void ffi_sl_gen(Cpu *c, int op, int sz, int ne, int d, int szd, int offd, int keep, int n, int szn,
                int offn, int m, int szm, int offm, int bidx, uint64_t bimm);
void ffi_sl_addlp(Cpu *c, int u, int acc, int Q, int sz, int d, int n);
void ffi_sl_across(Cpu *c, int op, int u, int Q, int sz, int d, int n);
void ffi_sl_pmull64(Cpu *c, int part, int d, int n, int m);
void ffi_sv_tbl(Cpu *c, int Q, int len, int tbx, int d, int n, int m);
void ffi_sv_aes(Cpu *c, int op, int d, int n);
void ffi_sv_sha1hash(Cpu *c, int op, int d, int n, int m);
void ffi_sv_sha256hash(Cpu *c, int part1, int d, int n, int m);
void ffi_sv_sha_misc(Cpu *c, int op, int d, int n, int m);
void ffi_sv_fred_s(Cpu *c, int op, int d, int n);
void ffi_sv_fcvtl(Cpu *c, int sz, int part, int d, int n);
void ffi_sv_fcvtn(Cpu *c, int sz, int part, int odd, int d, int n);
void ffi_sl_ldm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea);
void ffi_sl_stm(Cpu *c, int Q, int sz, int selem, int rpt, int t, uint64_t ea);
void ffi_sl_lds(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea);
void ffi_sl_sts(Cpu *c, int sz, int selem, int idx, int t, uint64_t ea);
void ffi_sl_ldr(Cpu *c, int Q, int sz, int selem, int t, uint64_t ea);

// ---- SV_FOP_* macro equivalents (whole-register forms)
void ffi_sv_fop_s(Cpu *c, int op, int neg, int Q, int d, int n, int m);
void ffi_sv_fop_d(Cpu *c, int op, int neg, int Q, int d, int n, int m);
void ffi_sv_fop_madd_s(Cpu *c, int neg, int Q, int d, int n, int m);
void ffi_sv_fop_madd_d(Cpu *c, int neg, int Q, int d, int n, int m);
void ffi_sv_fop_pair_s(Cpu *c, int op, int Q, int d, int n, int m);
void ffi_sv_fop_pair_d(Cpu *c, int op, int Q, int d, int n, int m);
void ffi_fp_idx_mul_s(Cpu *c, int op, int Q, int d, int n, int m, int idx);
void ffi_fp_idx_mul_d(Cpu *c, int op, int Q, int d, int n, int m, int idx);
void ffi_fp_idx_madd_s(Cpu *c, int neg, int Q, int d, int n, int m, int idx);
void ffi_fp_idx_madd_d(Cpu *c, int neg, int Q, int d, int n, int m, int idx);
// scalar op_* statements (three_same_fp scalar / indexed scalar)
void ffi_fp3_op_s(Cpu *c, int op, int neg, int d, int n, int m);
void ffi_fp3_op_d(Cpu *c, int op, int neg, int d, int n, int m);
void ffi_fp_idx_mul_s_scalar(Cpu *c, int op, int d, int n, int m, int idx);
void ffi_fp_idx_mul_d_scalar(Cpu *c, int op, int d, int n, int m, int idx);
void ffi_fp_idx_madd_s_scalar(Cpu *c, int neg, int d, int n, int m, int idx);
void ffi_fp_idx_madd_d_scalar(Cpu *c, int neg, int d, int n, int m, int idx);

// ---- vcmp_* / pair_* whole-instruction forms
void ffi_vcmp_s(Cpu *c, int cop, int Q, int d, int n, int m);
void ffi_vcmp_d(Cpu *c, int cop, int Q, int d, int n, int m);
void ffi_vcmp0_s(Cpu *c, int op, int swap, int Q, int d, int n);
void ffi_vcmp0_d(Cpu *c, int op, int swap, int Q, int d, int n);
void ffi_vcmp_s_scalar(Cpu *c, int cop, int d, int n, int m);
void ffi_vcmp_d_scalar(Cpu *c, int cop, int d, int n, int m);
void ffi_vcmp0_s_scalar(Cpu *c, int op, int swap, int d, int n);
void ffi_vcmp0_d_scalar(Cpu *c, int op, int swap, int d, int n);
void ffi_pair_s(Cpu *c, int fop, int d, int n);
void ffi_pair_d(Cpu *c, int fop, int d, int n);

// ---- FP conversion / rounding whole-instruction forms
void ffi_vtoint_s(Cpu *c, int rm, int fbits, int uns, int Q, int d, int n);
void ffi_vtoint_d(Cpu *c, int rm, int fbits, int uns, int Q, int d, int n);
void ffi_vfromint_s(Cpu *c, int fbits, int uns, int Q, int d, int n);
void ffi_vfromint_d(Cpu *c, int fbits, int uns, int Q, int d, int n);
void ffi_vfrint_s(Cpu *c, int rm, int Q, int d, int n);
void ffi_vfrint_d(Cpu *c, int rm, int Q, int d, int n);
void ffi_vrecpe_s(Cpu *c, int Q, int d, int n);
void ffi_vrecpe_d(Cpu *c, int Q, int d, int n);
void ffi_vrsqrte_s(Cpu *c, int Q, int d, int n);
void ffi_vrsqrte_d(Cpu *c, int Q, int d, int n);
void ffi_recpe_s(Cpu *c, int d, int n);
void ffi_recpe_d(Cpu *c, int d, int n);
void ffi_rsqrte_s(Cpu *c, int d, int n);
void ffi_rsqrte_d(Cpu *c, int d, int n);
void ffi_frint_s(Cpu *c, int rm, int d, int n);
void ffi_frint_d(Cpu *c, int rm, int d, int n);
void ffi_recpx_s(Cpu *c, int d, int n);
void ffi_recpx_d(Cpu *c, int d, int n);
void ffi_toint_s_x(Cpu *c, int sf, int rm, int fb, int ib, int uns, int d, int n);
void ffi_toint_d_x(Cpu *c, int sf, int rm, int fb, int ib, int uns, int d, int n);
void ffi_toint_s_v(Cpu *c, int rm, int fb, int ib, int uns, int cast32, int d, int n);
void ffi_toint_d_v(Cpu *c, int rm, int fb, int ib, int uns, int cast32, int d, int n);
void ffi_fromint_s_gp(Cpu *c, int sf, int ib, int uns, int fb, int d, int n);
void ffi_fromint_d_gp(Cpu *c, int sf, int ib, int uns, int fb, int d, int n);
void ffi_fromint_s_v(Cpu *c, int ib, int uns, int fb, int d, int n);
void ffi_fromint_d_v(Cpu *c, int ib, int uns, int fb, int d, int n);
void ffi_fcmp_s(Cpu *c, int zero, int n, int m);
void ffi_fcmp_d(Cpu *c, int zero, int n, int m);
void ffi_fccmp_s(Cpu *c, int cond, int nzcv, int n, int m);
void ffi_fccmp_d(Cpu *c, int cond, int nzcv, int n, int m);
void ffi_fcvt_h2s(Cpu *c, int d, int n);
void ffi_fcvt_h2d(Cpu *c, int d, int n);
void ffi_fcvt_s2h(Cpu *c, int d, int n);
void ffi_fcvt_dd2h(Cpu *c, int d, int n);
void ffi_fcvt_s2d(Cpu *c, int d, int n);
void ffi_fcvt_d2s(Cpu *c, int d, int n);
void ffi_fcvt_d2s_odd(Cpu *c, int d, int n);

// ---- vector-expression whole-instruction forms (three_same & friends)
void ffi_three_same_int(Cpu *c, int U, int sz, int opc, int Q, int d, int n, int m);
void ffi_logic3(Cpu *c, int U, int sz, int Q, int d, int n, int m);
void ffi_rev(Cpu *c, int gsz, int sz, int Q, int d, int n);
void ffi_not64(Cpu *c, int Q, int d, int n);
void ffi_cmp0_int(Cpu *c, int sz, int kind, int Q, int d, int n); // kind: 0 gt, 1 ge, 2 eq, 3 le, 4 lt
void ffi_abs_int(Cpu *c, int sz, int U, int Q, int d, int n);
void ffi_fabs_s(Cpu *c, int U, int Q, int d, int n);
void ffi_fabs_d(Cpu *c, int U, int Q, int d, int n);
void ffi_dup_elem(Cpu *c, int sz, int Q, int d, int n, int idx);
void ffi_dup_gp(Cpu *c, int sz, int Q, int d, int n);
void ffi_permute(Cpu *c, int sz, int opc, int Q, int d, int n, int m);
void ffi_ext(Cpu *c, int Q, int d, int n, int m, int imm4);
void ffi_mul_idx(Cpu *c, int sz, int Q, int d, int n, int m, int idx);
void ffi_mla_idx(Cpu *c, int sub, int sz, int Q, int d, int n, int m, int idx);
void ffi_shr_expr(Cpu *c, int sz, int Q, int scalar, int acc, int is_signed, int rsh, int d, int n);
void ffi_sli_expr(Cpu *c, int sz, int Q, int scalar, int lsh, int d, int n);
void ffi_scalar_cmp64(Cpu *c, int U, int opc, int d, int n, int m);
void ffi_scalar_misc64(Cpu *c, int U, int opc, int d, int n);

// ---- CRC32 / CRC32C (runtime/simd.h CRC32/CRC32C macros over simd_crc)
uint32_t ffi_simd_crc32(uint32_t acc, uint64_t v, int bytes);
uint32_t ffi_simd_crc32c(uint32_t acc, uint64_t v, int bytes);
