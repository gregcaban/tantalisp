use std::collections::HashMap;

use super::instructions::{Function, Instruction};
use super::ir_types::{Operator, SsaId, Type};
use super::namespaces::{Namespaces, CORE_NAMESPACE_NAME};

pub struct ConstraintSolver;

impl ConstraintSolver {
    /// Site 2 of the method-table funnel: what backward inference reads is the
    /// method's DECLARED signature (`Numeric` for arithmetic — the join of its
    /// registered dispatch tuples). The operator's hardcoded rule remains for
    /// operators with no surface name, which have no entry.
    fn required_arg_types(op: &Operator, nss: &Namespaces) -> Vec<Type> {
        op.name()
            .and_then(|n| nss.resolve_fqs(CORE_NAMESPACE_NAME, n))
            .and_then(|id| nss.method_entry(id))
            .map(|entry| entry.sig.params.clone())
            .unwrap_or_else(|| op.required_arg_types())
    }

    /// Walk a function's PrimOp usages and `TypeAssert` annotations, map the
    /// constrained SSAs back to parameter indices, and narrow param types via
    /// `Type::meet()`. PrimOps constrain a param to the op's required arg type;
    /// a `TypeAssert` on a param-valued SSA constrains it to the asserted type
    /// (backward-to-params, §7.2 of the type-annotations proposal).
    /// Returns `Some(refined_params)` if any parameter was narrowed, else `None`.
    pub fn solve_function(f: &Function, nss: &Namespaces) -> Option<Vec<Type>> {
        let param_ids: HashMap<SsaId, usize> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();

        if param_ids.is_empty() {
            return None;
        }

        let mut param_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
        let mut changed = false;

        let narrow = |pidx: usize, req:&Type, param_types: &mut Vec<Type>, changed:&mut bool| {
            let refined = param_types[pidx].meet(req);
            if refined != param_types[pidx] && refined != Type::Bottom {
                param_types[pidx] = refined;
                *changed = true;
            }
        };


        for bb in &f.blocks {
            for instr in &bb.instructions {
                match instr {
                    Instruction::PrimOp { op, args, .. } =>      {
                        let required = Self::required_arg_types(op, nss);
                        for (i, arg) in args.iter().enumerate() {
                            if let Some(&pidx) = param_ids.get(arg) {
                                if let Some(req) = required.get(i) {
                                    narrow(pidx, req, &mut param_types, &mut changed);
                                }
                            }
                        }
                    },
                    // Originals carry MethodCall for the extensible operator
                    // cores now (`bake_for`) — the declared sig constrains
                    // params exactly as the PrimOp's entry sig did: `+`'s
                    // summary sig says Numeric until an extend-type widens it,
                    // so `(fn [x] (+ x 1))` still solves x to the same answer.
                    Instruction::MethodCall { method, args, .. } => {
                        if let Some(entry) = nss.method_entry(*method) {
                            for (i, arg) in args.iter().enumerate() {
                                if let Some(&pidx) = param_ids.get(arg) {
                                    if let Some(req) = entry.sig.params.get(i) {
                                        narrow(pidx, req, &mut param_types, &mut changed);
                                    }
                                }
                            }
                        }
                    }
                    Instruction::TypeAssert { value, expected_type, .. } => {
                        if let Some(&pidx) = param_ids.get(value) {
                            narrow(pidx, expected_type, &mut param_types, &mut changed);
                        }
                    }
                    _ => {}
                } 
            }
        }

        if changed {
            Some(param_types)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod constraint_solver_tests {
    use super::*;
    use super::super::instructions::{BasicBlock, Function, Instruction, Terminator};
    use super::super::ir_types::{BlockId, FunctionId, SsaId, TypedValue};

    fn tv(id: u32, ty: Type) -> TypedValue {
        TypedValue::new(SsaId(id), ty)
    }

    fn fn_with(params: Vec<TypedValue>, instrs: Vec<Instruction>, ret: SsaId) -> Function {
        Function {
            id: FunctionId(0),
            name: "f".to_string(),
            params,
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
    fn type_assert_on_param_narrows_it() {
        // (fn [x] ... (@ x Int) ...) — the assert on the param SSA constrains x to Int.
        let f = fn_with(
            vec![tv(0, Type::Any)],
            vec![Instruction::TypeAssert {
                dest: tv(1, Type::Int),
                value: SsaId(0),
                expected_type: Type::Int,
            }],
            SsaId(0),
        );
        assert_eq!(ConstraintSolver::solve_function(&f, &Namespaces::new_default()), Some(vec![Type::Int]));
    }

    #[test]
    fn type_assert_on_non_param_does_not_narrow() {
        // The asserted SSA (1) is not a param, so nothing is refined.
        let f = fn_with(
            vec![tv(0, Type::Any)],
            vec![Instruction::TypeAssert {
                dest: tv(2, Type::Int),
                value: SsaId(1),
                expected_type: Type::Int,
            }],
            SsaId(0),
        );
        assert_eq!(ConstraintSolver::solve_function(&f, &Namespaces::new_default()), None);
    }
}
