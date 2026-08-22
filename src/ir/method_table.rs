//! The method table (Phase M of `proposals/user-defined-types.md` §8).
//!
//! One `MethodEntry` per interned name, holding the declared signature, the
//! registered impls, and the lazily-built callable fallback. The table decides
//! **which implementation** a call resolves to; *how* an implementation is
//! materialized (native instruction, coercion + instruction, or a `runtime_*`
//! call) stays below the table, in codegen, driven by `Rep`. In particular an
//! `Intrinsic` body carries no function pointer and never becomes a call — it
//! means "the builtin wins, emit the PrimOp you already emit today", and its
//! *typing* stays with the operator's own rule (`Operator::result_type_rep`).
//! Do not add a "builtin that happens to be a runtime call" arm: `Eq` proves
//! one `Operator` can have two realizations chosen by static type inside
//! codegen, with no method table involvement.

use crate::ir::ir_types::{FunctionId, Operator, SymbolId, Type, TypeId, TypeRep};

/// A method is identified by the interned symbol that names it: `core/+`,
/// `user/show`. Reuses the `Namespaces` interner, so protocol methods are
/// first-class names in the same space as every other global.
pub type MethodId = SymbolId;

/// The DECLARED signature — a type fact inference *reads* rather than derives.
/// For the operator core this is `required_arg_types()`/`result_type()` in
/// table form; backward inference (constraint solving) reads `params`.
#[derive(Clone, Debug, PartialEq)]
pub struct MethodSignature { pub params: Vec<Type>, pub return_type: Type }

/// What introduced this method name. Operators are generic functions with no
/// declaring protocol until Phase O groups them under `Arith`/`Ord`/`Eq`/`Show`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MethodKind {
    Operator(Operator),
    /// Declared by `defprotocol` (Phase P); carries the protocol's TypeId.
    Protocol(TypeId),
}

pub struct MethodEntry {
    pub kind: MethodKind,
    pub sig: MethodSignature,
    /// Linear, most-specific-wins (`resolve`). Handful of entries in practice.
    /// Phase P's `extend-type` appends `Function` impls here — for operator
    /// AND protocol entries alike, which is why impls live on the shared
    /// struct rather than one variant of a kind enum.
    pub impls: Vec<MethodImpl>,
    /// The Top-type impl (`extend-type Any …`) — the last resort, hit only
    /// when no row matched. A USER fact: its presence means this entry is no
    /// longer purely the builtin core.
    pub fallback: Option<FunctionId>,
    /// The eta wrapper for a builtin operator referenced as a VALUE
    /// (`(reduce + 0 xs)`), built lazily and cached. Purely a compilation
    /// cache — it implements nothing, which is why it is NOT `fallback`.
    ///
    /// The two shared one slot until Phase O, because no name could own both:
    /// the eta wrapper only exists for `is_binary_primop` operators, and the
    /// only adopted names were collection ops. Grouping `+` under `Arith`
    /// makes `(reduce + 0 xs)` and `(extend-type Any Arith (+ …))` land on the
    /// same entry, where a single slot let the second silently clobber the
    /// first (and warn about "overriding" an impl that was never one).
    pub eta: Option<FunctionId>,
    /// The operator whose OWN behavior is still authoritative here — see
    /// `intrinsic_only`, which is the accessor callers want. Set at seeding,
    /// preserved by an adoption that KEEPS the seeded rows, cleared by one
    /// that replaces them (`builtin_dispatch_rows`, where staying dynamic for
    /// unmatched receivers is the whole design).
    pub intrinsic_core: Option<Operator>,
    /// The last resort: what this method does when NO row matched, for as long
    /// as it lives — unlike `intrinsic_core`, which stops applying the moment
    /// anything registers.
    ///
    /// Only TOTAL operators get one. `=` is defined for every pair of values
    /// including cross-type ones, so a miss is not an error and never becomes
    /// one; `+` is not, so `(+ c "x")` must stay a miss. This is the slot that
    /// lets equality be adopted at all: its builtin row is the catch-all
    /// `[Any, Any]`, which `resolve` matches even on abstract arguments, so
    /// leaving it in `impls` would statically resolve every `=` to the builtin
    /// and a user impl would never be reached from generic code. Moved here it
    /// is invisible to dispatch, so abstract args stay `Unresolved` and go
    /// dynamic, while a concrete pair with no user row falls through to it.
    ///
    /// Outranked by `fallback`: an explicit `(extend-type Any Eq …)` is a
    /// user's decision and beats the builtin default.
    pub default_intrinsic: Option<Operator>,
}

/// The outcome of impl selection. `Unresolved` is a NORMAL answer, not an
/// error: with abstract argument types (`Any`/`Numeric`/`Union`) every
/// consumer keeps the operator's own behavior. `NoMethod` (concrete args,
/// nothing registered) only becomes a user-facing error in Phase P — the
/// operator core always has the intrinsic fallback.
pub enum Resolution<'a> {
    One(&'a MethodImpl),
    Unresolved,
    Ambiguous(Vec<&'a MethodImpl>),
    NoMethod,
}

impl MethodEntry {
    /// A freshly DECLARED protocol method: nothing registered, nothing
    /// cached, and no operator authority. When the name adopts a builtin,
    /// `define_or_adopt_method` carries the rest over from the existing entry.
    pub fn declared(kind: MethodKind, sig: MethodSignature) -> Self {
        MethodEntry { kind, sig, impls: vec![], fallback: None, eta: None,
                      intrinsic_core: None, default_intrinsic: None }
    }

    pub fn operator(&self) -> Option<Operator> {
        match self.kind {
            MethodKind::Operator(op) => Some(op),
            MethodKind::Protocol(_) => None,
        }
    }

    /// Impl selection: among impls whose dispatch tuple accepts `arg_types`
    /// (`arg <: dispatch_i` per position, exact arity), pick the most specific;
    /// two incomparable maximal matches are `Ambiguous` (a compile error at the
    /// consumer). Zero matches with any abstract arg is `Unresolved` — the
    /// common case at IR-lowering time — and callers fall back to the
    /// operator's own typing rule.
    pub fn resolve(&self, arg_types: &[Type]) -> Resolution<'_> {
        let matches: Vec<&MethodImpl> = self.impls.iter()
            .filter(|m| m.dispatch_match(arg_types))
            .collect();

        match matches.len() {
            0 => {
                if arg_types.iter().all(Type::is_concrete) {
                    Resolution::NoMethod
                } else {
                    Resolution::Unresolved
                }
            }
            1 => Resolution::One(matches[0]),
            _ => {
                let maximal: Vec<&MethodImpl> = matches.iter().copied()
                    .filter(|c| !matches.iter().any(|o| o.strictly_more_specific_than(c)))
                    .collect();
                if maximal.len() == 1 {
                    Resolution::One(maximal[0])
                } else {
                    Resolution::Ambiguous(maximal)
                }
            }
        }
    }

    /// The operator this entry still delegates to WHOLESALE, or `None` once
    /// anything has been registered that the operator cannot serve.
    ///
    /// This is what makes §10's headline claim — "a table entry the user never
    /// touches changes nothing" — true by CONSTRUCTION rather than by hope.
    /// Adopting `+` under `Arith` reroutes every `(+ a b)` from `PrimOp` to
    /// `MethodCall`, and each consumer would then have to re-derive the
    /// operator's behavior from `resolve` alone. It cannot: the seeded rows
    /// are deliberately INCOMPLETE next to the PrimOp they stand for.
    /// `[Int,Int]`/`[Float,Float]` do not cover mixed `(+ 1 2.5)` — that is
    /// `coercion_target`'s job, and the coercion pass only walks PrimOps — nor
    /// unrefined `(+ x y)`, whose PrimOp codegen already handles boxed
    /// operands. So while this answers `Some`, callers emit exactly the IR
    /// they emitted before the adoption, and the first real `extend-type`
    /// flips it to `None` and hands over to full dispatch.
    ///
    /// The adopted COLLECTION ops answer `None` even with no user impl: their
    /// rows were rebuilt per receiver type precisely so an unmatched receiver
    /// stays dynamic (`builtin_dispatch_rows`), which a shortcut would starve.
    /// The builtin operator this entry STANDS FOR, whatever has happened to it
    /// since — the identity, not the authority.
    ///
    /// `intrinsic_core` answers only while the operator still gets to decide
    /// what a call lowers to: adopting a collection op under a protocol
    /// rebuilds its rows and clears it (`define_or_adopt_method`), so
    /// `core.tlsp`'s `(defprotocol (Seq T) (first …))` makes `first` answer
    /// `None` there. The rebuilt rows are still `Intrinsic(First)`, which is
    /// what this reads. Aliases fall out for free — `head` and `car` intern
    /// distinct core symbols but seed the same rows.
    ///
    /// Use this to RECOGNISE an operator (is this call `first`?); use
    /// `intrinsic_only` to decide whether to emit its PrimOp.
    pub fn seeded_operator(&self) -> Option<Operator> {
        if let MethodKind::Operator(op) = self.kind {
            return Some(op);
        }
        self.intrinsic_core
            .or(self.default_intrinsic)
            .or_else(|| self.impls.iter().find_map(|mi| match mi.body {
                MethodBody::Intrinsic(op) => Some(op),
                MethodBody::Function(_) => None,
            }))
    }

    pub fn intrinsic_only(&self) -> Option<Operator> {
        let op = self.intrinsic_core?;
        let untouched = self.fallback.is_none()
            && self.impls.iter().all(|m| matches!(m.body, MethodBody::Intrinsic(_)));
        untouched.then_some(op)
    }

    /// Whether this entry's declared `sig` is a SUMMARY of what is registered
    /// rather than a promise to callers.
    ///
    /// The operator core's is a summary: `+`'s `Numeric` params mean "the join
    /// of registered arithmetic dispatch types" (`numeric-tower.md`'s own
    /// words), which is why `extend-type` must widen it — backward inference
    /// narrows unrefined params against `sig.params`, so registering `+` for a
    /// record has to stop `(fn [x] (+ x 1))` assuming `x` is numeric.
    /// A protocol's declared sig is the opposite: `(first [s] (? T))` is the
    /// contract every impl owes, and an impl arriving cannot move it.
    pub fn sig_is_a_summary(&self) -> bool {
        self.intrinsic_core.is_some()
    }

    /// `resolve` collapsed to the one useful arm. A `None` is a normal
    /// outcome, not an error — see `resolve`.
    pub fn find_impl(&self, arg_types: &[Type]) -> Option<&MethodImpl> {
        match self.resolve(arg_types) {
            Resolution::One(m) => Some(m),
            _ => None,
        }
    }

    /// `intrinsic_only` asked at a CALL, where the argument types narrow it:
    /// the operator to emit a PrimOp for, or `None` to leave a `MethodCall`
    /// and let dispatch answer.
    ///
    /// The difference is the arguments the operator provably cannot serve.
    /// `(- c1 c2)` on a record whose `Arith` impl covers only `+` and `*`
    /// resolves `NoMethod` and no coercion rescues it; shortcutting anyway
    /// emits `Sub` on two pointers and the user reads "cannot produce an i64
    /// from #<record:11>" instead of "no method '-' for (Complex, Complex)".
    /// Every other outcome still shortcuts — `One` is the intrinsic by
    /// definition, and `Unresolved` is the unrefined operands whose PrimOp
    /// codegen already handles boxing.
    pub fn shortcut_for(&self, arg_types: &[Type]) -> Option<Operator> {
        let op = self.intrinsic_only()?;
        match self.resolve(arg_types) {
            Resolution::NoMethod => self.intrinsic_fallback(arg_types),
            _ => Some(op),
        }
    }

    /// The intrinsic this call reaches once the numeric widening the coercion
    /// pass would insert is accounted for.
    ///
    /// `(+ 1 2.5)` matches no row — mixed arithmetic is `coercion_target`'s
    /// job, not dispatch's — yet it is still one `fadd` by the time codegen
    /// runs. `resolve` alone therefore has to answer `NoMethod` for a call
    /// that works fine, which is invisible while `intrinsic_only` short-cuts
    /// the whole entry and becomes "no method '+' for (Int, Float)" the moment
    /// a user registers anything. Consumers that can rewrite to a PrimOp ask
    /// this after `resolve` misses; `insert_numeric_coercions` runs later and
    /// supplies the actual `Coerce`. Deliberately intrinsic-only: a widened
    /// call into a user `Function` impl would need the coercion emitted at the
    /// call boundary instead, which no pass does today.
    pub fn widened_intrinsic(&self, arg_types: &[Type]) -> Option<Operator> {
        let target = self.coercion_target(arg_types)?;
        match self.resolve(target) {
            Resolution::One(mi) => match mi.body {
                MethodBody::Intrinsic(op) => Some(op),
                MethodBody::Function(_) => None,
            },
            _ => None,
        }
    }

    /// The intrinsic to fall back on when dispatch found no row: the widened
    /// reading first (mixed numerics reach the PrimOp through coercion), then
    /// a total operator's standing default. What every consumer wants on a
    /// miss, after an explicit `fallback` has had its turn.
    pub fn intrinsic_fallback(&self, arg_types: &[Type]) -> Option<Operator> {
        self.widened_intrinsic(arg_types).or(self.default_intrinsic)
    }

    /// Site 3's question: which dispatch tuple should the call's arguments be
    /// COERCED to? Candidates are impls every argument either subtypes or
    /// reaches by numeric widening (`Int → Float`); fewest widenings wins.
    /// Returns `None` when nothing needs coercing (an exact match, cost 0),
    /// when no impl is reachable, or on a tie — coercion must be unambiguous.
    pub fn coercion_target(&self, arg_types: &[Type]) -> Option<&[Type]> {
        fn widens(arg: &Type, slot: &Type) -> bool {
            matches!((arg, slot), (Type::Int, Type::Float))
        }

        let mut best: Option<(usize, &MethodImpl)> = None;
        let mut tie = false;
        for m in &self.impls {
            if m.dispatch.len() != arg_types.len() {
                continue;
            }
            let mut cost = 0usize;
            let mut ok = true;
            for (a, d) in arg_types.iter().zip(&m.dispatch) {
                if a.is_subtype_of(d) {
                    continue;
                }
                if widens(a, d) {
                    cost += 1;
                    continue;
                }
                ok = false;
                break;
            }
            if !ok {
                continue;
            }
            match &best {
                None => { best = Some((cost, m)); tie = false; }
                Some((c, _)) if cost < *c => { best = Some((cost, m)); tie = false; }
                Some((c, _)) if cost == *c => { tie = true; }
                _ => {}
            }
        }

        match best {
            Some((cost, m)) if !tie && cost > 0 => Some(&m.dispatch),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct MethodImpl {
    /// Concrete types this impl is registered for, positionally. Abstract
    /// types (`Numeric`, `Any` aside from deliberate catch-all rows) never
    /// appear here — `Numeric` is expanded to one row per ground type.
    pub dispatch: Vec<Type>,
    /// The DECLARED return of this impl. Authoritative for `Function` bodies;
    /// for `Intrinsic` bodies the operator's own rule is authoritative (it is
    /// a function of the argument types — `(first xs)` projects the element
    /// type — which a per-tuple constant cannot express). Use
    /// `result_type_rep`, which encodes that split.
    pub return_type: TypeRep,
    pub body: MethodBody,
}

impl MethodImpl {
    pub fn dispatch_match(&self, arg_types: &[Type]) -> bool {
        self.dispatch.len() == arg_types.len() &&
            self.dispatch.iter()
                .zip(arg_types.iter())
                .all(|(d, a)| a.is_subtype_of(d))
    }

    /// `self` accepts strictly narrower tuples than `other`.
    fn strictly_more_specific_than(&self, other: &MethodImpl) -> bool {
        self.dispatch.len() == other.dispatch.len()
            && self.dispatch.iter().zip(&other.dispatch).all(|(s, o)| s.is_subtype_of(o))
            && !other.dispatch.iter().zip(&self.dispatch).all(|(o, s)| o.is_subtype_of(s))
    }

    /// The result of applying this impl to `arg_types` — the table picks
    /// *which*, the operator's typing rule stays the *how* for intrinsics.
    pub fn result_type_rep(&self, arg_types: &[Type]) -> TypeRep {
        match &self.body {
            MethodBody::Intrinsic(op) => op.result_type_rep(arg_types),
            MethodBody::Function(_) => self.return_type.clone(),
        }
    }
}

#[derive(Clone)]
pub enum MethodBody {
    /// "The builtin wins — leave the PrimOp alone." NOT a function pointer.
    Intrinsic(Operator),
    /// User impl from `extend-type` (Phase P) — becomes a `DirectCall`.
    Function(FunctionId),
}

/// The dispatch rows an ADOPTED polymorphic collection operator serves
/// (SP1 c2): one row per builtin type the `runtime_poly_*` helper handles,
/// receiver-first, padded to `arity` with `Any`. These REPLACE the seeded
/// all-`Any` catch-all when a protocol adopts the entry, because a catch-all
/// makes every call resolve `One(Intrinsic)` statically — starving the
/// dynamic tier that user seq types (tag-erased records through HOFs) need.
/// With per-type rows: concrete builtin args resolve to the intrinsic (the
/// PrimOp, today's code), concrete record args hit user impls or NoMethod,
/// abstract args stay Unresolved → runtime dispatch by (tag, type_id).
/// `None` when the operator has no receiver to enumerate — see below.
pub fn builtin_dispatch_rows(op: &Operator, arity: usize) -> Option<Vec<MethodImpl>> {
    debug_assert!(arity >= 1, "a protocol method dispatches on a receiver");
    // Equality is TOTAL, not receiver-dispatched. It is defined for every pair
    // of values, answers `false` across types, and has no privileged first
    // argument — so there is no receiver set to list, and per-type rows would
    // be O(types²) with a miss that has to mean `false` rather than "no
    // method". Its catch-all belongs in `default_intrinsic` instead, where it
    // is invisible to dispatch. Everything else here dispatches on argument 0.
    if matches!(op, Operator::Eq | Operator::Ne) {
        return None;
    }
    let mut receivers = vec![
        Type::list_of_any(),
        Type::vector_of_any(),
        Type::map_of_any(),
        Type::set_of_any(),
        Type::String,
        // Nil-punning's other half: (count nil) ⇒ 0, (conj nil x) ⇒ (x).
        // Nil <: List(T), so most-specific-wins picks this row for nil args.
        Type::Nil,
    ];
    // Native arrays get COUNT only (O(1) alength; runtime_poly_count has the
    // arm). first/rest/seq deliberately get NO rows — arrays are not
    // seqable, and the NoMethod error is the designed answer. Four explicit
    // per-scalar rows because Array is INVARIANT: an Array(Any) row would
    // never match an Array(Int) dispatch key.
    if matches!(op, Operator::Count) {
        for elem in [Type::Int, Type::Float, Type::Char, Type::Bool] {
            receivers.push(Type::Array(Box::new(elem)));
        }
    }
    // Both arities where the operator has a defaulted form: the protocol
    // declares ONE arity, but `(first xs d)` must keep resolving after the
    // adoption rebuilds these rows, and `dispatch_match` requires exact
    // arity so the two rows can never shadow each other. `core.tlsp`'s own
    // string seq depends on this — `(seq s)` for a String is
    // `(if (char-at s 0 nil) s nil)`.
    let arities: Vec<usize> = match op.defaulted_arity() {
        Some(d) if d != arity => vec![arity, d],
        _ => vec![arity],
    };
    Some(receivers.into_iter().flat_map(|recv| {
        arities.iter().map(move |n| {
            let mut dispatch = vec![recv.clone()];
            dispatch.extend(std::iter::repeat(Type::Any).take(n - 1));
            let return_type = op.result_type_rep(&dispatch);
            MethodImpl { dispatch, return_type, body: MethodBody::Intrinsic(*op) }
        }).collect::<Vec<_>>()
    }).collect())
}

impl From<&Operator> for MethodEntry {
    fn from(op: &Operator) -> Self {
        let params = op.required_arg_types();
        let return_type = op.result_type(&params);
        let impls = op.possible_arg_types().into_iter()
            .map(|dispatch| {
                let return_type = op.result_type_rep(&dispatch);
                MethodImpl { dispatch, return_type, body: MethodBody::Intrinsic(*op) }
            })
            .collect();

        MethodEntry {
            kind: MethodKind::Operator(*op),
            sig: MethodSignature { params, return_type },
            impls,
            fallback: None,
            eta: None,
            intrinsic_core: Some(*op),
            // Seeded entries dispatch through their rows; a total operator only
            // acquires a default when a protocol adopts it and the catch-all
            // row has to leave `impls` (see `define_or_adopt_method`).
            default_intrinsic: None,
        }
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
        me.impls.iter().map(|i| i.dispatch.clone()).collect()
    }

    fn intrinsic_impl(dispatch: Vec<Type>, op: Operator) -> MethodImpl {
        MethodImpl { dispatch, return_type: TypeRep::of(Type::Any), body: MethodBody::Intrinsic(op) }
    }

    fn protocol_entry(impls: Vec<MethodImpl>) -> MethodEntry {
        MethodEntry {
            impls,
            ..MethodEntry::declared(
                MethodKind::Protocol(TypeId(0)),
                MethodSignature { params: vec![Type::Any], return_type: Type::Any })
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
        let int_impl = me.find_impl(&[Type::Int, Type::Int]).unwrap();
        let float_impl = me.find_impl(&[Type::Float, Type::Float]).unwrap();
        assert_eq!(int_impl.result_type_rep(&[Type::Int, Type::Int]), TypeRep::new(Type::Int, Rep::Native));
        assert_eq!(float_impl.result_type_rep(&[Type::Float, Type::Float]), TypeRep::new(Type::Float, Rep::Native));
    }

    #[test]
    fn intrinsic_result_delegates_to_the_operator_typing_rule() {
        // The projection ops' returns are a FUNCTION of the arg types — the
        // stored per-tuple constant must not shadow the operator's rule.
        let me = entry(Operator::First);
        let mi = me.impls.first().expect("first has one impl");
        assert_eq!(
            mi.result_type_rep(&[Type::list(Type::Int)]).ty,
            Type::Int,
            "Intrinsic result must project through the operator rule, not the seeded constant"
        );
    }

    #[test]
    fn comparison_operator_returns_bool_for_both_numeric_impls() {
        let me = entry(Operator::Lt);
        for args in [[Type::Int, Type::Int], [Type::Float, Type::Float]] {
            let mi = me.find_impl(&args).expect("comparison must have an impl per numeric type");
            assert_eq!(mi.result_type_rep(&args).ty, Type::Bool, "{args:?} must compare to Bool");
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
            assert!(!me.impls.is_empty(), "operator {name} produced no impls");
        }
    }

    #[test]
    fn seeded_entries_reproduce_the_operator_rules() {
        // The cheap, honest form of "behavior-preserving" (§8.5): for every
        // named operator, the entry's declared sig IS the operator's
        // required_arg_types (site 2 reads it verbatim), every registered impl
        // reproduces the operator's result_type_rep on its own dispatch tuple
        // (site 1), and that tuple resolves back to an impl.
        for (name, op) in Operator::primop_names() {
            let me = MethodEntry::from(op);
            assert_eq!(me.sig.params, op.required_arg_types(), "sig.params for {name}");
            assert_eq!(me.sig.return_type, op.result_type(&op.required_arg_types()), "sig.return for {name}");
            for mi in &me.impls {
                assert_eq!(
                    mi.result_type_rep(&mi.dispatch),
                    op.result_type_rep(&mi.dispatch),
                    "impl result for {name} on {:?}", mi.dispatch
                );
                assert!(me.find_impl(&mi.dispatch).is_some(),
                    "{name}'s own dispatch tuple {:?} must resolve", mi.dispatch);
            }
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
        let mi = intrinsic_impl(vec![Type::Int, Type::Int], Operator::Add);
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
        // Resolution of mixed arithmetic is coercion's job (`coercion_target`),
        // not dispatch's.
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
    fn protocol_method_with_no_impls_never_matches() {
        let me = protocol_entry(vec![]);
        assert!(me.find_impl(&[Type::Any]).is_none());
    }

    // --- Resolution classification ---------------------------------------

    #[test]
    fn abstract_args_are_unresolved_concrete_misses_are_no_method() {
        let me = entry(Operator::Add);
        // `Any` args: inference hasn't refined yet — keep current behavior.
        assert!(matches!(me.resolve(&[Type::Any, Type::Any]), Resolution::Unresolved));
        assert!(matches!(me.resolve(&[Type::Int, Type::Numeric]), Resolution::Unresolved));
        // Fully concrete args with no registered impl: Phase P's error case.
        assert!(matches!(me.resolve(&[Type::String, Type::String]), Resolution::NoMethod));
        assert!(matches!(me.resolve(&[Type::Int, Type::Float]), Resolution::NoMethod));
    }

    #[test]
    fn most_specific_impl_wins_over_a_catch_all_row() {
        // The exact shape `extend-type` will create: an (Any,Any) row
        // coexisting with a narrower (Int,Int) row.
        let me = protocol_entry(vec![
            intrinsic_impl(vec![Type::Any, Type::Any], Operator::Add),
            intrinsic_impl(vec![Type::Int, Type::Int], Operator::Mul),
        ]);
        let picked = me.find_impl(&[Type::Int, Type::Int]).expect("must resolve");
        assert!(matches!(picked.body, MethodBody::Intrinsic(Operator::Mul)),
            "the narrower (Int,Int) row must beat the (Any,Any) catch-all");
        // Args only the catch-all accepts still resolve to it.
        let general = me.find_impl(&[Type::String, Type::Bool]).expect("catch-all must apply");
        assert!(matches!(general.body, MethodBody::Intrinsic(Operator::Add)));
    }

    #[test]
    fn incomparable_maximal_matches_are_ambiguous() {
        // (Int, Any) and (Any, Int) both accept (Int, Int); neither is more
        // specific than the other.
        let me = protocol_entry(vec![
            intrinsic_impl(vec![Type::Int, Type::Any], Operator::Add),
            intrinsic_impl(vec![Type::Any, Type::Int], Operator::Mul),
        ]);
        match me.resolve(&[Type::Int, Type::Int]) {
            Resolution::Ambiguous(cands) => assert_eq!(cands.len(), 2),
            _ => panic!("expected Ambiguous"),
        }
    }

    // --- coercion_target (site 3) ----------------------------------------

    #[test]
    fn mixed_numeric_args_coerce_to_the_float_tuple() {
        let me = entry(Operator::Add);
        assert_eq!(me.coercion_target(&[Type::Int, Type::Float]), Some(&[Type::Float, Type::Float][..]));
        assert_eq!(me.coercion_target(&[Type::Float, Type::Int]), Some(&[Type::Float, Type::Float][..]));
    }

    #[test]
    fn homogeneous_args_need_no_coercion() {
        let me = entry(Operator::Add);
        assert_eq!(me.coercion_target(&[Type::Int, Type::Int]), None, "exact match: nothing to coerce");
        assert_eq!(me.coercion_target(&[Type::Float, Type::Float]), None);
    }

    #[test]
    fn abstract_or_foreign_args_have_no_coercion_target() {
        let me = entry(Operator::Add);
        // `Any` operands are codegen's unbox job, not the coercer's.
        assert_eq!(me.coercion_target(&[Type::Int, Type::Any]), None);
        assert_eq!(me.coercion_target(&[Type::Any, Type::Float]), None);
        assert_eq!(me.coercion_target(&[Type::String, Type::Int]), None);
        // Arity miss (n-ary `+`): nothing to coerce toward.
        assert_eq!(me.coercion_target(&[Type::Int, Type::Int, Type::Float]), None);
    }

    #[test]
    fn bottom_args_prefer_the_cheaper_tuple_and_stay_uncoerced() {
        // (Bottom, Int): both tuples accept it, but [Int,Int] needs zero
        // widenings — cost 0 means no coercion at all.
        let me = entry(Operator::Lt);
        assert_eq!(me.coercion_target(&[Type::Bottom, Type::Int]), None);
    }

    // --- signature / fallback slot ----------------------------------------

    #[test]
    fn signature_keeps_the_abstract_declared_types() {
        // The impls are monomorphic, but the *signature* stays abstract —
        // that's what documents the operator, and what backward inference reads.
        let me = entry(Operator::Add);
        assert_eq!(me.sig.params, vec![Type::Numeric, Type::Numeric]);
        assert_eq!(me.sig.return_type, Type::Numeric);
    }

    #[test]
    fn operator_entry_starts_without_a_fallback() {
        assert_eq!(entry(Operator::Add).fallback, None);
        assert_eq!(entry(Operator::Add).eta, None);
    }

    // --- intrinsic_only: the "user never touched it" shortcut (Phase O) ----

    #[test]
    fn a_seeded_operator_entry_is_still_the_operator() {
        // The property every consumer leans on: until something registers,
        // an entry answers with the operator it was seeded from.
        for (name, op) in Operator::primop_names() {
            assert_eq!(MethodEntry::from(op).intrinsic_only(), Some(*op),
                "seeded entry for {name} must still be its own operator");
        }
    }

    #[test]
    fn a_declared_protocol_method_is_never_intrinsic_only() {
        // `show` names no builtin — there is no operator to fall back on, and
        // claiming one would emit a PrimOp for a call that has no primop.
        let me = MethodEntry::declared(
            MethodKind::Protocol(TypeId(0)),
            MethodSignature { params: vec![Type::Any], return_type: Type::String });
        assert_eq!(me.intrinsic_only(), None);
    }

    #[test]
    fn a_user_function_row_ends_the_shortcut() {
        // `(extend-type Complex Arith (+ [a b] …))` — from here the operator
        // is no longer the whole story, so every consumer must dispatch.
        let mut me = entry(Operator::Add);
        assert!(me.intrinsic_only().is_some(), "precondition: untouched");
        me.impls.push(MethodImpl {
            dispatch: vec![Type::String, Type::String],
            return_type: TypeRep::of(Type::String),
            body: MethodBody::Function(FunctionId(7)),
        });
        assert_eq!(me.intrinsic_only(), None, "a registered impl ends the shortcut");
    }

    #[test]
    fn a_top_type_impl_ends_the_shortcut_without_touching_the_rows() {
        // `(extend-type Any Arith …)` registers no row at all — it fills the
        // fallback slot. Reading only `impls` would miss it and keep emitting
        // the intrinsic, silently ignoring the user's generic `+`.
        let mut me = entry(Operator::Add);
        me.fallback = Some(FunctionId(9));
        assert_eq!(me.intrinsic_only(), None);
    }

    #[test]
    fn a_total_operators_default_survives_registration() {
        // `default_intrinsic` and `intrinsic_core` answer different questions,
        // and Eq is where the difference shows. The core stops applying once
        // anything registers; the default never does, because equality is
        // defined for every pair and a miss can only mean `false`.
        let mut me = entry(Operator::Eq);
        me.impls.clear();
        me.default_intrinsic = Some(Operator::Eq);

        assert_eq!(me.intrinsic_fallback(&[Type::Int, Type::String]), Some(Operator::Eq));
        me.impls.push(MethodImpl {
            dispatch: vec![Type::String, Type::String],
            return_type: TypeRep::of(Type::Bool),
            body: MethodBody::Function(FunctionId(4)),
        });
        assert_eq!(me.intrinsic_only(), None, "a registered impl still ends the core");
        assert_eq!(me.intrinsic_fallback(&[Type::Int, Type::Int]), Some(Operator::Eq),
            "…but a pair no row claims must still reach the builtin");
    }

    #[test]
    fn a_partial_operator_gets_no_default() {
        // The contrast: `(+ c "x")` has no answer, so a miss must stay a miss.
        assert_eq!(entry(Operator::Add).default_intrinsic, None);
        assert_eq!(entry(Operator::Add).intrinsic_fallback(&[Type::Record { tid: TypeId(3), sum: None }, Type::String]), None);
    }

    #[test]
    fn a_cached_eta_wrapper_does_not_end_the_shortcut() {
        // The other half of splitting the slot: `(reduce + 0 xs)` caches a
        // wrapper, which implements nothing. Sharing one slot would have made
        // merely MENTIONING `+` as a value turn every later `(+ a b)` dynamic.
        let mut me = entry(Operator::Add);
        me.eta = Some(FunctionId(3));
        assert_eq!(me.intrinsic_only(), Some(Operator::Add));
    }
}
