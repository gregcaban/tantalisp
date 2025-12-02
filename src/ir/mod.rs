use instructions::Namespace;
use ir_builder::IrLoweringContext;
use ref_count_optimizer::RefCountOptimizer;

use crate::{ir::type_inference::TypeInference, parser::SExpr};
use anyhow::Result;

pub mod ir_types;
pub mod instructions;
pub mod ir_builder;
mod type_inference;
mod ref_count_optimizer;

#[cfg(test)]
mod ir_builder_tests;



pub fn lower_to_ir(ast: &[SExpr], debug_mode: bool) -> Result<Namespace> {
    lower_to_ir_with_starting_ids(ast, 0, 0, debug_mode)
}

/// Lower AST to IR with specified starting IDs for functions and SSA values.
/// Used by REPL to maintain globally unique IDs across compilations.
pub fn lower_to_ir_with_starting_ids(ast: &[SExpr], starting_function_id: u32, starting_ssa_id: u32, debug_mode: bool) -> Result<Namespace> {
    let ctx = IrLoweringContext::new_with_starting_ids(starting_function_id, starting_ssa_id);

    let mut ir = ctx.lower_program(&ast)?;
    if debug_mode {
        println!("IR:\n{}", ir); 
    }

    // Run type inference first to refine types from Any to concrete types
    let mut type_inference = TypeInference::new();
    type_inference.process(&mut ir)?;

    // Then run ref count optimizer with accurate type information
    let mut ref_count_opto = RefCountOptimizer::new();
    ref_count_opto.process(&mut ir)?;

    if debug_mode {
        println!("IR Optimized:\n{}", ir); 
    }

    Ok(ir)
}