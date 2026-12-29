pub mod lexer;
pub mod parser;
mod evaluator;
pub mod ir;
pub mod codegen;
pub mod macro_expander;
pub mod ffi;

use std::{fs, path::Path};

use anyhow::{Result, anyhow, bail};
use inkwell::context::Context;
use ir::{lower_macro_fn_to_ir, lower_to_ir};
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;
use lexer::tokenize;
use parser::parse;
use codegen::CodeGen;
use codegen::orc_jit::LLJit;

// Re-export Environment for REPL
pub use evaluator::Interpreter;

// Re-export GC debug functions
pub use codegen::{set_gc_debug_mode, start_gc_monitor};

use crate::ir::compilation_state::CompilationState;
use crate::ir::ir_builder::IrLoweringContext;
use crate::ir::namespaces::{DEFAULT_NAMESPACE_NAME, Namespaces};
use crate::ir::special_forms::is_defmacro;
use crate::{macro_expander::{MacroExpander, MacroFunction}, parser::SExpr};

/// The prelude subset [`Tantalisp::new_minimal_prelude`] loads: the measured
/// transitive closure of every prelude name the lib test suite's
/// full-prelude tests use (scanned 2026-08-25 — 21 literal names across ~80
/// tests, closed over prelude-internal references). ~30 definitions instead
/// of ~230; the two `pprint` tests need `pp-str`'s deep closure and stay on
/// `new()`. If a test grows a new prelude dependency it fails with an
/// "Undefined variable" naming it — add the name (and its helpers) here.
pub const MINIMAL_PRELUDE: &[&str] = &[
    // S0 — the base seq walk
    "defn", "swap!", "typed-atom",
    "map-helper", "vec-map-loop", "map",
    "filter-helper", "vec-filter-loop", "filter",
    "reduce", "length", "sum",
    "reverse-helper", "reverse",
    "append-helper", "append",
    "take-helper", "vec-take-loop", "take",
    "drop-helper", "drop",
    "any-helper", "any",
    "all-helper", "all",
    "range-all", "range-to", "range-from", "range-step", "range",
    // the later one-liners tests reach for
    "not", "inc", "dec",
    "second", "ffirst", "fnext",
    "last-helper", "last",
    "cond", "some-helper", "some",
    "ns-require-forms", "ns-expand-clauses", "ns",
];

/// The `import-native` definitions (proposals/ffi-import-native.md). NOT in
/// [`MINIMAL_PRELUDE`]: these six cost ~1.7s per construction (measured
/// 2026-09-13 — the O(everything-so-far) per-form analysis cost), which the
/// ~300 tests that never touch them must not pay. The import-native tests
/// build a session with `new_with_prelude_subset` and both lists.
pub const IMPORT_NATIVE_PRELUDE: &[&str] = &[
    "and", "kw-opts", "seq->list", "native-decl-form", "native-find", "native-named", "native-refer-forms", "import-native",
    "gen-native-bindings",
];

pub struct Tantalisp<'l> {
    debug_mode: bool,
    /// Dumps show only what each form minted (the CLI's `--debug`); off
    /// means the whole namespace every time (`--debug-full`).
    debug_scoped: bool,
    print_ir: bool,
    macro_expander: MacroExpander,
    namespaces: Namespaces,
    backend: Backend<'l>
}

pub enum Backend<'l> {
    Jit {
        codegen: CodeGen<'l>,
        cs: CompilationState,
        jit: LLJit,
    }, 
    Interpreted(Interpreter),
}

/// What the macro expander needs from a backend: a macro is a function from
/// forms to a form, and the backend builds and calls it.
pub trait MacroEvaluator {
    /// Make a macro's function, `(fn [params…] body…)`, callable. Called
    /// once per macro, at its first expansion, with the macro's own
    /// namespace current.
    fn define_macro_fn(&mut self, ns: &mut Namespaces, fn_form: &SExpr) -> Result<MacroFunction>;
    /// Call it with the argument forms of one macro call, as data, and
    /// answer the form it returns.
    fn call_macro_fn(&mut self, ns: &mut Namespaces, function: &MacroFunction, args: &[SExpr]) -> Result<SExpr>;
}

struct JitEvaluator<'a, 'l> {
    codegen: &'a mut CodeGen<'l>,
    cs: &'a mut CompilationState,
    jit: &'a mut LLJit,
    tantalisp_ptr: *mut std::ffi::c_void,
}

impl MacroEvaluator for JitEvaluator<'_, '_> {
    fn define_macro_fn(&mut self, ns: &mut Namespaces, fn_form: &SExpr) -> Result<MacroFunction> {
        let function_id = lower_macro_fn_to_ir(self.cs, ns, fn_form, self.codegen.debug())?;
        self.codegen.register_callables(self.cs);
        Ok(MacroFunction::Compiled(function_id))
    }

    fn call_macro_fn(&mut self, ns: &mut Namespaces, function: &MacroFunction, args: &[SExpr]) -> Result<SExpr> {
        let MacroFunction::Compiled(function_id) = function else {
            bail!("this macro was defined for the interpreter");
        };
        self.codegen.call_macro_fn(self.jit, self.cs, ns, *function_id, args, self.tantalisp_ptr)
    }
}

impl<'l> Tantalisp<'l> {
    pub fn new(debug_mode: bool, interpreted_mode: bool, print_ir: bool) -> Result<Self> {
        let mut lisp = Self::new_without_prelude(debug_mode, interpreted_mode, print_ir)?;
        lisp.load_prelude()?;
        Ok(lisp)
    }

    /// Turn the IR/LLVM dumps on or off after construction: the CLI's
    /// `--debug` loads the prelude silently and starts dumping at the first
    /// user form (`--debug-full` constructs with it on).
    pub fn set_debug(&mut self, on: bool) {
        self.debug_mode = on;
        self.debug_scoped = on;
        if let Backend::Jit { codegen, .. } = &mut self.backend {
            codegen.set_debug(on);
        }
    }

    /// Construct with only [`MINIMAL_PRELUDE`] — the subset of `prelude.tlsp`
    /// the lib test suite actually uses. FOR TESTS: the full prelude compile
    /// dominates the suite's wall clock (~7s per construction even at
    /// `opt-level = 1`; ~80 tests construct one), and the measured transitive
    /// closure of what those tests call is ~30 definitions. Same file, same
    /// load path, same semantics — just fewer forms compiled. Normal users
    /// should use `new()`; the real fix (a prelude object cache) is
    /// `proposals/stdlib-object-cache.md`.
    pub fn new_minimal_prelude(debug_mode: bool, interpreted_mode: bool, print_ir: bool) -> Result<Self> {
        Self::new_with_prelude_subset(debug_mode, interpreted_mode, print_ir, MINIMAL_PRELUDE)
    }

    /// `new_minimal_prelude` with an explicit list of prelude names to keep.
    pub fn new_with_prelude_subset(debug_mode: bool, interpreted_mode: bool, print_ir: bool, keep: &[&str]) -> Result<Self> {
        let mut lisp = Self::new_without_prelude(debug_mode, interpreted_mode, print_ir)?;
        lisp.load_prelude_filtered(Some(keep))?;
        Ok(lisp)
    }

    /// Construct without loading the prelude. Intended for tests that don't need
    /// prelude functions (arithmetic, basic if/fn/let, etc.) — skipping the 15-form
    /// prelude compile per-test was ~8x faster in practice. Normal users should
    /// use `new()`.
    pub fn new_without_prelude(debug_mode: bool, interpreted_mode: bool, print_ir: bool) -> Result<Self> {
        if interpreted_mode {
            let mut namespaces = Namespaces::new(DEFAULT_NAMESPACE_NAME);
            let interpreter = Interpreter::new(&mut namespaces);
            // NOTE: core.tlsp is NOT loaded in interpreted mode — the
            // evaluator lacks in-ns/defprotocol (bug #12's backend drift).
            Ok(Self {
                debug_mode,
                debug_scoped: false,
                print_ir,
                backend: Backend::Interpreted(interpreter),
                macro_expander: MacroExpander::new(),
                namespaces,
            })
        } else {
            let mut lljit = LLJit::new()?;
            // define runtime symbols once
            let symbols:Vec<(&str, u64)> = CodeGen::runtime_symbol_table()
                .into_iter()
                .map(|(n, a)| (n, a as u64))
                .collect();
            lljit.define_absolute_symbols(&symbols)?;

            // allocate Ctx and don't store it, it will outlive codegen
            let ctx = Box::leak(Box::new(unsafe {Context::new(lljit.raw_context())}));
            
            let mut lisp = Self {
                debug_mode,
                debug_scoped: false,
                print_ir,
                macro_expander: MacroExpander::new(),
                namespaces: Namespaces::new(DEFAULT_NAMESPACE_NAME),
                backend: Backend::Jit {
                    jit: lljit,
                    codegen: CodeGen::new(ctx, debug_mode),
                    cs: CompilationState::new() }
            };
            lisp.load_core();
            Ok(lisp)
        }
    }

    /// Load the embedded core protocol declarations (core.tlsp) — in EVERY
    /// JIT-mode construction, prelude or not: the six protocols are language
    /// surface, not stdlib, and bare-mode tests must resolve `first` exactly
    /// like prelude mode does. Embedded via include_str! so no working-
    /// directory layout can make the two modes diverge. core.tlsp enters the
    /// core namespace to adopt the builtin entries; the caller's current
    /// namespace is restored so bare mode still starts in `user`.
    fn load_core(&mut self) {
        const CORE_SOURCE: &str = include_str!("../core.tlsp");
        let saved = self.namespaces.current_name.clone();
        // The --print-ir pre-pass LOWERS the program a second time (it is a
        // dry run over the same CompilationState/Namespaces), which core.tlsp
        // cannot survive: `defprotocol` is not idempotent — the second
        // declaration hits §14.3's same-namespace collision rule. Suppress it
        // here; --print-ir exists to show the USER's IR anyway.
        let saved_print_ir = std::mem::replace(&mut self.print_ir, false);
        self.mark_library_loading();
        let result = self.eval_source(CORE_SOURCE);
        self.print_ir = saved_print_ir;
        self.namespaces.set_current(&saved);
        result.expect("core.tlsp failed to load — a build-level bug, not a user error");
        self.mark_library_loaded();
    }

   pub fn repl(&mut self) -> Result<()> {
        let mode = if matches!(self.backend, Backend::Interpreted(_)) { "interpreter" } else { "JIT compiler" };
        let debug = if self.debug_mode { "ON" } else { "OFF" };

        println!("Tantalisp REPL");
        println!("Mode: {} | Debug: {}", mode, debug);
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

                    match self.eval(input) {
                        Ok(result) => println!("{}", result),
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

    /// Evaluate every form in `input`, returning per-form result strings.
    /// The single source-evaluation path — used by rep, rep_with_env, and load_prelude.
    pub fn eval_source(&mut self, input: &str) -> Result<Vec<String>> {
        let tokens = tokenize(input)?;
        if self.debug_mode {
            println!("Tokens:\n{}", tokens.iter().map(|t| format!("{:?}", t)).collect::<Vec<_>>().join("\n"));
        }
        let ast = parse(&tokens[..], &self.namespaces)?;
        if self.debug_mode {
            println!("AST:\n{}", ast.iter().map(|t| format!("{:?}", t)).collect::<Vec<_>>().join("\n"));
        }

        // Optional --print-ir pre-pass (JIT mode only): dry-run IR lowering for inspection.
        if  self.print_ir {
            if let Backend::Jit { cs, .. } = &mut self.backend {
                let ctx = IrLoweringContext::new(cs, &mut self.namespaces);
                match ctx.lower_program(&ast) {
                    Ok(()) => {
                        println!("\n{}", self.namespaces);
                        println!("IR:\n{}", cs);
                    }
                    Err(e) => eprintln!("IR lowering error: {}", e),
                }
                // A dry run: what it declared is bound when the form is
                // evaluated for real, not from here.
                cs.pending_binds.clear();
                cs.declared_answer = None;
            }
        }

        ast.into_iter().map(|expr| self.eval_form(expr)).collect()
    }

    /// Evaluate one form: macro-expand, lower to IR, JIT-compile (or interpret), return result string.
    fn eval_form(&mut self, expr: SExpr) -> Result<String> {
        let tantalisp_ptr = self as *mut Self as *mut std::ffi::c_void;
        match &mut self.backend {
            Backend::Interpreted(interpreter) => {
                let expanded = self.macro_expander.expand(&mut self.namespaces, interpreter, expr)?;
                Ok(interpreter.eval(&mut self.namespaces, vec![expanded])?.to_string())
            },
            Backend::Jit { codegen, cs, jit } => {
                // Before expansion: a macro call is lowered and run on the
                // way to its expansion, and that belongs to this form's dump.
                if self.debug_scoped {
                    cs.debug_scope = Some((cs.next_function_id, cs.next_ssa_id));
                }
                let defines_macro = matches!(&expr, SExpr::List(items) if items.first().is_some_and(is_defmacro));
                let mut jit_evaluator = JitEvaluator { codegen, cs, jit, tantalisp_ptr};
                let expanded = self.macro_expander.expand(&mut self.namespaces, &mut jit_evaluator, expr)?;
                // A `defmacro` is a declaration: the expander has registered
                // the macro, and its answer is the empty list.
                if defines_macro && expanded == SExpr::quoted(SExpr::empty()) {
                    return Ok(SExpr::empty().to_string());
                }
                cs.lints_reported.clear();
                let is_def = matches!(&expanded,
                    SExpr::List(xs) if matches!(xs.first(), Some(SExpr::Symbol(_, head)) if head == "def"));
                lower_to_ir(cs, &mut self.namespaces, &[expanded], self.debug_mode)?;

                codegen.result_is_a_def = is_def;

                let result = codegen.repl_compile(jit, cs, tantalisp_ptr);
                if is_def && result.is_ok() {
                    cs.promote_def_types();
                }
                result
            }
        }

    }

    /// Evaluate every form in `input`, returning the last form's result string.
    /// Returns `":ok"` for empty input.
    pub fn eval(&mut self, input: &str) -> Result<String> {
        let results = self.eval_source(input)?;
        Ok(results.into_iter().last().unwrap_or_else(|| ":ok".to_string()))
    }

    /// Drain the compile-time warnings raised since the last call (the
    /// statically-true-condition lint and friends). JIT-only — the
    /// interpreter has no compile step to warn from.
    /// The refcount of a global's value — the deterministic leak probe for
    /// tests: a helper that only BORROWS the value must leave it unchanged.
    #[cfg(test)]
    pub(crate) fn global_refcount(&self, name: &str) -> Option<i32> {
        let sym = self.namespaces.resolve(name)?;
        match &self.backend {
            Backend::Jit { codegen, .. } => codegen.global_refcount(sym),
            Backend::Interpreted(_) => None,
        }
    }

    /// The element type behind a typed atom's header word.
    pub(crate) fn atom_type(&self, witness: u32) -> Option<ir::ir_types::Type> {
        match &self.backend {
            Backend::Jit { cs, .. } => cs.atom_type(witness).cloned(),
            Backend::Interpreted(_) => None,
        }
    }

    pub fn take_warnings(&mut self) -> Vec<String> {
        match &mut self.backend {
            Backend::Jit { codegen, cs, .. } => {
                let mut warnings = std::mem::take(&mut cs.warnings);
                warnings.extend(codegen.take_warnings());
                warnings
            }
            Backend::Interpreted(_) => Vec::new(),
        }
    }

    /// Everything defined so far is the standard library: the sequence
    /// lints leave it alone.
    fn mark_library_loaded(&mut self) {
        if let Backend::Jit { cs, .. } = &mut self.backend {
            cs.library_fn_limit = cs.next_function_id;
        }
    }

    /// While the standard library loads, nothing is user code.
    fn mark_library_loading(&mut self) {
        if let Backend::Jit { cs, .. } = &mut self.backend {
            cs.library_fn_limit = u32::MAX;
        }
    }

    fn load_prelude(&mut self) -> Result<()> {
        self.load_prelude_filtered(None)
    }

    /// Load `prelude.tlsp`, optionally keeping only the definitions named in
    /// `keep` (plus every non-definition form, i.e. the `(in-ns core)`
    /// header). One source of truth: the subset is FILTERED out of the real
    /// prelude at load time, never copied into a second file that could
    /// drift. An allowlisted name that no longer exists in the file is a loud
    /// error, not a silent shrink.
    fn load_prelude_filtered(&mut self, keep: Option<&[&str]>) -> Result<()> {
        use std::fs;
        use std::path::Path;

        let prelude_paths = ["prelude.tlsp", "../prelude.tlsp", "../../prelude.tlsp"];

        for prelude_path in &prelude_paths {
            if Path::new(prelude_path).exists() {
                let prelude_source = fs::read_to_string(prelude_path)
                    .map_err(|e| anyhow!("Failed to read prelude: {}", e))?;
                //load prelude into CORE
                let saved = self.namespaces.current_name.clone();
                // Same reason as load_core: the pre-pass would lower the
                // prelude a second time, and --print-ir is for the user's IR.
                let saved_print_ir = std::mem::replace(&mut self.print_ir, false);
                self.mark_library_loading();
                let result = match keep {
                    None => self.eval_source(&prelude_source).map(|_| ()),
                    Some(names) => self.eval_selected_forms(&prelude_source, names),
                };
                // The interpreter has no records (core.tlsp is JIT-only), so
                // it keeps eager definitions of what the prelude builds on them.
                let result = result.and_then(|_| match self.backend {
                    Backend::Interpreted(_) => {
                        const INTERPRETER_PRELUDE: &str = include_str!("../prelude-interp.tlsp");
                        self.eval_source(INTERPRETER_PRELUDE).map(|_| ())
                    }
                    Backend::Jit { .. } => Ok(()),
                });
                self.print_ir = saved_print_ir;
                self.namespaces.set_current(&saved);
                result?;
                self.mark_library_loaded();
                println!("Loaded standard library from {}", prelude_path);
                return Ok(());
            }
        }

        println!("Note: prelude.tlsp not found, starting without standard library");
        Ok(())
    }

    /// Evaluate only the top-level forms of `source` that either define a name
    /// in `names` or define nothing at all (`in-ns`). Errors if any requested
    /// name was never seen — the allowlist and the file must not drift apart.
    fn eval_selected_forms(&mut self, source: &str, names: &[&str]) -> Result<()> {
        let tokens = tokenize(source)?;
        let ast = parse(&tokens[..], &self.namespaces)?;
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for form in ast {
            match Self::defined_name(&form) {
                Some(name) => {
                    if let Some(&kept) = names.iter().find(|n| **n == name) {
                        seen.insert(kept);
                        self.eval_form(form)?;
                    }
                }
                None => { self.eval_form(form)?; }
            }
        }
        let missing: Vec<&str> = names.iter().copied().filter(|n| !seen.contains(n)).collect();
        if !missing.is_empty() {
            bail!("minimal prelude allowlist names not found in prelude.tlsp: {}",
                missing.join(", "));
        }
        Ok(())
    }

    /// The name a top-level `def`/`defn`/`defmacro` form defines, if any.
    fn defined_name(form: &SExpr) -> Option<&str> {
        let SExpr::List(items) = form else { return None };
        match &items[..] {
            [SExpr::Symbol(_, head), SExpr::Symbol(_, name), ..]
                if head == "def" || head == "defn" || head == "defmacro" || head == "def-arities" => Some(name),
            _ => None,
        }
    }
    
    fn load_ns_source(name: &str) -> Result<String> {
        let rel = name.replace('.', "/") + ".tlsp";
        let candidates = [rel.clone(), format!("std/{rel}"), format!("../{rel}")];

        let ns_path = candidates.iter()
            .find(|p| Path::new(p).exists())
            .ok_or_else(|| anyhow!("cannot find namespace `{}`", name))?;
        fs::read_to_string(&ns_path)
                .map_err(|e| anyhow!("Failed to load ns_path: {}", e))
    }

    /// Parse a single require spec and apply it. Clojure-style, order-independent:
    ///   lib                              — load only
    ///   [lib :as x]                      — alias
    ///   [lib :refer [a b]]               — refer the named symbols
    ///   [lib :refer :all]                — refer every public symbol
    ///   [lib :as x :refer [a b]]         — combine options (any order)
    fn process_require_inner(&mut self, specs: &[SExpr]) -> Result<()> {
        let (name, opts) = match specs {
            [SExpr::Symbol(_, name), opts @ ..] => (name.clone(), opts),
            _ => bail!("require spec must start with a namespace symbol, got: {:?}", specs),
        };
        self.ensure_namespace_loaded(&name)?;

        let mut i = 0;
        while i < opts.len() {
            match &opts[i] {
                SExpr::Keyword(_, k) if k == "as" => {
                    let Some(SExpr::Symbol(_, alias)) = opts.get(i + 1) else {
                        bail!(":as requires an alias symbol");
                    };
                    self.namespaces.alias_ns(alias, &name);
                    i += 2;
                }
                SExpr::Keyword(_, k) if k == "refer" => {
                    match opts.get(i + 1) {
                        Some(SExpr::Vector(referred)) => {
                            let syms = referred.iter().map(|s| match s {
                                SExpr::Symbol(_, n) => Ok(n.clone()),
                                _ => Err(anyhow!(":refer requires a vector of symbols, got: {:?}", s)),
                            }).collect::<Result<Vec<String>>>()?;
                            self.namespaces.refer_symbols(&name, syms);
                        }
                        Some(SExpr::Keyword(_, all)) if all == "all" => {
                            let current = self.namespaces.current_name.clone();
                            self.namespaces.refer_into(&current, &name);
                        }
                        other => bail!(":refer requires a vector of symbols or :all, got: {:?}", other),
                    }
                    i += 2;
                }
                other => bail!("unsupported require option: {:?}", other),
            }
        }
        Ok(())
    }

    fn ensure_namespace_loaded(&mut self, name: &str) -> Result<()> {
        if self.namespaces.exists(name) { return Ok(())};
        let source = Tantalisp::load_ns_source(name)?;
        let current_ns = self.namespaces.current_name.clone();
        let res = self.eval_source(&source);
        self.namespaces.set_current(&current_ns);
        res.map(|_| ())
    }

    pub(crate) fn native_libs_mut(&mut self) -> Option<&mut crate::ffi::native_libs::NativeLibs> {
        match &mut self.backend {
            Backend::Jit { cs, .. } => Some(&mut cs.native_libs),
            Backend::Interpreted(_) => None,
        }
    }

    fn process_require(&mut self, specs_expr: SExpr) -> Result<()> {
        match specs_expr {
            SExpr::Symbol(_, name) => {     
                self.ensure_namespace_loaded(&name)?;
                Ok(())
            },
            SExpr::List(specs) => self.process_require_inner(&specs),
            SExpr::Vector(specs) => self.process_require_inner(&specs),
            _ => bail!("Invalid require specs, expected a list")
        }
    }

}