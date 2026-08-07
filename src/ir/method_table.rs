use crate::ir::ir_types::{FunctionId, Operator, SymbolId, Type, TypeId, TypeRep};

pub type MethodId = SymbolId;

#[derive(Clone)]
pub struct MethodSignature { pub params: Vec<Type>, pub return_type: Type}

#[derive(Clone)]
pub enum MethodEntry {
    Operator {  sig: MethodSignature, op: Operator, impls: Vec<MethodImpl>, wrapper_lambda: Option<FunctionId> },
    ProtocolMethod {  sig:MethodSignature,   protocol: TypeId,  dynamic_dispatch_stub: FunctionId}
}

impl MethodEntry {
    /// Pick the impl whose dispatch signature accepts `param_types`.
    /// `None` is not an error: at IR-lowering time most arg types are still
    /// `Any`, and variadic ops (`list`, n-ary `+`) never match a fixed-arity
    /// dispatch. Callers fall back to the operator's own typing rule.
    pub fn find_impl(&self, param_types: &[Type]) -> Option<&MethodImpl> {
        match self {
            MethodEntry::Operator { impls, .. } =>
                impls.iter().find(|m| m.dispatch_match(param_types)),
            MethodEntry::ProtocolMethod { .. } => None,
        }
    }

    pub fn update_function_id(&mut self, id: FunctionId) {
        match self {
            MethodEntry::Operator { wrapper_lambda, .. } => *wrapper_lambda = Some(id),
            MethodEntry::ProtocolMethod {  dynamic_dispatch_stub, .. } => *dynamic_dispatch_stub = id,
        }
    }
}

#[derive(Clone)]
pub struct MethodImpl {
    pub dispatch: Vec<Type>,
    pub return_type: TypeRep,
    pub body: MethodBody
}

impl MethodImpl {
    pub fn dispatch_match(&self, param_types: &[Type]) -> bool {
        self.dispatch.len() == param_types.len() &&
            self.dispatch.iter()
                .zip(param_types.iter())
                .all(|(d, p)| p.is_subtype_of(d))
    }
}

#[derive(Clone)]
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
            return_type: return_type.clone()
        };
        let op = *op;
        let mut op_impls = vec![];
        for param_types in op.possible_arg_types() {
            let return_type = op.result_type_rep(&param_types);
            let mi = MethodImpl {
                dispatch: param_types,
                return_type,
                body: MethodBody::Intrinsic(op.clone())
            };
            op_impls.push(mi);
        }
        
        MethodEntry::Operator { sig, op, impls: op_impls, wrapper_lambda: None }
    }
}

#[cfg(test)]
mod method_table_tests {
    use super::*;
    use crate::ir::ir_types::Rep;

    fn entry(op: Operator) -> MethodEntry {
        MethodEntry::from(&op)
    }

    fn dispatches(me: &MethodEntry) -> Vec<Vec<Type>> {
        match me {
            MethodEntry::Operator { impls, .. } => impls.iter().map(|i| i.dispatch.clone()).collect(),
            MethodEntry::ProtocolMethod { .. } => panic!("not an operator entry"),
        }
    }

    // --- possible_arg_types / entry construction -------------------------

    #[test]
    fn numeric_operator_expands_into_one_impl_per_concrete_numeric_type() {
        // `Numeric` is abstract — it must never be a dispatch key. Add gets a
        // monomorphic impl for each ground numeric type instead.
        assert_eq!(
            dispatches(&entry(Operator::Add)),
            vec![vec![Type::Int, Type::Int], vec![Type::Float, Type::Float]]
        );
        assert!(
            dispatches(&entry(Operator::Add)).iter().flatten().all(|t| t != &Type::Numeric),
            "no impl may dispatch on the abstract Numeric type"
        );
    }

    #[test]
    fn numeric_impls_carry_their_own_return_rep() {
        let me = entry(Operator::Add);
        let int_ret = me.find_impl(&[Type::Int, Type::Int]).unwrap().return_type.clone();
        let float_ret = me.find_impl(&[Type::Float, Type::Float]).unwrap().return_type.clone();
        assert_eq!(int_ret, TypeRep::new(Type::Int, Rep::Native));
        assert_eq!(float_ret, TypeRep::new(Type::Float, Rep::Native));
    }

    #[test]
    fn comparison_operator_returns_bool_for_both_numeric_impls() {
        let me = entry(Operator::Lt);
        for args in [[Type::Int, Type::Int], [Type::Float, Type::Float]] {
            let mi = me.find_impl(&args).expect("comparison must have an impl per numeric type");
            assert_eq!(mi.return_type.ty, Type::Bool, "{args:?} must compare to Bool");
        }
    }

    #[test]
    fn non_numeric_operator_gets_exactly_one_impl() {
        // Nothing to expand: required_arg_types has no Numeric.
        assert_eq!(dispatches(&entry(Operator::Not)), vec![vec![Type::Bool]]);
        assert_eq!(dispatches(&entry(Operator::Eq)), vec![vec![Type::Any, Type::Any]]);
        assert_eq!(dispatches(&entry(Operator::StringLen)), vec![vec![Type::String]]);
    }

    #[test]
    fn variadic_operator_gets_a_single_zero_arity_impl() {
        // `list`/`vector` take any number of args; required_arg_types is empty,
        // so the only impl matches the 0-arg call and nothing else. Callers must
        // fall back to the operator's typing rule — see `find_impl_is_not_an_error`.
        assert_eq!(dispatches(&entry(Operator::ListNew)), vec![Vec::<Type>::new()]);
        assert!(entry(Operator::ListNew).find_impl(&[Type::Int]).is_none());
    }

    #[test]
    fn every_builtin_operator_produces_at_least_one_impl() {
        for (name, op) in Operator::primop_names() {
            let me = MethodEntry::from(op);
            assert!(!dispatches(&me).is_empty(), "operator {name} produced no impls");
        }
    }

    #[test]
    fn intrinsic_body_round_trips_the_operator() {
        let me = entry(Operator::Mul);
        let mi = me.find_impl(&[Type::Int, Type::Int]).unwrap();
        assert!(matches!(mi.body, MethodBody::Intrinsic(Operator::Mul)));
    }

    // --- dispatch_match --------------------------------------------------

    #[test]
    fn dispatch_match_requires_exact_arity() {
        let mi = MethodImpl {
            dispatch: vec![Type::Int, Type::Int],
            return_type: TypeRep::of(Type::Int),
            body: MethodBody::Intrinsic(Operator::Add),
        };
        assert!(mi.dispatch_match(&[Type::Int, Type::Int]));
        assert!(!mi.dispatch_match(&[Type::Int]), "too few args must not match");
        assert!(!mi.dispatch_match(&[Type::Int, Type::Int, Type::Int]), "too many args must not match");
        assert!(!mi.dispatch_match(&[]), "zero args must not match a binary impl");
    }

    #[test]
    fn dispatch_match_accepts_subtypes_not_supertypes() {
        let me = entry(Operator::Eq); // dispatch: [Any, Any]
        assert!(me.find_impl(&[Type::Int, Type::String]).is_some(), "everything is a subtype of Any");

        // Conversely, Any is NOT a subtype of Int — an unrefined arg must not match.
        let me = entry(Operator::Add);
        assert!(me.find_impl(&[Type::Any, Type::Int]).is_none());
        assert!(me.find_impl(&[Type::Int, Type::Any]).is_none());
    }

    #[test]
    fn mixed_numeric_args_match_no_impl() {
        // (+ 1 2.0) — neither the Int/Int nor the Float/Float impl accepts it.
        // Resolution of mixed arithmetic is type inference's job, not dispatch's.
        let me = entry(Operator::Add);
        assert!(me.find_impl(&[Type::Int, Type::Float]).is_none());
        assert!(me.find_impl(&[Type::Float, Type::Int]).is_none());
    }

    #[test]
    fn find_impl_is_not_an_error_when_nothing_matches() {
        // The contract callers rely on: a miss is a normal outcome, so an
        // unrefined or variadic call site can fall back rather than fail.
        let me = entry(Operator::Add);
        assert!(me.find_impl(&[Type::Any, Type::Any]).is_none());
        assert!(me.find_impl(&[Type::String, Type::String]).is_none());
    }

    #[test]
    fn protocol_method_never_matches_an_impl() {
        let me = MethodEntry::ProtocolMethod {
            sig: MethodSignature { params: vec![Type::Any], return_type: Type::Any },
            protocol: TypeId(0),
            dynamic_dispatch_stub: FunctionId(7),
        };
        assert!(me.find_impl(&[Type::Any]).is_none());
    }

    // --- signature / wrapper slot ----------------------------------------

    #[test]
    fn signature_keeps_the_abstract_declared_types() {
        // The impls are monomorphic, but the *signature* stays abstract —
        // that's what documents the operator, and what backward inference reads.
        match entry(Operator::Add) {
            MethodEntry::Operator { sig, .. } => {
                assert_eq!(sig.params, vec![Type::Numeric, Type::Numeric]);
                assert_eq!(sig.return_type, Type::Numeric);
            }
            _ => panic!("expected an operator entry"),
        }
    }

    #[test]
    fn operator_entry_starts_without_a_wrapper_lambda() {
        match entry(Operator::Add) {
            MethodEntry::Operator { wrapper_lambda, .. } => assert_eq!(wrapper_lambda, None),
            _ => panic!("expected an operator entry"),
        }
    }

    #[test]
    fn update_function_id_fills_the_operator_wrapper_slot() {
        let mut me = entry(Operator::Add);
        me.update_function_id(FunctionId(42));
        match me {
            MethodEntry::Operator { wrapper_lambda, .. } => assert_eq!(wrapper_lambda, Some(FunctionId(42))),
            _ => panic!("expected an operator entry"),
        }
    }

    #[test]
    fn update_function_id_replaces_the_protocol_dispatch_stub() {
        let mut me = MethodEntry::ProtocolMethod {
            sig: MethodSignature { params: vec![Type::Any], return_type: Type::Any },
            protocol: TypeId(0),
            dynamic_dispatch_stub: FunctionId(1),
        };
        me.update_function_id(FunctionId(9));
        match me {
            MethodEntry::ProtocolMethod { dynamic_dispatch_stub, .. } => assert_eq!(dynamic_dispatch_stub, FunctionId(9)),
            _ => panic!("expected a protocol entry"),
        }
    }
}