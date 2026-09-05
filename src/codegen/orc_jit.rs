use std::ffi::CString;
use std::os::raw::c_void;
use std::sync::Mutex;

use anyhow::{Result, anyhow, bail};
use imbl::HashMap;
use inkwell::{OptimizationLevel, llvm_sys::{core::{LLVMSetDataLayout, LLVMSetTarget}, error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage}, orc2::{LLVMJITEvaluatedSymbol, LLVMJITSymbolFlags, LLVMJITSymbolGenericFlags::{LLVMJITSymbolGenericFlagsCallable, LLVMJITSymbolGenericFlagsExported}, LLVMOrcAbsoluteSymbols, LLVMOrcCSymbolMapPair, LLVMOrcCreateNewThreadSafeContext, LLVMOrcCreateNewThreadSafeModule, LLVMOrcDisposeMaterializationUnit, LLVMOrcDisposeThreadSafeContext, LLVMOrcExecutionSessionSetErrorReporter, LLVMOrcExecutorAddress, LLVMOrcJITDylibDefine, LLVMOrcJITTargetMachineBuilderCreateFromTargetMachine, LLVMOrcThreadSafeContextGetContext, LLVMOrcThreadSafeContextRef, lljit::{LLVMOrcCreateLLJIT, LLVMOrcCreateLLJITBuilder, LLVMOrcDisposeLLJIT, LLVMOrcLLJITAddLLVMIRModule, LLVMOrcLLJITBuilderRef, LLVMOrcLLJITBuilderSetJITTargetMachineBuilder, LLVMOrcLLJITGetDataLayoutStr, LLVMOrcLLJITGetExecutionSession, LLVMOrcLLJITGetMainJITDylib, LLVMOrcLLJITGetTripleString, LLVMOrcLLJITLookup, LLVMOrcLLJITMangleAndIntern, LLVMOrcLLJITRef}}, prelude::LLVMContextRef}, module::Module, targets::{CodeModel, InitializationConfig, RelocMode, Target, TargetMachine}};
pub struct LLJit {
    jit: LLVMOrcLLJITRef,
    tsc: LLVMOrcThreadSafeContextRef,
    /// collects errors from each operation via LLVMOrcExecutionSessionSetErrorReporter
    session_errors: Box<Mutex<Vec<String>>>,
    absolute_symbols: HashMap<String, u64>
}

/// ES error-reporter callback. Receives OWNERSHIP of `err` and must consume it.
extern "C" fn report_session_error(ctx: *mut c_void, err: LLVMErrorRef) {
    let log = unsafe { &*(ctx as *const Mutex<Vec<String>>) };
    if let Some(msg) = unsafe { error_message(err) } {
        log.lock().unwrap().push(msg);
    }
}

impl Drop for LLJit {
    fn drop(&mut self) {
        unsafe {
            if let Err(e) = consume_error(LLVMOrcDisposeLLJIT(self.jit)) {
                eprintln!("OrcJit::Drop err: {e}");
            }
            LLVMOrcDisposeThreadSafeContext(self.tsc);
        }
    }
}

impl LLJit {
    pub fn new() -> Result<LLJit> {
        let mut jit: LLVMOrcLLJITRef = std::ptr::null_mut();

        Target::initialize_native(&InitializationConfig::default()).map_err(|s| anyhow!(s))?;

        let llvm_triple = TargetMachine::get_default_triple();
        let tm = Target::from_triple(&llvm_triple)
            .map_err(|e| anyhow!("failed to resolve native target triple: {e}"))?
            .create_target_machine(&llvm_triple, 
                &TargetMachine::get_host_cpu_name().to_string(), 
                &TargetMachine::get_host_cpu_features().to_string(),
                OptimizationLevel::Aggressive, 
                RelocMode::Default, 
                CodeModel::JITDefault)
            .ok_or_else(|| anyhow!("failed to create native target machine"))?;

        unsafe {
            let jtmb = LLVMOrcJITTargetMachineBuilderCreateFromTargetMachine(
                    tm.as_mut_ptr());
            // jtmb took ownership of TargetMachine         
            std::mem::forget(tm);
            let bld: LLVMOrcLLJITBuilderRef = LLVMOrcCreateLLJITBuilder();
            LLVMOrcLLJITBuilderSetJITTargetMachineBuilder(bld, jtmb);
            let err = LLVMOrcCreateLLJIT(&mut jit, bld);
            consume_error(err)?
        }

        let tsc = unsafe { LLVMOrcCreateNewThreadSafeContext() };

        let session_errors: Box<Mutex<Vec<String>>> = Box::new(Mutex::new(Vec::new()));
        unsafe {
            LLVMOrcExecutionSessionSetErrorReporter(
                LLVMOrcLLJITGetExecutionSession(jit),
                report_session_error,
                &*session_errors as *const Mutex<Vec<String>> as *mut c_void,
            );
        }

        Ok(LLJit { jit, tsc, session_errors, absolute_symbols: HashMap::new() })
    }

    /// Consume an operation's error, attaching any root-cause diagnostics the
    /// ExecutionSession reported during the operation.
    fn check(&self, err: LLVMErrorRef) -> Result<()> {
        let result = unsafe { consume_error(err) };
        let reported: Vec<String> = std::mem::take(&mut *self.session_errors.lock().unwrap());
        match result {
            Ok(()) => {
                // A report without a failing op would otherwise vanish silently.
                for msg in reported {
                    eprintln!("LLJIT session error (operation succeeded): {msg}");
                }
                Ok(())
            }
            Err(e) if reported.is_empty() => Err(e),
            Err(e) => Err(anyhow!("{e} (root cause: {})", reported.join("; "))),
        }
    }

    /// The raw context living inside the session ThreadSafeContext.
    ///
    /// Rules (unchecked — the C API trusts the caller):
    /// - Every module handed to `add_module` MUST be built from this context.
    /// - Wrap it via `Box::leak(Box::new(unsafe { Context::new(raw) }))` — the context is
    ///   owned by the TSC, so a wrapper whose Drop runs would double-dispose it.
    /// - The `OrcJit` must outlive every inkwell object built on this context; the leaked
    ///   wrapper's `'static` describes the wrapper, not the context.
    pub fn raw_context(&self) -> LLVMContextRef {
        unsafe { LLVMOrcThreadSafeContextGetContext(self.tsc) }
    }

    /// Add one line's module.
    pub fn add_module(&mut self, module: Module) -> Result<()> {
        unsafe {
            let m_ref = module.as_mut_ptr();
            LLVMSetDataLayout(m_ref, LLVMOrcLLJITGetDataLayoutStr(self.jit));
            LLVMSetTarget(m_ref, LLVMOrcLLJITGetTripleString(self.jit));
            std::mem::forget(module); // the TSM owns it from the next line on
            let tsm = LLVMOrcCreateNewThreadSafeModule(m_ref, self.tsc);
            let dylib = LLVMOrcLLJITGetMainJITDylib(self.jit);
            let err = LLVMOrcLLJITAddLLVMIRModule(self.jit, dylib, tsm);
            self.check(err)?;
            Ok(())
        }
    }

    /// Resolve a function address (LLVMOrcLLJITLookup — handles mangling)
    pub fn lookup(&self, name: &str) -> Result<u64> {
        unsafe {
            let mut addr: LLVMOrcExecutorAddress = 0;
            let c_name = std::ffi::CString::new(name)?;
            let err = LLVMOrcLLJITLookup(self.jit, &mut addr, c_name.as_ptr());
            self.check(err)?;
            Ok(addr)
        }
    }

    /// Idempotent version of define_absolute_symbol which throws on multiple attempts
    pub fn ensure_absolute_symbol(&mut self, name: &str, addr: u64) -> Result<()> {
        match self.absolute_symbols.get(name) {
            Some(&current) if current == addr => Ok(()),
            Some(&current) => bail!("native symbol '{name}' is already defined at {current:#x}, cannot redefine at {addr:#x}"),
            None => { self.define_absolute_symbol(name, addr) }
        }
    }

    /// Define an absolute symbol (FFI: defnative's cached dlsym address).
    pub fn define_absolute_symbol(&mut self, name: &str, addr: u64) -> Result<()> {
        self.define_absolute_symbols(&[(name, addr)])
    }

    /// Define an absolute symbols (FFI: defnative's cached dlsym address).
    pub fn define_absolute_symbols(&mut self, symbols: &[(&str, u64)]) -> Result<()> {
         unsafe {
            let c_names = symbols.iter().map(|(name, addr)| {
                let c_name = std::ffi::CString::new(*name)?;
                Ok((c_name, *addr))
            }).collect::<Result<Vec<(CString, u64)>>>()?;

            let mut map_pairs:Vec<LLVMOrcCSymbolMapPair> = c_names.iter()
                .map(|(c_name, addr)| {
                    let mangled_entry = LLVMOrcLLJITMangleAndIntern(self.jit, c_name.as_ptr());

                    LLVMOrcCSymbolMapPair {
                        Name: mangled_entry,
                        Sym: LLVMJITEvaluatedSymbol {
                            Address: *addr,
                            Flags: LLVMJITSymbolFlags {                    
                                GenericFlags: LLVMJITSymbolGenericFlagsExported as u8
                                | LLVMJITSymbolGenericFlagsCallable as u8,
                                TargetFlags: 0
                            }
                        },
                    }
            }).collect();
   

 
            let mu = LLVMOrcAbsoluteSymbols(
                map_pairs.as_mut_ptr(), map_pairs.len());
            let dylib = LLVMOrcLLJITGetMainJITDylib(self.jit);
            let err = LLVMOrcJITDylibDefine(dylib, mu);
            if !err.is_null()  {
                // ownership of materialization_unit stayed with caller due to error, we need to explicitly clean up
                // when can define fail? This name is already used in this dylib!
                LLVMOrcDisposeMaterializationUnit(mu);
            }
            self.check(err)?;
        }
        for (sym, addr) in symbols {
            self.absolute_symbols.insert(sym.to_string(), *addr);
        }
        Ok(())       
    }

    /// Attach a search generator for a loaded dylib (FFI: native-load).
    pub fn add_library_generator(&mut self, path: &str) -> Result<()> {
        // The FFI work implements this (proposals/ffi-implementation.md);
        // until then it must be an error a caller can handle, not a
        // `todo!()` process abort.
        Err(anyhow!("native library loading is not implemented yet (FFI): cannot load {path}"))
    }
}

/// None for a null (success) ref; otherwise consumes the error and returns its message.
unsafe fn error_message(err: LLVMErrorRef) -> Option<String> {
    unsafe {
        if err.is_null() { return None; }
        let c_msg = LLVMGetErrorMessage(err); // consumes err
        let msg = std::ffi::CStr::from_ptr(c_msg).to_string_lossy().into_owned();
        LLVMDisposeErrorMessage(c_msg);
        Some(msg)
    }
}

unsafe fn consume_error(err: LLVMErrorRef) -> Result<()> {
    match unsafe { error_message(err) } {
        None => Ok(()),
        Some(msg) => Err(anyhow!("LLJIT: {msg}")),
    }
}

#[cfg(test)]
mod orc_jit_test {
    use inkwell::context::Context;

    use super::*;

    /// A module with one nullary i64 function returning `val`.
    fn const_fn_module<'ctx>(
        ctx: &'ctx Context,
        module_name: &str,
        fn_name: &str,
        val: i64,
    ) -> Module<'ctx> {
        let module = ctx.create_module(module_name);
        let builder = ctx.create_builder();
        let fn_val = module.add_function(fn_name, ctx.i64_type().fn_type(&[], false), None);
        builder.position_at_end(ctx.append_basic_block(fn_val, "entry"));
        let ret = ctx.i64_type().const_int(val as u64, false);
        builder.build_return(Some(&ret)).expect("build_return failed");
        module
    }

    #[test]
    fn create_module_and_call_fn() {
        let fn_name = "answer";
        let expected_result:i64 = 42;

        let mut jit = LLJit::new().expect("OrcJit::new failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context())}));
        
        let module = ctx.create_module("line0");
        let builder = ctx.create_builder();
        let fn_ty = ctx.i64_type().fn_type(&[], false);
        let fn_val = module.add_function(fn_name, fn_ty, None);
        let entry_bb = ctx.append_basic_block(fn_val, "entry");
        builder.position_at_end(entry_bb);
        let return_val = ctx.i64_type().const_int(expected_result as u64, false);
        builder.build_return(Some(&return_val)).expect("builder.build_return failed");

        jit.add_module(module).expect("jit.add_module failed");

        let ans_fn_ptr = jit.lookup(fn_name).expect("jit.lookup failed");

        let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(ans_fn_ptr as usize) };

        assert_eq!(f(), expected_result)

        
    }

    #[test]
    fn repl_like_cross_module_call() {
        let fn_0 = "f";
        let fn_1 = "g";
        let expected_result:i64 = 42;

        let mut jit = LLJit::new().expect("OrcJit::new failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context())}));
        
        // first repl line, define function
        let module_0 = ctx.create_module("repl_line0");
        let builder = ctx.create_builder();
        let fn_ty = ctx.i64_type().fn_type(&[], false);
        let fn_val = module_0.add_function(fn_0, fn_ty, None);
        let entry_bb = ctx.append_basic_block(fn_val, "entry");
        builder.position_at_end(entry_bb);
        let return_val = ctx.i64_type().const_int(expected_result as u64, false);
        builder.build_return(Some(&return_val)).expect("builder.build_return failed");

        jit.add_module(module_0).expect("jit.add_module 0 failed");
        // execute repl_line0, as the repl would
        let f0_ptr = jit.lookup(fn_0).expect("lookup f failed");
        let f0: extern "C" fn() -> i64 = unsafe { std::mem::transmute(f0_ptr as usize) };
        assert_eq!(f0(), expected_result);


        let module_1 = ctx.create_module("repl_line1");
        let builder = ctx.create_builder();
        let fn_ty = ctx.i64_type().fn_type(&[], false);
        let fn_0 = module_1.add_function(fn_0, fn_ty, None);

        let fn_val = module_1.add_function(fn_1, fn_ty, None);
        let entry_bb = ctx.append_basic_block(fn_val, "entry");
        builder.position_at_end(entry_bb);
        let call = builder
            .build_call(fn_0, &[] , "call_f")
            .expect("build_call failed");
        let return_val = call.try_as_basic_value().basic().expect("return_value failed");
        builder.build_return(Some(&return_val)).expect("builder.build_return failed");

        jit.add_module(module_1).expect("jit.add_module 1 failed");

        let fn1_ptr = jit.lookup(fn_1).expect("jit.lookup failed");

        let g: extern "C" fn() -> i64 = unsafe { std::mem::transmute(fn1_ptr as usize) };

        assert_eq!(g(), expected_result)

        
    }


     #[test]
    fn cross_module_name_collision() {
        let duplicate_name = "dup_symbol_name";
        let expected_result:i64 = 42;

        let mut jit = LLJit::new().expect("OrcJit::new failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context())}));
        
        // first repl line, define function
        let module_0 = ctx.create_module("repl_line0");
        let builder = ctx.create_builder();
        let fn_ty = ctx.i64_type().fn_type(&[], false);
        let fn_val = module_0.add_function(duplicate_name, fn_ty, None);
        let entry_bb = ctx.append_basic_block(fn_val, "entry");
        builder.position_at_end(entry_bb);
        let return_val = ctx.i64_type().const_int(expected_result as u64, false);
        builder.build_return(Some(&return_val)).expect("builder.build_return failed");

        jit.add_module(module_0).expect("jit.add_module 0 failed");
        // execute repl_line0, as the repl would
        let f0_ptr = jit.lookup(duplicate_name).expect("lookup f failed");
        let f0: extern "C" fn() -> i64 = unsafe { std::mem::transmute(f0_ptr as usize) };
        assert_eq!(f0(), expected_result);


        let module_1 = ctx.create_module("repl_line1");
        let builder = ctx.create_builder();
        let fn_ty = ctx.i64_type().fn_type(&[], false);

        let fn_val = module_1.add_function(duplicate_name, fn_ty, None);
        let entry_bb = ctx.append_basic_block(fn_val, "entry");
        builder.position_at_end(entry_bb);
        let return_val = ctx.i64_type().const_int(1 as u64, false);
        builder.build_return(Some(&return_val)).expect("builder.build_return failed");


        // defining duplicate symbol should fail
        let mod_1 = jit.add_module(module_1);
        let msg = mod_1.expect_err("duplicate cross-module definition must error").to_string();
        assert!(msg.contains(duplicate_name), "error should name the symbol, got: {msg}");

        // confirm original symbol still works

        let f0_ptr = jit.lookup(duplicate_name).expect("lookup f failed");
        let f0: extern "C" fn() -> i64 = unsafe { std::mem::transmute(f0_ptr as usize) };
        assert_eq!(f0(), expected_result);
        
    }

    #[test]
    fn define_absolute_symbol() {
        let fn_name = "id";
        let expected_result:i64 = 42;

        extern "C" fn id(x: i64) -> i64  {
            x
        }


        let mut jit = LLJit::new().expect("OrcJit::new failed");

        jit.define_absolute_symbol(fn_name, id as *const () as u64).expect("define_absolute_symbol failed");


        let fn_ptr = jit.lookup(fn_name).expect("jit.lookup failed");

        let f: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(fn_ptr as usize) };
        assert_eq!(f(expected_result), expected_result)


    }

    /// The runtime-boundary prove-out: an IR module CALLS a defined absolute symbol,
    /// forcing materialization to resolve an undefined reference against the absolute
    /// definition — what every tantalisp module will do against the runtime symbols.
    #[test]
    fn module_calls_absolute_symbol() {
        extern "C" fn native_id(x: i64) -> i64 {
            x
        }

        let mut jit = LLJit::new().expect("LLJit::new failed");
        jit.define_absolute_symbol("native_id", native_id as *const () as u64)
            .expect("define_absolute_symbol failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context()) }));
        let module = ctx.create_module("line0");
        let builder = ctx.create_builder();
        let i64_ty = ctx.i64_type();

        // Declaration only (no body): an undefined reference the JITDylib must resolve.
        let id_fn_ty = i64_ty.fn_type(&[i64_ty.into()], false);
        let id_decl = module.add_function("native_id", id_fn_ty, None);

        let answer = module.add_function("answer", i64_ty.fn_type(&[], false), None);
        builder.position_at_end(ctx.append_basic_block(answer, "entry"));
        let forty_two = i64_ty.const_int(42, false);
        let call = builder
            .build_call(id_decl, &[forty_two.into()], "call_native_id")
            .expect("build_call failed");
        let ret = call.try_as_basic_value().basic().expect("native_id returns a value");
        builder.build_return(Some(&ret)).expect("build_return failed");

        jit.add_module(module).expect("add_module failed");

        let addr = jit.lookup("answer").expect("lookup failed");
        let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(addr as usize) };
        assert_eq!(f(), 42)
    }

    /// Covers the dispose-on-failure branch in define_absolute_symbols (Define's
    /// ownership is inverted: failure leaves the MU with the caller) and pins the
    /// duplicate-name failure mode as a clean error, not UB — the session-unique
    /// emitted-names invariant relies on this being loud.
    #[test]
    fn duplicate_absolute_symbol_is_a_clean_error() {
        extern "C" fn native_id(x: i64) -> i64 {
            x
        }

        let mut jit = LLJit::new().expect("LLJit::new failed");
        jit.define_absolute_symbol("dup", native_id as *const () as u64)
            .expect("first define failed");

        let second = jit.define_absolute_symbol("dup", native_id as *const () as u64);
        let msg = second.expect_err("second define of the same name must error").to_string();
        assert!(msg.contains("dup"), "error should name the offending symbol, got: {msg}");
    }

    /// The LAZY failure mode: an undefined reference is legal at add_module (that is
    /// what declarations are); the error surfaces at lookup, when materialization
    /// tries to resolve it. In REPL terms, "line N referenced something that doesn't
    /// exist" blames the lookup, not the add — the session must translate this.
    #[test]
    fn unresolvable_reference_fails_at_lookup_not_add() {
        let mut jit = LLJit::new().expect("LLJit::new failed");
        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context()) }));

        let module = ctx.create_module("caller_line");
        let builder = ctx.create_builder();
        let i64_ty = ctx.i64_type();
        let missing_decl = module.add_function("missing_fn", i64_ty.fn_type(&[], false), None);
        let caller = module.add_function("caller", i64_ty.fn_type(&[], false), None);
        builder.position_at_end(ctx.append_basic_block(caller, "entry"));
        let call = builder
            .build_call(missing_decl, &[], "call_missing")
            .expect("build_call failed");
        let ret = call.try_as_basic_value().basic().expect("missing_fn returns a value");
        builder.build_return(Some(&ret)).expect("build_return failed");

        // The add SUCCEEDS: undefined references stay legal until materialization.
        jit.add_module(module)
            .expect("add_module should succeed despite the undefined reference");

        // The failure surfaces at lookup. The raw lookup Result names only the symbol
        // we ASKED for ("Failed to materialize { _caller }"); the root cause
        // ("Symbols not found: [ _missing_fn ]") arrives via the ExecutionSession's
        // error reporter, which our installed callback captures and check() stitches
        // onto the Result — so the user-facing error carries the missing NAME.
        let msg = jit
            .lookup("caller")
            .expect_err("lookup must fail to materialize")
            .to_string();
        assert!(msg.contains("caller"), "error names the requested symbol, got: {msg}");
        assert!(
            msg.contains("missing_fn"),
            "captured root cause should name the missing symbol, got: {msg}"
        );

        // The failed symbol stays failed on retry — an error, not UB.
        assert!(jit.lookup("caller").is_err(), "second lookup should also error");

        // ...but the dylib survives: unrelated new work still lands and runs.
        let recovery = const_fn_module(ctx, "recovery_line", "recovery", 7);
        jit.add_module(recovery)
            .expect("dylib should accept new modules after a failed materialization");
        let addr = jit.lookup("recovery").expect("recovery lookup failed");
        let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(addr as usize) };
        assert_eq!(f(), 7)
    }

    /// The production path in miniature: the runtime's 67 symbols will arrive as ONE
    /// batch MU. Exercises the pairs array and entry refs at n > 1.
    #[test]
    fn batch_absolute_symbols_resolve_in_one_module() {
        extern "C" fn native_inc(x: i64) -> i64 {
            x + 1
        }
        extern "C" fn native_double(x: i64) -> i64 {
            x * 2
        }
        extern "C" fn native_unused(x: i64) -> i64 {
            x
        }

        let mut jit = LLJit::new().expect("LLJit::new failed");
        jit.define_absolute_symbols(&[
            ("native_inc", native_inc as *const () as u64),
            ("native_double", native_double as *const () as u64),
            ("native_unused", native_unused as *const () as u64),
        ])
        .expect("batch define failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context()) }));
        let module = ctx.create_module("line0");
        let builder = ctx.create_builder();
        let i64_ty = ctx.i64_type();
        let unary_ty = i64_ty.fn_type(&[i64_ty.into()], false);
        let inc_decl = module.add_function("native_inc", unary_ty, None);
        let double_decl = module.add_function("native_double", unary_ty, None);

        // answer() = native_double(native_inc(20)) = (20 + 1) * 2 = 42
        let answer = module.add_function("answer", i64_ty.fn_type(&[], false), None);
        builder.position_at_end(ctx.append_basic_block(answer, "entry"));
        let twenty = i64_ty.const_int(20, false);
        let inced = builder
            .build_call(inc_decl, &[twenty.into()], "call_inc")
            .expect("build_call failed")
            .try_as_basic_value()
            .basic()
            .expect("native_inc returns a value");
        let doubled = builder
            .build_call(double_decl, &[inced.into()], "call_double")
            .expect("build_call failed")
            .try_as_basic_value()
            .basic()
            .expect("native_double returns a value");
        builder.build_return(Some(&doubled)).expect("build_return failed");

        jit.add_module(module).expect("add_module failed");
        let addr = jit.lookup("answer").expect("lookup failed");
        let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(addr as usize) };
        assert_eq!(f(), 42)
    }

    /// Pure symbol-table miss, no module involved — the REPL's undefined-variable
    /// path in miniature.
    #[test]
    fn lookup_of_unknown_symbol_is_a_clean_error() {
        let jit = LLJit::new().expect("LLJit::new failed");
        let msg = jit
            .lookup("no_such_symbol")
            .expect_err("lookup of an unknown symbol must error")
            .to_string();
        assert!(msg.contains("no_such_symbol"), "error should name the symbol, got: {msg}");
    }

    /// Absolute symbols and module-emitted symbols share ONE namespace (the dylib
    /// table): a module defining a name already taken by an absolute symbol is the
    /// same eager duplicate error.
    #[test]
    fn module_colliding_with_absolute_symbol_is_rejected() {
        extern "C" fn native_id(x: i64) -> i64 {
            x
        }

        let mut jit = LLJit::new().expect("LLJit::new failed");
        jit.define_absolute_symbol("taken_name", native_id as *const () as u64)
            .expect("define failed");

        let ctx = Box::leak(Box::new(unsafe { Context::new(jit.raw_context()) }));
        let module = const_fn_module(ctx, "line0", "taken_name", 1);
        let msg = jit
            .add_module(module)
            .expect_err("collision with an absolute symbol must error")
            .to_string();
        assert!(msg.contains("taken_name"), "error should name the symbol, got: {msg}");
    }
}