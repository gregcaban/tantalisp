use crate::ir::ir_types::{FunctionId, Operator, SymbolId, Type};

pub type MethodId = SymbolId;

pub struct MethodSignature { pub params: Vec<Type>, pub return_type: Type}

pub type TypeId = usize; 

pub enum MethodEntry {
    Operator {  sig: MethodSignature, impls: Vec<MethodImpl> },
    ProtocolMethod {  sig:MethodSignature,   protocol: TypeId,  dynamic_dispatch_stub: FunctionId}
}

pub struct MethodImpl {
    pub dispatch: Vec<Type>,
    pub body: MethodBody
}

pub enum MethodBody {
    Intrinsic(Operator),
    Function(FunctionId)
}
