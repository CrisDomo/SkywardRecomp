//! MIR -> textual LLVM IR writer: one textual `.ll` module per unit.
//!
//! Pipeline contract (coordinator ruling): the caller runs
//! `mir::verify` before `passes::run`, then hands already-verified
//! MIR to [`emit_module`]. This writer runs no passes itself.
//!
//! Guest-state contract (spec §5.3, call C4): guest registers are
//! SSA values inside a function, loaded lazily from the `Cpu*`
//! argument at first use in a block, kept in a per-block cache, and
//! stored back at every sync point: before every call of any kind
//! (direct guest, indirect/dispatch, `CallHelper`), at every
//! terminator exit, and at ret/trap. After a call the cache is
//! invalidated, so later reads reload from `Cpu`. Guest-function
//! declarations carry no `nocapture`/`readonly`/memory-effect
//! attributes. A dirty-only flush is used: a clean cached register
//! already equals the `Cpu` slot it was loaded from, so storing it
//! again would be redundant -- the materialization C4 requires is
//! of exactly the registers whose SSA value diverged from memory.
//!
//! Flag mapping (spec §5.5, documented here because a wrong mapping
//! is a silent-semantics bug class):
//! - `-fwrapv` => integer ops emit plain `add`/`sub`/... with no
//!   signed/unsigned-wrap poison flags (guest arithmetic wraps).
//! - `-ffp-contract=off` => no fused multiply-add contraction is
//!   ever emitted; a guest `fmadd` is lowered explicitly (Task 6),
//!   never by fusing a separate mul+add pair here.
//! - `-fno-strict-aliasing` => loads/stores to guest memory carry
//!   no TBAA / alias-scope metadata.
//! - Opt level (`UnitMeta.opt`) is a build flag for the compile
//!   step (Task 10), not an IR property: it appears only as the
//!   trailing token of the header comment (`; lifted O1`), beside a constant `source_filename`
//!   so gamebuild.c can compile each unit at its assigned level; it
//!   has no IR semantics.
//!
//! Memory: guest addresses are host addresses, lowered via
//! `inttoptr` loads/stores at the `LD8..LD64`/`ST8..ST64` widths
//! with alignment 1 (the `runtime/cpu.h:59-77` unaligned views).
//! Exclusives/atomics stay fallback (Phase 2, spec spike S3).
//!
//! `CallHelper` symbols are declared from the mir-side signature
//! registry (`skyward_mir::helper_sig`, seeded with the
//! `runtime/cpu.h` helpers; Task 6 adds `ffi_*`). A helper not in
//! the registry, or whose argument count disagrees with it, is an
//! internal-contract violation and panics with the symbol named --
//! the writer never invents a signature.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use skyward_mir::{
    flag_bit, helper_sig, BinKind, HelperTy, Instr, MirFunction, Terminator, UnKind, Value, FLAG_C, FLAG_N, FLAG_V,
    FLAG_Z, REG_NZCV, REG_PC,
};
use skyward_passes::OptLevel;

/// Per-unit metadata handed to [`emit_module`].
/// Functions optimised whatever their size (skywardgen --opt-big): the profile's big functions that dominate play.
/// The rule in [`too_costly`] exists for compile time; these few are worth it (their unit's -O1 takes seconds).
static OPT_BIG: std::sync::OnceLock<BTreeSet<u64>> = std::sync::OnceLock::new();

/// Whether the --opt-big set names this function: it is compiled at -O2.
pub fn is_opt_big(entry: u64) -> bool {
    OPT_BIG.get().is_some_and(|s| s.contains(&entry))
}

/// Whether optimising `f` costs more compile time than it is worth: it goes to an -O0 unit then. Either it is big (4,000
/// MIR ops is about 30 KB of C; in a hot -O2 unit 26,000), or an indirect jump that could go anywhere ties all of it
/// into one loop, which LLVM takes minutes over. The --opt-big functions are optimised all the same.
pub fn too_costly(f: &MirFunction, hot: bool) -> bool {
    if is_opt_big(f.entry) {
        return false;
    }
    let ops: usize = f.blocks.iter().map(|b| b.instrs.len()).sum();
    let edges: usize =
        f.blocks.iter().map(|b| if let Terminator::Switch(_, map) = &b.terminator { map.len() } else { 0 }).sum();
    ops > if hot { 26_000 } else { 4000 } || edges > 1000
}

/// Install the --opt-big set (first call wins; returns false if one was already set).
pub fn set_opt_big(fns: BTreeSet<u64>) -> bool {
    OPT_BIG.set(fns).is_ok()
}

pub struct UnitMeta {
    pub module: String,
    pub seq: u32,
    pub opt: OptLevel,
}

/// Unit file name derivation (consumed by lift, Task 7):
/// `lifted_<module>_<seq:03>.ll`.
pub fn unit_file_name(meta: &UnitMeta) -> String {
    format!("lifted_{}_{:03}.ll", meta.module, meta.seq)
}

/// `%struct.Cpu` mirroring `runtime/cpu.h:10-24` field-for-field:
/// `x[32]` then `sp pc nzcv tpidr tpidrro excl_addr excl_val thread
/// fpcr fpsr`, the explicit pad to offset 512, then `v[32]`.
/// Offsets: sp=256, pc=264, nzcv=272, v=512 (statically asserted in
/// `runtime/cpu.h:26-31` and pinned by the clang-exec test).
const CPU_TYPE: &str =
    "%struct.Cpu = type { [32 x i64], i64, i64, i64, i64, i64, i64, i64, ptr, i64, i64, [176 x i8], [32 x i128] }";

fn ty_name(ty: HelperTy) -> &'static str {
    match ty {
        HelperTy::Void => "void",
        HelperTy::I8 => "i8",
        HelperTy::I16 => "i16",
        HelperTy::I32 => "i32",
        HelperTy::I64 => "i64",
        HelperTy::I128 => "i128",
        HelperTy::F32 => "float",
        HelperTy::F64 => "double",
        HelperTy::CpuPtr => "ptr",
    }
}

fn declare_line(symbol: &str) -> String {
    let sig = helper_sig(symbol).unwrap_or_else(|| panic!("writer: unregistered helper symbol {symbol:?}"));
    let params: Vec<&str> = sig.params.iter().map(|p| ty_name(*p)).collect();
    let noreturn = if sig.noreturn { " noreturn" } else { "" };
    format!("declare {} @{symbol}({}){noreturn}\n", ty_name(sig.ret), params.join(", "))
}

#[derive(Clone, PartialEq, Eq)]
struct Operand {
    ty: &'static str,
    name: String,
    /// Bits known to be zero (i64 values only; 0 for the other types).
    zeros: u64,
}

fn opnd(ty: &'static str, name: impl Into<String>) -> Operand {
    let name = name.into();
    let zeros = if ty == "i64" { name.parse::<i64>().map_or(0, |v| !(v as u64)) } else { 0 };
    Operand { ty, name, zeros }
}
fn imm(v: u64) -> Operand {
    Operand { ty: "i64", name: (v as i64).to_string(), zeros: !v }
}

/// The i64 operations [`FnWriter::int`] folds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Int {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Mul,
    Shl,
    Lshr,
    Ashr,
}

/// How a temporary was made, for looking through it.
#[derive(Clone)]
enum Def {
    Int(Int, Operand, Operand),
    /// `zext i1 .. to i64`
    Bool(String),
    /// `select i1 .., i64 .., i64 ..`
    Select(String, Operand, Operand),
}

/// A flag word that came from comparing two numbers (`subs`): conditions on it are plain comparisons.
#[derive(Clone)]
struct Compared {
    width: u8,
    a: Operand,
    b: Operand,
}

struct ModCtx {
    defined: BTreeSet<u64>,
    external_guests: BTreeSet<u64>,
    helpers: BTreeSet<String>,
    ctlz: bool,
    bitreverse: bool,
    /// Vector types used with `llvm.fma.*` (declared after the bodies).
    fma: BTreeSet<&'static str>,
}

struct FnWriter<'c> {
    ctx: &'c mut ModCtx,
    out: String,
    values: BTreeMap<Value, Operand>,
    reg_cache: BTreeMap<u8, Operand>,
    reg_dirty: BTreeSet<u8>,
    v_cache: BTreeMap<u8, Operand>,
    v_dirty: BTreeSet<u8>,
    temps: u32,
    synth: u32,
    blocks: BTreeSet<u64>,
    reg_ptrs: BTreeMap<u8, String>,
    v_ptrs: BTreeMap<u8, String>,
    /// How each temporary was made, by its number.
    defs: Vec<Option<Def>>,
    /// Values already computed since the last label: the same operation again is the same temporary.
    known: HashMap<(Int, String, String), Operand>,
    /// Flag words (by temporary) made by a compare.
    compared: HashMap<String, Compared>,
    /// Whether a later guest instruction can still read NZCV here; false: a dirty flag word needn't reach memory.
    nzcv_live: bool,
}

fn mask_val(width: u8) -> u64 {
    let bits = width as u32 * 8;
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn int_bits(ty: &str) -> Option<u32> {
    match ty {
        "i1" => Some(1),
        "i8" => Some(8),
        "i16" => Some(16),
        "i32" => Some(32),
        "i64" => Some(64),
        "i128" => Some(128),
        _ => None,
    }
}

impl<'c> FnWriter<'c> {
    fn fresh(&mut self) -> String {
        let n = self.temps;
        self.temps += 1;
        format!("%t{n}")
    }
    fn synth_label(&mut self, prefix: &str) -> String {
        let n = self.synth;
        self.synth += 1;
        format!("{prefix}{n}")
    }
    fn line(&mut self, s: &str) {
        self.out.push_str("  ");
        self.out.push_str(s);
        self.out.push('\n');
    }
    fn label(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push_str(":\n");
        self.known.clear(); // (what a side path computed doesn't reach the code after it)
    }

    fn def_of(&self, name: &str) -> Option<&Def> {
        self.defs.get(name.strip_prefix("%t")?.parse::<usize>().ok()?)?.as_ref()
    }
    fn set_def(&mut self, name: &str, d: Def) {
        let n: usize = name[2..].parse().expect("a temporary");
        if self.defs.len() <= n {
            self.defs.resize(n + 1, None);
        }
        self.defs[n] = Some(d);
    }

    /// An i64 operation, folded where its value is already known: constants, operations that change nothing (adding
    /// 0, masking bits that are 0 anyway), constants that combine. LLVM would find the same, at a price per
    /// instruction; most of what plain lowering writes goes away here.
    fn int(&mut self, k: Int, a: &Operand, b: &Operand) -> Operand {
        let konst = |o: &Operand| o.name.parse::<i64>().ok().map(|v| v as u64);
        let (mut a, mut b) = (a.clone(), b.clone());
        if konst(&a).is_some()
            && konst(&b).is_none()
            && matches!(k, Int::Add | Int::And | Int::Or | Int::Xor | Int::Mul)
        {
            std::mem::swap(&mut a, &mut b);
        }
        let (ca, cb) = (konst(&a), konst(&b));
        if let (Some(x), Some(y)) = (ca, cb) {
            match k {
                Int::Add => return imm(x.wrapping_add(y)),
                Int::Sub => return imm(x.wrapping_sub(y)),
                Int::And => return imm(x & y),
                Int::Or => return imm(x | y),
                Int::Xor => return imm(x ^ y),
                Int::Mul => return imm(x.wrapping_mul(y)),
                Int::Shl if y < 64 => return imm(x << y),
                Int::Lshr if y < 64 => return imm(x >> y),
                Int::Ashr if y < 64 => return imm(((x as i64) >> y) as u64),
                _ => {}
            }
        }
        if ca == Some(0) && matches!(k, Int::Shl | Int::Lshr | Int::Ashr) {
            return imm(0);
        }
        if let Some(y) = cb {
            match k {
                Int::Add | Int::Sub | Int::Or | Int::Xor | Int::Shl | Int::Lshr | Int::Ashr if y == 0 => return a,
                Int::And if y == 0 => return imm(0),
                Int::And if !y & !a.zeros == 0 => return a, // (only bits that are 0 already)
                Int::Mul if y <= 1 => return if y == 1 { a } else { imm(0) },
                _ => {}
            }
            let inner = match self.def_of(&a.name) {
                Some(Def::Int(k2, x, c)) => konst(c).map(|c| (*k2, x.clone(), c)),
                _ => None,
            };
            if let Some((k2, x, c)) = inner {
                match (k, k2) {
                    (Int::And, Int::And) => return self.int(Int::And, &x, &imm(y & c)),
                    (Int::Or, Int::Or) => return self.int(Int::Or, &x, &imm(y | c)),
                    (Int::Xor, Int::Xor) => return self.int(Int::Xor, &x, &imm(y ^ c)),
                    (Int::Add, Int::Add) => return self.int(Int::Add, &x, &imm(y.wrapping_add(c))),
                    (Int::Sub, Int::Add) => return self.int(Int::Add, &x, &imm(c.wrapping_sub(y))),
                    (Int::Shl, Int::Shl) | (Int::Lshr, Int::Lshr) if y + c < 64 => return self.int(k, &x, &imm(y + c)),
                    _ => {}
                }
            }
            if k == Int::Sub {
                return self.int(Int::Add, &a, &imm(y.wrapping_neg())); // (one form for both)
            }
        }
        if a.name == b.name {
            match k {
                Int::And | Int::Or => return a,
                Int::Xor | Int::Sub => return imm(0),
                _ => {}
            }
        }
        if matches!(k, Int::And) && a.zeros | b.zeros == u64::MAX {
            return imm(0);
        }
        let key = (k, a.name.clone(), b.name.clone());
        if let Some(o) = self.known.get(&key) {
            return o.clone();
        }
        let zeros = match (k, cb) {
            (Int::And, _) => a.zeros | b.zeros,
            (Int::Or | Int::Xor, _) => a.zeros & b.zeros,
            (Int::Shl, Some(n)) if n < 64 => (a.zeros << n) | ((1u64 << n) - 1),
            (Int::Lshr, Some(n)) if n < 64 => (a.zeros >> n) | !(u64::MAX >> n),
            (Int::Lshr, None) => !u64::MAX.checked_shr(a.zeros.leading_ones()).unwrap_or(0),
            (Int::Add, _) => {
                // the sum of numbers below 2^n is below 2^(n+1)
                let top = a.zeros.leading_ones().min(b.zeros.leading_ones());
                if top > 1 {
                    !(u64::MAX >> (top - 1))
                } else {
                    0
                }
            }
            _ => 0,
        };
        let verb = match k {
            Int::Add => "add",
            Int::Sub => "sub",
            Int::And => "and",
            Int::Or => "or",
            Int::Xor => "xor",
            Int::Mul => "mul",
            Int::Shl => "shl",
            Int::Lshr => "lshr",
            Int::Ashr => "ashr",
        };
        let t = self.fresh();
        self.line(&format!("{t} = {verb} i64 {}, {}", a.name, b.name));
        self.set_def(&t, Def::Int(k, a, b));
        let out = Operand { ty: "i64", name: t, zeros };
        self.known.insert(key, out.clone());
        out
    }

    /// `icmp <pred> i64 a, b` for two constants, or as an instruction.
    fn cmp(&mut self, pred: &str, a: &Operand, b: &Operand) -> String {
        if let (Ok(x), Ok(y)) = (a.name.parse::<i64>(), b.name.parse::<i64>()) {
            let v = match pred {
                "eq" => x == y,
                "ne" => x != y,
                "ult" => (x as u64) < y as u64,
                _ => panic!("writer: compare {pred}"),
            };
            return v.to_string();
        }
        if pred == "ult" && b.name == "1" {
            return self.cmp("eq", a, &imm(0));
        }
        let t = self.fresh();
        self.line(&format!("{t} = icmp {pred} i64 {}, {}", a.name, b.name));
        t
    }
    /// An i1 as an i64 0 / 1.
    fn bool_i64(&mut self, c: &str) -> Operand {
        match c {
            "true" => imm(1),
            "false" => imm(0),
            _ => {
                let t = self.fresh();
                self.line(&format!("{t} = zext i1 {c} to i64"));
                self.set_def(&t, Def::Bool(c.to_string()));
                Operand { ty: "i64", name: t, zeros: !1 }
            }
        }
    }
    /// Bit `n` of an i64, looking through how it was put together: a flag taken out of a flag word is the comparison
    /// that made it.
    fn bit(&mut self, o: &Operand, n: u32) -> String {
        if o.zeros >> n & 1 == 1 {
            return "false".into();
        }
        if let Ok(v) = o.name.parse::<i64>() {
            return (v >> n & 1 == 1).to_string();
        }
        match self.def_of(&o.name).cloned() {
            Some(Def::Bool(c)) => return if n == 0 { c } else { "false".into() },
            Some(Def::Select(c, x, y)) => {
                let (x, y) = (self.bit(&x, n), self.bit(&y, n));
                return self.select_i1(&c, &x, &y);
            }
            Some(Def::Int(k, x, y)) => {
                let c = y.name.parse::<i64>().ok().map(|v| v as u64);
                match (k, c) {
                    (Int::Or | Int::Xor, _) if x.zeros >> n & 1 == 1 => return self.bit(&y, n),
                    (Int::Or | Int::Xor, _) if y.zeros >> n & 1 == 1 => return self.bit(&x, n),
                    (Int::Xor, Some(_)) => {
                        let b = self.bit(&x, n);
                        return self.not_i1(&b);
                    }
                    (Int::And, Some(_)) => return self.bit(&x, n), // (a 0 in the mask is in o.zeros)
                    (Int::Shl, Some(s)) if s <= u64::from(n) => return self.bit(&x, n - s as u32),
                    (Int::Lshr, Some(s)) if s + u64::from(n) < 64 => return self.bit(&x, n + s as u32),
                    _ => {}
                }
            }
            None => {}
        }
        let t = self.fresh();
        if n == 63 {
            self.line(&format!("{t} = icmp slt i64 {}, 0", o.name));
            return t;
        }
        let m = self.int(Int::And, o, &imm(1 << n));
        self.line(&format!("{t} = icmp ne i64 {}, 0", m.name));
        t
    }
    fn select_i1(&mut self, c: &str, x: &str, y: &str) -> String {
        match (c, x, y) {
            ("true", _, _) => x.into(),
            ("false", _, _) => y.into(),
            _ if x == y => x.into(),
            (_, "true", "false") => c.into(),
            (_, "false", "true") => self.not_i1(c),
            _ => {
                let t = self.fresh();
                self.line(&format!("{t} = select i1 {c}, i1 {x}, i1 {y}"));
                t
            }
        }
    }
    fn arg(&self, v: Value) -> Operand {
        self.values.get(&v).unwrap_or_else(|| panic!("writer: use of undefined MIR value {:?}", v.0)).clone()
    }
    fn define(&mut self, v: Value, op: Operand) {
        self.values.insert(v, op);
    }

    /// Convert `op` to LLVM type `target` (trunc/zext/bitcast/fpext).
    fn adapt_to(&mut self, op: &Operand, target: &'static str) -> Operand {
        if op.ty == target {
            return op.clone();
        }
        let src_int = int_bits(op.ty);
        let dst_int = int_bits(target);
        let src_float = matches!(op.ty, "float" | "double");
        let dst_float = matches!(target, "float" | "double");
        if let (Some(src_bits), Some(dst_bits)) = (src_int, dst_int) {
            if let (Ok(v), true) = (op.name.parse::<i128>(), src_bits <= 64) {
                // (a literal is written signed, at its own width)
                let v = v as u128 & (u128::MAX >> (128 - src_bits)) & (u128::MAX >> (128 - dst_bits));
                let sh = 128 - dst_bits;
                return opnd(target, (((v << sh) as i128) >> sh).to_string());
            }
            if src_bits == 1 && dst_bits == 64 {
                return self.bool_i64(&op.name);
            }
            let t = self.fresh();
            let verb = if src_bits > dst_bits { "trunc" } else { "zext" };
            self.line(&format!("{t} = {verb} {} {} to {target}", op.ty, op.name));
            let zeros = if dst_bits == 64 && src_bits < 64 { u64::MAX << src_bits } else { 0 };
            return Operand { ty: target, name: t, zeros };
        }
        if src_float && dst_int.is_some() {
            let int_ty: &'static str = if op.ty == "float" { "i32" } else { "i64" };
            let t = self.fresh();
            self.line(&format!("{t} = bitcast {} {} to {int_ty}", op.ty, op.name));
            let bits_op = opnd(int_ty, t);
            return self.adapt_to(&bits_op, target);
        }
        if src_int.is_some() && dst_float {
            let int_ty: &'static str = if target == "float" { "i32" } else { "i64" };
            let narrowed = self.adapt_to(op, int_ty);
            let t = self.fresh();
            self.line(&format!("{t} = bitcast {int_ty} {} to {target}", narrowed.name));
            return opnd(target, t);
        }
        if src_float && dst_float {
            let verb = if target == "double" { "fpext" } else { "fptrunc" };
            let t = self.fresh();
            self.line(&format!("{t} = {verb} {} {} to {target}", op.ty, op.name));
            return opnd(target, t);
        }
        panic!("writer: cannot adapt {} to {target}", op.ty);
    }
    fn adapt_i64(&mut self, op: &Operand) -> Operand {
        self.adapt_to(op, "i64")
    }
    fn adapt_i128(&mut self, op: &Operand) -> Operand {
        self.adapt_to(op, "i128")
    }

    fn masked(&mut self, op: Operand, width: u8) -> Operand {
        self.int(Int::And, &op, &imm(mask_val(width)))
    }
    /// A shift amount modulo the (power of two) operand size.
    fn urem_bits(&mut self, op: &Operand, bits: u32) -> Operand {
        self.int(Int::And, op, &imm(u64::from(bits) - 1))
    }
    fn sext_from_width(&mut self, op: &Operand, width: u8) -> Operand {
        // op already masked to width; sign-extend via shift pair.
        let sh = imm(64 - u64::from(width) * 8);
        let up = self.int(Int::Shl, op, &sh);
        self.int(Int::Ashr, &up, &sh)
    }

    fn cpu_ptr_reg(&mut self, r: u8) -> String {
        if let Some(p) = self.reg_ptrs.get(&r) {
            return p.clone();
        }
        let gep = match r {
            0..=30 => {
                format!("getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 0, i64 {r}")
            }
            31 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 1".to_string(),
            32 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 2".to_string(),
            33 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 3".to_string(),
            // Task 9 system slots vs runtime/cpu.h field order
            // (byte offsets): 34 REG_EXCL_ADDR = excl_addr (296,
            // field 6), 35 REG_TPIDR = tpidr (280, field 4),
            // 36 REG_TPIDRRO = tpidrro (288, field 5),
            // 37 REG_FPCR = fpcr (320, field 9),
            // 38 REG_FPSR = fpsr (328, field 10).
            34 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 6".to_string(),
            35 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 4".to_string(),
            36 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 5".to_string(),
            37 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 9".to_string(),
            38 => "getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 10".to_string(),
            _ => panic!("writer: bad guest register index {r}"),
        };
        let t = self.fresh();
        self.line(&format!("{t} = {gep}"));
        t
    }
    fn cpu_ptr_v(&mut self, n: u8) -> String {
        if let Some(p) = self.v_ptrs.get(&n) {
            return p.clone();
        }
        let t = self.fresh();
        self.line(&format!("{t} = getelementptr inbounds %struct.Cpu, ptr %cpu, i32 0, i32 12, i64 {n}"));
        t
    }
    fn load_reg_slot(&mut self, r: u8) -> Operand {
        let p = self.cpu_ptr_reg(r);
        let t = self.fresh();
        self.line(&format!("{t} = load i64, ptr {p}, align 8"));
        opnd("i64", t)
    }
    fn store_reg_slot(&mut self, r: u8, op: &Operand) {
        let op = self.adapt_i64(op);
        let p = self.cpu_ptr_reg(r);
        self.line(&format!("store i64 {}, ptr {p}, align 8", op.name));
    }
    fn load_v_slot(&mut self, n: u8) -> Operand {
        let p = self.cpu_ptr_v(n);
        let t = self.fresh();
        self.line(&format!("{t} = load i128, ptr {p}, align 16"));
        opnd("i128", t)
    }
    fn store_v_slot(&mut self, n: u8, op: &Operand) {
        let op = self.adapt_i128(op);
        let p = self.cpu_ptr_v(n);
        self.line(&format!("store i128 {}, ptr {p}, align 16", op.name));
    }

    fn get_reg(&mut self, r: u8) -> Operand {
        if let Some(op) = self.reg_cache.get(&r) {
            return op.clone();
        }
        let op = self.load_reg_slot(r);
        self.reg_cache.insert(r, op.clone());
        op
    }
    fn set_reg(&mut self, r: u8, op: Operand) {
        let op = self.adapt_i64(&op);
        self.reg_cache.insert(r, op);
        self.reg_dirty.insert(r);
    }
    fn get_v(&mut self, n: u8) -> Operand {
        if let Some(op) = self.v_cache.get(&n) {
            return op.clone();
        }
        let op = self.load_v_slot(n);
        self.v_cache.insert(n, op.clone());
        op
    }
    fn set_v(&mut self, n: u8, op: Operand) {
        let op = self.adapt_i128(&op);
        self.v_cache.insert(n, op);
        self.v_dirty.insert(n);
    }

    /// Lane load (mir LoadLane): extract bytes `[offset, offset+width)`
    /// of the current (possibly cached-dirty) i128 V value, zero-extended
    /// to i64.
    fn lane_extract(&mut self, n: u8, offset: u8, width: u8) -> Operand {
        let op = self.get_v(n);
        let shifted = if offset == 0 {
            op
        } else {
            let t = self.fresh();
            self.line(&format!("{t} = lshr i128 {}, {}", op.name, offset as u32 * 8));
            opnd("i128", t)
        };
        let load_ty = match width {
            1 => "i8",
            2 => "i16",
            4 => "i32",
            _ => "i64",
        };
        let t = self.fresh();
        self.line(&format!("{t} = trunc i128 {} to {load_ty}", shifted.name));
        if width >= 8 {
            opnd("i64", t)
        } else {
            let z = self.fresh();
            self.line(&format!("{z} = zext {load_ty} {t} to i64"));
            Operand { ty: "i64", name: z, zeros: !mask_val(width) }
        }
    }

    /// Lane store (mir StoreLane): insert the low `width` bytes of
    /// `val` into the cached i128 V value at `offset`, keeping the
    /// other bytes; marks the register dirty for the next flush.
    fn lane_insert(&mut self, n: u8, offset: u8, width: u8, val: Operand) {
        let old = self.get_v(n);
        let v = self.adapt_i128(&val);
        let shifted = if offset == 0 {
            v
        } else {
            let t = self.fresh();
            self.line(&format!("{t} = shl i128 {}, {}", v.name, offset as u32 * 8));
            opnd("i128", t)
        };
        let lane_mask: u128 = ((1u128 << (width as u32 * 8)) - 1) << (offset as u32 * 8);
        let kept_mask: u128 = !lane_mask;
        let kept = self.fresh();
        self.line(&format!("{kept} = and i128 {}, {}", old.name, kept_mask as i128));
        let ins = self.fresh();
        self.line(&format!("{ins} = and i128 {}, {}", shifted.name, lane_mask as i128));
        let r = self.fresh();
        self.line(&format!("{r} = or i128 {kept}, {ins}"));
        self.set_v(n, opnd("i128", r));
    }

    fn flush(&mut self) {
        let regs: Vec<u8> = self.reg_dirty.iter().copied().collect();
        for r in regs {
            if r == REG_NZCV && !self.nzcv_live {
                self.reg_cache.remove(&r); // (memory keeps an older word nobody reads)
                continue;
            }
            let op = self.reg_cache[&r].clone();
            self.store_reg_slot(r, &op);
        }
        self.reg_dirty.clear();
        let vs: Vec<u8> = self.v_dirty.iter().copied().collect();
        for n in vs {
            let op = self.v_cache[&n].clone();
            self.store_v_slot(n, &op);
        }
        self.v_dirty.clear();
    }
    fn flush_v(&mut self) {
        let vs: Vec<u8> = self.v_dirty.iter().copied().collect();
        for n in vs {
            let op = self.v_cache[&n].clone();
            self.store_v_slot(n, &op);
        }
        self.v_dirty.clear();
    }
    fn invalidate_v(&mut self) {
        self.v_cache.clear();
        self.v_dirty.clear();
    }

    fn invalidate(&mut self) {
        self.reg_cache.clear();
        self.reg_dirty.clear();
        self.v_cache.clear();
        self.v_dirty.clear();
    }

    fn not_i1(&mut self, x: &str) -> String {
        match x {
            "true" => return "false".into(),
            "false" => return "true".into(),
            _ => {}
        }
        let t = self.fresh();
        self.line(&format!("{t} = xor i1 {x}, true"));
        t
    }
    fn and_i1(&mut self, a: &str, b: &str) -> String {
        match (a, b) {
            ("false", _) | (_, "false") => return "false".into(),
            ("true", x) | (x, "true") => return x.into(),
            _ => {}
        }
        let t = self.fresh();
        self.line(&format!("{t} = and i1 {a}, {b}"));
        t
    }
    fn eq_i1(&mut self, a: &str, b: &str) -> String {
        match (a, b) {
            ("true", x) | (x, "true") => return x.into(),
            ("false", x) | (x, "false") => return self.not_i1(x),
            _ => {}
        }
        let t = self.fresh();
        self.line(&format!("{t} = icmp eq i1 {a}, {b}"));
        t
    }
    fn flag_i1(&mut self, idx: u8) -> String {
        let nz = self.get_reg(REG_NZCV);
        self.bit(&nz, flag_bit(idx).expect("writer: verified flag index"))
    }
    /// Condition code -> i1 operand name, per `mir::eval_cond`
    /// (COND_* in runtime/cpu.h:110-123; 14/15 unconditional).
    fn cond_i1(&mut self, cond: u8) -> String {
        assert!(cond <= 15, "writer: verified condition code <= 15, got {cond}");
        if cond >= 14 {
            return "true".to_string();
        }
        let nz = self.get_reg(REG_NZCV);
        self.cond_of(&nz, cond)
    }
    /// The condition on the flag word `nz`. After a compare it is one comparison of the numbers themselves, on either
    /// side of a conditional compare too.
    fn cond_of(&mut self, nz: &Operand, cond: u8) -> String {
        if let Some(Compared { width, a, b }) = self.compared.get(&nz.name).cloned() {
            let pred = match cond {
                0 => "eq",
                1 => "ne",
                2 => "uge",
                3 => "ult",
                8 => "ugt",
                9 => "ule",
                10 => "sge",
                11 => "slt",
                12 => "sgt",
                13 => "sle",
                _ => "", // (the sign and the overflow alone)
            };
            if !pred.is_empty() {
                let ty = if pred.starts_with('s') && width == 4 { "i32" } else { "i64" };
                let (x, y) = (self.adapt_to(&a, ty), self.adapt_to(&b, ty));
                let t = self.fresh();
                self.line(&format!("{t} = icmp {pred} {ty} {}, {}", x.name, y.name));
                return t;
            }
        }
        if let Some(Def::Select(c, x, y)) = self.def_of(&nz.name).cloned() {
            let (x, y) = (self.cond_of(&x, cond), self.cond_of(&y, cond));
            return self.select_i1(&c, &x, &y);
        }
        let flag = |w: &mut Self, idx: u8| w.bit(nz, flag_bit(idx).expect("writer: flag index"));
        let positive = match cond & !1 {
            0 => flag(self, FLAG_Z),
            2 => flag(self, FLAG_C),
            4 => flag(self, FLAG_N),
            6 => flag(self, FLAG_V),
            8 => {
                let (c, z) = (flag(self, FLAG_C), flag(self, FLAG_Z));
                let nz = self.not_i1(&z);
                self.and_i1(&c, &nz)
            }
            10 => {
                let (n, v) = (flag(self, FLAG_N), flag(self, FLAG_V));
                self.eq_i1(&n, &v)
            }
            _ => {
                let (n, v) = (flag(self, FLAG_N), flag(self, FLAG_V));
                let eq = self.eq_i1(&n, &v);
                let z = flag(self, FLAG_Z);
                let nz = self.not_i1(&z);
                self.and_i1(&nz, &eq)
            }
        };
        if cond & 1 == 1 {
            self.not_i1(&positive)
        } else {
            positive
        }
    }

    fn binop(&mut self, kind: BinKind, width: u8, a: Operand, b: Operand) -> Operand {
        let bits = width as u32 * 8;
        let a = self.adapt_i64(&a);
        let b = self.adapt_i64(&b);
        let am = self.masked(a, width);
        let bm = self.masked(b, width);
        match kind {
            // Plain ops only: guest arithmetic wraps (see module docs).
            BinKind::Add => {
                let r = self.int(Int::Add, &am, &bm);
                self.masked(r, width)
            }
            BinKind::Sub => {
                let r = self.int(Int::Sub, &am, &bm);
                self.masked(r, width)
            }
            BinKind::And => self.int(Int::And, &am, &bm),
            BinKind::Or => self.int(Int::Or, &am, &bm),
            BinKind::Xor => {
                if let (Some(Def::Bool(c)), "1") = (self.def_of(&am.name).cloned(), bm.name.as_str()) {
                    let n = self.not_i1(&c);
                    return self.bool_i64(&n);
                }
                self.int(Int::Xor, &am, &bm)
            }
            BinKind::Mul => {
                let r = self.int(Int::Mul, &am, &bm);
                self.masked(r, width)
            }
            BinKind::Shl => {
                let amt = self.urem_bits(&bm, bits);
                let r = self.int(Int::Shl, &am, &amt);
                self.masked(r, width)
            }
            BinKind::Lshr => {
                let amt = self.urem_bits(&bm, bits);
                self.int(Int::Lshr, &am, &amt)
            }
            BinKind::Ashr => {
                let amt = self.urem_bits(&bm, bits);
                let src = if bits >= 64 { am.clone() } else { self.sext_from_width(&am, width) };
                let r = self.int(Int::Ashr, &src, &amt);
                self.masked(r, width)
            }
            BinKind::Ror => {
                let s = self.urem_bits(&bm, bits);
                let raw = self.int(Int::Sub, &imm(u64::from(bits)), &s);
                let amt2 = self.urem_bits(&raw, bits);
                let left = self.int(Int::Shl, &am, &amt2);
                let right = self.int(Int::Lshr, &am, &s);
                let r = self.int(Int::Or, &left, &right);
                self.masked(r, width)
            }
            BinKind::Ult => {
                let c = self.cmp("ult", &am, &bm);
                self.bool_i64(&c)
            }
            BinKind::Udiv => {
                // Division by zero yields 0 (runtime/cpu.h udiv64).
                // The div must sit under a branch: a select-guarded
                // udiv still executes the trapping divide on x86.
                let isz = self.fresh();
                self.line(&format!("{isz} = icmp eq i64 {}, 0", bm.name));
                let zero = self.synth_label("divzero");
                let do_label = self.synth_label("divdo");
                let cont = self.synth_label("divcont");
                self.line(&format!("br i1 {isz}, label %{zero}, label %{do_label}"));
                self.label(&zero);
                self.line(&format!("br label %{cont}"));
                self.label(&do_label);
                let q = self.fresh();
                self.line(&format!("{q} = udiv i64 {}, {}", am.name, bm.name));
                self.line(&format!("br label %{cont}"));
                self.label(&cont);
                let t = self.fresh();
                self.line(&format!("{t} = phi i64 [ 0, %{zero} ], [ {q}, %{do_label} ]"));
                opnd("i64", t)
            }
            BinKind::Sdiv => {
                // By zero yields 0; INT_MIN / -1 yields INT_MIN
                // (runtime/cpu.h sdiv64). Below width 8 the quotient
                // is computed on sign-extended i64 operands, where
                // INT_MIN/-1 cannot overflow, then masked. As with
                // udiv, the divide sits under branches: neither a
                // zero divisor nor the overflow pair may execute it.
                let (a_s, b_s) = if bits >= 64 {
                    (am.clone(), bm.clone())
                } else {
                    (self.sext_from_width(&am, width), self.sext_from_width(&bm, width))
                };
                let isz = self.fresh();
                self.line(&format!("{isz} = icmp eq i64 {}, 0", b_s.name));
                let zero = self.synth_label("divzero");
                let do_label = self.synth_label("divdo");
                let cont = self.synth_label("divcont");
                self.line(&format!("br i1 {isz}, label %{zero}, label %{do_label}"));
                self.label(&zero);
                self.line(&format!("br label %{cont}"));
                self.label(&do_label);
                // Incoming phi edges: (value, predecessor label).
                let mut phi: Vec<(String, String)> = vec![("0".to_string(), zero.clone())];
                if bits >= 64 {
                    let ismin = self.fresh();
                    self.line(&format!("{ismin} = icmp eq i64 {}, {}", a_s.name, i64::MIN));
                    let isneg1 = self.fresh();
                    self.line(&format!("{isneg1} = icmp eq i64 {}, -1", b_s.name));
                    let both = self.fresh();
                    self.line(&format!("{both} = and i1 {ismin}, {isneg1}"));
                    let ovf = self.synth_label("divovf");
                    let calc = self.synth_label("divcalc");
                    self.line(&format!("br i1 {both}, label %{ovf}, label %{calc}"));
                    self.label(&ovf);
                    self.line(&format!("br label %{cont}"));
                    phi.push((format!("{}", i64::MIN), ovf));
                    self.label(&calc);
                    let q = self.fresh();
                    self.line(&format!("{q} = sdiv i64 {}, {}", a_s.name, b_s.name));
                    self.line(&format!("br label %{cont}"));
                    phi.push((q, calc));
                } else {
                    let q = self.fresh();
                    self.line(&format!("{q} = sdiv i64 {}, {}", a_s.name, b_s.name));
                    self.line(&format!("br label %{cont}"));
                    phi.push((q, do_label.clone()));
                }
                self.label(&cont);
                let t = self.fresh();
                let edges: Vec<String> = phi.iter().map(|(v, l)| format!("[ {v}, %{l} ]")).collect();
                self.line(&format!("{t} = phi i64 {}", edges.join(", ")));
                self.masked(opnd("i64", t), width)
            }
            BinKind::MulHiU => {
                let az = self.fresh();
                self.line(&format!("{az} = zext i64 {} to i128", am.name));
                let bz = self.fresh();
                self.line(&format!("{bz} = zext i64 {} to i128", bm.name));
                let p = self.fresh();
                self.line(&format!("{p} = mul i128 {az}, {bz}"));
                let hi = self.fresh();
                self.line(&format!("{hi} = lshr i128 {p}, 64"));
                let t = self.fresh();
                self.line(&format!("{t} = trunc i128 {hi} to i64"));
                opnd("i64", t)
            }
            BinKind::MulHiS => {
                let az = self.fresh();
                self.line(&format!("{az} = sext i64 {} to i128", am.name));
                let bz = self.fresh();
                self.line(&format!("{bz} = sext i64 {} to i128", bm.name));
                let p = self.fresh();
                self.line(&format!("{p} = mul i128 {az}, {bz}"));
                let hi = self.fresh();
                self.line(&format!("{hi} = ashr i128 {p}, 64"));
                let t = self.fresh();
                self.line(&format!("{t} = trunc i128 {hi} to i64"));
                opnd("i64", t)
            }
        }
    }

    fn unop(&mut self, kind: UnKind, width: u8, a: Operand) -> Operand {
        let bits = width as u32 * 8;
        let a = self.adapt_i64(&a);
        let am = self.masked(a, width);
        match kind {
            UnKind::Not => self.int(Int::Xor, &am, &imm(mask_val(width))),
            UnKind::Neg => {
                let r = self.int(Int::Sub, &imm(0), &am);
                self.masked(r, width)
            }
            UnKind::Clz => {
                self.ctx.ctlz = true;
                let aligned = self.int(Int::Shl, &am, &imm(64 - u64::from(bits)));
                let cnt = self.fresh();
                self.line(&format!("{cnt} = call i64 @llvm.ctlz.i64(i64 {}, i1 false)", aligned.name));
                // ctlz(0) with is_zero_poison=false is 64 at i64; the
                // width result for a zero input is `bits`.
                let isz = self.fresh();
                self.line(&format!("{isz} = icmp eq i64 {}, 0", am.name));
                let t = self.fresh();
                self.line(&format!("{t} = select i1 {isz}, i64 {bits}, i64 {cnt}"));
                opnd("i64", t)
            }
            UnKind::Rbit => {
                self.ctx.bitreverse = true;
                let rev = self.fresh();
                self.line(&format!("{rev} = call i64 @llvm.bitreverse.i64(i64 {})", am.name));
                if bits >= 64 {
                    opnd("i64", rev)
                } else {
                    // Reversal of the low `bits` lands in the high
                    // bits of the i64 reversal; shift it back down.
                    let t = self.fresh();
                    self.line(&format!("{t} = lshr i64 {rev}, {}", 64 - bits));
                    opnd("i64", t)
                }
            }
        }
    }

    fn select_op(&mut self, cond: u8, a: Operand, b: Operand) -> Operand {
        let c = self.cond_i1(cond);
        let target: &'static str = if a.ty == "i128" || b.ty == "i128" {
            "i128"
        } else if a.ty == "float" || b.ty == "float" {
            "float"
        } else if a.ty == "double" || b.ty == "double" {
            "double"
        } else {
            "i64"
        };
        let ao = self.adapt_to(&a, target);
        let bo = self.adapt_to(&b, target);
        match c.as_str() {
            "true" => return ao,
            "false" => return bo,
            _ => {}
        }
        if ao == bo {
            return ao;
        }
        let t = self.fresh();
        self.line(&format!("{t} = select i1 {c}, {target} {}, {target} {}", ao.name, bo.name));
        let zeros = if target == "i64" { ao.zeros & bo.zeros } else { 0 };
        if target == "i64" {
            self.set_def(&t, Def::Select(c, ao, bo));
        }
        Operand { ty: target, name: t, zeros }
    }

    /// Scalar FADD/FSUB/FMUL/FNMUL/FDIV (`ffi_fp_op_s`/`ffi_fp_op_d` with constant op and registers) inline:
    /// the helper's own fast path (runtime/simd_fp.h `op`: FPCR.FZ/RMode clear, a result that is not NaN) as native
    /// IR, and the helper itself only when FPCR asks for the slow path or the result needs the Arm NaN rules.
    /// Both paths leave v[d] = the result's bits zero-extended (FP_SETS/FP_SETD), so they join in one phi and the
    /// V registers stay in SSA on the fast path. Returns false (nothing emitted) for any other call.
    fn fp_op_inline(&mut self, symbol: &str, args: &[Value]) -> bool {
        let dbl = match symbol {
            "ffi_fp_op_s" => false,
            "ffi_fp_op_d" => true,
            _ => return false,
        };
        if args.len() != 4 {
            return false;
        }
        let ops: Vec<Operand> = args.iter().map(|v| self.arg(*v)).collect();
        let Some(k) = ops.iter().map(|o| o.name.parse::<i64>().ok()).collect::<Option<Vec<i64>>>() else {
            return false;
        };
        if k[1..].iter().any(|&r| !(0..=31).contains(&r)) {
            return false;
        }
        let (op, d, n, m) = (k[0], k[1] as u8, k[2] as u8, k[3] as u8);
        // runtime/simd.h: FOP_ADD 0, FOP_SUB 1, FOP_MUL 2, FOP_NMUL 4, FOP_DIV 5
        let inst = match op {
            0 => "fadd",
            1 => "fsub",
            2 | 4 => "fmul",
            5 => "fdiv",
            _ => return false,
        };
        let (fty, ity) = if dbl { ("double", "i64") } else { ("float", "i32") };
        let lane0 = |w: &mut Self, r: u8| -> String {
            let v = w.get_v(r);
            let t = w.fresh();
            w.line(&format!("{t} = trunc i128 {} to {ity}", v.name));
            let f = w.fresh();
            w.line(&format!("{f} = bitcast {ity} {t} to {fty}"));
            f
        };
        let a = lane0(self, n);
        let b = lane0(self, m);
        let mut r = self.fresh();
        self.line(&format!("{r} = {inst} {fty} {a}, {b}"));
        if op == 4 {
            let neg = self.fresh();
            self.line(&format!("{neg} = fneg {fty} {r}"));
            r = neg;
        }
        let rb = self.fresh();
        self.line(&format!("{rb} = bitcast {fty} {r} to {ity}"));
        let fast = self.fresh();
        self.line(&format!("{fast} = zext {ity} {rb} to i128"));
        let fpcr = self.get_reg(skyward_mir::REG_FPCR);
        let fpcr = self.adapt_i64(&fpcr);
        let slowbits = self.fresh();
        self.line(&format!("{slowbits} = and i64 {}, {}", fpcr.name, 0x01C0_0000u64)); // FPCR_FZ | FPCR_RM
        let is_slow = self.fresh();
        self.line(&format!("{is_slow} = icmp ne i64 {slowbits}, 0"));
        let is_nan = self.fresh();
        self.line(&format!("{is_nan} = fcmp uno {fty} {r}, {r}"));
        let bad = self.fresh();
        self.line(&format!("{bad} = or i1 {is_slow}, {is_nan}"));
        let (sl, fl, jl) = (self.synth_label("fpslow"), self.synth_label("fpfast"), self.synth_label("fpjoin"));
        self.line(&format!("br i1 {bad}, label %{sl}, label %{fl}"));
        // Slow: the helper reads cpu->v and cpu->fpcr from memory. Store what the caches hold dirty there (the caches
        // keep their state: the fast path stored nothing, and storing a dirty value twice is harmless).
        self.label(&sl);
        let dirty_v: Vec<u8> = self.v_dirty.iter().copied().collect();
        for x in dirty_v {
            let op = self.v_cache[&x].clone();
            self.store_v_slot(x, &op);
        }
        if self.reg_dirty.contains(&skyward_mir::REG_FPCR) {
            let op = self.reg_cache[&skyward_mir::REG_FPCR].clone();
            self.store_reg_slot(skyward_mir::REG_FPCR, &op);
        }
        self.ctx.helpers.insert(symbol.to_string());
        self.line(&format!("call void @{symbol}(ptr %cpu, i32 {op}, i32 {d}, i32 {n}, i32 {m})"));
        let slow = self.load_v_slot(d);
        self.line(&format!("br label %{jl}"));
        self.label(&fl);
        self.line(&format!("br label %{jl}"));
        self.label(&jl);
        let res = self.fresh();
        self.line(&format!("{res} = phi i128 [ {fast}, %{fl} ], [ {}, %{sl} ]", slow.name));
        self.set_v(d, opnd("i128", res));
        true
    }

    /// FCMP/FCMPE (`ffi_fcmp_s`/`ffi_fcmp_d` with constant operands) inline: with FPCR.FZ clear the helper's
    /// `cmp` is a plain ordered compare (runtime/simd_fp.h `cmp`: EQ 0x6, LT 0x8, GT 0x2, unordered 0x3 in NZCV),
    /// so NZCV is computed in IR and stays in the register cache; FZ set calls the helper. Returns false (nothing
    /// emitted) for any other call.
    fn fcmp_inline(&mut self, symbol: &str, args: &[Value]) -> bool {
        let dbl = match symbol {
            "ffi_fcmp_s" => false,
            "ffi_fcmp_d" => true,
            _ => return false,
        };
        if args.len() != 3 {
            return false;
        }
        let ops: Vec<Operand> = args.iter().map(|v| self.arg(*v)).collect();
        let Some(k) = ops.iter().map(|o| o.name.parse::<i64>().ok()).collect::<Option<Vec<i64>>>() else {
            return false;
        };
        if k[1..].iter().any(|&r| !(0..=31).contains(&r)) {
            return false;
        }
        let (zero, n, m) = (k[0], k[1] as u8, k[2] as u8);
        let (fty, ity) = if dbl { ("double", "i64") } else { ("float", "i32") };
        let lane0 = |w: &mut Self, r: u8| -> String {
            let v = w.get_v(r);
            let t = w.fresh();
            w.line(&format!("{t} = trunc i128 {} to {ity}", v.name));
            let f = w.fresh();
            w.line(&format!("{f} = bitcast {ity} {t} to {fty}"));
            f
        };
        let a = lane0(self, n);
        let b = if zero != 0 { "0.0".to_string() } else { lane0(self, m) };
        let mut cur = "805306368".to_string(); // 0x30000000 unordered
        for (pred, val) in [("ogt", 0x2000_0000u64), ("olt", 0x8000_0000), ("oeq", 0x6000_0000)] {
            let c = self.fresh();
            self.line(&format!("{c} = fcmp {pred} {fty} {a}, {b}"));
            let s = self.fresh();
            self.line(&format!("{s} = select i1 {c}, i64 {val}, i64 {cur}"));
            cur = s;
        }
        let fpcr = self.get_reg(skyward_mir::REG_FPCR);
        let fpcr = self.adapt_i64(&fpcr);
        let fzbit = self.fresh();
        self.line(&format!("{fzbit} = and i64 {}, {}", fpcr.name, 0x0100_0000u64)); // FPCR_FZ
        let is_slow = self.fresh();
        self.line(&format!("{is_slow} = icmp ne i64 {fzbit}, 0"));
        let (sl, fl, jl) = (self.synth_label("fcslow"), self.synth_label("fcfast"), self.synth_label("fcjoin"));
        self.line(&format!("br i1 {is_slow}, label %{sl}, label %{fl}"));
        self.label(&sl);
        let dirty_v: Vec<u8> = self.v_dirty.iter().copied().collect();
        for x in dirty_v {
            let op = self.v_cache[&x].clone();
            self.store_v_slot(x, &op);
        }
        if self.reg_dirty.contains(&skyward_mir::REG_FPCR) {
            let op = self.reg_cache[&skyward_mir::REG_FPCR].clone();
            self.store_reg_slot(skyward_mir::REG_FPCR, &op);
        }
        self.ctx.helpers.insert(symbol.to_string());
        self.line(&format!("call void @{symbol}(ptr %cpu, i32 {zero}, i32 {n}, i32 {m})"));
        let slow = self.load_reg_slot(REG_NZCV);
        self.line(&format!("br label %{jl}"));
        self.label(&fl);
        self.line(&format!("br label %{jl}"));
        self.label(&jl);
        let res = self.fresh();
        self.line(&format!("{res} = phi i64 [ {cur}, %{fl} ], [ {}, %{sl} ]", slow.name));
        self.set_reg(REG_NZCV, opnd("i64", res));
        true
    }

    /// The pure bit-moving vector helpers with constant operands, as i128 IR on the cached V registers:
    /// `ffi_logic3` (AND/BIC/ORR/ORN/EOR/BSL/BIT/BIF, runtime/simd_ffi.c) and `ffi_dup_elem` (DUP element: the lane
    /// times a constant with a 1 in each destination lane, no carries since the lane fits). Q=0 clears bits 64..127
    /// like VW. Returns false (nothing emitted) for any other call or a non-constant operand.
    fn vec_bits_inline(&mut self, symbol: &str, args: &[Value]) -> bool {
        if symbol != "ffi_logic3" && symbol != "ffi_dup_elem" {
            return false;
        }
        let ops: Vec<Operand> = args.iter().map(|v| self.arg(*v)).collect();
        let Some(k) = ops.iter().map(|o| o.name.parse::<i64>().ok()).collect::<Option<Vec<i64>>>() else {
            return false;
        };
        let reg = |x: i64| (0..=31).contains(&x);
        let bin = |w: &mut Self, op: &str, a: &str, b: &str| -> String {
            let t = w.fresh();
            w.line(&format!("{t} = {op} i128 {a}, {b}"));
            t
        };
        let not = |w: &mut Self, a: &str| -> String {
            let t = w.fresh();
            w.line(&format!("{t} = xor i128 {a}, -1"));
            t
        };
        let (d, q, r) = if symbol == "ffi_logic3" {
            if k.len() != 6
                || !(0..=1).contains(&k[0])
                || !(0..=3).contains(&k[1])
                || !reg(k[3])
                || !reg(k[4])
                || !reg(k[5])
            {
                return false;
            }
            let (u, sz, q, d, n, m) = (k[0], k[1], k[2], k[3] as u8, k[4] as u8, k[5] as u8);
            let a = self.get_v(n);
            let a = self.adapt_i128(&a).name;
            let b = self.get_v(m);
            let b = self.adapt_i128(&b).name;
            let r = match (u, sz) {
                (0, 0) => bin(self, "and", &a, &b),
                (0, 1) => {
                    let nb = not(self, &b);
                    bin(self, "and", &a, &nb)
                }
                (0, 2) => bin(self, "or", &a, &b),
                (0, 3) => {
                    let nb = not(self, &b);
                    bin(self, "or", &a, &nb)
                }
                (1, 0) => bin(self, "xor", &a, &b),
                _ => {
                    // BSL: (o & a) | (~o & b); BIT: (o & ~b) | (a & b); BIF: (o & b) | (a & ~b) — as a select by mask
                    let o = self.get_v(d);
                    let o = self.adapt_i128(&o).name;
                    let (mask, t, f) = match sz {
                        1 => (o.clone(), a.clone(), b.clone()),
                        2 => (b.clone(), a.clone(), o.clone()),
                        _ => (b.clone(), o.clone(), a.clone()),
                    };
                    let x = bin(self, "xor", &t, &f);
                    let y = bin(self, "and", &x, &mask);
                    bin(self, "xor", &y, &f)
                }
            };
            (d, q, r)
        } else {
            if k.len() != 5 || !(0..=3).contains(&k[0]) || !reg(k[2]) || !reg(k[3]) {
                return false;
            }
            let (sz, q, d, n, idx) = (k[0], k[1], k[2] as u8, k[3] as u8, k[4]);
            let eb = 8i64 << sz;
            if idx < 0 || (idx + 1) * eb > 128 {
                return false;
            }
            let ne = ((8i64 << (q != 0) as i64) >> sz) as u32;
            let a = self.get_v(n);
            let a = self.adapt_i128(&a).name;
            let sh = bin(self, "lshr", &a, &format!("{}", idx * eb));
            let lane = bin(self, "and", &sh, &format!("{}", (1u128 << eb) - 1));
            let rep: u128 = (0..ne).map(|i| 1u128 << (i as i64 * eb)).sum();
            (d, q, bin(self, "mul", &lane, &format!("{rep}")))
        };
        let r = if q == 0 { bin(self, "and", &r, &format!("{}", u64::MAX)) } else { r };
        self.set_v(d, opnd("i128", r));
        true
    }

    /// Vector FADD/FSUB/FMUL/FMULX/FNMUL/FDIV and FMLA/FMLS, whole-vector and by element (`ffi_sv_fop_*`,
    /// `ffi_sv_fop_madd_*`, `ffi_fp_idx_mul_*`, `ffi_fp_idx_madd_*` with constant operands) inline: the helper's own
    /// fast path (runtime/simd_fp.h `vop`: FPCR.FZ/RMode clear and no NaN lane) as native vector IR, the helper only
    /// when FPCR asks for the slow path or a lane is NaN (MULX's inf*0, the Arm NaN rules), joined by a phi.
    /// Q=0 single precision works on the low two lanes (the helper's upper lanes are zeros that VW drops).
    fn vfp_inline(&mut self, symbol: &str, args: &[Value]) -> bool {
        #[cfg(test)]
        if tests::NO_VFP_INLINE.with(|c| c.get()) {
            return false;
        }
        let Some(base) = symbol.strip_prefix("ffi_") else { return false };
        let (kind, dbl) = match base {
            "sv_fop_s" => (0, false),
            "sv_fop_d" => (0, true),
            "sv_fop_madd_s" => (1, false),
            "sv_fop_madd_d" => (1, true),
            "fp_idx_mul_s" => (2, false),
            "fp_idx_mul_d" => (2, true),
            "fp_idx_madd_s" => (3, false),
            "fp_idx_madd_d" => (3, true),
            _ => return false,
        };
        let ops: Vec<Operand> = args.iter().map(|v| self.arg(*v)).collect();
        let Some(k) = ops.iter().map(|o| o.name.parse::<i64>().ok()).collect::<Option<Vec<i64>>>() else {
            return false;
        };
        let want = [6, 5, 6, 6][kind];
        if k.len() != want {
            return false;
        }
        // (op, neg, Q, d, n, m, idx); op 8 = FOP_MADD
        let (op, neg, q, d, n, m, idx) = match kind {
            0 => (k[0], k[1], k[2], k[3], k[4], k[5], -1),
            1 => (8, k[0], k[1], k[2], k[3], k[4], -1),
            2 => (k[0], 0, k[1], k[2], k[3], k[4], k[5]),
            _ => (8, k[0], k[1], k[2], k[3], k[4], k[5]),
        };
        if ![d, n, m].iter().all(|r| (0..=31).contains(r)) || (dbl && q == 0) || !matches!(op, 0..=5 | 8) {
            return false;
        }
        let lanes_full = if dbl { 2 } else { 4 };
        if idx >= lanes_full {
            return false;
        }
        let (d, n, m) = (d as u8, n as u8, m as u8);
        let ety = if dbl { "double" } else { "float" };
        let full_vt: &'static str = if dbl { "<2 x double>" } else { "<4 x float>" };
        let (vt, nl): (&'static str, u32) = if dbl {
            ("<2 x double>", 2)
        } else if q != 0 {
            ("<4 x float>", 4)
        } else {
            ("<2 x float>", 2)
        };
        let vec_of = |w: &mut Self, r: u8| -> String {
            let v = w.get_v(r);
            let v = w.adapt_i128(&v).name;
            let t = w.fresh();
            if nl * if dbl { 64 } else { 32 } == 128 {
                w.line(&format!("{t} = bitcast i128 {v} to {vt}"));
            } else {
                let lo = w.fresh();
                w.line(&format!("{lo} = trunc i128 {v} to i64"));
                w.line(&format!("{t} = bitcast i64 {lo} to {vt}"));
            }
            t
        };
        let mut a = vec_of(self, n);
        if neg != 0 {
            let t = self.fresh();
            self.line(&format!("{t} = fneg {vt} {a}"));
            a = t;
        }
        let b = if idx >= 0 {
            let v = self.get_v(m);
            let v = self.adapt_i128(&v).name;
            let fv = self.fresh();
            self.line(&format!("{fv} = bitcast i128 {v} to {full_vt}"));
            let x = self.fresh();
            self.line(&format!("{x} = extractelement {full_vt} {fv}, i32 {idx}"));
            let ins = self.fresh();
            self.line(&format!("{ins} = insertelement {vt} poison, {ety} {x}, i32 0"));
            let sp = self.fresh();
            self.line(&format!("{sp} = shufflevector {vt} {ins}, {vt} poison, <{nl} x i32> zeroinitializer"));
            sp
        } else {
            vec_of(self, m)
        };
        let r = self.fresh();
        match op {
            0 => self.line(&format!("{r} = fadd {vt} {a}, {b}")),
            1 => self.line(&format!("{r} = fsub {vt} {a}, {b}")),
            2..=4 => self.line(&format!("{r} = fmul {vt} {a}, {b}")),
            5 => self.line(&format!("{r} = fdiv {vt} {a}, {b}")),
            _ => {
                let acc = vec_of(self, d);
                let sfx = match vt {
                    "<4 x float>" => "v4f32",
                    "<2 x float>" => "v2f32",
                    _ => "v2f64",
                };
                self.ctx.fma.insert(vt);
                self.line(&format!("{r} = call {vt} @llvm.fma.{sfx}({vt} {a}, {vt} {b}, {vt} {acc})"));
            }
        }
        let r = if op == 4 {
            let t = self.fresh();
            self.line(&format!("{t} = fneg {vt} {r}"));
            t
        } else {
            r
        };
        let fast = self.fresh();
        if nl * if dbl { 64 } else { 32 } == 128 {
            self.line(&format!("{fast} = bitcast {vt} {r} to i128"));
        } else {
            let lo = self.fresh();
            self.line(&format!("{lo} = bitcast {vt} {r} to i64"));
            self.line(&format!("{fast} = zext i64 {lo} to i128"));
        }
        let fpcr = self.get_reg(skyward_mir::REG_FPCR);
        let fpcr = self.adapt_i64(&fpcr);
        let slowbits = self.fresh();
        self.line(&format!("{slowbits} = and i64 {}, {}", fpcr.name, 0x01C0_0000u64)); // FPCR_FZ | FPCR_RM
        let is_slow = self.fresh();
        self.line(&format!("{is_slow} = icmp ne i64 {slowbits}, 0"));
        let nanv = self.fresh();
        self.line(&format!("{nanv} = fcmp uno {vt} {r}, {r}"));
        let nanb = self.fresh();
        self.line(&format!("{nanb} = bitcast <{nl} x i1> {nanv} to i{nl}"));
        let is_nan = self.fresh();
        self.line(&format!("{is_nan} = icmp ne i{nl} {nanb}, 0"));
        let bad = self.fresh();
        self.line(&format!("{bad} = or i1 {is_slow}, {is_nan}"));
        let (sl, fl, jl) = (self.synth_label("fvslow"), self.synth_label("fvfast"), self.synth_label("fvjoin"));
        self.line(&format!("br i1 {bad}, label %{sl}, label %{fl}"));
        self.label(&sl);
        let dirty_v: Vec<u8> = self.v_dirty.iter().copied().collect();
        for x in dirty_v {
            let o = self.v_cache[&x].clone();
            self.store_v_slot(x, &o);
        }
        if self.reg_dirty.contains(&skyward_mir::REG_FPCR) {
            let o = self.reg_cache[&skyward_mir::REG_FPCR].clone();
            self.store_reg_slot(skyward_mir::REG_FPCR, &o);
        }
        self.ctx.helpers.insert(symbol.to_string());
        let call_args: Vec<String> = k.iter().map(|x| format!("i32 {x}")).collect();
        self.line(&format!("call void @{symbol}(ptr %cpu, {})", call_args.join(", ")));
        let slow = self.load_v_slot(d);
        self.line(&format!("br label %{jl}"));
        self.label(&fl);
        self.line(&format!("br label %{jl}"));
        self.label(&jl);
        let res = self.fresh();
        self.line(&format!("{res} = phi i128 [ {fast}, %{fl} ], [ {}, %{sl} ]", slow.name));
        self.set_v(d, opnd("i128", res));
        true
    }

    fn call_helper(&mut self, symbol: &str, args: &[Value]) -> Operand {
        let sig = helper_sig(symbol)
            .unwrap_or_else(|| panic!("writer: CallHelper symbol {symbol:?} has no registered signature"));
        let arg_ops: Vec<Operand> = args.iter().map(|v| self.arg(*v)).collect();
        // Sync by the helper's effects: a helper without a Cpu* cannot touch guest state; most ffi_* helpers
        // touch cpu->v only, a few read c->x, and two write c->x or c->nzcv; rt_* and the exclusive monitor
        // helpers (excl_ldx and excl_stx) keep the full sync.
        let has_cpu = sig.params.contains(&HelperTy::CpuPtr);
        let x_scalar = matches!(symbol, "ffi_toint_s_x" | "ffi_toint_d_x");
        let x_read = matches!(symbol, "ffi_fromint_s_gp" | "ffi_fromint_d_gp" | "ffi_dup_gp");
        let nzcv_write = matches!(symbol, "ffi_fcmp_s" | "ffi_fcmp_d" | "ffi_fccmp_s" | "ffi_fccmp_d");
        let full = has_cpu
            && !symbol.starts_with("ffi_")
            && symbol != "excl_lda8"
            && symbol != "excl_lda16"
            && symbol != "excl_lda32"
            && symbol != "excl_lda64"
            && symbol != "excl_stl8"
            && symbol != "excl_stl16"
            && symbol != "excl_stl32"
            && symbol != "excl_stl64";
        if !has_cpu || symbol == "ffi_fence" {
            // no Cpu*: nothing cached in the writer can change
        } else if full || x_scalar || x_read {
            self.flush();
        } else if nzcv_write {
            self.flush_v();
            // FCCMP reads the incoming flags (runtime/simd_ffi.c ffi_cond) before it writes them
            if symbol.starts_with("ffi_fccmp") && self.reg_dirty.contains(&REG_NZCV) {
                let op = self.reg_cache[&REG_NZCV].clone();
                self.store_reg_slot(REG_NZCV, &op);
            }
            self.reg_cache.remove(&REG_NZCV);
            self.reg_dirty.remove(&REG_NZCV);
        } else {
            // an ffi_* helper over cpu->v (and memory): its v reads need the flush, its v writes the drop
            self.flush_v();
        }
        let mut call_args: Vec<String> = Vec::new();
        let mut it = arg_ops.into_iter();
        for p in sig.params {
            match p {
                HelperTy::CpuPtr => call_args.push("ptr %cpu".to_string()),
                HelperTy::Void => panic!("writer: void parameter in {symbol:?} signature"),
                other => {
                    let ty = ty_name(*other);
                    let a = it
                        .next()
                        .unwrap_or_else(|| panic!("writer: {symbol:?} called with too few args for its signature"));
                    let ao = self.adapt_to(&a, ty);
                    call_args.push(format!("{ty} {}", ao.name));
                }
            }
        }
        if it.next().is_some() {
            panic!("writer: {symbol:?} called with too many args for its signature");
        }
        self.ctx.helpers.insert(symbol.to_string());
        let joined = call_args.join(", ");
        let result = if sig.ret == HelperTy::Void {
            self.line(&format!("call void @{symbol}({joined})"));
            opnd("i64", "0".to_string())
        } else {
            let rt = ty_name(sig.ret);
            let t = self.fresh();
            self.line(&format!("{t} = call {rt} @{symbol}({joined})"));
            opnd(rt, t)
        };
        if has_cpu && symbol != "ffi_fence" {
            if full || x_scalar || x_read {
                self.invalidate();
            } else {
                self.invalidate_v();
            }
        }
        result
    }

    fn guest_call_line(&mut self, target: u64) {
        if !self.ctx.defined.contains(&target) {
            self.ctx.external_guests.insert(target);
        }
        self.line(&format!("call void @f_{target:x}(ptr %cpu)"));
    }
    fn guest_tail_line(&mut self, target: u64) {
        if !self.ctx.defined.contains(&target) {
            self.ctx.external_guests.insert(target);
        }
        self.line(&format!("musttail call void @f_{target:x}(ptr %cpu)"));
    }
    fn dispatch_tail(&mut self) {
        self.line("musttail call void @rt_dispatch(ptr %cpu)");
        self.line("ret void");
    }

    /// Label for one cond-branch side: its block label when
    /// internal, else a fresh synthesized label recorded in `ext`
    /// (emitted after the `br` by `cond_br`).
    fn cond_side_label(&mut self, t: u64, ext: &mut Vec<(String, u64)>) -> String {
        if self.blocks.contains(&t) {
            format!("bb_{t:x}")
        } else {
            let l = self.synth_label("cond_ext");
            ext.push((l.clone(), t));
            l
        }
    }

    /// Emit `br i1 %c` for a cond terminator whose sides may be
    /// external (Task 7): internal sides branch to their block
    /// label; external sides branch to a synthesized block that
    /// stores pc=target then musttail-dispatches — the
    /// external-fallthrough `Call` shape. The caller flushed dirty
    /// regs (C4 sync) before this `br`, so the dispatch (internal
    /// block or synth block alike) sees synced state. With both
    /// sides internal this emits exactly the plain two-label `br`.
    fn cond_br(&mut self, c: &str, taken: u64, fall: u64) {
        let mut ext: Vec<(String, u64)> = Vec::new();
        let tlabel = self.cond_side_label(taken, &mut ext);
        let flabel = self.cond_side_label(fall, &mut ext);
        self.line(&format!("br i1 {c}, label %{tlabel}, label %{flabel}"));
        for (label, target) in ext {
            self.label(&label);
            self.store_reg_slot(REG_PC, &opnd("i64", format!("{target}")));
            self.dispatch_tail();
        }
    }
}

fn emit_function(f: &MirFunction, ctx: &mut ModCtx, readers: Option<&FlagReaders>) -> String {
    let mut w = FnWriter {
        ctx,
        out: String::new(),
        values: BTreeMap::new(),
        reg_cache: BTreeMap::new(),
        reg_dirty: BTreeSet::new(),
        v_cache: BTreeMap::new(),
        v_dirty: BTreeSet::new(),
        temps: 0,
        synth: 0,
        blocks: f.blocks.iter().map(|b| b.addr).collect(),
        reg_ptrs: BTreeMap::new(),
        v_ptrs: BTreeMap::new(),
        defs: Vec::new(),
        known: HashMap::new(),
        compared: HashMap::new(),
        nzcv_live: true,
    };
    let flags = FlagLiveness::new(f, readers, true);
    // the instruction that makes each value
    let made: Vec<&Instr> = f.blocks.iter().flat_map(|b| &b.instrs).filter(|i| i.is_producer()).collect();
    w.out.push_str(&format!("define void @f_{:x}(ptr noalias %cpu) {{\n", f.entry));
    // Entry block: predicated profiler hook (FN_ENTER shape,
    // runtime/cpu.h:65-68), then fall into the guest entry block.
    w.label("entry");
    // Hoist the Cpu slot pointers used anywhere in the function into the entry block: SSA pointers dominate every
    // block and the repeated GEPs per load/store go away.
    let mut used_r: BTreeSet<u8> = BTreeSet::from([REG_PC]);
    let mut used_v: BTreeSet<u8> = BTreeSet::new();
    for b in &f.blocks {
        for ins in &b.instrs {
            match ins {
                Instr::LoadReg(r) | Instr::StoreReg(r, _) => {
                    used_r.insert(*r);
                }
                Instr::LoadV(n) | Instr::StoreV(n, _) => {
                    used_v.insert(*n);
                }
                Instr::LoadLane { reg, .. } | Instr::StoreLane { reg, .. } => {
                    used_v.insert(*reg);
                }
                Instr::SetNzcv(_) | Instr::GetFlag(_) | Instr::Select { .. } | Instr::CondBranch { .. } => {
                    used_r.insert(REG_NZCV);
                }
                _ => {}
            }
        }
        if matches!(b.terminator, Terminator::CondBranch(..)) {
            used_r.insert(REG_NZCV);
        }
    }
    for r in used_r {
        let p = w.cpu_ptr_reg(r);
        w.reg_ptrs.insert(r, p);
    }
    for n in used_v {
        let p = w.cpu_ptr_v(n);
        w.v_ptrs.insert(n, p);
    }
    let prof_flag = w.fresh();
    w.line(&format!("{prof_flag} = load volatile i32, ptr @g_fnprof, align 4"));
    let prof_on = w.fresh();
    w.line(&format!("{prof_on} = icmp ne i32 {prof_flag}, 0"));
    w.line(&format!("br i1 {prof_on}, label %prof_{:x}, label %bb_{:x}", f.entry, f.entry));
    w.label(&format!("prof_{:x}", f.entry));
    let lr = w.load_reg_slot(30);
    let x0 = w.load_reg_slot(0);
    w.line(&format!("call void @fnprof_hit(i64 {}, i64 {}, i64 {})", f.entry, lr.name, x0.name));
    w.line(&format!("br label %bb_{:x}", f.entry));

    // Linear carry: a Branch/Fallthrough into the next block when that block has this block as its only
    // predecessor needs no flush here and no invalidate there (the cached SSA values dominate it).
    let block_addrs: BTreeSet<u64> = f.blocks.iter().map(|b| b.addr).collect();
    let mut preds: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for block in &f.blocks {
        let succ: Vec<u64> = match &block.terminator {
            Terminator::Branch(t) | Terminator::Fallthrough(t) => vec![*t],
            Terminator::CondBranch(_, t, fl) | Terminator::CondBranchVal(_, t, fl) => vec![*t, *fl],
            Terminator::Switch(_, map) => map.values().copied().collect(),
            Terminator::Call(_, fl) => vec![*fl],
            _ => Vec::new(),
        };
        for s in succ {
            if block_addrs.contains(&s) {
                preds.entry(s).or_default().insert(block.addr);
            }
        }
    }
    // A block whose predecessors were all emitted and whose exit caches agree keeps those cached register
    // values (they are clean after the terminator flush and the common definition dominates the block).
    type Caches = (BTreeMap<u8, Operand>, BTreeMap<u8, Operand>);
    let mut exit_states: BTreeMap<u64, Caches> = BTreeMap::new();
    let mut next_value: u32 = 0;
    for (block_index, block) in f.blocks.iter().enumerate() {
        let carried = preds.get(&block.addr).and_then(|ps| {
            let mut it = ps.iter();
            let first = it.next()?;
            let base = exit_states.get(first)?;
            if it.all(|p| exit_states.get(p) == Some(base)) {
                Some(base.clone())
            } else {
                None
            }
        });
        if let Some((rc, vc)) = carried {
            w.reg_cache = rc;
            w.reg_dirty.clear();
            w.v_cache = vc;
            w.v_dirty.clear();
        } else {
            w.invalidate();
        }
        w.label(&format!("bb_{:x}", block.addr));
        let mut terminated = false;
        for (ins_index, ins) in block.instrs.iter().enumerate() {
            w.nzcv_live = flags.after[block_index][ins_index];
            if terminated {
                // Only reachable for the retained sketch Instr exits
                // (Branch/Ret below), which sem never emits mid-block.
                // Dead producers still consume implicit value ids.
                if ins.is_producer() {
                    next_value += 1;
                }
                continue;
            }
            match ins {
                Instr::LoadReg(r) => {
                    let op = w.get_reg(*r);
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::StoreReg(r, v) => {
                    let op = w.arg(*v);
                    w.set_reg(*r, op);
                }
                Instr::LoadV(n) => {
                    let op = w.get_v(*n);
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::StoreV(n, v) => {
                    let op = w.arg(*v);
                    w.set_v(*n, op);
                }
                Instr::LoadLane { reg, offset, width } => {
                    let op = w.lane_extract(*reg, *offset, *width);
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::StoreLane { reg, offset, width, val } => {
                    let op = w.arg(*val);
                    w.lane_insert(*reg, *offset, *width, op);
                }
                Instr::Const(v, width) => {
                    let masked = v & mask_val(*width);
                    w.define(Value(next_value), opnd("i64", format!("{}", masked as i64)));
                    next_value += 1;
                }
                Instr::BinOp(kind, width, a, b) => {
                    let (ao, bo) = (w.arg(*a), w.arg(*b));
                    let op = w.binop(*kind, *width, ao, bo);
                    if let (BinKind::Or, Some((width, a, b))) = (kind, compared_by(&made, Value(next_value))) {
                        if op.name.starts_with('%') {
                            let (a, b) = (w.adapt_i64(&w.arg(a)), w.adapt_i64(&w.arg(b)));
                            let (a, b) = (w.masked(a, width), w.masked(b, width));
                            w.compared.insert(op.name.clone(), Compared { width, a, b });
                        }
                    }
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::UnOp(kind, width, a) => {
                    let ao = w.arg(*a);
                    let op = w.unop(*kind, *width, ao);
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::SetNzcv(v) => {
                    let op = w.arg(*v);
                    w.set_reg(REG_NZCV, op);
                }
                Instr::GetFlag(idx) => {
                    let c = w.flag_i1(*idx);
                    let f = w.bool_i64(&c);
                    w.define(Value(next_value), f);
                    next_value += 1;
                }
                Instr::MemLoad { width, addr } => {
                    let ao = w.adapt_i64(&w.arg(*addr));
                    let p = w.fresh();
                    w.line(&format!("{p} = inttoptr i64 {} to ptr", ao.name));
                    let load_ty = match width {
                        1 => "i8",
                        2 => "i16",
                        4 => "i32",
                        8 => "i64",
                        _ => panic!("writer: verified mem width, got {width}"),
                    };
                    let raw = w.fresh();
                    w.line(&format!("{raw} = load {load_ty}, ptr {p}, align 1"));
                    let op = if *width >= 8 {
                        opnd("i64", raw)
                    } else {
                        let t = w.fresh();
                        w.line(&format!("{t} = zext {load_ty} {raw} to i64"));
                        Operand { ty: "i64", name: t, zeros: !mask_val(*width) }
                    };
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::MemStore { width, addr, val } => {
                    let ao = w.adapt_i64(&w.arg(*addr));
                    let vo = w.adapt_i64(&w.arg(*val));
                    let store_ty = match width {
                        1 => "i8",
                        2 => "i16",
                        4 => "i32",
                        8 => "i64",
                        _ => panic!("writer: verified mem width, got {width}"),
                    };
                    let vo = if *width >= 8 {
                        vo
                    } else {
                        w.adapt_to(
                            &vo,
                            match store_ty {
                                "i8" => "i8",
                                "i16" => "i16",
                                _ => "i32",
                            },
                        )
                    };
                    let p = w.fresh();
                    w.line(&format!("{p} = inttoptr i64 {} to ptr", ao.name));
                    w.line(&format!("store {store_ty} {}, ptr {p}, align 1", vo.name));
                }
                Instr::CallGuest(v) => {
                    let op = w.arg(*v);
                    w.set_reg(REG_PC, op);
                    w.flush();
                    w.line("call void @rt_dispatch(ptr %cpu)");
                    w.invalidate();
                }
                Instr::CallDispatch => {
                    w.flush();
                    w.line("call void @rt_dispatch(ptr %cpu)");
                    w.invalidate();
                }
                Instr::CallHelper { symbol, args } => {
                    let op = if w.fp_op_inline(symbol, args)
                        || w.fcmp_inline(symbol, args)
                        || w.vec_bits_inline(symbol, args)
                        || w.vfp_inline(symbol, args)
                    {
                        opnd("i64", "0".to_string())
                    } else {
                        w.call_helper(symbol, args)
                    };
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                Instr::Select { cond, a, b } => {
                    let (ao, bo) = (w.arg(*a), w.arg(*b));
                    let op = w.select_op(*cond, ao, bo);
                    w.define(Value(next_value), op);
                    next_value += 1;
                }
                // Retained sketch exits (not emitted by sem): treated
                // as dispatch/return exits for completeness.
                Instr::Branch(v) => {
                    let op = w.arg(*v);
                    w.set_reg(REG_PC, op);
                    w.flush();
                    w.dispatch_tail();
                    terminated = true;
                }
                Instr::CondBranch { cond, target } => {
                    let top = w.arg(*target);
                    let c = w.cond_i1(*cond);
                    w.flush();
                    let dlabel = w.synth_label("dispatch");
                    let clabel = w.synth_label("cont");
                    w.line(&format!("br i1 {c}, label %{dlabel}, label %{clabel}"));
                    w.label(&dlabel);
                    w.store_reg_slot(REG_PC, &top);
                    w.dispatch_tail();
                    w.label(&clabel);
                }
                Instr::Ret => {
                    w.flush();
                    w.line("ret void");
                    terminated = true;
                }
            }
        }
        w.nzcv_live = flags.out[block_index];
        if !terminated {
            match &block.terminator {
                Terminator::Branch(t) | Terminator::Fallthrough(t) => {
                    assert!(w.blocks.contains(t), "writer: branch target block {t:#x} not in function");
                    w.flush();
                    w.line(&format!("br label %bb_{t:x}"));
                }
                Terminator::CondBranch(cond, taken, fall) => {
                    // Task 7: either side may be external (verify
                    // enforces block-or-outside-span); `cond_br`
                    // routes external sides via synth dispatch
                    // blocks. NZCV is read by `cond_i1` (cached or
                    // loaded), then flushed before the `br`.
                    let c = w.cond_i1(*cond);
                    w.flush();
                    w.cond_br(&c, *taken, *fall);
                }
                Terminator::CondBranchVal(pred, taken, fall) => {
                    let po = w.adapt_i64(&w.arg(*pred));
                    let c = match w.def_of(&po.name).cloned() {
                        Some(Def::Bool(c)) => c,
                        _ => w.cmp("ne", &po, &imm(0)),
                    };
                    w.flush();
                    w.cond_br(&c, *taken, *fall);
                }
                Terminator::Call(target, fall) => {
                    w.flush();
                    w.guest_call_line(*target);
                    w.invalidate();
                    if w.blocks.contains(fall) {
                        w.line(&format!("br label %bb_{fall:x}"));
                    } else {
                        // External fallthrough: mirror the C shape --
                        // pc = fallthrough, then dispatch (must not
                        // fall off the end of the LLVM function).
                        w.store_reg_slot(REG_PC, &opnd("i64", format!("{fall}")));
                        w.dispatch_tail();
                    }
                }
                Terminator::Ret => {
                    w.flush();
                    w.line("ret void");
                }
                Terminator::TailCall(target) => {
                    w.flush();
                    w.guest_tail_line(*target);
                    w.line("ret void");
                }
                Terminator::Indirect(v) => {
                    let op = w.arg(*v);
                    w.set_reg(REG_PC, op);
                    w.flush();
                    w.dispatch_tail();
                }
                Terminator::Switch(v, map) => {
                    // Task 10: pc is flushed first (sem stored it),
                    // so the default path is the Indirect dispatch;
                    // cases branch to their in-function blocks
                    // (mirroring gen.py `switch {cases} default:
                    // break; pc=target; dispatch`).
                    let op = w.arg(*v);
                    w.set_reg(REG_PC, op.clone());
                    w.flush();
                    if map.is_empty() {
                        w.dispatch_tail();
                    } else {
                        let op = w.adapt_i64(&op);
                        for t in map.values() {
                            assert!(w.blocks.contains(t), "writer: switch target block {t:#x} not in function");
                        }
                        let dlabel = w.synth_label("switch_default");
                        let mut cases = String::new();
                        for (key, t) in map {
                            cases.push_str(&format!("\n    i64 {key}, label %bb_{t:x}"));
                        }
                        w.line(&format!("switch i64 {}, label %{dlabel} [{cases}\n  ]", op.name));
                        w.label(&dlabel);
                        w.dispatch_tail();
                    }
                }
                Terminator::Trap { pc, brk } => {
                    w.flush();
                    match brk {
                        Some(imm) => {
                            w.ctx.helpers.insert("rt_brk".to_string());
                            w.line(&format!("call void @rt_brk(ptr %cpu, i32 {imm}, i64 {pc})"));
                        }
                        None => {
                            w.line(&format!("call void @rt_udf(ptr %cpu, i64 {pc})"));
                        }
                    }
                    w.line("unreachable");
                }
            }
        }
        exit_states.insert(block.addr, (w.reg_cache.clone(), w.v_cache.clone()));
    }
    w.out.push_str("}\n");
    drop_unused(&w.out)
}

/// Lines whose result nobody uses, taken out: folding leaves the operations it looked through behind. Every use comes
/// after its definition in the text (blocks are written in an order where a carried value was already defined), so one
/// pass from the end sees all uses first. Loads through a guest pointer stay.
fn drop_unused(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut used: Vec<bool> = Vec::new();
    let mut keep = vec![true; lines.len()];
    let number = |s: &str| -> Option<usize> {
        let end = s.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(s.len());
        s[..end].parse().ok()
    };
    for (i, line) in lines.iter().enumerate().rev() {
        let mut rest = *line;
        if let Some((n, rhs)) = line.strip_prefix("  %t").and_then(|l| Some((number(l)?, l.split_once(" = ")?.1))) {
            let verb = rhs.split(' ').next().unwrap_or("");
            let effect = matches!(verb, "call" | "udiv" | "sdiv")
                || verb == "load" && (rhs.starts_with("load volatile") || rhs.ends_with("align 1"));
            if !effect && !used.get(n).copied().unwrap_or(false) {
                keep[i] = false;
                continue;
            }
            rest = rhs;
        }
        while let Some(at) = rest.find("%t") {
            rest = &rest[at + 2..];
            if let Some(n) = number(rest) {
                if used.len() <= n {
                    used.resize(n + 1, false);
                }
                used[n] = true;
            }
        }
    }
    let mut out = String::with_capacity(text.len());
    for (line, _) in lines.iter().zip(&keep).filter(|(_, k)| **k) {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The compare a packed flag word was made by: `(width, a, b)` when `v` is exactly what sem writes for `subs a, b`.
fn compared_by(made: &[&Instr], v: Value) -> Option<(u8, Value, Value)> {
    let bin = |v: Value, k: BinKind| match made.get(v.0 as usize)? {
        Instr::BinOp(kind, w, a, b) if *kind == k => Some((*w, *a, *b)),
        _ => None,
    };
    let is = |v: Value, n: u64| matches!(made.get(v.0 as usize), Some(Instr::Const(c, _)) if *c == n);
    let flag = |v: Value, at: u64| bin(v, BinKind::Shl).filter(|(_, _, n)| is(*n, at)).map(|(_, x, _)| x);
    let (_, lo, hi) = bin(v, BinKind::Or)?;
    let ((_, pn, pz), (_, pc, pv)) = (bin(lo, BinKind::Or)?, bin(hi, BinKind::Or)?);
    let (n, z, c, o) = (flag(pn, 31)?, flag(pz, 30)?, flag(pc, 29)?, flag(pv, 28)?);
    let (w, lt, one) = bin(c, BinKind::Xor)?;
    let (_, a, b) = bin(lt, BinKind::Ult)?;
    let sign = u64::from(w) * 8 - 1;
    let (wn, r, sn) = bin(n, BinKind::Lshr)?;
    let (wz, rz, one_z) = bin(z, BinKind::Ult)?;
    let (wo, both, so) = bin(o, BinKind::Lshr)?;
    let (_, axb, axr) = bin(both, BinKind::And)?;
    let same = is(one, 1)
        && is(one_z, 1)
        && is(sn, sign)
        && is(so, sign)
        && [wn, wz, wo].iter().all(|x| *x == w)
        && rz == r
        && bin(r, BinKind::Sub) == Some((w, a, b))
        && bin(lt, BinKind::Ult) == Some((w, a, b))
        && bin(axb, BinKind::Xor) == Some((w, a, b))
        && bin(axr, BinKind::Xor) == Some((w, a, r));
    same.then_some((w, a, b))
}

/// Which functions of a module read the flags they are entered with. AAPCS64 leaves NZCV undefined at a call and at a
/// return, but a "function" here can be the rest of one that was cut in two, reached by a branch. (Code that seems to
/// read the flags a call left does exist: it follows a call that never returns, an assertion's.)
pub struct FlagReaders {
    /// Every function looked at.
    all: BTreeSet<u64>,
    /// The ones that read NZCV before writing it.
    entries: BTreeSet<u64>,
}

impl FlagReaders {
    pub fn new<F: std::borrow::Borrow<MirFunction>>(fns: &[F]) -> Self {
        let mut r = FlagReaders { all: fns.iter().map(|f| f.borrow().entry).collect(), entries: BTreeSet::new() };
        loop {
            let before = r.entries.len();
            for f in fns {
                let f = f.borrow();
                if FlagLiveness::new(f, Some(&r), false).entry {
                    r.entries.insert(f.entry);
                }
            }
            if before == r.entries.len() {
                return r;
            }
        }
    }
    pub fn entries(&self) -> &BTreeSet<u64> {
        &self.entries
    }
}

/// Where in a function the flags in the Cpu can still be read.
struct FlagLiveness {
    /// After each instruction of each block.
    after: Vec<Vec<bool>>,
    /// After each block, its terminator's own condition not counted.
    out: Vec<bool>,
    /// On entry.
    entry: bool,
}

impl FlagLiveness {
    /// `through_pointer`: whether leaving through a pointer counts as a read. For where to keep the flags this function
    /// made it does (the branch may stay within the original function); for who reads what a caller left it doesn't
    /// (a tail call hands on flags that are undefined already).
    fn new(f: &MirFunction, readers: Option<&FlagReaders>, through_pointer: bool) -> Self {
        let index: BTreeMap<u64, usize> = f.blocks.iter().enumerate().map(|(i, b)| (b.addr, i)).collect();
        let kept = readers.is_none(); // (nothing known: kept at a return and a call through a pointer too)
        let entered = |t: u64| readers.is_none_or(|r| !r.all.contains(&t) || r.entries.contains(&t));
        let mut live_in = vec![false; f.blocks.len()];
        let mut this = FlagLiveness {
            after: f.blocks.iter().map(|b| vec![false; b.instrs.len()]).collect(),
            out: vec![false; f.blocks.len()],
            entry: false,
        };
        let mut changed = true;
        while changed {
            changed = false;
            for (bi, b) in f.blocks.iter().enumerate().rev() {
                let to = |t: &u64| index.get(t).map_or_else(|| entered(*t), |&i| live_in[i]);
                let mut live = match &b.terminator {
                    Terminator::Branch(t) | Terminator::Fallthrough(t) => to(t),
                    Terminator::CondBranch(_, t, e) | Terminator::CondBranchVal(_, t, e) => to(t) || to(e),
                    Terminator::Call(t, _) => entered(*t),
                    Terminator::TailCall(t) => entered(*t),
                    Terminator::Ret => kept,
                    Terminator::Indirect(_) => through_pointer,
                    Terminator::Switch(_, map) => through_pointer || map.values().any(to),
                    Terminator::Trap { .. } => false,
                };
                this.out[bi] = live;
                live |= matches!(b.terminator, Terminator::CondBranch(c, ..) if c < 14);
                for (i, ins) in b.instrs.iter().enumerate().rev() {
                    this.after[bi][i] = live;
                    match ins {
                        Instr::SetNzcv(_) | Instr::StoreReg(REG_NZCV, _) => live = false,
                        Instr::GetFlag(_)
                        | Instr::Select { .. }
                        | Instr::CondBranch { .. }
                        | Instr::LoadReg(REG_NZCV) => live = true,
                        Instr::CallHelper { symbol, .. } if symbol.starts_with("ffi_fccmp") => live = true,
                        Instr::CallHelper { symbol, .. } if symbol.starts_with("ffi_fcmp") => live = false,
                        Instr::CallGuest(_) => {
                            live = kept;
                            this.after[bi][i] = live;
                        }
                        Instr::CallDispatch | Instr::Branch(_) => live = through_pointer,
                        Instr::Ret => live = kept,
                        _ => {}
                    }
                }
                if live != live_in[bi] {
                    live_in[bi] = live;
                    changed = true;
                }
            }
        }
        this.entry = live_in.first().copied().unwrap_or(false);
        this
    }
}

/// Emit one `.ll` module for `meta` containing definitions for
/// `fns` (in order). Precondition: each function is verified MIR
/// (`mir::verify` already ran; see module docs).
pub fn emit_module<F: std::borrow::Borrow<MirFunction>>(meta: &UnitMeta, fns: &[F]) -> String {
    emit_module_with(meta, fns, None)
}

/// [`emit_module`] knowing which functions of the whole module read the flags they are entered with; without it the
/// flags are kept wherever another function may follow.
pub fn emit_module_with<F: std::borrow::Borrow<MirFunction>>(
    meta: &UnitMeta,
    fns: &[F],
    readers: Option<&FlagReaders>,
) -> String {
    let defined: BTreeSet<u64> = fns.iter().map(|f| f.borrow().entry).collect();
    let mut ctx = ModCtx {
        defined,
        external_guests: BTreeSet::new(),
        helpers: BTreeSet::new(),
        ctlz: false,
        bitreverse: false,
        fma: BTreeSet::new(),
    };
    let mut bodies = String::new();
    for f in fns {
        bodies.push_str(&emit_function(f.borrow(), &mut ctx, readers));
        bodies.push('\n');
    }
    let mut out = String::new();
    let opt = match meta.opt {
        OptLevel::O0 => "O0",
        OptLevel::O1 => "O1",
        OptLevel::O2 => "O2",
    };
    // No file name in the module: with a constant source_filename two units with the same IR compile to identical
    // object bytes (the content-addressed cache can reuse one for the other); the header's trailing O0/O1/O2 is what
    // gamebuild reads for the compile level.
    out.push_str(&format!("; lifted {opt}\n\nsource_filename = \"lifted.ll\"\n\n"));
    out.push_str(CPU_TYPE);
    out.push_str("\n\n@g_fnprof = external global i32, align 4\n\n");
    out.push_str(&bodies);
    if ctx.ctlz {
        out.push_str("declare i64 @llvm.ctlz.i64(i64, i1)\n");
    }
    if ctx.bitreverse {
        out.push_str("declare i64 @llvm.bitreverse.i64(i64)\n");
    }
    for vt in &ctx.fma {
        let sfx = match *vt {
            "<4 x float>" => "v4f32",
            "<2 x float>" => "v2f32",
            _ => "v2f64",
        };
        out.push_str(&format!("declare {vt} @llvm.fma.{sfx}({vt}, {vt}, {vt})\n"));
    }
    for name in ["rt_dispatch", "rt_udf", "fnprof_hit"] {
        out.push_str(&declare_line(name));
    }
    for sym in &ctx.helpers {
        if !matches!(sym.as_str(), "rt_dispatch" | "rt_udf" | "fnprof_hit") {
            out.push_str(&declare_line(sym));
        }
    }
    for addr in &ctx.external_guests {
        out.push_str(&format!("declare void @f_{addr:x}(ptr)\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyward_mir::{
        mkflags, BinKind, HelperTy, Instr, MirBlock, MirFunction, Terminator, Value, FLAG_C, HELPER_SIGS, REG_PC,
    };
    use skyward_passes::OptLevel;
    use std::collections::BTreeMap;

    fn meta() -> UnitMeta {
        UnitMeta { module: "test".to_string(), seq: 0, opt: OptLevel::O2 }
    }

    /// Tiny MIR block builder tracking implicit producer numbering.
    #[derive(Default)]
    struct Mb {
        instrs: Vec<Instr>,
        next: u32,
    }

    impl Mb {
        fn def(&mut self, ins: Instr) -> Value {
            let v = Value(self.next);
            if ins.is_producer() {
                self.next += 1;
            }
            self.instrs.push(ins);
            v
        }
        fn push(&mut self, ins: Instr) {
            self.instrs.push(ins);
        }
        fn cst(&mut self, v: u64) -> Value {
            self.def(Instr::Const(v, 8))
        }
        fn load(&mut self, r: u8) -> Value {
            self.def(Instr::LoadReg(r))
        }
        fn store(&mut self, r: u8, v: Value) {
            self.push(Instr::StoreReg(r, v));
        }
        fn set_nzcv(&mut self, v: Value) {
            self.push(Instr::SetNzcv(v));
        }
        fn binop(&mut self, k: BinKind, w: u8, a: Value, b: Value) -> Value {
            self.def(Instr::BinOp(k, w, a, b))
        }
        fn get_flag(&mut self, i: u8) -> Value {
            self.def(Instr::GetFlag(i))
        }
        fn into_block(self, addr: u64, term: Terminator) -> MirBlock {
            MirBlock { addr, instrs: self.instrs, terminator: term }
        }
    }

    fn dirty_x012_nzcv(mb: &mut Mb) {
        let v = mb.cst(11);
        mb.store(0, v);
        let v = mb.cst(22);
        mb.store(1, v);
        let v = mb.cst(33);
        mb.store(2, v);
        let v = mb.cst(mkflags(0, 0, 1, 0) as u64);
        mb.set_nzcv(v);
    }

    fn after_call_block(addr: u64, start: u32) -> MirBlock {
        // Producer numbering is global across the function: this
        // block's values continue from the predecessor block's count.
        let mut mb = Mb { next: start, ..Default::default() };
        let a = mb.load(0);
        mb.store(3, a);
        let b = mb.load(1);
        mb.store(4, b);
        let c = mb.load(2);
        mb.store(5, c);
        let f = mb.get_flag(FLAG_C);
        mb.store(6, f);
        mb.into_block(addr, Terminator::Ret)
    }

    fn callee_clobbers() -> MirFunction {
        let mut mb = Mb::default();
        let v = mb.cst(999);
        mb.store(0, v);
        let v = mb.cst(888);
        mb.store(1, v);
        let v = mb.cst(777);
        mb.store(2, v);
        let v = mb.cst(mkflags(1, 1, 0, 0) as u64);
        mb.set_nzcv(v);
        MirFunction { entry: 0x2000, blocks: vec![mb.into_block(0x2000, Terminator::Ret)] }
    }

    /// Function segment: from `define void @f_<entry>` to the next define (or EOF).
    fn fn_segment(ir: &str, entry: u64) -> &str {
        let start = ir
            .find(&format!("define void @f_{entry:x}"))
            .unwrap_or_else(|| panic!("no definition for f_{entry:x} in:\n{ir}"));
        let end = ir[start + 1..].find("\ndefine ").map(|i| start + 1 + i).unwrap_or(ir.len());
        &ir[start..end]
    }

    /// Track Cpu-slot GEP temps in one function segment; collect (byte_pos, slot)
    /// for every load/store through them. Slots: x0..x30, sp, pc, nzcv, v0..
    type Accesses = Vec<(usize, String)>;

    fn slot_accesses(segment: &str) -> (Accesses, Accesses) {
        let mut slot_of: BTreeMap<String, String> = BTreeMap::new();
        let mut stores = Vec::new();
        let mut loads = Vec::new();
        let mut pos = 0usize;
        for line in segment.split_inclusive('\n') {
            let trimmed = line.trim();
            if trimmed.contains("= getelementptr") {
                let temp = trimmed.split_whitespace().next().unwrap_or("").to_string();
                let slot = if trimmed.contains(", i32 12, i64 ") {
                    let n: String = trimmed.rsplit(", i64 ").next().unwrap_or("").trim().to_string();
                    format!("v{n}")
                } else if trimmed.contains(", i32 0, i32 0, i64 ") {
                    let n: String = trimmed.rsplit(", i64 ").next().unwrap_or("").trim().to_string();
                    format!("x{n}")
                } else if trimmed.contains(", i32 0, i32 1") {
                    "sp".to_string()
                } else if trimmed.contains(", i32 0, i32 2") {
                    "pc".to_string()
                } else if trimmed.contains(", i32 0, i32 3") {
                    "nzcv".to_string()
                } else {
                    String::new()
                };
                if !slot.is_empty() {
                    slot_of.insert(temp, slot);
                }
            } else if trimmed.starts_with("store ") {
                if let Some(idx) = trimmed.rfind("ptr ") {
                    let temp =
                        trimmed[idx + 4..].split_whitespace().next().unwrap_or("").trim_end_matches(',').to_string();
                    if let Some(slot) = slot_of.get(&temp) {
                        stores.push((pos, slot.clone()));
                    }
                }
            } else if trimmed.contains("= load") {
                if let Some(idx) = trimmed.rfind("ptr ") {
                    let temp =
                        trimmed[idx + 4..].split_whitespace().next().unwrap_or("").trim_end_matches(',').to_string();
                    if let Some(slot) = slot_of.get(&temp) {
                        loads.push((pos, slot.clone()));
                    }
                }
            }
            pos += line.len();
        }
        (stores, loads)
    }

    /// Review Focus 1 core assertion: x0/x1/x2/nzcv stored before the
    /// call marker and loaded after it, inside the caller segment.
    fn assert_synced(segment: &str, call_marker: &str) {
        let call_pos =
            segment.find(call_marker).unwrap_or_else(|| panic!("call marker {call_marker:?} missing in:\n{segment}"));
        let (stores, loads) = slot_accesses(segment);
        for slot in ["x0", "x1", "x2", "nzcv"] {
            assert!(
                stores.iter().any(|(p, s)| *s == slot && *p < call_pos),
                "missing pre-call store to {slot} before {call_marker:?} in:\n{segment}"
            );
            assert!(
                loads.iter().any(|(p, s)| *s == slot && *p > call_pos),
                "missing post-call load of {slot} after {call_marker:?} in:\n{segment}"
            );
        }
    }

    #[test]
    fn unit_header_carries_opt_level() {
        // Task 10: gamebuild.c reads the unit's opt level from the header
        // comment's trailing token; it must match UnitMeta.opt exactly.
        for (opt, want) in [(OptLevel::O0, "; lifted O0"), (OptLevel::O1, "; lifted O1"), (OptLevel::O2, "; lifted O2")]
        {
            let m = UnitMeta { module: "test".to_string(), seq: 0, opt };
            let ir = emit_module::<MirFunction>(&m, &[]);
            assert!(ir.starts_with(want), "header must carry {want:?}, got:\n{ir}");
        }
    }

    #[test]
    fn system_reg_offsets_pinned() {
        // Phase-2 Task 9 writer offset map vs runtime/cpu.h Cpu
        // (offsets in comments): REG_EXCL_ADDR=34 -> excl_addr (296,
        // struct field 6), REG_TPIDR=35 -> tpidr (280, field 4),
        // REG_TPIDRRO=36 -> tpidrro (288, field 5), REG_FPCR=37 ->
        // fpcr (320, field 9), REG_FPSR=38 -> fpsr (328, field 10).
        // Field layout of %struct.Cpu mirrors cpu.h:10-24:
        // [x, sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val,
        //  thread, fpcr, fpsr, pad, v].
        let mut mb = Mb::default();
        for r in [34u8, 35, 36, 37, 38] {
            let v = mb.load(r);
            mb.store(0, v);
            let c = mb.cst(7);
            mb.store(r, c);
        }
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        let ir = emit_module(&meta(), &[f]);
        for field in [6u8, 4, 5, 9, 10] {
            assert!(ir.contains(&format!("i32 0, i32 {field}\n")), "missing Cpu field {field} GEP in:\n{ir}");
        }
    }

    #[test]
    fn no_nsw_nuw_on_add() {
        let mut mb = Mb::default();
        let a = mb.load(1);
        let b = mb.cst(1);
        let r = mb.binop(BinKind::Add, 8, a, b);
        mb.store(0, r);
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(ir.contains("add i64"), "plain add expected:\n{ir}");
        assert!(!ir.contains("nsw") && !ir.contains("nuw"), "wrapping guest add must carry no poisoning flags:\n{ir}");
    }

    #[test]
    fn no_fma_unless_guest_fmadd() {
        // MIR has no FP arithmetic kinds (fp goes through CallHelper in
        // Task 6); integer add/mul sequences must never emit fusion.
        let mut mb = Mb::default();
        let a = mb.load(0);
        let b = mb.load(1);
        let s = mb.binop(BinKind::Add, 8, a, b);
        let m = mb.binop(BinKind::Mul, 8, s, a);
        mb.store(0, m);
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(ir.contains(" add i64 ") && ir.contains(" mul i64 "), "add/mul expected:\n{ir}");
        assert!(!ir.contains("fma"), "no fusion intrinsic allowed outside explicit guest fmadd:\n{ir}");
    }

    #[test]
    fn entry_loads_exit_stores() {
        let mut mb = Mb::default();
        let a = mb.load(0);
        let b = mb.cst(1);
        let r = mb.binop(BinKind::Add, 8, a, b);
        mb.store(0, r);
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        let seg = fn_segment(&ir, 0x1000);
        let body = seg.split("bb_1000:").nth(1).unwrap_or_else(|| panic!("entry block label missing:\n{seg}"));
        let load_pos = body.find("load i64").expect("entry load missing");
        let add_pos = body.find("add i64").expect("add missing");
        let store_pos = body.rfind("store i64").expect("exit store missing");
        assert!(load_pos < add_pos && add_pos < store_pos, "entry load -> add -> ret store order:\n{body}");
    }

    #[test]
    fn stores_before_call() {
        // Caller dirties x0..x2/nzcv, sets LR, bl to a callee that
        // clobbers x0..x2/nzcv; fallthrough reloads them.
        let mut mb = Mb::default();
        dirty_x012_nzcv(&mut mb);
        let lr = mb.cst(0x1004);
        mb.store(30, lr);
        let start = mb.next;
        let caller = MirFunction {
            entry: 0x1000,
            blocks: vec![mb.into_block(0x1000, Terminator::Call(0x2000, 0x1004)), after_call_block(0x1004, start)],
        };
        let callee = callee_clobbers();
        skyward_mir::verify(&caller).unwrap();
        skyward_mir::verify(&callee).unwrap();
        let ir = emit_module(&meta(), &[caller, callee]);
        let seg = fn_segment(&ir, 0x1000);
        assert_synced(seg, "call void @f_2000(ptr %cpu)");
    }

    #[test]
    fn stores_before_call_blr_indirect() {
        // blr shape from sem: pc=target, x30=lr, CallGuest, fallthrough.
        let mut mb = Mb::default();
        dirty_x012_nzcv(&mut mb);
        let tv = mb.cst(0x2000);
        mb.store(REG_PC, tv);
        let lr = mb.cst(0x1008);
        mb.store(30, lr);
        mb.push(Instr::CallGuest(tv));
        let start = mb.next;
        let caller = MirFunction {
            entry: 0x1000,
            blocks: vec![mb.into_block(0x1000, Terminator::Fallthrough(0x1008)), after_call_block(0x1008, start)],
        };
        let callee = callee_clobbers();
        skyward_mir::verify(&caller).unwrap();
        skyward_mir::verify(&callee).unwrap();
        let ir = emit_module(&meta(), &[caller, callee]);
        let seg = fn_segment(&ir, 0x1000);
        assert_synced(seg, "call void @rt_dispatch(ptr %cpu)");
    }

    #[test]
    fn stores_before_call_dispatch() {
        // CallDispatch instr shape: sync, rt_dispatch, reload, ret --
        // all in one block.
        let mut mb = Mb::default();
        dirty_x012_nzcv(&mut mb);
        let tv = mb.cst(0x2000);
        mb.store(REG_PC, tv);
        mb.push(Instr::CallDispatch);
        let a = mb.load(0);
        mb.store(3, a);
        let b = mb.load(1);
        mb.store(4, b);
        let c = mb.load(2);
        mb.store(5, c);
        let fg = mb.get_flag(FLAG_C);
        mb.store(6, fg);
        let caller = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        skyward_mir::verify(&caller).unwrap();
        let ir = emit_module(&meta(), &[caller]);
        let seg = fn_segment(&ir, 0x1000);
        assert_synced(seg, "call void @rt_dispatch(ptr %cpu)");
    }

    #[test]
    fn external_call_fallthrough_dispatches() {
        // bl as the last instruction: fallthrough 0x1004 is external.
        // Writer must store pc=fallthrough and end via rt_dispatch
        // (mirror current C shape), never fall off the function end.
        let mut mb = Mb::default();
        let v = mb.cst(7);
        mb.store(0, v);
        let lr = mb.cst(0x1004);
        mb.store(30, lr);
        let caller =
            MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Call(0x2000, 0x1004))] };
        skyward_mir::verify(&caller).unwrap();
        let ir = emit_module(&meta(), &[caller]);
        let seg = fn_segment(&ir, 0x1000);
        let fcall = seg.find("call void @f_2000(ptr %cpu)").expect("direct call");
        let tail = seg.find("musttail call void @rt_dispatch(ptr %cpu)").expect("dispatch musttail call");
        let ret = seg.rfind("ret void").expect("ret after dispatch");
        assert!(fcall < tail && tail < ret, "call -> dispatch -> ret:\n{seg}");
        assert!(!seg.contains("label %bb_1004"), "no branch to external fallthrough:\n{seg}");
        let (stores, _) = slot_accesses(seg);
        assert!(
            stores.iter().any(|(p, s)| s == "pc" && *p > fcall && *p < tail),
            "pc=fallthrough store between call and dispatch:\n{seg}"
        );
        assert!(seg.contains("4100"), "fallthrough 0x1004 stored as pc:\n{seg}");
    }

    #[test]
    fn tail_endings_are_musttail() {
        // Spec §5.3 + C shape parity (controller ruling, Task 5 fix
        // round 1): TailCall, Indirect and external-fallthrough
        // endings must be `musttail call …` + `ret` exactly like the
        // C `musttail return`, so frame reuse is guaranteed (plain
        // `tail` is only a hint and chains could grow the host stack).
        let f_tail = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock { addr: 0x1000, instrs: vec![], terminator: Terminator::TailCall(0x2000) }],
        };
        let mut mb_ind = Mb::default();
        let tv = mb_ind.cst(0x2000);
        mb_ind.store(REG_PC, tv);
        let f_ind = MirFunction { entry: 0x1010, blocks: vec![mb_ind.into_block(0x1010, Terminator::Indirect(tv))] };
        let f_ext = MirFunction {
            entry: 0x1020,
            blocks: vec![MirBlock { addr: 0x1020, instrs: vec![], terminator: Terminator::Call(0x2000, 0x1024) }],
        };
        for f in [&f_tail, &f_ind, &f_ext] {
            skyward_mir::verify(f).unwrap();
        }
        let ir = emit_module(&meta(), &[f_tail, f_ind, f_ext]);
        let seg_tail = fn_segment(&ir, 0x1000);
        let tpos = seg_tail
            .find("musttail call void @f_2000(ptr %cpu)")
            .unwrap_or_else(|| panic!("TailCall must be musttail:\n{seg_tail}"));
        assert!(seg_tail[tpos..].contains("ret void"), "musttail call must be followed by ret:\n{seg_tail}");
        let seg_ind = fn_segment(&ir, 0x1010);
        assert!(
            seg_ind.contains("musttail call void @rt_dispatch(ptr %cpu)"),
            "Indirect ending must be musttail dispatch:\n{seg_ind}"
        );
        let seg_ext = fn_segment(&ir, 0x1020);
        assert!(
            seg_ext.contains("musttail call void @rt_dispatch(ptr %cpu)"),
            "external-fallthrough ending must be musttail dispatch:\n{seg_ext}"
        );
        assert!(!ir.contains("\n  tail call "), "no plain tail call may remain anywhere:\n{ir}");
    }

    #[test]
    fn switch_terminator_emits_cases_and_default_dispatch() {
        // Task 10: Switch value -> in-function case block; default
        // falls through to Indirect dispatch (pc already stored by
        // sem, flushed here before the switch).
        let mut mb = Mb::default();
        let tv = mb.cst(0x1004);
        mb.store(REG_PC, tv);
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                mb.into_block(0x1000, Terminator::Switch(tv, BTreeMap::from([(0x1004, 0x1004)]))),
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        let seg = fn_segment(&ir, 0x1000);
        assert!(seg.contains("switch i64"), "Switch terminator must emit an LLVM switch:\n{seg}");
        assert!(seg.contains("i64 4100, label %bb_1004"), "case must branch to the target block:\n{seg}");
        assert!(
            seg.contains("musttail call void @rt_dispatch(ptr %cpu)"),
            "default must dispatch with pc stored:\n{seg}"
        );
    }

    #[test]
    fn cond_external_dispatches() {
        // Task 7: CondBranch with external taken (0x2000 beyond the
        // highest block 0x1004): the internal side branches to its
        // block; the external side goes to a synthesized block that
        // stores pc=taken (after the flush sync) then
        // musttail-dispatches — the external-fallthrough Call shape.
        let mut mb = Mb::default();
        dirty_x012_nzcv(&mut mb);
        let f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                mb.into_block(0x1000, Terminator::CondBranch(0, 0x2000, 0x1004)),
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        // CondBranchVal with external fallthrough (0x1014 beyond the
        // only block 0x1010): the taken side stays internal.
        let mut mb2 = Mb::default();
        let pred = mb2.cst(1);
        let f2 = MirFunction {
            entry: 0x1010,
            blocks: vec![mb2.into_block(0x1010, Terminator::CondBranchVal(pred, 0x1010, 0x1014))],
        };
        // Both sides external: two synth dispatch blocks, no
        // in-function successor at all.
        let f3 = MirFunction {
            entry: 0x1020,
            blocks: vec![MirBlock {
                addr: 0x1020,
                instrs: vec![],
                terminator: Terminator::CondBranch(1, 0x2000, 0x3000),
            }],
        };
        skyward_mir::verify(&f).unwrap();
        skyward_mir::verify(&f2).unwrap();
        skyward_mir::verify(&f3).unwrap();
        let ir = emit_module(&meta(), &[f, f2, f3]);
        let seg = fn_segment(&ir, 0x1000);
        // Last `br i1` is the cond terminator (the entry profiler
        // hook branches first).
        let br = seg.rfind("br i1").expect("cond br");
        assert!(seg[br..].contains("label %bb_1004"), "internal fall side:\n{seg}");
        assert!(!seg.contains("label %bb_2000"), "no branch to external taken:\n{seg}");
        let tail = seg.find("musttail call void @rt_dispatch(ptr %cpu)").expect("synth dispatch");
        let (stores, _) = slot_accesses(seg);
        assert!(
            stores.iter().any(|(p, s)| s == "pc" && *p > br && *p < tail),
            "pc=taken store in synth block after br, before dispatch:\n{seg}"
        );
        for slot in ["x0", "x1", "x2", "nzcv"] {
            assert!(stores.iter().any(|(p, s)| *s == slot && *p < br), "flush sync of {slot} before br:\n{seg}");
        }
        assert!(seg.contains("8192"), "taken 0x2000 stored as pc:\n{seg}");
        let seg2 = fn_segment(&ir, 0x1010);
        let br2 = seg2.rfind("br i1").expect("cond br val");
        assert!(seg2[br2..].contains("label %bb_1010"), "internal taken side:\n{seg2}");
        assert!(seg2.contains("musttail call void @rt_dispatch(ptr %cpu)"), "external fall dispatches:\n{seg2}");
        assert!(seg2.contains("4116"), "fall 0x1014 stored as pc:\n{seg2}");
        let seg3 = fn_segment(&ir, 0x1020);
        assert!(
            seg3.matches("musttail call void @rt_dispatch(ptr %cpu)").count() == 2,
            "both external sides dispatch:\n{seg3}"
        );
        assert!(seg3.contains("8192") && seg3.contains("12288"), "both external targets stored as pc:\n{seg3}");
        assert!(
            !seg3.contains("label %bb_2000") && !seg3.contains("label %bb_3000"),
            "no branch to external targets:\n{seg3}"
        );
    }

    #[test]
    fn runtime_decls_no_memory_attrs_and_guest_decl() {
        // GuestFn callees declared without nocapture/readonly/memory
        // effects; runtime helpers declared with cpu.h prototypes.
        let mut mb = Mb::default();
        let lr = mb.cst(0x1004);
        mb.store(30, lr);
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Call(0x2000, 0x1004))] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(ir.contains("declare void @f_2000(ptr)"), "guest decl:\n{ir}");
        assert!(ir.contains("declare void @rt_dispatch(ptr)"), "dispatch decl:\n{ir}");
        assert!(ir.contains("declare void @fnprof_hit(i64, i64, i64)"), "fnprof decl:\n{ir}");
        assert!(ir.contains("declare void @rt_udf(ptr, i64) noreturn"), "udf decl:\n{ir}");
        for bad in ["nocapture", "readonly", "writeonly"] {
            assert!(!ir.contains(bad), "memory-effect attr {bad} must not appear:\n{ir}");
        }
    }

    #[test]
    fn brk_emits_rt_brk_with_imm() {
        // decode -> sem -> IR: brk #0x1234 must emit
        // rt_brk(cpu, 4660, pc) with the noreturn declaration, and
        // must not emit rt_udf for that trap.
        use skyward_cfg::CfgFunction;
        let words = [0xD422_4680u32]; // brk #0x1234
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(0x1000, vec![0x1000]);
        let cfg = CfgFunction {
            entry: 0x1000,
            end: 0x1004,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let f = skyward_sem::lower_function(&cfg, &words, 0x1000).unwrap();
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(
            ir.contains("call void @rt_brk(ptr %cpu, i32 4660, i64 4096)"),
            "brk must call rt_brk with imm16 and pc:\n{ir}"
        );
        assert!(ir.contains("declare void @rt_brk(ptr, i32, i64) noreturn"), "rt_brk must be declared noreturn:\n{ir}");
        assert!(!ir.contains("call void @rt_udf"), "brk trap must not fall back to rt_udf:\n{ir}");
    }

    #[test]
    fn mem_ops_widths_no_tbaa() {
        let mut mb = Mb::default();
        let addr = mb.cst(0x8000);
        let v = mb.load(0);
        mb.push(Instr::MemStore { width: 1, addr, val: v });
        let l32 = mb.def(Instr::MemLoad { width: 4, addr });
        mb.store(1, l32);
        let l64 = mb.def(Instr::MemLoad { width: 8, addr });
        mb.store(2, l64);
        let f = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(ir.contains("inttoptr i64"), "guest addr via inttoptr:\n{ir}");
        assert!(ir.contains("store i8"), "ST8 width:\n{ir}");
        assert!(ir.contains("load i32"), "LD32 width:\n{ir}");
        assert!(ir.contains("zext i32"), "LD32 zero-extends:\n{ir}");
        assert!(ir.contains("load i64"), "LD64 width:\n{ir}");
        assert!(!ir.contains("tbaa"), "no TBAA on guest memory:\n{ir}");
    }

    /// The inline scalar FP fast path (`fp_op_inline`) against the C helper it stands in for: FADD/FSUB/FMUL/FNMUL/FDIV
    /// (and FMAX, which stays a helper call) in single and double precision, lowered from the real instruction words,
    /// over zeros, denormals, normals, infinities, quiet and signalling NaNs and every FPCR mode that changes the
    /// result (DN, FZ, the four rounding modes). The whole V register file and FPSR must match the helper's bit for bit.
    #[test]
    fn fp_op_inline_matches_helper() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        // (ftype, opc, FOP_* the helper takes): opc 0 FMUL, 1 FDIV, 2 FADD, 3 FSUB, 4 FMAX, 8 FNMUL
        let cases: [(u32, u32, i32); 12] = [
            (0, 0, 2),
            (0, 1, 5),
            (0, 2, 0),
            (0, 3, 1),
            (0, 4, 11),
            (0, 8, 4),
            (1, 0, 2),
            (1, 1, 5),
            (1, 2, 0),
            (1, 3, 1),
            (1, 4, 11),
            (1, 8, 4),
        ];
        let mut fns = Vec::new();
        let mut table = String::new();
        let mut decls = String::new();
        for (i, (ft, opc, fop)) in cases.iter().enumerate() {
            let base = 0x10000 + 0x100 * i as u64;
            let word = 0x1e20_0800 | (ft << 22) | (2 << 16) | (opc << 12) | (1 << 5); // d=0, n=1, m=2
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 8,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let mut f = skyward_sem::lower_function(&cfg, &[word, RET], base).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, OptLevel::O1);
            fns.push(f);
            decls.push_str(&format!("void f_{base:x}(Cpu *c);\n"));
            table.push_str(&format!("    {{f_{base:x}, {fop}, {ft}}},\n"));
        }
        let ir = emit_module(&meta(), &fns);
        assert!(
            ir.contains("fpslow") && ir.contains("fadd float") && ir.contains("fdiv double"),
            "fast path emitted:\n{ir}"
        );
        assert!(ir.contains("call void @ffi_fp_op_s(ptr %cpu, i32 "), "FMAX keeps the helper:\n{ir}");
        let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime");
        let runtime = runtime.canonicalize().expect("runtime dir");
        let harness = format!(
            r#"
#include "{rt}/simd_ffi.c"
#include <stdio.h>
#include <stdlib.h>
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
{decls}
static const struct {{ void (*f)(Cpu *); int op, dbl; }} T[] = {{
{table}}};
static const uint64_t S[] = {{0, 0x80000000u, 1, 0x807fffffu, 0x00800000u, 0x3f800000u, 0xbf800000u, 0x7f7fffffu,
    0x7f800000u, 0xff800000u, 0x7fc00000u, 0x7f800001u, 0xffc12345u, 0x40490fdbu, 0x3eaaaaabu, 3, 0x7f000000u, 0x00400000u}};
static const uint64_t D[] = {{0, 0x8000000000000000ull, 1, 0x000fffffffffffffull, 0x0010000000000000ull,
    0x3ff0000000000000ull, 0xbff0000000000000ull, 0x7fefffffffffffffull, 0x7ff0000000000000ull, 0xfff0000000000000ull,
    0x7ff8000000000000ull, 0x7ff0000000000001ull, 0xfff8000000012345ull, 0x400921fb54442d18ull, 0x3fd5555555555555ull,
    3, 0x7fe0000000000000ull, 0x0008000000000000ull}};
static const uint64_t FPCR[] = {{0, 1u << 25, 1u << 24, 1u << 22, 2u << 22, 3u << 22, (1u << 25) | (1u << 24)}};
int main(void) {{
    int bad = 0, runs = 0;
    for (unsigned t = 0; t < sizeof T / sizeof T[0]; t++)
        for (unsigned fc = 0; fc < sizeof FPCR / sizeof FPCR[0]; fc++)
            for (unsigned i = 0; i < 18; i++)
                for (unsigned j = 0; j < 18; j++) {{
                    Cpu x, y;
                    memset(&x, 0, sizeof x);
                    for (int r = 0; r < 32; r++) x.v[r] = ((__uint128_t)(0x1111111111111111ull * (r + 1)) << 64) | (0x2222222222222222ull ^ r);
                    uint64_t a = T[t].dbl ? D[i] : S[i], b = T[t].dbl ? D[j] : S[j];
                    x.v[1] = ((__uint128_t)0xdeadbeefull << 64) | a;
                    x.v[2] = ((__uint128_t)0xfeedfaceull << 64) | b;
                    x.fpcr = FPCR[fc];
                    y = x;
                    T[t].f(&x);
                    if (T[t].dbl) ffi_fp_op_d(&y, T[t].op, 0, 1, 2); else ffi_fp_op_s(&y, T[t].op, 0, 1, 2);
                    runs++;
                    if (memcmp(x.v, y.v, sizeof x.v) || x.fpsr != y.fpsr) {{
                        if (bad++ < 10)
                            printf("MISMATCH case %u fpcr %llx a %llx b %llx: lifted %llx helper %llx\n", t,
                                   (unsigned long long)FPCR[fc], (unsigned long long)a, (unsigned long long)b,
                                   (unsigned long long)(uint64_t)x.v[0], (unsigned long long)(uint64_t)y.v[0]);
                    }}
                }}
    printf("%d of %d differ\n", bad, runs);
    return bad != 0;
}}
"#,
            rt = runtime.display()
        );
        let inc = format!("-I{}", runtime.display());
        match exec_ir_args(&ir, &harness, &[&inc, "-lm"]) {
            None => eprintln!("SKIP: clang not found"),
            Some((ok, out)) => assert!(ok && out.contains("0 of 27216 differ"), "{out}"),
        }
    }

    #[test]
    fn fcmp_inline_matches_helper() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        // (ftype, opc, FOP_* the helper takes): opc 0 FMUL, 1 FDIV, 2 FADD, 3 FSUB, 4 FMAX, 8 FNMUL
        // (ftype, opc bits 4:3 = E,zero): FCMP, FCMP #0, FCMPE, FCMPE #0 in single and double
        let cases: [(u32, u32, i32); 8] =
            [(0, 0, 0), (0, 1, 1), (0, 2, 0), (0, 3, 1), (1, 0, 0), (1, 1, 1), (1, 2, 0), (1, 3, 1)];
        let mut fns = Vec::new();
        let mut table = String::new();
        let mut decls = String::new();
        for (i, (ft, opc, fop)) in cases.iter().enumerate() {
            let base = 0x10000 + 0x100 * i as u64;
            let word = 0x1e20_2000 | (ft << 22) | (2 << 16) | (1 << 5) | (opc << 3); // n=1, m=2
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 8,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let mut f = skyward_sem::lower_function(&cfg, &[word, RET], base).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, OptLevel::O1);
            fns.push(f);
            decls.push_str(&format!("void f_{base:x}(Cpu *c);\n"));
            table.push_str(&format!("    {{f_{base:x}, {fop}, {ft}}},\n"));
        }
        let ir = emit_module(&meta(), &fns);
        assert!(
            ir.contains("fcslow") && !ir.contains("call void @ffi_fcmp_s(ptr %cpu, i32 %t"),
            "fast path emitted:\n{ir}"
        );
        let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime");
        let runtime = runtime.canonicalize().expect("runtime dir");
        let harness = format!(
            r#"
#include "{rt}/simd_ffi.c"
#include <stdio.h>
#include <stdlib.h>
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
{decls}
static const struct {{ void (*f)(Cpu *); int op, dbl; }} T[] = {{
{table}}};
static const uint64_t S[] = {{0, 0x80000000u, 1, 0x807fffffu, 0x00800000u, 0x3f800000u, 0xbf800000u, 0x7f7fffffu,
    0x7f800000u, 0xff800000u, 0x7fc00000u, 0x7f800001u, 0xffc12345u, 0x40490fdbu, 0x3eaaaaabu, 3, 0x7f000000u, 0x00400000u}};
static const uint64_t D[] = {{0, 0x8000000000000000ull, 1, 0x000fffffffffffffull, 0x0010000000000000ull,
    0x3ff0000000000000ull, 0xbff0000000000000ull, 0x7fefffffffffffffull, 0x7ff0000000000000ull, 0xfff0000000000000ull,
    0x7ff8000000000000ull, 0x7ff0000000000001ull, 0xfff8000000012345ull, 0x400921fb54442d18ull, 0x3fd5555555555555ull,
    3, 0x7fe0000000000000ull, 0x0008000000000000ull}};
static const uint64_t FPCR[] = {{0, 1u << 25, 1u << 24, 1u << 22, 2u << 22, 3u << 22, (1u << 25) | (1u << 24)}};
int main(void) {{
    int bad = 0, runs = 0;
    for (unsigned t = 0; t < sizeof T / sizeof T[0]; t++)
        for (unsigned fc = 0; fc < sizeof FPCR / sizeof FPCR[0]; fc++)
            for (unsigned i = 0; i < 18; i++)
                for (unsigned j = 0; j < 18; j++) {{
                    Cpu x, y;
                    memset(&x, 0, sizeof x);
                    for (int r = 0; r < 32; r++) x.v[r] = ((__uint128_t)(0x1111111111111111ull * (r + 1)) << 64) | (0x2222222222222222ull ^ r);
                    uint64_t a = T[t].dbl ? D[i] : S[i], b = T[t].dbl ? D[j] : S[j];
                    x.v[1] = ((__uint128_t)0xdeadbeefull << 64) | a;
                    x.v[2] = ((__uint128_t)0xfeedfaceull << 64) | b;
                    x.fpcr = FPCR[fc]; x.nzcv = 0xF0000000u;
                    y = x;
                    T[t].f(&x);
                    if (T[t].dbl) ffi_fcmp_d(&y, T[t].op, 1, 2); else ffi_fcmp_s(&y, T[t].op, 1, 2);
                    runs++;
                    if (memcmp(x.v, y.v, sizeof x.v) || x.fpsr != y.fpsr || x.nzcv != y.nzcv) {{
                        if (bad++ < 10)
                            printf("MISMATCH case %u fpcr %llx a %llx b %llx: lifted %llx helper %llx\n", t,
                                   (unsigned long long)FPCR[fc], (unsigned long long)a, (unsigned long long)b,
                                   (unsigned long long)x.nzcv, (unsigned long long)y.nzcv);
                    }}
                }}
    printf("%d of %d differ\n", bad, runs);
    return bad != 0;
}}
"#,
            rt = runtime.display()
        );
        let inc = format!("-I{}", runtime.display());
        match exec_ir_args(&ir, &harness, &[&inc, "-lm"]) {
            None => eprintln!("SKIP: clang not found"),
            Some((ok, out)) => assert!(ok && out.contains("0 of 18144 differ"), "{out}"),
        }
    }

    /// FCCMP after a flag producer kept in the writer's cache (the inline FCMP, an integer CMP): the helper reads
    /// c->nzcv, so the cached flags must reach memory first. Checked against the C helpers / the Arm SUBS flags.
    #[test]
    fn fccmp_sees_cached_flags() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        let fccmp = 0x1e20_0400 | (4 << 16) | (0xC << 12) | (3 << 5) | 5; // fccmp s3, s4, #5, gt
        let seqs: [(u64, u32); 2] = [(0x10000, 0x1e22_2020), (0x10100, 0xEB01_001F)]; // fcmp s1, s2 / cmp x0, x1
        let mut fns = Vec::new();
        for (base, first) in seqs {
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4, base + 8]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 12,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let mut f = skyward_sem::lower_function(&cfg, &[first, fccmp, RET], base).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, OptLevel::O1);
            fns.push(f);
        }
        let ir = emit_module(&meta(), &fns);
        let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime");
        let runtime = runtime.canonicalize().expect("runtime dir");
        let harness = format!(
            r#"
#include "{rt}/simd_ffi.c"
#include <stdio.h>
#include <stdlib.h>
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
void f_10000(Cpu *c);
void f_10100(Cpu *c);
static const uint32_t S[] = {{0, 0x80000000u, 0x3f800000u, 0xbf800000u, 0x7f800000u, 0x7fc00000u, 0x40000000u}};
static const uint64_t X[] = {{0, 1, 5, ~0ull, 0x8000000000000000ull}};
int main(void) {{
    int bad = 0, runs = 0;
    for (unsigned i = 0; i < 7; i++) for (unsigned j = 0; j < 7; j++) for (unsigned k = 0; k < 7; k++)
    for (unsigned a = 0; a < 5; a++) for (unsigned b = 0; b < 5; b++) {{
        Cpu x, y;
        memset(&x, 0, sizeof x);
        x.v[1] = S[i]; x.v[2] = S[j]; x.v[3] = S[k]; x.v[4] = S[(k + 3) % 7];
        x.x[0] = X[a]; x.x[1] = X[b]; x.nzcv = 0x90000000u;
        y = x;
        f_10000(&x); ffi_fcmp_s(&y, 0, 1, 2); ffi_fccmp_s(&y, 12, 5, 3, 4);
        runs++; if (x.nzcv != y.nzcv && bad++ < 5) printf("MISMATCH fcmp %u %u %u: %llx vs %llx\n", i, j, k, (unsigned long long)x.nzcv, (unsigned long long)y.nzcv);
        x = y = x; memset(&x, 0, 0);
        y.nzcv = 0x90000000u; x.nzcv = 0x90000000u;
        uint64_t p = X[a], q = X[b], r = p - q;
        y.nzcv = ((r >> 63) << 31) | ((uint64_t)(r == 0) << 30) | ((uint64_t)(p >= q) << 29) | ((((p ^ q) & (p ^ r)) >> 63) << 28);
        ffi_fccmp_s(&y, 12, 5, 3, 4);
        f_10100(&x);
        runs++; if (x.nzcv != y.nzcv && bad++ < 5) printf("MISMATCH cmp %u %u %u: %llx vs %llx\n", a, b, k, (unsigned long long)x.nzcv, (unsigned long long)y.nzcv);
    }}
    printf("%d of %d differ\n", bad, runs);
    return bad != 0;
}}
"#,
            rt = runtime.display()
        );
        let inc = format!("-I{}", runtime.display());
        match exec_ir_args(&ir, &harness, &[&inc, "-lm"]) {
            None => eprintln!("SKIP: clang not found"),
            Some((ok, out)) => assert!(ok && out.contains("0 of 17150 differ"), "{out}"),
        }
    }

    /// `vec_bits_inline` against the C helpers: every LOGIC3 form (U x size x Q) and DUP (element) over all lane
    /// sizes, indexes and Q, lowered from the instruction words, on random register contents (d also an input).
    #[test]
    fn vec_bits_inline_matches_helper() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        let mut cases: Vec<(u32, String)> = Vec::new();
        for u in 0..2u32 {
            for sz in 0..4u32 {
                for q in 0..2u32 {
                    cases.push((
                        0x0E20_1C00 | q << 30 | u << 29 | sz << 22 | 2 << 16 | 1 << 5,
                        format!("ffi_logic3(&y, {u}, {sz}, {q}, 0, 1, 2)"),
                    ));
                }
            }
        }
        for sz in 0..4u32 {
            for q in 0..2u32 {
                for idx in 0..(16u32 >> sz) {
                    if sz == 3 && q == 0 {
                        continue;
                    }
                    let imm5 = (idx << (sz + 1)) | (1 << sz);
                    cases.push((
                        0x0E00_0400 | q << 30 | imm5 << 16 | 1 << 5,
                        format!("ffi_dup_elem(&y, {sz}, {q}, 0, 1, {idx})"),
                    ));
                }
            }
        }
        let mut fns = Vec::new();
        let (mut decls, mut body) = (String::new(), String::new());
        for (i, (word, call)) in cases.iter().enumerate() {
            let base = 0x10000 + 0x100 * i as u64;
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 8,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let mut f = skyward_sem::lower_function(&cfg, &[*word, RET], base).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, OptLevel::O1);
            fns.push(f);
            decls.push_str(&format!("void f_{base:x}(Cpu *c);\n"));
            body.push_str(&format!("        x = y = init; f_{base:x}(&x); {call}; runs++; if (memcmp(&x, &y, sizeof x) && bad++ < 5) printf(\"MISMATCH case {i}\\n\");\n"));
        }
        let ir = emit_module(&meta(), &fns);
        assert!(!ir.contains("call void @ffi_logic3") && !ir.contains("call void @ffi_dup_elem"), "inlined:\n{ir}");
        let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime");
        let runtime = runtime.canonicalize().expect("runtime dir");
        let harness = format!(
            r#"
#include "{rt}/simd_ffi.c"
#include <stdio.h>
#include <stdlib.h>
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
{decls}
static uint64_t rng = 0x9e3779b97f4a7c15ull;
static uint64_t next(void) {{ rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng; }}
int main(void) {{
    int bad = 0, runs = 0;
    for (int t = 0; t < 200; t++) {{
        Cpu init, x, y;
        memset(&init, 0, sizeof init);
        for (int r = 0; r < 32; r++) init.v[r] = ((__uint128_t)next() << 64) | next();
{body}    }}
    printf("%d of %d differ\n", bad, runs);
    return bad != 0;
}}
"#,
            rt = runtime.display()
        );
        let inc = format!("-I{}", runtime.display());
        match exec_ir_args(&ir, &harness, &[&inc, "-lm"]) {
            None => eprintln!("SKIP: clang not found"),
            Some((ok, out)) => assert!(ok && out.contains(&format!("0 of {} differ", 200 * cases.len())), "{out}"),
        }
    }

    /// `vfp_inline` against the C helpers: vector FADD/FSUB/FMUL/FMULX/FDIV/FMLA/FMLS and FMUL/FMULX/FMLA/FMLS by
    /// element (single Q=0/1, double), lowered from the instruction words, over register files of special values
    /// (zeros, denormals, infinities, quiet/signalling NaNs, normals) and the FPCR modes DN/FZ/RMode.
    #[test]
    fn vfp_inline_matches_helper() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        let mut words: Vec<u32> = Vec::new();
        for sz in 0..2u32 {
            for q in 0..2u32 {
                if sz == 1 && q == 0 {
                    continue;
                }
                // three-same (U, a, opcode): FADD, FSUB, FMUL, FMULX, FDIV, FMLA, FMLS
                for (u, a, opc) in [
                    (0u32, 0u32, 0b11010u32),
                    (0, 1, 0b11010),
                    (1, 0, 0b11011),
                    (0, 0, 0b11011),
                    (1, 0, 0b11111),
                    (0, 0, 0b11001),
                    (0, 1, 0b11001),
                ] {
                    words.push(0x0E20_0400 | q << 30 | u << 29 | a << 23 | sz << 22 | 2 << 16 | opc << 11 | 1 << 5);
                }
                // by element (U, opcode): FMUL, FMULX, FMLA, FMLS; every index
                for (u, opc) in [(0u32, 0b1001u32), (1, 0b1001), (0, 0b0001), (0, 0b0101)] {
                    for idx in 0..(4u32 >> sz) {
                        let (h, l) = if sz == 0 { (idx >> 1, idx & 1) } else { (idx, 0) };
                        words.push(
                            0x0F80_0000
                                | q << 30
                                | u << 29
                                | sz << 22
                                | l << 21
                                | 2 << 16
                                | opc << 12
                                | h << 11
                                | 1 << 5,
                        );
                    }
                }
            }
        }
        let mut fns = Vec::new();
        let (mut decls, mut table) = (String::new(), String::new());
        for (i, word) in words.iter().enumerate() {
            let base = 0x10000 + 0x100 * i as u64;
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 8,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let mut f = skyward_sem::lower_function(&cfg, &[*word, RET], base).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, OptLevel::O1);
            fns.push(f);
            decls.push_str(&format!("void f_{base:x}(Cpu *c);\n"));
            table.push_str(&format!("    f_{base:x},\n"));
        }
        let ir = emit_module(&meta(), &fns);
        assert_eq!(ir.matches("\nfvslow").count(), words.len(), "every form inlined:\n{ir}");
        // reference: the same functions through the helper calls (inlining off), renamed g_*
        NO_VFP_INLINE.with(|c| c.set(true));
        let reference = emit_module(&meta(), &fns).replace("@f_", "@g_");
        NO_VFP_INLINE.with(|c| c.set(false));
        assert!(!reference.contains("fvslow"));
        let refdir = std::env::temp_dir().join(format!("skyward-vfp-ref-{}", std::process::id()));
        std::fs::create_dir_all(&refdir).unwrap();
        let refll = refdir.join("ref.ll");
        std::fs::write(&refll, reference).unwrap();
        let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime");
        let runtime = runtime.canonicalize().expect("runtime dir");
        let gdecls = decls.replace("f_", "g_");
        let gtable = table.replace("f_", "g_");
        let harness = format!(
            r#"
#include "{rt}/simd_ffi.c"
#include <stdio.h>
#include <stdlib.h>
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
{decls}{gdecls}
static void (*const T[])(Cpu *) = {{
{table}}};
static void (*const G[])(Cpu *) = {{
{gtable}}};
static const uint32_t S[] = {{0, 0x80000000u, 1, 0x807fffffu, 0x00800000u, 0x3f800000u, 0xbf800000u, 0x7f7fffffu,
    0x7f800000u, 0xff800000u, 0x7fc00000u, 0x7f800001u, 0xffc12345u, 0x40490fdbu, 0x3eaaaaabu, 0x7f000000u}};
static const uint64_t D[] = {{0, 0x8000000000000000ull, 1, 0x000fffffffffffffull, 0x0010000000000000ull,
    0x3ff0000000000000ull, 0xbff0000000000000ull, 0x7fefffffffffffffull, 0x7ff0000000000000ull, 0xfff0000000000000ull,
    0x7ff8000000000000ull, 0x7ff0000000000001ull, 0xfff8000000012345ull, 0x400921fb54442d18ull, 0x3fd5555555555555ull,
    0x7fe0000000000000ull}};
static const uint64_t FPCR[] = {{0, 1u << 25, 1u << 24, 1u << 22, 2u << 22, 3u << 22}};
static uint64_t rng = 0x9e3779b97f4a7c15ull;
static uint64_t next(void) {{ rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng; }}
static uint32_t pick_s(void) {{ uint64_t r = next(); return (r & 3) ? S[(r >> 2) & 15] : (uint32_t)(r >> 32); }}
static uint64_t pick_d(void) {{ uint64_t r = next(); return (r & 3) ? D[(r >> 2) & 15] : (r >> 8) ^ (r << 40); }}
int main(void) {{
    int bad = 0, runs = 0;
    for (unsigned t = 0; t < sizeof T / sizeof T[0]; t++)
        for (unsigned fc = 0; fc < sizeof FPCR / sizeof FPCR[0]; fc++)
            for (int k = 0; k < 300; k++) {{
                Cpu x, y;
                memset(&x, 0, sizeof x);
                for (int r = 0; r < 4; r++) {{
                    uint64_t lo, hi;
                    if (next() & 1) {{ lo = pick_s() | (uint64_t)pick_s() << 32; hi = pick_s() | (uint64_t)pick_s() << 32; }}
                    else {{ lo = pick_d(); hi = pick_d(); }}
                    x.v[r] = ((__uint128_t)hi << 64) | lo;
                }}
                x.fpcr = FPCR[fc];
                y = x;
                T[t](&x); G[t](&y); runs++;
                if ((memcmp(x.v, y.v, sizeof x.v) || x.fpsr != y.fpsr) && bad++ < 5)
                    printf("MISMATCH case %u fpcr %llx: %016llx%016llx vs %016llx%016llx\n", t, (unsigned long long)FPCR[fc],
                           (unsigned long long)(x.v[0] >> 64), (unsigned long long)x.v[0],
                           (unsigned long long)(y.v[0] >> 64), (unsigned long long)y.v[0]);
            }}
    printf("%d of %d differ\n", bad, runs);
    return bad != 0;
}}
"#,
            rt = runtime.display()
        );
        let inc = format!("-I{}", runtime.display());
        let refarg = refll.display().to_string();
        let res = exec_ir_args(&ir, &harness, &[&refarg, &inc, "-lm"]);
        let _ = std::fs::remove_dir_all(&refdir);
        match res {
            None => eprintln!("SKIP: clang not found"),
            Some((ok, out)) => assert!(ok && out.contains(&format!("0 of {} differ", words.len() * 6 * 300)), "{out}"),
        }
    }

    thread_local! {
        /// Turns `vfp_inline` off on this thread (the reference side of `vfp_inline_matches_helper`).
        pub(super) static NO_VFP_INLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Compile `ir` + C `harness` with clang -O2 and run it.
    /// Returns None when clang is absent (skip), panics on compile
    /// failure (with the IR), else Some((success, combined output)).
    fn exec_ir(ir: &str, harness: &str) -> Option<(bool, String)> {
        exec_ir_args(ir, harness, &[])
    }

    /// [`exec_ir`] with extra clang arguments (after the sources: include dirs, libraries).
    fn exec_ir_args(ir: &str, harness: &str, extra: &[&str]) -> Option<(bool, String)> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() % 1_000_000_000)
            .unwrap_or(0);
        static EXEC_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = EXEC_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("skyward-llvm-exec-{}-{nanos}-{seq}", std::process::id()));
        let cleanup = |dir: &std::path::Path| {
            let _ = std::fs::remove_dir_all(dir);
        };
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("mod.ll"), ir).expect("write ir");
        std::fs::write(dir.join("main.c"), harness).expect("write harness");
        let exe = dir.join("prog");
        let cc = std::process::Command::new("clang")
            .arg("-O2")
            .arg(dir.join("mod.ll"))
            .arg(dir.join("main.c"))
            .args(extra)
            .arg("-o")
            .arg(&exe)
            .output();
        let cc = match cc {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cleanup(&dir);
                return None;
            }
            Err(e) => panic!("spawn clang: {e}"),
        };
        if !cc.status.success() {
            let err = format!("clang failed:\n{}\nIR:\n{ir}", String::from_utf8_lossy(&cc.stderr));
            cleanup(&dir);
            panic!("{err}");
        }
        let run = std::process::Command::new(&exe).output().expect("run compiled probe");
        let text = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        let ok = run.status.success();
        cleanup(&dir);
        Some((ok, text))
    }

    /// Review Focus 2: compile+run the emitted `adds x0, x1, #1; ret`
    /// (sem lowering) with x1 = u64::MAX: x0 wraps to 0, C and Z set.
    /// Skips cleanly when clang is absent.
    #[test]
    fn overflow_executes() {
        use skyward_cfg::CfgFunction;
        let words = [0xB100_0420u32, 0xD65F_03C0]; // adds x0, x1, #1; ret
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(0x1000, vec![0x1000, 0x1004]);
        let cfg = CfgFunction {
            entry: 0x1000,
            end: 0x1008,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let f = skyward_sem::lower_function(&cfg, &words, 0x1000).unwrap();
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);

        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
_Static_assert(offsetof(Cpu, nzcv) == 272, "nzcv");
_Static_assert(offsetof(Cpu, v) == 512, "v");
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
void f_1000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    cpu.x[1] = UINT64_MAX;
    f_1000(&cpu);
    if (cpu.x[0] != 0) { printf("FAIL x0=%llx\n", (unsigned long long)cpu.x[0]); return 1; }
    if (!(cpu.nzcv & (1ull << 29))) { printf("FAIL carry nzcv=%llx\n", (unsigned long long)cpu.nzcv); return 1; }
    if (!(cpu.nzcv & (1ull << 30))) { printf("FAIL zero nzcv=%llx\n", (unsigned long long)cpu.nzcv); return 1; }
    printf("PASS x0=%llx nzcv=%llx\n", (unsigned long long)cpu.x[0], (unsigned long long)cpu.nzcv);
    return 0;
}
"#;
        match exec_ir(&ir, harness) {
            None => eprintln!("overflow_executes: clang absent, skipping execution"),
            Some((ok, text)) => {
                assert!(ok && text.contains("PASS"), "overflow end-state wrong: {text}\nIR:\n{ir}");
            }
        }
    }

    /// Lane ops (Task 6 LoadLane/StoreLane/StoreV lowering) executed
    /// against hand-computed end states: fmov s0,w1 (GP->V lane
    /// store), ins v0.4s[2] (high-half lane insert), ldr s1,[x8,#4]
    /// (SIMD load zero-extension), scalar copy of the high 64-bit
    /// lane. Skips cleanly when clang is absent.
    #[test]
    fn lane_ops_execute() {
        use skyward_cfg::CfgFunction;
        let cases: &[(u32, &str, &str)] = &[
            (
                0x1E27_0020, // fmov s0, w1
                "cpu.x[1] = 0xDEADBEEFCAFEBABEull;",
                "if (cpu.v[0] != (__uint128_t)0xCAFEBABEull) BADV0",
            ),
            (
                0x6E14_2420, // ins v0.4s[2], v1.s[1]
                "cpu.v[1] = ((__uint128_t)0x5555555566666666ull << 64) | 0x1111222233334444ull; cpu.v[0] = ((__uint128_t)0x7777777788888888ull << 64) | 0x9999AAAABBBBCCDDull;",
                "if (cpu.v[0] != (((__uint128_t)0x7777777711112222ull << 64) | 0x9999AAAABBBBCCDDull)) BADV0",
            ),
            (
                0x5E18_0420, // c->v[0] = ((sa64 *)&c->v[1])[1]
                "cpu.v[1] = ((__uint128_t)0x1122334455667788ull << 64) | 0xFEDCBA9876543210ull;",
                "if (cpu.v[0] != (__uint128_t)0x1122334455667788ull) BADV0",
            ),
            (
                0xBD40_5101, // ldr s1, [x8, #4]
                "for (int i = 0; i < 128; i++) buf[i] = (uint8_t)i; cpu.x[8] = (uint64_t)(uintptr_t)buf;",
                "if (cpu.v[1] != (__uint128_t)0x53525150ull) BADV1",
            ),
        ];
        for (word, setup, check) in cases {
            let words = [*word, 0xD65F_03C0];
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(0x1000, vec![0x1000, 0x1004]);
            let cfg = CfgFunction {
                entry: 0x1000,
                end: 0x1008,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let f = skyward_sem::lower_function(&cfg, &words, 0x1000).unwrap();
            skyward_mir::verify(&f).unwrap();
            let ir = emit_module(&meta(), &[f]);
            let check = check.replace("BADV0", "{ printf(\"FAIL v0=%016llx%016llx\\n\", (unsigned long long)(cpu.v[0] >> 64), (unsigned long long)cpu.v[0]); return 1; }")
                .replace("BADV1", "{ printf(\"FAIL v1=%016llx%016llx\\n\", (unsigned long long)(cpu.v[1] >> 64), (unsigned long long)cpu.v[1]); return 1; }");
            let harness = format!(
                r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {{
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
}} Cpu;
_Static_assert(offsetof(Cpu, v) == 512, "v");
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) {{ (void)a; (void)b; (void)c; }}
void rt_dispatch(Cpu *c) {{ (void)c; abort(); }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; abort(); }}
void f_1000(Cpu *c);
static uint8_t buf[256];
int main(void) {{
    Cpu cpu = {{0}};
    {setup}
    f_1000(&cpu);
    {check}
    printf("PASS\n");
    return 0;
}}
"#
            );
            match exec_ir(&ir, &harness) {
                None => eprintln!("lane_ops_execute: clang absent, skipping"),
                Some((ok, text)) => {
                    assert!(ok && text.contains("PASS"), "lane case {word:#010x} wrong end-state: {text}\nIR:\n{ir}");
                }
            }
        }
    }

    /// Width/divide/unary/select/cond-branch semantics executed at
    /// -O2 against hand-computed end states (mir::eval_binop model:
    /// operands masked to width, div-by-zero = 0, INT_MIN/-1 =
    /// INT_MIN). Skips cleanly when clang is absent.
    #[test]
    fn width_semantics_execute() {
        use skyward_mir::UnKind;
        let mut mb = Mb::default();
        // x3 = udiv(x1, x2) with x2 = 0 -> 0
        let a = mb.load(1);
        let b = mb.load(2);
        let r = mb.binop(BinKind::Udiv, 8, a, b);
        mb.store(3, r);
        // x4 = sdiv(INT64_MIN, -1) -> INT64_MIN
        let mn = mb.cst(i64::MIN as u64);
        let neg1 = mb.cst(u64::MAX);
        let r = mb.binop(BinKind::Sdiv, 8, mn, neg1);
        mb.store(4, r);
        // x5 = clz32(x1); x6 = rbit32(x1), x1 = 0x12345678
        let a = mb.load(1);
        let r = mb.def(Instr::UnOp(UnKind::Clz, 4, a));
        mb.store(5, r);
        let a = mb.load(1);
        let r = mb.def(Instr::UnOp(UnKind::Rbit, 4, a));
        mb.store(6, r);
        // x7 = ashr32(0x80000000, 4) zero-extended -> 0xF8000000
        let c = mb.def(Instr::Const(0x8000_0000, 4));
        let four = mb.cst(4);
        let r = mb.binop(BinKind::Ashr, 4, c, four);
        mb.store(7, r);
        // x8 = ror32(0x80000001, 1) -> 0xC0000000
        let c = mb.def(Instr::Const(0x8000_0001, 4));
        let one = mb.cst(1);
        let r = mb.binop(BinKind::Ror, 4, c, one);
        mb.store(8, r);
        // x9 = mulhiu(MAX, MAX); x10 = mulhis(-1, -1)
        let m1 = mb.cst(u64::MAX);
        let m2 = mb.cst(u64::MAX);
        let r = mb.binop(BinKind::MulHiU, 8, m1, m2);
        mb.store(9, r);
        let m1 = mb.cst(u64::MAX);
        let m2 = mb.cst(u64::MAX);
        let r = mb.binop(BinKind::MulHiS, 8, m1, m2);
        mb.store(10, r);
        // x11 = shl32(0xFFFFFFFF, 1) -> 0xFFFFFFFE
        let c = mb.def(Instr::Const(0xFFFF_FFFF, 4));
        let one = mb.cst(1);
        let r = mb.binop(BinKind::Shl, 4, c, one);
        mb.store(11, r);
        // x12 = select(eq, 111, 222) with Z set -> 111
        let packed = mb.cst(mkflags(0, 1, 0, 0) as u64);
        mb.set_nzcv(packed);
        let va = mb.cst(111);
        let vb = mb.cst(222);
        let sel = mb.def(Instr::Select { cond: 0, a: va, b: vb });
        mb.store(12, sel);
        let start = mb.next;
        let b0 = mb.into_block(0x1000, Terminator::CondBranch(0, 0x1008, 0x1004));
        let mut mb_fall = Mb { next: start, ..Default::default() };
        let v = mb_fall.cst(6);
        mb_fall.store(13, v);
        let start2 = mb_fall.next;
        let fall = mb_fall.into_block(0x1004, Terminator::Ret);
        let mut mb_taken = Mb { next: start2, ..Default::default() };
        let v = mb_taken.cst(5);
        mb_taken.store(13, v);
        let taken = mb_taken.into_block(0x1008, Terminator::Ret);
        let f = MirFunction { entry: 0x1000, blocks: vec![b0, fall, taken] };
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
void f_1000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    cpu.x[1] = 0x12345678ull;
    cpu.x[2] = 0;
    f_1000(&cpu);
    printf("RESULT");
    for (int i = 3; i <= 13; i++) printf(" %016llx", (unsigned long long)cpu.x[i]);
    printf("\n");
    return 0;
}
"#;
        let expected_vals: [u64; 11] = [
            0,
            i64::MIN as u64,
            3,
            0x1234_5678u32.reverse_bits() as u64,
            0xF800_0000,
            0xC000_0000,
            0xFFFF_FFFF_FFFF_FFFE,
            0,
            0xFFFF_FFFE,
            111,
            5,
        ];
        let expected = expected_vals.iter().map(|v| format!("{v:016x}")).collect::<Vec<_>>().join(" ");
        let expected = format!("RESULT {expected}");
        match exec_ir(&ir, harness) {
            None => eprintln!("width_semantics_execute: clang absent, skipping execution"),
            Some((ok, text)) => {
                assert!(
                    ok && text.contains(&expected),
                    "width end-state wrong:\nexpected {expected}\ngot {text}\nIR:\n{ir}"
                );
            }
        }
    }

    /// V-register slots (Cpu offset 512) and guest-memory
    /// load/store execution, plus compile validation of the
    /// TailCall / Indirect / Trap terminator shapes (defined but
    /// not called by the harness). Skips when clang is absent.
    #[test]
    fn v_and_mem_execute() {
        let mut mb = Mb::default();
        // v4 = v3; x0 = low64(v3)
        let v = mb.def(Instr::LoadV(3));
        mb.push(Instr::StoreV(4, v));
        mb.store(0, v);
        // buf[x5] = x1 (8 bytes); x6 = ld32(buf); x7 = ld64(buf)
        let addr = mb.load(5);
        let val = mb.load(1);
        mb.push(Instr::MemStore { width: 8, addr, val });
        let l32 = mb.def(Instr::MemLoad { width: 4, addr });
        mb.store(6, l32);
        let l64 = mb.def(Instr::MemLoad { width: 8, addr });
        mb.store(7, l64);
        let f_main = MirFunction { entry: 0x1000, blocks: vec![mb.into_block(0x1000, Terminator::Ret)] };
        // TailCall, Indirect-dispatch and Trap shapes: compile-only.
        let f_tail = MirFunction {
            entry: 0x1008,
            blocks: vec![MirBlock { addr: 0x1008, instrs: vec![], terminator: Terminator::TailCall(0x1000) }],
        };
        let mut mb_ind = Mb::default();
        let tv = mb_ind.cst(0x1000);
        mb_ind.store(REG_PC, tv);
        let f_ind = MirFunction { entry: 0x1010, blocks: vec![mb_ind.into_block(0x1010, Terminator::Indirect(tv))] };
        let f_trap = MirFunction {
            entry: 0x1018,
            blocks: vec![MirBlock {
                addr: 0x1018,
                instrs: vec![],
                terminator: Terminator::Trap { pc: 0x1018, brk: None },
            }],
        };
        for f in [&f_main, &f_tail, &f_ind, &f_trap] {
            skyward_mir::verify(f).unwrap();
        }
        let ir = emit_module(&meta(), &[f_main, f_tail, f_ind, f_trap]);
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
void f_1000(Cpu *c);
static uint64_t buf[4];
int main(void) {
    Cpu cpu = {0};
    cpu.v[3] = ((unsigned __int128)0x1122334455667788ull << 64) | 0x99aabbccddeeff00ull;
    cpu.x[1] = 0xdeadbeefcafe1234ull;
    cpu.x[5] = (uint64_t)(uintptr_t)buf;
    f_1000(&cpu);
    printf("RESULT %016llx %016llx %016llx %016llx %016llx %016llx\n",
        (unsigned long long)cpu.x[0], (unsigned long long)cpu.x[6],
        (unsigned long long)cpu.x[7], (unsigned long long)buf[0],
        (unsigned long long)(uint64_t)(cpu.v[4] >> 64),
        (unsigned long long)(uint64_t)cpu.v[4]);
    return 0;
}
"#;
        let expected = "RESULT 99aabbccddeeff00 00000000cafe1234 deadbeefcafe1234 deadbeefcafe1234 1122334455667788 99aabbccddeeff00";
        match exec_ir(&ir, harness) {
            None => eprintln!("v_and_mem_execute: clang absent, skipping execution"),
            Some((ok, text)) => {
                assert!(
                    ok && text.contains(expected),
                    "v/mem end-state wrong:\nexpected {expected}\ngot {text}\nIR:\n{ir}"
                );
            }
        }
    }

    /// I6 arg pinning for patch helpers (Phase-2 Task 3): a patched
    /// function containing FrameAvg + a sound-list first site must
    /// declare and call the registered symbols with the registered
    /// arg types (`@rt_frame_interval_avg(float`,
    /// `@rt_sound_list_first(i64, i64)`), the F32 arg adapted from
    /// the i64 SSA value by trunc+bitcast.
    #[test]
    fn patch_helper_args_pinned() {
        use skyward_cfg::CfgFunction;
        use skyward_sem::patch_table::PatchKind;
        use skyward_sem::patches::ResolvedPatch;
        use std::collections::BTreeMap as Map;
        let base = 0x1000u64;
        // frame_avg fdiv word; csel word (node 21, sent 20, head 19); nop; ret
        let words = [0x1E21_1800u32, 0x9A80_0000 | (20 << 5) | 21 | (19 << 16), 0xD503_201F, 0xD65F_03C0];
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(base, vec![base, base + 4, base + 8, base + 12]);
        let cfg = CfgFunction {
            entry: base,
            end: base + 16,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let patches: Map<u64, ResolvedPatch> = Map::from([
            (base, ResolvedPatch { kind: PatchKind::FrameAvg, py_name: "_frame_avg" }),
            (
                base + 4,
                ResolvedPatch {
                    kind: PatchKind::SoundListFirst { node: 21, sent: 20 },
                    py_name: "_sound_list_walk.<locals>.first",
                },
            ),
        ]);
        let f = skyward_sem::lower_function_patched(&cfg, &words, base, &patches).unwrap();
        skyward_mir::verify(&f).unwrap();
        let ir = emit_module(&meta(), &[f]);
        assert!(ir.contains("declare float @rt_frame_interval_avg(float)"), "frame avg declaration:\n{ir}");
        assert!(ir.contains("declare i64 @rt_sound_list_first(i64, i64)"), "sound list first declaration:\n{ir}");
        assert!(ir.contains("@rt_frame_interval_avg(float"), "frame avg call:\n{ir}");
        assert!(ir.contains("@rt_sound_list_first(i64, i64)"), "sound list first call:\n{ir}");
        assert!(
            ir.contains("bitcast i32") && ir.contains("to float"),
            "F32 arg must be bitcast from the i64 SSA value:\n{ir}"
        );
    }

    /// I6 arg pinning (Phase-2 Task 5, the gate before the first real
    /// tier2 lines land): for every `(sym, sig)` in
    /// `mir::HELPER_SIGS`, a one-function module calling `sym` must
    /// declare it with exactly the param-type sequence the registry
    /// declares, mapped through the locked HelperTy -> LLVM type
    /// table (re-derived locally here so writer drift fails against
    /// an independent table, not against the writer's own mapping).
    /// `CpuPtr` params are implicit (writer supplies `%cpu`); every
    /// other param consumes one MIR arg, supplied here as a Const.
    #[test]
    fn all_helper_sigs_declared() {
        fn llvm_ty(ty: HelperTy) -> &'static str {
            match ty {
                HelperTy::Void => "void",
                HelperTy::I8 => "i8",
                HelperTy::I16 => "i16",
                HelperTy::I32 => "i32",
                HelperTy::I64 => "i64",
                HelperTy::I128 => "i128",
                HelperTy::F32 => "float",
                HelperTy::F64 => "double",
                HelperTy::CpuPtr => "ptr",
            }
        }
        for (sym, sig) in HELPER_SIGS {
            assert!(!sig.params.contains(&HelperTy::Void), "{sym}: void parameter in registry signature");
            let explicit = sig.params.iter().filter(|p| **p != HelperTy::CpuPtr).count();
            let mut instrs: Vec<Instr> = Vec::new();
            let mut args: Vec<Value> = Vec::new();
            for i in 0..explicit {
                args.push(Value(i as u32));
                // a runtime first operand: the writer's constant-operand inlining must not replace the call here
                instrs.push(if i == 0 { Instr::LoadReg(0) } else { Instr::Const(0, 8) });
            }
            instrs.push(Instr::CallHelper { symbol: sym.to_string(), args });
            let f = MirFunction {
                entry: 0x1000,
                blocks: vec![MirBlock { addr: 0x1000, instrs, terminator: Terminator::Ret }],
            };
            skyward_mir::verify(&f).unwrap();
            let ir = emit_module(&meta(), &[f]);
            let params: Vec<&str> = sig.params.iter().map(|p| llvm_ty(*p)).collect();
            let noreturn = if sig.noreturn { " noreturn" } else { "" };
            let declare = format!("declare {} @{sym}({}){noreturn}", llvm_ty(sig.ret), params.join(", "));
            assert!(ir.contains(&declare), "{sym}: missing declaration {declare:?}:\n{ir}");
            let call = format!("@{sym}(");
            assert!(
                ir.lines().any(|l| l.contains("call") && !l.starts_with("declare") && l.contains(&call)),
                "{sym}: missing call site:\n{ir}"
            );
        }
    }

    /// I6 sem half (Phase-2 Task 5): one synthetic snippet word per
    /// registered `ffi_*` symbol. Words are minimal valid encodings
    /// of an instruction in the sem arm that emits the symbol
    /// (non-opcode bits cleared where sem dispatch allows), so the
    /// table pins sem emission independently of any game text.
    /// For each word: lowering must produce a `CallHelper` for the
    /// symbol with exactly the explicit-arg count the registry
    /// declares (resolved args per snippet). The table must cover
    /// precisely the registry's `ffi_*` set, so a new registered
    /// helper without a snippet (or a snippet for a removed one)
    /// fails here.
    #[test]
    fn ffi_snippet_words_emit_registered_call_helpers() {
        use skyward_cfg::CfgFunction;
        const RET: u32 = 0xD65F_03C0;
        const SNIPPETS: &[(u32, &str)] = &[
            (0x0e20b800, "ffi_abs_int"),
            (0x0e208800, "ffi_cmp0_int"),
            (0x0e020400, "ffi_dup_elem"),
            (0x0e010c00, "ffi_dup_gp"),
            (0x2e000000, "ffi_ext"),
            (0x4ee0f800, "ffi_fabs_d"),
            (0x0ea0f800, "ffi_fabs_s"),
            (0x1e600400, "ffi_fccmp_d"),
            (0x1e200400, "ffi_fccmp_s"),
            (0xd5033f9f, "ffi_fence"),
            (0x1e602000, "ffi_fcmp_d"),
            (0x1e202000, "ffi_fcmp_s"),
            (0x1e624000, "ffi_fcvt_d2s"),
            (0x7e616800, "ffi_fcvt_d2s_odd"),
            (0x1e63c000, "ffi_fcvt_dd2h"),
            (0x1ee2c000, "ffi_fcvt_h2d"),
            (0x1ee24000, "ffi_fcvt_h2s"),
            (0x1e22c000, "ffi_fcvt_s2d"),
            (0x1e23c000, "ffi_fcvt_s2h"),
            (0x5e60dc00, "ffi_fp3_op_d"),
            (0x7ea0d400, "ffi_fp3_op_s"),
            (0x1f400000, "ffi_fp_fma_d"),
            (0x1f000000, "ffi_fp_fma_s"),
            (0x4fc01000, "ffi_fp_idx_madd_d"),
            (0x5fc01000, "ffi_fp_idx_madd_d_scalar"),
            (0x0f801000, "ffi_fp_idx_madd_s"),
            (0x5f801000, "ffi_fp_idx_madd_s_scalar"),
            (0x4fc09000, "ffi_fp_idx_mul_d"),
            (0x5fc09000, "ffi_fp_idx_mul_d_scalar"),
            (0x0f809000, "ffi_fp_idx_mul_s"),
            (0x5f809000, "ffi_fp_idx_mul_s_scalar"),
            (0x1e600800, "ffi_fp_op_d"),
            (0x1e200800, "ffi_fp_op_s"),
            (0x1e644000, "ffi_frint_d"),
            (0x1e244000, "ffi_frint_s"),
            (0x1e620000, "ffi_fromint_d_gp"),
            (0x5e61d800, "ffi_fromint_d_v"),
            (0x1e220000, "ffi_fromint_s_gp"),
            (0x5e21d800, "ffi_fromint_s_v"),
            (0x0e201c00, "ffi_logic3"),
            (0x2f800000, "ffi_mla_idx"),
            (0x0f808000, "ffi_mul_idx"),
            (0x2e205800, "ffi_not64"),
            (0x7e70c800, "ffi_pair_d"),
            (0x7e30c800, "ffi_pair_s"),
            (0x0e001800, "ffi_permute"),
            (0x5ee1d800, "ffi_recpe_d"),
            (0x5ea1d800, "ffi_recpe_s"),
            (0x5ee1f800, "ffi_recpx_d"),
            (0x5ea1f800, "ffi_recpx_s"),
            (0x0e200800, "ffi_rev"),
            (0x7ee1d800, "ffi_rsqrte_d"),
            (0x7ea1d800, "ffi_rsqrte_s"),
            (0x5ee08400, "ffi_scalar_cmp64"),
            (0x5ee08800, "ffi_scalar_misc64"),
            (0x0f080400, "ffi_shr_expr"),
            (0x1ac04000, "ffi_simd_crc32"),
            (0x1ac05000, "ffi_simd_crc32c"),
            (0x0e30a800, "ffi_sl_across"),
            (0x0e202800, "ffi_sl_addlp"),
            (0x0e200000, "ffi_sl_gen"),
            (0x0c400000, "ffi_sl_ldm"),
            (0x0d40c000, "ffi_sl_ldr"),
            (0x0d400000, "ffi_sl_lds"),
            (0x0ee0e000, "ffi_sl_pmull64"),
            (0x0c000000, "ffi_sl_stm"),
            (0x0d000000, "ffi_sl_sts"),
            (0x0f205400, "ffi_sli_expr"),
            (0x4e284800, "ffi_sv_aes"),
            (0x0e217800, "ffi_sv_fcvtl"),
            (0x0e216800, "ffi_sv_fcvtn"),
            (0x4e60c400, "ffi_sv_fop_d"),
            (0x4e60cc00, "ffi_sv_fop_madd_d"),
            (0x0e20cc00, "ffi_sv_fop_madd_s"),
            (0x6e60c400, "ffi_sv_fop_pair_d"),
            (0x2e20c400, "ffi_sv_fop_pair_s"),
            (0x0e20c400, "ffi_sv_fop_s"),
            (0x6e30f800, "ffi_sv_fred_s"),
            (0x5e000000, "ffi_sv_sha1hash"),
            (0x5e004000, "ffi_sv_sha256hash"),
            (0x5e006000, "ffi_sv_sha_misc"),
            (0x0e000000, "ffi_sv_tbl"),
            (0x0e208400, "ffi_three_same_int"),
            (0x5e61a800, "ffi_toint_d_v"),
            (0x1e588000, "ffi_toint_d_x"),
            (0x5e21a800, "ffi_toint_s_v"),
            (0x1e188000, "ffi_toint_s_x"),
            (0x4ee0c800, "ffi_vcmp0_d"),
            (0x5ee0c800, "ffi_vcmp0_d_scalar"),
            (0x0ea0c800, "ffi_vcmp0_s"),
            (0x5ea0c800, "ffi_vcmp0_s_scalar"),
            (0x4e60e400, "ffi_vcmp_d"),
            (0x5e60e400, "ffi_vcmp_d_scalar"),
            (0x0e20e400, "ffi_vcmp_s"),
            (0x5e20e400, "ffi_vcmp_s_scalar"),
            (0x4e618800, "ffi_vfrint_d"),
            (0x0e218800, "ffi_vfrint_s"),
            (0x4e61d800, "ffi_vfromint_d"),
            (0x0f20e400, "ffi_vfromint_s"),
            (0x4ee1d800, "ffi_vrecpe_d"),
            (0x0ea1d800, "ffi_vrecpe_s"),
            (0x6ee1d800, "ffi_vrsqrte_d"),
            (0x2ea1d800, "ffi_vrsqrte_s"),
            (0x4f40fc00, "ffi_vtoint_d"),
            (0x0f20fc00, "ffi_vtoint_s"),
        ];
        let registry: std::collections::BTreeSet<&str> =
            HELPER_SIGS.iter().map(|(sym, _)| *sym).filter(|s| s.starts_with("ffi_")).collect();
        let table: std::collections::BTreeSet<&str> = SNIPPETS.iter().map(|(_, sym)| *sym).collect();
        assert_eq!(table.len(), SNIPPETS.len(), "duplicate snippet symbol");
        assert_eq!(table, registry, "snippet table must cover exactly the registered ffi_* symbols");
        for (word, sym) in SNIPPETS {
            let base = 0x1000u64;
            let words = [*word, RET];
            let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            blocks.insert(base, vec![base, base + 4]);
            let cfg = CfgFunction {
                entry: base,
                end: base + 8,
                blocks,
                call_targets: Default::default(),
                branch_targets: Default::default(),
                jump_tables: Default::default(),
            };
            let f = skyward_sem::lower_function(&cfg, &words, base)
                .unwrap_or_else(|e| panic!("{sym}: snippet {word:#010x} rejected: {e:?}"));
            skyward_mir::verify(&f).unwrap();
            let sig = skyward_mir::helper_sig(sym).unwrap_or_else(|| panic!("{sym}: snippet symbol not registered"));
            let explicit = sig.params.iter().filter(|p| **p != HelperTy::CpuPtr).count();
            let hit = f.blocks.iter().flat_map(|b| &b.instrs).find_map(|i| match i {
                Instr::CallHelper { symbol, args } if symbol == sym => Some(args.len()),
                _ => None,
            });
            assert_eq!(
                hit,
                Some(explicit),
                "{sym}: snippet {word:#010x} must emit CallHelper with {explicit} resolved args"
            );
        }
    }

    /// Executed conditional patches (Phase-2 Task 3): SsInvincible
    /// returns before the sp decrement when rt returns nonzero and
    /// decrements sp on the fallthrough when zero; SsHitRange
    /// stores 1.0f (zeroed) into v2 when rt returns nonzero and
    /// into v1 when zero, leaving the other register untouched.
    /// Skips cleanly when clang is absent.
    #[test]
    fn patch_cond_helpers_execute() {
        use skyward_cfg::CfgFunction;
        use skyward_sem::patch_table::PatchKind;
        use skyward_sem::patches::ResolvedPatch;
        use std::collections::BTreeMap as Map;
        let mut fns = Vec::new();
        // f_1000: ss_invincible @0x1000; nop; ret
        let words1 = [0xD105_83FFu32, 0xD503_201F, 0xD65F_03C0];
        let mut blocks1: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks1.insert(0x1000, vec![0x1000, 0x1004, 0x1008]);
        let cfg1 = CfgFunction {
            entry: 0x1000,
            end: 0x100C,
            blocks: blocks1,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let p1: Map<u64, ResolvedPatch> =
            Map::from([(0x1000, ResolvedPatch { kind: PatchKind::SsInvincible, py_name: "_ss_invincible" })]);
        let mut f1 = skyward_sem::lower_function_patched(&cfg1, &words1, 0x1000, &p1).unwrap();
        skyward_mir::verify(&f1).unwrap();
        skyward_passes::run(&mut f1, OptLevel::O1);
        fns.push(f1);
        // f_2000: ss_hit_range @0x2000; ret
        let words2 = [0x1E2E_1001u32, 0xD65F_03C0];
        let mut blocks2: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks2.insert(0x2000, vec![0x2000, 0x2004]);
        let cfg2 = CfgFunction {
            entry: 0x2000,
            end: 0x2008,
            blocks: blocks2,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let p2: Map<u64, ResolvedPatch> =
            Map::from([(0x2000, ResolvedPatch { kind: PatchKind::SsHitRange, py_name: "_ss_hit_range" })]);
        let mut f2 = skyward_sem::lower_function_patched(&cfg2, &words2, 0x2000, &p2).unwrap();
        skyward_mir::verify(&f2).unwrap();
        skyward_passes::run(&mut f2, OptLevel::O1);
        fns.push(f2);
        let ir = emit_module(&meta(), &fns);
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
int g_inv, g_hit;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
int rt_ss_invincible(void) { return g_inv; }
int rt_ss_hit_range(void) { return g_hit; }
void f_1000(Cpu *c);
void f_2000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    cpu.sp = 0x8000; g_inv = 1; f_1000(&cpu);
    if (cpu.sp != 0x8000) { printf("FAIL inv taken sp=%llx\n", (unsigned long long)cpu.sp); return 1; }
    cpu.sp = 0x8000; g_inv = 0; f_1000(&cpu);
    if (cpu.sp != 0x8000 - 0x160) { printf("FAIL inv fall sp=%llx\n", (unsigned long long)cpu.sp); return 1; }
    cpu.v[1] = ((unsigned __int128)0xAAAAull << 64) | 0x11111111ull;
    cpu.v[2] = ((unsigned __int128)0xBBBBull << 64) | 0x22222222ull;
    g_hit = 1; f_2000(&cpu);
    if (cpu.v[2] != (__uint128_t)0x3f800000ull) { printf("FAIL hit taken v2\n"); return 1; }
    if (cpu.v[1] != (((unsigned __int128)0xAAAAull << 64) | 0x11111111ull)) { printf("FAIL hit taken v1 clobbered\n"); return 1; }
    cpu.v[1] = ((unsigned __int128)0xAAAAull << 64) | 0x11111111ull;
    cpu.v[2] = ((unsigned __int128)0xBBBBull << 64) | 0x22222222ull;
    g_hit = 0; f_2000(&cpu);
    if (cpu.v[1] != (__uint128_t)0x3f800000ull) { printf("FAIL hit fall v1\n"); return 1; }
    if (cpu.v[2] != (((unsigned __int128)0xBBBBull << 64) | 0x22222222ull)) { printf("FAIL hit fall v2 clobbered\n"); return 1; }
    printf("PASS\n");
    return 0;
}
"#;
        match exec_ir(&ir, harness) {
            None => eprintln!("patch_cond_helpers_execute: clang absent, skipping execution"),
            Some((ok, text)) => {
                assert!(ok && text.contains("PASS"), "conditional patch end-state wrong: {text}\nIR:\n{ir}");
            }
        }
    }

    /// SsInvincible bypass (fix round 1): a direct branch to the
    /// instruction after the patch site skips the patch entirely,
    /// so sp is unchanged; the patch's own fallthrough (entry at
    /// the site, rt = 0) still subtracts 0x160. Skips when clang
    /// is absent.
    #[test]
    fn patch_invincible_direct_branch_bypass_keeps_sp() {
        use skyward_cfg::CfgFunction;
        use skyward_sem::patch_table::PatchKind;
        use skyward_sem::patches::ResolvedPatch;
        use std::collections::BTreeMap as Map;
        // f_1000: b .+8 (to 0x1008) ; ss_invincible @0x1004 ; nop; ret
        let words = [0x1400_0002u32, 0xD105_83FF, 0xD503_201F, 0xD65F_03C0];
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(0x1000, vec![0x1000]);
        blocks.insert(0x1004, vec![0x1004]);
        blocks.insert(0x1008, vec![0x1008, 0x100C]);
        let cfg = CfgFunction {
            entry: 0x1000,
            end: 0x1010,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let patches: Map<u64, ResolvedPatch> =
            Map::from([(0x1004, ResolvedPatch { kind: PatchKind::SsInvincible, py_name: "_ss_invincible" })]);
        let mut f = skyward_sem::lower_function_patched(&cfg, &words, 0x1000, &patches).unwrap();
        skyward_mir::verify(&f).unwrap();
        skyward_passes::run(&mut f, OptLevel::O1);
        let ir = emit_module(&meta(), &[f]);
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
int g_inv;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
int rt_ss_invincible(void) { return g_inv; }
void f_1000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    /* rt would fall through (decrement) if the patch ran; the
       direct branch bypasses it, so sp must be unchanged. */
    cpu.sp = 0x8000; g_inv = 0; f_1000(&cpu);
    if (cpu.sp != 0x8000) { printf("FAIL bypass sp=%llx\n", (unsigned long long)cpu.sp); return 1; }
    printf("PASS\n");
    return 0;
}
"#;
        match exec_ir(&ir, harness) {
            None => {
                eprintln!("patch_invincible_direct_branch_bypass_keeps_sp: clang absent, skipping")
            }
            Some((ok, text)) => {
                assert!(ok && text.contains("PASS"), "bypass end-state wrong: {text}\nIR:\n{ir}");
            }
        }
    }

    /// F1 pipeline regression (sem -> passes -> writer -> clang
    /// exec, passes at O1 and O2 as lift runs them): a flag-setting
    /// op whose flags feed the next op in the same block.
    /// `adds x0, x1, #1; adcs x0, x0, x2` with x1 = MAX, x2 = 0: the
    /// carry out of adds must reach adcs, giving x0 = 0+0+1 = 1 and
    /// nzcv = 0. The harness zeroes nzcv at entry, so a carry lost
    /// in passes gives x0 = 0.
    #[test]
    fn nzcv_carry_pipeline_executes() {
        use skyward_cfg::CfgFunction;
        // adds x0, x1, #1 ; adcs x0, x0, x2 ; ret
        let words = [0xB100_0420u32, 0xBA02_0000, 0xD65F_03C0];
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(0x1000, vec![0x1000, 0x1004, 0x1008]);
        let cfg = CfgFunction {
            entry: 0x1000,
            end: 0x100C,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
void f_1000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    cpu.x[1] = UINT64_MAX;
    cpu.x[2] = 0;
    f_1000(&cpu);
    if (cpu.x[0] != 1) { printf("FAIL x0=%llx\n", (unsigned long long)cpu.x[0]); return 1; }
    if (cpu.nzcv != 0) { printf("FAIL nzcv=%llx\n", (unsigned long long)cpu.nzcv); return 1; }
    printf("PASS x0=%llx nzcv=%llx\n", (unsigned long long)cpu.x[0], (unsigned long long)cpu.nzcv);
    return 0;
}
"#;
        for level in [skyward_passes::OptLevel::O1, skyward_passes::OptLevel::O2] {
            let mut f = skyward_sem::lower_function(&cfg, &words, 0x1000).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, level);
            skyward_mir::verify(&f).unwrap();
            let mut m = meta();
            m.opt = level;
            let ir = emit_module(&m, &[f]);
            match exec_ir(&ir, harness) {
                None => eprintln!("nzcv_carry_pipeline_executes: clang absent, skipping execution"),
                Some((ok, text)) => {
                    assert!(ok && text.contains("PASS"), "{level:?} carry end-state wrong: {text}\nIR:\n{ir}");
                }
            }
        }
    }

    /// F1 pipeline regression, ccmp arm: `cmp x1, x2; ccmp x3, x4,
    /// #0, eq; adc x0, x5, x6`. cmp of equals sets Z=1,C=1; ccmp's
    /// Select reads those flags (eq true) and replaces them with
    /// the add-compare MAX+1 (Z=1,C=1, carry out); adc must then
    /// see C=1: x0 = 41+1+1 = 43 and final nzcv = Z|C. If cmp's
    /// flag write is lost in passes, the Select reads the entry
    /// flags (eq false) and picks the #0 fallback flags instead:
    /// adc sees C=0 (x0 = 42, nzcv = 0).
    #[test]
    fn nzcv_ccmp_pipeline_executes() {
        use skyward_cfg::CfgFunction;
        // cmp x1, x2 ; ccmp x3, x4, #0, eq ; adc x0, x5, x6 ; ret
        let words = [0xEB02_003Fu32, 0xBA44_0060, 0x9A06_00A0, 0xD65F_03C0];
        let mut blocks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        blocks.insert(0x1000, vec![0x1000, 0x1004, 0x1008, 0x100C]);
        let cfg = CfgFunction {
            entry: 0x1000,
            end: 0x1010,
            blocks,
            call_targets: Default::default(),
            branch_targets: Default::default(),
            jump_tables: Default::default(),
        };
        let harness = r#"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct __attribute__((aligned(16))) Cpu {
    uint64_t x[32]; uint64_t sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t _pad[512 - 336]; __uint128_t v[32];
} Cpu;
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }
void rt_dispatch(Cpu *c) { (void)c; abort(); }
void rt_udf(Cpu *c, uint64_t pc) { (void)c; (void)pc; abort(); }
void f_1000(Cpu *c);
int main(void) {
    Cpu cpu = {0};
    cpu.x[1] = 5; cpu.x[2] = 5;
    cpu.x[3] = UINT64_MAX; cpu.x[4] = 1;
    cpu.x[5] = 41; cpu.x[6] = 1;
    f_1000(&cpu);
    if (cpu.x[0] != 43) { printf("FAIL x0=%llx\n", (unsigned long long)cpu.x[0]); return 1; }
    if (cpu.nzcv != ((1ull << 30) | (1ull << 29))) { printf("FAIL nzcv=%llx\n", (unsigned long long)cpu.nzcv); return 1; }
    printf("PASS x0=%llx nzcv=%llx\n", (unsigned long long)cpu.x[0], (unsigned long long)cpu.nzcv);
    return 0;
}
"#;
        for level in [skyward_passes::OptLevel::O1, skyward_passes::OptLevel::O2] {
            let mut f = skyward_sem::lower_function(&cfg, &words, 0x1000).unwrap();
            skyward_mir::verify(&f).unwrap();
            skyward_passes::run(&mut f, level);
            skyward_mir::verify(&f).unwrap();
            let mut m = meta();
            m.opt = level;
            let ir = emit_module(&m, &[f]);
            match exec_ir(&ir, harness) {
                None => eprintln!("nzcv_ccmp_pipeline_executes: clang absent, skipping execution"),
                Some((ok, text)) => {
                    assert!(ok && text.contains("PASS"), "{level:?} ccmp end-state wrong: {text}\nIR:\n{ir}");
                }
            }
        }
    }
}
