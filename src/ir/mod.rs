
use instructions::Namespace;
use ir_builder::IrLoweringContext;
use ref_count_optimizer::RefCountOptimizer;

use crate::{ir::type_inference::TypeInference, parser::SExpr};
use anyhow::Result;

pub mod ir_types;
pub mod instructions;
pub mod ir_builder;
mod abstract_interpreter;
mod constraint_solver;
mod type_inference;
mod ref_count_optimizer;

#[cfg(test)]
mod ir_builder_tests;

pub fn lower_to_ir(ns: &mut Namespace, ast: &[SExpr], debug_mode: bool) -> Result<()> {
    let ctx = IrLoweringContext::new(ns);

    if debug_mode {
        println!("AST:\n{}", ast.iter().map(|e| format!("{:?}", e)).collect::<Vec<_>>().join("\n")); 
    }
    ctx.lower_program(&ast)?;
    if debug_mode {
        println!("IR:\n{}", ns); 
    }

    // Run type inference first to refine types from Any to concrete types
    let mut type_inference = TypeInference::new(ns);
    type_inference.process()?;

    // Then run ref count optimizer with accurate type information
    let mut ref_count_opto = RefCountOptimizer::new();
    ref_count_opto.process(ns)?;


    Ok(())
}