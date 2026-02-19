use std::collections::HashMap;

use super::instructions::{Function, Instruction};
use super::ir_types::{SsaId, Type};

pub struct ConstraintSolver;

impl ConstraintSolver {
    /// Walk a function's PrimOp instructions, map arg SSAs back to parameter
    /// indices, and narrow param types via `Type::meet()`.
    /// Returns `Some(refined_params)` if any parameter was narrowed, else `None`.
    pub fn solve_function(f: &Function) -> Option<Vec<Type>> {
        let param_ids: HashMap<SsaId, usize> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();

        if param_ids.is_empty() {
            return None;
        }

        let mut param_types: Vec<Type> = f.params.iter().map(|p| p.ty.clone()).collect();
        let mut changed = false;

        for bb in &f.blocks {
            for instr in &bb.instructions {
                if let Instruction::PrimOp { op, args, .. } = instr {
                    let required = op.required_arg_types();
                    for (i, arg) in args.iter().enumerate() {
                        if let Some(&pidx) = param_ids.get(arg) {
                            if let Some(req) = required.get(i) {
                                let refined = param_types[pidx].meet(req);
                                if refined != param_types[pidx] && refined != Type::Bottom {
                                    param_types[pidx] = refined;
                                    changed = true;
                                }
                            }
                        }
                    }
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
