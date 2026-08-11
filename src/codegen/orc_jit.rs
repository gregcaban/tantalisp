use anyhow::{Result, anyhow};
use inkwell::{llvm_sys::{core::{LLVMSetDataLayout, LLVMSetTarget}, error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage}, orc2::{LLVMOrcCreateNewThreadSafeContext, LLVMOrcCreateNewThreadSafeModule, LLVMOrcDisposeThreadSafeContext, LLVMOrcExecutorAddress, LLVMOrcThreadSafeContextGetContext, LLVMOrcThreadSafeContextRef, lljit::{LLVMOrcCreateLLJIT, LLVMOrcCreateLLJITBuilder, LLVMOrcDisposeLLJIT, LLVMOrcLLJITAddLLVMIRModule, LLVMOrcLLJITBuilderRef, LLVMOrcLLJITGetDataLayoutStr, LLVMOrcLLJITGetMainJITDylib, LLVMOrcLLJITGetTripleString, LLVMOrcLLJITLookup, LLVMOrcLLJITRef}}, prelude::LLVMContextRef}, module::Module, targets::{InitializationConfig, Target}};
pub struct OrcJit {
    orc_jit: LLVMOrcLLJITRef,
    tsc: LLVMOrcThreadSafeContextRef
}

impl Drop for OrcJit {
    fn drop(&mut self) {
        unsafe {
            if let Err(e) = consume_error(LLVMOrcDisposeLLJIT(self.orc_jit)) {
                eprintln!("OrcJit::Drop err: {e}");
            }
            LLVMOrcDisposeThreadSafeContext(self.tsc);
        }
    }
}

impl OrcJit {
    pub fn new() -> Result<OrcJit> {
        let mut jit: LLVMOrcLLJITRef = std::ptr::null_mut();

        Target::initialize_native(&InitializationConfig::default()).map_err(|s| anyhow!(s))?;

        unsafe {
            let bld: LLVMOrcLLJITBuilderRef = LLVMOrcCreateLLJITBuilder();
            let err = LLVMOrcCreateLLJIT(&mut jit, bld);
            consume_error(err)?
        }

        let tsc = unsafe { LLVMOrcCreateNewThreadSafeContext() };
        Ok(OrcJit {orc_jit: jit, tsc})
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

    pub fn add_module(&mut self, module: Module) -> Result<()> {
        unsafe {
            let m_ref = module.as_mut_ptr();
            LLVMSetDataLayout(m_ref, LLVMOrcLLJITGetDataLayoutStr(self.orc_jit));
            LLVMSetTarget(m_ref, LLVMOrcLLJITGetTripleString(self.orc_jit));
            std::mem::forget(module); // the TSM owns it from the next line on
            let tsm = LLVMOrcCreateNewThreadSafeModule(m_ref, self.tsc);
            let dylib = LLVMOrcLLJITGetMainJITDylib(self.orc_jit);
            let err = LLVMOrcLLJITAddLLVMIRModule(self.orc_jit, dylib, tsm);
            consume_error(err)?;
            Ok(())
        }
    }

    pub fn lookup(&self, name: &str) -> Result<u64> {
        unsafe {
            let mut addr: LLVMOrcExecutorAddress = 0;
            let c_name = std::ffi::CString::new(name)?;
            let err = LLVMOrcLLJITLookup(self.orc_jit, &mut addr, c_name.as_ptr());
            consume_error(err)?;
            Ok(addr)
        }
    }

    pub fn define_absolute_symbol(&mut self, name: &str, addr: u64) -> Result<()> {
        todo!();
    }

    /// Attach a search generator for a loaded dylib (FFI: native-load).
    pub fn add_library_generator(&mut self, path: &str) -> Result<()> {
        todo!();
    }
}

unsafe fn consume_error(err: LLVMErrorRef) -> Result<()> {
    if err.is_null() { return Ok(())};
    let c_msg = LLVMGetErrorMessage(err);
    let msg = std::ffi::CStr::from_ptr(c_msg).to_string_lossy().into_owned();
    LLVMDisposeErrorMessage(c_msg);
    Err(anyhow!("LLJIT: {msg}"))
}

#[cfg(test)]
mod orc_jit_test {
    use inkwell::context::Context;

use super::*;

    #[test]
    fn create_orc_jit() {
        let fn_name = "answer";
        let expected_result:i64 = 42;

        let mut jit = OrcJit::new().expect("OrcJit::new failed");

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
}