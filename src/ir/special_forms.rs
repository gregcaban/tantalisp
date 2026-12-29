use crate::{ir::ir_types::Operator, parser::SExpr};

pub(crate) const QUOTE:&str = "quote";
pub(crate) const IF: &str = "if";
pub(crate) const FN: &str = "fn";
pub(crate) const DEF: &str = "def";
pub(crate) const LET: &str = "let";
pub(crate) const DO: &str = "do";
pub(crate) const DEFMACRO: &str = "defmacro";
pub(crate) const DEFNATIVE: &str = "defnative";
pub(crate) const DEFNATIVESTRUCT: &str = "defnativestruct";
pub(crate) const NATIVE_LOAD: &str = "native-load";
pub(crate) const PTR_DEREF: &str = "ptr-deref";
pub(crate) const PTR_SET: &str = "ptr-set!";
/// `(set! (.x p) v)` — the language's one assignment form, and it targets
/// exactly a `defnativestruct` field: collections are persistent, records
/// immutable, `def` rebinds. Reserved unconditionally.
pub(crate) const SET_BANG: &str = "set!";
pub(crate) const NULL_PTR: &str = "NULL";
pub(crate) const IN_NS: &str = "in-ns";
/// `(def-arities name f0 f1 …)` — a direct call `(name a b)` is a call of
/// whichever listed fixed-arity function takes that many arguments. `name`
/// itself stays an ordinary (variadic) function for every other use.
pub(crate) const DEF_ARITIES: &str = "def-arities";
pub(crate) const NIL: &str = "nil";
pub(crate) const AT_OP: &str = "@";
pub(crate) const DEFTYPE: &str = "deftype";
pub(crate) const DEFSUM: &str = "defsum";
pub(crate) const MATCH: &str = "match";
pub(crate) const DEFPROTOCOL: &str = "defprotocol";
pub(crate) const EXTEND_TYPE: &str = "extend-type";
pub(crate) const NEW: &str = "new";
/// `(satisfies? Proto x)` — protocol membership. A special form, not a
/// function: the first operand is a TYPE name, resolved at build time exactly
/// as `extend-type` resolves its protocol heads.
pub(crate) const SATISFIES: &str = "satisfies?";
/// `(inferred-type e)` — the STATIC inferred type + representation of `e`, as a
/// String. A special form, not a function: the answer is not a value the
/// runtime has, it is compiler state, and it is resolved after inference.
/// `(type x)` is the runtime-tag half of the pair and IS an ordinary primop.
pub(crate) const INFERRED_TYPE: &str = "inferred-type";
/// `(fn-type f)` — the compiled picture of a DEF'd function: its params and
/// return with reps, every specialization minted so far, and whether each
/// one's self-calls resolved to a `DirectCall`. Answers a nested map, so it
/// is assertable with `get`/`get-in` rather than only printable.
///
/// Function-only by construction: it reads `CompilationState`, and there is
/// no specialization or call resolution to report about an expression.
pub(crate) const FN_TYPE: &str = "fn-type";
// Native-array vocabulary (native-arrays.md) — deliberately `a`-prefixed and
// reserved: arrays are not collections and own their own words.
pub(crate) const MAKE_ARRAY: &str = "make-array";
pub(crate) const ARRAY: &str = "array";
pub(crate) const AGET: &str = "aget";
pub(crate) const ASET: &str = "aset!";
pub(crate) const ALENGTH: &str = "alength";
/// `(loop [x init …] body)` / `(recur args…)` — Clojure's explicit loop. A
/// direct self-call in tail position lowers to the same header-phi-and-jump
/// shape, so explicit recursion and `recur` are one mechanism.
pub(crate) const LOOP: &str = "loop";
pub(crate) const RECUR: &str = "recur";
/// `(deref a)`, which the reader also spells `@a`.
pub(crate) const DEREF: &str = "deref";
pub(crate) const SPECIAL_FORMS: &[&str] = &[IF, FN, DEF, LET, DO, LOOP, RECUR, DEFMACRO, IN_NS, DEF_ARITIES, NIL, QUOTE, AT_OP, DEFTYPE, DEFSUM, MATCH, DEFPROTOCOL, EXTEND_TYPE, NEW, SATISFIES, INFERRED_TYPE, FN_TYPE, MAKE_ARRAY, ARRAY, AGET, ASET, ALENGTH, DEFNATIVE, DEFNATIVESTRUCT, NATIVE_LOAD, PTR_DEREF, PTR_SET, SET_BANG, NULL_PTR];
pub(crate) fn is_special_form(s: &str) -> bool {SPECIAL_FORMS.contains(&s)}
pub(crate) fn is_quote(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, q) if q == QUOTE)}
pub(crate) fn is_if(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == IF)}
pub(crate) fn is_fn(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == FN)}
pub(crate) fn is_def(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEF)}
pub(crate) fn is_let(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == LET)}
pub(crate) fn is_do(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DO)}
pub(crate) fn is_loop(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == LOOP)}
pub(crate) fn is_recur(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == RECUR)}
pub(crate) fn is_defnative(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFNATIVE)}
pub(crate) fn is_defnativestruct(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFNATIVESTRUCT)}
pub(crate) fn is_native_load(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NATIVE_LOAD)}
pub(crate) fn is_ptr_deref(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == PTR_DEREF)}
pub(crate) fn is_ptr_set(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == PTR_SET)}
pub(crate) fn is_set_bang(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == SET_BANG)}
pub(crate) fn is_null_ptr(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NULL_PTR)}
pub(crate) fn is_defmacro(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFMACRO)}
pub(crate) fn is_def_arities(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEF_ARITIES)}
pub(crate) fn is_in_ns(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == IN_NS)}
pub(crate) fn is_at_op(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, at) if at == AT_OP)}
pub(crate) fn is_nil(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NIL)}
pub(crate) fn is_deftype(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFTYPE)}
pub(crate) fn is_defsum(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFSUM)}
pub(crate) fn is_match(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == MATCH)}
pub(crate) fn is_defprotocol(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == DEFPROTOCOL)}
pub(crate) fn is_extend_type(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == EXTEND_TYPE)}
pub(crate) fn is_new(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == NEW)}
pub(crate) fn is_satisfies(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == SATISFIES)}
pub(crate) fn is_inferred_type(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == INFERRED_TYPE)}
pub(crate) fn is_fn_type(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == FN_TYPE)}
pub(crate) fn is_make_array(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == MAKE_ARRAY)}
pub(crate) fn is_array(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == ARRAY)}
pub(crate) fn is_aget(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == AGET)}
pub(crate) fn is_aset(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == ASET)}
pub(crate) fn is_alength(e: &SExpr) -> bool { matches!(e, SExpr::Symbol(_, n) if n == ALENGTH)}
pub(crate) fn is_prim_op(ns: &str, op: &str) -> bool { Operator::parse_primop(ns, op).is_some()}                 
