use std::{cmp::Ordering, collections::HashMap, fmt::{self, Display}};

use crate::ir::namespaces::CORE_NAMESPACE_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpecAbi {
    // Parameters use their types canonical representations (compile-time DirectCall clones)
    Canonical,
    // Every param is (T, Boxed) representation and a Boxed return - universal indirect Call ABI
    AllBoxed
}

/// How many parametric wrappers a type may keep before the rest widens to
/// `Any`. A matrix (`[[Float]]`) needs exactly 2, the deepest shape real code
/// has called for so far.
pub const MAX_TYPE_DEPTH: usize = 2;


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SsaId(pub u32);

impl fmt::Display for SsaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // let's do LLVM IR style %1, %2 for now
        write!(f, "%{}", self.0)
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bb{}", self.0)
    }
}



#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FunctionId(pub u32);


#[derive(Clone, Copy, Hash, Eq, PartialEq)]
pub struct SpecializationKey(u32);

#[derive(Clone, Hash, Eq, PartialEq)]
struct FunctionSpecialization {
    id: FunctionId,
    arg_types: Vec<Type>
}

pub struct FunctionSpecializationInterner { 
    signatures: Vec<FunctionSpecialization>,
    lookup: HashMap<FunctionSpecialization, u32>,
}

impl FunctionSpecializationInterner {

    pub fn new() -> FunctionSpecializationInterner {
        Self {
            signatures: vec![],
            lookup: HashMap::new(),
        }
    }

    pub fn intern(&mut self, id: FunctionId, arg_types: &[Type]) -> SpecializationKey {
        let spec = FunctionSpecialization {
            id,
            arg_types: arg_types.to_vec()
        };
        if let Some(ts) = self.lookup.get(&spec) {
            return SpecializationKey(*ts);
        }

        let idx = self.signatures.len() as u32;
        self.signatures.push(spec.clone());
        self.lookup.insert(spec, idx);
        SpecializationKey(idx)
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SymbolId(pub u32);

impl Display for SymbolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

// Type system
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd)]
pub enum Type {
    // Int (i64)
    Int,
    // Float (f64)
    Float,
    // Character (unicode scalar; native rep is i64, boxed tag TAG_CHAR).
    // Deliberately OUTSIDE the numeric tower: no arithmetic, no coercions.
    Char,
    // Boolean (i1)
    Bool,
    // A Bool whose value inference has proved (Julia's `Const`). Exists only
    // during inference: `TypeApplicator::widen_bool_consts` turns it back
    // into `Bool` before anything downstream reads a type.
    BoolConst(bool),
    // String (heap-allocated)
    String,
    // The type of nil — a singleton, concrete, always-falsy boxed value
    // (TAG_NIL at runtime). Exists so `(? T)` can denote `Union[Nil, T]` and
    // so occurrence narrowing (SP1) has a member to discharge; nothing forces
    // plain nil literals to be typed this narrowly.
    Nil,
    // Lisp classic linked list of Cons cells  (heap-allocated )
    List(Box<Type>),
    // Vector (heap-allocated collection)
    Vector(Box<Type>),
    // Map (heap-allocated persistent hash map)
    Map(Box<Type>, Box<Type>),
    // Set (heap-allocated persistent hash set)
    Set(Box<Type>),
    Function {
        params: Vec<Type>,
        return_type: Box<Type>
    },
    // Numeric = Int | Float (in future, user extensible)
    Numeric,
    // Placeholder for the Type that needs to be inferred
    Any,
    // Union of types (Int | List)
    Union(Vec<Type>),
    // Bottom type ( never returns - infinite loop, panic)
    Bottom,
    /// User-defined nominal record type (`deftype`) — concrete, final,
    /// pointer-shaped. `tid` indexes `Namespaces::type_defs`; `sum` is the
    /// owning sum type when this record was born a `defsum` variant (Phase S),
    /// `None` for plain `deftype` records. Denormalized on purpose: carrying
    /// sum membership in the value keeps `join`/`meet`/`is_subtype_of`
    /// context-free (no `&TypeDefs` threading into lattice ops).
    ///
    /// INVARIANT: `sum` is fixed at definition time and identical for every
    /// `Type::Record` with the same `tid` — construct via
    /// `Namespaces::record_type`, never ad hoc, so structural `Eq`/`Hash`
    /// stay sound.
    Record { tid: TypeId, sum: Option<TypeId> },
    /// A sum type (`defsum`) — a CLOSED, NOMINAL union of record variants
    /// (Phase S). Unlike `Union` it does not collapse: joining two sibling
    /// variants yields `SumT(their sum)`, which is what lets a phi over
    /// `(if c (Circle. r) (Rect. w h))` keep a type `match` can be exhaustive
    /// over. Concrete (it names a fixed runtime shape: some `TAG_RECORD`
    /// variant of a known closed set), always `Rep::Boxed`, and legal in
    /// codegen — the runtime value IS a record; the sum exists only in the
    /// type system. `tid` indexes a `TypeDef::Sum` in `Namespaces::type_defs`.
    SumT(TypeId),
    /// A protocol used as a type (`x@Show`, `(Seq Int)`) — an inference-side
    /// CONSTRAINT, like `Numeric`: not concrete, never keys a clone, sanitized
    /// to `Any` before rep assignment, and must never reach codegen. The args
    /// instantiate a parametric protocol's type variables (`(Seq Int)` —
    /// empty for a bare/non-parametric reference); SP1's occurrence narrowing
    /// is their first real consumer.
    Protocol(TypeId, Vec<Type>),
    /// A protocol type VARIABLE (`T` in `(defprotocol (Seq T) …)`). Exists
    /// only inside declared method signatures between `defprotocol` and the
    /// `extend-type` that substitutes it; never inferred for a value, never
    /// keys a clone, sanitized to `Any` at every dynamic-dispatch boundary.
    /// Name-scoped to its declaring protocol.
    Var(String),
    /// Native array (`(Array Float)`, proposals/native-arrays.md): a
    /// fixed-length contiguous MUTABLE buffer of unboxed scalars — the
    /// Java-arrays-in-Clojure role. Element restricted to scalar types
    /// (Int/Float/Char/Bool, enforced by the reader and constructors).
    /// INVARIANT in its element (mutable containers cannot be covariant):
    /// `is_subtype_of` is equality-only, and joining two different array
    /// types goes straight to Any. Concrete when the element is — that's
    /// what lets a loop over `(Array Float)` monomorphize to f64 loads.
    Array(Box<Type>),
    /// A mutable cell (`(Atom T)`). `Atom<Any>` is a dynamic cell: it holds
    /// anything and a deref answers `Any`. `Atom<T>` says how the code
    /// holding this value treats the cell — a deref answers `T` after
    /// checking the value it loaded, a store must be a `T`.
    Atom(Box<Type>),

    CPtr(Option<TypeId>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(pub u32) ;


/// How a value is materialized in an SSA register, orthogonal to its semantic
/// `Type` (see `proposals/type-vs-representation.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rep {
    /// An unboxed scalar in a register: i64 for Int, f64 for Float, i1 for
    /// Bool. (Future: payload ptr for String/collections, closure ptr for
    /// Function — today those all live as boxed LispVal pointers.)
    Native,
    /// *mut LispValLayout — tag + data. Valid for any type; required when the
    /// static type is Any/Union (unknown type has no native form).
    Boxed,
}

impl Rep {
    /// The default rep for a type — the exact box boundary the runtime uses
    /// today: only scalars live unboxed in registers; every heap type
    /// (String, collections, Function) is a LispVal pointer.
    ///
    /// `Numeric` maps to Native as a *transitional wart* (inherited from
    /// `needs_boxing`): builder-time boxing decisions must treat an abstract
    /// numeric as "unboxed scalar of unknown flavor" or a raw i64/f64 leaks
    /// through the ptr ABI. It dissolves once the `apply_types` §5e sweep
    /// guarantees no `Numeric` survives to rep assignment.
    pub fn canonical(ty: &Type) -> Rep {
        match ty {
            Type::Int | Type::Float | Type::Char | Type::Bool | Type::BoolConst(_) | Type::Numeric => Rep::Native,
            Type::String | Type::List(..) | Type::Vector(..) | Type::Map(..) | Type::Set(..)
            | Type::Function { .. }
            | Type::Any | Type::Union(_)
            | Type::Bottom
            // Nil has no native form — it is the boxed TAG_NIL singleton.
            | Type::Nil
            // Records are heap LispVals (all fields boxed until Phase X);
            // a sum-typed value IS a record at runtime, so same answer.
            | Type::Record { .. } | Type::SumT(_)
            // Protocol/Var are sanitized to Any before rep assignment; Boxed
            // is the harmless answer if one is ever asked about early.
            | Type::Protocol(..) | Type::Var(_)
            // The array HANDLE is a heap LispVal like any collection —
            // only its elements are unboxed, and they turn Native on load.
            | Type::Array(_) | Type::Atom(_) | Type::CPtr(_) => Rep::Boxed,
        }
    }
}

impl fmt::Display for Rep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rep::Native => Ok(()),          // Native is unmarked in IR dumps
            Rep::Boxed => write!(f, "^boxed"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeRep {pub ty: Type, pub rep: Rep}

impl TypeRep {
    pub fn new(ty: Type, rep: Rep) -> TypeRep {
        TypeRep { ty, rep }
    }

    /// The type in its canonical rep — the common case.
    pub fn of(ty: Type) -> TypeRep {
        let rep = Rep::canonical(&ty);
        TypeRep { ty, rep  }
    }

    /// A `*mut LispValLayout` the compiler knows holds a `ty`. `Int^boxed` —
    /// what the runtime-dispatched helpers (`count`, `first`, …) produce.
    pub fn boxed(ty: Type) -> TypeRep {
        TypeRep { ty, rep: Rep::Boxed }
    }

    /// An unboxed scalar in a register. Only meaningful for types that have a
    /// native form (Int/Float/Bool); prefer `of` unless you mean to assert it.
    pub fn native(ty: Type) -> TypeRep {
        TypeRep { ty, rep: Rep::Native }
    }

    /// **The representation a function delivers its RETURN value in** — the
    /// one rule, in one place.
    ///
    /// `Function` carries a bare `return_type` and no rep field, so the rep is
    /// derived, and it was derived independently by `compute_fn_signature`
    /// (deciding the LLVM signature) and by every caller-side seam (deciding
    /// what arrived). Two derivations of one fact, with nothing checking they
    /// agree, is the shape `one-abi-source-of-truth.md` exists to remove — so
    /// both now call this.
    ///
    /// An `AllBoxed` clone gets a boxed return WITHOUT a second rule here:
    /// `normalize_boxed_return` rewrites its `return_type` to `Any`, whose
    /// canonical rep is already `Boxed`. That is why no rep field is needed
    /// yet — and when one arrives, this is the only arm that changes.
    pub fn of_return(return_type: &Type) -> TypeRep {
        TypeRep::of(return_type.clone())
    }
}

impl Type {
    /// Pair this type with an explicit rep: `param_ty.with_rep(param_rep)`.
    pub fn with_rep(self, rep: Rep) -> TypeRep {
        TypeRep { ty: self, rep }
    }
}



impl fmt::Display for TypeRep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.ty, self.rep)
    }
}

impl From<Type> for TypeRep {
    fn from(value: Type) -> Self {
        TypeRep::of(value)
    }
}

/// Ground types pre-registered in every `core` namespace at creation. Stored
/// inline in `Namespace::types` (no interning / `TypeId` indirection), so
/// registration needs nothing but the namespace itself. Reintroduce interning
/// only when user-defined recursive types (`deftype`) require it.
pub(crate) fn ground_types() -> Vec<(&'static str, Type)>  {
    vec![
        ("Int", Type::Int),
        ("Float", Type::Float),
        ("Char", Type::Char),
        ("Bool", Type::Bool),
        ("String", Type::String),
        ("Nil", Type::Nil),
        ("List", Type::List(Box::new(Type::Any))),
        ("Vector", Type::Vector(Box::new(Type::Any))),
        ("Map", Type::Map(Box::new(Type::Any), Box::new(Type::Any))),
        ("Set", Type::Set(Box::new(Type::Any))),
        ("Atom", Type::Atom(Box::new(Type::Any))),
        ("Any", Type::Any),
        // Writable so core.tlsp can DECLARE the arithmetic signature it has
        // always had implicitly (Phase O): `(+ [a@Numeric b@Numeric] Numeric)`.
        // A declared param type is what backward inference narrows against
        // (`ConstraintSolver::required_arg_types` reads `entry.sig.params`),
        // and an unannotated param declares `Any`, which narrows nothing.
        // Abstract like `Any`: never concrete, always sanitized away before it
        // can key a specialization.
        ("Numeric", Type::Numeric),
    ]
}

impl Type {
    // The container constructors cap nesting on the way in (see `cap_depth`), so
    // a type deeper than `MAX_TYPE_DEPTH` cannot be built at all — no caller has
    // to remember to widen. `cap_depth_to` is the one exception: it builds the
    // raw variants, since going through here would recurse.
    pub fn list(elem: Type) -> Type { Type::List(Box::new(elem)).cap_depth() }
    pub fn vector(elem: Type) -> Type { Type::Vector(Box::new(elem)).cap_depth() }
    pub fn set(elem: Type) -> Type { Type::Set(Box::new(elem)).cap_depth() }
    pub fn map(key: Type, value: Type) -> Type {
        Type::Map(Box::new(key), Box::new(value)).cap_depth()
    }

    /// The element-erased containers — equivalent to the pre-M4 nullary variants.
    pub fn list_of_any() -> Type { Type::list(Type::Any) }
    pub fn vector_of_any() -> Type { Type::vector(Type::Any) }
    pub fn set_of_any() -> Type { Type::set(Type::Any) }
    pub fn map_of_any() -> Type { Type::map(Type::Any, Type::Any) }
    pub fn atom_of_any() -> Type { Type::Atom(Box::new(Type::Any)) }

    /// Concreteness is a property of the container, not its element: `List<Any>`
    /// has a fully determined tag and ABI
    pub fn is_concrete(&self) -> bool {
        !matches!(self, Type::Any | Type::Bottom | Type::Numeric | Type::Union(..)
            | Type::Protocol(..) | Type::Var(_))
    }

    /// Replace the abstract placeholders (`Bottom`, `Numeric`) with `Any` at
    /// EVERY depth — the normal form for anything that keys a specialization.
    ///
    /// Neither may key a clone: no value inhabits `Bottom` (it appears when a
    /// recursion guard's return flows into a callee's arg), and `Numeric` is a
    /// transitional abstraction that must not survive to rep assignment.
    ///
    /// Depth is what M4 changed. `is_concrete` looks at the container only, so
    /// `List(Bottom).is_concrete()` is `true` — an empty literal `'()` would
    /// otherwise key a *different* clone than `(list 1 2)`'s `List(Int)`, a
    /// spec-cache split that does not exist pre-M4.
    ///
    /// `Union` members are left alone: `join` drops `Bottom`, so a union cannot
    /// carry one, and a `Union` is not concrete anyway.
    pub fn sanitize_abstract(&self) -> Type {
        match self {
            Type::Bottom | Type::Numeric | Type::Protocol(..) | Type::Var(_) => Type::Any,
            Type::BoolConst(_) => Type::Bool,
            Type::List(elem) => Type::list(elem.sanitize_abstract()),
            Type::Vector(elem) => Type::vector(elem.sanitize_abstract()),
            Type::Set(elem) => Type::set(elem.sanitize_abstract()),
            Type::Atom(elem) => Type::Atom(Box::new(elem.sanitize_abstract())),
            Type::Map(k_ty, v_ty) => Type::map(k_ty.sanitize_abstract(), v_ty.sanitize_abstract()),
            Type::Function { params, return_type } => Type::Function {
                params: params.iter().map(Type::sanitize_abstract).collect(),
                return_type: Box::new(return_type.sanitize_abstract()),
            },
            // Union members sanitize too, then re-normalize through join: a
            // raw `(? T)` signature is literally `Union[Nil, Var(T)]`, and the
            // Var must not survive a sanitize (`join` absorbs the resulting
            // Any). `join` never puts Bottom/Numeric INSIDE a union, so this
            // is identity for every union the lattice itself builds.
            Type::Union(members) =>
                Type::join_all(members.iter().map(Type::sanitize_abstract)
                    .collect::<Vec<_>>().iter()),
            ty => ty.clone(),
        }
    }

    pub fn widen_consts(&self) -> Type {
        match self {
            Type::BoolConst(_) => Type::Bool,
            Type::List(elem) => Type::List(Box::new(elem.widen_consts())),
            Type::Vector(elem) => Type::Vector(Box::new(elem.widen_consts())),
            Type::Set(elem) => Type::Set(Box::new(elem.widen_consts())),
            Type::Array(elem) => Type::Array(Box::new(elem.widen_consts())),
            Type::Map(k_ty, v_ty) => Type::Map(Box::new(k_ty.widen_consts()), Box::new(v_ty.widen_consts())),
            Type::Function { params, return_type } => Type::Function {
                params: params.iter().map(Type::widen_consts).collect(),
                return_type: Box::new(return_type.widen_consts()),
            },
            Type::Union(members) =>
                Type::join_all(members.iter().map(Type::widen_consts).collect::<Vec<_>>().iter()),
            ty => ty.clone(),
        }
    }

    pub fn has_consts(&self) -> bool {
        *self != self.widen_consts()
    }

    /// Substitute protocol type variables by name — `extend-type`'s binding
    /// step, turning a declared parametric signature into the ground signature
    /// of one impl (`(? T)` with `T ↦ Int` becomes `Int | Nil`). An unbound
    /// variable survives untouched (the caller decides whether that is an
    /// error). Unions are re-normalized through `join`, so a substitution that
    /// creates lattice-related members collapses them (`Nil | List(Int)` →
    /// `List(Int)`) instead of minting a union `join` would never build.
    pub fn substitute(&self, bindings: &HashMap<String, Type>) -> Type {
        match self {
            Type::Var(name) => bindings.get(name).cloned().unwrap_or_else(|| self.clone()),
            Type::List(elem) => Type::list(elem.substitute(bindings)),
            Type::Vector(elem) => Type::vector(elem.substitute(bindings)),
            Type::Set(elem) => Type::set(elem.substitute(bindings)),
            Type::Atom(elem) => Type::Atom(Box::new(elem.substitute(bindings))),
            Type::Map(k_ty, v_ty) =>
                Type::map(k_ty.substitute(bindings), v_ty.substitute(bindings)),
            Type::Function { params, return_type } => Type::Function {
                params: params.iter().map(|p| p.substitute(bindings)).collect(),
                return_type: Box::new(return_type.substitute(bindings)),
            },
            Type::Union(members) =>
                Type::join_all(members.iter().map(|m| m.substitute(bindings)).collect::<Vec<_>>().iter()),
            Type::Protocol(tid, args) => Type::Protocol(
                *tid, args.iter().map(|a| a.substitute(bindings)).collect()),
            ty => ty.clone(),
        }
    }

    /// The stored element of a homogeneous collection: `List<T>`/`Vector<T>`/
    /// `Set<T>` -> `T`. `Map` is deliberately absent — it has two parameters and
    /// no single element.
    pub fn elem(&self) -> Option<&Type> {
        match self {
            Type::List(ty) | Type::Vector(ty) | Type::Set(ty) => Some(ty),
            _ => None
        }
    }

    /// What *iterating* this collection yields: the element for the homogeneous
    /// trio, an **entry** for a Map. Consistient with runtime implementation
    pub fn seq_elem(&self) -> Option<Type> {
        match self {
            Type::Map(k_ty, v_ty) => Some(Type::vector(k_ty.join(v_ty))),
            other => other.elem().cloned(),
        }
    }


    pub fn map_key(&self) -> Option<&Type> {
        match self { Type::Map(k_ty, _) => Some(k_ty), _ => None }
    }

    pub fn map_value(&self) -> Option<&Type> {
        match self { Type::Map(_, v_ty) => Some(v_ty), _ => None }
    }

    /// Least upper bound of a sequence of types. `Bottom` is join's identity, so
    /// an empty sequence yields `Bottom`
    pub fn join_all<'a>(tys: impl Iterator<Item = &'a Type>) -> Type {
        tys.fold(Type::Bottom, |acc, t| acc.join(t))
    }

    pub fn map_type_from_elems(args: &[Type]) -> Type {
        Type::map(
            Type::join_all(args.iter().step_by(2)),
            Type::join_all(args.iter().skip(1).step_by(2)))
    }

    /// Do these two types describe a value that cannot exist?
    ///
    /// Strictly stronger than `meet(..) == Bottom`, which only sees a
    /// contradiction at the TOP level. `Vector<Int> ⊓ Vector<String>` is
    /// `Vector<Bottom>`, not `Bottom` — the element collapses but the container
    /// survives, because an **empty** vector satisfies both claims. That is the
    /// right lattice answer, and it is also why a conflicting annotation used to
    /// reach codegen instead of being reported: nothing was ever `Bottom`.
    ///
    /// So an element-level contradiction is real only when **both** sides claim
    /// a concrete element. That guard is what keeps the satisfiable cases out:
    /// `Vector<Int> ⊓ Vector<Bottom>` is the annotation-meets-`[]` case (element
    /// `Bottom` is not concrete), and `Vector<Int> ⊓ Vector<Any>` is an
    /// unrefined value the annotation is entitled to narrow.
    ///
    /// No non-emptiness analysis required — the concreteness of the element
    /// carries the same information for this purpose.
    pub fn contradicts(&self, other: &Type) -> bool {
        if self.meet(other) == Type::Bottom {
            return true;
        }
        let elements_contradict = |a: &Type, b: &Type|
            a.is_concrete() && b.is_concrete() && a.contradicts(b);

        match (self, other) {
            (Type::List(a), Type::List(b))
            | (Type::Vector(a), Type::Vector(b))
            | (Type::Set(a), Type::Set(b)) => elements_contradict(a, b),
            (Type::Map(k1, v1), Type::Map(k2, v2)) =>
                elements_contradict(k1, k2) || elements_contradict(v1, v2),
            (Type::Atom(a), Type::Atom(b)) => elements_contradict(a, b),
            _ => false,
        }
    }

    /// Widen parametric nesting deeper than `MAX_TYPE_DEPTH` to `Any`:
    /// `List<List<Int>>` survives, `List<List<List<Int>>>` becomes
    /// `List<List<Any>>`.
    ///
    /// Two jobs. It bounds `SpecKey` variety, so code that keeps wrapping
    /// containers cannot mint unboundedly many clones. And it gives the
    /// recursive return-type iteration a finite-height lattice to climb: a
    /// `(cons (f x) '())` shape gains a wrapper every round and would never
    /// settle otherwise.
    pub fn cap_depth(&self) -> Type {
        self.cap_depth_to(MAX_TYPE_DEPTH)
    }

    fn cap_depth_to(&self, budget: usize) -> Type {
        match self {
            Type::List(..) | Type::Vector(..) | Type::Set(..) | Type::Map(..)
                if budget == 0 => Type::Any,
            Type::List(elem) => Type::List(Box::new(elem.cap_depth_to(budget - 1))),
            Type::Vector(elem) => Type::Vector(Box::new(elem.cap_depth_to(budget - 1))),
            Type::Set(elem) => Type::Set(Box::new(elem.cap_depth_to(budget - 1))),
            Type::Map(k_ty, v_ty) => Type::Map(
                Box::new(k_ty.cap_depth_to(budget - 1)),
                Box::new(v_ty.cap_depth_to(budget - 1))),
            // A Function is not itself a level of nesting — a signature does not
            // grow by wrapping — but containers inside it still spend budget.
            Type::Function { params, return_type } => Type::Function {
                params: params.iter().map(|p| p.cap_depth_to(budget)).collect(),
                return_type: Box::new(return_type.cap_depth_to(budget)),
            },
            Type::Union(tys) =>
                Type::Union(tys.iter().map(|t| t.cap_depth_to(budget)).collect()),
            ty => ty.clone(),
        }
    }

    /// Same container, element **widened** by self.join(other)
    pub fn with_elem(&self, other: &Type) -> Type {
        match self {
            Type::List(ty) => Type::list(ty.join(other)),
            Type::Vector(ty) => Type::vector(ty.join(other)),
            Type::Set(ty) => Type::set(ty.join(other)),
            // Consing/conjing onto nil still builds a fresh one-element list
            // — `(conj nil x)` is `(x)`, the nil-punning that survives phase 2
            // because it is on a TOTAL operator. The TYPES are disjoint now;
            // this operation's ANSWER is unchanged.
            Type::Nil => Type::list(other.clone()),
            // "Not known YET" is not "not knowable". A Bottom container is a
            // recursive call whose return type has not been derived yet (the
            // recursion guard's answer), so stay Bottom: join's identity keeps
            // the other phi branch's information intact and the next fixpoint
            // round can improve on it. Answering `Any` here is what pinned
            // `range` to `List<Any>` — it poisons the phi permanently.
            Type::Bottom => Type::Bottom,
            _ => Type::Any
        }
    }

    /// Is there an implicit *widening* coercion from `self` to `other`?
    /// The single source of truth for the numeric promotion lattice — every
    /// pass that inserts a `Coerce` asks this instead of hardcoding type pairs.
    /// Adding a numeric type (F32, BigInt, user numerics) adds an edge here and
    /// a matching codegen emit arm; no insertion pass changes.
    ///
    /// Directional: widen only. `Float.coerces_to(&Int)` is `false` — narrowing
    /// is the explicit `(int x)` cast, never inserted implicitly. `Bool` is not
    /// numeric, so `Bool`/`Int` mismatches are (correctly) not coercible.
    pub fn coerces_to(&self, other: &Type) -> bool {
        matches!((self, other), (Type::Int, Type::Float))
    }

    /// Is a value of this `(Type, Rep)` refcount-managed? Native scalars live
    /// in registers — never RC'd. Boxed values are heap LispVals — RC'd, with
    /// two carried-over exclusions (Map/Set never got RC treatment; Bottom is
    /// uninhabited).
    pub fn needs_rc(&self, rep: Rep) -> bool {
        match rep {
            Rep::Native => false,
            Rep::Boxed => match self {
                Type::String | Type::List(..) | Type::Vector(..) | Type::Function { .. }
                    | Type::Union(_)
                    | Type::Int | Type::Float | Type::Char | Type::Bool | Type::BoolConst(_) // boxed scalars are heap values
                    | Type::Any
                    | Type::Nil // nil boxes are alloc_lisp_val'd like any other
                    | Type::Record { .. }
                    | Type::SumT(_) // a sum value is a record heap value
                    // A boxed Map/Set is an ordinary refcounted LispVal like
                    // its Vector sibling. They sat in the `false` arm below
                    // for years — carried forward mechanically, never a
                    // decision — which made every MAP-typed SSA invisible to
                    // the RefCountOptimizer while the same VALUE flowing
                    // through an Any-typed SSA got full retain/release
                    // traffic. The imbalance was the §9.2(e)/(f) footgun
                    // pair: a specialized clone's borrowed Map param flowed
                    // into its return phi WITHOUT the ownership-transfer
                    // retain (skipped: "needs no rc"), the caller's Any-typed
                    // dest released it, and the accumulator was freed while
                    // still referenced.
                    | Type::Map(..) | Type::Set(..)
                    // A Protocol-typed SSA holds SOME concrete heap value —
                    // same argument (reachable since Phase B c3 gives bounded
                    // generic clones real Protocol-typed SSAs).
                    | Type::Protocol(..)
                    | Type::Array(_) 
                    | Type::Atom(_)
                    | Type::CPtr(_) => true, // the handle is RC'd; elements never are
                Type::Bottom | Type::Numeric | Type::Var(_) => false,
            }
        }
    }

    pub fn is_subtype_of(&self, other: &Type) -> bool {
        use Type::*;

        if self == other {
            return true;
        }

        match (self, other) {
            (_, Any) => true, // everything is a subtype of Any, it's the Top type like Object in Java
            (Bottom, _) => true, // Bottom is a subtype of every type
            (Int | Float, Numeric) => true, // Numeric is super type of numeric types
            (BoolConst(_), Bool) => true,
            // NOT `(Nil, List(_)) => true` any more. Phase 2 gave the empty
            // list its own value (`()`, a TAG_LIST with no cons cell), so nil
            // no longer inhabits list types and a `List`-typed value is
            // ALWAYS truthy — which is what `to_truthy`'s static arm and the
            // statically-true-condition warning both rest on.
            //
            // What paid for the old identification was `(seq xs)` being able
            // to claim `List(T)` while returning nil; it now says
            // `(? (Seq T))` honestly, and the `if` that consumes it discharges
            // the Nil by occurrence narrowing.
            // A variant record is a subtype of its owning sum — the whole
            // point of denormalizing `sum` into the value (decision 1): this
            // arm is context-free, and it is what makes most-specific-wins
            // dispatch order `Record(v) < SumT(s) < Any` fall out of the
            // method table with no changes there.
            (Record { sum: Some(s), .. }, SumT(target)) => s == target,
            // A struct pointer is a void* (C's implicit `Point*` → `void*`).
            (CPtr(Some(_)), CPtr(None)) => true,
            // `List(Bottom)` is the type of `'()` — the EMPTY LIST, which is
            // no longer nil either. A `nil` literal is now `Type::Nil`, and
            // that is what satisfies a `(? T)` annotation.
            // Collections are covariant in their parameters - sound because they
            // are immutable (nobody can store a String into your List<Int>).
            (List(a), List(b)) | (Vector(a), Vector(b)) | (Set(a), Set(b)) =>
                a.is_subtype_of(b),
            // A cell is mutable, so this is not sound by construction the way
            // it is for a collection. It is sound because a typed deref checks
            // the value it loads and every store checks the cell's own type.
            (Atom(a), Atom(b)) => a.is_subtype_of(b),
            (Map(k1, v1), Map(k2, v2)) =>
                k1.is_subtype_of(k2) && v1.is_subtype_of(v2),
            //function subtyping (contravariant in params, covariant in return_type) 
            (Function { params: p1, return_type: r1},
                Function {params: p2, return_type: r2}) => {
                p1.len() == p2.len() // need to have same signature 
                    && p1.iter()
                        .zip(p2)
                        .all(|(t1, t2)| t2.is_subtype_of(t1)) // contravariant in params!
                    && r1.is_subtype_of(r2)
            },
            // For ty to be subtype of a Union, at least one of the types need to be a super type 
            (ty, Union(types)) => types.iter().any(|t| ty.is_subtype_of(t)),
            // For a Union to be a subtype of ty, EACH of union types must be subtype of ty
            (Union(types), ty) => types.iter().all(|t| t.is_subtype_of(ty)),
            _ => false
        }
    }


    /// Join two types in a type lattice (least upper bound or LUB)
    /// LUB - means most precise type we can infer based on current info
    /// necessary for phi node type inference
    /// Example 
    // if condition {
    //     x = 42;        // x : Int
    // } else {
    //     x = 3.14;      // x : Float  
    // }
    // // phi node: x = φ(Int, Float)
    // // What type is x here? Need join(Int, Float)!
    // ```

    // The phi node needs a type that can represent *either* value, so you compute `join(Int, Float)`.

    // ## The Type Lattice

    //                              Any (⊤)
    //                                 |
    //                 Union[..]  (any two unrelated types below)
    //        /           |            |          |          \
    //    Numeric        Bool        SumT       CPtr     String, Char, Nil,
    //     /    \       /    \         |          |       List<T>, Vector<T>,
    //   Int   Float  Bool   Bool   Record     CPtr<T>    Map<K,V>, Set<T>,
    //               (true) (false) (variant)             Function, Record
    //        \           |            |          |          /
    //                             Bottom (⊥)
    //
    // Bool(true)/Bool(false) are `BoolConst`: they exist only during
    // inference and join to `Bool` with each other, with `Bool`, and before
    // entering a union.
    pub fn join(&self, other: &Type) -> Type {
        use Type::*;

        if self == other {
            return self.clone();
        }

        match (self, other) {
            // Any absorbs other type and LUB must be the top
            (Any, _) | (_, Any) => Any,
            // if Bottom is involved, then LUB is the other type (identity)
            (Bottom, ty) | (ty, Bottom) => ty.clone(),
            // if both are the same type, just return it
            (ty1, ty2) if ty1 == ty2 => ty1.clone(),
            (Numeric, Int | Float) => Numeric,
            (Int|Float, Numeric) => Numeric,
            // Two different constants, or a constant and anything else: the
            // constant is forgotten, so no union or container ever holds one.
            (BoolConst(_), ty) | (ty, BoolConst(_)) => Bool.join(&ty.widen_consts()),
            // "A possibly-nil list" IS a distinct type now — `(? List(T))`,
            // which is exactly what `(seq xs)` returns. It falls through to
            // the concrete-concrete arm and becomes a real Union, like every
            // other nilable type.
            // Sibling variants of one sum join TO THE SUM, not to a Union —
            // the closed-nominal-union rule (§11.1). This is what lets the phi
            // after `(if c (Circle. r) (Rect. w h))` keep a type `match` can
            // later be exhaustive over. Same-tid records already returned via
            // the equality fast path, so reaching here means distinct
            // variants. MUST stay above the generic concrete‑concrete arm.
            (Record { sum: Some(s1), .. }, Record { sum: Some(s2), .. }) if s1 == s2 =>
                SumT(*s1),
            // A sum absorbs its own variants (Record <: SumT).
            (SumT(s), Record { sum: Some(s2), .. })
            | (Record { sum: Some(s2), .. }, SumT(s)) if s == s2 => SumT(*s),
            // Two different pointers have void* as their upper bound — a
            // `Point*`/`sqlite3*` phi is a void*, not a Union.
            (CPtr(_), CPtr(_)) => CPtr(None),
            // Note: why not (Int | Float) => Numeric
            // join feeds phi nodes. A phi merging an unboxed i64 (Int) and an unboxed f64 (Float) 
            // has no single native representation and needs to be boxed, this is handled by collape_union
            // Typed Collections, return join of element type
            (List(ty1), List(ty2)) => List(Box::new(ty1.join(ty2))),
            (Vector(ty1), Vector(ty2)) => Vector(Box::new(ty1.join(ty2))),
            (Set(ty1), Set(ty2)) => Set(Box::new(ty1.join(ty2))),
            (Atom(ty1), Atom(ty2)) => Atom(Box::new(ty1.join(ty2))),
            (Map(k_ty1, v_ty1), Map(k_ty2, v_ty2)) => 
                Map(Box::new(k_ty1.join(k_ty2)), Box::new(v_ty1.join(v_ty2))),
            // Simplify unions
            (Union(types1), Union(types2)) => {
                let mut all_types = types1.clone();
                all_types.extend(types2.clone());
                all_types.sort();
                all_types.dedup();
                Self::collapse_union(all_types)
            },
            (Union(types), ty) | (ty, Union(types)) => {
                let mut all_types = types.clone();
                if !all_types.contains(ty) {
                    all_types.push(ty.clone());
                    all_types.sort();
                    all_types.dedup();
                }
                Self::collapse_union(all_types)
            },
            // for 2 different concrete types, create a Union (or collapse if mixed representations)
            (ty1, ty2) if ty1.is_concrete() && ty2.is_concrete() => {
                let mut types = vec![ty1.clone(), ty2.clone()];
                types.sort();
                types.dedup();
                Self::collapse_union(types)
            },
            // finally, need to default to Any if we can't join more precisely
            _ => Any,

        }
    }

    /// Normalize a deduped, sorted member list into a union type. A
    /// single-member "union" is just that member. Multi-member unions KEEP
    /// their member types (they used to collapse to `Any`, burning
    /// the type information) — the *representation* question ("a phi over
    /// mixed members must be a pointer") is answered by `Rep::Boxed` at the
    /// phi/return site, not by the lattice. Members containing `Any` still
    /// absorb to the unknown (a union with "anything" is "anything").
    fn collapse_union(types: Vec<Type>) -> Type {
        if types.len() == 1 {
            return types.into_iter().next().unwrap();
        }
        if types.iter().any(|t| matches!(t, Type::Any)) {
            return Type::Any;
        }
        Type::Union(types)
    }


      /// Meet operation - find the most specific type satisfying both constraints
      /// Used for constraint-based type narrowing (i.e. more like intersection of types, than union like .join)
      pub fn meet(&self, other: &Type) -> Type {
        use Type::*;

        // If either is Bottom, result is Bottom (inconsistent)
        if matches!(self, Bottom) || matches!(other, Bottom) {
            return Bottom;
        }

        // If either is Any, use the other (narrow down)
        match (self, other) {
            (Any, ty) | (ty, Any) => ty.clone(),  // Intersection not Union of types like for .join
            (Numeric, ty @ (Int | Float | Numeric)) => ty.clone(),
            (ty @ (Int | Float), Numeric) => ty.clone(),
            (c @ BoolConst(_), Bool) | (Bool, c @ BoolConst(_)) => c.clone(),
            // Numeric vs a union falls through to the union arms below
            // (keeps the numeric members); vs anything else it's inconsistent.
            (Numeric, ty) | (ty, Numeric) if !matches!(ty, Union(_)) => Bottom,
            // A protocol constraint meeting a non-protocol type narrows
            // OPTIMISTICALLY to that type — the "does it implement p?" check
            // is inference-side (§9.4: it needs the method table) and reports
            // its own error there. Two DIFFERENT protocols fall through to
            // Bottom below (no intersection types).
            (Protocol(..), ty) | (ty, Protocol(..))
                if !matches!(ty, Union(_) | Protocol(..)) => ty.clone(),
            // Same concrete type - consistent
            (ty1, ty2) if ty1 == ty2 => ty1.clone(),
            // A value cannot be both a list and nil since phase 2 — they are
            // disjoint, so this falls through to Bottom like any other
            // impossible pair.
            // A value that is both "some variant of sum s" and "specifically
            // variant v of s" is exactly v — how a `match` arm narrows a
            // SumT-typed scrutinee to the matched variant. Different sums
            // (and a record of a DIFFERENT sum) fall through to Bottom.
            (SumT(s), r @ Record { sum: Some(s2), .. })
            | (r @ Record { sum: Some(s2), .. }, SumT(s)) if s == s2 => r.clone(),
            // C's other implicit conversion: a void* narrows to `Point*` by
            // declaration (an unchecked cast — the header type id stays 0).
            // Two DIFFERENT struct pointers fall through to Bottom.
            (CPtr(None), p @ CPtr(Some(_))) | (p @ CPtr(Some(_)), CPtr(None)) => p.clone(),
            // Typed Collections, return join of element type
            (List(ty1), List(ty2)) => List(Box::new(ty1.meet(ty2))),
            (Vector(ty1), Vector(ty2)) => Vector(Box::new(ty1.meet(ty2))),
            (Set(ty1), Set(ty2)) => Set(Box::new(ty1.meet(ty2))),
            (Atom(ty1), Atom(ty2)) => Atom(Box::new(ty1.meet(ty2))),
            (Map(k_ty1, v_ty1), Map(k_ty2, v_ty2)) => 
                Map(Box::new(k_ty1.meet(k_ty2)), Box::new(v_ty1.meet(v_ty2))),
            // Function types - contravariant params, covariant return
            (Function { params: p1, return_type: r1 },
             Function { params: p2, return_type: r2 }) => {
                if p1.len() != p2.len() {
                    return Bottom;
                }
                let params: Vec<_> = p1.iter()
                    .zip(p2)
                    .map(|(t1, t2)| t1.meet(t2))  // Meet parameters
                    .collect();

                if params.iter().any(|t| matches!(t, Bottom)) {
                    return Bottom;
                }

                Function {
                    params,
                    return_type: Box::new(r1.meet(r2))
                }
            }

            // Union types - intersection
            (Union(types1), Union(types2)) => {
                let intersection: Vec<_> = types1.iter()
                    .filter(|t1| types2.iter().any(|t2| *t1 == t2))
                    .cloned()
                    .collect();

                if intersection.is_empty() {
                    Bottom
                } else if intersection.len() == 1 {
                    intersection[0].clone()
                } else {
                    Union(intersection)
                }
            }

            // Union vs a single type: keep the members compatible with it.
            // This is the honest-union payoff — an @Int annotation on an
            // (Int | String) value narrows to Int (checked unbox at runtime)
            // instead of reading as a contradiction.
            (Union(types), ty) | (ty, Union(types)) => {
                let compatible: Vec<_> = types.iter()
                    .map(|t| t.meet(ty))
                    .filter(|t| !matches!(t, Bottom))
                    .collect();

                if compatible.is_empty() {
                    Bottom
                } else if compatible.len() == 1 {
                    compatible[0].clone()
                } else {
                    Union(compatible)
                }
            }

            // Different concrete types - inconsistent!
            _ => Bottom,
        }
    }

    /// Occurrence narrowing, truthy side (seq-protocol §Nil-Punning): the type
    /// of a value that just passed a truthiness test. Only nil and false are
    /// falsy, so dropping Nil-shaped members from a union is unconditionally
    /// sound — `(? T)` = `Union[Nil, T]` discharges to `T`. Everything else
    /// (including a lone `Nil`, which makes the branch unreachable) is left
    /// alone: there is no "non-empty list" or "not-false Bool" type to narrow
    /// into, and fabricating `Bottom` for an unreachable branch would poison
    /// downstream defs that still get lowered.
    pub fn narrow_truthy(&self) -> Type {
        match self {
            Type::Union(members) => {
                let kept: Vec<Type> = members.iter()
                    .filter(|m| !m.is_nil_shaped())
                    .cloned()
                    .collect();
                if kept.is_empty() {
                    self.clone()
                } else {
                    Type::join_all(kept.iter())
                }
            }
            _ => self.clone(),
        }
    }

    /// Occurrence narrowing, falsy side: the value IS nil or false. A falsy
    /// list-typed value is exactly the empty list = nil (the P5 lattice
    /// identification), a falsy Bool is still Bool; a union keeps only the
    /// falsy-capable parts of its members. Types with no falsy inhabitant
    /// (the branch is unreachable) are left alone, same rationale as
    /// `narrow_truthy`.
    pub fn narrow_falsy(&self) -> Type {
        match self {
            Type::Union(members) => {
                let kept: Vec<Type> = members.iter()
                    .filter_map(Type::falsy_part)
                    .collect();
                if kept.is_empty() {
                    self.clone()
                } else {
                    Type::join_all(kept.iter())
                }
            }
            _ => self.falsy_part().unwrap_or_else(|| self.clone()),
        }
    }

    /// The subtype of `self` its falsy inhabitants have, if any. `Any` maps to
    /// `Any` — `Union[Nil, Bool]` would be sound but turns every untyped else
    /// branch into a union for no inference win.
    fn falsy_part(&self) -> Option<Type> {
        match self {
            Type::Nil => Some(Type::Nil),
            Type::Bool => Some(Type::Bool),
            Type::BoolConst(false) => Some(self.clone()),
            Type::CPtr(_) => Some(self.clone()),
            // A List has NO falsy inhabitant since phase 2: `()` is truthy,
            // and nil is not a list. The else branch of `(if some-list …)` is
            // unreachable — which is what the statically-true warning reports.
            Type::Any => Some(Type::Any),
            _ => None,
        }
    }

    /// nil — and only nil. `List(Bottom)` used to count as a second spelling
    /// while `'()` and nil were the same value; phase 2 separated them, so an
    /// empty list is a list and truthy narrowing must NOT discharge it.
    fn is_nil_shaped(&self) -> bool {
        matches!(self, Type::Nil)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => write!(f, "Int"),
            Type::Float => write!(f, "Float"),
            Type::Char => write!(f, "Char"),
            Type::Bool => write!(f, "Bool"),
            Type::BoolConst(b) => write!(f, "Bool({b})"),
            Type::String => write!(f, "String"),
            Type::Nil => write!(f, "Nil"),
            Type::List(ty) => write!(f, "List<{ty}>"),
            Type::Vector(ty) => write!(f, "Vector<{ty}>"),
            Type::Map(k_ty, v_ty) => write!(f, "Map<{k_ty},{v_ty}>"),
            Type::Set(ty) => write!(f, "Set<{ty}>"),
            Type::Array(ty) => write!(f, "Array<{ty}>"),
            Type::Atom(ty) => write!(f, "Atom<{ty}>"),
            Type::Function { params, return_type } => {
                write!(f, "(")?;
                for (i, param) in params.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", param)?;
                }
                write!(f, ") -> {}", return_type)
            }
            Type::Any => write!(f, "Any"),
            Type::Numeric => write!(f, "Numeric"),
            Type::Union(types) => {
                write!(f, "(")?;
                for (i, ty) in types.iter().enumerate() {
                    if i > 0 { write!(f, " | ")?; }
                    write!(f, "{}", ty)?;
                }
                write!(f, ")")
            }
            Type::Bottom => write!(f, "Bottom"),
            // Bare Display has no access to the def table; IR dumps and error
            // messages that can reach a `&Namespaces` use `display_with`.
            Type::Record { tid, .. } => write!(f, "#<record:{}>", tid.0),
            Type::SumT(tid) => write!(f, "#<sum:{}>", tid.0),
            Type::Protocol(tid, args) => {
                write!(f, "#<protocol:{}", tid.0)?;
                if !args.is_empty() {
                    write!(f, "<")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 { write!(f, ", ")?; }
                        write!(f, "{a}")?;
                    }
                    write!(f, ">")?;
                }
                write!(f, ">")
            }
            Type::Var(name) => write!(f, "{name}"),
            Type::CPtr(None) => write!(f, "CPtr"),
            Type::CPtr(Some(tid)) => write!(f, "CPtr<#{}>", tid.0),
        }
    }
}

impl Ord for Type {
    fn cmp(&self, other: &Self) -> Ordering {
        use Type::*;
        
        // First, compare by discriminant (variant)
        match (self, other) {
            // Same variant - compare contents
            (Int, Int) => Ordering::Equal,
            (Float, Float) => Ordering::Equal,
            (Char, Char) => Ordering::Equal,
            (Numeric, Numeric) => Ordering::Equal,
            (Bool, Bool) => Ordering::Equal,
            (BoolConst(a), BoolConst(b)) => a.cmp(b),
            (String, String) => Ordering::Equal,
            (Nil, Nil) => Ordering::Equal,
            (List(a), List(b)) | (Vector(a), Vector(b)) | (Set(a), Set(b))
            | (Array(a), Array(b)) | (Atom(a), Atom(b)) => a.cmp(b),
            (Map(k1, v1), Map(k2, v2)) => k1.cmp(k2).then_with(|| v1.cmp(v2)),
            (Any, Any) => Ordering::Equal,
            (Bottom, Bottom) => Ordering::Equal,
            
            // Function - compare params, then return type
            (Function { params: p1, return_type: r1 }, 
             Function { params: p2, return_type: r2 }) => {
                p1.cmp(p2).then_with(|| r1.cmp(r2))
            }
            
            // Union - lexicographic comparison of vectors
            (Union(v1), Union(v2)) => v1.cmp(v2),

            // Records - by id (the sum field is determined by the id, see the
            // variant's invariant, so it cannot affect ordering)
            (Record { tid: a, .. }, Record { tid: b, .. }) => a.cmp(b),
            (SumT(a), SumT(b)) => a.cmp(b),
            (Protocol(a, a_args), Protocol(b, b_args)) => a.cmp(b).then_with(|| a_args.cmp(b_args)),
            (Var(a), Var(b)) => a.cmp(b),

            //FFI
            (CPtr(a), CPtr(b)) => a.cmp(b),
            
            // Different variants - order by discriminant
            // (Using the enum declaration order)
            (Int, _) => Ordering::Less,
            (_, Int) => Ordering::Greater,

            (Float, _) => Ordering::Less,
            (_, Float) => Ordering::Greater,

            (Char, _) => Ordering::Less,
            (_, Char) => Ordering::Greater,

            (Bool, _) => Ordering::Less,
            (_, Bool) => Ordering::Greater,

            (BoolConst(_), _) => Ordering::Less,
            (_, BoolConst(_)) => Ordering::Greater,
            
            (String, _) => Ordering::Less,
            (_, String) => Ordering::Greater,

            (Nil, _) => Ordering::Less,
            (_, Nil) => Ordering::Greater,

            (List(..), _) => Ordering::Less,
            (_, List(..)) => Ordering::Greater,

            (Vector(..), _) => Ordering::Less,
            (_, Vector(..)) => Ordering::Greater,

            (Map(..), _) => Ordering::Less,
            (_, Map(..)) => Ordering::Greater,

            (Set(..), _) => Ordering::Less,
            (_, Set(..)) => Ordering::Greater,

            (Array(..), _) => Ordering::Less,
            (_, Array(..)) => Ordering::Greater,

            (Atom(..), _) => Ordering::Less,
            (_, Atom(..)) => Ordering::Greater,

            (CPtr(_), _) => Ordering::Less,
            (_, CPtr(_)) => Ordering::Greater,

            (Record { .. }, _) => Ordering::Less,
            (_, Record { .. }) => Ordering::Greater,

            (SumT(_), _) => Ordering::Less,
            (_, SumT(_)) => Ordering::Greater,

            (Protocol(..), _) => Ordering::Less,
            (_, Protocol(..)) => Ordering::Greater,

            (Var(_), _) => Ordering::Less,
            (_, Var(_)) => Ordering::Greater,

            (Function { .. }, _) => Ordering::Less,
            (_, Function { .. }) => Ordering::Greater,
            
            (Numeric, _) => Ordering::Less,
            (_, Numeric) => Ordering::Greater,
            
            
            (Any, _) => Ordering::Less,
            (_, Any) => Ordering::Greater,
            
            (Union(_), _) => Ordering::Less,
            (_, Union(_)) => Ordering::Greater,
        }
    }
}

/// Primitive Operations
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operator {
        // Arithmetic
        Add, Sub, Mul, Div, Mod,
        // Bitwise, on the 64-bit two's-complement pattern of an Int. A shift
        // count is taken modulo 64.
        BitAnd, BitOr, BitXor, BitNot,
        BitShl, BitShr, BitUshr,
        BitCount,
        // Numeric conversions. `double`: an Int as the nearest Float, a Float
        // unchanged. `long`: a Float truncated toward zero, saturating at the
        // Int range and 0 for NaN; an Int unchanged.
        ToFloat, ToInt,
        // Comparisons
        Lt, Gt, Eq, Le, Ge, Ne,
        // Logical
        Or, Not,
        // List operations
        ListNew,
        ListConcat,
        ListCons,
        /// The monomorphic, no-tag-test head load. **Currently unreachable** —
        /// `first`/`head`/`car` all lower to `First`, which calls
        /// `runtime_poly_first_fn`. Kept ON PURPOSE, unlike the rest of the
        /// superseded monomorphic family (deleted 2026-08-23b): waking it is a
        /// named perf item in `partial-operations-and-optional-types.md`,
        /// because every seq step currently pays an opaque out-of-line call
        /// that LLVM cannot fold against the enclosing guard. What is missing
        /// is the SELECTION logic — choosing this over `First` when the
        /// receiver's type is statically a List — not this emission.
        ListHead,
        // Vector operations
        VectorNew,
        // Map operations
        MapNew,
        MapDissoc,
        MapKeys,
        MapVals,
        MapMerge,
        // Atoms: one mutable cell
        AtomNew,
        AtomDeref,
        AtomReset,
        // Set operations
        SetNew,
        SetRemove,
        SetUnion,
        SetIntersection,
        SetDifference,
        // Polymorphic collection operations (runtime tag dispatch)
        Count,       // count: any collection or string → Int
        Conj,        // conj: add element (type-aware)
        ConjOwned,
        First,       // first: first element or nil
        Rest,        // rest: remaining elements as list
        Get,         // get: by key/index, nil if missing
        Assoc,       // assoc: set by key/index → same collection type
        ContainsQ,   // contains?: membership/key check → Bool
        EmptyQ,      // empty?: is collection empty → Bool
        Seq,         // seq: collection → list (or nil if empty)
        Nth,         // nth: by index (list + vector only)
        // Type predicates — one runtime tag check (or a compile-time constant
        // for natively-repped values) → Bool
        IsSymbol,
        IsKeyword,
        IsString,
        IsList,
        IsNil,
        IsNumber,
        IsInt,
        IsFloat,
        IsChar,
        IsBool,
        IsFn,
        IsMap,
        IsVector,
        IsSet,
        /// `(reduced? x)`: is `x` a `core/Reduced` record, the wrapper a
        /// reducing function answers to stop its reduction.
        IsReduced,
        // I/O
        Println,
        // `(type x)` — the runtime TAG of a value as a keyword (`:Int`,
        // `:Point`). The dynamic half of the introspection pair; the static
        // half is the `inferred-type` special form, which needs the inferred type
        // and so cannot be an operator.
        TypeName,
        // Monotonic clock in nanoseconds (benchmarking/timing)
        NanoTime,
        // (str a b …) — variadic display-form concatenation (Show groundwork)
        Str,
        // Low-level UTF-8 string primitives (SP2 StrSeq). (char-at s i) is
        // the char starting at BYTE offset i — nil past the end or on a
        // non-boundary offset; (char-int c) is the Unicode codepoint.
        // core.tlsp derives char-width (the byte step) from the codepoint.
        CharAt,
        CharInt,
        IntChar,
        IsNull,
        PtrAdd,
        // Internal (no surface name): the truthiness test an `if` branches
        // on, as an INSTRUCTION so the condition has a use the refcount pass
        // can see — a boxed condition used only by the Branch terminator was
        // never released.
        Truthy,
        // The three import-native primitives (proposals/ffi-import-native.md):
        // everything above them is prelude Lisp.
        NativeDecls,
        // (gensym "t") — a fresh symbol `t__N`
        Gensym,
        Error,
        // (call-with-prompt tag thunk handler), (abort-to-prompt tag value),
        // (unwind-protect thunk cleanup): proposals/non-local-exit.md
        CallWithPrompt,
        AbortToPrompt,
        UnwindProtect,
        Spit,
        // require ns
        Require,
        // Dynamic `.field` on an Any receiver — args are (receiver,
        // field-name-string-const); the typed path is Instruction::RecordGet.
        // No surface name (lowered only by `.x` field-access syntax), so no
        // method-table entry and no parse_primop row.
        RecordGetDyn,
}

/// Surface name → `Operator`, transcribed row-for-row from the match in
/// `Operator::parse_primop`. Several names may map to one operator
/// (`first`/`head`/`car`, `rest`/`tail`/`cdr`).
pub(crate) const PRIMOP_NAMES: &[(&str, Operator)] = &[
    ("+", Operator::Add),
    ("-", Operator::Sub),
    ("*", Operator::Mul),
    ("/", Operator::Div),
    ("mod", Operator::Mod),
    ("bit-and", Operator::BitAnd),
    ("bit-or", Operator::BitOr),
    ("bit-xor", Operator::BitXor),
    ("bit-not", Operator::BitNot),
    ("bit-shift-left", Operator::BitShl),
    ("bit-shift-right", Operator::BitShr),
    ("unsigned-bit-shift-right", Operator::BitUshr),
    ("bit-count", Operator::BitCount),
    ("double", Operator::ToFloat),
    ("float", Operator::ToFloat),
    ("long", Operator::ToInt),
    ("int", Operator::ToInt),
    ("<", Operator::Lt),
    (">", Operator::Gt),
    ("=", Operator::Eq),
    ("<=", Operator::Le),
    (">=", Operator::Ge),
    ("!=", Operator::Ne),
    ("list", Operator::ListNew),
    ("concat", Operator::ListConcat),
    ("cons", Operator::ListCons),
    // Polymorphic collection operations
    ("count", Operator::Count),
    ("first", Operator::First),
    ("head", Operator::First),
    ("car", Operator::First),
    ("rest", Operator::Rest),
    ("tail", Operator::Rest),
    ("cdr", Operator::Rest),
    ("seq", Operator::Seq),
    ("get", Operator::Get),
    ("nth", Operator::Nth),
    ("conj", Operator::Conj),
    ("assoc", Operator::Assoc),
    ("contains?", Operator::ContainsQ),
    ("empty?", Operator::EmptyQ),
    // Type predicates
    ("symbol?", Operator::IsSymbol),
    ("keyword?", Operator::IsKeyword),
    ("string?", Operator::IsString),
    ("list?", Operator::IsList),
    ("nil?", Operator::IsNil),
    ("number?", Operator::IsNumber),
    ("int?", Operator::IsInt),
    ("float?", Operator::IsFloat),
    ("char?", Operator::IsChar),
    ("bool?", Operator::IsBool),
    ("fn?", Operator::IsFn),
    ("map?", Operator::IsMap),
    ("vector?", Operator::IsVector),
    ("set?", Operator::IsSet),
    ("reduced?", Operator::IsReduced),
    // I/O
    ("println", Operator::Println),
    ("type", Operator::TypeName),
    ("nano-time", Operator::NanoTime),
    ("str", Operator::Str),
    ("char-at", Operator::CharAt),
    ("char-int", Operator::CharInt),
    ("int-char", Operator::IntChar),
    ("null?", Operator::IsNull),
    ("ptr+", Operator::PtrAdd),
    ("native-decls", Operator::NativeDecls),
    ("error", Operator::Error),
    ("call-with-prompt", Operator::CallWithPrompt),
    ("abort-to-prompt", Operator::AbortToPrompt),
    ("unwind-protect", Operator::UnwindProtect),
    ("gensym", Operator::Gensym),
    ("spit", Operator::Spit),
    // require ns
    ("require", Operator::Require),
    // Collection constructors (list/cons already listed above)
    ("vec", Operator::VectorNew),
    ("hash-map", Operator::MapNew),
    ("hash-set", Operator::SetNew),
    // Map-only operations
    ("dissoc", Operator::MapDissoc),
    ("keys", Operator::MapKeys),
    ("vals", Operator::MapVals),
    ("merge", Operator::MapMerge),
    ("atom", Operator::AtomNew),
    ("deref", Operator::AtomDeref),
    ("reset!", Operator::AtomReset),
    // Set-only operations
    ("disj", Operator::SetRemove),
    ("union", Operator::SetUnion),
    ("intersection", Operator::SetIntersection),
    ("difference", Operator::SetDifference),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeTag { Int, Float, Char, Bool, String, Nil, List, Vector, Map, Set, Function, Record, Array, Ptr, Symbol, Keyword, Atom }

impl Type {
    fn possible_tags(&self) -> Option<Vec<RuntimeTag>> {
        use RuntimeTag as T;
        Some(match self {
            Type::Int => vec![T::Int],
            Type::Float => vec![T::Float],
            Type::Numeric => vec![T::Int, T::Float],
            Type::Char => vec![T::Char],
            Type::Bool | Type::BoolConst(_) => vec![T::Bool],
            Type::String => vec![T::String],
            Type::Nil => vec![T::Nil],
            Type::List(_) => vec![T::List, T::Nil],
            Type::Vector(_) => vec![T::Vector],
            Type::Map(_, _) => vec![T::Map],
            Type::Set(_) => vec![T::Set],
            Type::Function { .. } => vec![T::Function],
            Type::Record { .. } | Type::SumT(_) => vec![T::Record],
            Type::Array(_) => vec![T::Array],
            Type::CPtr(_) => vec![T::Ptr],
            Type::Atom(_) => vec![T::Atom],
            Type::Union(members) => {
                let mut tags = Vec::new();
                for m in members {
                    tags.extend(m.possible_tags()?);
                }
                tags
            }
            Type::Any | Type::Bottom | Type::Protocol(..) | Type::Var(_) => return None,
        })
    }
}

impl Operator {
    pub fn static_type_pred(&self, ty: &Type) -> Option<bool> {
        use RuntimeTag as T;
        let accepted: &[RuntimeTag] = match self {
            Operator::IsSymbol => &[T::Symbol],
            Operator::IsKeyword => &[T::Keyword],
            Operator::IsString => &[T::String],
            Operator::IsList => &[T::List],
            Operator::IsNil => &[T::Nil],
            Operator::IsNumber => &[T::Int, T::Float],
            Operator::IsInt => &[T::Int],
            Operator::IsFloat => &[T::Float],
            Operator::IsChar => &[T::Char],
            Operator::IsBool => &[T::Bool],
            Operator::IsFn => &[T::Function],
            Operator::IsMap => &[T::Map],
            Operator::IsVector => &[T::Vector],
            Operator::IsSet => &[T::Set],
            _ => return None,
        };
        let tags = ty.possible_tags()?;
        if tags.iter().all(|t| accepted.contains(t)) {
            Some(true)
        } else if tags.iter().all(|t| !accepted.contains(t)) {
            Some(false)
        } else {
            None
        }
    }
}

impl Operator {
    /// Returns the types required for each argument by this operator.
    /// Used by backward type inference to refine parameters from Any
    /// when their usage context reveals the required type.
    /// Operand slots this operator requires as a BOXED `*mut LispValLayout`,
    /// because its emission hands them straight to a runtime helper.
    ///
    /// **Not derived from `required_arg_types`, deliberately.** That table says
    /// what TYPE a slot needs, and "the required type's canonical rep is Boxed"
    /// looks like the same question but is not: `Eq`/`Ne` require `Any` and
    /// would be swept in, destroying the statically-Int fast compare path. The
    /// two tables answer different questions and the overlap is a coincidence.
    ///
    /// **Only the slots that box NOWHERE today are listed.** `ListCons`,
    /// `CharAt` and `RecordGetDyn` also hand a pointer to a runtime helper, but
    /// they already box it correctly inline, so moving them here would ADD
    /// `Box` instructions and change refcount traffic on working paths — its
    /// own measured step (one-abi-source-of-truth.md §4.2b). The map/set
    /// receivers below read their operand with a bare `lookup_ssa_id` and pass
    /// whatever they find, which is the mechanism behind the
    /// dead-collection-branch footgun: a native receiver in an UNREACHABLE
    /// branch still emits `runtime_map_keys(i64)` and fails LLVM verification.
    /// Boxing by the recorded rep makes that branch compile and merely trap if
    /// it is ever reached — which `receiver_tag_ok` already does gracefully.
    pub(crate) fn boxed_arg_slots(&self) -> &'static [usize] {
        use Operator::*;
        match self {
            MapKeys | MapVals | MapDissoc | SetRemove | IsNull | PtrAdd => &[0],
            MapMerge | SetUnion | SetIntersection | SetDifference => &[0, 1],
            _ => &[],
        }
    }

    pub(crate) fn required_arg_types(&self) -> Vec<Type> {
        use Operator::*;
        match self {
            Add | Sub | Mul | Div | Mod => vec![Type::Numeric, Type::Numeric],
            BitAnd | BitOr | BitXor | BitShl | BitShr | BitUshr => vec![Type::Int, Type::Int],
            BitNot | BitCount => vec![Type::Int],
            ToFloat | ToInt => vec![Type::Numeric],
            Lt | Gt | Le | Ge => vec![Type::Numeric, Type::Numeric],
            Eq | Ne => vec![Type::Any, Type::Any],
            Or => vec![Type::Bool, Type::Bool],
            Not => vec![Type::Bool],
            ListHead => vec![Type::list_of_any()],
            ListCons => vec![Type::Any, Type::list_of_any()],
            ListNew | ListConcat => vec![],
            VectorNew => vec![],
            MapNew => vec![],
            MapDissoc => vec![Type::map_of_any(), Type::Any],
            MapKeys => vec![Type::map_of_any()],
            MapVals => vec![Type::map_of_any()],
            AtomNew => vec![Type::Any],
            AtomDeref => vec![Type::atom_of_any()],
            AtomReset => vec![Type::atom_of_any(), Type::Any],
            MapMerge => vec![Type::map_of_any(), Type::map_of_any()],
            SetNew => vec![],
            SetRemove => vec![Type::set_of_any(), Type::Any],
            SetUnion => vec![Type::set_of_any(), Type::set_of_any()],
            SetIntersection => vec![Type::set_of_any(), Type::set_of_any()],
            SetDifference => vec![Type::set_of_any(), Type::set_of_any()],
            // Polymorphic ops: first arg is any collection, no backward narrowing
            Count | EmptyQ | Seq | First | Rest => vec![Type::Any],
            Conj | ConjOwned => vec![Type::Any, Type::Any],
            Get | ContainsQ | Nth => vec![Type::Any, Type::Any],
            Assoc => vec![Type::Any, Type::Any, Type::Any],
            IsSymbol | IsKeyword | IsString | IsList | IsNil | IsNumber | IsInt
            | IsFloat | IsChar | IsBool | IsFn | IsMap | IsVector | IsSet | IsReduced => vec![Type::Any],
            Println => vec![Type::Any],
            TypeName => vec![Type::Any],
            NanoTime => vec![],
            Str => vec![],
            CharAt => vec![Type::String, Type::Int],
            CharInt => vec![Type::Char],
            IntChar => vec![Type::Int],
            IsNull => vec![Type::CPtr(None)],
            Truthy => vec![Type::Any],
            PtrAdd => vec![Type::CPtr(None), Type::Int],
            NativeDecls => vec![Type::Any, Type::Any, Type::Any],
            Spit => vec![Type::Any, Type::Any],
            Error => vec![Type::Any],
            CallWithPrompt => vec![Type::Any, Type::Any, Type::Any],
            AbortToPrompt | UnwindProtect => vec![Type::Any, Type::Any],
            Gensym => vec![Type::String],
            Require => vec![Type::Any],
            RecordGetDyn => vec![Type::Any, Type::String],
        }
    }

    /// The extra trailing NOT-FOUND argument this operator accepts, if any —
    /// `(nth xs i d)`, `(first xs d)`, `(get m k d)`, `(char-at s i d)`.
    ///
    /// One rule covers the whole family: the defaulted result is
    /// `T ⊔ typeof(d)`, so `(first xs nil)` DERIVES `(? T)` rather than
    /// needing a special case, and `(get m k 0)` sheds the `Nil` the bare
    /// arity carries. For the ACCESS operators this is the escape hatch that
    /// makes trapping (§3.1) safe rather than merely strict; for `get`, the
    /// query operator, it is how a caller tells "absent" from "present and
    /// nil".
    ///
    /// `Some(n)` is the DEFAULTED arity, not the bare one.
    pub(crate) fn defaulted_arity(&self) -> Option<usize> {
        use Operator::*;
        match self {
            Nth | Get | CharAt => Some(3),
            Error => Some(2),
            // `first` is deliberately ABSENT. Its defaulted arity cannot be a
            // dispatch row: it is the one member of the family with real user
            // impls (`VecSeq`, `StrSeq`, `String` in core.tlsp), and an
            // Intrinsic row at arity 2 would answer for a receiver whose
            // arity-1 answer comes from a Function impl. `IrBuilder`
            // desugars `(first xs d)` to `(if (seq xs) (first xs) d)` instead,
            // which routes both halves through ordinary dispatch.
            _ => None,
        }
    }

    /// The bare arity's required types with a trailing `Any` for the default.
    /// `Any` because a default is any value at all — it is joined into the
    /// result, never narrowed against.
    pub(crate) fn defaulted_arg_types(&self) -> Option<Vec<Type>> {
        let n = self.defaulted_arity()?;
        let mut args = self.required_arg_types();
        while args.len() < n {
            args.push(Type::Any);
        }
        Some(args)
    }

    pub(crate) fn possible_arg_types(&self) -> Vec<Vec<Type>> {
        let arg_types = self.required_arg_types();
        let tuples = if arg_types.iter().any(|t| t == &Type::Numeric) {
            let mut concrete_arg_types = vec![];
            for concrete_ty in &[Type::Int, Type::Float] {
                let mut new_arg_types = vec![];
                for ty in &arg_types {
                    if ty == &Type::Numeric {
                        new_arg_types.push(concrete_ty.clone());
                    } else {
                        new_arg_types.push(ty.clone());
                    }
                }
                concrete_arg_types.push(new_arg_types);
            }

            concrete_arg_types
        } else {
            vec![arg_types]
        };
        // The defaulted arity is a SEPARATE dispatch row, not a widening of
        // the bare one: `MethodImpl::dispatch_match` requires exact arity, so
        // the two never shadow each other.
        let mut tuples = tuples;
        if let Some(defaulted) = self.defaulted_arg_types() {
            tuples.push(defaulted);
        }
        tuples
    }

    pub(crate) fn primop_names() -> &'static[(&'static str, Operator)] {
        PRIMOP_NAMES
    }

    /// Canonical surface name — the reverse of `primop_names()`; the first
    /// row wins, so aliases (`first`/`head`/`car`) all report `"first"`.
    /// `None` for operators with no surface name (`And`, `Not`, `ListHead`,
    /// the mono collection ops emitted by lowering) — those have no method
    /// entry, and every table consumer falls back to the operator's own rule.
    pub(crate) fn name(&self) -> Option<&'static str> {
        PRIMOP_NAMES.iter().find(|(_, op)| op == self).map(|(n, _)| *n)
    }

    pub(crate) fn parse_primop(ns: &str, name: &str) -> Option<Operator> {
        if !ns.is_empty() && ns != CORE_NAMESPACE_NAME {
            return None;
        }
        match name {
            "+" => Some(Operator::Add),
            "-" => Some(Operator::Sub),
            "*" => Some(Operator::Mul),
            "/" => Some(Operator::Div),
            "mod" => Some(Operator::Mod),
            "bit-and" => Some(Operator::BitAnd),
            "bit-or" => Some(Operator::BitOr),
            "bit-xor" => Some(Operator::BitXor),
            "bit-not" => Some(Operator::BitNot),
            "bit-shift-left" => Some(Operator::BitShl),
            "bit-shift-right" => Some(Operator::BitShr),
            "unsigned-bit-shift-right" => Some(Operator::BitUshr),
            "bit-count" => Some(Operator::BitCount),
            "double" | "float" => Some(Operator::ToFloat),
            "long" | "int" => Some(Operator::ToInt),
            "<" => Some(Operator::Lt),
            ">" => Some(Operator::Gt),
            "=" => Some(Operator::Eq),
            "<=" => Some(Operator::Le),
            ">=" => Some(Operator::Ge),
            "!=" => Some(Operator::Ne),
            "list" => Some(Operator::ListNew),
            "concat" => Some(Operator::ListConcat),
            "cons" => Some(Operator::ListCons),
            // Polymorphic collection operations
            "count" => Some(Operator::Count),
            "first" | "head" | "car" => Some(Operator::First),
            "rest" | "tail" | "cdr" => Some(Operator::Rest),
            "seq" => Some(Operator::Seq),
            "get" => Some(Operator::Get),
            "nth" => Some(Operator::Nth),
            "conj" => Some(Operator::Conj),
            "assoc" => Some(Operator::Assoc),
            "contains?" => Some(Operator::ContainsQ),
            "empty?" => Some(Operator::EmptyQ),
            // Type predicates
            "symbol?" => Some(Operator::IsSymbol),
            "keyword?" => Some(Operator::IsKeyword),
            "string?" => Some(Operator::IsString),
            "list?" => Some(Operator::IsList),
            "nil?" => Some(Operator::IsNil),
            "number?" => Some(Operator::IsNumber),
            "int?" => Some(Operator::IsInt),
            "float?" => Some(Operator::IsFloat),
            "char?" => Some(Operator::IsChar),
            "bool?" => Some(Operator::IsBool),
            "fn?" => Some(Operator::IsFn),
            "map?" => Some(Operator::IsMap),
            "vector?" => Some(Operator::IsVector),
            "set?" => Some(Operator::IsSet),
            "reduced?" => Some(Operator::IsReduced),
            // I/O
            "println" => Some(Operator::Println),
            "type" => Some(Operator::TypeName),
            "nano-time" => Some(Operator::NanoTime),
            "str" => Some(Operator::Str),
            "char-at" => Some(Operator::CharAt),
            "char-int" => Some(Operator::CharInt),
            "int-char" => Some(Operator::IntChar),
            "null?" => Some(Operator::IsNull),
            "ptr+" => Some(Operator::PtrAdd),
            "native-decls" => Some(Operator::NativeDecls),
            "error" => Some(Operator::Error),
            "call-with-prompt" => Some(Operator::CallWithPrompt),
            "abort-to-prompt" => Some(Operator::AbortToPrompt),
            "unwind-protect" => Some(Operator::UnwindProtect),
            "gensym" => Some(Operator::Gensym),
            "spit" => Some(Operator::Spit),
            // require ns
            "require" => Some(Operator::Require),
            // Collection constructors (list/cons already matched above)
            "vec" => Some(Operator::VectorNew),
            "hash-map" => Some(Operator::MapNew),
            "hash-set" => Some(Operator::SetNew),
            // Map-only operations
            "dissoc" => Some(Operator::MapDissoc),
            "keys" => Some(Operator::MapKeys),
            "vals" => Some(Operator::MapVals),
            "merge" => Some(Operator::MapMerge),
            "atom" => Some(Operator::AtomNew),
            "deref" => Some(Operator::AtomDeref),
            "reset!" => Some(Operator::AtomReset),
            // Set-only operations
            "disj" => Some(Operator::SetRemove),
            "union" => Some(Operator::SetUnion),
            "intersection" => Some(Operator::SetIntersection),
            "difference" => Some(Operator::SetDifference),
            _ => None,
        }
    }


    pub(crate) fn numeric_flavor(arg_types: &[Type]) -> Type {
        let known: Vec<&Type> = arg_types.iter()
            .filter(|t| !matches!(t, Type::Bottom))
            .collect();
        if known.is_empty() {
            // Every operand is ⊥ — this like is is F(⊥) of a recursive body, not
            // an integer | Float add, we need to return Bottom to let type_inference converge on this type in Kleen iteration
            Type::Bottom
        } else if known.iter().any(|t| matches!(t, Type::Float)) {
            Type::Float
        } else if known.iter().all(|t| matches!(t, Type::Int)) {
            Type::Int
        } else {
            Type::Numeric
        }
    }

    pub(crate) fn result_type(&self, arg_types: &[Type]) -> Type { 
        use Operator::*;
        // The type of a NOT-FOUND default.
        //
        // NOTE the spelling: a `nil` LITERAL is typed `List(Bottom)`, not
        // `Nil` — the lattice identifies an uninhabitable list with nil
        // (`test_empty_list_is_nil_…`) — so `(nth xs i nil)` derives
        // `(T | List<Bottom>)` where §3.1 says `(? T)`. That is cosmetic:
        // `narrow_truthy` treats a `List(Bottom)` member as nil-shaped and
        // discharges it exactly like `Nil` (`narrow_truthy_discharges_nil_…`
        // asserts this), and neither spelling is concrete. Deliberately NOT
        // papered over here — phase 2 disentangles `nil` from `'()` and fixes
        // `Constant::Nil::ty()` at the source, which fixes every spelling of
        // it at once.
        if *self == Truthy {
            return match arg_types.first() {
                Some(c @ Type::BoolConst(_)) => c.clone(),
                Some(Type::Nil) => Type::BoolConst(false),
                _ => Type::Bool,
            };
        }
        let widened: Vec<Type> = arg_types.iter().map(Type::widen_consts).collect();
        let arg_types = widened.as_slice();
        let arg = |i: usize| arg_types.get(i);
        let arg_or_any = |i: usize| arg_types.get(i).unwrap_or(&Type::Any);
        let default_ty = |i: usize| arg_types.get(i).cloned();
        match self {
            Add | Sub | Mul | Div | Mod => Operator::numeric_flavor(arg_types),
            BitAnd | BitOr | BitXor | BitNot | BitShl | BitShr | BitUshr | BitCount => Type::Int,
            ToFloat => Type::Float,
            ToInt => Type::Int,
            Lt | Gt | Eq | Le | Ge | Ne => Type::Bool,
            Or => Type::Bool,
            Not => {
                    if matches!(arg_types.first(), Some(Type::Bool)) {
                        Type::Bool
                    } else {
                        Type::Any
                    }
            },
            // PROJECT — `ListHead`/`VectorGet` are the monomorphic list/vector
            ListHead => arg(0).and_then(Type::elem).cloned().unwrap_or(Type::Any),

            // PROJECT — `first` ITERATES, so a Map yields an entry, not a value.
            // The element type is honest: an empty collection traps rather
            // than answering nil (§3.1). The defaulted `(first xs d)` never
            // reaches here — IrBuilder desugars it (see `defaulted_arity`),
            // so the `T ⊔ typeof(d)` rule falls out of the phi instead.
            First => arg(0).and_then(Type::seq_elem).unwrap_or(Type::Any),

            // PROJECT — `get`/`nth` INDEX.
            //
            // `get` is PARTIAL: a missing key yields nil (runtime_poly_get
            // returns a fresh nil rather than trapping), so its result is
            // `(? V)` — `get` is a QUERY (§2), so a miss is a normal outcome
            // it reports in the value dimension. Without the Nil
            // join a miss lands in a dest typed `Int` and the checked unbox
            // fires — `(get-in {:a 1} [:x])` failed with "type assertion
            // failed — value has tag 4, expected tag 0".
            Get => {
                let v = match arg(0) {
                    Some(Type::Map(_, v_ty)) => (**v_ty).clone(),
                    Some(coll) => coll.elem().cloned().unwrap_or(Type::Any),
                    None => Type::Any,
                };
                // With a default the `Nil` is not automatic — `(get m k 0)`
                // is `Int`, and only `(get m k nil)` is `(? V)`.
                match default_ty(2) {
                    Some(d) => v.join(&d),
                    None => Type::Nil.join(&v),
                }
            }
            // `nth` is partial too, and says the element type ANYWAY — but
            // it is no longer a lie: an out-of-range index traps
            // (`runtime_poly_nth`), so partiality lives in the divergence
            // dimension and `T` is the type of every value this can return.
            // §3.1. Until 2026-08-22 this arm was the confessed lie of the
            // library, kept because `(? T)` measured as a hard regression
            // (a 1M index loop went 127 ms → STACK OVERFLOW); trapping keeps
            // the speed and drops the lie. `(nth xs i d)` is `T ⊔ typeof(d)`.
            Nth => {
                let v = match arg(0) {
                    Some(Type::Map(_, v_ty)) => (**v_ty).clone(),
                    Some(coll) => coll.elem().cloned().unwrap_or(Type::Any),
                    None => Type::Any,
                };
                match default_ty(2) {
                    Some(d) => v.join(&d),
                    None => v,
                }
            }
            // REST — PRESERVES the container (and a not-yet-derived one stays
            // not-yet-derived, same rule as `with_elem`).
            Rest =>
                arg(0).filter(|t| t.elem().is_some() || t.map_key().is_some()
                    || matches!(t, Type::Bottom))
                    .cloned().unwrap_or(Type::Any),
            // SEQ — TOTAL, so a plain `List(T)`. It answers the empty seq on
            // an empty collection, never nil, and `empty?` is the question.
            //
            // This being CONCRETE is the whole point: a seq is what every
            // walk's entry point hands its helper, and a non-concrete
            // argument stops the callee monomorphizing — one `(? T)` here
            // boxes every element the walk touches.
            Seq => arg(0).and_then(Type::seq_elem).map(Type::list)
                .unwrap_or(Type::Any),

            // PRESERVE — removal cannot introduce a new element type.
            MapDissoc => arg(0).filter(|t| matches!(t, Type::Map(..)))
                .cloned().unwrap_or(Type::map_of_any()),
            SetRemove | SetDifference => arg(0).filter(|t| matches!(t, Type::Set(..)))
                .cloned().unwrap_or(Type::set_of_any()),
            MapMerge =>  match (arg(0), arg(1)) {
                    (Some(Type::Map(k1, v1)), Some(Type::Map(k2, v2))) =>
                        Type::map(k1.join(k2), v1.join(v2)),
                    _ => Type::map_of_any(),
            },
            // WIDEN — note `cons`'s container is arg 1; every other op's is arg 0.
            ListCons => match arg(1) {
                Some(c @ (Type::List(_) | Type::Nil | Type::Bottom)) => c.with_elem(arg_or_any(0)),
                _ => Type::Any,
            },

            // WIDEN, Map explicit 
            Conj | ConjOwned => match arg(0) {
                Some(Type::Map(..)) => Type::map_of_any(),
                Some(coll) => coll.with_elem(arg_or_any(1)),
                None => Type::Any,
            },
            // WIDEN, Map explicit — `(assoc m k v)` widens both parameters from
            // SEPARATE args. 
            Assoc => match arg(0) {
                Some(Type::Map(k_ty, v_ty)) =>
                    Type::map(k_ty.join(arg_or_any(1)), v_ty.join(arg_or_any(2))),
                Some(vec @ Type::Vector(..)) => vec.with_elem(arg_or_any(2)),
                Some(Type::Bottom) => Type::Bottom,
                _ => Type::Any,
            },

            // n-ARY constructors. 
            ListNew => Type::list(Type::join_all(arg_types.iter())),
            VectorNew => Type::vector(Type::join_all(arg_types.iter())),
            SetNew => Type::set(Type::join_all(arg_types.iter())),
            // concat/union take COLLECTIONS, so they fold their args' elements
            // rather than the args themselves. Erased inputs fold to `Any`, 
            ListConcat if arg_types.iter().all(|t| matches!(t, Type::List(_) | Type::Vector(_) | Type::Nil | Type::Bottom)) =>
                Type::list(Type::join_all(arg_types.iter().filter_map(Type::elem))),
            ListConcat => Type::Any,
            SetUnion | SetIntersection => Type::set(Type::join_all(arg_types.iter().filter_map(Type::elem))),
            MapNew => Type::map_type_from_elems(arg_types),
            MapKeys => arg(0).and_then(Type::map_key).cloned().map(Type::list)
                .unwrap_or(Type::list_of_any()),
            MapVals => arg(0).and_then(Type::map_value).cloned().map(Type::list)
                .unwrap_or(Type::list_of_any()),

            // A fresh cell is dynamic whatever it is created with.
            AtomNew => Type::atom_of_any(),
            AtomDeref => match arg(0) {
                Some(Type::Atom(elem)) => (**elem).clone(),
                _ => Type::Any,
            },
            // The stored value comes back. An Int stored into a Float cell
            // was widened on the way in.
            AtomReset => match (arg(0), arg_or_any(1)) {
                (Some(Type::Atom(elem)), Type::Int) if **elem == Type::Float => Type::Float,
                (_, stored) => stored.clone(),
            },

            Count => Type::Int, 
            EmptyQ | ContainsQ => Type::Bool,
            IsSymbol | IsKeyword | IsString | IsList | IsNil | IsNumber | IsInt
            | IsFloat | IsChar | IsBool | IsFn | IsMap | IsVector | IsSet =>
                arg(0).and_then(|ty| self.static_type_pred(ty)).map_or(Type::Bool, Type::BoolConst),
            // A value that cannot be a record is not a Reduced. Which record
            // a record is, is decided where the type table is at hand
            // (`AbstractInterpreter::method_result_type`).
            IsReduced => match arg(0).and_then(Type::possible_tags) {
                Some(tags) if !tags.contains(&RuntimeTag::Record) => Type::BoolConst(false),
                _ => Type::Bool,
            },
            Println => Type::Any, // returns nil
            // A keyword. There is no `Type::Keyword` — keywords are `Any`
            // everywhere (`Constant::Keyword::ty()` says so too).
            TypeName => Type::Any,
            NanoTime => Type::Int,
            Str => Type::String,
            // `Char`, not `(? Char)`: the bare arity is an ACCESS and traps
            // past the end (§3.1). core.tlsp uses it both ways and now SAYS
            // which — `(char-at s i)` where a char must be there, and
            // `(char-at s i nil)`, which is `(? Char)` by the same one rule
            // every default follows, where the question is whether one is.
            CharAt => match default_ty(2) {
                Some(d) => Type::Char.join(&d),
                None => Type::Char,
            },
            CharInt => Type::Int,
            IntChar => Type::Char,
            IsNull => Type::Bool,
            Truthy => Type::Bool,
            PtrAdd => Type::CPtr(None),
            NativeDecls | Spit | Gensym => Type::Any,
            Error | AbortToPrompt => Type::Bottom,
            CallWithPrompt | UnwindProtect => Type::Any,
            Require => Type::Any, // returns nil
            RecordGetDyn => Type::Any, // unknown field of an unknown record
        }
    }

    pub(crate) fn dest_rep(&self, ty: &Type) -> Rep { 
        use Operator::*;
        match self {
            // -> *mut LispValLayout
            Count | First | Rest | Seq | Get | Nth | Conj | ConjOwned | ContainsQ
            | ListHead | RecordGetDyn | CharAt | TypeName
            | AtomNew | AtomDeref | AtomReset
            | CallWithPrompt | UnwindProtect => Rep::Boxed,
            // everything else: rep follows the type
            _ => Rep::canonical(ty),
        }
    }

    //compute result type of primitive operation
    pub(crate) fn result_type_rep(&self, arg_types: &[Type]) -> TypeRep {
        let ty = self.result_type(arg_types);
        let rep = self.dest_rep(&ty);

        TypeRep { ty, rep }

    }
}


/// A value with type annotation and representation.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedValue {
    pub id: SsaId,
    pub ty: TypeRep,
}

impl TypedValue {
    /// A value in its type's canonical representation.
    pub fn new(id: SsaId, ty: Type) -> TypedValue {
        Self{ id, ty: ty.into() }
    }

    pub fn ty(&self) -> &Type {
        &self.ty.ty
    }

    pub fn rep(&self) -> Rep {
        self.ty.rep
    }

    /// A value of the given type in the boxed representation
    /// (*mut LispValLayout), regardless of the type's canonical rep.
    pub fn boxed(id: SsaId, ty: Type) -> TypedValue {
        Self { id, ty: TypeRep::boxed(ty) }
    }

    pub fn with_rep(id: SsaId, ty: TypeRep) -> TypedValue {
        Self { id, ty }
    }
}

impl fmt::Display for TypedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only the non-canonical states are interesting: `%3: Int^boxed`.
        // `TypeRep`'s own Display always prints the rep — that is the honest
        // rendering of the pair — but in an IR dump marking every `Any` and
        // every collection `^boxed` buries the one case a reader is looking for.
        if self.rep() == Rep::canonical(self.ty()) {
            write!(f, "{}: {}", self.id, self.ty.ty)
        } else {
            write!(f, "{}: {}", self.id, self.ty)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Int(i64),
    Float(f64),
    Char(char),
    Bool(bool),
    String(String),
    Symbol(String),
    Keyword(String),
    Unit, 
    Nil,
    /// `NULL` — the null C pointer, a TAG_PTR box holding address 0. A
    /// constant of the language (like `nil`), not something a header has to
    /// hand out: `((void*)0)` lives in system headers no import reads.
    NullPtr,
    /// `()` — the empty list, DISTINCT from nil since phase 2
    /// (partial-operations-and-optional-types.md §3.2). Lowers to the
    /// immortal `runtime_empty_list` singleton rather than `box_nil`, which
    /// reverses the early call recorded in CLAUDE.md ("quoted empty list:
    /// `'()` was creating a list containing nil instead of nil itself").
    EmptyList
}

impl Constant {
    pub fn ty(&self) -> Type {
        match self {
            Constant::Int(_) => Type::Int,
            Constant::Bool(_) => Type::Bool,
            Constant::String(_) => Type::String,
            Constant::Unit => Type::Any, 
            // The nil LITERAL is nil — it stopped being `List(Bottom)` when
            // phase 2 gave `'()` its own constant. This is what makes
            // `(first xs nil)` derive `(? T)` rather than `(T | List<Bottom>)`.
            Constant::Nil => Type::Nil, 
            Constant::NullPtr => Type::CPtr(None),
            // An uninhabitable list — which is exactly what `()` is, and the
            // same type a nil literal carries while the two are identified.
            Constant::EmptyList => Type::list(Type::Bottom),
            Constant::Symbol(_) => Type::Any,
            Constant::Keyword(_) => Type::Any,
            Constant::Float(_) => Type::Float,
            Constant::Char(_) => Type::Char,
        }
    }
}

#[cfg(test)]
mod ir_types_tests {
    use crate::ir::compilation_state::SpecKey;

use super::*;

    // --- Type::Record lattice arms (Phase R1 commit 1) --------------------

    fn rec(tid: u32) -> Type {
        Type::Record { tid: TypeId(tid), sum: None }
    }

    #[test]
    fn record_lattice_is_nominal_and_final() {
        // Reflexive; subtype of Any; NEVER of another record.
        assert!(rec(0).is_subtype_of(&rec(0)));
        assert!(rec(0).is_subtype_of(&Type::Any));
        assert!(!rec(0).is_subtype_of(&rec(1)), "records are final — no record-to-record subtyping");
        assert!(!rec(0).is_subtype_of(&Type::Int));
        assert!(Type::Bottom.is_subtype_of(&rec(0)));
    }

    #[test]
    fn record_join_behaves_like_any_concrete_pair() {
        assert_eq!(rec(3).join(&rec(3)), rec(3));
        // Distinct records (no shared sum) union like mixed concrete types.
        assert_eq!(rec(0).join(&rec(1)), Type::Union(vec![rec(0), rec(1)]));
        assert_eq!(rec(0).join(&Type::Any), Type::Any);
        assert_eq!(rec(0).join(&Type::Bottom), rec(0));
    }

    #[test]
    fn record_meet_narrows_from_any_and_rejects_cross_type() {
        assert_eq!(Type::Any.meet(&rec(2)), rec(2));
        assert_eq!(rec(2).meet(&rec(2)), rec(2));
        assert_eq!(rec(0).meet(&rec(1)), Type::Bottom, "distinct nominal types cannot meet");
        assert_eq!(rec(0).meet(&Type::Int), Type::Bottom);
        assert!(rec(0).contradicts(&rec(1)));
    }

    #[test]
    fn record_is_concrete_boxed_and_rc_managed() {
        assert!(rec(0).is_concrete(), "Record must key specializations");
        assert_eq!(rec(0).sanitize_abstract(), rec(0));
        assert_eq!(Rep::canonical(&rec(0)), Rep::Boxed, "records are heap LispVals");
        assert!(rec(0).needs_rc(Rep::Boxed));
        assert!(rec(0).cap_depth() == rec(0), "an id is not a level of nesting");
    }

    // --- Type::SumT lattice arms (Phase S commit 1) -----------------------

    fn variant(tid: u32, sum: u32) -> Type {
        Type::Record { tid: TypeId(tid), sum: Some(TypeId(sum)) }
    }
    fn sum_t(tid: u32) -> Type { Type::SumT(TypeId(tid)) }

    #[test]
    fn variant_is_a_subtype_of_its_own_sum_only() {
        assert!(variant(1, 0).is_subtype_of(&sum_t(0)));
        assert!(!variant(1, 0).is_subtype_of(&sum_t(9)), "wrong sum");
        assert!(!rec(1).is_subtype_of(&sum_t(0)), "a plain deftype record belongs to no sum");
        assert!(!sum_t(0).is_subtype_of(&variant(1, 0)), "the sum is wider than any variant");
        assert!(sum_t(0).is_subtype_of(&sum_t(0)));
        assert!(sum_t(0).is_subtype_of(&Type::Any));
        assert!(Type::Bottom.is_subtype_of(&sum_t(0)));
    }

    #[test]
    fn sibling_variants_join_to_their_sum_not_a_union() {
        // The closed-nominal-union rule (§11.1): the phi after
        // `(if c (Circle. r) (Rect. w h))` keeps a type `match` can be
        // exhaustive over, instead of collapsing into an anonymous Union.
        assert_eq!(variant(1, 0).join(&variant(2, 0)), sum_t(0));
        // A sum absorbs its own variants…
        assert_eq!(sum_t(0).join(&variant(1, 0)), sum_t(0));
        assert_eq!(variant(1, 0).join(&sum_t(0)), sum_t(0));
        // …but variants of DIFFERENT sums, or a variant and a sumless
        // record, union like any concrete pair.
        assert_eq!(variant(1, 0).join(&variant(3, 2)),
            Type::Union(vec![variant(1, 0), variant(3, 2)]));
        assert_eq!(variant(1, 0).join(&rec(5)),
            Type::Union(vec![variant(1, 0), rec(5)]));
        assert_eq!(sum_t(0).join(&sum_t(2)), Type::Union(vec![sum_t(0), sum_t(2)]));
        assert_eq!(sum_t(0).join(&Type::Bottom), sum_t(0));
        assert_eq!(sum_t(0).join(&Type::Any), Type::Any);
    }

    #[test]
    fn match_arm_meet_narrows_a_sum_to_the_matched_variant() {
        // How a `match` arm types its field binds: SumT ∧ variant = variant.
        assert_eq!(sum_t(0).meet(&variant(1, 0)), variant(1, 0));
        assert_eq!(variant(1, 0).meet(&sum_t(0)), variant(1, 0));
        // Wrong sum / no sum / different sum: contradiction.
        assert_eq!(sum_t(0).meet(&variant(3, 2)), Type::Bottom);
        assert_eq!(sum_t(0).meet(&rec(5)), Type::Bottom);
        assert_eq!(sum_t(0).meet(&sum_t(2)), Type::Bottom);
        assert_eq!(sum_t(0).meet(&sum_t(0)), sum_t(0));
        assert_eq!(Type::Any.meet(&sum_t(0)), sum_t(0));
    }

    #[test]
    fn sum_t_is_concrete_boxed_and_rc_managed() {
        // Concrete on purpose: `(extend-type Shape …)`'s concreteness gate
        // must admit a sum, and a SumT names a fixed runtime shape (some
        // TAG_RECORD variant of a closed set).
        assert!(sum_t(0).is_concrete());
        assert_eq!(sum_t(0).sanitize_abstract(), sum_t(0));
        assert_eq!(Rep::canonical(&sum_t(0)), Rep::Boxed);
        assert!(sum_t(0).needs_rc(Rep::Boxed));
    }


    // --- Occurrence narrowing (SP1 commit 1) ------------------------------

    #[test]
    fn narrow_truthy_discharges_nil_from_unions() {
        // (? Int) = Union[Nil, Int] — the headline case.
        let nilable_int = Type::Union(vec![Type::Int, Type::Nil]);
        assert_eq!(nilable_int.narrow_truthy(), Type::Int);
        // (? (Seq T)) shape: protocol member survives, Nil goes.
        let p = Type::Protocol(TypeId(0), vec![Type::Int]);
        let nilable_seq = Type::Union(vec![Type::Nil, p.clone()]);
        assert_eq!(nilable_seq.narrow_truthy(), p);
        // `List(Bottom)` is NOT nil-shaped since phase 2 — it is the type of
        // `'()`, which is a list and is truthy, so truthy-narrowing must keep
        // it. Before phase 2 it was a second spelling of nil and was
        // discharged here.
        let empty_list = Type::list(Type::Bottom);
        let u = Type::Union(vec![Type::Int, empty_list.clone()]);
        assert_eq!(u.narrow_truthy(), Type::Union(vec![Type::Int, empty_list]));
        // Bool stays: false is falsy but true is not.
        let u = Type::Union(vec![Type::Bool, Type::Nil]);
        assert_eq!(u.narrow_truthy(), Type::Bool);
    }

    #[test]
    fn narrow_truthy_leaves_unnarrowable_types_alone() {
        assert_eq!(Type::Any.narrow_truthy(), Type::Any);
        assert_eq!(Type::list(Type::Int).narrow_truthy(), Type::list(Type::Int));
        // Unreachable-branch shapes keep their type — never fabricate Bottom.
        assert_eq!(Type::Nil.narrow_truthy(), Type::Nil);
        // `Nil | List(Bottom)` is nil-or-the-empty-list; only the Nil is
        // discharged, and the empty list survives because it is truthy.
        let u = Type::Union(vec![Type::Nil, Type::list(Type::Bottom)]);
        assert_eq!(u.narrow_truthy(), Type::list(Type::Bottom));
    }

    #[test]
    fn narrow_falsy_knows_the_value_is_nil_or_false() {
        // A list has NO falsy inhabitant since phase 2 — `()` is truthy and
        // nil is not a list — so the falsy branch is unreachable and the type
        // is kept as-is, the same rule Int and records already followed.
        assert_eq!(Type::list(Type::Int).narrow_falsy(), Type::list(Type::Int));
        assert_eq!(Type::Nil.narrow_falsy(), Type::Nil);
        assert_eq!(Type::Bool.narrow_falsy(), Type::Bool);
        // Union keeps only falsy-capable parts.
        let nilable_int = Type::Union(vec![Type::Int, Type::Nil]);
        assert_eq!(nilable_int.narrow_falsy(), Type::Nil);
        let u = Type::Union(vec![Type::Bool, Type::Nil]);
        assert_eq!(u.narrow_falsy(), Type::Union(vec![Type::Bool, Type::Nil]));
        // No falsy inhabitant → unreachable branch → type kept as-is.
        assert_eq!(Type::Int.narrow_falsy(), Type::Int);
        let rec_t = rec(0);
        assert_eq!(rec_t.narrow_falsy(), rec_t);
        // Any stays Any (deliberate: no union fabrication for untyped code).
        assert_eq!(Type::Any.narrow_falsy(), Type::Any);
    }

    #[test]
    fn protocol_type_is_an_abstract_constraint() {
        let p = Type::Protocol(TypeId(0), vec![]);
        // Never keys a clone; scrubbed before rep assignment, like Numeric.
        assert!(!p.is_concrete());
        assert_eq!(p.sanitize_abstract(), Type::Any);
        // Meeting a concrete type narrows OPTIMISTICALLY to it — the
        // implements-check is inference-side (§9.4).
        let point = Type::Record { tid: TypeId(1), sum: None };
        assert_eq!(p.meet(&point), point);
        assert_eq!(Type::Any.meet(&p), p);
        // Two different protocols cannot meet (no intersection types).
        assert_eq!(p.meet(&Type::Protocol(TypeId(2), vec![])), Type::Bottom);
        assert_eq!(p.meet(&p), p);
    }

    #[test]
    fn record_display_without_the_def_table_is_the_opaque_form() {
        assert_eq!(rec(7).to_string(), "#<record:7>");
    }

    // --- Type::CPtr lattice arms (FFI Milestone B, step 10) ---------------

    fn cptr() -> Type { Type::CPtr(None) }
    fn cptr_to(tid: u32) -> Type { Type::CPtr(Some(TypeId(tid))) }

    #[test]
    fn cptr_is_concrete_boxed_and_rc_managed() {
        assert!(cptr().is_concrete(), "a handle must key specializations — Any would not");
        assert_eq!(cptr().sanitize_abstract(), cptr());
        assert_eq!(Rep::canonical(&cptr()), Rep::Boxed);
        assert!(cptr().needs_rc(Rep::Boxed));
        assert_eq!(cptr().cap_depth(), cptr());
    }

    #[test]
    fn cptr_meets_only_itself() {
        // `(free 42)` against `[p@Ptr]`: this pair is Bottom, so it is a
        // COMPILE error — from `meet`'s fallthrough, not from a CPtr arm.
        assert_eq!(Type::Int.meet(&cptr()), Type::Bottom);
        assert!(Type::Int.contradicts(&cptr()));
        assert_eq!(cptr().meet(&Type::Nil), Type::Bottom);
        assert_eq!(Type::Any.meet(&cptr()), cptr());
        assert_eq!(cptr().meet(&cptr()), cptr());
        // Nominal identity by the same fallthrough: a Point* is not a
        // sqlite3*. A void* IS compatible both ways, as in C: it narrows to
        // the declared struct pointer.
        assert_eq!(cptr_to(1).meet(&cptr_to(2)), Type::Bottom);
        assert_eq!(cptr().meet(&cptr_to(1)), cptr_to(1));
        assert_eq!(cptr_to(1).meet(&cptr()), cptr_to(1));
        assert_eq!(cptr_to(1).meet(&cptr_to(1)), cptr_to(1));
        assert!(cptr_to(1).is_subtype_of(&cptr()));
        assert!(!cptr().is_subtype_of(&cptr_to(1)));
    }

    #[test]
    fn cptr_joins_like_any_concrete_pair() {
        assert_eq!(cptr().join(&cptr()), cptr());
        assert_eq!(cptr_to(1).join(&cptr_to(2)), cptr());
        assert_eq!(cptr_to(1).join(&cptr()), cptr());
        assert_eq!(cptr().join(&Type::Int), Type::Union(vec![Type::Int, cptr()]));
        assert_eq!(cptr().join(&Type::Any), Type::Any);
        assert_eq!(cptr().join(&Type::Bottom), cptr());
        // A handle still sorts against other members — the Ord arms' consumer.
        assert_eq!(cptr_to(1).join(&Type::Int), Type::Union(vec![Type::Int, cptr_to(1)]));
    }

    #[test]
    fn a_proved_bool_sits_below_bool_and_never_enters_a_union_or_container() {
        let (t, f) = (Type::BoolConst(true), Type::BoolConst(false));
        assert_eq!(t.join(&t), t);
        assert_eq!(t.join(&f), Type::Bool);
        assert_eq!(t.join(&Type::Bool), Type::Bool);
        assert_eq!(Type::Bottom.join(&f), f);
        assert_eq!(t.join(&Type::Nil), Type::Union(vec![Type::Bool, Type::Nil]));
        assert_eq!(Type::Int.join(&f), Type::Union(vec![Type::Int, Type::Bool]));
        assert_eq!(t.join(&Type::Any), Type::Any);
        assert!(t.is_subtype_of(&Type::Bool) && t.is_subtype_of(&Type::Any));
        assert!(!Type::Bool.is_subtype_of(&t) && !t.is_subtype_of(&f));
        assert_eq!(t.meet(&Type::Bool), t);
        assert_eq!(t.meet(&f), Type::Bottom);
        assert_eq!(t.sanitize_abstract(), Type::Bool);
        assert_eq!(Type::List(Box::new(f.clone())).widen_consts(), Type::list(Type::Bool));
        assert!(t.is_concrete());
        assert_eq!(Rep::canonical(&t), Rep::Native);
    }

    #[test]
    fn predicates_and_truthiness_answer_a_proved_bool_when_the_type_decides() {
        assert_eq!(Operator::IsFn.result_type(&[Type::Int]), Type::BoolConst(false));
        assert_eq!(Operator::IsInt.result_type(&[Type::Int]), Type::BoolConst(true));
        assert_eq!(Operator::IsInt.result_type(&[Type::Any]), Type::Bool);
        assert_eq!(Operator::IsBool.result_type(&[Type::BoolConst(true)]), Type::BoolConst(true));
        assert_eq!(Operator::Truthy.result_type(&[Type::BoolConst(false)]), Type::BoolConst(false));
        assert_eq!(Operator::Truthy.result_type(&[Type::Nil]), Type::BoolConst(false));
        assert_eq!(Operator::Truthy.result_type(&[Type::Bool]), Type::Bool);
        assert_eq!(Operator::Truthy.result_type(&[Type::Int]), Type::Bool);
        assert_eq!(Operator::Eq.result_type(&[Type::BoolConst(true), Type::BoolConst(true)]), Type::Bool);
        assert_eq!(Operator::ListCons.result_type(&[Type::BoolConst(true), Type::list(Type::Bottom)]),
            Type::list(Type::Bool));
    }

    #[test]
    fn a_type_predicate_is_decided_only_when_every_inhabitant_agrees() {
        let nilable_int = Type::Union(vec![Type::Int, Type::Nil]);
        for (op, ty, want) in [
            (Operator::IsInt, Type::Int, Some(true)),
            (Operator::IsFn, Type::Int, Some(false)),
            (Operator::IsFn, Type::Function { params: vec![], return_type: Box::new(Type::Any) }, Some(true)),
            (Operator::IsMap, Type::String, Some(false)),
            (Operator::IsNumber, Type::Numeric, Some(true)),
            (Operator::IsInt, Type::Numeric, None),
            (Operator::IsString, Type::Numeric, Some(false)),
            (Operator::IsNil, Type::Nil, Some(true)),
            (Operator::IsNil, Type::list(Type::Int), None),
            (Operator::IsList, Type::list(Type::Int), None),
            (Operator::IsVector, Type::list(Type::Int), Some(false)),
            (Operator::IsNil, nilable_int.clone(), None),
            (Operator::IsString, nilable_int.clone(), Some(false)),
            (Operator::IsInt, Type::Union(vec![Type::Int, Type::Any]), None),
            (Operator::IsInt, Type::Any, None),
            (Operator::IsInt, Type::Bottom, None),
            (Operator::IsKeyword, Type::String, Some(false)),
            (Operator::Add, Type::Int, None),
        ] {
            assert_eq!(op.static_type_pred(&ty), want, "{op:?} on {ty}");
        }
    }

    #[test]
    fn cptr_is_a_subtype_of_itself_and_any_only() {
        assert!(cptr().is_subtype_of(&cptr()));
        assert!(cptr().is_subtype_of(&Type::Any));
        assert!(!cptr().is_subtype_of(&Type::Int));
        // A Point* is a void*; a void* is not a Point*.
        assert!(cptr_to(1).is_subtype_of(&cptr()));
        assert!(!cptr().is_subtype_of(&cptr_to(1)));
        assert!(Type::Bottom.is_subtype_of(&cptr()));
    }

    #[test]
    fn cptr_has_a_falsy_inhabitant_but_is_not_nil() {
        // NULL is to Ptr what false is to Bool: falsy, not nil. Both branches
        // of `(if p …)` keep the type — there is no "non-null Ptr" to narrow to.
        assert!(!cptr().is_nil_shaped());
        assert_eq!(cptr().narrow_truthy(), cptr());
        assert_eq!(cptr().narrow_falsy(), cptr());
        assert_eq!(Type::Union(vec![Type::Nil, cptr()]).narrow_truthy(), cptr());
        // The falsy side keeps the pointer (it may be NULL) and drops Int.
        assert_eq!(Type::Union(vec![Type::Int, cptr()]).narrow_falsy(), cptr());
        assert_eq!(Type::Union(vec![Type::Nil, cptr()]).narrow_falsy(),
            Type::Union(vec![Type::Nil, cptr()]));
    }

    #[test]
    fn cptr_display_is_the_bare_name_or_the_opaque_id() {
        assert_eq!(cptr().to_string(), "CPtr");
        assert_eq!(cptr_to(7).to_string(), "CPtr<#7>");
    }

    #[test]
    fn test_type_join(){
        use Type::*;

        // Same type joins with itself
        assert_eq!(Int, Int.join(&Int));
        assert_eq!(String, String.join(&String));

        // Bottom is identity for join
        assert_eq!(String, String.join(&Bottom));
        assert_eq!(String, Bottom.join(&String));

        // Any always dominates
        assert_eq!(Any, Any.join(&Type::vector_of_any()));

        // Joins of distinct concrete types keep their members as a Union
        // (sorted by the Ord order); the REP of such a value is Boxed —
        // decided at the phi/return site, not by the lattice.
        let list = Type::list_of_any();
        assert_eq!(Union(vec![String, list.clone()]), list.join(&String));
        assert_eq!(Union(vec![String, list.clone()]), String.join(&list));
        assert_eq!(Union(vec![Bool, String]), Bool.join(&String));
        assert_eq!(Union(vec![Int, list.clone()]), Int.join(&list));
        assert_eq!(Union(vec![Int, Bool]), Int.join(&Bool));
        assert_eq!(Union(vec![Int, Bool]), Bool.join(&Int));
        assert_eq!(Union(vec![Int, String, list.clone()]),
            Union(vec![String, list.clone()]).join(&Int));
        assert_eq!(Union(vec![Int, String, list.clone()]),
            Int.join(&Union(vec![String, list.clone()])));

        // Collections join elementwise; with erased elements this is identity.
        assert_eq!(list, list.join(&list));

        // A union member that is the boxed-unknown absorbs the whole union.
        assert_eq!(Any, Any.join(&Type::vector_of_any()));
        assert_eq!(Any, Bool.join(&Any));
        assert_eq!(Any, Int.join(&Any));

        // Any dominates union
        assert_eq!(Any, Union(vec![String, list]).join(&Any));
    }

    #[test]
    pub fn test_is_subtype_of() {
        use Type::*;
        let list = Type::list_of_any();
        let vector = Type::vector_of_any();
        // everythign is a subtype of Any
        assert!(Int.is_subtype_of(&Any));
        assert!(String.is_subtype_of(&Any));
        assert!(list.is_subtype_of(&Any));
        assert!(Union(vec![Int, String]).is_subtype_of(&Any));
        assert!(Union(vec![Int, String, Union(vec![Bool, vector.clone()])]).is_subtype_of(&Any));

        // Bottom is a suptype of very type
        assert!(Bottom.is_subtype_of(&vector));
        assert!(Bottom.is_subtype_of(&list));
        assert!(Bottom.is_subtype_of(&Union(vec![Int, String])));
        assert!(Bottom.is_subtype_of(&Union(vec![Int, String, Union(vec![Bool, vector.clone()])])));


        // Most types are not subtypes of each other
        assert!(!Int.is_subtype_of(&String));
        assert!(!Bool.is_subtype_of(&vector));
        assert!(!list.is_subtype_of(&vector));
        assert!(!Union(vec![Int]).is_subtype_of(&vector));

        // same types are subtypes
        assert!(String.is_subtype_of(&String));
        assert!(Union(vec![Int, String, Union(vec![Bool, vector.clone()])])
            .is_subtype_of(&Union(vec![Int, String, Union(vec![Bool, vector.clone()])])));

        // Collections are covariant in their element (sound: immutable).
        assert!(Type::list(Int).is_subtype_of(&Type::list(Any)));
        assert!(!Type::list(Any).is_subtype_of(&Type::list(Int)));
        assert!(!Type::list(Int).is_subtype_of(&Type::vector(Int)));
        assert!(Type::map(Int, Int).is_subtype_of(&Type::map(Any, Any)));

        // concrete types are subtypes of Box
        assert!(Int.is_subtype_of(&Any));
        assert!(String.is_subtype_of(&Any));
        assert!(Bool.is_subtype_of(&Any));
        assert!(list.is_subtype_of(&Any));
        assert!(vector.is_subtype_of(&Any));
        assert!(Int.is_subtype_of(&Any));


        // Functions are contravariant in arguments covariant in return types 

        // This is true, because both is true
        //  - all params of f1 (left) are super types of f2 (right) - contravariant
        //  - return_type of f1 (left) is a subtype of f2 return_type - covariant
        // This makes sense because you can use f1 everywhere you could use f2, since
        //  - it's input params are "more general" (super type) than f2 (here Any vs say Int) 
        //  meaning each f2 call site must type check ( you can pass Int where Any is required )
        //  - the f1 return_type is more concrete (subtype) than f2, meaning it can be used as a result in f2 callsite
        //  you can assing result_type: Int where Any was required 
        assert!(Function { 
            params: vec![Any, Any, Any], 
            return_type: Box::new(Int) 
        }.is_subtype_of(&Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Any) 
        }));

        // The opposite relation ship is not true
        assert!(!Function { params: vec![Int, String, list.clone()], return_type: Box::new(Any) }
        .is_subtype_of(&Function {
            params: vec![Any, Any, Any],
            return_type: Box::new(Int)
        }));

        // same if some (all) of the types match exactly
        assert!(Function { 
            params: vec![Any, String, list.clone()],
            return_type: Box::new(Int) 
        }.is_subtype_of(&Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Any) 
        }));

        // exact match is a subtype
        assert!(Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Int) 
        }.is_subtype_of(&Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Int) 
        }));

        // And of course it's false if  param count mismatch
        assert!(!Function { params: vec![Int, String, list.clone()], return_type: Box::new(Any) }
        .is_subtype_of(&Function {
            params: vec![Int],
            return_type: Box::new(Int)
        }));

        // or if param types don't match
        assert!(!Function { params: vec![Int, list.clone(), list.clone()], return_type: Box::new(Any) }
        .is_subtype_of(&Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Int) 
        }));

        // or if return_type doesn't check
        assert!(!Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(Int) 
        }.is_subtype_of(&Function { 
            params: vec![Int, String, list.clone()],
            return_type: Box::new(String) 
        }));

    }

    #[test]
    fn test_required_arg_types_arithmetic() {
        // Step 4: arithmetic constrains its args to Numeric (Int | Float), not Int.
        // The concrete rep is resolved later from the actual arg/annotation types.
        use Operator::*;
        for op in [Add, Sub, Mul, Div, Mod] {
            assert_eq!(op.required_arg_types(), vec![Type::Numeric, Type::Numeric],
                "{:?} should require two Numerics", op);
        }
    }

    #[test]
    fn test_required_arg_types_comparison() {
        // Step 4: ordering comparisons also constrain to Numeric.
        use Operator::*;
        for op in [Lt, Gt, Le, Ge] {
            assert_eq!(op.required_arg_types(), vec![Type::Numeric, Type::Numeric],
                "{:?} should require two Numerics", op);
        }
        // Eq/Ne stay fully polymorphic — they compare any two values.
        for op in [Eq, Ne] {
            assert_eq!(op.required_arg_types(), vec![Type::Any, Type::Any],
                "{:?} should require two Any vals", op);
        }

    }

    #[test]
    fn test_required_arg_types_logical() {
        use Operator::*;
        assert_eq!(Or.required_arg_types(), vec![Type::Bool, Type::Bool]);
        assert_eq!(Not.required_arg_types(), vec![Type::Bool]);
    }

    #[test]
    fn test_required_arg_types_list() {
        use Operator::*;
        assert_eq!(ListNew.required_arg_types(), vec![]);
        assert_eq!(ListCons.required_arg_types(), vec![Type::Any, Type::list_of_any()]);
        assert_eq!(ListHead.required_arg_types(), vec![Type::list_of_any()]);
    }

    #[test]
    fn test_required_arg_types_vector() {
        use Operator::*;
        assert_eq!(VectorNew.required_arg_types(), vec![]);
    }

    #[test]
    fn test_required_vs_result_consistency() {
        // Step 4: required_arg_types for arithmetic is now the abstract Numeric
        // constraint, so feeding those back in yields Numeric (not a concrete
        // rep — that's resolved downstream from real arg types). Comparisons and
        // logical ops still produce a concrete Bool.
        use Operator::*;
        for op in [Add, Sub, Mul, Div, Mod] {
            let required = op.required_arg_types();
            let result = op.result_type(&required);
            assert_eq!(result, Type::Numeric,
                "{:?} with its Numeric required args should return Numeric", op);
        }
        for op in [Lt, Gt, Le, Ge, Eq, Ne, Or] {
            let required = op.required_arg_types();
            let result = op.result_type(&required);
            assert_eq!(result, Type::Bool, "{:?} with required args should return Bool", op);
        }
    }

    #[test]
    fn test_arithmetic_result_type_promotion() {
        // The concrete result rep is driven by the *actual* arg types:
        //   all Int          -> Int   (all-Int programs are unchanged — the Step 4 invariant)
        //   any Float (rest numeric) -> Float  (numeric promotion)
        //   an abstract arg (Numeric/Any) -> Numeric  (rep not yet known)
        use Operator::*;
        for op in [Add, Sub, Mul, Div, Mod] {
            assert_eq!(op.result_type(&[Type::Int, Type::Int]), Type::Int,
                "{:?} [Int,Int] -> Int", op);
            assert_eq!(op.result_type(&[Type::Float, Type::Float]), Type::Float,
                "{:?} [Float,Float] -> Float", op);
            // Mixed Int/Float promotes to Float (both operand orders).
            assert_eq!(op.result_type(&[Type::Float, Type::Int]), Type::Float,
                "{:?} [Float,Int] -> Float", op);
            assert_eq!(op.result_type(&[Type::Int, Type::Float]), Type::Float,
                "{:?} [Int,Float] -> Float", op);
            // Still-abstract args keep the result abstract until resolution.
            assert_eq!(op.result_type(&[Type::Numeric, Type::Numeric]), Type::Numeric,
                "{:?} [Numeric,Numeric] -> Numeric", op);
            assert_eq!(op.result_type(&[Type::Any, Type::Int]), Type::Numeric,
                "{:?} [Any,Int] -> Numeric", op);
            // One concrete Float operand promotes even when the other side is
            // abstract (boxed): the float flavor unboxes the abstract operand
            // with a tag check (graceful trap on non-Float), which is strictly
            // better than the Numeric→Int fallback forcing a statically-known
            // Float through the int flavor. This is F1.4's promotion rule;
            // reversed 2026-07-19 (was asserted Numeric — that contract made
            // (reduce + 0.0 …) miscompile: Float operand, Int-resolved dest).
            assert_eq!(op.result_type(&[Type::Float, Type::Any]), Type::Float,
                "{:?} [Float,Any] -> Float (promotion wins over abstractness)", op);
            assert_eq!(op.result_type(&[Type::Float, Type::Numeric]), Type::Float,
                "{:?} [Float,Numeric] -> Float (promotion wins over abstractness)", op);
            // Bottom operands carry no type info (recursion guard / diverging
            // subexpr) and are ignored — the result comes from the known operands,
            // so Numeric never leaks out of a recursive arithmetic body.
            assert_eq!(op.result_type(&[Type::Int, Type::Bottom]), Type::Int,
                "{:?} [Int,Bottom] -> Int (Bottom ignored)", op);
            // ALL operands Bottom is F(⊥) of a recursive body — no operand is
            // known, so the answer must be ⊥ (the identity the Kleene iteration
            // climbs from), not Int. It used to default to Int (vacuous `all()`),
            // which pinned `(+ (fib (- x 1.0)) (fib (- x 2.0)))` to Int and made
            // the phi against the Float base case fail LLVM verification. The
            // Int-recursion precision the old default aimed at survives: round 2
            // sees the base case's Int and re-derives Int.
            assert_eq!(op.result_type(&[Type::Bottom, Type::Bottom]), Type::Bottom,
                "{:?} [Bottom,Bottom] -> Bottom (F(⊥), not Int)", op);
            assert_eq!(op.result_type(&[Type::Float, Type::Bottom]), Type::Float,
                "{:?} [Float,Bottom] -> Float", op);
        }
    }

    // ===== Float / Numeric =====

    #[test]
    fn test_union_meet_narrows_to_members() {
        use Type::*;
        // @Int on an (Int | String) value narrows to Int — the honest-union
        // payoff; previously this was unrepresentable (union collapsed to the
        // boxed unknown, whose meet with Int was Bottom).
        assert_eq!(Int, Union(vec![Int, String]).meet(&Int));
        assert_eq!(Int, Int.meet(&Union(vec![Int, String])));
        // Incompatible narrowing is still a real contradiction.
        assert_eq!(Bottom, Union(vec![Int, String]).meet(&Type::list_of_any()));
        // Numeric constraint against a union keeps the numeric members.
        assert_eq!(Union(vec![Int, Float]), Union(vec![Int, Float, String]).meet(&Numeric));
    }

    #[test]
    fn test_canonical_rep_invariant() {
        use Type::*;
        // Unknown/abstract types have no native form (§2.1 invariant) —
        // canonical maps them Boxed. (Numeric is the documented transitional
        // exception: resolved to a concrete type by the apply_types sweep
        // before rep assignment, treated as an unboxed scalar until then.)
        for ty in [Any, Union(vec![Int, String]), Bottom, String, Type::list_of_any(),
                   Type::vector_of_any(), Type::map_of_any(), Type::set_of_any(),
                   // The element never affects the container's rep: a collection
                   // is a boxed pointer whatever it holds. Phase 4's unboxed
                   // storage changes the *payload* layout, not this.
                   Type::list(Int), Type::vector(Float), Type::map(String, Int)] {
            assert_eq!(Rep::canonical(&ty), Rep::Boxed, "{ty} must be Boxed-canonical");
        }
        for ty in [Int, Float, Bool, Numeric] {
            assert_eq!(Rep::canonical(&ty), Rep::Native, "{ty} must be Native-canonical");
        }
    }

    #[test]
    fn test_collection_concreteness_is_container_only() {
        use Type::*;
        // M3's rewrite_calls freezes Call→DirectCall only when every arg type
        // is_concrete(). The container's tag and ABI are fully determined
        // regardless of its element, so parameterizing must NOT make
        // List(Any) abstract — that would silently revert the freeze for every
        // list-taking call site.
        assert!(Type::list_of_any().is_concrete());
        assert!(Type::vector_of_any().is_concrete());
        assert!(Type::map_of_any().is_concrete());
        assert!(Type::set_of_any().is_concrete());
        // Refined and un-inhabited elements are equally concrete containers.
        assert!(Type::list(Int).is_concrete());
        assert!(Type::list(Bottom).is_concrete());
        assert!(Type::list(Union(vec![Int, String])).is_concrete());
        // The negative half. Without these the whole predicate can be replaced
        // by `true` and every test still passes — which is exactly what a
        // mutation run reported, and it gates M3's monomorphization.
        assert!(!Any.is_concrete());
        assert!(!Bottom.is_concrete());
        assert!(!Numeric.is_concrete());
        assert!(!Union(vec![Int, String]).is_concrete());
    }

    #[test]
    fn test_sanitize_abstract_reaches_every_depth() {
        use Type::*;
        // The counterpart to the test above: `List(Bottom)` IS concrete, so
        // nothing else stops it from keying a specialization. Sanitization is
        // what keeps an uninhabited element out of a clone's param types.
        assert_eq!(Any, Bottom.sanitize_abstract());
        assert_eq!(Any, Numeric.sanitize_abstract());
        assert_eq!(Type::list_of_any(), Type::list(Bottom).sanitize_abstract());
        assert_eq!(Type::vector_of_any(), Type::vector(Numeric).sanitize_abstract());
        assert_eq!(Type::set_of_any(), Type::set(Bottom).sanitize_abstract());
        assert_eq!(Type::map_of_any(), Type::map(Bottom, Numeric).sanitize_abstract());
        // Nested, and through a Function's params and return.
        assert_eq!(Type::list(Type::vector(Any)),
            Type::list(Type::vector(Bottom)).sanitize_abstract());
        assert_eq!(
            Type::Function { params: vec![Type::list(Any)], return_type: Box::new(Any) },
            Type::Function {
                params: vec![Type::list(Bottom)],
                return_type: Box::new(Numeric),
            }.sanitize_abstract());
        // Inhabited types are untouched — sanitization must not erase M4's gains.
        assert_eq!(Type::list(Int), Type::list(Int).sanitize_abstract());
        assert_eq!(Union(vec![Int, String]), Union(vec![Int, String]).sanitize_abstract());
    }

    #[test]
    fn test_contradicts_sees_element_conflicts_that_meet_cannot() {
        use Type::*;
        // The whole reason this predicate exists: the meet of two conflicting
        // containers is NOT Bottom, so a top-level emptiness test misses it.
        assert_eq!(Type::vector(Bottom), Type::vector(Int).meet(&Type::vector(String)));
        assert_ne!(Bottom, Type::vector(Int).meet(&Type::vector(String)));
        assert!(Type::vector(Int).contradicts(&Type::vector(String)));

        // Top-level contradictions still count.
        assert!(Int.contradicts(&String));
        assert!(Type::list(Int).contradicts(&Type::vector(Int)));

        // …and every container.
        assert!(Type::list(Int).contradicts(&Type::list(String)));
        assert!(Type::set(Int).contradicts(&Type::set(String)));
        assert!(Type::map(String, Int).contradicts(&Type::map(String, Bool)));
        assert!(Type::map(String, Int).contradicts(&Type::map(Int, Int)));
        // Nested, one level down.
        assert!(Type::vector(Type::vector(Int))
            .contradicts(&Type::vector(Type::vector(String))));

        // Symmetric — the annotation may be on either side of the comparison.
        assert!(Type::vector(String).contradicts(&Type::vector(Int)));
    }

    #[test]
    fn test_contradicts_permits_the_satisfiable_cases() {
        use Type::*;
        // `(let [v@[Int] []] …)` — an EMPTY vector satisfies both claims, and is
        // exactly why an element conflict collapses the element rather than the
        // container. Bottom is not concrete, so the guard exempts it.
        assert!(!Type::vector(Int).contradicts(&Type::vector(Bottom)));
        assert!(!Type::vector(Bottom).contradicts(&Type::vector(Int)));
        // An unrefined value is what an annotation is FOR — narrowing, not
        // conflicting.
        assert!(!Type::vector(Int).contradicts(&Type::vector(Any)));
        assert!(!Type::vector(Int).contradicts(&Any));
        // A union element that still contains the asserted type is satisfiable.
        assert!(!Type::vector(Int).contradicts(&Type::vector(Union(vec![Int, String]))));
        // Identical types never contradict.
        assert!(!Type::vector(Int).contradicts(&Type::vector(Int)));
        assert!(!Int.contradicts(&Int));
        // Numeric narrows to Int rather than conflicting with it.
        assert!(!Int.contradicts(&Numeric));
    }

    #[test]
    fn test_numeric_element_can_never_drive_a_native_rep() {
        // `apply_types` guarantees no bare `Numeric` reaches rep assignment, but
        // that sweep does not look INSIDE a parametric wrapper — and arithmetic
        // over abstract operands genuinely produces `Vector<Numeric>` in a
        // generic body. It needs no sweep of its own, because both routes from
        // an element type to a representation force Boxed anyway.
        //
        // Route 1: every element READ is boxed regardless of what it reads.
        use Operator::*;
        for op in [First, Get, Nth, Rest, Seq, Count, ListHead] {
            assert_eq!(Rep::Boxed, op.dest_rep(&Type::Numeric),
                "{op:?} must box its dest — a Numeric element would otherwise
                 land in a register with no decided width");
        }
        // Route 2: the container is a heap value, so its own rep is Boxed no
        // matter what the element says.
        assert_eq!(Rep::Boxed, Rep::canonical(&Type::vector(Type::Numeric)));
        assert_eq!(Rep::Boxed, Rep::canonical(&Type::list(Type::Numeric)));
        assert_eq!(Rep::Boxed, Rep::canonical(&Type::map(Type::Numeric, Type::Numeric)));
        // For contrast, a BARE Numeric is exactly the case that is Native and
        // therefore does need the §5e sweep — this is why the two differ.
        assert_eq!(Rep::Native, Rep::canonical(&Type::Numeric));
    }

    #[test]
    fn test_cap_depth_keeps_a_matrix_and_widens_past_it() {
        use Type::*;
        // Depth 2 is the budget: a matrix survives exactly.
        assert_eq!(Type::vector(Type::vector(Float)),
            Type::vector(Type::vector(Float)).cap_depth());
        // The level PAST the cap becomes Any — the outer shape is kept, only
        // the unbounded tail is dropped.
        assert_eq!(Type::list(Type::list(Any)),
            Type::list(Type::list(Type::list(Int))).cap_depth());
        assert_eq!(Type::list(Type::list(Any)),
            Type::list(Type::list(Type::list(Type::list(Int)))).cap_depth());
        // Shallow types are untouched, and a Map spends one level for both params.
        assert_eq!(Int, Int.cap_depth());
        assert_eq!(Type::list(Int), Type::list(Int).cap_depth());
        assert_eq!(Type::map(Type::list(Int), Type::list(String)),
            Type::map(Type::list(Int), Type::list(String)).cap_depth());
        // A Map's own level counts, so each param keeps one more and no others.
        assert_eq!(Type::map(Type::list(Any), Type::list(Any)),
            Type::map(Type::list(Type::list(Int)), Type::list(Type::list(Int))).cap_depth());
        // Every container arm spends budget, not just the two the tests above
        // happen to nest — the Set arm's decrement survived a mutation run.
        assert_eq!(Type::set(Type::set(Any)),
            Type::set(Type::set(Type::set(Int))).cap_depth());
        assert_eq!(Type::list(Type::set(Any)),
            Type::list(Type::set(Type::list(Int))).cap_depth());
    }

    #[test]
    fn test_container_constructors_cannot_build_past_the_cap() {
        use Type::*;
        // The invariant is enforced at construction, so no caller has to
        // remember to widen — including the ones that build types indirectly.
        assert_eq!(Type::list(Type::list(Any)),
            Type::list(Type::list(Type::list(Int))));
        assert_eq!(Type::vector(Type::vector(Any)),
            Type::vector(Type::vector(Type::vector(Float))));
        // …through `with_elem`,
        assert_eq!(Type::list(Type::list(Any)),
            Type::list(Type::list(Type::list(Int))).with_elem(&Type::list(Type::list(Int))));
        // …and through `join`, which is how a phi could otherwise deepen a type
        // once per loop iteration.
        assert_eq!(Type::list(Type::list(Any)),
            Type::list(Type::list(Int)).join(&Type::list(Type::list(Type::list(Int)))));
    }

    #[test]
    fn test_spec_key_sanitizes_its_param_types() {
        use Type::*;
        // The key is the enforcement point: analysis, rewrite_calls and
        // runtime_specialize all build one, so none of them can key a clone on
        // an uninhabited element even when handed raw types.
        let key = SpecKey::canonical(FunctionId(7), &[Type::list(Bottom), Numeric], &[None, None]);
        assert_eq!(&[Type::list_of_any(), Any][..], key.param_types());
        // Keys built from the two sides of the same call agree after sanitizing.
        assert_eq!(key, SpecKey::canonical(FunctionId(7), &[Type::list_of_any(), Any], &[None, None]));
    }

    #[test]
    fn test_collection_join_is_elementwise() {
        use Type::*;
        // Same container joins its elements; the element join is the ordinary
        // lattice join, so it stays honest about members.
        assert_eq!(Type::list(Int), Type::list(Int).join(&Type::list(Int)));
        assert_eq!(Type::list(Union(vec![Int, Float])),
            Type::list(Int).join(&Type::list(Float)));
        assert_eq!(Type::list(Any), Type::list(Int).join(&Type::list(Any)));
        // Bottom is the element-join identity — this is what makes the empty
        // list absorb into a typed list once Stage 2 types nil as List(Bottom).
        assert_eq!(Type::list(Int), Type::list(Bottom).join(&Type::list(Int)));
        // Different containers do NOT merge elementwise — they union, exactly
        // as the nullary variants did.
        assert_eq!(Union(vec![Type::list(Int), Type::vector(Int)]),
            Type::list(Int).join(&Type::vector(Int)));
        // Maps join key and value independently.
        assert_eq!(Type::map(String, Union(vec![Int, Float])),
            Type::map(String, Int).join(&Type::map(String, Float)));
        // Vector and Set need their own cases: their join arms can be DELETED
        // with every other assertion here still passing, since the List and Map
        // cases exercise different arms.
        assert_eq!(Type::vector(Union(vec![Int, Float])),
            Type::vector(Int).join(&Type::vector(Float)));
        assert_eq!(Type::set(Union(vec![Int, Float])),
            Type::set(Int).join(&Type::set(Float)));
    }

    #[test]
    fn test_collection_meet_is_elementwise() {
        use Type::*;
        // An @'(Int) annotation narrows an unrefined list — the Solution A path.
        assert_eq!(Type::list(Int), Type::list(Any).meet(&Type::list(Int)));
        assert_eq!(Type::list(Int), Type::list(Int).meet(&Type::list(Any)));
        // Incompatible elements collapse the ELEMENT to Bottom, not the whole
        // type: List(Bottom) is inhabited (by nil), so this is the honest
        // answer rather than a contradiction. Note the cost — an annotation
        // that conflicts with inference yields a weaker diagnostic than a
        // scalar mismatch does.
        assert_eq!(Type::list(Bottom), Type::list(Int).meet(&Type::list(String)));
        // Different containers are still a genuine contradiction.
        assert_eq!(Bottom, Type::list(Int).meet(&Type::vector(Int)));
        // Per-container arms, same reason as the join test: Vector, Set and Map
        // each have their own and none is reached by the List cases above.
        assert_eq!(Type::vector(Int), Type::vector(Any).meet(&Type::vector(Int)));
        assert_eq!(Type::set(Int), Type::set(Any).meet(&Type::set(Int)));
        assert_eq!(Type::map(String, Int),
            Type::map(Any, Any).meet(&Type::map(String, Int)));
    }

    #[test]
    fn test_erased_collections_behave_like_the_old_nullary_variants() {
        use Type::*;
        // Stage-1 pin: with every element erased to Any, the lattice answers
        // are identical to the pre-M4 nullary ones. If Stage 2 changes any of
        // these, it is changing behavior for UNANNOTATED, UNINFERRED code —
        // which it must not.
        let list = Type::list_of_any();
        let vector = Type::vector_of_any();
        assert_eq!(list, list.join(&list));
        assert_eq!(list, list.meet(&list));
        assert_eq!(Union(vec![list.clone(), vector.clone()]), list.join(&vector));
        assert_eq!(Bottom, list.meet(&vector));
        assert_eq!(Any, list.join(&Any));
        assert_eq!(list, list.meet(&Any));
        assert!(list.is_subtype_of(&Any));
        assert!(!list.is_subtype_of(&vector));
    }

    // ===== Element accessors =====

    #[test]
    fn test_elem_is_the_homogeneous_trio_only() {
        use Type::*;
        assert_eq!(Some(&Int), Type::list(Int).elem());
        assert_eq!(Some(&Int), Type::vector(Int).elem());
        assert_eq!(Some(&Int), Type::set(Int).elem());
        // Map is absent BY DESIGN: two parameters, no single element. Answering
        // `V` here would be right for `get` and wrong for `first`, which is the
        // conflation `seq_elem`/`map_value` exist to prevent.
        assert_eq!(None, Type::map(String, Int).elem());
        assert_eq!(None, Int.elem());
        assert_eq!(None, Any.elem());
    }

    #[test]
    fn test_seq_elem_yields_entries_for_maps() {
        use Type::*;
        // The trio iterates its element...
        assert_eq!(Some(Int), Type::list(Int).seq_elem());
        assert_eq!(Some(Int), Type::set(Int).seq_elem());
        // ...a Map iterates ENTRIES. `runtime.rs :: map_entry_vector` builds a
        // 2-element TAG_VECTOR, and our Vector is homogeneous, so [K V] is the
        // sound-but-lossy Vector<K ⊔ V>.
        assert_eq!(Some(Type::vector(Union(vec![Int, String]))),
            Type::map(String, Int).seq_elem());
        // Same K and V collapse — no spurious union.
        assert_eq!(Some(Type::vector(Int)), Type::map(Int, Int).seq_elem());
        assert_eq!(None, Int.seq_elem());
    }

    #[test]
    fn test_map_key_and_value_accessors() {
        use Type::*;
        assert_eq!(Some(&String), Type::map(String, Int).map_key());
        assert_eq!(Some(&Int), Type::map(String, Int).map_value());
        assert_eq!(None, Type::list(Int).map_key());
        assert_eq!(None, Type::list(Int).map_value());
    }

    #[test]
    fn test_with_elem_widens_and_never_claims_identity() {
        use Type::*;
        // Widen, not replace.
        assert_eq!(Type::list(Union(vec![Int, String])), Type::list(Int).with_elem(&String));
        assert_eq!(Type::vector(Int), Type::vector(Int).with_elem(&Int));
        // Bottom is join's identity — this is the property that lets an empty
        // list absorb into a typed one (the `range` fixpoint).
        assert_eq!(Type::list(Int), Type::list(Bottom).with_elem(&Int));
        // Map is absent on purpose: its parameters aren't reachable through a
        // single element. Falling through to `self.clone()` would be an active
        // lie (conj CAN change a map's parameters), so the answer is Any.
        assert_eq!(Any, Type::map(String, Int).with_elem(&Int));
        // Non-collections likewise never claim "nothing changed".
        assert_eq!(Any, Int.with_elem(&Int));
    }

    // --- Type::Nil lattice arms (Phase P commit 5) ------------------------

    #[test]
    fn test_nil_is_a_concrete_boxed_lattice_member() {
        use Type::*;
        assert!(Nil.is_concrete(), "Nil keys dispatch rows (extend-type Nil …)");
        assert_eq!(Nil, Nil.sanitize_abstract());
        assert_eq!(Rep::Boxed, Rep::canonical(&Nil));
        assert!(Nil.is_subtype_of(&Any));
        assert!(!Nil.is_subtype_of(&Int));
        // (? T)'s substrate: Nil unions with non-list concrete types…
        assert_eq!(Union(vec![Int, Nil]), Nil.join(&Int));
        // …and an @Int annotation on a nilable value narrows to Int.
        assert_eq!(Int, Union(vec![Int, Nil]).meet(&Int));
        assert_eq!(Bottom, Nil.meet(&Int));
        assert!(Nil.is_subtype_of(&Union(vec![Int, Nil])));
    }

    #[test]
    fn nil_and_the_empty_list_are_disjoint() {
        use Type::*;
        // WAS `test_empty_list_is_nil_the_lattice_identification`, and it
        // pinned the opposite: nil inhabited every list type, so `Nil` was a
        // subtype of `List(T)`, their join collapsed to the list, and their
        // meet was nil. That identification existed because `'()` LOWERED to
        // `box_nil` — the two really were one runtime value.
        //
        // Phase 2 gave the empty list its own value (`()`, a TAG_LIST with no
        // cons cell — see `runtime::empty_list_singleton`), so they are now
        // disjoint types, exactly like nil and vector always were. That is
        // what lets a `List`-typed value be statically TRUTHY, which is what
        // `to_truthy`'s constant arm and the statically-true-condition
        // warning both rest on.
        assert!(!Nil.is_subtype_of(&Type::list(Int)), "nil is not a list");
        assert!(!Type::list(Bottom).is_subtype_of(&Nil), "'() is not nil");

        // "Possibly-nil list" IS a distinct type now — it is what `(seq xs)`
        // returns, and it cannot collapse.
        assert_eq!(Union(vec![Nil, Type::list(Int)]), Nil.join(&Type::list(Int)));

        // A value cannot be both, so the meet is empty.
        assert_eq!(Bottom, Type::list(Int).meet(&Nil));

        // …which is precisely how nil and vector have always behaved. The
        // rule is now uniform across containers rather than special-cased for
        // lists.
        assert!(!Nil.is_subtype_of(&Type::vector(Int)));
        assert_eq!(Bottom, Type::vector(Int).meet(&Nil));

        // `List(Bottom)` is the type of `'()`: an uninhabitable list, so a
        // subtype of every list, and NOT nil.
        assert!(Type::list(Bottom).is_subtype_of(&Type::list(Int)));
    }

    #[test]
    fn test_join_all_identity_is_bottom() {
        use Type::*;
        let empty: [Type; 0] = [];
        assert_eq!(Bottom, Type::join_all(empty.iter()));
        assert_eq!(Int, Type::join_all([Int].iter()));
        assert_eq!(Union(vec![Int, String]), Type::join_all([Int, String].iter()));
        // Bottom members drop out rather than poisoning the fold.
        assert_eq!(Int, Type::join_all([Bottom, Int, Bottom].iter()));
    }

    // ===== result_type: the four collection shapes =====

    #[test]
    fn test_rest_preserves_the_container_but_seq_converts() {
        use Operator::*;
        use Type::*;
        // The poly_* contract: work across collection types, keep the type
        // as-is. Every container can drop its first element cheaply — cons-cell
        // tail, imbl::Vector::skip(1) (O(log n), structural sharing), hash-trie
        // remove — so none of them degrade.
        assert_eq!(Type::list(Int), Rest.result_type(&[Type::list(Int)]));
        assert_eq!(Type::vector(Int), Rest.result_type(&[Type::vector(Int)]));
        assert_eq!(Type::set(Int), Rest.result_type(&[Type::set(Int)]));
        assert_eq!(Type::map(String, Int), Rest.result_type(&[Type::map(String, Int)]));
        assert_eq!(Any, Rest.result_type(&[Int]));

        // `seq` is the explicit conversion to a steppable seq — a Map's is a
        // list of ENTRIES — and it is TOTAL, so its result is CONCRETE. That
        // is the whole point: a seq is what every walk hands its helper, and
        // a non-concrete argument stops the callee monomorphizing.
        assert_eq!(Type::list(Int), Seq.result_type(&[Type::vector(Int)]));
        assert_eq!(Type::list(Type::vector(Union(vec![Int, String]))),
            Seq.result_type(&[Type::map(String, Int)]));
    }

    #[test]
    fn test_result_type_first_iterates_but_get_indexes() {
        use Operator::*;
        use Type::*;
        // The two questions that a single `elem()` would have conflated.
        assert_eq!(Type::vector(Union(vec![Int, String])),
            First.result_type(&[Type::map(String, Int)]));   // entry
        // ...and `get` is PARTIAL, so the value comes back as `(? Int)`: a
        // missing key yields nil. Without the Nil the miss lands in a dest
        // typed Int and the checked unbox fires — `(get-in {:a 1} [:x])`
        // used to fail with "value has tag 4, expected tag 0".
        assert_eq!(Union(vec![Int, Nil]),
            Get.result_type(&[Type::map(String, Int), String]));   // value
        // `nth` is partial too but deliberately keeps the NARROW type: the
        // union defeats tailcallelim on index loops (measured: 127ms/1M ->
        // stack overflow). See the comment on the Nth arm.
        assert_eq!(Int, Nth.result_type(&[Type::vector(Int), Int]));
        // On the trio they coincide, which is why the conflation stays
        // invisible until a Map shows up.
        assert_eq!(Int, First.result_type(&[Type::list(Int)]));
        assert_eq!(Union(vec![Int, Nil]), Get.result_type(&[Type::vector(Int), Int]));
    }

    #[test]
    fn test_result_type_widen_uses_the_right_argument() {
        use Operator::*;
        use Type::*;
        // cons's container is arg 1 and its new element is arg 0 — the
        // asymmetry that makes `(cons 1 '())` a List<Int> rather than dropping
        // the head's type on the floor.
        assert_eq!(Type::list(Int), ListCons.result_type(&[Int, Type::list(Bottom)]));
        assert_eq!(Type::list(Union(vec![Int, String])),
            ListCons.result_type(&[String, Type::list(Int)]));
        // Everyone else's container is arg 0. `Conj` is the surviving WIDEN
        // op now that the monomorphic family is gone (2026-08-23b).
        assert_eq!(Type::vector(Union(vec![Int, String])),
            Conj.result_type(&[Type::vector(Int), String]));
        assert_eq!(Type::set(Union(vec![Int, String])),
            Conj.result_type(&[Type::set(Int), String]));
    }

    #[test]
    fn test_result_type_assoc_widens_map_params_independently() {
        use Operator::*;
        use Type::*;
        // This is the precision `with_elem` structurally cannot express: two
        // parameters widened from two distinct args. It is why Map keeps an
        // explicit arm instead of being folded into the trio.
        // Union members are sorted by the Ord cascade (Int < Float < Bool < String).
        assert_eq!(Type::map(Union(vec![Int, String]), Union(vec![Int, Bool])),
            Assoc.result_type(&[Type::map(String, Int), Int, Bool]));
        // On a Vector, assoc widens the element from arg 2.
        assert_eq!(Type::vector(Union(vec![Int, String])),
            Assoc.result_type(&[Type::vector(Int), Int, String]));
    }

    #[test]
    fn test_result_type_removal_preserves_the_container() {
        use Operator::*;
        use Type::*;
        // Removing can never introduce a new element type.
        assert_eq!(Type::set(Int), SetRemove.result_type(&[Type::set(Int), Int]));
        assert_eq!(Type::set(Int),
            SetDifference.result_type(&[Type::set(Int), Type::set(String)]));
        assert_eq!(Type::map(String, Int),
            MapDissoc.result_type(&[Type::map(String, Int), String]));
    }

    #[test]
    fn test_result_type_nary_ops_fold_every_argument() {
        use Operator::*;
        use Type::*;
        // These PrimOps are n-ary (we have no variadic *user* functions, but
        // codegen's ListConcat arm builds an args.len()-sized array). Folding
        // only args 0 and 1 would silently drop the rest.
        assert_eq!(Type::list(Union(vec![Int, Bool, String])),
            ListConcat.result_type(&[Type::list(Int), Type::list(String), Type::list(Bool)]));
        assert_eq!(Type::set(Union(vec![Int, Bool, String])),
            SetUnion.result_type(&[Type::set(Int), Type::set(String), Type::set(Bool)]));
    }

    #[test]
    fn test_result_type_collection_ops_are_unchanged_when_elements_are_erased() {
        use Operator::*;
        use Type::*;
        // The Stage-2 safety net, mirroring the Stage-1 one: with erased
        // elements every collection arm must still answer exactly what it did
        // pre-M4, or this refactor changed behavior for real programs.
        let list = Type::list_of_any();
        let vector = Type::vector_of_any();
        assert_eq!(Any, First.result_type(&[list.clone()]));
        assert_eq!(Any, Get.result_type(&[vector.clone(), Int]));
        assert_eq!(Any, ListHead.result_type(&[list.clone()]));
        assert_eq!(list, Rest.result_type(&[list.clone()]));
        assert_eq!(list, ListCons.result_type(&[Any, list.clone()]));
        assert_eq!(vector, Conj.result_type(&[vector.clone(), Any]));
        // Non-collection / missing args degrade to Any, never to Bottom: a
        // Bottom claim would make the value vanish from every phi it reaches.
        assert_eq!(Any, First.result_type(&[Int]));
        assert_eq!(Any, First.result_type(&[]));
        assert_eq!(Any, ListCons.result_type(&[]));
        assert_eq!(Any, Conj.result_type(&[Int, Int]));
    }

    #[test]
    fn test_numeric_meet() {
        use Type::*;
        // Numeric ⊓ {Int, Float} narrows to the concrete side (both orders).
        assert_eq!(Int,   Numeric.meet(&Int));
        assert_eq!(Int,   Int.meet(&Numeric));
        assert_eq!(Float, Numeric.meet(&Float));
        assert_eq!(Float, Float.meet(&Numeric));
        // Numeric ⊓ Numeric stays Numeric.
        assert_eq!(Numeric, Numeric.meet(&Numeric));
        // Any is identity for meet, so it narrows to Numeric.
        assert_eq!(Numeric, Any.meet(&Numeric));
        assert_eq!(Numeric, Numeric.meet(&Any));
        // Numeric ⊓ non-numeric is inconsistent → Bottom.
        assert_eq!(Bottom, Numeric.meet(&String));
        assert_eq!(Bottom, String.meet(&Numeric));
        assert_eq!(Bottom, Numeric.meet(&Type::list_of_any()));
    }

    #[test]
    fn test_numeric_and_float_join() {
        use Type::*;
        // Joining Numeric with one of its members stays Numeric (it's the LUB).
        assert_eq!(Numeric, Numeric.join(&Int));
        assert_eq!(Numeric, Int.join(&Numeric));
        assert_eq!(Numeric, Numeric.join(&Float));
        assert_eq!(Numeric, Float.join(&Numeric));
        // Same-type join is identity.
        assert_eq!(Float, Float.join(&Float));
        // Int ⊔ Float does NOT become Numeric: a phi merging unboxed i64 and f64
        // has no shared native rep. The union keeps both member types; the
        // shared representation (Boxed) is a rep decision at the phi site.
        assert_eq!(Union(vec![Int, Float]), Int.join(&Float));
        assert_eq!(Union(vec![Int, Float]), Float.join(&Int));
    }

    #[test]
    fn test_coerces_to_is_widening_only() {
        use Type::*;
        // The one implicit widening edge today.
        assert!(Int.coerces_to(&Float));
        // Narrowing is never implicit (explicit `(int x)` cast only).
        assert!(!Float.coerces_to(&Int));
        // Bool is not numeric — its i1/i64 mismatch with Int must NOT coerce.
        assert!(!Bool.coerces_to(&Int));
        assert!(!Int.coerces_to(&Bool));
        // Same type / unrelated types don't coerce.
        assert!(!Int.coerces_to(&Int));
        assert!(!Int.coerces_to(&String));
        assert!(!Float.coerces_to(&Float));
    }

    #[test]
    fn coerces_to_domain_is_exactly_int_to_float() {
        // Tripwire enforcing the directional sync invariant: coerces_to's true-domain
        // ⊆ codegen-emittable. If you add a widening edge here, add the matching arm in
        // codegen's `emit_instruction` Coerce case, THEN update this expected list.
        use Type::*;
        let types = [
            Int, Float, Bool, String, Type::list_of_any(), Type::vector_of_any(),
            Type::map_of_any(), Type::set_of_any(),
            Any, Numeric, Any, Bottom,
        ];
        let edges: Vec<(&Type, &Type)> = types.iter()
            .flat_map(|a| types.iter().map(move |b| (a, b)))
            .filter(|(a, b)| a.coerces_to(b))
            .collect();
        assert_eq!(edges, vec![(&Int, &Float)],
            "coerces_to grew a new edge — add a codegen emit arm and update this test");
    }

    #[test]
    fn test_float_numeric_subtype() {
        use Type::*;
        // Int and Float are subtypes of Numeric...
        assert!(Int.is_subtype_of(&Numeric));
        assert!(Float.is_subtype_of(&Numeric));
        // ...and of Any / Any.
        assert!(Numeric.is_subtype_of(&Any));
        assert!(Float.is_subtype_of(&Any));
        assert!(Float.is_subtype_of(&Float));
        // But Numeric is NOT a subtype of a concrete numeric type, and
        // non-numeric types are not subtypes of Numeric.
        assert!(!Numeric.is_subtype_of(&Int));
        assert!(!Int.is_subtype_of(&Float));
        assert!(!String.is_subtype_of(&Numeric));
    }

    #[test]
    fn test_ord_matches_partial_ord() {
        use Type::*;
        // Regression guard (finding #1): `Type` derives PartialOrd (declaration
        // order) but hand-implements Ord. The two MUST agree, or sort()+dedup()
        // on union members — the only consumer of Ord — is unsound. This fails
        // if Numeric/Float are declared in a different position than the manual
        // Ord cascade places them.
        // Includes parameterized collections so the payload-comparing Ord arms
        // are exercised against the derived PartialOrd, not just the cascade.
        let types = [
            Int, Float, Bool, String,
            Type::list_of_any(), Type::list(Int), Type::vector_of_any(), Type::vector(Int),
            Type::map_of_any(), Type::map(String, Int), Type::set_of_any(), Type::set(Int),
            Any,
            Function { params: vec![Int], return_type: Box::new(Int) },
            Numeric, Any, Union(vec![Int, String]), Bottom,
        ];
        for a in &types {
            for b in &types {
                assert_eq!(
                    a.partial_cmp(b), Some(a.cmp(b)),
                    "PartialOrd and Ord disagree for {a} vs {b}"
                );
            }
        }
    }
}