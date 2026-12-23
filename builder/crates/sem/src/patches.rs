//! MIR patch substitution: word-verified patch resolution mirroring
//! `tools/patches.py:302-321` (`resolve()`) plus the per-site
//! asserts in `tools/patches.py`, and the per-kind MIR lowering of
//! each patch's C snippet (the C text each Python patch fn returns).
//!
//! The generated site/kind/group types live in
//! [`super::patch_table`]; this module owns the behavior types
//! ([`ResolvedPatch`], [`PatchSet`], [`PatchError`]) and resolution.
//!
//! Locked semantics (mirror `patches.resolve()` + the gen.py apply
//! site): word access out-of-range/unaligned counts as a mismatch;
//! vanilla (`modded_main=false`) the first mismatch in sorted site
//! order is a hard [`PatchError::VanillaMismatch`] (generation
//! stops, exactly the assert-stop in tools/gen.py); modded the site
//! is skipped with the failing check's reason (the Python
//! assert-message: hex actual word, or `AssertionError` for the
//! messageless page-sum assert, or the `struct.error` text for an
//! out-of-range read), then every other member of its group is
//! skipped with `another instruction of its group is changed`.

use std::collections::BTreeMap;

use super::patch_table::{PatchKind, PatchSite, PatchVersion, PATCH_VERSIONS};
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPatch {
    pub kind: PatchKind,
    pub py_name: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchSet {
    pub applied: BTreeMap<u64, ResolvedPatch>,
    pub skipped: Vec<(u64, &'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchError {
    VanillaMismatch { addr: u64, py_name: &'static str, expected: String, actual: String },
    UnknownVersion { build_id: String },
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchError::VanillaMismatch { addr, py_name, expected, actual } => {
                write!(f, "PatchError: vanilla mismatch at {addr:#x} ({py_name}): expected {expected}, actual {actual}")
            }
            // Mirrors tools/game_addresses.py UnknownGameVersion
            // text (via tools/gen.py:691-692's `{name}: {e}` stop):
            // supported list from the committed table versions,
            // labels derived from keys (v1_0_0 -> 1.0.0, as in
            // versions.h), build IDs truncated to 16 hex digits.
            PatchError::UnknownVersion { build_id } => {
                let want = build_id.to_ascii_uppercase();
                let shown = if want.is_empty() { "missing" } else { &want[..want.len().min(16)] };
                let supported: Vec<String> = PATCH_VERSIONS
                    .iter()
                    .map(|v| {
                        let label = v.key.strip_prefix('v').unwrap_or(v.key).replace('_', ".");
                        format!("{} ({})", label, &v.build_id[..16])
                    })
                    .collect();
                write!(
                    f,
                    "These game files are an unsupported version of the game \
                     (main build ID {shown}). Supported: {}.",
                    supported.join(", ")
                )
            }
        }
    }
}

impl std::error::Error for PatchError {}

/// Version whose build ID matches `build_id` (exact, as in the
/// generated table), if any.
pub fn version_for_build_id(build_id: &str) -> Option<&'static PatchVersion> {
    PATCH_VERSIONS.iter().find(|v| v.build_id == build_id)
}

// ---------------------------------------------------------------------
// Word verification (transcribed from the asserts in
// tools/patches.py, neighbors included).

struct Fail {
    expected: String,
    actual: String,
    /// The modded-mode skip reason: Python's `resolve()` uses
    /// `str(assertion) or type name`, and for out-of-range reads the
    /// `struct.error` text.
    why: String,
}

fn word_at(words: &[u32], base: u64, addr: u64) -> Option<u32> {
    if addr < base || !(addr - base).is_multiple_of(4) {
        return None;
    }
    words.get(((addr - base) / 4) as usize).copied()
}

/// CPython `struct.unpack_from('<I', buf, off)` error text for an
/// out-of-range word read over the `4 * words.len()` byte buffer
/// (offset relative to `base`), so modded skip reasons match
/// `patches.resolve()` byte-for-byte.
fn oob_message(words: &[u32], base: u64, addr: u64) -> String {
    let buf_len = (words.len() * 4) as i128;
    let off = addr as i128 - base as i128;
    if off < 0 {
        format!("offset {off} out of range for {buf_len}-byte buffer")
    } else if off % 4 != 0 {
        // Unaligned counts as a mismatch in the word-indexed
        // convention (locked semantics); Python would read bytes.
        format!("offset {off} out of range for {buf_len}-byte buffer")
    } else {
        format!(
            "unpack_from requires a buffer of at least {} bytes for unpacking 4 bytes at offset {off} (actual buffer size is {buf_len})",
            off + 4
        )
    }
}

fn oob_fail(words: &[u32], base: u64, addr: u64, expected: &str) -> Fail {
    let msg = oob_message(words, base, addr);
    Fail { expected: expected.to_string(), actual: msg.clone(), why: msg }
}

/// `assert w == expected, hex(w)` (or the neighbor form).
fn expect_word(words: &[u32], base: u64, addr: u64, expected: u32) -> Result<u32, Fail> {
    match word_at(words, base, addr) {
        Some(w) if w == expected => Ok(w),
        Some(w) => Err(Fail { expected: format!("{expected:#x}"), actual: format!("{w:#x}"), why: format!("{w:#x}") }),
        None => Err(oob_fail(words, base, addr, &format!("{expected:#x}"))),
    }
}

/// `_x8_page` (tools/patches.py:32-36) plus the caller's sum assert:
/// `(adrp & 0x9f00001f) == 0x90000008` at `adrp_addr`, then
/// adrp-page + `addend` == `target`. The sum assert has no Python
/// message, so its modded reason is `AssertionError`.
fn x8_page_check(words: &[u32], base: u64, adrp_addr: u64, addend: u64, target: u64) -> Result<(), Fail> {
    let adrp = match word_at(words, base, adrp_addr) {
        Some(w) => w,
        None => return Err(oob_fail(words, base, adrp_addr, "0x90000008")),
    };
    if adrp & 0x9F00_001F != 0x9000_0008 {
        return Err(Fail {
            expected: "0x90000008".to_string(),
            actual: format!("{adrp:#x}"),
            why: format!("{adrp:#x}"),
        });
    }
    // Mirror _x8_page exactly (tools/patches.py:35-36): the <<12
    // shift happens BEFORE the sign test on bit 32.
    let off = ((((adrp >> 5 & 0x7_FFFF) << 2) | ((adrp >> 29) & 3)) as u64) << 12;
    let signed_off: i128 = if off & (1 << 32) != 0 { off as i128 - (1 << 33) } else { off as i128 };
    let page = (adrp_addr & !0xFFF) as i128 + signed_off;
    let sum = page + addend as i128;
    if sum != target as i128 {
        Err(Fail { expected: format!("{target:#x}"), actual: format!("{sum:#x}"), why: "AssertionError".to_string() })
    } else {
        Ok(())
    }
}

/// Per-kind checks, mirroring each Python patch fn's asserts in
/// order, neighbors included (tools/patches.py).
fn check_site(words: &[u32], base: u64, version: &PatchVersion, site: &PatchSite) -> Result<(), Fail> {
    let a = site.addr;
    match site.kind {
        PatchKind::FrameAvg => {
            expect_word(words, base, a, 0x1E21_1800)?;
        }
        PatchKind::FrameTimestep => {
            expect_word(words, base, a, 0xBD0D_3900)?;
            x8_page_check(words, base, a - 0x10, 0xD38, version.frame_timestep)?;
        }
        PatchKind::FramePeriod => {
            expect_word(words, base, a, 0xBD0D_3D01)?;
            x8_page_check(words, base, a - 0x8, 0xD3C, version.frame_timestep + 4)?;
        }
        PatchKind::G3dCullAspect => {
            expect_word(words, base, a, 0xBD41_C50A)?;
        }
        PatchKind::ActorCullAspect => {
            expect_word(words, base, a, 0x1E22_182A)?;
        }
        PatchKind::SoundListFirst { node, sent } => {
            let expected = 0x9A80_0000u32 | ((sent as u32) << 5) | node as u32;
            let w = match word_at(words, base, a) {
                Some(w) => w,
                None => return Err(oob_fail(words, base, a, &format!("{expected:#x}"))),
            };
            if w & !(31u32 << 16) != expected {
                return Err(Fail {
                    expected: format!("{expected:#x}"),
                    actual: format!("{w:#x}"),
                    why: format!("{w:#x}"),
                });
            }
        }
        PatchKind::SoundListNext { node, sent } => {
            expect_word(words, base, a, 0xF940_1400 | ((node as u32) << 5) | node as u32)?;
            expect_word(words, base, a + 4, 0xEB00_001F | ((sent as u32) << 16) | ((node as u32) << 5))?;
        }
        PatchKind::NpcSoundInfoAppend => {
            expect_word(words, base, a, 0xF942_1A6A)?;
            expect_word(words, base, a - 0x24, 0xA901_7BFD)?;
        }
        PatchKind::SoundPlayerVolumeApply => {
            expect_word(words, base, a, 0xBD00_5100)?;
            expect_word(words, base, a - 8, 0x1E21_4800)?;
        }
        PatchKind::SoundPlayerVolumeLoad => {
            expect_word(words, base, a, 0xBD40_5101)?;
            expect_word(words, base, a - 8, 0xF940_1008)?;
        }
        PatchKind::BattleBgmLevel => {
            expect_word(words, base, a, 0xB942_2A60)?;
        }
        PatchKind::SsInvincible => {
            expect_word(words, base, a, 0xD105_83FF)?;
        }
        PatchKind::SsMoveSpeed => {
            expect_word(words, base, a, 0x1E2E_100F)?;
        }
        PatchKind::SsRunSpeed => {
            expect_word(words, base, a, 0x1E2E_1000)?;
        }
        PatchKind::SsBeetleTime => {
            expect_word(words, base, a, 0x4B09_0108)?;
        }
        PatchKind::SsHitRange => {
            expect_word(words, base, a, 0x1E2E_1001)?;
        }
        PatchKind::SsGameSpeed => {
            expect_word(words, base, a, 0x1E2C_1000)?;
        }
        PatchKind::Hook { word, .. } => {
            expect_word(words, base, a, word)?;
        }
    }
    Ok(())
}

/// Resolve `version`'s patch sites against `words` (guest `base` =
/// text lo), mirroring `tools/patches.py:302-321` `resolve()` with
/// the locked vanilla/modded split (see module docs). Sites are in
/// sorted order; the first vanilla mismatch stops with
/// [`PatchError::VanillaMismatch`].
pub fn resolve_patches(
    words: &[u32],
    base: u64,
    version: &PatchVersion,
    modded_main: bool,
) -> Result<PatchSet, PatchError> {
    let mut bad: BTreeMap<u64, (&'static str, String)> = BTreeMap::new();
    for site in version.sites {
        if let Err(fail) = check_site(words, base, version, site) {
            if !modded_main {
                return Err(PatchError::VanillaMismatch {
                    addr: site.addr,
                    py_name: site.py_name,
                    expected: fail.expected,
                    actual: fail.actual,
                });
            }
            bad.insert(site.addr, (site.py_name, fail.why));
        }
    }
    for hook in version.hooks {
        if let Err(fail) = expect_word(words, base, hook.addr, hook.word) {
            if !modded_main {
                return Err(PatchError::VanillaMismatch {
                    addr: hook.addr,
                    py_name: hook.py_name,
                    expected: fail.expected,
                    actual: fail.actual,
                });
            }
            bad.insert(hook.addr, (hook.py_name, fail.why));
        }
    }
    if modded_main {
        let by_addr: BTreeMap<u64, &PatchSite> = version.sites.iter().map(|s| (s.addr, s)).collect();

        for group in version.groups {
            if group.iter().any(|a| bad.contains_key(a)) {
                for a in *group {
                    if let Some(site) = by_addr.get(a) {
                        bad.entry(*a)
                            .or_insert((site.py_name, "another instruction of its group is changed".to_string()));
                    }
                }
            }
        }
    }
    let mut applied: BTreeMap<u64, ResolvedPatch> = version
        .sites
        .iter()
        .filter(|s| !bad.contains_key(&s.addr))
        .map(|s| (s.addr, ResolvedPatch { kind: s.kind, py_name: s.py_name }))
        .collect();
    for hook in version.hooks {
        if !bad.contains_key(&hook.addr) {
            applied.insert(
                hook.addr,
                ResolvedPatch {
                    kind: PatchKind::Hook { word: hook.word, targets: hook.targets },
                    py_name: hook.py_name,
                },
            );
        }
    }

    let skipped: Vec<(u64, &'static str, String)> = bad.into_iter().map(|(a, (n, w))| (a, n, w)).collect();
    Ok(PatchSet { applied, skipped })
}

// ---------------------------------------------------------------------
// MIR lowering of each patch's C snippet (the C text in
// tools/patches.py per kind), as MIR sequences ending in the
// fallthrough to the next guest instruction. Float helpers take
// plain F32 args (no CpuPtr); the LLVM writer bitcasts the i64 SSA
// value (trunc to i32 + bitcast). The two guest `fdiv` sites and
// the volume-load multiply compute their float operand with the
// same `ffi_fp_op_s` shim call the ordinary FP lowering emits
// (sem always lowers FP through the shim, design §5.4) before
// handing the lane to the patch helper.

/// FOP_DIV / FOP_MUL (runtime/simd.h enum order).
const FOP_DIV: i64 = 5;
const FOP_MUL: i64 = 2;

/// Synthetic blocks to materialize after the function's real
/// blocks (producer ids are allocated in block order, so synth
/// instrs must be emitted last). Guest addresses are < 2^39, so
/// `pc | (1 << 63)` never collides; offsets +0/+1 are the
/// invincible ret/fall blocks, +1/+2 the hit-range taken/fall
/// stores (a pc carries at most one patch kind, and guest patch
/// addresses differ by >= 4, so the offset namespaces stay
/// distinct).
#[derive(Debug, Clone, Copy)]
pub(crate) enum SynthReq {
    /// SsInvincible pair: synthetic `Ret` block at `pc | (1 << 63)`
    /// (taken) and a fall block at +1 that executes `sp -= 0x160`
    /// then falls through to `pc + 4`. The decrement lives in its
    /// own block, reached only by the patch's fallthrough edge —
    /// a direct branch to `pc + 4` must not execute it.
    Invincible(u64),
    /// Two store blocks for SsHitRange: taken stores v2, fall
    /// stores v1, both fall through to `next`.
    HitRange { addr: u64, next: u64 },
    /// One hook site: body block (idx 0, the site's own instruction) and check blocks (idx 1..).
    Hook { addr: u64, h: Value, targets: &'static [u64] },
}

pub(crate) fn synth_ret_addr(pc: u64) -> u64 {
    pc | (1u64 << 63)
}

fn synth_inv_fall_addr(pc: u64) -> u64 {
    synth_ret_addr(pc).wrapping_add(1)
}

fn synth_hit_taken_addr(pc: u64) -> u64 {
    synth_ret_addr(pc).wrapping_add(1)
}

fn synth_hit_fall_addr(pc: u64) -> u64 {
    synth_ret_addr(pc).wrapping_add(2)
}

fn synth_hook_addr(pc: u64, idx: u64) -> u64 {
    synth_ret_addr(pc).wrapping_add(idx)
}

impl Lowerer<'_> {
    fn pic(&mut self, v: i64) -> Value {
        self.const_w(v as u64, 4)
    }

    fn pcall(&mut self, symbol: &str, args: Vec<Value>) -> Value {
        self.def(Instr::CallHelper { symbol: symbol.to_string(), args })
    }

    /// `ffi_fp_op_s(op, d, n, m)`: c->v[d] = c->v[n] op c->v[m]
    /// (scalar lane 0), the shim form of a guest FP op.
    fn ffi_fp_op_s(&mut self, op: i64, d: u8, n: u8, m: u8) {
        let args = vec![self.pic(op), self.pic(d as i64), self.pic(n as i64), self.pic(m as i64)];
        self.pcall("ffi_fp_op_s", args);
    }

    /// Low float lane of a V register (the C `memcpy(&f, &c->v[r], 4)`).
    fn load_lane_f(&mut self, reg: u8) -> Value {
        self.def(Instr::LoadLane { reg, offset: 0, width: 4 })
    }

    /// `c->v[reg] = 0; memcpy(&c->v[reg], &f, 4)`: StoreV of the
    /// zero-extended float bits (the writer zero-extends to i128).
    fn store_v_f(&mut self, reg: u8, val: Value) {
        self.push(Instr::StoreV(reg, val));
    }

    fn add_off(&mut self, base: Value, off: u64) -> Value {
        let c = self.const_(off);
        self.binop(BinKind::Add, 8, base, c)
    }

    fn mem_load(&mut self, width: u8, addr: Value) -> Value {
        self.def(Instr::MemLoad { width, addr })
    }

    /// Lower one applied patch at guest `addr`. Returns
    /// `Some(terminator)` for the two conditional patches
    /// (SsInvincible / SsHitRange, whose pc must branch), `None`
    /// for straight-line patches (fall through to the next guest
    /// instruction, which the caller continues with).
    pub(crate) fn lower_patch(&mut self, kind: PatchKind, addr: u64) -> Result<Option<Terminator>, Unsupported> {
        match kind {
            PatchKind::FrameAvg => {
                // fdiv s0, s0, s1 -> rt_frame_interval_avg(n / d), s0 = f
                self.ffi_fp_op_s(FOP_DIV, 0, 0, 1);
                let o = self.load_lane_f(0);
                let f = self.pcall("rt_frame_interval_avg", vec![o]);
                self.store_v_f(0, f);
            }
            PatchKind::FrameTimestep => {
                let o = self.load_lane_f(0);
                let f = self.pcall("rt_frame_timestep", vec![o]);
                self.store_v_f(0, f);
                let x8 = self.operand(8, false);
                let ea = self.add_off(x8, 0xD38);
                self.push(Instr::MemStore { width: 4, addr: ea, val: f });
            }
            PatchKind::FramePeriod => {
                let o = self.load_lane_f(1);
                let f = self.pcall("rt_frame_period", vec![o]);
                self.store_v_f(1, f);
                let x8 = self.operand(8, false);
                let ea = self.add_off(x8, 0xD3C);
                self.push(Instr::MemStore { width: 4, addr: ea, val: f });
            }
            PatchKind::G3dCullAspect => {
                let x8 = self.operand(8, false);
                let ea = self.add_off(x8, 0x1C4);
                let o = self.mem_load(4, ea);
                let f = self.pcall("rt_g3d_cull_aspect", vec![o]);
                self.store_v_f(10, f);
            }
            PatchKind::ActorCullAspect => {
                // fdiv s10, s1, s2 -> rt_actor_cull_aspect(n / d), s10 = f
                self.ffi_fp_op_s(FOP_DIV, 10, 1, 2);
                let o = self.load_lane_f(10);
                let f = self.pcall("rt_actor_cull_aspect", vec![o]);
                self.store_v_f(10, f);
            }
            PatchKind::SoundListFirst { node, sent } => {
                let w = self.word_at(addr)?;
                let head = ((w >> 16) & 31) as u8;
                let hv = self.operand(head, false);
                let sv = self.operand(sent, false);
                let r = self.pcall("rt_sound_list_first", vec![hv, sv]);
                self.set_reg(node, false, r);
            }
            PatchKind::SoundListNext { node, sent } => {
                let nv = self.operand(node, false);
                let sv = self.operand(sent, false);
                let r = self.pcall("rt_sound_list_next", vec![nv, sv]);
                self.set_reg(node, false, r);
            }
            PatchKind::NpcSoundInfoAppend => {
                let x19 = self.operand(19, false);
                let ea = self.add_off(x19, 0x430);
                let v = self.mem_load(8, ea);
                let sp = self.operand(31, true);
                let ea_lr = self.add_off(sp, 0x18);
                let lr = self.mem_load(8, ea_lr);
                self.set_reg(10, false, v);
                let node_arg = self.add_off(x19, 0x428);
                self.pcall("rt_sound_info_append_check", vec![node_arg, v, lr]);
            }
            PatchKind::SoundPlayerVolumeApply => {
                let val = self.load_lane_f(0);
                let x8 = self.operand(8, false);
                let ea = self.add_off(x8, 0x50);
                self.push(Instr::MemStore { width: 4, addr: ea, val });
                self.pcall("rt_sound_player_seen", vec![x8]);
            }
            PatchKind::SoundPlayerVolumeLoad => {
                // f = mem[x8+0x50]; f *= rt_sound_player_gain(x8); s1 = f.
                // The multiply goes through ffi_fp_op_s on the
                // destination lane (v1 is fully overwritten by the
                // patch anyway); v30 is saved/restored around its
                // use as the gain operand register.
                let x8 = self.operand(8, false);
                let ea = self.add_off(x8, 0x50);
                let fbits = self.mem_load(4, ea);
                let saved30 = self.def(Instr::LoadV(30));
                self.push(Instr::StoreV(1, fbits));
                let gain = self.pcall("rt_sound_player_gain", vec![x8]);
                self.push(Instr::StoreV(30, gain));
                self.ffi_fp_op_s(FOP_MUL, 1, 1, 30);
                let result = self.load_lane_f(1);
                self.push(Instr::StoreV(30, saved30));
                self.store_v_f(1, result);
            }
            PatchKind::BattleBgmLevel => {
                let x19 = self.operand(19, false);
                let ea = self.add_off(x19, 0x228);
                let v = self.mem_load(4, ea);
                let r = self.pcall("rt_battle_music_level", vec![v, x19]);
                self.set_reg(0, false, r);
            }
            PatchKind::SsInvincible => {
                // if (rt_ss_invincible()) return; sp -= 0x160;
                // Both edges go to synth blocks: the taken return
                // leaves sp untouched, and the sp decrement runs
                // only on this patch's own fallthrough edge (a
                // direct branch to pc+4 bypasses it).
                let pred = self.pcall("rt_ss_invincible", vec![]);
                self.synth_reqs.push(SynthReq::Invincible(addr));
                return Ok(Some(Terminator::CondBranchVal(pred, synth_ret_addr(addr), synth_inv_fall_addr(addr))));
            }
            PatchKind::SsMoveSpeed => {
                let f = self.pcall("rt_ss_move_speed", vec![]);
                self.store_v_f(15, f);
            }
            PatchKind::SsRunSpeed => {
                let f = self.pcall("rt_ss_run_speed", vec![]);
                self.store_v_f(0, f);
            }
            PatchKind::SsBeetleTime => {
                // x8 = rt ? 0x360 : (u32)x8 - (u32)x9, via a
                // 0/~0 mask from (0 < pred) so the block stays
                // straight-line (no NZCV touch).
                let pred = self.pcall("rt_ss_beetle", vec![]);
                let x8v = self.operand(8, false);
                let x9v = self.operand(9, false);
                let sub = self.binop(BinKind::Sub, 4, x8v, x9v);
                let zero = self.const_(0);
                let nz = self.binop(BinKind::Ult, 8, zero, pred);
                let mask = self.unop(UnKind::Neg, 8, nz);
                let c360 = self.const_(0x360);
                let taken = self.binop(BinKind::And, 8, c360, mask);
                let nmask = self.unop(UnKind::Not, 8, mask);
                let alt = self.binop(BinKind::And, 8, sub, nmask);
                let r = self.binop(BinKind::Or, 8, taken, alt);
                self.set_reg(8, false, r);
            }
            PatchKind::SsHitRange => {
                // if (rt_ss_hit_range()) { s2 = 1.0 } else { s1 = 1.0 }
                // (each zeroed first). A conditional store to two
                // different registers needs the branch: synth store
                // blocks, each falling through to the next insn.
                let pred = self.pcall("rt_ss_hit_range", vec![]);
                self.synth_reqs.push(SynthReq::HitRange { addr, next: addr.wrapping_add(4) });
                return Ok(Some(Terminator::CondBranchVal(
                    pred,
                    synth_hit_taken_addr(addr),
                    synth_hit_fall_addr(addr),
                )));
            }
            PatchKind::SsGameSpeed => {
                let f = self.pcall("rt_ss_game_speed", vec![]);
                self.store_v_f(0, f);
            }
            PatchKind::Hook { targets, .. } => {
                let a = self.const_(addr);
                let h = self.pcall("rt_hook", vec![a]);
                let zero = self.const_(0);
                let nz = self.binop(BinKind::Ult, 8, zero, h);
                self.synth_reqs.push(SynthReq::Hook { addr, h, targets });
                return Ok(Some(Terminator::CondBranchVal(nz, synth_hook_addr(addr, 1), synth_hook_addr(addr, 0))));
            }
        }
        Ok(None)
    }

    /// Materialize one pending synthetic block set (called after
    /// all real blocks, so producer ids continue in block order).
    pub(crate) fn emit_synth(&mut self, req: SynthReq) -> Result<Vec<MirBlock>, Unsupported> {
        match req {
            SynthReq::Invincible(pc) => {
                let ret = MirBlock { addr: synth_ret_addr(pc), instrs: Vec::new(), terminator: Terminator::Ret };
                // Fall block: sp -= 0x160, then fall through to
                // the next guest instruction.
                self.instrs.clear();
                let sp = self.operand(31, true);
                let c = self.const_(0x160);
                let r = self.binop(BinKind::Sub, 8, sp, c);
                self.set_reg(31, true, r);
                let fall = MirBlock {
                    addr: synth_inv_fall_addr(pc),
                    instrs: std::mem::take(&mut self.instrs),
                    terminator: Terminator::Fallthrough(pc.wrapping_add(4)),
                };
                Ok(vec![ret, fall])
            }
            SynthReq::HitRange { addr, next } => {
                // 1.0f bits; each store zeroes the register first
                // (StoreV of the zero-extended i32 bits).
                self.instrs.clear();
                let one_taken = self.const_w(0x3F80_0000, 4);
                self.push(Instr::StoreV(2, one_taken));
                let taken = MirBlock {
                    addr: synth_hit_taken_addr(addr),
                    instrs: std::mem::take(&mut self.instrs),
                    terminator: Terminator::Fallthrough(next),
                };
                let one_fall = self.const_w(0x3F80_0000, 4);
                self.push(Instr::StoreV(1, one_fall));
                let fall = MirBlock {
                    addr: synth_hit_fall_addr(addr),
                    instrs: std::mem::take(&mut self.instrs),
                    terminator: Terminator::Fallthrough(next),
                };
                Ok(vec![taken, fall])
            }
            SynthReq::Hook { addr, h, targets } => {
                let mut blocks = Vec::new();
                // idx 0: the site's own instruction (h == 0 path)
                self.instrs.clear();
                let word = self.word_at(addr)?;
                let d = skyward_a64::decode(word, addr)?;
                let term = match self.lower_insn(&d)? {
                    Some(t) => t,
                    None => self.fallthrough_term(addr.wrapping_add(4)),
                };
                blocks.push(MirBlock {
                    addr: synth_hook_addr(addr, 0),
                    instrs: std::mem::take(&mut self.instrs),
                    terminator: term,
                });
                let next = addr.wrapping_add(4);
                let n = targets.len() as u64;
                for j in 1..=n + 1 {
                    self.instrs.clear();
                    let kj = self.const_(j);
                    let d = self.binop(BinKind::Sub, 8, h, kj);
                    let zero = self.const_(0);
                    let ne = self.binop(BinKind::Ult, 8, zero, d);
                    let next_check = if j < n + 1 { synth_hook_addr(addr, j + 1) } else { next };
                    let outcome = if j == 1 { next } else { targets[(j - 2) as usize] };
                    blocks.push(MirBlock {
                        addr: synth_hook_addr(addr, j),
                        instrs: std::mem::take(&mut self.instrs),
                        terminator: Terminator::CondBranchVal(ne, next_check, outcome),
                    });
                }
                Ok(blocks)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch_table::{PatchKind, PatchSite, PatchVersion, PATCH_VERSIONS};
    use skyward_cfg::CfgFunction;
    use skyward_mir::{Instr, MirBlock, MirFunction, Terminator, REG_SP};
    use std::collections::{BTreeMap, BTreeSet};

    const NOP: u32 = 0xD503_201F;
    const RET: u32 = 0xD65F_03C0;

    /// ADRP word at `pc` naming `target_page` in x8, inverse of
    /// `_x8_page` (tools/patches.py:32-36).
    fn adrp_word(pc: u64, target_page: u64) -> u32 {
        let delta = target_page as i128 - (pc & !0xFFF) as i128;
        assert_eq!(delta % 4096, 0);
        let imm21 = (delta / 4096) as i64;
        assert!((-(1 << 20)..(1 << 20)).contains(&imm21));
        let imm = imm21 as u32 & 0x1F_FFFF;
        0x9000_0008 | ((imm & 3) << 29) | (((imm >> 2) & 0x7_FFFF) << 5)
    }

    fn expected_word(site: &PatchSite) -> u32 {
        match site.kind {
            PatchKind::FrameAvg => 0x1E21_1800,
            PatchKind::FrameTimestep => 0xBD0D_3900,
            PatchKind::FramePeriod => 0xBD0D_3D01,
            PatchKind::G3dCullAspect => 0xBD41_C50A,
            PatchKind::ActorCullAspect => 0x1E22_182A,
            PatchKind::SoundListFirst { node, sent } => 0x9A80_0000 | ((sent as u32) << 5) | node as u32 | (19 << 16),
            PatchKind::SoundListNext { node, sent: _ } => 0xF940_1400 | ((node as u32) << 5) | node as u32,
            PatchKind::NpcSoundInfoAppend => 0xF942_1A6A,
            PatchKind::SoundPlayerVolumeApply => 0xBD00_5100,
            PatchKind::SoundPlayerVolumeLoad => 0xBD40_5101,
            PatchKind::BattleBgmLevel => 0xB942_2A60,
            PatchKind::SsInvincible => 0xD105_83FF,
            PatchKind::SsMoveSpeed => 0x1E2E_100F,
            PatchKind::SsRunSpeed => 0x1E2E_1000,
            PatchKind::SsBeetleTime => 0x4B09_0108,
            PatchKind::SsHitRange => 0x1E2E_1001,
            PatchKind::SsGameSpeed => 0x1E2C_1000,
            PatchKind::Hook { word, .. } => word,
        }
    }

    fn put(words: &mut [u32], base: u64, addr: u64, w: u32) {
        words[((addr - base) / 4) as usize] = w;
    }

    /// Synthetic words covering every site (+ neighbors) of
    /// `version`, transcribed from the asserts in tools/patches.py.
    fn synthetic_words(version: &PatchVersion) -> (u64, Vec<u32>) {
        let min_site = version.sites.iter().map(|s| s.addr).chain(version.hooks.iter().map(|h| h.addr)).min().unwrap();
        let max_site = version.sites.iter().map(|s| s.addr).chain(version.hooks.iter().map(|h| h.addr)).max().unwrap();
        let base = min_site - 0x100;
        let n = ((max_site + 8 - base) / 4) as usize;
        let mut words = vec![NOP; n];
        for site in version.sites {
            let a = site.addr;
            put(&mut words, base, a, expected_word(site));
            match site.kind {
                PatchKind::FrameTimestep => {
                    put(&mut words, base, a - 0x10, adrp_word(a - 0x10, version.frame_timestep & !0xFFF));
                }
                PatchKind::FramePeriod => {
                    put(&mut words, base, a - 0x8, adrp_word(a - 0x8, (version.frame_timestep + 4) & !0xFFF));
                }
                PatchKind::SoundListNext { node, sent } => {
                    put(&mut words, base, a + 4, 0xEB00_001F | ((sent as u32) << 16) | ((node as u32) << 5));
                }
                PatchKind::NpcSoundInfoAppend => {
                    put(&mut words, base, a - 0x24, 0xA901_7BFD);
                }
                PatchKind::SoundPlayerVolumeApply => {
                    put(&mut words, base, a - 8, 0x1E21_4800);
                }
                PatchKind::SoundPlayerVolumeLoad => {
                    put(&mut words, base, a - 8, 0xF940_1008);
                }
                _ => {}
            }
        }
        for hook in version.hooks {
            put(&mut words, base, hook.addr, hook.word);
        }
        (base, words)
    }

    fn site(version: &PatchVersion, kind: &str) -> u64 {
        version
            .sites
            .iter()
            .find(|s| format!("{:?}", s.kind).starts_with(kind))
            .unwrap_or_else(|| panic!("no site {kind}"))
            .addr
    }

    #[test]
    fn all_apply_both_versions() {
        for version in PATCH_VERSIONS {
            let (base, words) = synthetic_words(version);
            for modded in [false, true] {
                let set = resolve_patches(&words, base, version, modded)
                    .unwrap_or_else(|e| panic!("{} modded={modded}: {e}", version.key));
                assert_eq!(
                    set.applied.len(),
                    version.sites.len() + version.hooks.len(),
                    "{} modded={modded}",
                    version.key
                );
                assert!(set.skipped.is_empty(), "{} modded={modded}: {:?}", version.key, set.skipped);
                for s in version.sites {
                    assert_eq!(
                        set.applied.get(&s.addr),
                        Some(&ResolvedPatch { kind: s.kind, py_name: s.py_name }),
                        "{} site {:#x}",
                        version.key,
                        s.addr
                    );
                }
            }
        }
    }

    #[test]
    fn frame_page_negative_delta_accepts_correct_rejects_wrong_page() {
        // _x8_page sign extension (tools/patches.py:35-36): the
        // <<12 shift precedes the bit-32 sign test, so a target
        // page BELOW the adrp pc (negative delta) resolves.
        let a = 0x7000002000u64;
        static SITE: PatchSite =
            PatchSite { addr: 0x7000002000, kind: PatchKind::FrameTimestep, py_name: "_frame_timestep" };
        let version = PatchVersion {
            key: "test-neg-delta",
            build_id: "",
            frame_timestep: 0x7000000d38,
            sites: std::slice::from_ref(&SITE),
            hooks: &[],
            groups: &[],
        };
        let base = a - 0x10;
        let mut words = vec![NOP; 8];
        put(&mut words, base, a, 0xBD0D_3900);
        // adrp page 0x7000000000 is one page below pc page
        // 0x7000001000 (adrp at a-0x10): imm21 = -1.
        put(&mut words, base, a - 0x10, adrp_word(a - 0x10, 0x7000000000));
        let set = resolve_patches(&words, base, &version, false).unwrap();
        assert!(set.applied.contains_key(&a), "negative-delta page must apply");

        // Wrong page (one page above the target): vanilla hard
        // error with the target as expected; modded reason is the
        // messageless Python assert name.
        put(&mut words, base, a - 0x10, adrp_word(a - 0x10, 0x7000001000));
        match resolve_patches(&words, base, &version, false) {
            Err(PatchError::VanillaMismatch { addr, expected, .. }) => {
                assert_eq!(addr, a);
                assert_eq!(expected, "0x7000000d38");
            }
            other => panic!("expected VanillaMismatch, got {other:?}"),
        }
        let set = resolve_patches(&words, base, &version, true).unwrap();
        assert_eq!(set.skipped.len(), 1);
        assert_eq!(set.skipped[0], (a, "_frame_timestep", "AssertionError".to_string()));
    }

    #[test]
    fn mutated_volume_load_group_skips_modded_hard_errors_vanilla() {
        for version in PATCH_VERSIONS {
            let (base, mut words) = synthetic_words(version);
            let load = site(version, "SoundPlayerVolumeLoad");
            let apply = site(version, "SoundPlayerVolumeApply");
            let bgm = site(version, "BattleBgmLevel");
            put(&mut words, base, load, NOP);

            let set = resolve_patches(&words, base, version, true).unwrap();
            assert!(!set.applied.contains_key(&load), "{} load applied", version.key);
            assert!(!set.applied.contains_key(&apply), "{} apply applied", version.key);
            assert!(set.applied.contains_key(&bgm), "{} bgm missing", version.key);
            let reasons: BTreeMap<u64, String> = set.skipped.iter().map(|(a, _n, w)| (*a, w.clone())).collect();
            assert_eq!(set.skipped.len(), 2, "{} {:?}", version.key, set.skipped);
            assert!(reasons[&load].contains("0xd503201f"), "{} load why {:?}", version.key, reasons[&load]);
            assert_eq!(reasons[&apply], "another instruction of its group is changed", "{} apply why", version.key);
            assert!(
                set.skipped.iter().all(|(_, n, _)| n.contains("sound_player_volume")),
                "{} skipped names {:?}",
                version.key,
                set.skipped
            );

            let err = resolve_patches(&words, base, version, false).unwrap_err();
            match err {
                PatchError::VanillaMismatch { addr, py_name, expected, actual } => {
                    assert_eq!(addr, load, "{} vanilla err addr", version.key);
                    assert_eq!(py_name, "_sound_player_volume_load");
                    assert!(expected.contains("0xbd405101"), "{} expected {expected}", version.key);
                    assert!(actual.contains("0xd503201f"), "{} actual {actual}", version.key);
                }
                other => panic!("{} expected VanillaMismatch, got {other:?}", version.key),
            }
        }
    }

    #[test]
    fn mutated_bgm_single_skip_modded() {
        for version in PATCH_VERSIONS {
            let (base, mut words) = synthetic_words(version);
            let bgm = site(version, "BattleBgmLevel");
            let load = site(version, "SoundPlayerVolumeLoad");
            put(&mut words, base, bgm, NOP);
            let set = resolve_patches(&words, base, version, true).unwrap();
            assert_eq!(set.skipped.len(), 1, "{} {:?}", version.key, set.skipped);
            assert_eq!(set.skipped[0].0, bgm);
            assert_eq!(set.skipped[0].1, "_battle_bgm_level");
            assert!(set.skipped[0].2.contains("0xd503201f"), "{}", set.skipped[0].2);
            assert!(set.applied.contains_key(&load));
            match resolve_patches(&words, base, version, false) {
                Err(PatchError::VanillaMismatch { addr, .. }) => assert_eq!(addr, bgm),
                other => panic!("{} expected VanillaMismatch at bgm, got {other:?}", version.key),
            }
        }
    }

    #[test]
    fn short_words_all_skipped_modded_err_vanilla() {
        for version in PATCH_VERSIONS {
            let (base, words) = synthetic_words(version);
            let short = &words[..4];
            let set = resolve_patches(short, base, version, true).unwrap();
            assert!(set.applied.is_empty(), "{} {:?}", version.key, set.applied.keys().collect::<Vec<_>>());
            assert_eq!(
                set.skipped.len(),
                version.sites.len() + version.hooks.len(),
                "{} {:?}",
                version.key,
                set.skipped
            );
            assert!(
                set.skipped[0].2.contains("unpack_from requires"),
                "{} short why {:?}",
                version.key,
                set.skipped[0].2
            );
            let first = version.sites.iter().map(|s| s.addr).min().unwrap();
            match resolve_patches(short, base, version, false) {
                Err(PatchError::VanillaMismatch { addr, .. }) => {
                    assert_eq!(addr, first, "{} vanilla first sorted site", version.key)
                }
                other => panic!("{} expected VanillaMismatch, got {other:?}", version.key),
            }
        }
    }

    fn cfg_fn(entry: u64, blocks: &[(u64, &[u64])]) -> CfgFunction {
        let end = blocks.iter().flat_map(|(_, insns)| insns.iter().copied()).map(|a| a + 4).max().unwrap_or(entry + 4);
        CfgFunction {
            entry,
            end,
            blocks: blocks.iter().map(|(a, i)| (*a, i.to_vec())).collect(),
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::new(),
            jump_tables: Default::default(),
        }
    }

    fn helper_symbols(f: &MirFunction) -> Vec<String> {
        f.blocks
            .iter()
            .flat_map(|b| b.instrs.iter())
            .filter_map(|i| match i {
                Instr::CallHelper { symbol, .. } => Some(symbol.clone()),
                _ => None,
            })
            .collect()
    }

    fn block_at(f: &MirFunction, addr: u64) -> &MirBlock {
        f.blocks.iter().find(|b| b.addr == addr).unwrap_or_else(|| {
            panic!("no block {addr:#x} in {:?}", f.blocks.iter().map(|b| b.addr).collect::<Vec<_>>())
        })
    }

    fn patch_map(kind: PatchKind, addr: u64, py_name: &'static str) -> BTreeMap<u64, ResolvedPatch> {
        BTreeMap::from([(addr, ResolvedPatch { kind, py_name })])
    }

    #[test]
    fn lowers_frame_avg_and_sound_list_first() {
        let version = &PATCH_VERSIONS[0];
        let frame = site(version, "FrameAvg");
        let (base, mut words) = synthetic_words(version);
        put(&mut words, base, frame + 4, NOP);
        put(&mut words, base, frame + 8, RET);
        let cfg = cfg_fn(frame, &[(frame, &[frame, frame + 4, frame + 8])]);
        let set = resolve_patches(&words, base, version, false).unwrap();
        let f = crate::lower_function_patched(&cfg, &words, base, &set.applied).unwrap();
        let syms = helper_symbols(&f);
        assert!(syms.iter().any(|s| s == "rt_frame_interval_avg"), "{syms:?}");
        skyward_mir::verify(&f).unwrap();

        let first = site(version, "SoundListFirst");
        let cfg = cfg_fn(first, &[(first, &[first, first + 4, first + 8])]);
        put(&mut words, base, first + 4, NOP);
        put(&mut words, base, first + 8, RET);
        let set = resolve_patches(&words, base, version, false).unwrap();
        let f = crate::lower_function_patched(&cfg, &words, base, &set.applied).unwrap();
        let syms = helper_symbols(&f);
        assert!(syms.iter().any(|s| s == "rt_sound_list_first"), "{syms:?}");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn patch_mid_block_splits_block() {
        let version = &PATCH_VERSIONS[0];
        let frame = site(version, "FrameAvg");
        let (base, mut words) = synthetic_words(version);
        put(&mut words, base, frame - 4, NOP);
        put(&mut words, base, frame + 4, NOP);
        put(&mut words, base, frame + 8, RET);
        let entry = frame - 4;
        let cfg = cfg_fn(entry, &[(entry, &[entry, frame, frame + 4, frame + 8])]);
        let set = resolve_patches(&words, base, version, false).unwrap();
        let f = crate::lower_function_patched(&cfg, &words, base, &set.applied).unwrap();
        assert_eq!(f.blocks.len(), 2, "split at patch addr");
        assert_eq!(f.blocks[0].addr, entry);
        assert_eq!(f.blocks[1].addr, frame);
        assert_eq!(f.blocks[0].terminator, Terminator::Fallthrough(frame));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn ss_invincible_cond_branches_to_synth_ret_and_subtracts_sp_on_fall() {
        let base = 0x1000u64;
        let words = [0xD105_83FFu32, NOP, RET];
        let cfg = cfg_fn(base, &[(base, &[base, base + 4, base + 8])]);
        let map = patch_map(PatchKind::SsInvincible, base, "_ss_invincible");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        let synth = base | (1u64 << 63);
        let synth_fall = synth.wrapping_add(1);
        match &block_at(&f, base).terminator {
            Terminator::CondBranchVal(_, taken, fall) => {
                assert_eq!(*taken, synth);
                assert_eq!(*fall, synth_fall);
            }
            t => panic!("expected CondBranchVal, got {t:?}"),
        }
        assert_eq!(block_at(&f, synth).terminator, Terminator::Ret);
        // The decrement lives in the fall synth block, not in
        // the pc+4 block (a direct branch there must skip it).
        let fall = block_at(&f, synth_fall);
        assert_eq!(fall.terminator, Terminator::Fallthrough(base + 4));
        let next = block_at(&f, base + 4);
        assert!(
            !next.instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == REG_SP)),
            "pc+4 block must not decrement sp: {:?}",
            next.instrs
        );
        assert!(
            fall.instrs.iter().any(|i| matches!(i, Instr::Const(0x160, 8))),
            "sp decrement const missing: {:?}",
            fall.instrs
        );
        assert!(
            fall.instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == REG_SP)),
            "sp store missing: {:?}",
            fall.instrs
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn ss_invincible_direct_branch_to_next_skips_sp_decrement_block() {
        // b +8 @0x1000 jumps straight to pc+4 of the invincible
        // site at 0x1004: the branch target block must carry no
        // sp decrement (only the patch's own fall synth block does).
        let base = 0x1000u64;
        let inv = base + 4;
        let words = [0x1400_0002u32, 0xD105_83FF, NOP, RET]; // b .+8; sub sp; nop; ret
        let cfg = cfg_fn(base, &[(base, &[base]), (inv, &[inv]), (base + 8, &[base + 8, base + 12])]);
        let map = patch_map(PatchKind::SsInvincible, inv, "_ss_invincible");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        assert_eq!(block_at(&f, base).terminator, Terminator::Branch(base + 8));
        let target = block_at(&f, base + 8);
        assert!(
            !target.instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == REG_SP)),
            "bypass target must not decrement sp: {:?}",
            target.instrs
        );
        // The decrement exists only in the invincible fall synth.
        let synth_fall = (inv | (1u64 << 63)).wrapping_add(1);
        let fall = block_at(&f, synth_fall);
        assert!(
            fall.instrs.iter().any(|i| matches!(i, Instr::StoreReg(r, _) if *r == REG_SP)),
            "fall synth must decrement sp: {:?}",
            fall.instrs
        );
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn ss_hit_range_cond_branches_to_synth_stores() {
        let base = 0x1000u64;
        let words = [0x1E2E_1001u32, NOP, RET];
        let cfg = cfg_fn(base, &[(base, &[base, base + 4, base + 8])]);
        let map = patch_map(PatchKind::SsHitRange, base, "_ss_hit_range");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        let taken = match &block_at(&f, base).terminator {
            Terminator::CondBranchVal(_, t, fl) => {
                assert_ne!(*t, *fl);
                *t
            }
            t => panic!("expected CondBranchVal, got {t:?}"),
        };
        let synth_blocks: Vec<&MirBlock> =
            f.blocks.iter().filter(|b| b.addr != base && b.addr != base + 4 && b.addr != base + 8).collect();
        assert_eq!(synth_blocks.len(), 2, "{:?}", f.blocks.iter().map(|b| b.addr).collect::<Vec<_>>());
        let stores_v2 =
            synth_blocks.iter().filter(|b| b.instrs.iter().any(|i| matches!(i, Instr::StoreV(2, _)))).count();
        let stores_v1 =
            synth_blocks.iter().filter(|b| b.instrs.iter().any(|i| matches!(i, Instr::StoreV(1, _)))).count();
        assert_eq!((stores_v2, stores_v1), (1, 1));
        for b in &synth_blocks {
            assert_eq!(b.terminator, Terminator::Fallthrough(base + 4));
        }
        // Taken side is the v2 store (C: if(rt) v2=1 else v1=1).
        assert!(block_at(&f, taken).instrs.iter().any(|i| matches!(i, Instr::StoreV(2, _))), "taken must store v2");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn ss_beetle_and_volume_load_lower_straightline() {
        let base = 0x1000u64;
        let words = [0x4B09_0108u32, RET];
        let cfg = cfg_fn(base, &[(base, &[base, base + 4])]);
        let map = patch_map(PatchKind::SsBeetleTime, base, "_ss_beetle_time");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        assert!(helper_symbols(&f).iter().any(|s| s == "rt_ss_beetle"));
        assert_eq!(f.blocks.len(), 1);
        skyward_mir::verify(&f).unwrap();

        let words = [0xBD40_5101u32, RET];
        let cfg = cfg_fn(base, &[(base, &[base, base + 4])]);
        let map = patch_map(PatchKind::SoundPlayerVolumeLoad, base, "_sound_player_volume_load");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        assert!(helper_symbols(&f).iter().any(|s| s == "rt_sound_player_gain"), "{:?}", helper_symbols(&f));
        skyward_mir::verify(&f).unwrap();
    }
    #[test]
    fn hook_lowers_rt_hook_and_dispatches_body_target() {
        let base = 0x1000u64;
        let words = [0xF940_0009u32, NOP, NOP, NOP, RET];
        let cfg = cfg_fn(base, &[(base, &[base, base + 4, base + 8, base + 12, base + 16])]);
        let targets: &'static [u64] = Box::leak(Box::new([base + 16]));
        let map = patch_map(PatchKind::Hook { word: 0xF940_0009, targets }, base, "hook");
        let f = crate::lower_function_patched(&cfg, &words, base, &map).unwrap();
        assert!(helper_symbols(&f).iter().any(|s| s == "rt_hook"), "{:?}", helper_symbols(&f));
        assert!(matches!(block_at(&f, base).terminator, Terminator::CondBranchVal(..)));
        let body = block_at(&f, base | (1u64 << 63));
        assert!(body.instrs.iter().any(|i| matches!(i, Instr::MemLoad { .. })), "{:?}", body.instrs);
        assert_eq!(body.terminator, Terminator::Fallthrough(base + 4));
        skyward_mir::verify(&f).unwrap();
    }
}
