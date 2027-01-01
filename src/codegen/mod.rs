mod codegen;
pub(crate) mod runtime;
pub(crate) mod orc_jit;

pub use runtime::garbage_collector::{set_gc_debug_mode, start_gc_monitor};
pub use runtime::runtime_nano_time;
pub use codegen::CodeGen;