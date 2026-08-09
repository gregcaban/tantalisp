use crate::{ir::ir_types::Operator, parser::SExpr};

pub(crate) const QUOTE:&str = "quote";
pub(crate) const IF: &str = "if";
pub(crate) const FN: &str = "fn";
pub(crate) const DEF: &str = "def";
pub(crate) const LET: &str = "let";
pub(crate) const DO: &str = "do";
pub(crate) const DEFMACRO: &str = "defmacro";
pub(crate) const IN_NS: &str = "in-ns";
pub(crate) const NIL: &str = "nil";
pub(crate) const AT_OP: &str = "@";
pub(crate) const DEFTYPE: &str = "deftype";
pub(crate) const DEFPROTOCOL: &str = "defprotocol";
pub(crate) const EXTEND_TYPE: &str = "extend-type";
pub(crate) const NEW: &str = "new";
pub(crate) const SPECIAL_FORMS: &[&str] = &[IF, FN, DEF, LET, DO, DEFMACRO, IN_NS, NIL, QUOTE, AT_OP, DEFTYPE, DEFPROTOCOL, EXTEND_TYPE, NEW];
pub(crate) fn is_special_form(s: &str) -> bool {SPECIAL_FORMS.contains(&s)}
pub(crate) fn is_quote(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, q) if q == QUOTE)}
pub(crate) fn is_if(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == IF)}
pub(crate) fn is_fn(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == FN)}
pub(crate) fn is_def(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEF)}
pub(crate) fn is_let(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == LET)}
pub(crate) fn is_do(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DO)}
pub(crate) fn is_defmacro(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFMACRO)}
pub(crate) fn is_in_ns(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == IN_NS)}
pub(crate) fn is_at_op(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, at) if at == AT_OP)}
pub(crate) fn is_nil(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NIL)}
pub(crate) fn is_deftype(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFTYPE)}
pub(crate) fn is_defprotocol(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFPROTOCOL)}
pub(crate) fn is_extend_type(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == EXTEND_TYPE)}
pub(crate) fn is_new(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NEW)}
pub(crate) fn is_prim_op(ns: &str, op: &str) -> bool { Operator::parse_primop(ns, op).is_some()}                 
