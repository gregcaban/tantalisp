pub mod lexer;
pub mod parser;
mod evaluator;
pub mod ir;
pub mod codegen;
pub mod macro_expander;

use anyhow::{anyhow, Result};
use inkwell::context::Context;
use ir::lower_to_ir;
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;
use lexer::tokenize;
use parser::parse;
use evaluator::{eval};
use codegen::CodeGen;

// Re-export Environment for REPL
pub use evaluator::Interpreter;

// Re-export GC debug functions
pub use codegen::{set_gc_debug_mode, start_gc_monitor};

use crate::{macro_expander::MacroExpander, parser::SExpr};

pub struct Tantalisp<'l> {
    debug_mode: bool,
    interpreted_mode: bool,
    print_ir: bool,
    macro_expander: MacroExpander,
    interpreter: Option<Interpreter<'l>>,
    codegen: Option<CodeGen<'l>>
}

pub trait MacroEvaluator { 
    fn eval(&mut self, expr: &SExpr) -> Result<SExpr>;
}

impl<'l> Tantalisp<'l> {
    pub fn new(debug_mode: bool, interpreted_mode: bool, print_ir: bool) -> Self {
        if interpreted_mode {

            Self {
                debug_mode,
                interpreted_mode,
                print_ir,
                interpreter: Some(Interpreter::new()),
                macro_expander: MacroExpander::new(),
                codegen: None,
            }
        } else {
            // allocate Ctx and don't store it, it will outlive codegen
            // TODO - find a more correct solution, but it's late
            let ctx = Box::leak(Box::new(Context::create()));

            Self {
                debug_mode,
                interpreted_mode,
                print_ir,
                interpreter: None,
                macro_expander: MacroExpander::new(),
                codegen: Some(CodeGen::new(ctx, debug_mode))
            }
        }
    }

   pub fn repl(&mut self) -> Result<()> {
        let mode = if self.interpreted_mode { "interpreter" } else { "JIT compiler" };
        let debug = if self.debug_mode { "ON" } else { "OFF" };

        println!("Tantalisp REPL");
        println!("Mode: {} | Debug: {}", mode, debug);

        // Load prelude (standard library)
        self.load_prelude()?;

        println!("Type expressions to evaluate.");
        println!("Exit: Ctrl+C, Ctrl+D, or type :quit");
        println!();

        // Create rustyline editor with history support
        let mut rl = DefaultEditor::new()?;

        // Optionally load history from file
        let history_file = ".tantalisp_history";
        let _ = rl.load_history(history_file); // Ignore error if file doesn't exist

        loop {
            match rl.readline("tantalisp> ") {
                Ok(line) => {
                    let input = line.trim();

                    // Skip empty lines
                    if input.is_empty() {
                        continue;
                    }

                    // Add to history
                    let _ = rl.add_history_entry(&line);

                    // Handle special REPL commands
                    if input == ":quit" || input == ":q" {
                        println!("Bye!");
                        break;
                    }

                    // Evaluate the expression with persistent environment
                    match self.rep_with_env(input) {
                        Ok(_) => {},
                        Err(e) => eprintln!("Error: {}", e),
                    }
                    println!(); // Blank line between evaluations
                }
                Err(ReadlineError::Interrupted) => {
                    // Ctrl+C - Exit gracefully
                    println!("\nBye!");
                    break;
                }
                Err(ReadlineError::Eof) => {
                    // Ctrl+D
                    println!("\nBye!");
                    break;
                }
                Err(err) => {
                    eprintln!("Error: {:?}", err);
                    break;
                }
            }
        }

        // Save history to file
        let _ = rl.save_history(history_file);

        Ok(())
    }

    pub fn rep(&mut self, input: &str) -> Result<()> {
        // Load prelude first (if not already loaded)
        self.load_prelude()?;

        let tokens = tokenize(input)?;
        if self.debug_mode {
            println!("Tokens:\n{}", tokens.iter().map(|t| format!("{:?}", t)).collect::<Vec<_>>().join("\n"));
        }
        let ast = parse(&tokens[..])?;
        if self.debug_mode {
            println!("AST:\n{}", ast.iter().map(|t| format!("{:?}", t)).collect::<Vec<_>>().join("\n"));
        }

        // Print IR if --print-ir flag is set (for JIT mode only)
        if self.print_ir && !self.interpreted_mode {
            use ir::ir_builder::IrLoweringContext;
            let codegen = self.codegen.as_mut().ok_or(anyhow!("compiled_mode but empty codegen"))?;
         
            let mut ns = std::mem::take(&mut codegen.namespace).ok_or(anyhow!("codegen with empty namespace!"))?;
            
            let ctx = IrLoweringContext::new(&mut ns);
            match ctx.lower_program(&ast) {
                Ok(()) => {
                    println!("\nIR:\n{}", ns);
                }
                Err(e) => {
                    eprintln!("IR lowering error: {}", e);
                }
            }
            codegen.namespace = Some(ns);

        }

        if self.interpreted_mode {
            let result = eval(ast)?;
            println!("Result:\n{}", result);
        } else {
            let codegen = self.codegen.as_mut().ok_or(anyhow!("compiled_mode but empty codegen"))?;
         
            let mut ns = std::mem::take(&mut codegen.namespace).ok_or(anyhow!("codegen with empty namespace!"))?;
            
            lower_to_ir(
                &mut ns,
                &ast,
                self.debug_mode
            )?;

            codegen.namespace = Some(ns);

            let result = codegen.repl_compile()?;
            println!("Result:\n{}", result);

        }

        Ok(())
    }

    // REPL-friendly version that takes a mutable environment
    pub fn rep_with_env(&mut self, input: &str) -> Result<()> {

        let mut result = None;
        let tokens = tokenize(input)?;
        let ast = parse(&tokens[..])?;
        if self.interpreted_mode {
            let interpreter = self.interpreter
                .as_mut()
                .ok_or(anyhow!("interpreter_mode: ON but missing interpreter_env!"))?;
            
            
            for expr in ast {
                let expr = self.macro_expander.expand(interpreter, expr)?;
                let expr_val = interpreter.eval_expr(expr)?;
                result = Some(expr_val.to_string())
            }

        } else {
            let codegen = self.codegen.as_mut().ok_or(anyhow!("compiled_mode but empty codegen"))?;

            for expr in ast {
                let expr = self.macro_expander.expand(codegen, expr)?;
                let mut ns = std::mem::take(&mut codegen.namespace).ok_or(anyhow!("codegen with empty namespace!"))?;                
                lower_to_ir(
                    &mut ns,
                    &[expr],
                    self.debug_mode
                )?;      
                codegen.namespace = Some(ns);

                result = Some(codegen.repl_compile()?);
            }
        }

        println!("{}", result.unwrap_or(":ok".to_string())); // TODO better handling of empty results
        Ok(())
    }

    // Load standard library (prelude) on REPL startup
    fn load_prelude(&mut self) -> Result<()> {
        use std::fs;
        use std::path::Path;

        // Try to find prelude.tlsp in current directory or parent directory
        let prelude_paths = ["prelude.tlsp", "../prelude.tlsp", "../../prelude.tlsp"];

        for prelude_path in &prelude_paths {
            if Path::new(prelude_path).exists() {
                let prelude_source = fs::read_to_string(prelude_path)
                    .map_err(|e| anyhow!("Failed to read prelude: {}", e))?;

                // Parse and evaluate each expression in the prelude
                let tokens = tokenize(&prelude_source)?;
                let ast = parse(&tokens[..])?;

                if self.interpreted_mode {
                    let interpreter = self.interpreter.as_mut()
                        .ok_or(anyhow!("interpreter_mode: ON but missing interpreter_env!"))?;
                    for expr in ast {
                        let expr = self.macro_expander.expand( interpreter, expr)?;                        
                        let _ = interpreter.eval_expr(expr)?;
                    }
                } else {
                    let codegen = self.codegen.as_mut()
                        .ok_or(anyhow!("compiled_mode but empty codegen"))?;            
                    for expr in ast {
                        let expr = self.macro_expander.expand( codegen, expr)?;

                        let mut ns = std::mem::take(&mut codegen.namespace).ok_or(anyhow!("codegen with empty namespace!"))?;                        
                        lower_to_ir(
                            &mut ns,
                            &[expr],
                            self.debug_mode
                        )?;      
                        codegen.namespace = Some(ns);

                        codegen.repl_compile()?;
                    }
                          
                }

                println!("Loaded standard library from {}", prelude_path);
                return Ok(());
            }
        }

        // Prelude not found - continue without it
        println!("Note: prelude.tlsp not found, starting without standard library");
        Ok(())
    }

}