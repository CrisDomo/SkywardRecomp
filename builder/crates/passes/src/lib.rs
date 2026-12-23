//! MIR passes v1: constant folding of `BinOp` over `Const` operands
//! and dead `StoreReg` elimination. O0 is the identity. Nothing else.

use std::collections::{BTreeMap, BTreeSet};

use skyward_mir::{eval_binop, Instr, MirFunction, Value, REG_FPSR, REG_NZCV};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptLevel {
    O0,
    O1,
    O2,
}

/// v1 passes, identical at O1 and O2; O0 is the identity:
/// constant-fold `BinOp`s whose operands are `Const`-defined, then
/// eliminate dead `StoreReg`s (overwritten before any read/sync).
pub fn run(f: &mut MirFunction, level: OptLevel) {
    if level == OptLevel::O0 {
        return;
    }
    fold_constants(f);
    eliminate_dead_store_regs(f);
}

fn mask_width(v: u64, width: u8) -> u64 {
    let bits = width as u32 * 8;
    if bits >= 64 {
        v
    } else {
        v & ((1u64 << bits) - 1)
    }
}

/// Map each SSA value defined by a `Const` to its (masked) constant,
/// under implicit producer numbering across blocks in order.
fn const_values(f: &MirFunction) -> BTreeMap<Value, u64> {
    let mut map = BTreeMap::new();
    let mut next: u32 = 0;
    for b in &f.blocks {
        for ins in &b.instrs {
            if let Instr::Const(v, w) = ins {
                map.insert(Value(next), mask_width(*v, *w));
            }
            if ins.is_producer() {
                next += 1;
            }
        }
    }
    map
}

fn fold_constants(f: &mut MirFunction) {
    // Producer-to-producer replacement (BinOp -> Const) keeps the
    // implicit numbering stable; iterate to a fixpoint because a
    // folded result can enable an enclosing BinOp to fold.
    loop {
        let consts = const_values(f);
        let mut changed = false;
        for b in &mut f.blocks {
            for ins in &mut b.instrs {
                if let Instr::BinOp(kind, w, a, bop) = ins {
                    if let (Some(x), Some(y)) = (consts.get(a), consts.get(bop)) {
                        let r = eval_binop(*kind, *w, *x, *y);
                        *ins = Instr::Const(mask_width(r, *w), *w);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn eliminate_dead_store_regs(f: &mut MirFunction) {
    // Every guest slot is live-out at block end, including the
    // Phase-2 Task 9 system slots (34..=38: excl_addr/tpidr/
    // tpidrro/fpcr/fpsr -- e.g. a clrex store must survive).
    let all_regs: BTreeSet<u8> = (0..=REG_FPSR).collect();
    for b in &mut f.blocks {
        // Reverse scan: `needed` holds registers whose stored value
        // is read later in forward order (or by the terminator /
        // successor blocks, conservatively all of them at block end).
        let mut needed = all_regs.clone();
        let mut dead: BTreeSet<usize> = BTreeSet::new();
        for (i, ins) in b.instrs.iter().enumerate().rev() {
            match ins {
                Instr::StoreReg(r, _) => {
                    if needed.contains(r) {
                        needed.remove(r);
                    } else {
                        dead.insert(i);
                    }
                }
                // NZCV is a register like any other for DCE: sem
                // writes it with SetNzcv (StoreReg(REG_NZCV) is the
                // same write in the MIR encoding) and reads it
                // WITHOUT a LoadReg -- GetFlag (adc/sbc carry),
                // Select (ccmp/csel conditions) and Instr::CondBranch
                // all read the packed flags from the register cache.
                // Modeling only the write would delete a live flag
                // store (`adds` feeding `adcs` in one block); the
                // reads below keep it. The CondBranch *terminator*
                // needs no arm: `needed` starts as all registers, so
                // the last flag write before it is always kept.
                // CondBranchVal's predicate is an SSA value (sem
                // builds it from LoadReg/Const/BinOp; the writer
                // never touches NZCV for it) -- its producing
                // GetFlag, when present, is an in-block read above.
                // Task 10 Switch: the terminator reads its value
                // via Terminator::operands() and sem stores that
                // value to REG_PC just before it; block-end
                // `needed` starts as all registers, so the pc
                // store (and the value's producer chain, which
                // DCE never removes) survives — pinned by
                // switch_operand_and_pc_store_survive_dce.
                Instr::SetNzcv(_) => {
                    if needed.contains(&REG_NZCV) {
                        needed.remove(&REG_NZCV);
                    } else {
                        dead.insert(i);
                    }
                }
                Instr::LoadReg(r) => {
                    needed.insert(*r);
                }
                Instr::GetFlag(_) | Instr::Select { .. } | Instr::CondBranch { .. } => {
                    needed.insert(REG_NZCV);
                }
                Instr::CallGuest(_)
                | Instr::CallDispatch
                | Instr::CallHelper { .. }
                | Instr::Branch(_)
                | Instr::Ret => {
                    needed = all_regs.clone();
                }
                _ => {}
            }
        }
        if !dead.is_empty() {
            let mut idx = 0usize;
            b.instrs.retain(|_| {
                let keep = !dead.contains(&idx);
                idx += 1;
                keep
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyward_mir::{BinKind, Instr, MirBlock, Terminator, Value};

    fn add_function() -> MirFunction {
        // v0 = 2; v1 = 3; v2 = v0 + v1; x0 = v2; ret
        MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![
                    Instr::Const(2, 8),
                    Instr::Const(3, 8),
                    Instr::BinOp(BinKind::Add, 8, Value(0), Value(1)),
                    Instr::StoreReg(0, Value(2)),
                ],
                terminator: Terminator::Ret,
            }],
        }
    }

    #[test]
    fn const_folds_add_imm() {
        let mut f = add_function();
        run(&mut f, OptLevel::O2);
        assert_eq!(f.blocks[0].instrs[2], Instr::Const(5, 8), "const operands must fold the BinOp to Const(5)");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn o0_is_identity() {
        let mut f = add_function();
        let before = f.clone();
        run(&mut f, OptLevel::O0);
        assert_eq!(f, before);
    }

    // F1 regression: NZCV stores must survive when a flag reader
    // (GetFlag / Select / Instr::CondBranch) intervenes before the
    // overwriting store. Sem emits SetNzcv for flag writes and
    // GetFlag/Select for flag reads without a LoadReg(NZCV) (adc,
    // ccmp, csel, b.cond sequences); StoreReg(REG_NZCV) is the same
    // register write in MIR encoding. A DCE that only tracks
    // LoadReg reads deletes the first store and the reader then
    // sees the entry flags.
    fn nzcv_sequence(reader: &[Instr]) -> MirFunction {
        // v0 = 1; nzcv = v0; <reader instrs>; vN = 2; nzcv = vN; ret
        let mut instrs = vec![Instr::Const(1, 8), Instr::StoreReg(REG_NZCV, Value(0))];
        let mut next = 1u32;
        for ins in reader {
            if ins.is_producer() {
                next += 1;
            }
            instrs.push(ins.clone());
        }
        instrs.push(Instr::Const(2, 8));
        instrs.push(Instr::StoreReg(REG_NZCV, Value(next)));
        MirFunction { entry: 0x1000, blocks: vec![MirBlock { addr: 0x1000, instrs, terminator: Terminator::Ret }] }
    }

    fn nzcv_stores(f: &MirFunction) -> usize {
        f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::StoreReg(REG_NZCV, _))).count()
    }

    #[test]
    fn nzcv_store_survives_getflag_read() {
        let mut f = nzcv_sequence(&[Instr::GetFlag(0)]);
        run(&mut f, OptLevel::O1);
        assert_eq!(nzcv_stores(&f), 2, "GetFlag reads NZCV: first store is live");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn nzcv_store_survives_select_read() {
        // v1 = x0; v2 = x1; v3 = select(eq, v1, v2) -- cond reads NZCV.
        let mut f =
            nzcv_sequence(&[Instr::LoadReg(0), Instr::LoadReg(1), Instr::Select { cond: 0, a: Value(1), b: Value(2) }]);
        run(&mut f, OptLevel::O1);
        assert_eq!(nzcv_stores(&f), 2, "Select reads NZCV: first store is live");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn nzcv_store_survives_condbranch_read() {
        // v1 = x0; CondBranch(eq, v1) -- cond reads NZCV.
        let mut f = nzcv_sequence(&[Instr::LoadReg(0), Instr::CondBranch { cond: 0, target: Value(1) }]);
        run(&mut f, OptLevel::O1);
        assert_eq!(nzcv_stores(&f), 2, "Instr::CondBranch reads NZCV: first store is live");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn dead_setnzcv_eliminated_but_read_setnzcv_kept() {
        // v0 = 1; nzcv = v0; v1 = 2; nzcv = v1; ret -- first SetNzcv
        // is overwritten before any read: dead.
        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![
                    Instr::Const(1, 8),
                    Instr::SetNzcv(Value(0)),
                    Instr::Const(2, 8),
                    Instr::SetNzcv(Value(1)),
                ],
                terminator: Terminator::Ret,
            }],
        };
        run(&mut f, OptLevel::O1);
        let sets: Vec<&Instr> = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::SetNzcv(_))).collect();
        assert_eq!(sets.len(), 1, "overwritten SetNzcv must be eliminated");
        assert_eq!(sets[0], &Instr::SetNzcv(Value(1)));
        skyward_mir::verify(&f).unwrap();

        // Same shape with a GetFlag read between the flag writes
        // (the `adds`/`adcs` sem shape): both SetNzcv are live.
        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![
                    Instr::Const(1, 8),
                    Instr::SetNzcv(Value(0)),
                    Instr::GetFlag(0),
                    Instr::Const(2, 8),
                    Instr::SetNzcv(Value(2)),
                ],
                terminator: Terminator::Ret,
            }],
        };
        run(&mut f, OptLevel::O1);
        let sets: Vec<&Instr> = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::SetNzcv(_))).collect();
        assert_eq!(sets.len(), 2, "GetFlag-read SetNzcv must be kept");
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn switch_operand_and_pc_store_survive_dce() {
        // Task 10: Switch reads its value through Terminator::
        // operands(); the StoreReg(REG_PC) sem emits before it is
        // the default-dispatch path. Neither may be eliminated.
        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![
                MirBlock {
                    addr: 0x1000,
                    instrs: vec![Instr::LoadReg(9), Instr::StoreReg(skyward_mir::REG_PC, Value(0))],
                    terminator: Terminator::Switch(Value(0), BTreeMap::from([(0x1004, 0x1004)])),
                },
                MirBlock { addr: 0x1004, instrs: vec![], terminator: Terminator::Ret },
            ],
        };
        run(&mut f, OptLevel::O1);
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(skyward_mir::REG_PC, Value(0)))),
            "pc store feeding Switch default must survive: {:?}",
            f.blocks[0].instrs
        );
        assert_eq!(f.blocks[0].terminator.operands(), vec![Value(0)]);
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn dead_store_reg_eliminated() {
        // v0 = x0; x0 = v0; v1 = 9; x0 = v1; ret  -- first store is dead.
        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![
                    Instr::LoadReg(0),
                    Instr::StoreReg(0, Value(0)),
                    Instr::Const(9, 8),
                    Instr::StoreReg(0, Value(1)),
                ],
                terminator: Terminator::Ret,
            }],
        };
        run(&mut f, OptLevel::O1);
        let stores: Vec<&Instr> = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::StoreReg(0, _))).collect();
        assert_eq!(stores.len(), 1, "overwritten store must be eliminated");
        assert_eq!(stores[0], &Instr::StoreReg(0, Value(1)));
        skyward_mir::verify(&f).unwrap();
    }

    #[test]
    fn system_reg_stores_survive_dce() {
        // Phase-2 Task 9: the new system slots (34 excl_addr,
        // 38 fpsr) are ordinary Cpu registers for dead-store
        // purposes: a never-read clrex store is live-out (block-end
        // needed set), and an overwritten fpsr store keeps only the
        // last write.
        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![Instr::Const(u64::MAX, 8), Instr::StoreReg(34, Value(0))],
                terminator: Terminator::Ret,
            }],
        };
        run(&mut f, OptLevel::O1);
        assert!(
            f.blocks[0].instrs.iter().any(|i| matches!(i, Instr::StoreReg(34, Value(0)))),
            "clrex store to excl_addr must survive: {:?}",
            f.blocks[0].instrs
        );
        skyward_mir::verify(&f).unwrap();

        let mut f = MirFunction {
            entry: 0x1000,
            blocks: vec![MirBlock {
                addr: 0x1000,
                instrs: vec![
                    Instr::Const(1, 8),
                    Instr::StoreReg(38, Value(0)),
                    Instr::Const(2, 8),
                    Instr::StoreReg(38, Value(1)),
                ],
                terminator: Terminator::Ret,
            }],
        };
        run(&mut f, OptLevel::O1);
        let stores: Vec<&Instr> = f.blocks[0].instrs.iter().filter(|i| matches!(i, Instr::StoreReg(38, _))).collect();
        assert_eq!(stores.len(), 1, "overwritten fpsr store must be eliminated");
        assert_eq!(stores[0], &Instr::StoreReg(38, Value(1)));
        skyward_mir::verify(&f).unwrap();
    }
}
