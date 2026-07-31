
use std::collections::HashMap;

use crate::ir::{ir_types::{FunctionId, Operator, SymbolId, Type, TypeId}, namespaces::{Namespace, Namespaces}};

pub type MethodId = SymbolId;

pub struct MethodSignature { pub params: Vec<Type>, pub return_type: Type}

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

impl From<&Operator> for MethodEntry {
    fn from(op: &Operator) -> Self {
        let param_types = op.required_arg_types();
        let return_type = op.result_type(&param_types);
        let sig = MethodSignature {
            params: param_types.clone(), 
            return_type
        };
        let mi = MethodImpl {
            dispatch: param_types,
            body: MethodBody::Intrinsic(*op)
        };
        MethodEntry::Operator { sig, impls: vec![mi] }
    }
}