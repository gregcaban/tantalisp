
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
pub(crate) mod seq_lints;
pub mod ref_count_optimizer;

#[cfg(test)]
mod ir_builder_tests;

/// Lower a macro's function and run the passes over it, as `lower_to_ir`
/// does for a form. The function is left as an uncompiled original.
pub fn lower_macro_fn_to_ir(cs: &mut CompilationState, ns: &mut Namespaces, fn_form: &SExpr, debug_mode: bool) -> Result<ir_types::FunctionId> {
    let function_id = IrLoweringContext::new(cs, ns).lower_macro_function(fn_form)?;
    if debug_mode {
        println!("IR:\n{}", cs);
    }
    type_inference::infer_namespace(cs, ns)?;
    RefCountOptimizer::new().process(cs)?;
    Ok(function_id)
}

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
