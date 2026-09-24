
use compilation_state::CompilationState;
use ir_builder::IrLoweringContext;
use ref_count_optimizer::RefCountOptimizer;

use crate::ir::namespaces::Namespaces;
use crate::parser::SExpr;
use anyhow::Result;

pub mod ir_types;
pub mod instructions;
pub mod special_forms;
pub mod namespaces;
pub mod ir_builder;
mod type_reader;
pub mod method_table;
pub mod compilation_state;
pub mod abstract_interpreter;
mod constraint_solver;
mod type_inference;
pub mod type_applicator;
pub mod ref_count_optimizer;

#[cfg(test)]
mod ir_builder_tests;

pub fn lower_to_ir(cs: &mut CompilationState, ns: &mut Namespaces, ast: &[SExpr], debug_mode: bool) -> Result<()> {
    let ctx = IrLoweringContext::new(cs, ns);

    if debug_mode {
        println!("AST:\n{}", ast.iter().map(|e| format!("{:?}", e)).collect::<Vec<_>>().join("\n"));
    }
    ctx.lower_program(&ast)?;
    if debug_mode {
        if cs.debug_scope.is_none() {
            println!("{}", ns);
        }
        println!("IR:\n{}", cs);
    }

    // Three-pass type inference: forward analysis → backward constraints → apply to IR
    type_inference::infer_namespace(cs, ns)?;

    // Then run ref count optimizer with accurate type information
    let mut ref_count_opto = RefCountOptimizer::new();
    ref_count_opto.process(cs)?;


    Ok(())
}
