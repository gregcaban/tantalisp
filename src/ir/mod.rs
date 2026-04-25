
use instructions::CompilationState;
use ir_builder::IrLoweringContext;
use ref_count_optimizer::RefCountOptimizer;

use crate::parser::SExpr;
use anyhow::Result;

pub mod ir_types;
pub mod instructions;
pub mod ir_builder;
pub mod abstract_interpreter;
mod constraint_solver;
mod type_inference;
pub mod type_applicator;
mod ref_count_optimizer;

#[cfg(test)]
mod ir_builder_tests;

pub fn lower_to_ir(ns: &mut CompilationState, ast: &[SExpr], debug_mode: bool) -> Result<()> {
    let ctx = IrLoweringContext::new(ns);

    if debug_mode {
        println!("AST:\n{}", ast.iter().map(|e| format!("{:?}", e)).collect::<Vec<_>>().join("\n"));
    }
    ctx.lower_program(&ast)?;
    if debug_mode {
        println!("IR:\n{}", ns);
    }

    // Three-pass type inference: forward analysis → backward constraints → apply to IR
    type_inference::infer_namespace(ns)?;

    // Then run ref count optimizer with accurate type information
    let mut ref_count_opto = RefCountOptimizer::new();
    ref_count_opto.process(ns)?;


    Ok(())
}
