use std::ffi::{CStr, CString};

use anyhow::{Result, anyhow};
use inkwell::{llvm_sys::{core::{LLVMSetDataLayout, LLVMSetTarget}, error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage}, orc2::{LLVMJITEvaluatedSymbol, LLVMJITSymbolFlags, LLVMJITSymbolGenericFlags::{LLVMJITSymbolGenericFlagsCallable, LLVMJITSymbolGenericFlagsExported}, LLVMOrcAbsoluteSymbols, LLVMOrcCSymbolMapPair, LLVMOrcCSymbolMapPairs, LLVMOrcCreateNewThreadSafeContext, LLVMOrcCreateNewThreadSafeModule, LLVMOrcDisposeMaterializationUnit, LLVMOrcDisposeThreadSafeContext, LLVMOrcExecutorAddress, LLVMOrcJITDylibDefine, LLVMOrcThreadSafeContextGetContext, LLVMOrcThreadSafeContextRef, lljit::{LLVMOrcCreateLLJIT, LLVMOrcCreateLLJITBuilder, LLVMOrcDisposeLLJIT, LLVMOrcLLJITAddLLVMIRModule, LLVMOrcLLJITBuilderRef, LLVMOrcLLJITGetDataLayoutStr, LLVMOrcLLJITGetMainJITDylib, LLVMOrcLLJITGetTripleString, LLVMOrcLLJITLookup, LLVMOrcLLJITMangleAndIntern, LLVMOrcLLJITRef}}, prelude::LLVMContextRef}, module::Module, targets::{InitializationConfig, Target}};
pub struct LLJit {
    jit: LLVMOrcLLJITRef,
    tsc: LLVMOrcThreadSafeContextRef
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

        unsafe {
            let bld: LLVMOrcLLJITBuilderRef = LLVMOrcCreateLLJITBuilder();
            let err = LLVMOrcCreateLLJIT(&mut jit, bld);
            consume_error(err)?
        }

        let tsc = unsafe { LLVMOrcCreateNewThreadSafeContext() };
        Ok(LLJit {jit, tsc})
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
            consume_error(err)?;
            Ok(())
        }
    }

    /// Resolve a function address (LLVMOrcLLJITLookup — handles mangling)
    pub fn lookup(&self, name: &str) -> Result<u64> {
        unsafe {
            let mut addr: LLVMOrcExecutorAddress = 0;
            let c_name = std::ffi::CString::new(name)?;
            let err = LLVMOrcLLJITLookup(self.jit, &mut addr, c_name.as_ptr());
            consume_error(err)?;
            Ok(addr)
        }
    }

    /// Define an absolute symbol (FFI: defnative's cached dlsym address).
    pub fn define_absolute_symbol(&mut self, name: &str, addr: u64) -> Result<()> {
        self.define_absolute_symbols(&[(name, addr)])
    }

    pub fn define_absolute_symbols(&mut self, symbols: &[(&str, u64)]) -> Result<()> {
         unsafe {
            let symbols1 = symbols.iter().map(|(name, addr)| {
                let c_name = std::ffi::CString::new(*name)?;
                Ok((c_name, *addr))
            }).collect::<Result<Vec<(CString, u64)>>>()?;

            let mut map_pairs:Vec<LLVMOrcCSymbolMapPair> = symbols1.iter().map(|(c_name, addr)| {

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
            consume_error(err)?;
        }
        Ok(())       
    }

    /// Attach a search generator for a loaded dylib (FFI: native-load).
    pub fn add_library_generator(&mut self, path: &str) -> Result<()> {
        todo!();
    }
}

unsafe fn consume_error(err: LLVMErrorRef) -> Result<()> {
    unsafe {
        if err.is_null() { return Ok(())};
        let c_msg = LLVMGetErrorMessage(err);
        let msg = std::ffi::CStr::from_ptr(c_msg).to_string_lossy().into_owned();
        LLVMDisposeErrorMessage(c_msg);
        Err(anyhow!("LLJIT: {msg}"))
    }
}

#[cfg(test)]
mod orc_jit_test {
    use inkwell::context::Context;

    use super::*;

    #[test]
    fn create_orc_jit() {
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
}