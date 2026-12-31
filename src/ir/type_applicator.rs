use std::collections::HashMap;
use super::instructions::{Function, Instruction, CompilationState, SsaInfo, Terminator};
use super::ir_types::{BlockId, FunctionId, SsaId, SpecKey, Type, TypedValue};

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
        f: &mut Function,
        spec_cache: &HashMap<SpecKey, (FunctionId, Type)>,
    ) {
        let self_original = ns.clone_origins.get(&f.id).copied().unwrap_or(f.id);
        let mut dead_func_ssas: Vec<SsaId> = Vec::new();

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                match i {
                    Instruction::Call { func, args, dest } => {
                        if let Some(SsaInfo { function_id: Some(f_id), .. }) =
                            ns.lookup_ssa_info(func).cloned()
                        {
                            let original = ns.clone_origins.get(&f_id).copied().unwrap_or(f_id);
                            let is_self_recursive = original == self_original;

                            if is_self_recursive {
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
                                    let arg_types: Vec<Type> = args.iter()
                                        .map(|a| ns.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                        .collect();
                                    let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                                        .map(|a| ns.lookup_ssa_info(a).and_then(|i| i.function_id))
                                        .collect();
                                    let spec_key = (original, arg_types, arg_fn_ids);
                                    if let Some((clone_id, _)) = spec_cache.get(&spec_key) {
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
                        let callee_original = ns.clone_origins.get(func).copied().unwrap_or(*func);
                        if callee_original != self_original {
                            let arg_types: Vec<Type> = args.iter()
                                .map(|a| ns.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                .collect();
                            let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                                .map(|a| ns.lookup_ssa_info(a).and_then(|i| i.function_id))
                                .collect();
                            let spec_key = (callee_original, arg_types, arg_fn_ids);
                            if let Some((clone_id, _)) = spec_cache.get(&spec_key) {
                                if *clone_id != *func {
                                    *func = *clone_id;
                                }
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

    /// Insert Box/Unbox instructions before DirectCall/Call sites where arg SSA types
    /// don't match the callee's param types.
    ///
    /// Must run AFTER `apply_types`: indirect-call result types are only finalized
    /// there, and this pass compares the final arg/param types to decide coercions
    /// (the sumf #9 bug was this running on stale types).
    pub fn normalize_call_args(ns: &mut CompilationState, f: &mut Function) {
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
                            ns.lookup_ssa_info(func).cloned()
                        {
                            (f_id, args)
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                };

                let param_types: Vec<Type> = match ns.functions.get(&target_func_id) {
                    Some(target_fn) => target_fn.params.iter().map(|p| p.ty.clone()).collect(),
                    None => continue,
                };

                let mut coercions = Vec::new();
                let mut new_args = args.clone();
                let mut changed = false;

                for (i, arg_ssa) in args.iter().enumerate() {
                    let Some(arg_type) = ns.lookup_ssa_type(arg_ssa).cloned() else {
                        continue;
                    };
                    let Some(param_type) = param_types.get(i) else { continue };

                    if arg_type.needs_boxing() && !param_type.needs_boxing() {
                        // Arg is Int/Bool (unboxed), param expects ptr → insert Box
                        let boxed_id = SsaId(ns.next_ssa_id);
                        ns.next_ssa_id += 1;
                        ns.set_ssa_type(boxed_id, Type::BoxedLispVal);
                        coercions.push(Instruction::Box {
                            dest: TypedValue { id: boxed_id, ty: Type::BoxedLispVal },
                            value: *arg_ssa,
                        });
                        new_args[i] = boxed_id;
                        changed = true;
                    } else if !arg_type.needs_boxing() && param_type.needs_boxing() {
                        // Arg is ptr (boxed), param expects Int/Bool → insert Unbox
                        let unboxed_id = SsaId(ns.next_ssa_id);
                        ns.next_ssa_id += 1;
                        ns.set_ssa_type(unboxed_id, param_type.clone());
                        coercions.push(Instruction::Unbox {
                            dest: TypedValue { id: unboxed_id, ty: param_type.clone() },
                            value: *arg_ssa,
                            expected_type: param_type.clone(),
                        });
                        new_args[i] = unboxed_id;
                        changed = true;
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
    }

    /// Insert Box instructions for phi incoming values that need boxing.
    pub fn normalize_phi_inputs(ns: &mut CompilationState, f: &mut Function) {
        let mut fixups: Vec<(BlockId, usize, usize, SsaId, BlockId)> = Vec::new();

        for bb in &f.blocks {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::Phi { dest, incoming } = instr {
                    let phi_type = ns.lookup_ssa_type(&dest.id)
                        .cloned()
                        .unwrap_or(dest.ty.clone());

                    if phi_type.needs_boxing() {
                        continue;
                    }

                    for (inc_idx, (val_id, src_block_id)) in incoming.iter().enumerate() {
                        if let Some(ty) = ns.lookup_ssa_type(val_id) {
                            if ty.needs_boxing() {
                                fixups.push((bb.id, instr_idx, inc_idx, *val_id, *src_block_id));
                            }
                        }
                    }
                }
            }
        }

        for (phi_block_id, phi_instr_idx, inc_idx, old_val_id, src_block_id) in fixups {
            let boxed_id = SsaId(ns.next_ssa_id);
            ns.next_ssa_id += 1;
            let boxed_dest = TypedValue { id: boxed_id, ty: Type::BoxedLispVal };

            ns.set_ssa_type(boxed_id, Type::BoxedLispVal);

            if let Some(src_block) = f.blocks.iter_mut().find(|b| b.id == src_block_id) {
                src_block.instructions.push(Instruction::Box {
                    dest: boxed_dest,
                    value: old_val_id,
                });
            }

            if let Some(phi_block) = f.blocks.iter_mut().find(|b| b.id == phi_block_id) {
                if let Instruction::Phi { incoming, .. } = &mut phi_block.instructions[phi_instr_idx] {
                    incoming[inc_idx].0 = boxed_id;
                }
            }
        }
    }

    /// Apply inferred types to IR: update dest types, remove redundant boxes,
    /// compute return types, fix up self-recursive call return types.
    pub fn apply_types(ns: &mut CompilationState, f: &mut Function) {
        // First: normalize phi inputs (insert Box for unboxed incoming values)
        Self::normalize_phi_inputs(ns, f);

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                if let Instruction::Call { dest, func, .. } = i {
                    if let Some(Type::Function { return_type, .. }) = ns.lookup_ssa_type(func) {
                        dest.ty = (**return_type).clone();
                        ns.set_ssa_type(dest.id, (**return_type).clone());
                    }
                } else if let Some(dest) = i.dest_mut() {
                    if let Some(ty) = ns.lookup_ssa_type(&dest.id) {
                        dest.ty = ty.clone();
                    }
                }
            }
        }

        let has_any_params = f.params.iter().any(|p| p.ty == Type::Any);
        if !f.is_entry_point() && !has_any_params {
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
                            if ty.needs_boxing() {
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
                                dest.ty = return_type.clone();
                            }
                        }
                    }
                }
            }
        }
    }

    /// Lower every `TypeAssert` into a concrete instruction so it never reaches
    /// codegen (§7.3 of the type-annotations proposal). `needs_boxing()` is the
    /// representation discriminator — true only for `Int`/`Bool` (unboxed
    /// scalars), false for every pointer type (`Any`, `String`, `List`, …). A
    /// representation change happens iff `value` and `dest` disagree on it:
    ///
    ///   - dest scalar, value pointer  → checked `Unbox` (narrowing, e.g. `Any`→`Int`)
    ///   - dest pointer, value scalar  → `Box` (widening, e.g. `Int`→`Any`)
    ///   - same representation         → elide; there is no `Copy` instruction, so
    ///     alias the dest to the value by remapping downstream uses (`Instruction::remap`).
    ///
    /// Must run after `apply_types` (needs the finalized dest/value types) and after
    /// `normalize_call_args` (so call-arg coercions see the refined dest types, then
    /// get their own uses remapped here if they referenced an elided assert).
    pub fn lower_type_asserts(ns: &mut CompilationState, f: &mut Function) {
        enum Action {
            Replace(Instruction),
            Elide { dest: SsaId, value: SsaId },
        }
        let mut actions: Vec<(usize, usize, Action)> = Vec::new();

        for (bi, bb) in f.blocks.iter().enumerate() {
            for (ii, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::TypeAssert { dest, value, .. } = instr {
                    let vty = ns.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                    let dty = ns.lookup_ssa_type(&dest.id).cloned().unwrap_or(dest.ty.clone());
                    let action = if vty.needs_boxing() == dty.needs_boxing() {
                        // No representation change → alias dest to value.
                        Action::Elide { dest: dest.id, value: *value }
                    } else if dty.needs_boxing() {
                        // dest is Int/Bool, value is a pointer → checked unbox.
                        Action::Replace(Instruction::Unbox {
                            dest: dest.clone(),
                            value: *value,
                            expected_type: dty.clone(),
                        })
                    } else {
                        // dest is a pointer, value is Int/Bool → box.
                        Action::Replace(Instruction::Box {
                            dest: dest.clone(),
                            value: *value,
                        })
                    };
                    actions.push((bi, ii, action));
                }
            }
        }

        if actions.is_empty() {
            return;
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
                    Instruction::TypeAssert { dest, .. } => !resolved.contains_key(&dest.id),
                    _ => true,
                });
                for i in &mut bb.instructions {
                    *i = i.remap(&resolved, &empty_blocks);
                }
                bb.terminator = bb.terminator.remap(&resolved, &empty_blocks);
            }
        }
    }

    /// Register all SSA types from a function's instruction dest types and
    /// normalize phi inputs. Used for originals that skip full type inference
    /// but still need consistent SSA types for codegen.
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
        for (id, ty) in types {
            ns.set_ssa_type(id, ty);
        }

        let mut f = ns.functions.get(func_id).unwrap().clone();
        Self::normalize_phi_inputs(ns, &mut f);
        ns.functions.insert(*func_id, f);
    }

    /// Apply types to all functions that need it. Originals get register_and_normalize,
    /// entry functions and clones get full rewrite_calls + apply_types.
    pub fn apply_all(
        ns: &mut CompilationState,
        spec_cache: &HashMap<SpecKey, (FunctionId, Type)>,
    ) {
        let func_ids: Vec<FunctionId> = ns.functions.keys().copied().collect();

        for func_id in func_ids {
            let is_entry = ns.functions.get(&func_id)
                .map(|f| f.is_entry_point()).unwrap_or(false);
            let is_clone = ns.clone_origins.contains_key(&func_id);

            if is_entry || is_clone {
                let mut function = ns.functions.get(&func_id).unwrap().clone();
                Self::rewrite_calls(ns, &mut function, spec_cache);
                Self::apply_types(ns, &mut function);
                Self::normalize_call_args(ns, &mut function);
                Self::lower_type_asserts(ns, &mut function);
                ns.functions.insert(func_id, function);
            } else {
                // Snapshot pristine blocks on originals before any mutation.
                if let Some(f) = ns.functions.get_mut(&func_id) {
                    if f.lowered_ir.is_none() {
                        f.lowered_ir = Some(f.blocks.clone());
                    }
                }
                Self::register_and_normalize(ns, &func_id);
            }
        }
    }
}

#[cfg(test)]
mod lower_type_asserts_tests {
    use super::*;
    use super::super::instructions::{BasicBlock, Instruction, Terminator};

    fn tv(id: u32, ty: Type) -> TypedValue {
        TypedValue { id: SsaId(id), ty }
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

        TypeApplicator::lower_type_asserts(&mut ns, &mut f);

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

        TypeApplicator::lower_type_asserts(&mut ns, &mut f);

        // The assert is gone entirely.
        assert!(f.blocks[0].instructions.is_empty());
        // Return d1 was remapped to the aliased source v0.
        assert!(matches!(f.blocks[0].terminator, Terminator::Return { value } if value == SsaId(0)));
    }
}
