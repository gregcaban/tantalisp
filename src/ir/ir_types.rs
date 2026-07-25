use std::{cmp::Ordering, collections::HashMap, fmt::{self, Display}};

use crate::ir::namespaces::CORE_NAMESPACE_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpecAbi {
    // Parameters use their types canonical representations (compile-time DirectCall clones)
    Canonical,
    // Every param is (T, Boxed) representation and a Boxed return - universal indirect Call ABI
    AllBoxed
}

/// Key for specialization cache: (original FunctionId, param types, param fn_ids)
pub type SpecKey = (FunctionId, Vec<Type>, Vec<Option<FunctionId>>, SpecAbi);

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
    // Boolean (i1)
    Bool,
    // String (heap-allocated)
    String,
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
}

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
            Type::Int | Type::Float | Type::Bool | Type::Numeric => Rep::Native,
            Type::String | Type::List(..) | Type::Vector(..) | Type::Map(..) | Type::Set(..)
            | Type::Function { .. }
            | Type::Any | Type::Union(_)
            | Type::Bottom => Rep::Boxed,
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

/// Ground types pre-registered in every `core` namespace at creation. Stored
/// inline in `Namespace::types` (no interning / `TypeId` indirection), so
/// registration needs nothing but the namespace itself. Reintroduce interning
/// only when user-defined recursive types (`deftype`) require it.
pub(crate) fn ground_types() -> Vec<(&'static str, Type)>  {
    vec![
        ("Int", Type::Int),
        ("Float", Type::Float),
        ("Bool", Type::Bool),
        ("String", Type::String),
        ("List", Type::List(Box::new(Type::Any))),
        ("Vector", Type::Vector(Box::new(Type::Any))),
        ("Map", Type::Map(Box::new(Type::Any), Box::new(Type::Any))),
        ("Set", Type::Set(Box::new(Type::Any))),
        ("Any", Type::Any),
    ]
}

impl Type {
    pub fn list(elem: Type) -> Type { Type::List(Box::new(elem)) }
    pub fn vector(elem: Type) -> Type { Type::Vector(Box::new(elem)) }
    pub fn set(elem: Type) -> Type { Type::Set(Box::new(elem)) }
    pub fn map(key: Type, value: Type) -> Type {
        Type::Map(Box::new(key), Box::new(value))
    }

    /// The element-erased containers — equivalent to the pre-M4 nullary variants.
    pub fn list_of_any() -> Type { Type::list(Type::Any) }
    pub fn vector_of_any() -> Type { Type::vector(Type::Any) }
    pub fn set_of_any() -> Type { Type::set(Type::Any) }
    pub fn map_of_any() -> Type { Type::map(Type::Any, Type::Any) }

    /// Concreteness is a property of the container, not its element: `List<Any>`
    /// has a fully determined tag and ABI
    pub fn is_concrete(&self) -> bool {
        !matches!(self, Type::Any | Type::Bottom | Type::Numeric | Type::Union(..))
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
                    | Type::Int | Type::Float | Type::Bool // boxed scalars are heap values
                    | Type::Any => true,
                Type::Map(..) | Type::Set(..) | Type::Bottom | Type::Numeric => false,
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
            // Collections are covariant in their parameters - sound because they
            // are immutable (nobody can store a String into your List<Int>).
            (List(a), List(b)) | (Vector(a), Vector(b)) | (Set(a), Set(b)) =>
                a.is_subtype_of(b),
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

    // ## Typical Type Lattice Structure

    //               Any/Top (⊤)
    //              /    |    \
    //           Int   Float  String
    //            \     |     /
    //               Bottom (⊥)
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
            // Note: why not (Int | Float) => Numeric
            // join feeds phi nodes. A phi merging an unboxed i64 (Int) and an unboxed f64 (Float) 
            // has no single native representation and needs to be boxed, this is handled by collape_union
            // Typed Collections, return join of element type
            (List(ty1), List(ty2)) => List(Box::new(ty1.join(ty2))),
            (Vector(ty1), Vector(ty2)) => Vector(Box::new(ty1.join(ty2))),
            (Set(ty1), Set(ty2)) => Set(Box::new(ty1.join(ty2))),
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
            // Numeric vs a union falls through to the union arms below
            // (keeps the numeric members); vs anything else it's inconsistent.
            (Numeric, ty) | (ty, Numeric) if !matches!(ty, Union(_)) => Bottom,
            // Same concrete type - consistent
            (ty1, ty2) if ty1 == ty2 => ty1.clone(),
            // Typed Collections, return join of element type
            (List(ty1), List(ty2)) => List(Box::new(ty1.meet(ty2))),
            (Vector(ty1), Vector(ty2)) => Vector(Box::new(ty1.meet(ty2))),
            (Set(ty1), Set(ty2)) => Set(Box::new(ty1.meet(ty2))),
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
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => write!(f, "Int"),
            Type::Float => write!(f, "Float"),
            Type::Bool => write!(f, "Bool"),
            Type::String => write!(f, "String"),
            Type::List(ty) => write!(f, "List<{ty}>"),
            Type::Vector(ty) => write!(f, "Vector<{ty}>"),
            Type::Map(k_ty, v_ty) => write!(f, "Map<{k_ty},{v_ty}>"),
            Type::Set(ty) => write!(f, "Set<{ty}>"),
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
            (Numeric, Numeric) => Ordering::Equal,
            (Bool, Bool) => Ordering::Equal,
            (String, String) => Ordering::Equal,
            (List(a), List(b)) | (Vector(a), Vector(b)) | (Set(a), Set(b)) => a.cmp(b),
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
            
            // Different variants - order by discriminant
            // (Using the enum declaration order)
            (Int, _) => Ordering::Less,
            (_, Int) => Ordering::Greater,

            (Float, _) => Ordering::Less,
            (_, Float) => Ordering::Greater,

            (Bool, _) => Ordering::Less,
            (_, Bool) => Ordering::Greater,
            
            (String, _) => Ordering::Less,
            (_, String) => Ordering::Greater,
            
            (List(..), _) => Ordering::Less,
            (_, List(..)) => Ordering::Greater,

            (Vector(..), _) => Ordering::Less,
            (_, Vector(..)) => Ordering::Greater,

            (Map(..), _) => Ordering::Less,
            (_, Map(..)) => Ordering::Greater,

            (Set(..), _) => Ordering::Less,
            (_, Set(..)) => Ordering::Greater,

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
        // Comparisons
        Lt, Gt, Eq, Le, Ge, Ne,
        // Logical
        And, Or, Not,
        // List operations
        ListNew,
        ListConcat,
        ListCons,
        ListHead,
        ListTail,
        ListLen,
        // Vector operations
        VectorNew,
        VectorGet,
        VectorSet,
        VectorLen,
        VectorPush,
        // Map operations
        MapNew,
        MapGet,
        MapAssoc,
        MapDissoc,
        MapContains,
        MapKeys,
        MapVals,
        MapLen,
        MapMerge,
        // Set operations
        SetNew,
        SetContains,
        SetAdd,
        SetRemove,
        SetUnion,
        SetIntersection,
        SetDifference,
        SetLen,
        // String operations
        StringConcat,
        StringLen,
        // Polymorphic collection operations (runtime tag dispatch)
        Count,       // count: any collection or string → Int
        Conj,        // conj: add element (type-aware)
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
        IsBool,
        IsFn,
        IsMap,
        IsVector,
        IsSet,
        // I/O
        Println,
        // Monotonic clock in nanoseconds (benchmarking/timing)
        NanoTime,
        // require ns
        Require,
}

impl Operator {
    /// Returns the types required for each argument by this operator.
    /// Used by backward type inference to refine parameters from Any
    /// when their usage context reveals the required type.
    pub fn required_arg_types(&self) -> Vec<Type> {
        use Operator::*;
        match self {
            Add | Sub | Mul | Div | Mod => vec![Type::Numeric, Type::Numeric],
            Lt | Gt | Le | Ge => vec![Type::Numeric, Type::Numeric],
            Eq | Ne => vec![Type::Any, Type::Any],
            And | Or => vec![Type::Bool, Type::Bool],
            Not => vec![Type::Bool],
            ListHead | ListTail | ListLen => vec![Type::list_of_any()],
            ListCons => vec![Type::Any, Type::list_of_any()],
            ListNew | ListConcat => vec![],
            VectorGet => vec![Type::vector_of_any(), Type::Int],
            VectorSet => vec![Type::vector_of_any(), Type::Int, Type::Any],
            VectorLen => vec![Type::vector_of_any()],
            VectorNew => vec![],
            VectorPush => vec![Type::vector_of_any(), Type::Any],
            MapNew => vec![],
            MapGet => vec![Type::map_of_any(), Type::Any],
            MapAssoc => vec![Type::map_of_any(), Type::Any, Type::Any],
            MapDissoc => vec![Type::map_of_any(), Type::Any],
            MapContains => vec![Type::map_of_any(), Type::Any],
            MapKeys => vec![Type::map_of_any()],
            MapVals => vec![Type::map_of_any()],
            MapLen => vec![Type::map_of_any()],
            MapMerge => vec![Type::map_of_any(), Type::map_of_any()],
            SetNew => vec![],
            SetContains => vec![Type::set_of_any(), Type::Any],
            SetAdd => vec![Type::set_of_any(), Type::Any],
            SetRemove => vec![Type::set_of_any(), Type::Any],
            SetUnion => vec![Type::set_of_any(), Type::set_of_any()],
            SetIntersection => vec![Type::set_of_any(), Type::set_of_any()],
            SetDifference => vec![Type::set_of_any(), Type::set_of_any()],
            SetLen => vec![Type::set_of_any()],
            StringConcat => vec![Type::String, Type::String],
            StringLen => vec![Type::String],
            // Polymorphic ops: first arg is any collection, no backward narrowing
            Count | EmptyQ | Seq | First | Rest => vec![Type::Any],
            Conj => vec![Type::Any, Type::Any],
            Get | ContainsQ | Nth => vec![Type::Any, Type::Any],
            Assoc => vec![Type::Any, Type::Any, Type::Any],
            IsSymbol | IsKeyword | IsString | IsList | IsNil | IsNumber | IsInt
            | IsFloat | IsBool | IsFn | IsMap | IsVector | IsSet => vec![Type::Any],
            Println => vec![Type::Any],
            NanoTime => vec![],
            Require => vec![Type::Any],
        }
    }

    pub fn parse_primop(ns: &str, name: &str) -> Option<Operator> {
        if !ns.is_empty() && ns != CORE_NAMESPACE_NAME {
            return None;
        }
        match name {
            "+" => Some(Operator::Add),
            "-" => Some(Operator::Sub),
            "*" => Some(Operator::Mul),
            "/" => Some(Operator::Div),
            "mod" => Some(Operator::Mod),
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
            "bool?" => Some(Operator::IsBool),
            "fn?" => Some(Operator::IsFn),
            "map?" => Some(Operator::IsMap),
            "vector?" => Some(Operator::IsVector),
            "set?" => Some(Operator::IsSet),
            // I/O
            "println" => Some(Operator::Println),
            "nano-time" => Some(Operator::NanoTime),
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
            // Set-only operations
            "disj" => Some(Operator::SetRemove),
            "union" => Some(Operator::SetUnion),
            "intersection" => Some(Operator::SetIntersection),
            "difference" => Some(Operator::SetDifference),
            _ => None,
        }
    }


    //compute result type of primitive operation
    pub fn result_type(&self, arg_types: &[Type]) -> Type {
        use Operator::*;

        match self {
            Add | Sub | Mul | Div | Mod => {
                // Bottom carries no type info; type the result from the known
                // operands so it never leaks out as the abstract Numeric.
                let known: Vec<&Type> = arg_types.iter()
                    .filter(|t| !matches!(t, Type::Bottom))
                    .collect();
                // Promotion: one concrete Float operand makes the result Float,
                // even when the other operand is abstract (boxed) — the float
                // flavor unboxes the abstract side with a tag check. Only an
                // all-Int set is Int; abstract operands with no Float in sight
                // stay Numeric (resolved to the Int fallback by apply_types).
                if known.iter().any(|t| matches!(t, Type::Float)) {
                    Type::Float
                } else if known.iter().all(|t| matches!(t, Type::Int)) {
                    Type::Int
                } else {
                    Type::Numeric
                }
            },
            Lt | Gt | Eq | Le | Ge | Ne => Type::Bool,
            And | Or => Type::Bool,
            Not => {
                if matches!(arg_types.first(), Some(Type::Bool)) {
                    Type::Bool
                } else {
                    Type::Any
                }
            },
            ListHead => Type::Any,
            ListTail => Type::Any,
            ListNew | ListConcat => Type::Any,
            ListCons => Type::Any,
            ListLen => Type::Int,
            VectorLen => Type::Int,
            VectorGet => Type::Any,
            VectorSet => Type::Any,
            VectorNew => Type::vector_of_any(),
            VectorPush => Type::vector_of_any(),
            MapNew | MapAssoc | MapDissoc | MapMerge => Type::map_of_any(),
            MapGet => Type::Any,
            MapContains => Type::Any,
            MapKeys | MapVals => Type::list_of_any(),
            MapLen => Type::Int,
            SetNew | SetAdd | SetRemove | SetUnion | SetIntersection | SetDifference => Type::set_of_any(),
            SetContains => Type::Any,
            SetLen => Type::Int,
            StringConcat => Type::String,
            StringLen => Type::Int,
            // Polymorphic ops: refine result type when collection type is known
            Count => Type::Any, // runtime returns boxed int (ptr)
            EmptyQ | ContainsQ => Type::Any, // runtime returns boxed bool (ptr)
            First | Get | Nth => Type::Any, // element type unknown without generics
            Rest => match arg_types.first() {
                Some(Type::Vector(..)) => Type::vector_of_any(),
                Some(Type::List(..)) => Type::list_of_any(),
                _ => Type::Any,
            },
            Seq => Type::Any, // always returns list or nil
            Conj => match arg_types.first() {
                Some(Type::Vector(..)) => Type::vector_of_any(),
                Some(Type::List(..)) => Type::list_of_any(),
                Some(Type::Set(..)) => Type::set_of_any(),
                Some(Type::Map(..)) => Type::map_of_any(),
                _ => Type::Any,
            },
            Assoc => match arg_types.first() {
                Some(Type::Vector(..)) => Type::vector_of_any(),
                Some(Type::Map(..)) => Type::map_of_any(),
                _ => Type::Any,
            },
            IsSymbol | IsKeyword | IsString | IsList | IsNil | IsNumber | IsInt
            | IsFloat | IsBool | IsFn | IsMap | IsVector | IsSet => Type::Bool,
            Println => Type::Any, // returns nil
            NanoTime => Type::Int,
            Require => Type::Any, // returns nil
        }
    }
}


/// A value with type annotation and representation.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedValue {
    pub id: SsaId,
    pub ty: Type,
    pub rep: Rep,
}

impl TypedValue {
    /// A value in its type's canonical representation.
    pub fn new(id: SsaId, ty: Type) -> TypedValue {
        let rep = Rep::canonical(&ty);
        TypedValue { id, ty, rep }
    }

    /// A value of the given type in the boxed representation
    /// (*mut LispValLayout), regardless of the type's canonical rep.
    pub fn boxed(id: SsaId, ty: Type) -> TypedValue {
        TypedValue { id, ty, rep: Rep::Boxed }
    }
}

impl fmt::Display for TypedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only the non-canonical states are interesting: `%3: Int^boxed`.
        if self.rep == Rep::canonical(&self.ty) {
            write!(f, "{}: {}", self.id, self.ty)
        } else {
            write!(f, "{}: {}{}", self.id, self.ty, self.rep)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Symbol(String),
    Keyword(String),
    Unit, 
    Nil
}

impl Constant {
    pub fn ty(&self) -> Type {
        match self {
            Constant::Int(_) => Type::Int,
            Constant::Bool(_) => Type::Bool,
            Constant::String(_) => Type::String,
            Constant::Unit => Type::Any, 
            // Stage 2 (M4) will make this List(Bottom) so nil is the join identity.
            Constant::Nil => Type::list_of_any(), // technically '() is a list? but also acts as bool 
            Constant::Symbol(_) => Type::Any,
            Constant::Keyword(_) => Type::Any,
            Constant::Float(_) => Type::Float,
        }
    }
}

#[cfg(test)] 
mod ir_types_tests {
    use super::*;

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
        assert_eq!(And.required_arg_types(), vec![Type::Bool, Type::Bool]);
        assert_eq!(Or.required_arg_types(), vec![Type::Bool, Type::Bool]);
        assert_eq!(Not.required_arg_types(), vec![Type::Bool]);
    }

    #[test]
    fn test_required_arg_types_list() {
        use Operator::*;
        assert_eq!(ListNew.required_arg_types(), vec![]);
        assert_eq!(ListCons.required_arg_types(), vec![Type::Any, Type::list_of_any()]);
        assert_eq!(ListHead.required_arg_types(), vec![Type::list_of_any()]);
        assert_eq!(ListTail.required_arg_types(), vec![Type::list_of_any()]);
        assert_eq!(ListLen.required_arg_types(), vec![Type::list_of_any()]);
    }

    #[test]
    fn test_required_arg_types_vector() {
        use Operator::*;
        assert_eq!(VectorNew.required_arg_types(), vec![]);
        assert_eq!(VectorGet.required_arg_types(), vec![Type::vector_of_any(), Type::Int]);
        assert_eq!(VectorSet.required_arg_types(), vec![Type::vector_of_any(), Type::Int, Type::Any]);
        assert_eq!(VectorLen.required_arg_types(), vec![Type::vector_of_any()]);
    }

    #[test]
    fn test_required_arg_types_string() {
        use Operator::*;
        assert_eq!(StringConcat.required_arg_types(), vec![Type::String, Type::String]);
        assert_eq!(StringLen.required_arg_types(), vec![Type::String]);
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
        for op in [Lt, Gt, Le, Ge, Eq, Ne, And, Or] {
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
            assert_eq!(op.result_type(&[Type::Bottom, Type::Bottom]), Type::Int,
                "{:?} [Bottom,Bottom] -> Int (all-Bottom defaults to Int)", op);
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
                   Type::vector_of_any(), Type::map_of_any(), Type::set_of_any()] {
            assert_eq!(Rep::canonical(&ty), Rep::Boxed, "{ty} must be Boxed-canonical");
        }
        for ty in [Int, Float, Bool, Numeric] {
            assert_eq!(Rep::canonical(&ty), Rep::Native, "{ty} must be Native-canonical");
        }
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