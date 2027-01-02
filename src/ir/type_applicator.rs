use std::collections::{HashMap, HashSet};
use anyhow::{Context, Result, bail};
use crate::ir::compilation_state::{CompilationState, SpecKey};
use crate::ir::ir_types::SpecAbi;
use crate::ir::ref_count_optimizer::RefCountOptimizer;
use crate::ir::namespaces::{Namespaces, CORE_NAMESPACE_NAME};

use super::instructions::{Function, InferredField, Instruction, SsaInfo, Terminator};
use super::ir_types::{BlockId, Constant, FunctionId, Rep, SsaId, Type, TypeRep, TypedValue};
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
        let self_results: HashSet<SsaId> = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| {
                let (callee, dest) = match i {
                    Instruction::Call { func, dest, .. } =>
                        (ns.lookup_ssa_info(func).and_then(|si| si.function_id)?, dest),
                    Instruction::DirectCall { func, dest, .. } => (*func, dest),
                    _ => return None,
                };
                let original = ns.clone_origins.get(&callee).copied().unwrap_or(callee);
                (original == self_original).then_some(dest.id)
            })
            .collect();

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
                            // An `Any` arg that is itself the result of a
                            // self-call is different: the AI DECLINED to type
                            // it (recursion fixpoint — tak's outer call takes
                            // inner recursive results), no foreign type flows.
                            // Keep the DirectCall + checked coercion there;
                            // sending it dynamic cost tak 2× in the A/B. Any
                            // other `Any` (an untyped record field, a dynamic
                            // call's result) can hold a value of another type
                            // and takes the general arm.
                            let self_call_fits = is_self_recursive
                                && args.len() == f.params.len()
                                && args.iter().zip(f.params.iter()).all(|(a, p)| {
                                    let t = ns.lookup_ssa_type(a).cloned()
                                        .unwrap_or(Type::Any);
                                    (t == Type::Any && self_results.contains(a)) || t.is_subtype_of(p.ty())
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

        // Remove LoadGlobal instructions that produced now-dead func SSAs. A
        // Retain/Release of the SSA is not a use — the RefCountOptimizer
        // re-derives them, and on the runtime-specialization path it has
        // already run once, so counting its Release kept a `runtime_get_var`
        // per call in front of every rewritten DirectCall.
        for dead_ssa in &dead_func_ssas {
            let still_used = f.blocks.iter().any(|bb| {
                bb.instructions.iter().any(|instr|
                    !matches!(instr, Instruction::Retain { .. } | Instruction::Release { .. })
                        && instr.uses().contains(dead_ssa))
                    || matches!(&bb.terminator, Terminator::Return { value } if value == dead_ssa)
            });
            if !still_used {
                for bb in &mut f.blocks {
                    bb.instructions.retain(|instr| {
                        instr.dest().map(|d| d.id) != Some(*dead_ssa)
                            && !matches!(instr,
                                Instruction::Retain { value } | Instruction::Release { value }
                                    if value == dead_ssa)
                    });
                }
            }
        }

    }

    /// Fix (b), the RESULT half: make the IR say what representation each call
    /// seam actually DELIVERS, instead of letting codegen reconcile it inline.
    ///
    /// `normalize_operand_reps` below covers what an instruction REQUIRES of
    /// its operands. This covers the other direction, and it is where the bulk
    /// of `one-abi-source-of-truth.md` group B lived: three seams, each of
    /// which produces a value in a rep that has nothing to do with the rep the
    /// dest was inferred at.
    ///
    /// | seam | delivers |
    /// | --- | --- |
    /// | `Call` (trampoline / `runtime_specialize_and_call`) | always a boxed ptr |
    /// | `MethodCall` (dynamic dispatch) | always a boxed ptr |
    /// | `DirectCall` | the CALLEE's return rep — [`TypeRep::of_return`] |
    ///
    /// The first two are all-ptr **by construction**: they exist precisely
    /// because the callee was not statically resolvable, so the ABI is
    /// `AllBoxed` whatever the callee turns out to be. That is why §4.3's open
    /// question — "can the IR name a boundary whose callee is unknown until
    /// runtime?" — needs no new instruction: `Call` and `MethodCall` already
    /// ARE those boundaries, and their rep is known even though their callee
    /// is not.
    ///
    /// **The rewrite keeps the ORIGINAL dest id and its `TypeRep`**, and gives
    /// the seam a fresh SSA at the rep it really produces. Nothing downstream
    /// moves — not a use, not a phi input, not a terminator — so this pass
    /// cannot perturb the typing that `apply_types` just finished, which is
    /// the property that makes it safe to run this late.
    ///
    /// **What it fixes, with a control.** `(if s (if p true (recur)) false)`
    /// — a boolean search walk — failed to runtime-specialize with "PHI node
    /// operands are not the same type", `i1` against the recursive call's
    /// boxed dest, on the dynamic path only. That is this pass's case exactly:
    /// the seam delivers `Any^boxed` into a dest inferred `Bool^Native`, and
    /// codegen had no instruction telling it to reconcile them. Verified by
    /// running the repro at the previous commit (fails) and here (passes), not
    /// by assuming the change was responsible.
    ///
    /// **Measured, not assumed: 34 fixups across the lib suite**, in both
    /// directions — `Int`/`Bool`/`Char` arriving boxed into a native dest, and
    /// one native `Int` arriving into an `Any^boxed` dest. The common paths are
    /// untouched: a boxed dest coerces `Elide`, and so does a `DirectCall`
    /// whose dest already sits at the callee's return rep, which is why the ABI
    /// corpus is byte-identical.
    ///
    /// **The landing must be an SSA, not a codegen-invented value.** A seam
    /// result is owned (+1): `runtime_method_dispatch` passes the callee's
    /// return value straight through, and a compiled function returns an owned
    /// reference. An unbox that discards the box needs that box released, and
    /// `RefCountOptimizer` is keyed on `SsaId`, so it can only place that
    /// release for a value the IR names. Same argument as
    /// `normalize_operand_reps` below — refcount correctness, not tidiness.
    pub fn normalize_seam_results(cs: &mut CompilationState, f: &mut Function) -> Result<()> {
        struct Fixup {
            block_idx: usize,
            instr_idx: usize,
            seam_dest: TypedValue,
            landing: Instruction,
        }
        let mut fixups: Vec<Fixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                let (dest, delivered) = match instr {
                    Instruction::Call { dest, .. } | Instruction::MethodCall { dest, .. } =>
                        (dest, TypeRep::boxed(dest.ty.ty.clone())),
                    Instruction::DirectCall { dest, func, .. } => {
                        // A SELF-call must read `f`, not `cs`: `f` is a clone
                        // held outside the namespace until this pipeline ends,
                        // and `apply_types` has already finalized its return
                        // type (and fixed up self-call dests to match), while
                        // the copy still in `cs.functions` is pre-inference.
                        let ret = if *func == f.id {
                            f.return_type.clone()
                        } else {
                            match cs.functions.get(func) {
                                Some(callee) => callee.return_type.clone(),
                                None => continue,
                            }
                        };
                        (dest, TypeRep::of_return(&ret))
                    }
                    _ => continue,
                };

                // The one resolver, so a seam cannot drift from the decision
                // `coerce()` makes anywhere else.
                let action = coerce(&delivered, &dest.ty).with_context(|| format!(
                    "normalize_seam_results: {} arrives as {delivered} but its dest \
                     was inferred at {}", dest.id, dest.ty))?;
                if action == CoerceAction::Elide {
                    continue;
                }

                let seam_id = SsaId(cs.next_ssa_id);
                cs.next_ssa_id += 1;
                cs.set_ssa_type_and_rep(seam_id, delivered.clone());

                let landing = match action {
                    CoerceAction::Box =>
                        Instruction::Box { dest: dest.clone(), value: seam_id },
                    CoerceAction::UnboxChecked =>
                        Instruction::Unbox {
                            dest: dest.clone(),
                            value: seam_id,
                            expected_type: dest.ty.ty.clone(),
                        },
                    CoerceAction::Coerce { from, to } =>
                        Instruction::Coerce { dest: dest.clone(), value: seam_id, from, to },
                    CoerceAction::Elide => unreachable!("elide returned early"),
                };

                fixups.push(Fixup {
                    block_idx,
                    instr_idx,
                    seam_dest: TypedValue::with_rep(seam_id, delivered),
                    landing,
                });
            }
        }

        // Reverse order keeps the earlier indices valid while inserting.
        for fx in fixups.into_iter().rev() {
            match &mut f.blocks[fx.block_idx].instructions[fx.instr_idx] {
                Instruction::Call { dest, .. }
                | Instruction::MethodCall { dest, .. }
                | Instruction::DirectCall { dest, .. } => *dest = fx.seam_dest,
                other => unreachable!("fixup index no longer points at a call seam: {other}"),
            }
            f.blocks[fx.block_idx].instructions.insert(fx.instr_idx + 1, fx.landing);
        }

        Ok(())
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
        /// Which operand slot of an instruction a fixup rewires.
        enum Slot {
            StoreGlobalVal,
            CallArg(usize),
            MethodArg(usize),
            PrimOpArg(usize),
            RecordArg(usize),
        }
        struct Fixup {
            block_idx: usize,
            instr_idx: usize,
            slot: Slot,
            coercion: Instruction,
            new_val: SsaId,
        }
        let mut fixups: Vec<Fixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                // Extend HERE as the remaining boxed-operand sites move off
                // codegen's inline boxing (`MakeVector`/`MakeMap`/`MakeSet`,
                // `MakeRecord`, and the map/set primop receivers).
                let required: Vec<(Slot, SsaId)> = match instr {
                    Instruction::StoreGlobal { val_id, .. } =>
                        vec![(Slot::StoreGlobalVal, *val_id)],
                    // A1/A2 — the two seams whose ABI is all-ptr BY
                    // CONSTRUCTION, the operand-side mirror of
                    // `normalize_seam_results`. Dynamic dispatch and the
                    // trampoline exist precisely because the callee was not
                    // statically resolvable, so every argument crosses as a
                    // `*mut LispValLayout` whatever the callee turns out to
                    // be. `normalize_call_args` cannot cover these: it needs a
                    // callee's declared param reps, and here there is no
                    // callee to ask.
                    Instruction::MethodCall { args, .. } => args.iter().enumerate()
                        .map(|(i, a)| (Slot::MethodArg(i), *a)).collect(),
                    Instruction::Call { args, .. } => args.iter().enumerate()
                        .map(|(i, a)| (Slot::CallArg(i), *a)).collect(),
                    // The map/set receivers, which hand their operand straight
                    // to a runtime helper — see `Operator::boxed_arg_slots` for
                    // why this is its own table and not read off
                    // `required_arg_types`.
                    Instruction::PrimOp { op, args, .. } => op.boxed_arg_slots().iter()
                        .filter_map(|&i| args.get(i).map(|a| (Slot::PrimOpArg(i), *a)))
                        .collect(),
                    // A record field slot is a `*mut LispValLayout`, and
                    // `runtime_record_new` BORROWS the array (it increfs each
                    // field itself) — so a box invented inside codegen was
                    // rc 1 + 1 with a single owner: the measured
                    // one-box-per-native-field leak (92.8 MB at 200k
                    // records). The IR Box gets its release from
                    // RefCountOptimizer. Blocked until 2026-08-25 because the
                    // release it enabled EXPOSED the duplicate-operand double
                    // release (`(* r r)` = `Mul(%r, %r)` → two Releases at
                    // one last use), fixed in `insert_ref_count_instr`.
                    Instruction::MakeRecord { args, .. } => args.iter().enumerate()
                        .map(|(i, a)| (Slot::RecordArg(i), *a)).collect(),
                    _ => continue,
                };

                for (slot, val_id) in required {
                    let Some(info) = cs.lookup_ssa_info(&val_id) else { continue };
                    let from = TypeRep { ty: info.ty.clone(), rep: info.rep };
                    let to = TypeRep::boxed(info.ty.clone());

                    // Consult the one resolver, so this cannot drift from the
                    // decision `coerce()` makes anywhere else.
                    match coerce(&from, &to).with_context(|| format!(
                        "normalize_operand_reps: {val_id} into an instruction \
                         that requires a boxed operand"))?
                    {
                        CoerceAction::Elide => continue,
                        CoerceAction::Box => {
                            let boxed_id = SsaId(cs.next_ssa_id);
                            cs.next_ssa_id += 1;
                            cs.set_ssa_type_and_rep(boxed_id, to.clone());
                            fixups.push(Fixup {
                                block_idx,
                                instr_idx,
                                slot,
                                coercion: Instruction::Box {
                                    dest: TypedValue::boxed(boxed_id, to.ty.clone()),
                                    value: val_id,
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
        }

        // Apply per INSTRUCTION, in reverse. Grouping matters: one instruction
        // can have several operands fixed (a 3-arg MethodCall), and inserting
        // a coercion at `instr_idx` shifts the instruction itself down — so
        // every slot has to be rewired BEFORE the first insert, or the second
        // fixup would patch the coercion it just inserted.
        let mut end = fixups.len();
        while end > 0 {
            let (bi, ii) = (fixups[end - 1].block_idx, fixups[end - 1].instr_idx);
            let mut start = end;
            while start > 0
                && fixups[start - 1].block_idx == bi
                && fixups[start - 1].instr_idx == ii
            {
                start -= 1;
            }

            for fx in &fixups[start..end] {
                match (&mut f.blocks[bi].instructions[ii], &fx.slot) {
                    (Instruction::StoreGlobal { val_id, .. }, Slot::StoreGlobalVal) =>
                        *val_id = fx.new_val,
                    (Instruction::Call { args, .. }, Slot::CallArg(k)) =>
                        args[*k] = fx.new_val,
                    (Instruction::MethodCall { args, .. }, Slot::MethodArg(k)) =>
                        args[*k] = fx.new_val,
                    (Instruction::PrimOp { args, .. }, Slot::PrimOpArg(k)) =>
                        args[*k] = fx.new_val,
                    (Instruction::MakeRecord { args, .. }, Slot::RecordArg(k)) =>
                        args[*k] = fx.new_val,
                    (other, _) => unreachable!(
                        "operand fixup no longer points at its instruction: {other}"),
                }
            }
            for fx in fixups[start..end].iter().rev() {
                f.blocks[bi].instructions.insert(ii, fx.coercion.clone());
            }
            end = start;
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
        let declared_param = |p: &TypedValue| TypeRep { ty: p.ty.ty.widen_consts(), rep: p.ty.rep };

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                let (param_types, args): (Vec<TypeRep>, &Vec<SsaId>) = match instr {
                    Instruction::DirectCall { func, args, .. } => match cs.functions.get(func) {
                        Some(target_fn) => (target_fn.params.iter().map(declared_param).collect(), args),
                        None => continue,
                    },
                    Instruction::Call { func, args, .. } => {
                        let Some(SsaInfo { function_id: Some(f_id), .. }) = cs.lookup_ssa_info(func).cloned()
                            else { continue };
                        match cs.functions.get(&f_id) {
                            Some(target_fn) => (target_fn.params.iter().map(declared_param).collect(), args),
                            None => continue,
                        }
                    }
                    Instruction::NativeCall { func, args, .. } => match cs.native_functions.get(func) {
                        Some(nat_fn) => (nat_fn.params.iter().map(|(_, ctype)| ctype.type_rep()).collect(), args),
                        None => continue,
                    },
                    _ => continue,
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
                Instruction::DirectCall { args, .. }
                | Instruction::Call { args, .. }
                | Instruction::NativeCall { args, .. } => *args = fixup.new_args,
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
    pub fn apply_types(ns: &mut CompilationState, nss: &Namespaces, f: &mut Function, abi: SpecAbi) {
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

        // §5e: a `Numeric` that survives to here means an arithmetic PrimOp
        // ran on operands inference could not type as numbers — boxed `Any`,
        // a union — so there is no static flavor. It used to resolve to Int,
        // the boxed-fallback flavor, which made `(+ a b)` on two `Any` values
        // trap the moment one held a Float. The op now goes back to the
        // method table as a `MethodCall` the runtime dispatches on the
        // operands' tags (compiling the operator wrapper for those types on a
        // miss, so mixed numerics and user `Arith` impls both work), with an
        // honestly `Any^boxed` dest. A comparison has a `Bool` dest, so its
        // operands carry the same signal: when their numeric flavor is
        // `Numeric` the `<` used to take the Int flavor and trap on a Float
        // (`sort-by` with Float keys through a captured key fn); it now
        // dispatches the same way, landing the boxed result into the
        // comparison's own native `Bool` dest through a checked `Unbox` — the
        // dest keeps its rep, so a `Branch` reading it (invisible to the
        // RefCountOptimizer, which is why the builder only gives a BOXED
        // condition a `Truthy` use) is not left reading a released box. A
        // `Numeric` on
        // anything else — a `First`
        // over a `List(Numeric)` — still resolves to Int, keeping the
        // instruction's forced rep (`runtime_poly_first` returns a pointer
        // whatever the type says). Must run before the return-type join below
        // so f.return_type is never Numeric.
        for bb in &mut f.blocks {
            let mut ii = 0;
            while ii < bb.instructions.len() {
                let rewrite = match &bb.instructions[ii] {
                    Instruction::PrimOp { dest, op, args } => {
                        let dynamic_result = match op {
                            Operator::Lt | Operator::Gt | Operator::Le | Operator::Ge => {
                                let arg_types: Vec<Type> = args.iter()
                                    .map(|a| ns.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                    .collect();
                                (Operator::numeric_flavor(&arg_types) == Type::Numeric).then_some(Type::Bool)
                            }
                            _ => (dest.ty.ty == Type::Numeric).then_some(Type::Any),
                        };
                        dynamic_result
                            .and_then(|ty| op.name().and_then(|n| nss.resolve_fqs(CORE_NAMESPACE_NAME, n)).map(|m| (ty, m)))
                            .map(|(ty, method)| (ty, method, dest.clone(), args.clone()))
                    }
                    _ => None,
                };
                if let Some((ty, method, dest, args)) = rewrite {
                    if ty == Type::Bool {
                        let boxed = TypedValue::with_rep(SsaId(ns.next_ssa_id), TypeRep::boxed(Type::Bool));
                        ns.next_ssa_id += 1;
                        ns.set_ssa_type_and_rep(boxed.id, boxed.ty.clone());
                        bb.instructions[ii] = Instruction::MethodCall { dest: boxed.clone(), method, args };
                        bb.instructions.insert(ii + 1, Instruction::Unbox { dest, value: boxed.id, expected_type: Type::Bool });
                        ii += 2;
                    } else {
                        let dest = TypedValue::with_rep(dest.id, TypeRep::boxed(Type::Any));
                        ns.set_ssa_type_and_rep(dest.id, dest.ty.clone());
                        bb.instructions[ii] = Instruction::MethodCall { dest, method, args };
                        ii += 1;
                    }
                    continue;
                }
                let i = &mut bb.instructions[ii];
                ii += 1;
                if !i.dest().is_some_and(|d| d.ty.ty == Type::Numeric) {
                    continue;
                }
                let rep = i.dest_rep(&Type::Int);
                if let Some(dest) = i.dest_mut() {
                    dest.ty = TypeRep { ty: Type::Int, rep };
                    ns.set_ssa_type_and_rep(dest.id, dest.ty.clone());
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
            // A function that never returns (every path traps or aborts)
            // still has a signature: the boxed value nothing reads.
            f.return_type = if return_type == Type::Bottom { Type::Any } else { return_type.clone() };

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
                    let from = ns.lookup_ssa_info(value)
                        .map(|i| TypeRep { ty: i.ty.clone(), rep: i.rep })
                        .unwrap_or_else(|| TypeRep::boxed(Type::Any));
                    let to = ns.lookup_ssa_info(&dest.id)
                        .map(|i| TypeRep { ty: i.ty.clone(), rep: i.rep })
                        .unwrap_or_else(|| dest.ty.clone());
                    let (vty, dty) = (from.ty.clone(), to.ty.clone());
                    let action = match coerce(&from, &to)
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
                ns.inspected_values.insert(*value);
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

    fn prune_decided_branches(ns: &CompilationState, f: &mut Function) {
        let decided: Vec<(BlockId, BlockId)> = f.blocks.iter()
            .filter_map(|bb| ns.decided_branch(bb).map(|target| (bb.id, target)))
            .collect();
        if decided.is_empty() {
            return;
        }
        let live = ns.live_blocks(f);
        let mut cut: Vec<(BlockId, BlockId)> = Vec::new();
        for (id, target) in decided {
            if let Some(bb) = f.find_block_mut(id) {
                cut.extend(bb.terminator
                    .successors()
                    .into_iter().filter(|s| *s != target)
                    .map(|s| (id, s)));
                bb.terminator = Terminator::Jump { target };
            }
        }
        f.blocks.retain(|bb| live.contains(&bb.id));
        for bb in &mut f.blocks {
            let id = bb.id;
            for i in &mut bb.instructions {
                if let Instruction::Phi { incoming, .. } = i {
                    incoming.retain(|(_, pred)| live.contains(pred) && !cut.contains(&(*pred, id)));
                }
            }
        }
    }

    /// A proved Bool (`Type::BoolConst`) has done its job once the branches
    /// it decides are pruned. Every type of this function goes back to plain
    /// `Bool` here, so no later pass and no codegen arm ever meets one.
    fn widen_bool_consts(ns: &mut CompilationState, f: &mut Function) {
        let widen = |ns: &mut CompilationState, tv: &mut TypedValue| {
            if tv.ty.ty.has_consts() {
                tv.ty.ty = tv.ty.ty.widen_consts();
            }
            if let Some(info) = ns.ssa_types.get_mut(&tv.id) {
                if info.ty.has_consts() {
                    info.ty = info.ty.widen_consts();
                }
            }
        };
        for param in &mut f.params {
            widen(ns, param);
        }
        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                if let Some(dest) = i.dest_mut() {
                    widen(ns, dest);
                }
            }
        }
        f.return_type = f.return_type.widen_consts();
    }

    fn surviving_bool_const(ns: &CompilationState, f: &Function) -> Option<SsaId> {
        let leaked = |tv: &TypedValue| tv.ty.ty.has_consts()
            || ns.lookup_ssa_type(&tv.id).is_some_and(Type::has_consts);
        f.params.iter()
            .chain(f.blocks.iter().flat_map(|bb| bb.instructions.iter()).filter_map(|i| i.dest()))
            .find(|tv| leaked(tv))
            .map(|tv| tv.id)
    }

    /// **The applicator pass pipeline.**
    ///
    /// Used by two call chains: 
    ///  - here (build time) and in
    ///  - `CodeGen::runtime_specialize` (for clones minted during EXECUTION). 
    pub fn run_pipeline(
        ns: &mut CompilationState,
        nss: &Namespaces,
        f: &mut Function,
        abi: SpecAbi,
        spec_cache: &HashMap<SpecKey, FunctionId>,
    ) -> Result<()> {
        Self::prune_decided_branches(ns, f);
        Self::rewrite_calls(ns, nss, f, spec_cache);
        Self::widen_bool_consts(ns, f);
        Self::apply_types(ns, nss, f, abi);
        // Right after apply_types, which finalizes the types it reports: an
        // `(inferred-type e)` inside a lambda reached only through runtime
        // specialization would otherwise hit codegen's unreachable! arm.
        Self::lower_inferred_type(ns, nss, f);
        if abi == SpecAbi::AllBoxed {
            Self::normalize_boxed_return(ns, f);
        }
        Self::insert_numeric_coercions(ns, nss, f);
        Self::normalize_call_args(ns, f)?;
        // A TypeAssert (an annotated param) or a Narrow (occurrence narrowing,
        // present in every `(if s …)` body a HOF pulls through) surviving into
        // codegen hits its unreachable! arm.
        Self::lower_type_asserts(ns, f)?;
        // The rep reconciliation does NOT belong here — see `finalize_reps`,
        // which must run as a second sweep once EVERY function has been
        // through this one.
        if let Some(id) = Self::surviving_bool_const(ns, f) {
            bail!("{}: a proved Bool survived the applicator on {id}", f.name);
        }
        Ok(())
    }

    /// The rep-reconciliation sweep: make every instruction's operands and
    /// every call seam's result agree with the representation they are
    /// actually given.
    ///
    /// **Why this is a second sweep and not the tail of [`run_pipeline`].**
    /// A `DirectCall`'s result arrives in the CALLEE's return rep, and a
    /// function's return type is only finalized by its own `apply_types`. In
    /// one interleaved pass the answer depends on HashMap iteration order: a
    /// caller visited before its callee reads a stale `Any`, decides the
    /// result arrives boxed, and inserts an `Unbox` in front of a native
    /// `i64`. That is not a hypothetical — it is what the first version of
    /// this did, and codegen already knew the rule, one loop away, in
    /// `emit_function_batch`: *declare ALL signatures first, because
    /// `apply_types` finalizes the return type the signature uses.*
    ///
    /// Results before operands, because an instruction can only require a rep
    /// of an operand that some earlier instruction produced.
    ///
    /// MUST precede `RefCountOptimizer`: the whole reason this boxing lives in
    /// the IR is so the RC pass can see it, and it is keyed on `SsaId`, so it
    /// cannot see a value codegen invented (one-abi-source-of-truth.md §4.2).
    pub fn finalize_reps(ns: &mut CompilationState, f: &mut Function) -> Result<()> {
        Self::normalize_seam_results(ns, f)?;
        Self::normalize_operand_reps(ns, f)?;
        Ok(())
    }

    /// Apply types to every function that is not finished yet. Originals get
    /// register_and_normalize, entry functions and clones get full
    /// rewrite_calls + apply_types.
    ///
    /// A function in `finished_functions` is skipped: an emitted clone's
    /// machine code is final, and an original is a template whose pristine
    /// `lowered_ir` is what gets cloned. `TANTALISP_CHECK_FINISHED=1` turns
    /// on [`Self::check_finished`], which re-applies the skipped ones too and
    /// fails if that would have changed anything.
    pub fn apply_all(
        ns: &mut CompilationState,
        nss: &Namespaces,
        spec_cache: &HashMap<SpecKey, FunctionId>,
    ) -> Result<()> {
        let func_ids: Vec<FunctionId> = ns.functions.keys().copied().collect();
        let mut rep_sweep: Vec<FunctionId> = Vec::new();
        let mut skipped: Vec<FunctionId> = Vec::new();

        for func_id in func_ids {
            let is_entry = ns.functions.get(&func_id)
                .map(|f| f.is_entry_point()).unwrap_or(false);
            if !is_entry && ns.finished_functions.contains(&func_id) {
                skipped.push(func_id);
                continue;
            }
            #[cfg(test)]
            { *ns.type_applications.entry(func_id).or_insert(0) += 1; }
            if Self::apply_one(ns, nss, func_id, SpecAbi::Canonical, spec_cache)? {
                rep_sweep.push(func_id);
            }
        }

        // SECOND SWEEP — every function above has now finalized its return
        // type, so a call seam can finally be told what rep it delivers. See
        // `finalize_reps` for why this cannot be folded into the loop above.
        for func_id in rep_sweep {
            let mut function = ns.functions.get(&func_id).unwrap().clone();
            Self::finalize_reps(ns, &mut function)?;
            ns.functions.insert(func_id, function);
        }

        if check_finished_enabled() {
            Self::check_finished(ns, nss, spec_cache, &skipped);
        }

        Ok(())
    }

    /// The first sweep for one function; true when it also needs the rep
    /// sweep (an entry point or a clone).
    fn apply_one(
        ns: &mut CompilationState,
        nss: &Namespaces,
        func_id: FunctionId,
        abi: SpecAbi,
        spec_cache: &HashMap<SpecKey, FunctionId>,
    ) -> Result<bool> {
        let is_entry = ns.functions.get(&func_id)
            .map(|f| f.is_entry_point()).unwrap_or(false);
        let is_clone = ns.clone_origins.contains_key(&func_id);

        if is_entry || is_clone {
            let mut function = ns.functions.get(&func_id).unwrap().clone();
            Self::run_pipeline(ns, nss, &mut function, abi, spec_cache)?;
            ns.functions.insert(func_id, function);
            return Ok(true);
        }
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
        Ok(false)
    }

    /// The checking mode for the skip in [`Self::apply_all`]: put every
    /// skipped function through type application and the refcount pass again,
    /// as every form used to, and panic if anything a later compilation can
    /// read comes out different:
    ///
    /// - an original: all of it (a clone is minted from it, the backward
    ///   solver and `track_closures` read its blocks);
    /// - a clone: nothing of its own. Its blocks were emitted once and are
    ///   never read again, and the signature recorded when they were emitted
    ///   is the one that describes the machine code. Applying types to
    ///   blocks that have already been through the pipeline is not
    ///   idempotent: it can widen a union return type to `Any`, and it can
    ///   flip the return representation from boxed to native, which is how
    ///   a later form came to read a returned pointer as an integer
    ///   (`benchmarks/suite/deriv` and `browse`, before the skip). A clone is
    ///   still re-applied here, for what that does to the facts below;
    /// - the type, rep and function identity of every SSA value that is not
    ///   a parameter or a result inside one of those clones;
    /// - every global binding.
    ///
    /// The state is restored afterwards, so a session behaves the same with
    /// the mode on.
    pub(crate) fn check_finished(
        ns: &mut CompilationState,
        nss: &Namespaces,
        spec_cache: &HashMap<SpecKey, FunctionId>,
        skipped: &[FunctionId],
    ) {
        let abis: HashMap<FunctionId, SpecAbi> = ns.specialization_cache.iter()
            .map(|(key, id)| (*id, key.abi()))
            .collect();
        // A clone whose cache entry was purged can only be reached by code
        // that is already emitted; its ABI is no longer recorded anywhere.
        let checked: Vec<(FunctionId, SpecAbi)> = skipped.iter()
            .filter_map(|id| match (ns.clone_origins.contains_key(id), abis.get(id)) {
                (true, Some(abi)) => Some((*id, *abi)),
                (true, None) => None,
                (false, _) => Some((*id, SpecAbi::Canonical)),
            })
            .collect();

        let readable = |ns: &CompilationState, id: &FunctionId| -> String {
            if ns.clone_origins.contains_key(id) { String::new() } else { format!("{:?}", ns.functions[id]) }
        };
        let clone_body = |ns: &CompilationState, out: &mut std::collections::HashSet<SsaId>| {
            for (id, _) in checked.iter().filter(|(id, _)| ns.clone_origins.contains_key(id)) {
                let f = &ns.functions[id];
                out.extend(f.params.iter().map(|p| p.id));
                out.extend(f.blocks.iter()
                    .flat_map(|bb| bb.instructions.iter())
                    .filter_map(|i| i.dest().map(|d| d.id)));
            }
        };

        let functions_before: Vec<(FunctionId, Function)> = checked.iter()
            .map(|(id, _)| (*id, ns.functions[id].clone()))
            .collect();
        let readable_before: Vec<String> = checked.iter().map(|(id, _)| readable(ns, id)).collect();
        let ssa_before = ns.ssa_types.clone();
        let globals_before = ns.globals.clone();
        let next_ssa_before = ns.next_ssa_id;
        let mut private = std::collections::HashSet::new();
        clone_body(ns, &mut private);

        let mut changes: Vec<String> = Vec::new();
        let mut rep_sweep: Vec<FunctionId> = Vec::new();
        for (id, abi) in &checked {
            match Self::apply_one(ns, nss, *id, *abi, spec_cache) {
                Ok(true) => rep_sweep.push(*id),
                Ok(false) => {}
                Err(e) => changes.push(format!("{id}: type application fails now: {e}")),
            }
        }
        for id in rep_sweep {
            let mut function = ns.functions[&id].clone();
            if let Err(e) = Self::finalize_reps(ns, &mut function) {
                changes.push(format!("{id}: the rep sweep fails now: {e}"));
            }
            ns.functions.insert(id, function);
        }
        for (id, _) in &checked {
            let mut function = ns.functions[id].clone();
            if let Err(e) = RefCountOptimizer::run(&mut function) {
                changes.push(format!("{id}: the refcount pass fails now: {e}"));
            }
            ns.functions.insert(*id, function);
        }
        clone_body(ns, &mut private);

        for ((id, _), before) in checked.iter().zip(&readable_before) {
            let after = readable(ns, id);
            if *before != after {
                changes.push(format!("function {id} changed\n--- finished\n{before}\n--- re-applied\n{after}"));
            }
        }
        for (id, before) in ssa_before.iter().filter(|(id, _)| !private.contains(id)) {
            let after = ns.ssa_types.get(id);
            if after.map(|a| format!("{a:?}")) != Some(format!("{before:?}")) {
                changes.push(format!("{id}: {before:?} became {after:?}"));
            }
        }
        for (sym, before) in &globals_before {
            let after = ns.globals.get(sym);
            if after.map(|a| format!("{a:?}")) != Some(format!("{before:?}")) {
                changes.push(format!("global {}: {before:?} became {after:?}", before.name));
            }
        }

        for (id, function) in functions_before {
            ns.functions.insert(id, function);
        }
        ns.ssa_types = ssa_before;
        ns.globals = globals_before;
        ns.next_ssa_id = next_ssa_before;

        if !changes.is_empty() {
            panic!("TANTALISP_CHECK_FINISHED: re-applying types to finished functions changed {} thing(s):\n{}",
                changes.len(), changes.join("\n"));
        }
    }
}

/// `TANTALISP_CHECK_FINISHED=1`, read once.
fn check_finished_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("TANTALISP_CHECK_FINISHED").is_ok_and(|v| !v.is_empty() && v != "0"))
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

    // ===== Seam results (fix (b), A3) =====

    /// The trampoline hands back a boxed ptr whatever the callee is, but
    /// `apply_types` records a `Call` dest at the return type's CANONICAL rep.
    /// That disagreement used to be reconciled inside codegen by
    /// `land_boxed_result`; it is now an `Unbox` the IR can see.
    ///
    /// The property that makes the rewrite safe is asserted explicitly: the
    /// ORIGINAL dest id survives, at its original rep, so no downstream use,
    /// phi input or terminator has to move.
    #[test]
    fn normalize_seam_results_unboxes_a_native_dest_at_the_trampoline() {
        let mut ns = CompilationState::new();
        ns.set_ssa_type(SsaId(0), Type::Function {
            params: vec![],
            return_type: Box::new(Type::Int),
        });
        ns.set_ssa_type_and_rep(SsaId(1), TypeRep::native(Type::Int));
        ns.next_ssa_id = 2;

        let mut f = one_block_fn(
            vec![Instruction::Call {
                dest: TypedValue::with_rep(SsaId(1), TypeRep::native(Type::Int)),
                func: SsaId(0),
                args: vec![],
                packed: false,
            }],
            SsaId(1),
        );

        TypeApplicator::normalize_seam_results(&mut ns, &mut f).unwrap();

        let instrs = &f.blocks[0].instructions;
        assert_eq!(instrs.len(), 2, "one landing instruction added");
        let seam_id = match &instrs[0] {
            Instruction::Call { dest, .. } => {
                assert_eq!(dest.ty, TypeRep::boxed(Type::Int),
                    "the seam now SAYS it delivers a boxed ptr");
                assert_ne!(dest.id, SsaId(1), "the seam got a fresh SSA");
                dest.id
            }
            other => panic!("expected Call, got {other:?}"),
        };
        match &instrs[1] {
            Instruction::Unbox { dest, value, expected_type } => {
                assert_eq!(*value, seam_id);
                assert_eq!(dest.id, SsaId(1), "the ORIGINAL dest id is preserved");
                assert_eq!(dest.ty, TypeRep::native(Type::Int));
                assert_eq!(*expected_type, Type::Int);
            }
            other => panic!("expected Unbox, got {other:?}"),
        }
        // Nothing downstream had to move.
        assert!(matches!(f.blocks[0].terminator,
            Terminator::Return { value } if value == SsaId(1)));
    }

    /// A `DirectCall` arrives in the CALLEE's return rep, so an `Any`-returning
    /// callee feeding a native dest needs the same landing — and this is the
    /// case that proves the pass reads the callee rather than assuming boxed.
    #[test]
    fn normalize_seam_results_reads_the_callees_return_rep() {
        let mut ns = CompilationState::new();
        let mut callee = fn_with_params(1, vec![]);
        callee.return_type = Type::Any; // canonical rep: Boxed
        ns.functions.insert(FunctionId(1), callee);
        ns.set_ssa_type_and_rep(SsaId(0), TypeRep::native(Type::Int));
        ns.next_ssa_id = 1;

        let mut f = one_block_fn(
            vec![Instruction::DirectCall {
                dest: TypedValue::with_rep(SsaId(0), TypeRep::native(Type::Int)),
                func: FunctionId(1),
                args: vec![],
            }],
            SsaId(0),
        );

        TypeApplicator::normalize_seam_results(&mut ns, &mut f).unwrap();
        assert_eq!(f.blocks[0].instructions.len(), 2);
        assert!(matches!(&f.blocks[0].instructions[1], Instruction::Unbox { dest, .. }
            if dest.id == SsaId(0)));
    }

    /// The invariant that keeps the blast radius at zero: a `DirectCall` whose
    /// dest ALREADY sits at the callee's return rep is left completely alone.
    /// That is almost every call in a compiled program, and it is why the ABI
    /// corpus is byte-identical across this change.
    #[test]
    fn normalize_seam_results_leaves_an_agreeing_direct_call_untouched() {
        let mut ns = CompilationState::new();
        let mut callee = fn_with_params(1, vec![]);
        callee.return_type = Type::Int; // canonical rep: Native
        ns.functions.insert(FunctionId(1), callee);
        ns.set_ssa_type_and_rep(SsaId(0), TypeRep::native(Type::Int));
        ns.next_ssa_id = 1;

        let mut f = one_block_fn(
            vec![Instruction::DirectCall {
                dest: TypedValue::with_rep(SsaId(0), TypeRep::native(Type::Int)),
                func: FunctionId(1),
                args: vec![],
            }],
            SsaId(0),
        );

        TypeApplicator::normalize_seam_results(&mut ns, &mut f).unwrap();
        assert_eq!(f.blocks[0].instructions.len(), 1, "no landing for an agreeing seam");
        assert!(matches!(&f.blocks[0].instructions[0],
            Instruction::DirectCall { dest, .. } if dest.id == SsaId(0)));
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

    #[test]
    fn narrow_of_a_boxed_scalar_lowers_to_a_checked_unbox() {
        // `(if m (g n m) 0)` where m is Int^Boxed (an AllBoxed clone's param, a
        // record field, a `count` dest): the Narrow dest is Int in the canonical
        // rep, so comparing canonical reps of the TYPES elided the narrow and
        // aliased a boxed ptr into every use normalize_call_args had already
        // judged native — the Tetris "ptr passed where the callee declares i1".
        let mut ns = CompilationState::new();
        ns.set_ssa_type_and_rep(SsaId(0), TypeRep::boxed(Type::Int));
        ns.set_ssa_type(SsaId(1), Type::Int);

        let mut f = one_block_fn(
            vec![Instruction::Narrow { dest: tv(1, Type::Int), value: SsaId(0), truthy: true }],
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
