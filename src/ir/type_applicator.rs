use std::collections::HashMap;
use anyhow::{Context, Result, bail};
use crate::ir::compilation_state::{CompilationState, SpecKey};
use crate::ir::ir_types::SpecAbi;
use crate::ir::namespaces::{Namespaces, CORE_NAMESPACE_NAME};

use super::instructions::{Function, InferredField, Instruction, SsaInfo, Terminator};
use super::ir_types::{BlockId, Constant, FunctionId, Rep, SsaId, Type, TypeRep, TypedValue};
#[cfg(test)]
use super::ir_types::Operator;

/// What it takes to move a value from one `(Type, Rep)` state to another.
/// Returned by [`coerce`]; each variant maps 1:1 to an IR instruction (or none).
#[derive(Debug, Clone, PartialEq)]
pub enum CoerceAction {
    /// Same representation, compatible type — no instruction needed.
    Elide,
    /// Native → Boxed: wrap in a LispVal (infallible) — `Instruction::Box`.
    Box,
    /// Boxed → Native: checked unbox to the target type — `Instruction::Unbox`
    /// (`lisp_val_check_tag` traps gracefully on a tag mismatch at runtime).
    UnboxChecked,
    /// Both native, different scalar types, legal widening (Int → Float) —
    /// `Instruction::Coerce`.
    Coerce { from: Type, to: Type },
}

/// The single resolver for every "insert Box/Unbox/Coerce?" decision
/// (`proposals/type-vs-representation.md` §2.4). Representation reconciliation
/// is rep-driven; only the both-Native case consults the types, via
/// `Type::coerces_to` (the one widening oracle). Anything both-native without
/// a widening rule is an inference bug — bail, never reinterpret bits.
pub fn coerce(from: &TypeRep, to: &TypeRep) -> Result<CoerceAction> {
    let (from_ty, from_rep) = (&from.ty, from.rep);
    let (to_ty, to_rep) = (&to.ty, to.rep);
    Ok(match (from_rep, to_rep) {
        (Rep::Native, Rep::Boxed) => CoerceAction::Box,
        (Rep::Boxed, Rep::Native) => CoerceAction::UnboxChecked,
        // Both boxed: uniform ptr representation, nothing to do. (Type
        // compatibility is inference's job; the runtime tag stays authoritative.)
        (Rep::Boxed, Rep::Boxed) => CoerceAction::Elide,
        (Rep::Native, Rep::Native) => {
            if from_ty == to_ty {
                CoerceAction::Elide
            } else if from_ty.coerces_to(to_ty) {
                CoerceAction::Coerce { from: from_ty.clone(), to: to_ty.clone() }
            } else {
                bail!("illegal unboxed coercion {from_ty} → {to_ty}: no widening \
                       rule exists — refusing to silently reinterpret bits")
            }
        }
    })
}

// TODO: MakeClosure captures may be unboxed (e.g. refined Int params).
// ClosureLayout.captures expects boxed pointers (*mut LispValLayout).
// Add a pass (e.g. normalize_closure_captures) that inserts Box before MakeClosure
// for any captured SSA whose type is unboxed — similar to normalize_call_args.
pub(crate) struct TypeApplicator;

impl TypeApplicator {
    /// Rewrite Call → DirectCall using spec_cache, eliminate dead LoadGlobal SSAs,
    /// and normalize call args. Runs after analysis completes.
    pub fn rewrite_calls(
        ns: &mut CompilationState,
        nss: &Namespaces,
        f: &mut Function,
        spec_cache: &HashMap<SpecKey, FunctionId>,
    ) {
        let self_original = ns.clone_origins.get(&f.id).copied().unwrap_or(f.id);
        let mut dead_func_ssas: Vec<SsaId> = Vec::new();

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                match i {
                    Instruction::Call { func, args, dest, packed } => {
                        if let Some(SsaInfo { function_id: Some(f_id), .. }) =
                            ns.lookup_ssa_info(func).cloned()
                        {
                            let original = ns.clone_origins.get(&f_id).copied().unwrap_or(f_id);
                            let is_self_recursive = original == self_original;

                            // Raw-shape call to a variadic callee: stays an
                            // indirect Call so runtime_specialize_and_call
                            // packs the rest args (mirrors the AI's gate).
                            let raw_variadic_call = ns.functions.get(&original)
                                .map(|of| of.variadic && !*packed)
                                .unwrap_or(false);
                            // DirectCall-to-self only when every arg FITS the
                            // CURRENT function's param type. A widened
                            // recursive arg with a PRECISE type — `(? VecSeq)`
                            // into a VecSeq-specialized clone — must NOT be
                            // forced into the clone: normalize_call_args would
                            // turn the mismatch into a checked assert that
                            // fails at runtime on the nil arm (the union says
                            // nil genuinely flows). Those calls fall through to
                            // the general arm: concrete args find their own
                            // clone in the spec cache, abstract args stay an
                            // indirect Call for runtime tag dispatch.
                            // A bare `Any` arg is different: it means the AI
                            // DECLINED to type it (recursion fixpoint — tak's
                            // outer call takes inner recursive results), not
                            // that a foreign type flows. Keep the DirectCall +
                            // checked coercion there — the pre-gate behavior;
                            // sending it dynamic cost tak 2× in the A/B.
                            let self_call_fits = is_self_recursive
                                && args.len() == f.params.len()
                                && args.iter().zip(f.params.iter()).all(|(a, p)| {
                                    let t = ns.lookup_ssa_type(a).cloned()
                                        .unwrap_or(Type::Any);
                                    t == Type::Any || t.is_subtype_of(p.ty())
                                });
                            if raw_variadic_call {
                                // keep as-is
                            } else if self_call_fits {
                                let dead_ssa = *func;
                                *i = Instruction::DirectCall {
                                    dest: dest.clone(),
                                    func: f.id,
                                    args: args.clone(),
                                };
                                dead_func_ssas.push(dead_ssa);
                            } else {
                                // Don't rewrite Call→DirectCall for functions with captures.
                                // Closures need env (the closure object) as first LLVM param,
                                // which the indirect call path provides but DirectCall doesn't.
                                let has_captures = ns.functions.get(&original)
                                    .map(|of| of.blocks.iter()
                                        .flat_map(|bb| bb.instructions.iter())
                                        .any(|instr| matches!(instr, Instruction::LoadCapture { .. })))
                                    .unwrap_or(false);
                                if !has_captures {
                                    // rewrite to DirectCall only when EVERY arg
                                    // type is concrete — the gate lives in
                                    // `for_concrete_call`, shared with analysis.
                                    let spec_key = SpecKey::for_concrete_call(
                                        ns, f_id, args, SpecAbi::Canonical);
                                    if let Some(clone_id) =
                                        spec_key.and_then(|k| spec_cache.get(&k))
                                    {
                                        let dead_ssa = *func;
                                        *i = Instruction::DirectCall {
                                            dest: dest.clone(),
                                            func: *clone_id,
                                            args: args.clone(),
                                        };
                                        dead_func_ssas.push(dead_ssa);
                                    }
                                }
                            }
                        }
                    },
                    Instruction::DirectCall { func, args, .. } => {
                        if ns.original_of(*func) != self_original {
                            let spec_key = SpecKey::for_call(ns, *func, args, SpecAbi::Canonical);
                            if let Some(clone_id) = spec_cache.get(&spec_key) {
                                if *clone_id != *func {
                                    *func = *clone_id;
                                }
                            }
                        }
                    },
                    // Site of §9.2's static dispatch: re-run the same
                    // deterministic resolution the abstract interpreter did;
                    // a Function impl whose specialization was analyzed
                    // becomes a DirectCall to that clone, an Intrinsic
                    // becomes the PrimOp. Anything else stays a MethodCall —
                    // the dynamic-dispatch boundary codegen handles.
                    Instruction::MethodCall { dest, method, args } => {
                        if let Some(entry) = nss.method_entry(*method) {
                            let arg_types: Vec<Type> = args.iter()
                                .map(|a| ns.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                .collect();
                            let fallback = entry.fallback;
                            match entry.resolve(&arg_types) {
                                crate::ir::method_table::Resolution::One(mi) => match &mi.body {
                                    crate::ir::method_table::MethodBody::Function(fid) => {
                                        if let Some(key) = SpecKey::for_concrete_call(
                                            ns, *fid, args, SpecAbi::Canonical)
                                        {
                                            if let Some(clone_id) = spec_cache.get(&key) {
                                                *i = Instruction::DirectCall {
                                                    dest: dest.clone(),
                                                    func: *clone_id,
                                                    args: args.clone(),
                                                };
                                            }
                                        }
                                    }
                                    crate::ir::method_table::MethodBody::Intrinsic(op) => {
                                        *i = Instruction::PrimOp {
                                            dest: dest.clone(),
                                            op: *op,
                                            args: args.clone(),
                                        };
                                    }
                                },
                                // Top-type impl (`extend-type Any …`): a
                                // NoMethod with a registered fallback
                                // rewrites to a DirectCall to the fallback's
                                // clone for these arg types — mirrors the
                                // One(Function) path, including the
                                // concrete-args gate.
                                crate::ir::method_table::Resolution::NoMethod => {
                                    if let Some(fid) = fallback {
                                        if let Some(key) = SpecKey::for_concrete_call(
                                            ns, fid, args, SpecAbi::Canonical)
                                        {
                                            if let Some(clone_id) = spec_cache.get(&key) {
                                                *i = Instruction::DirectCall {
                                                    dest: dest.clone(),
                                                    func: *clone_id,
                                                    args: args.clone(),
                                                };
                                            }
                                        }
                                    } else if let Some(op) = entry.intrinsic_fallback(&arg_types) {
                                        // Mixed numerics: no row matches, but
                                        // the PrimOp does once the coercion
                                        // pass — which runs after this one, on
                                        // PrimOps — widens the narrow operand.
                                        *i = Instruction::PrimOp {
                                            dest: dest.clone(),
                                            op,
                                            args: args.clone(),
                                        };
                                    }
                                }
                                _ => {}
                            }
                        }
                    },
                    _ => {}
                }
            }
        }

        // Remove LoadGlobal instructions that produced now-dead func SSAs
        for dead_ssa in &dead_func_ssas {
            let still_used = f.blocks.iter().any(|bb| {
                bb.instructions.iter().any(|instr| instr.uses().contains(dead_ssa))
                    || matches!(&bb.terminator, Terminator::Return { value } if value == dead_ssa)
            });
            if !still_used {
                for bb in &mut f.blocks {
                    bb.instructions.retain(|instr| {
                        instr.dest().map(|d| d.id) != Some(*dead_ssa)
                    });
                }
            }
        }

    }

    /// Fix (b), first slice: make the IR satisfy the representation each
    /// instruction REQUIRES of its operands, so codegen only emits what the
    /// IR says.
    ///
    /// `normalize_call_args` already does this for the three CALL seams. This
    /// is the other half of `one-abi-source-of-truth.md` §4.1: an instruction
    /// can require a boxed operand without being a call, and `StoreGlobal` is
    /// the live instance — `(def r (f 1))` where `f` returns `Rep::Native`
    /// hands `runtime_set_var` a raw `i64` and fails LLVM verification. Both
    /// ends are individually correct; nothing reconciled them.
    ///
    /// **Why here and not in codegen.** `runtime_set_var` increfs its argument
    /// (it BORROWS), so a box invented inside `emit_store_global` would sit at
    /// refcount 1 + 1 with nothing to release it: `RefCountOptimizer` is an IR
    /// pass keyed on `SsaId` and cannot see a value codegen made up. An
    /// `Instruction::Box` gets its release from the pass whose job that is.
    /// Refcount correctness is the argument for doing this in the IR — not
    /// tidiness.
    ///
    /// The Box dest keeps the operand's TYPE and changes only its rep
    /// (`Int^Boxed`, not `Any`). A `def`'d global's recorded type is what the
    /// next REPL line's `LoadGlobal` reads, so widening it to `Any` here would
    /// silently de-specialize every later use.
    pub fn normalize_operand_reps(cs: &mut CompilationState, f: &mut Function) -> Result<()> {
        struct Fixup {
            block_idx: usize,
            instr_idx: usize,
            coercion: Instruction,
            new_val: SsaId,
        }
        let mut fixups: Vec<Fixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                // Extend HERE as other boxed-operand sites move off codegen's
                // inline boxing (`MakeVector`/`MakeMap`/`MakeSet` next, then
                // the `runtime_specialize_and_call` arg array).
                let Instruction::StoreGlobal { val_id, .. } = instr else { continue };

                let Some(info) = cs.lookup_ssa_info(val_id) else { continue };
                let from = TypeRep { ty: info.ty.clone(), rep: info.rep };
                let to = TypeRep::boxed(info.ty.clone());

                // Consult the one resolver, so this cannot drift from the
                // decision `coerce()` makes anywhere else.
                match coerce(&from, &to).with_context(|| format!(
                    "normalize_operand_reps: {val_id} into a StoreGlobal, which \
                     requires a boxed operand"))?
                {
                    CoerceAction::Elide => continue,
                    CoerceAction::Box => {
                        let boxed_id = SsaId(cs.next_ssa_id);
                        cs.next_ssa_id += 1;
                        cs.set_ssa_type_and_rep(boxed_id, to.clone());
                        fixups.push(Fixup {
                            block_idx,
                            instr_idx,
                            coercion: Instruction::Box {
                                dest: TypedValue::boxed(boxed_id, to.ty.clone()),
                                value: *val_id,
                            },
                            new_val: boxed_id,
                        });
                    }
                    // Boxed is the TOP of the rep lattice for any type: a
                    // value can always be boxed, so nothing else can be
                    // required to get there.
                    other => bail!(
                        "normalize_operand_reps: {from} -> {to} wanted {other:?}, \
                         but boxing is the only way into a boxed operand"),
                }
            }
        }

        // Reverse order keeps the earlier indices valid while inserting.
        for fx in fixups.into_iter().rev() {
            match &mut f.blocks[fx.block_idx].instructions[fx.instr_idx] {
                Instruction::StoreGlobal { val_id, .. } => *val_id = fx.new_val,
                _ => unreachable!("fixup index no longer points at its StoreGlobal"),
            }
            f.blocks[fx.block_idx].instructions.insert(fx.instr_idx, fx.coercion);
        }

        Ok(())
    }

    /// Insert Box/Unbox instructions before DirectCall/Call sites where arg SSA types
    /// don't match the callee's param types.
    ///
    /// Must run AFTER `apply_types`: indirect-call result types are only finalized
    /// there, and this pass compares the final arg/param types to decide coercions
    /// (the sumf #9 bug was this running on stale types).
    pub fn normalize_call_args(cs: &mut CompilationState, f: &mut Function) -> Result<()> {
        struct CallFixup {
            block_idx: usize,
            instr_idx: usize,
            coercions: Vec<Instruction>,
            new_args: Vec<SsaId>,
        }
        let mut fixups: Vec<CallFixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                let (target_func_id, args) = match instr {
                    Instruction::DirectCall { func, args, .. } => (*func, args),
                    Instruction::Call { func, args, .. } => {
                        if let Some(SsaInfo { function_id: Some(f_id), .. }) =
                            cs.lookup_ssa_info(func).cloned()
                        {
                            (f_id, args)
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                };

                let param_types: Vec<TypeRep> = match cs.functions.get(&target_func_id) {
                    Some(target_fn) => target_fn.params
                        .iter()
                        .map(|p| p.ty.clone())
                        .collect(),
                    None => continue,
                };

                let mut coercions = Vec::new();
                let mut new_args = args.clone();
                let mut changed = false;

                for (i, arg_ssa) in args.iter().enumerate() {
                    let Some(arg_type) = cs.lookup_ssa_type(arg_ssa).cloned() else {
                        continue;
                    };
                    let Some(param_tr) = param_types.get(i) else { continue };
                    let arg_rep = cs.lookup_ssa_info(arg_ssa)
                        .map(|i| i.rep)
                        .unwrap_or_else(|| Rep::canonical(&arg_type));

                    let action = coerce(
                        &TypeRep { ty: arg_type.clone(), rep: arg_rep },
                        param_tr,
                    ).with_context(|| format!(
                        "normalize_call_args: arg {} into param #{} of the callee — \
                         type inference produced an unboxed type mismatch", arg_ssa, i))?;

                    match action {
                        CoerceAction::Elide => {}
                        CoerceAction::Box => {
                            let boxed_id = SsaId(cs.next_ssa_id);
                            cs.next_ssa_id += 1;
                            cs.set_ssa_type(boxed_id, Type::Any);
                            coercions.push(Instruction::Box {
                                dest: TypedValue::new(boxed_id, Type::Any),
                                value: *arg_ssa,
                            });
                            new_args[i] = boxed_id;
                            changed = true;
                        }
                        CoerceAction::UnboxChecked => {
                            let unboxed_id = SsaId(cs.next_ssa_id);
                            cs.next_ssa_id += 1;
                            cs.set_ssa_type(unboxed_id, param_tr.ty.clone());
                            coercions.push(Instruction::Unbox {
                                dest: TypedValue::new(unboxed_id, param_tr.ty.clone()),
                                value: *arg_ssa,
                                expected_type: param_tr.ty.clone(),
                            });
                            new_args[i] = unboxed_id;
                            changed = true;
                        }
                        CoerceAction::Coerce { from, to } => {
                            let coerced_id = SsaId(cs.next_ssa_id);
                            cs.next_ssa_id += 1;
                            cs.set_ssa_type(coerced_id, to.clone());
                            coercions.push(Instruction::Coerce {
                                dest: TypedValue::new(coerced_id, to.clone()),
                                value: *arg_ssa,
                                from,
                                to });
                            new_args[i] = coerced_id;
                            changed = true;
                        }
                    }
                }

                if changed {
                    fixups.push(CallFixup { block_idx, instr_idx, coercions, new_args });
                }
            }
        }

        // Apply fixups in reverse order to preserve indices
        for fixup in fixups.into_iter().rev() {
            match &mut f.blocks[fixup.block_idx].instructions[fixup.instr_idx] {
                Instruction::DirectCall { args, .. } | Instruction::Call { args, .. } => {
                    *args = fixup.new_args;
                }
                _ => unreachable!(),
            }
            let insert_pos = fixup.instr_idx;
            for (offset, coercion) in fixup.coercions.into_iter().enumerate() {
                f.blocks[fixup.block_idx].instructions.insert(insert_pos + offset, coercion);
            }
        }

        Ok(())
    }

    /// Site 3 of the method-table funnel: coerce a PrimOp's arguments to the
    /// dispatch tuple of the impl they can reach by numeric widening
    /// (`MethodEntry::coercion_target`), so codegen sees homogeneous operands
    /// and the abstract `Numeric` constraint never reaches it. For the
    /// operator core this reproduces the old hardcoded rule exactly: only a
    /// mixed known-Int/known-Float arithmetic or comparison op has a target
    /// (the all-Float tuple); homogeneous ops have nothing to coerce, and
    /// `Any` operands are left for codegen's unbox path (`get_float_operand`).
    /// Ops with no method entry (no surface name) are untouched.
    ///
    /// Ordering: runs after `apply_types` (operand types are final) and before
    /// `normalize_call_args` (so a coerced arg's Float type is what call-boundary
    /// logic sees). Mirrors `normalize_call_args`' collect-then-apply-in-reverse
    /// shape to keep instruction indices valid while inserting.
    pub fn insert_numeric_coercions(cs: &mut CompilationState, nss: &Namespaces, f: &mut Function) {
        struct CoercionFixup {
            block_idx: usize,
            instr_idx: usize,
            coercions: Vec<Instruction>,
            new_args: Vec<SsaId>,
        }
        let mut fixups: Vec<CoercionFixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                let Instruction::PrimOp { op, args, .. } = instr else { continue };
                let Some(entry) = op.name()
                    .and_then(|n| nss.resolve_fqs(CORE_NAMESPACE_NAME, n))
                    .and_then(|id| nss.method_entry(id))
                else { continue };

                let arg_types: Vec<Type> = args.iter()
                    .map(|a| cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();

                let Some(target) = entry.coercion_target(&arg_types) else { continue };

                let mut coercions = Vec::new();
                let mut new_args = args.clone();
                let mut changed = false;

                for (i, arg_ssa) in args.iter().enumerate() {
                    // Only positions the target actually WIDENS (the same
                    // Int → Float rule `coercion_target` matched on); args
                    // already subtyping their slot stay untouched, and
                    // Any/boxed operands remain codegen's unbox job.
                    if !(arg_types[i] == Type::Int && target[i] == Type::Float) {
                        continue;
                    }
                    let Ok(CoerceAction::Coerce { from, to }) = coerce(
                        &TypeRep { ty: arg_types[i].clone(), rep: Rep::Native },
                        &TypeRep { ty: target[i].clone(), rep: Rep::Native })
                    else { continue };
                    let coerced_id = SsaId(cs.next_ssa_id);
                    cs.next_ssa_id += 1;
                    cs.set_ssa_type(coerced_id, Type::Float);
                    coercions.push(Instruction::Coerce {
                        dest: TypedValue::new(coerced_id, Type::Float),
                        value: *arg_ssa,
                        from,
                        to,
                    });
                    new_args[i] = coerced_id;
                    changed = true;
                }

                if changed {
                    fixups.push(CoercionFixup { block_idx, instr_idx, coercions, new_args });
                }
            }
        }

        // Apply in reverse so earlier insertions don't shift later indices.
        for fixup in fixups.into_iter().rev() {
            match &mut f.blocks[fixup.block_idx].instructions[fixup.instr_idx] {
                Instruction::PrimOp { args, .. } => {
                    *args = fixup.new_args;
                }
                _ => unreachable!(),
            }
            let insert_pos = fixup.instr_idx;
            for (offset, coercion) in fixup.coercions.into_iter().enumerate() {
                f.blocks[fixup.block_idx].instructions.insert(insert_pos + offset, coercion);
            }
        }
    }

    /// Reconcile every phi incoming with the phi's own `(Type, Rep)`.
    ///
    /// REP-driven, not type-driven — that distinction is the whole pass. An
    /// incoming's representation is a property of the instruction that
    /// produced it, not of its type: `(first xs)` yields honest `Int^boxed`
    /// while a literal `0` is native `Int`, so `(if xs (first xs) 0)` merges
    /// two different machine forms of the SAME type. Keying on types alone
    /// missed that (the phi type is plain `Int`, whose canonical rep is
    /// Native, so the old pass skipped the phi entirely) and LLVM rejected
    /// the result: "PHI node operands are not the same type".
    ///
    /// The target is the phi dest's own `(Type, Rep)`; `coerce` decides what
    /// each incoming needs to reach it, and the instruction goes in the
    /// PREDECESSOR block, where that edge's value is live. A coercion the
    /// resolver rejects (no widening rule) is left alone — inference is the
    /// place to fix that, and silently reinterpreting bits here would be
    /// exactly what `coerce` refuses to do.
    pub fn normalize_phi_inputs(ns: &mut CompilationState, f: &mut Function) {
        let mut fixups: Vec<(BlockId, usize, usize, SsaId, BlockId, TypeRep, CoerceAction)> = Vec::new();

        for bb in &f.blocks {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::Phi { dest, incoming } = instr {
                    let target = ns.lookup_ssa_info(&dest.id)
                        .map(|i| TypeRep { ty: i.ty.clone(), rep: i.rep })
                        .unwrap_or_else(|| dest.ty.clone());

                    for (inc_idx, (val_id, src_block_id)) in incoming.iter().enumerate() {
                        let Some(source) = ns.lookup_ssa_info(val_id)
                            .map(|i| TypeRep { ty: i.ty.clone(), rep: i.rep })
                        else { continue };
                        match coerce(&source, &target) {
                            Ok(CoerceAction::Elide) | Err(_) => {}
                            Ok(action) => fixups.push(
                                (bb.id, instr_idx, inc_idx, *val_id, *src_block_id, target.clone(), action)),
                        }
                    }
                }
            }
        }

        for (phi_block_id, phi_instr_idx, inc_idx, old_val_id, src_block_id, target, action) in fixups {
            let new_id = SsaId(ns.next_ssa_id);
            ns.next_ssa_id += 1;
            let (instr, new_tr) = match action {
                CoerceAction::Box => (
                    Instruction::Box { dest: TypedValue::new(new_id, Type::Any), value: old_val_id },
                    TypeRep::boxed(Type::Any)),
                CoerceAction::UnboxChecked => (
                    Instruction::Unbox {
                        dest: TypedValue { id: new_id, ty: target.clone() },
                        value: old_val_id,
                        expected_type: target.ty.clone(),
                    },
                    target.clone()),
                CoerceAction::Coerce { from, to } => (
                    Instruction::Coerce {
                        dest: TypedValue { id: new_id, ty: target.clone() },
                        value: old_val_id, from, to,
                    },
                    target.clone()),
                CoerceAction::Elide => continue,
            };
            ns.set_ssa_type_and_rep(new_id, new_tr);

            if let Some(src_block) = f.blocks.iter_mut().find(|b| b.id == src_block_id) {
                src_block.instructions.push(instr);
            }

            if let Some(phi_block) = f.blocks.iter_mut().find(|b| b.id == phi_block_id) {
                if let Instruction::Phi { incoming, .. } = &mut phi_block.instructions[phi_instr_idx] {
                    incoming[inc_idx].0 = new_id;
                }
            }
        }
    }

    /// Apply inferred types to IR: update dest types, remove redundant boxes,
    /// compute return types, fix up self-recursive call return types.
    pub fn apply_types(ns: &mut CompilationState, f: &mut Function, abi: SpecAbi) {
        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                if let Instruction::Call { dest, func, .. } = i {
                    if let Some(Type::Function { return_type, .. }) = ns.lookup_ssa_type(func) {
                        dest.ty = TypeRep::of((**return_type).clone());
                        // Type AND rep — an optimistic ssa_info (e.g. Int^Native
                        // propagated from a specialized callee) must not survive
                        // on a dest the indirect ABI delivers as a boxed ptr, or
                        // normalize_phi_inputs below compares against the wrong
                        // rep and elides a needed unbox. (Found via a match/if
                        // arm calling an immediately-invoked lambda: the raw ptr
                        // flowed into a native-int phi — invalid IR.)
                        ns.set_ssa_type_and_rep(dest.id, dest.ty.clone());
                    }
                } else if let Some(dest) = i.dest_mut() {
                    if let Some(info) = ns.lookup_ssa_info(&dest.id) {
                        dest.ty = TypeRep { ty: info.ty.clone(), rep: info.rep };
                    }
                }
            }
        }

        // §5e: a `Numeric` that survives to here means a PrimOp ran on abstract
        // (boxed Any) operands — e.g. `+` reached indirectly through `reduce` —
        // so inference had no concrete type to offer. Resolve to Int, the
        // boxed-fallback flavor: any op with a concretely-Float operand already
        // resolved to Float via result_type, and a Float value reaching this
        // int-flavored path hits the unbox_int tag trap gracefully. Must run
        // before the return-type join below so f.return_type is never Numeric.
        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                // Resolve the type but KEEP the instruction's forced rep: a
                // `First` over a `List(Numeric)` is `Numeric^boxed`, and
                // `runtime_poly_first` still returns a pointer after we rewrite
                // the type to Int. Computed before `dest_mut()` borrows `i`.
                let rep = i.dest_rep(&Type::Int);
                if let Some(dest) = i.dest_mut() {
                    if dest.ty.ty == Type::Numeric {
                        dest.ty = TypeRep { ty: Type::Int, rep };
                        ns.set_ssa_type_and_rep(dest.id, dest.ty.clone());
                    }
                }
            }
        }

        // AFTER the dest fixups and the §5e Numeric sweep, so each incoming's
        // recorded (Type, Rep) is what emission will actually honor — and no
        // inserted Unbox can carry a Numeric target. Running this first (as
        // it used to) let the Call special-case above re-diverge ssa_info
        // from the instruction dest, eliding a needed unbox.
        Self::normalize_phi_inputs(ns, f);

        let has_any_params = f.params.iter().any(|p| p.ty.ty == Type::Any);
        if !f.is_entry_point() && !has_any_params && abi == SpecAbi::Canonical {
            for bb in &mut f.blocks {
                if let Terminator::Return { value: return_value } = &mut bb.terminator {
                    let box_instr = bb.instructions
                        .iter()
                        .enumerate()
                        .find_map(|(idx, i)| {
                            if let Instruction::Box { dest, value } = i {
                                if dest.id == *return_value {
                                    return Some((idx, *value));
                                }
                            }
                            None
                        });
                    if let Some((boxed_idx, unboxed_id)) = box_instr {
                        if let Some(ty) = ns.lookup_ssa_type(&unboxed_id) {
                            if Rep::canonical(ty) == Rep::Native {
                                *return_value = unboxed_id;
                                bb.instructions.remove(boxed_idx);
                            }
                        }
                    }
                }
            }
        }

        // Compute return type from actual return values
        if !f.is_entry_point() {
            let mut return_type = Type::Bottom;
            for bb in &f.blocks {
                if let Terminator::Return { value } = &bb.terminator {
                    if let Some(ty) = ns.lookup_ssa_type(value) {
                        return_type = return_type.join(ty);
                    }
                }
            }
            f.return_type = return_type.clone();

            // `Function::return_type` is a bare `Type`, so codegen derives the
            // LLVM return ABI with `Rep::canonical` (`compute_fn_signature`).
            // A returned `Int^boxed` — what `(count coll)` produces — joins to
            // `Int`, whose canonical rep is Native, and the signature then says
            // i64 while the terminator hands back a ptr ("Function return type
            // does not match operand type of return inst"). Reconcile the
            // return site to the declared rep. Mirror of
            // `normalize_boxed_return`, which handles the all-ptr originals.
            // TODO: dissolves once `return_type` becomes a `TypeRep` — the
            // "rep field on Function returns" the M2 note in codegen.rs flags.
            let want = TypeRep::of(return_type.clone());
            for bb in &mut f.blocks {
                let Terminator::Return { value } = &mut bb.terminator else { continue };
                let Some(info) = ns.lookup_ssa_info(value) else { continue };
                let have = TypeRep { ty: info.ty.clone(), rep: info.rep };
                if let Ok(CoerceAction::UnboxChecked) = coerce(&have, &want) {
                    let unboxed_id = SsaId(ns.next_ssa_id);
                    ns.next_ssa_id += 1;
                    ns.set_ssa_type(unboxed_id, want.ty.clone());
                    bb.instructions.push(Instruction::Unbox {
                        dest: TypedValue::new(unboxed_id, want.ty.clone()),
                        value: *value,
                        expected_type: want.ty.clone(),
                    });
                    *value = unboxed_id;
                }
            }

            // Fix up self-recursive call return types.
            // During inference, recursive calls return Bottom (recursion guard).
            // Now that we know the actual return type (after box removal),
            // propagate it to self-recursive call results.
            if return_type != Type::Bottom {
                for bb in &mut f.blocks {
                    for instr in &mut bb.instructions {
                        if let Instruction::DirectCall { func, dest, .. } = instr {
                            if *func == f.id {
                                ns.set_ssa_type(dest.id, return_type.clone());
                                dest.ty = TypeRep::of(return_type.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    /// Lower every `TypeAssert` — and every `Narrow`, which by this point is
    /// just an assert whose expected type inference computed from the branch
    /// polarity — into a concrete instruction so neither reaches codegen
    /// (§7.3 of the type-annotations proposal). `Rep::canonical` is the
    /// representation discriminator — `Native` for unboxed scalars, `Boxed` for
    /// every pointer type (`Any`, `String`, `List`, …). A representation change
    /// happens iff `value` and `dest` disagree on it (resolved via `coerce`):
    ///
    ///   - dest scalar, value pointer  → checked `Unbox` (narrowing, e.g. `Any`→`Int`)
    ///   - dest pointer, value scalar  → `Box` (widening, e.g. `Int`→`Any`)
    ///   - same representation         → elide; there is no `Copy` instruction, so
    ///     alias the dest to the value by remapping downstream uses (`Instruction::remap`).
    ///
    /// Must run after `apply_types` (needs the finalized dest/value types) and after
    /// `normalize_call_args` (so call-arg coercions see the refined dest types, then
    /// get their own uses remapped here if they referenced an elided assert).
    pub fn lower_type_asserts(ns: &mut CompilationState, f: &mut Function) -> Result<()> {
        enum Action {
            Replace(Instruction),
            Elide { dest: SsaId, value: SsaId },
        }
        let mut actions: Vec<(usize, usize, Action)> = Vec::new();

        for (bi, bb) in f.blocks.iter().enumerate() {
            for (ii, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::TypeAssert { dest, value, .. }
                     | Instruction::Narrow { dest, value, .. } = instr {
                    let vty = ns.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                    let dty = ns.lookup_ssa_type(&dest.id).cloned().unwrap_or(dest.ty.ty.clone());
                    let action = match coerce(
                        &TypeRep::of(vty.clone()), &TypeRep::of(dty.clone()))
                        .with_context(|| format!(
                            "TypeAssert {vty} -> {dty}: unboxed scalar mismatch \
                             should have been a meet contradiction"))?
                    {
                        // No representation change → alias dest to value.
                        CoerceAction::Elide => Action::Elide { dest: dest.id, value: *value },
                        CoerceAction::Coerce { from, to } => Action::Replace(
                            Instruction::Coerce {
                                dest: dest.clone(),
                                value: *value,
                                from,
                                to,
                        }),
                        // dest is a scalar, value is a pointer → checked unbox.
                        CoerceAction::UnboxChecked => Action::Replace(Instruction::Unbox {
                            dest: dest.clone(),
                            value: *value,
                            expected_type: dty.clone(),
                        }),
                        // dest is a pointer, value is a scalar → box.
                        CoerceAction::Box => Action::Replace(Instruction::Box {
                            dest: dest.clone(),
                            value: *value,
                        }),
                    };
                    actions.push((bi, ii, action));
                }
            }
        }

        if actions.is_empty() {
            return Ok(());
        }

        // Alias map (elided dest → value), resolving chains so a use of an elided
        // dest whose value is itself an elided dest lands on the ultimate source.
        let mut alias: HashMap<SsaId, SsaId> = HashMap::new();
        for (_, _, action) in &actions {
            if let Action::Elide { dest, value } = action {
                alias.insert(*dest, *value);
            }
        }
        let resolved: HashMap<SsaId, SsaId> = alias.keys().map(|&start| {
            let mut id = start;
            let mut guard = 0;
            while let Some(&next) = alias.get(&id) {
                id = next;
                guard += 1;
                if guard > alias.len() { break; } // defensive: no cycles expected
            }
            (start, id)
        }).collect();

        // Replace representation-changing asserts in place (before retain shifts indices).
        for (bi, ii, action) in &actions {
            if let Action::Replace(new_instr) = action {
                f.blocks[*bi].instructions[*ii] = new_instr.clone();
            }
        }

        // Drop elided asserts, then substitute aliased uses everywhere (including the
        // Box/Unbox just inserted, and any coercions normalize_call_args added).
        if !resolved.is_empty() {
            let empty_blocks: HashMap<BlockId, BlockId> = HashMap::new();
            for bb in &mut f.blocks {
                bb.instructions.retain(|i| match i {
                    Instruction::TypeAssert { dest, .. }
                    | Instruction::Narrow { dest, .. } => !resolved.contains_key(&dest.id),
                    _ => true,
                });
                for i in &mut bb.instructions {
                    *i = i.remap(&resolved, &empty_blocks);
                }
                bb.terminator = bb.terminator.remap(&resolved, &empty_blocks);
            }
        }
        Ok(())
    }

    /// Enforce the AllBoxed return contract: the indirect-call site calls
    /// through `fn(ptr,…) -> ptr`, so an AllBoxed clone must return a boxed
    /// LispVal no matter what its body computes. The builder only boxes what
    /// was scalar at build time, and specialization can make a return value
    /// native afterwards — so insert the missing Box on Native-rep return
    /// values and pin the signature-level return type to the boxed unknown.
    pub fn normalize_boxed_return(cs: &mut CompilationState, f: &mut Function) {
        for bb in &mut f.blocks {
            if let Terminator::Return { value } = &mut bb.terminator {
                let Some(info) = cs.lookup_ssa_info(value) else { continue };
                let tr = TypeRep { ty: info.ty.clone(), rep: info.rep };
                if let Ok(CoerceAction::Box) = coerce(&tr, &TypeRep::boxed(Type::Any)) {
                    let boxed_id = SsaId(cs.next_ssa_id);
                    cs.next_ssa_id += 1;
                    cs.set_ssa_type(boxed_id, Type::Any);
                    bb.instructions.push(Instruction::Box {
                        dest: TypedValue::new(boxed_id, Type::Any),
                        value: *value,
                    });
                    *value = boxed_id;
                }
            }
        }
        // An already-boxed return value may still carry a scalar semantic type
        // (identity fn returning its (Int, Boxed) param) — the signature must
        // be ptr regardless.
        f.return_type = Type::Any;
    }

    /// Register all SSA types from a function's instruction dest types and
    /// normalize phi inputs. Used for originals that skip full type inference
    /// but still need consistent SSA types for codegen.
    /// Resolve every `(inferred-type e)` — replace the `InferredType` placeholder with the
    /// `String` constant naming `e`'s finalized `(Type, Rep)`. Must run AFTER
    /// `apply_types` (the dest types and reps are only final there) and
    /// before codegen, which has no arm for `InferredType`.
    ///
    /// Per FUNCTION, not per source form: the same `(inferred-type x)` in an
    /// original and in each of its specialized clones resolves separately,
    /// which is the whole point — it is how you see that a clone
    /// monomorphized. The original's pristine `lowered_ir` snapshot is taken
    /// before this runs, so runtime-minted clones still carry the placeholder
    /// and answer for themselves.
    ///
    /// The rep is spelled out (`^Native` / `^Boxed`) rather than following
    /// the IR-dump convention of leaving Native unmarked: this is read by a
    /// user who did not write the dump format.
    pub fn lower_inferred_type(ns: &mut CompilationState, nss: &Namespaces, f: &mut Function) {
        for bb in &mut f.blocks {
            for instr in &mut bb.instructions {
                let Instruction::InferredType { dest, value, field } = instr else { continue };
                let (ty, rep) = match ns.lookup_ssa_info(value) {
                    Some(info) => (info.ty.clone(), info.rep),
                    // No recorded info means nothing ever typed this SSA;
                    // `Any` is what codegen would assume of it too.
                    None => (Type::Any, Rep::Boxed),
                };
                let value = match field {
                    // The type renders exactly as an IR dump renders it, so a
                    // `(inferred-type e)` answer and a `--debug` dump agree
                    // verbatim. No rep suffix — the rep is its own key now,
                    // which is also why a function type no longer needs the
                    // defensive parentheses the string form carried.
                    InferredField::Type => Constant::String(nss.display_type(&ty)),
                    InferredField::Rep => Constant::Keyword(
                        match rep { Rep::Native => "Native", Rep::Boxed => "Boxed" }.to_string()),
                };
                *instr = Instruction::Const { dest: dest.clone(), value };
            }
        }
    }

    pub fn register_and_normalize(ns: &mut CompilationState, func_id: &FunctionId) {
        let f = match ns.functions.get(func_id) {
            Some(f) => f,
            None => return,
        };
        let types: Vec<_> = f.params.iter()
            .map(|p| (p.id, p.ty.clone()))
            .chain(f.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| i.dest().map(|d| (d.id, d.ty.clone()))))
            .collect();
        // Registers the rep alongside the type: a builder-time `Int^boxed`
        // PrimOp dest must not be re-canonicalized to Native here.
        for (id, tr) in types {
            ns.set_ssa_type_and_rep(id, tr);
        }

        let mut f = ns.functions.get(func_id).unwrap().clone();
        Self::normalize_phi_inputs(ns, &mut f);
        ns.functions.insert(*func_id, f);
    }

    /// Apply types to all functions that need it. Originals get register_and_normalize,
    /// entry functions and clones get full rewrite_calls + apply_types.
    pub fn apply_all(
        ns: &mut CompilationState,
        nss: &Namespaces,
        spec_cache: &HashMap<SpecKey, FunctionId>,
    ) -> Result<()> {
        let func_ids: Vec<FunctionId> = ns.functions.keys().copied().collect();

        for func_id in func_ids {
            let is_entry = ns.functions.get(&func_id)
                .map(|f| f.is_entry_point()).unwrap_or(false);
            let is_clone = ns.clone_origins.contains_key(&func_id);

            if is_entry || is_clone {
                let mut function = ns.functions.get(&func_id).unwrap().clone();
                Self::rewrite_calls(ns, nss, &mut function, spec_cache);
                Self::apply_types(ns, &mut function, SpecAbi::Canonical);
                Self::lower_inferred_type(ns, nss, &mut function);
                Self::insert_numeric_coercions(ns, nss, &mut function);
                Self::normalize_call_args(ns, &mut function)?;
                Self::lower_type_asserts(ns, &mut function)?;
                // LAST, so it sees final reps — including any Box/Unbox
                // `lower_type_asserts` just introduced. MUST also be in
                // `CodeGen::runtime_specialize`'s hand-maintained copy of this
                // list; a pass missing from that one is a silent miscompile
                // confined to runtime-minted clones (it has bitten twice —
                // `Narrow` in SP1 c1, `lower_inferred_type` in phase 1).
                Self::normalize_operand_reps(ns, &mut function)?;
                ns.functions.insert(func_id, function);
            } else {
                // Snapshot pristine blocks on originals before any mutation.
                if let Some(f) = ns.functions.get_mut(&func_id) {
                    if f.lowered_ir.is_none() {
                        f.lowered_ir = Some(f.blocks.clone());
                    }
                }
                Self::register_and_normalize(ns, &func_id);
                // After the pristine snapshot above, so a runtime clone
                // minted from `lowered_ir` still resolves for itself.
                if let Some(mut f) = ns.functions.get(&func_id).cloned() {
                    Self::lower_inferred_type(ns, nss, &mut f);
                    ns.functions.insert(func_id, f);
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod lower_type_asserts_tests {
    use super::*;
    use super::super::instructions::{BasicBlock, Instruction, Terminator};

    fn tv(id: u32, ty: Type) -> TypedValue {
        TypedValue::new(SsaId(id), ty)
    }

    fn one_block_fn(instrs: Vec<Instruction>, ret: SsaId) -> Function {
        Function {
            id: FunctionId(0),
            name: "f".to_string(),
            params: vec![],
            return_type: Type::Any,
            blocks: vec![BasicBlock {
                id: BlockId(0),
                instructions: instrs,
                terminator: Terminator::Return { value: ret },
                predecessors: vec![],
            }],
            entry_block: BlockId(0),
            entry_point: false,
            lowered_ir: None,
            variadic: false,
        }
    }

    #[test]
    fn narrowing_assert_becomes_unbox() {
        // (@ v0 Int) where v0: Any (pointer) → checked Unbox into dest d1: Int.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Any);
        ns.set_ssa_type(SsaId(1), Type::Int);

        let mut f = one_block_fn(
            vec![Instruction::TypeAssert {
                dest: tv(1, Type::Int),
                value: SsaId(0),
                expected_type: Type::Int,
            }],
            SsaId(1),
        );

        TypeApplicator::lower_type_asserts(&mut ns, &mut f).unwrap();

        let instrs = &f.blocks[0].instructions;
        assert_eq!(instrs.len(), 1);
        match &instrs[0] {
            Instruction::Unbox { dest, value, expected_type } => {
                assert_eq!(dest.id, SsaId(1));
                assert_eq!(*value, SsaId(0));
                assert_eq!(*expected_type, Type::Int);
            }
            other => panic!("expected Unbox, got {other:?}"),
        }
        // Return still points at the unbox dest.
        assert!(matches!(f.blocks[0].terminator, Terminator::Return { value } if value == SsaId(1)));
    }

    #[test]
    fn same_representation_assert_is_elided_and_uses_remapped() {
        // (@ v0 Int) where v0: Int already → no representation change → elide,
        // aliasing dest d1 back to v0. The Return d1 must be remapped to v0.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Int);
        ns.set_ssa_type(SsaId(1), Type::Int);

        let mut f = one_block_fn(
            vec![Instruction::TypeAssert {
                dest: tv(1, Type::Int),
                value: SsaId(0),
                expected_type: Type::Int,
            }],
            SsaId(1),
        );

        TypeApplicator::lower_type_asserts(&mut ns, &mut f).unwrap();

        // The assert is gone entirely.
        assert!(f.blocks[0].instructions.is_empty());
        // Return d1 was remapped to the aliased source v0.
        assert!(matches!(f.blocks[0].terminator, Terminator::Return { value } if value == SsaId(0)));
    }

    // ===== Numeric coercion (Step 5) =====

    /// A callee `Function` with the given param types (bodies aren't inspected by
    /// the call-arg passes — they only read `params[i].ty`).
    fn fn_with_params(id: u32, params: Vec<Type>) -> Function {
        Function {
            id: FunctionId(id),
            name: format!("f{id}"),
            params: params.into_iter().enumerate()
                .map(|(i, ty)| TypedValue::new(SsaId(1000 + i as u32), ty))
                .collect(),
            return_type: Type::Any,
            blocks: vec![BasicBlock {
                id: BlockId(0),
                instructions: vec![],
                terminator: Terminator::Return { value: SsaId(1000) },
                predecessors: vec![],
            }],
            entry_block: BlockId(0),
            entry_point: false,
            lowered_ir: None,
            variadic: false,
        }
    }

    #[test]
    fn insert_numeric_coercions_coerces_int_operand_of_mixed_add() {
        // Add(%0: Float, %1: Int) -> %2: Float. The Int operand must get a Coerce
        // to Float inserted before the Add, with the Add's arg rewired to it.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Float);
        ns.set_ssa_type(SsaId(1), Type::Int);
        ns.set_ssa_type(SsaId(2), Type::Float);
        ns.next_ssa_id = 3;

        let mut f = one_block_fn(
            vec![Instruction::PrimOp {
                dest: tv(2, Type::Float),
                op: Operator::Add,
                args: vec![SsaId(0), SsaId(1)],
            }],
            SsaId(2),
        );

        TypeApplicator::insert_numeric_coercions(&mut ns, &Namespaces::new_default(), &mut f);

        let instrs = &f.blocks[0].instructions;
        assert_eq!(instrs.len(), 2, "expected Coerce + Add");
        let coerced_id = match &instrs[0] {
            Instruction::Coerce { dest, value, from, to } => {
                assert_eq!(*value, SsaId(1));
                assert_eq!(*from, Type::Int);
                assert_eq!(*to, Type::Float);
                dest.id
            }
            other => panic!("expected Coerce, got {other:?}"),
        };
        // Float operand untouched; Int operand rewired to the coerced SSA.
        match &instrs[1] {
            Instruction::PrimOp { op, args, .. } => {
                assert_eq!(*op, Operator::Add);
                assert_eq!(args, &vec![SsaId(0), coerced_id]);
            }
            other => panic!("expected PrimOp Add, got {other:?}"),
        }
    }

    #[test]
    fn insert_numeric_coercions_leaves_all_int_add_untouched() {
        // The Step 4 invariant: all-Int programs' IR is unchanged.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Int);
        ns.set_ssa_type(SsaId(1), Type::Int);
        ns.set_ssa_type(SsaId(2), Type::Int);
        ns.next_ssa_id = 3;

        let mut f = one_block_fn(
            vec![Instruction::PrimOp {
                dest: tv(2, Type::Int),
                op: Operator::Add,
                args: vec![SsaId(0), SsaId(1)],
            }],
            SsaId(2),
        );

        TypeApplicator::insert_numeric_coercions(&mut ns, &Namespaces::new_default(), &mut f);

        assert_eq!(f.blocks[0].instructions.len(), 1, "no coercion for a homogeneous op");
        assert!(matches!(&f.blocks[0].instructions[0],
            Instruction::PrimOp { args, .. } if args == &vec![SsaId(0), SsaId(1)]));
    }

    #[test]
    fn normalize_call_args_coerces_int_arg_into_float_param() {
        // call f1(%0: Int) where f1 expects Float → Coerce inserted at the boundary.
        let mut ns = CompilationState::new();
        ns.functions.insert(FunctionId(1), fn_with_params(1, vec![Type::Float]));
        ns.set_ssa_type(SsaId(0), Type::Int);
        ns.set_ssa_type(SsaId(1), Type::Any);
        ns.next_ssa_id = 2;

        let mut f = one_block_fn(
            vec![Instruction::DirectCall {
                dest: tv(1, Type::Any),
                func: FunctionId(1),
                args: vec![SsaId(0)],
            }],
            SsaId(1),
        );

        TypeApplicator::normalize_call_args(&mut ns, &mut f).unwrap();

        let instrs = &f.blocks[0].instructions;
        assert_eq!(instrs.len(), 2, "expected Coerce + DirectCall");
        let coerced_id = match &instrs[0] {
            Instruction::Coerce { dest, value, from, to } => {
                assert_eq!(*value, SsaId(0));
                assert_eq!(*from, Type::Int);
                assert_eq!(*to, Type::Float);
                dest.id
            }
            other => panic!("expected Coerce, got {other:?}"),
        };
        match &instrs[1] {
            Instruction::DirectCall { func, args, .. } => {
                assert_eq!(*func, FunctionId(1));
                assert_eq!(args, &vec![coerced_id]);
            }
            other => panic!("expected DirectCall, got {other:?}"),
        }
    }

    #[test]
    fn normalize_call_args_bails_on_illegal_unboxed_mismatch() {
        // Bool arg into an Int param: both unboxed scalars, but not a coerces_to
        // widening → bail rather than bit-reinterpret an i1 as an i64.
        let mut ns = CompilationState::new();
        ns.functions.insert(FunctionId(1), fn_with_params(1, vec![Type::Int]));
        ns.set_ssa_type(SsaId(0), Type::Bool);
        ns.set_ssa_type(SsaId(1), Type::Any);
        ns.next_ssa_id = 2;

        let mut f = one_block_fn(
            vec![Instruction::DirectCall {
                dest: tv(1, Type::Any),
                func: FunctionId(1),
                args: vec![SsaId(0)],
            }],
            SsaId(1),
        );

        assert!(TypeApplicator::normalize_call_args(&mut ns, &mut f).is_err());
    }

    #[test]
    fn widening_assert_becomes_coerce() {
        // (@ v0 Float) where v0: Int → Coerce into dest d1: Float.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Int);
        ns.set_ssa_type(SsaId(1), Type::Float);

        let mut f = one_block_fn(
            vec![Instruction::TypeAssert {
                dest: tv(1, Type::Float),
                value: SsaId(0),
                expected_type: Type::Float,
            }],
            SsaId(1),
        );

        TypeApplicator::lower_type_asserts(&mut ns, &mut f).unwrap();

        let instrs = &f.blocks[0].instructions;
        assert_eq!(instrs.len(), 1);
        match &instrs[0] {
            Instruction::Coerce { dest, value, from, to } => {
                assert_eq!(dest.id, SsaId(1));
                assert_eq!(*value, SsaId(0));
                assert_eq!(*from, Type::Int);
                assert_eq!(*to, Type::Float);
            }
            other => panic!("expected Coerce, got {other:?}"),
        }
    }

    // ===== coerce() — the single Box/Unbox/Coerce resolver =====

    #[test]
    fn coerce_resolves_all_rep_pairs() {
        let native = |t: Type| TypeRep { ty: t, rep: Rep::Native };
        let boxed = TypeRep::boxed;
        // Native → Boxed: box, regardless of the semantic types involved.
        assert_eq!(coerce(&native(Type::Int), &boxed(Type::Any)).unwrap(),
            CoerceAction::Box);
        // Boxed → Native: checked unbox (runtime tag trap on mismatch).
        assert_eq!(coerce(&boxed(Type::Any), &native(Type::Int)).unwrap(),
            CoerceAction::UnboxChecked);
        // Boxed → Boxed: uniform ptr rep, nothing to do.
        assert_eq!(coerce(&boxed(Type::list_of_any()), &boxed(Type::Any)).unwrap(),
            CoerceAction::Elide);
        // An `Int^boxed` (a `count` result) is Boxed → Boxed: NOT re-boxed.
        assert_eq!(coerce(&boxed(Type::Int), &boxed(Type::Any)).unwrap(),
            CoerceAction::Elide);
        // ...and reaching a native operand position, it unboxes.
        assert_eq!(coerce(&boxed(Type::Int), &native(Type::Int)).unwrap(),
            CoerceAction::UnboxChecked);
        // Native → Native, same type: nothing to do.
        assert_eq!(coerce(&native(Type::Int), &native(Type::Int)).unwrap(),
            CoerceAction::Elide);
        // Native → Native, legal widening: Coerce (the one coerces_to edge).
        assert_eq!(coerce(&native(Type::Int), &native(Type::Float)).unwrap(),
            CoerceAction::Coerce { from: Type::Int, to: Type::Float });
        // Native → Native without a widening rule: never bit-reinterpret.
        assert!(coerce(&native(Type::Bool), &native(Type::Int)).is_err());
        assert!(coerce(&native(Type::Float), &native(Type::Int)).is_err());
    }

    #[test]
    fn illegal_unboxed_scalar_assert_bails() {
        // dest d1: Int, value v0: Float — a narrowing/illegal unboxed mismatch.
        // Inference would catch it as a meet contradiction; lowering must not
        // silently Unbox an unboxed scalar.
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Float);
        ns.set_ssa_type(SsaId(1), Type::Int);

        let mut f = one_block_fn(
            vec![Instruction::TypeAssert {
                dest: tv(1, Type::Int),
                value: SsaId(0),
                expected_type: Type::Int,
            }],
            SsaId(1),
        );

        assert!(TypeApplicator::lower_type_asserts(&mut ns, &mut f).is_err());
    }
}
