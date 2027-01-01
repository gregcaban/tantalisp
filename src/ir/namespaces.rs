use std::collections::HashMap;
use crate::ffi::ffi_types::CType;

use crate::{ir::{ir_types::{Operator, SymbolId, Type, TypeId, ground_types}, method_table::{MethodEntry, MethodId}}, macro_expander::MacroDef};

/// A user type definition (`deftype`, later `defsum`/`defprotocol`). Indexed
/// by `TypeId` in `Namespaces::type_defs`; names live in `Namespace::types`
/// as stored `Type` values (the indirection is inside the `Type`, which is
/// what makes recursive types like `(deftype Tree [kids@(list Tree)])` work).
pub enum TypeDef {
    /// `sum` is the owning sum when this record was registered as a `defsum`
    /// variant, `None` for plain `deftype` records. It lives HERE, not just in
    /// `Type::Record`, so `record_type` can derive it — the "same `tid` ⇒ same
    /// `sum`" invariant is structural, not caller-discipline.
    Record { name: String, fields: Vec<(String, Type)>, sum: Option<TypeId> },
    /// A protocol declaration. `params` are its type variables (empty for
    /// non-parametric protocols like `Show`; kept an ordered list so
    /// constructor-kinded params stay an additive extension — the HKT note).
    /// `methods` are (name, id) pairs — the declared sigs live on the
    /// `MethodEntry` the id resolves to, not duplicated here.
    Protocol { name: String, params: Vec<String>, methods: Vec<(String, MethodId)> },
    /// A sum type (`defsum`) — the closed set of variant record `TypeId`s.
    Sum { name: String, variants: Vec<TypeId> },
    /// A `defnativestruct`: C memory, not boxed lisp fields. `offsets` are
    /// byte offsets computed once at definition (ffi::layout) so every access
    /// site reads the same numbers. Zero fields is the opaque handle form.
    CStruct { name: String, fields: Vec<(String, CType)>, offsets: Vec<u64>, size: u64, align: u64 },
}

impl TypeDef {
    pub fn name(&self) -> &str {
        match self {
            TypeDef::Record { name, .. } => name,
            TypeDef::Protocol { name, .. } => name,
            TypeDef::Sum { name, .. } => name,
            TypeDef::CStruct { name, .. } => name,
        }
    }
}

pub const DEFAULT_NAMESPACE_NAME: &str = "user";
pub const CORE_NAMESPACE_NAME: &str = "core";

pub struct Namespace {
    pub name: String,
    pub defs: HashMap<String, SymbolId>,
    pub aliases: HashMap<String, String>,
    pub types: HashMap<String, Type>,
    pub referred_syms: HashMap<String, String>,
    pub macros: HashMap<String, MacroDef>,
    pub referred_nss: Vec<String>,
}

impl Namespace {
    pub fn new(name: &str) -> Namespace {
        Self {
            name: name.to_string(),
            defs: HashMap::new(),
            aliases: HashMap::new(),
            types: HashMap::new(),
            referred_syms: HashMap::new(),
            macros: HashMap::new(),
            referred_nss: Vec::new(),
        }
    }

    pub fn resolve(&self, name: &str, namespaces: &HashMap<String, Namespace>) -> Option<SymbolId> { 
        // Symbol resolution order
        // 1. Namespace's own symbols
        if let Some(&id) = self.defs.get(name) { return Some(id); }

        // 2. explicit symbol referrs 
        if let Some(source_ns) = self.referred_syms.get(name) {
            if let Some(&id) = namespaces.get(source_ns)?.defs.get(name) { 
                return Some(id);
            }
        }

        // 3. all referred namespaces, iterate in reverse to give last referred namespace wins 
        for ns_name in self.referred_nss.iter().rev() {
            if let Some(&id) = namespaces.get(ns_name).and_then(|n| n.defs.get(name))  {
                return Some(id);
            }
        }

        None
    }

    pub fn resolve_type(&self, name: &str, namespaces: &HashMap<String, Namespace>) -> Option<Type> {
        // 1. Namespace's own types
        if let Some(ty) = self.types.get(name) { return Some(ty.clone()); }

        // 2. explicit refered type
        if let Some(source_ns) = self.referred_syms.get(name) {
            if let Some(ty) = namespaces.get(source_ns)?.types.get(name) {
                return Some(ty.clone());
            }
        }

        // 3. for all referred namespace, iterate in reverse order, so that last referred one wins
        for ns_name in self.referred_nss.iter().rev() {
            if let Some(ty) = namespaces.get(ns_name)?.types.get(name) {
                return Some(ty.clone());
            }
        }
        // 4. Not found
        None
    }

    pub fn resolve_macro<'a>(&'a self, name: &str, namespaces: &'a HashMap<String, Namespace>) -> Option<&'a MacroDef> {
        if let Some(m) = self.macros.get(name) {
            return Some(m);
        }
        // 2. explicit symbol referrs 
        if let Some(source_ns_name) = self.referred_syms.get(name) {
            if let Some(def) = namespaces.get(source_ns_name)?.macros.get(name) {
                return Some(def);
            }
        }

        // 3. all referred namespaces, iterate in reverse to give last referred namespace wins 
        for ns_name in self.referred_nss.iter().rev() {
            if let Some(def) = namespaces.get(ns_name)?.macros.get(name) {
                return Some(def);
            }
        }
        None
    }

    pub fn define(&mut self, name: &str, sym_id: SymbolId) {
        self.defs.insert(name.to_string(), sym_id);
    }

    pub fn define_macro(&mut self, name: &str, macro_def: MacroDef) {
        self.macros.insert(name.to_string(), macro_def);
    }

    pub fn refer_all_silent(&mut self, source_ns: &str) {
      if !self.referred_nss.iter().any(|n| n == source_ns) {
          self.referred_nss.push(source_ns.to_string());
      }
  }

    pub fn refer_all(&mut self, source_ns: &str, namespaces: &HashMap<String, Namespace>) {
        // check for symbol collisions and print a warning if found any
        if let Some(source) = namespaces.get(source_ns) {
            for name in source.defs.keys() {
                let existing_source = if self.defs.contains_key(name) {
                    Some(format!("local def in #{}/{}", self.name, name))
                } else if let Some(s) = self.referred_syms.get(name) {
                    Some(format!("#{}/{}", s, name))
                } else {
                    // walk referred_nss in reverse (current resolution order)
                    self.referred_nss.iter().rev()
                        .find(|n| namespaces.get(*n).and_then(|n| n.defs.get(name)).is_some())
                        .map(|n| format!("#{}/{}", n, name))
                };
                if let Some(src) = existing_source {
                    eprintln!(
                        "WARNING: {} already refers to {} in namespace {}, \
                        being replaced by #{}/{}",
                        name, src, self.name, source_ns, name
                    );
                }
            }
        }


        self.refer_all_silent(source_ns)
        
    }

    pub fn resolve_alias(&self, alias: &str) -> Option<&str> {
        self.aliases
            .get(alias)
            .map(|s| s.as_str())
    }
}


pub struct Namespaces {
    pub(crate) namespaces: HashMap<String, Namespace>,
    pub(crate) current_name: String,
    symbol_names: HashMap<String, SymbolId>,
    next_symbol_id: u32,
    /// Method DEFINITIONS, flat and id-keyed (§8.1.1): `SymbolId` already
    /// encodes `(ns, name)`, and the runtime dispatch path holds a bare
    /// `MethodId` with no namespace context — a per-namespace map could only
    /// answer that with a scan. Scoping/visibility stay in `Namespace::defs`,
    /// which name-based resolution already walks.
    methods: HashMap<MethodId, MethodEntry>,
    /// Type DEFINITIONS, a `TypeId`-indexed arena (user-defined-types §5.1,
    /// ownership decided 2026-08-07: here beside the interner, not on
    /// `CompilationState`). Definitions only — scoping is `Namespace::types`.
    type_defs: Vec<TypeDef>,
    /// The `implements(T, protocol) -> bound type args` relation (§9.4) —
    /// Phase B's one underlying fact, keyed by the protocol's `TypeId`.
    /// EXPLICIT rather than reconstructed from dispatch rows: an adopted
    /// entry mixes per-op builtin rows with user rows and the reconstruction
    /// is fragile. Appended by `extend-type`, seeded where builtin rows are
    /// created (protocol adoption, deftype's auto-`Counted`).
    ///
    /// The Top-type registration (`extend-type Any …`) deliberately does NOT
    /// land here: it lives in the entry's fallback slot, so `satisfies?`
    /// reads "has a SPECIFIC impl" rather than Clojure's
    /// everything-satisfies-once-Object-is-extended.
    implements: HashMap<TypeId, Vec<ProtocolImpl>>,
}

/// One row of the `implements` relation: the implementing type and the
/// protocol type arguments bound for it (`(extend-type Range3 (Seq Int) …)`
/// binds `[Int]`). Builtin seeds bind `Any` — they know no element type.
pub struct ProtocolImpl {
    pub ty: Type,
    pub args: Vec<Type>,
}

impl Namespaces {
    pub fn new(current: &str) -> Namespaces {
        let mut nss = Self {
            namespaces: HashMap::new(),
            current_name: current.to_string(),
            symbol_names: HashMap::new(),
            next_symbol_id: 0,
            methods: HashMap::new(),
            type_defs: Vec::new(),
            implements: HashMap::new(),
        };
        // Auto-create the core namespace (special forms + primops registered as
        // sentinels) so resolve fallthroughs to core succeed.
        nss.init_core_namespace();

        // Create the requested current namespace (unless it IS core).
        if current != CORE_NAMESPACE_NAME {
            nss.create_namespace(current);
        }

        nss
    }


    /// By id — the runtime dispatch path and any site already holding a
    /// `SymbolId` (e.g. the `Operator → core symbol` step at the inference
    /// sites). One hash hit; no namespace context needed.
    pub fn method_entry(&self, id: MethodId) -> Option<&MethodEntry> {
        self.methods.get(&id)
    }

    pub fn method_entry_mut(&mut self, id: MethodId) -> Option<&mut MethodEntry> {
        self.methods.get_mut(&id)
    }

    /// Register a method definition under an interned id. Erroring on an
    /// existing entry is §14.3's same-namespace collision rule: two protocols
    /// in one namespace declaring the same method name cannot both be
    /// represented (the sig is single-valued), so the second must fail loudly
    /// rather than silently win.
    pub fn define_method(&mut self, id: MethodId, entry: MethodEntry) -> Result<(), String> {
        if let Some(existing) = self.methods.get(&id) {
            return Err(format!(
                "method '{}' is already declared in this namespace ({})",
                self.symbol_name(id).unwrap_or("?"),
                match existing.kind {
                    crate::ir::method_table::MethodKind::Operator(_) => "as a builtin operator",
                    crate::ir::method_table::MethodKind::Protocol(_) => "by another protocol",
                }));
        }
        self.methods.insert(id, entry);
        Ok(())
    }

    /// `define_method` with the ADOPTION rule (SP1 c2, the core.tlsp
    /// bootstrap): a protocol declaring a method whose name already has a
    /// builtin OPERATOR entry adopts that entry — the kind becomes
    /// `Protocol(tid)` (which is what reroutes call sites from PrimOp to
    /// MethodCall), the declared sig replaces the operator sig, and the
    /// seeded rows are kept — except an all-`Any` catch-all shape, which is
    /// replaced by per-builtin-type rows (`builtin_dispatch_rows`) so the
    /// dynamic tier stays reachable. Any cached eta wrapper and Top-type impl
    /// survive. Protocol-over-protocol stays a hard error (§14.3).
    pub fn define_or_adopt_method(&mut self, id: MethodId, entry: MethodEntry) -> Result<(), String> {
        use crate::ir::method_table::{MethodKind, builtin_dispatch_rows};
        let Some(existing) = self.methods.get(&id) else {
            self.methods.insert(id, entry);
            return Ok(());
        };
        let MethodKind::Operator(op) = existing.kind else {
            return Err(format!(
                "method '{}' is already declared in this namespace by another protocol",
                self.symbol_name(id).unwrap_or("?")));
        };
        if existing.sig.params.len() != entry.sig.params.len() {
            return Err(format!(
                "method '{}' cannot adopt builtin operator {:?}: arity {} vs declared {}",
                self.symbol_name(id).unwrap_or("?"), op,
                existing.sig.params.len(), entry.sig.params.len()));
        }
        let arity = entry.sig.params.len();
        let is_catch_all = existing.impls.iter()
            .all(|mi| mi.dispatch.iter().all(|t| *t == crate::ir::ir_types::Type::Any));
        // Three shapes, and the catch-all splits into two of them. A
        // receiver-dispatched op (`first`, `count`) trades its catch-all for
        // per-receiver rows, so an unmatched receiver falls through to the
        // dynamic tier. A TOTAL op (`=`) has no receiver to enumerate: its
        // catch-all moves to `default_intrinsic`, out of dispatch's sight, so
        // abstract args go dynamic and concrete ones with no user row still
        // land on the builtin. Concrete seeded rows (arithmetic) are kept.
        let (impls, default_intrinsic) = if !is_catch_all {
            (existing.impls.clone(), None)          // arithmetic: concrete rows kept
        } else if let Some(rows) = builtin_dispatch_rows(&op, arity) {
            (rows, None)                            // collections: rebuilt per receiver
        } else {
            (vec![], Some(op))                      // equality: total, so no rows at all
        };
        // The operator keeps its authority unless its rows were REBUILT. That
        // rebuild is the deliberate move to a per-receiver dispatch story whose
        // unmatched arm is the dynamic tier, and shortcutting past it would
        // starve exactly the case it exists for. Rows kept and no-rows-at-all
        // both leave the operator as the thing that answers.
        let rebuilt_rows = is_catch_all && default_intrinsic.is_none();
        let adopted = MethodEntry {
            kind: entry.kind,
            sig: entry.sig,
            impls,
            fallback: existing.fallback,
            eta: existing.eta,
            // Phase O: the surviving rows are incomplete next to the PrimOp
            // they stand for (mixed numerics, boxed operands), so consumers
            // must keep emitting the operator until a user registers
            // something — see `intrinsic_only`.
            intrinsic_core: (!rebuilt_rows).then_some(op),
            default_intrinsic,
        };
        // Seed the implements relation from the surviving builtin rows: the
        // types the operator already serves are exactly the types that
        // implement the protocol now adopting it (§9.4 — "seeded for builtins
        // when core.tlsp's declarations adopt operator entries"). Element
        // types are unknown here, so the bindings are `Any`.
        if let MethodKind::Protocol(ptid) = adopted.kind {
            let receivers: Vec<Type> = adopted.impls.iter()
                .filter_map(|mi| mi.dispatch.first().cloned())
                .collect();
            for recv in receivers {
                self.register_implements_unbound(ptid, recv);
            }
        }
        self.methods.insert(id, adopted);
        Ok(())
    }

    /// By name — 3-tier namespace resolution, then the id lookup. The id is
    /// returned alongside the entry so callers can come back for a `&mut`
    /// (e.g. to cache the fallback wrapper) without re-resolving.
    pub fn resolve_method(&self, ns: &str, name: &str) -> Option<(MethodId, &MethodEntry)> {
        let ns = if ns.is_empty() { self.current_name.as_str() } else { ns };
        let sym_id = self.resolve_fqs(ns, name)?;
        Some((sym_id, self.methods.get(&sym_id)?))
    }

    // --- type definitions (the TypeId arena) -----------------------------

    /// Allocate a fresh `TypeId` for a definition. Scoping is separate: the
    /// caller inserts the name into `Namespace::types` (via `define_type`).
    pub fn add_type_def(&mut self, def: TypeDef) -> TypeId {
        let tid = TypeId(self.type_defs.len() as u32);
        self.type_defs.push(def);
        tid
    }

    pub fn type_def(&self, tid: TypeId) -> Option<&TypeDef> {
        self.type_defs.get(tid.0 as usize)
    }

    /// For the recursive-deftype two-step: register the name with empty
    /// fields, read the field types (which may mention it), then patch.
    pub fn type_def_mut(&mut self, tid: TypeId) -> Option<&mut TypeDef> {
        self.type_defs.get_mut(tid.0 as usize)
    }

    /// The ONE constructor for `Type::Record` values — upholds the variant's
    /// invariant that `sum` is a function of `tid` by DERIVING it from the
    /// registered `TypeDef::Record` (fixed at definition time; `None` for
    /// `deftype` records, `Some` for `defsum` variants).
    pub fn record_type(&self, tid: TypeId) -> Type {
        let sum = match self.type_def(tid) {
            Some(TypeDef::Record { sum, .. }) => *sum,
            _ => {
                debug_assert!(false, "record_type for unregistered/non-record {tid:?}");
                None
            }
        };
        Type::Record { tid, sum }
    }

    /// The `Type` for a sum definition, with the same registration guard.
    pub fn sum_type(&self, tid: TypeId) -> Type {
        debug_assert!(matches!(self.type_def(tid), Some(TypeDef::Sum { .. })),
            "sum_type for a non-sum {tid:?}");
        Type::SumT(tid)
    }

    // --- the implements relation (§9.4) -----------------------------------

    /// Record `ty implements ptid` with the given bound protocol type args.
    /// Re-registration of the same type replaces (last wins), mirroring
    /// `extend-type`'s dispatch-row rule. `Any` targets are rejected by the
    /// callers, not here — see the field comment.
    pub fn register_implements(&mut self, ptid: TypeId, ty: Type, args: Vec<Type>) {
        let rows = self.implements.entry(ptid).or_default();
        if let Some(pos) = rows.iter().position(|r| r.ty == ty) {
            rows[pos] = ProtocolImpl { ty, args };
        } else {
            rows.push(ProtocolImpl { ty, args });
        }
    }

    /// `register_implements` for a seed that knows no element type: every
    /// protocol parameter binds `Any`.
    pub fn register_implements_unbound(&mut self, ptid: TypeId, ty: Type) {
        let arity = match self.type_def(ptid) {
            Some(TypeDef::Protocol { params, .. }) => params.len(),
            _ => 0,
        };
        self.register_implements(ptid, ty, vec![Type::Any; arity]);
    }

    /// Does `ty` implement `ptid`, and with which type arguments? Matching is
    /// subtyping (`List(Int)` satisfies a `List(Any)` registration), and the
    /// MOST SPECIFIC registration answers — the same most-specific-wins rule
    /// dispatch uses, so the answer agrees with what a call would select.
    pub fn implements(&self, ty: &Type, ptid: TypeId) -> Option<&[Type]> {
        let rows = self.implements.get(&ptid)?;
        let mut best: Option<&ProtocolImpl> = None;
        for row in rows.iter().filter(|r| ty.is_subtype_of(&r.ty)) {
            best = match best {
                Some(b) if b.ty.is_subtype_of(&row.ty) => Some(b),
                _ => Some(row),
            };
        }
        best.map(|r| r.args.as_slice())
    }

    /// Register a type name in the CURRENT namespace (mirrors `define_symbol`).
    pub fn define_type(&mut self, name: &str, ty: Type) {
        if let Some(ns) = self.current_mut() {
            ns.types.insert(name.to_string(), ty);
        }
    }

    /// `Display` for types that can name records — bare `Display` prints
    /// `#<record:N>` because it cannot see the def table.
    /// `display_type` with its indefinite article: "an Int", "a String".
    pub fn display_type_with_article(&self, ty: &Type) -> String {
        let name = self.display_type(ty);
        let article = if name.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
        format!("{article} {name}")
    }

    pub fn display_type(&self, ty: &Type) -> String {
        match ty {
            Type::Atom(elem) => format!("Atom<{}>", self.display_type(elem)),
            Type::Record { tid, .. } => self.type_def(*tid)
                .map(|d| d.name().to_string())
                .unwrap_or_else(|| format!("#<record:{}>", tid.0)),
            Type::SumT(tid) => self.type_def(*tid)
                .map(|d| d.name().to_string())
                .unwrap_or_else(|| format!("#<sum:{}>", tid.0)),
            Type::CPtr(Some(tid)) => self.type_def(*tid)
                .map(|d| format!("(Ptr {})", d.name()))
                .unwrap_or_else(|| format!("#<cptr:{}>", tid.0)),
            Type::Protocol(tid, args) => {
                let name = self.type_def(*tid)
                    .map(|d| d.name().to_string())
                    .unwrap_or_else(|| format!("#<protocol:{}>", tid.0));
                if args.is_empty() {
                    name
                } else {
                    let shown: Vec<String> = args.iter().map(|a| self.display_type(a)).collect();
                    format!("({} {})", name, shown.join(" "))
                }
            }
            Type::List(e) => format!("List<{}>", self.display_type(e)),
            Type::Vector(e) => format!("Vector<{}>", self.display_type(e)),
            Type::Set(e) => format!("Set<{}>", self.display_type(e)),
            Type::Map(k, v) => format!("Map<{},{}>", self.display_type(k), self.display_type(v)),
            Type::Union(ts) => format!("({})",
                ts.iter().map(|t| self.display_type(t)).collect::<Vec<_>>().join(" | ")),
            Type::Function { params, return_type } => format!("({}) -> {}",
                params.iter().map(|t| self.display_type(t)).collect::<Vec<_>>().join(", "),
                self.display_type(return_type)),
            other => other.to_string(),
        }
    }

    pub fn create_namespace(&mut self, name: &str) -> &mut Namespace {
        if !self.namespaces.contains_key(name) {
            // create new ns if it doesn't exist
            let mut ns = Namespace::new(name);
            ns.refer_all_silent(CORE_NAMESPACE_NAME);
            self.namespaces.insert(name.to_string(), ns);
        }
        self.namespaces.get_mut(name).unwrap() //we checked if it exists and inserted above
    }

    pub fn exists(&self, name: &str) -> bool {
        self.namespaces.contains_key(name)
    }

    /// Wholesale-refer `source` into `target`. Handles the split borrow internally
    /// by temporarily removing `target` from the map while `refer_all` reads from it.
    pub fn refer_into(&mut self, target: &str, source: &str) {
        let Some(mut target_ns) = self.namespaces.remove(target) else { return };
        target_ns.refer_all(source, &self.namespaces);
        self.namespaces.insert(target.to_string(), target_ns);
    }

    pub fn alias_ns(&mut self, alias_name: &str, alias_target:&str) {
        if let Some(current) = self.current_mut() {
            current.aliases.insert(alias_name.to_string(), alias_target.to_string());
        }
    }

    pub fn refer_symbols(&mut self, source_ns: &str, referred_syms: Vec<String>)  {
        if let Some(current) = self.current_mut() {
            for sym in referred_syms {
                current.referred_syms.insert(sym, source_ns.to_string());
            }
        }
    }

    pub fn new_default() -> Namespaces {
        Self::new(DEFAULT_NAMESPACE_NAME)
    }

    pub fn is_current(&self, ns: &str) -> bool {
        ns.is_empty() || ns == &self.current_name
    }

    pub fn set_current(&mut self, ns: &str) {
        self.current_name = ns.to_string();
    }

    pub fn current(&self) -> Option<&Namespace> {
        self.namespaces.get(&self.current_name)
    }

    pub fn current_mut(&mut self) -> Option<&mut Namespace> {
        self.namespaces.get_mut(&self.current_name)
    }
    
    pub fn define_symbol(&mut self, name: &str, id: SymbolId) {
        if let Some(ns) = self.current_mut() {
            ns.define(name, id);
        }
    }

    pub fn define_qualified_symbol(&mut self, ns: &str, name: &str, id: SymbolId) {
        if let Some(ns) = self.namespaces.get_mut(ns) {
            ns.define(name, id);
        }
    }

    pub fn define_macro(&mut self, name: &str, id: MacroDef) {
        if let Some(ns) = self.current_mut() {
            ns.define_macro(name, id);
        }
    }

    pub fn define_qualified_macro(&mut self, ns: &str, name: &str, def: MacroDef) {
        if let Some(ns) = self.namespaces.get_mut(ns) {
            ns.define_macro(name, def);
        }
    }

    pub fn resolve_alias(&self, alias: &str) -> Option<&str> {
        self.current()?
            .aliases
            .get(alias)
            .map(|s| s.as_str())
    }

    pub fn resolve(&self, name: &str) -> Option<SymbolId> { 
        self.resolve_fqs(&self.current_name, name)
    }

    pub fn resolve_fqs(&self, ns: &str, name:&str) -> Option<SymbolId> {
        let n = self.namespaces.get(ns)?;
        n.resolve(name, &self.namespaces)
    }

    pub fn resolve_type(&self, name:&str) -> Option<Type> {
        let n = self.current()?;
        n.resolve_type(name, &self.namespaces)
    }

    pub fn resolve_type_fqn(&self, ns:&str, name:&str) -> Option<Type> {
        let n = self.namespaces.get(ns)?;
        n.resolve_type(name, &self.namespaces)
    }

    /// The macro `name` defined in namespace `ns` itself (no refers).
    pub fn macro_def_mut(&mut self, ns: &str, name: &str) -> Option<&mut MacroDef> {
        self.namespaces.get_mut(ns)?.macros.get_mut(name)
    }

    pub fn resolve_macro<'a>(&'a self, name: &str) -> Option<&'a MacroDef> {
        let current_ns = self.current()?;
        current_ns.resolve_macro(name, &self.namespaces)
    }

    pub fn is_macro_sym(&self, ns: &str, name: &str) -> bool {
        if ns.is_empty()  { 
            self.resolve_macro(name).is_some()
        } else {   
            self.resolve_macro_fqs(ns, name).is_some() 
        }
    }

    pub fn resolve_macro_fqs<'a>(&'a self, ns: &str, name: &str) -> Option<&'a MacroDef> {
        let n = self.namespaces.get(ns)?;
        n.resolve_macro(name, &self.namespaces)
    }

    fn init_core_namespace(&mut self) {
        let core_ns = Namespace::new(CORE_NAMESPACE_NAME);    
        self.namespaces.insert(CORE_NAMESPACE_NAME.to_string(), core_ns);
        let core = self
            .namespaces
            .get_mut(CORE_NAMESPACE_NAME)
            .expect("{CORE_NAMESPACE_NAME} ns was just inserted");

        for (name, ty) in ground_types() {
            core.types.insert(name.to_string(), ty);
        }
        for (name, op) in Operator::primop_names() {
            let sym_id = self
                .resolve_or_intern(CORE_NAMESPACE_NAME, name)
                .expect("{CORE_NAMESPACE_NAME} ns was just inserted");

            // Aliases ("first"/"head"/"car") intern distinct core symbols but
            // all map to the same operator entry shape.
            self.methods.insert(sym_id, op.into());
        }
    }
    
    pub fn resolve_or_intern(&mut self, ns: &str, name:&str) -> Option<SymbolId> {
        let ns = if ns.is_empty() { self.current_name.as_str() } else { ns };

        let n =  self.namespaces.get_mut(ns)?;

        let id = *self.symbol_names
            .entry(format!("{ns}/{name}"))
            .or_insert_with(|| {
                let id = SymbolId(self.next_symbol_id);
                self.next_symbol_id += 1;
                id
            });
        n.define(name, id); 
        Some(id)
        
    }

    pub fn symbol_name(&self, id: SymbolId) -> Option<&str> {
        self.symbol_names
            .iter()
            .find(|&(_, v)| *v == id)
            .map(|(k, _)| k.as_str())
    }

}

#[cfg(test)]
mod namespaces_tests {
    use super::*;

    #[test]
    fn resolve_or_intern_is_idempotent_and_normalizes_empty_ns() {
        let mut nss = Namespaces::new_default();
        let a = nss.resolve_or_intern("", "x").expect("current ns must exist");
        let b = nss.resolve_or_intern("user", "x").expect("explicit user ns must exist");
        assert_eq!(a, b, "empty ns must normalize to current, reusing the same id");
        assert_eq!(nss.resolve_fqs("user", "x"), Some(a), "interned symbol must have its defs entry");
        assert_eq!(nss.symbol_name(a), Some("user/x"));
    }

    #[test]
    fn resolve_or_intern_missing_namespace_is_an_atomic_noop() {
        let mut nss = Namespaces::new_default();
        let a = nss.resolve_or_intern("", "a").unwrap();
        assert!(nss.resolve_or_intern("nope", "x").is_none(), "missing namespace must not intern");
        let b = nss.resolve_or_intern("", "b").unwrap();
        assert_eq!(b.0, a.0 + 1, "failed intern must not consume an id");
        assert_eq!(nss.symbol_name(SymbolId(b.0 + 1)), None, "failed intern must not leave an interner entry");
    }
}

#[cfg(test)]
mod type_def_tests {
    use super::*;

    #[test]
    fn register_lookup_and_display_a_record_type() {
        let mut nss = Namespaces::new_default();
        let tid = nss.add_type_def(TypeDef::Record {
            name: "Point".to_string(),
            fields: vec![("x".to_string(), Type::Int), ("y".to_string(), Type::Int)],
            sum: None,
        });
        let ty = nss.record_type(tid);
        nss.define_type("Point", ty.clone());

        assert_eq!(nss.type_def(tid).unwrap().name(), "Point");
        assert_eq!(nss.resolve_type("Point"), Some(ty.clone()), "name resolves through Namespace::types");
        assert_eq!(nss.display_type(&ty), "Point");
        assert_eq!(nss.display_type(&Type::list(ty)), "List<Point>", "containers display through");
    }

    #[test]
    fn recursive_two_step_patches_fields_after_registration() {
        // (deftype Tree [value@Int kids@(list Tree)]) — the name must exist
        // before its own field types can be read.
        let mut nss = Namespaces::new_default();
        let tid = nss.add_type_def(TypeDef::Record { name: "Tree".to_string(), fields: vec![], sum: None });
        let tree_ty = nss.record_type(tid);
        nss.define_type("Tree", tree_ty.clone());

        let kids_ty = Type::list(nss.resolve_type("Tree").expect("self-reference must resolve"));
        match nss.type_def_mut(tid).unwrap() {
            TypeDef::Record { fields, .. } => {
                *fields = vec![("value".to_string(), Type::Int), ("kids".to_string(), kids_ty.clone())];
            }
            _ => panic!("expected a record def"),
        }

        match nss.type_def(tid).unwrap() {
            TypeDef::Record { fields, .. } => {
                assert_eq!(fields[1].1, Type::list(tree_ty), "no infinite structure — the field holds the id");
            }
            _ => panic!("expected a record def"),
        }
    }

    #[test]
    fn distinct_registrations_get_distinct_ids() {
        // REPL redefinition semantics build on this: re-registering a name
        // allocates a fresh TypeId; old instances keep the old identity.
        let mut nss = Namespaces::new_default();
        let a = nss.add_type_def(TypeDef::Record { name: "P".to_string(), fields: vec![], sum: None });
        let b = nss.add_type_def(TypeDef::Record { name: "P".to_string(), fields: vec![], sum: None });
        assert_ne!(a, b);
        assert_ne!(nss.record_type(a), nss.record_type(b), "nominal identity is the id, not the name");
    }

    #[test]
    fn implements_orders_record_below_sumt_below_any() {
        // §11.3: the most-specific registration answers, and with the
        // Record <: SumT arm that ordering is Record(v) < SumT(s) < Any.
        let mut nss = Namespaces::new_default();
        let ptid = nss.add_type_def(TypeDef::Protocol {
            name: "Describe".to_string(), params: vec![], methods: vec![] });
        let sum_tid = nss.add_type_def(TypeDef::Sum { name: "Shape".to_string(), variants: vec![] });
        let circle = nss.add_type_def(TypeDef::Record {
            name: "Circle".to_string(), fields: vec![], sum: Some(sum_tid) });

        nss.register_implements(ptid, Type::Any, vec![Type::Bool]);
        assert_eq!(nss.implements(&nss.record_type(circle), ptid), Some(&[Type::Bool][..]));
        nss.register_implements(ptid, nss.sum_type(sum_tid), vec![Type::Int]);
        assert_eq!(nss.implements(&nss.record_type(circle), ptid), Some(&[Type::Int][..]),
            "SumT registration beats Any for a member variant");
        nss.register_implements(ptid, nss.record_type(circle), vec![Type::Float]);
        assert_eq!(nss.implements(&nss.record_type(circle), ptid), Some(&[Type::Float][..]),
            "the variant's own registration is most specific");
        assert_eq!(nss.implements(&Type::SumT(sum_tid), ptid), Some(&[Type::Int][..]),
            "the sum itself answers through its own row, not the variant's");
    }

    #[test]
    fn record_type_derives_sum_membership_from_the_def() {
        // The "same tid ⇒ same sum" invariant is structural: `sum` lives on
        // the TypeDef and `record_type` reads it — callers cannot disagree.
        let mut nss = Namespaces::new_default();
        let sum_tid = nss.add_type_def(TypeDef::Sum { name: "Shape".to_string(), variants: vec![] });
        let circle = nss.add_type_def(TypeDef::Record {
            name: "Circle".to_string(), fields: vec![], sum: Some(sum_tid) });
        let plain = nss.add_type_def(TypeDef::Record {
            name: "Point".to_string(), fields: vec![], sum: None });

        assert_eq!(nss.record_type(circle), Type::Record { tid: circle, sum: Some(sum_tid) });
        assert_eq!(nss.record_type(plain), Type::Record { tid: plain, sum: None });
        assert_eq!(nss.sum_type(sum_tid), Type::SumT(sum_tid));
        assert!(nss.record_type(circle).is_subtype_of(&nss.sum_type(sum_tid)));

        nss.define_type("Shape", nss.sum_type(sum_tid));
        assert_eq!(nss.display_type(&Type::SumT(sum_tid)), "Shape");
    }
}

#[cfg(test)]
mod implements_registry_tests {
    use super::*;

    fn proto(nss: &mut Namespaces, name: &str, params: &[&str]) -> TypeId {
        let tid = nss.add_type_def(TypeDef::Protocol {
            name: name.to_string(),
            params: params.iter().map(|s| s.to_string()).collect(),
            methods: vec![],
        });
        nss.define_type(name, Type::Protocol(tid, vec![]));
        tid
    }

    #[test]
    fn registration_is_looked_up_by_subtyping_not_equality() {
        // A `List(Any)` seed answers for every list — the same relation
        // dispatch rows use, so the probe agrees with what a call selects.
        let mut nss = Namespaces::new_default();
        let seq = proto(&mut nss, "Seq", &["T"]);
        nss.register_implements(seq, Type::list_of_any(), vec![Type::Any]);

        assert_eq!(nss.implements(&Type::list(Type::Int), seq), Some(&[Type::Any][..]));
        assert_eq!(nss.implements(&Type::Int, seq), None);
        assert_eq!(nss.implements(&Type::vector_of_any(), seq), None);
    }

    #[test]
    fn the_most_specific_registration_answers() {
        // Registration order must not decide: `Array(Int)` beats a broader
        // row whichever way round they were registered.
        let mut nss = Namespaces::new_default();
        let red = proto(&mut nss, "Reducible", &["T"]);
        nss.register_implements(red, Type::Any, vec![Type::Bool]); // stand-in for a broad row
        nss.register_implements(red, Type::list(Type::Int), vec![Type::Int]);
        nss.register_implements(red, Type::list_of_any(), vec![Type::Any]);

        assert_eq!(nss.implements(&Type::list(Type::Int), red), Some(&[Type::Int][..]),
            "the narrower List(Int) row wins over List(Any)");
        assert_eq!(nss.implements(&Type::list(Type::String), red), Some(&[Type::Any][..]));
    }

    #[test]
    fn re_registration_replaces_rather_than_shadows() {
        // `extend-type` last-wins, mirroring the dispatch-row rule — a stale
        // binding must not survive to answer a later query.
        let mut nss = Namespaces::new_default();
        let p = proto(&mut nss, "P", &["T"]);
        nss.register_implements(p, Type::String, vec![Type::Int]);
        nss.register_implements(p, Type::String, vec![Type::Char]);
        assert_eq!(nss.implements(&Type::String, p), Some(&[Type::Char][..]));
    }

    #[test]
    fn unbound_seeds_bind_one_any_per_protocol_parameter() {
        let mut nss = Namespaces::new_default();
        let parametric = proto(&mut nss, "Two", &["K", "V"]);
        let plain = proto(&mut nss, "Show", &[]);
        nss.register_implements_unbound(parametric, Type::String);
        nss.register_implements_unbound(plain, Type::String);
        assert_eq!(nss.implements(&Type::String, parametric), Some(&[Type::Any, Type::Any][..]));
        assert_eq!(nss.implements(&Type::String, plain), Some(&[][..]));
    }

    #[test]
    fn an_unregistered_protocol_answers_nothing() {
        let mut nss = Namespaces::new_default();
        let p = proto(&mut nss, "P", &[]);
        assert_eq!(nss.implements(&Type::Int, p), None);
    }

    #[test]
    fn adopting_a_builtin_operator_seeds_its_receiver_types() {
        // core.tlsp's bootstrap: `(defprotocol (Seq T) (first [s] …))` adopts
        // core/first, and the rows it keeps ARE the membership facts.
        use crate::ir::method_table::{MethodEntry, MethodKind, MethodSignature};
        let mut nss = Namespaces::new_default();
        let seq = proto(&mut nss, "Seq", &["T"]);
        let mid = nss.resolve_method(CORE_NAMESPACE_NAME, "first").expect("first must exist").0;
        nss.define_or_adopt_method(mid, MethodEntry::declared(
            MethodKind::Protocol(seq),
            MethodSignature { params: vec![Type::Any], return_type: Type::Any },
        )).expect("adoption must succeed");

        assert!(nss.implements(&Type::list(Type::Int), seq).is_some(), "lists implement Seq");
        assert!(nss.implements(&Type::String, seq).is_some(), "strings implement Seq");
        assert!(nss.implements(&Type::Nil, seq).is_some(), "nil-punning gives nil real rows");
        assert!(nss.implements(&Type::Int, seq).is_none(), "Int has no row");
    }

    // --- adoption and the intrinsic shortcut (Phase O) --------------------

    fn adopt(nss: &mut Namespaces, name: &str, arity: usize) -> MethodId {
        use crate::ir::method_table::{MethodEntry, MethodKind, MethodSignature};
        let ptid = proto(nss, &format!("P_{name}"), &[]);
        let mid = nss.resolve_method(CORE_NAMESPACE_NAME, name)
            .unwrap_or_else(|| panic!("{name} must exist")).0;
        nss.define_or_adopt_method(mid, MethodEntry::declared(
            MethodKind::Protocol(ptid),
            MethodSignature { params: vec![Type::Any; arity], return_type: Type::Any },
        )).expect("adoption must succeed");
        mid
    }

    #[test]
    fn adopting_an_arithmetic_operator_keeps_it_answering_as_the_operator() {
        // The Phase O bootstrap: `(defprotocol Arith (+ [a b] …))` reroutes
        // `+`'s call sites to MethodCall, and the seeded [Int,Int]/[Float,Float]
        // rows are kept. Those rows are NARROWER than the PrimOp they stand for
        // — nothing matches `(+ 1 2.5)` — so the operator has to stay the
        // authority until a user registers something.
        let mut nss = Namespaces::new_default();
        let mid = adopt(&mut nss, "+", 2);
        let me = nss.method_entry(mid).expect("entry must survive adoption");

        assert_eq!(me.operator(), None, "the kind flipped to Protocol — call sites reroute");
        assert_eq!(me.intrinsic_only(), Some(Operator::Add), "…but the operator still answers");
    }

    #[test]
    fn adopting_a_collection_operator_opens_its_dispatch_instead() {
        // The contrast that makes the flag necessary rather than derivable:
        // `first`'s catch-all row was REPLACED by per-receiver rows precisely
        // so an unmatched receiver falls through to the dynamic tier. A
        // shortcut back to the PrimOp would starve the user seq types that
        // exist for.
        let mut nss = Namespaces::new_default();
        let mid = adopt(&mut nss, "first", 1);
        let me = nss.method_entry(mid).expect("entry must survive adoption");

        assert_eq!(me.intrinsic_only(), None, "a rebuilt row set is the new authority");
        assert!(me.find_impl(&[Type::list(Type::Int)]).is_some(), "…and it still serves lists");
    }

    #[test]
    fn adoption_carries_a_cached_eta_wrapper_across() {
        // `(reduce + 0 xs)` before `(defprotocol Arith …)` — the wrapper is a
        // compilation cache keyed by nothing but the name, so losing it on
        // adoption would silently mint a duplicate.
        use crate::ir::ir_types::FunctionId;
        let mut nss = Namespaces::new_default();
        let mid = nss.resolve_method(CORE_NAMESPACE_NAME, "+").expect("+ must exist").0;
        nss.method_entry_mut(mid).expect("entry must exist").eta = Some(FunctionId(42));

        adopt(&mut nss, "+", 2);
        let me = nss.method_entry(mid).expect("entry must survive adoption");
        assert_eq!(me.eta, Some(FunctionId(42)), "the wrapper cache survives adoption");
        assert_eq!(me.intrinsic_only(), Some(Operator::Add), "and does not count as an impl");
    }
}

#[cfg(test)]
mod method_resolution_tests {
    use super::*;
    use crate::ir::ir_types::FunctionId;
    use crate::ir::method_table::MethodBody;

    fn op_of(me: &MethodEntry) -> Operator {
        me.operator().expect("expected an operator entry")
    }

    fn fallback_of(nss: &Namespaces, ns: &str, name: &str) -> Option<FunctionId> {
        nss.resolve_method(ns, name).expect("method entry must exist").1.fallback
    }

    // --- population ------------------------------------------------------

    #[test]
    fn core_namespace_is_populated_with_every_builtin_operator() {
        let nss = Namespaces::new_default();
        for (name, op) in Operator::primop_names() {
            let (_, me) = nss
                .resolve_method(CORE_NAMESPACE_NAME, name)
                .unwrap_or_else(|| panic!("core/{name} missing from the method table"));
            assert_eq!(op_of(me), *op, "core/{name} mapped to the wrong operator");
        }
    }

    #[test]
    fn method_ids_are_core_symbols() {
        // The flat table is keyed by interned core ids — every key must be a
        // symbol that core's defs can produce, and a user def must not add one.
        let nss = Namespaces::new_default();
        let core = nss.namespaces.get(CORE_NAMESPACE_NAME).unwrap();
        let core_ids: std::collections::HashSet<_> = core.defs.values().copied().collect();
        for id in nss.methods.keys() {
            assert!(core_ids.contains(id), "method id {id} is not a core symbol");
        }
    }

    // --- resolution ------------------------------------------------------

    #[test]
    fn unqualified_operator_resolves_from_user_through_the_core_refer() {
        let nss = Namespaces::new_default();
        assert_eq!(op_of(nss.resolve_method("", "+").expect("+ must resolve").1), Operator::Add);
        assert_eq!(op_of(nss.resolve_method("user", "*").expect("* must resolve").1), Operator::Mul);
    }

    #[test]
    fn fully_qualified_operator_resolves() {
        let nss = Namespaces::new_default();
        assert_eq!(op_of(nss.resolve_method("core", "-").expect("core/- must resolve").1), Operator::Sub);
    }

    #[test]
    fn resolve_method_and_method_entry_agree() {
        // The two-step contract: name resolution hands out the id that the
        // by-id lookup answers for.
        let nss = Namespaces::new_default();
        let (id, me) = nss.resolve_method("", "+").expect("+ must resolve");
        assert_eq!(op_of(nss.method_entry(id).expect("id lookup must hit")), op_of(me));
    }

    #[test]
    fn unknown_symbol_and_unknown_namespace_resolve_to_nothing() {
        let nss = Namespaces::new_default();
        assert!(nss.resolve_method("", "not-an-operator").is_none());
        assert!(nss.resolve_method("no-such-ns", "+").is_none());
    }

    #[test]
    fn a_plain_def_shadowing_an_operator_name_has_no_method_entry() {
        // `(def my-add ...)` interns a user symbol — resolvable, but not a method.
        let mut nss = Namespaces::new_default();
        nss.resolve_or_intern("", "my-add").unwrap();
        assert!(nss.resolve("my-add").is_some(), "the symbol itself must resolve");
        assert!(nss.resolve_method("", "my-add").is_none(), "a plain def is not a method");
    }

    #[test]
    fn a_fresh_namespace_inherits_core_methods() {
        let mut nss = Namespaces::new_default();
        nss.create_namespace("app");
        nss.set_current("app");
        assert_eq!(op_of(nss.resolve_method("", "+").expect("+ must resolve in app").1), Operator::Add);
    }

    // --- impl selection --------------------------------------------------

    #[test]
    fn resolved_entry_selects_impls_by_argument_types() {
        let nss = Namespaces::new_default();
        let (_, me) = nss.resolve_method("", "+").expect("+ must resolve");
        let int_impl = me.find_impl(&[Type::Int, Type::Int]).expect("Int impl");
        assert_eq!(int_impl.result_type_rep(&[Type::Int, Type::Int]).ty, Type::Int);
        let float_impl = me.find_impl(&[Type::Float, Type::Float]).expect("Float impl");
        assert_eq!(float_impl.result_type_rep(&[Type::Float, Type::Float]).ty, Type::Float);
        assert!(matches!(int_impl.body, MethodBody::Intrinsic(Operator::Add)));
    }

    #[test]
    fn impl_misses_on_unrefined_args_but_the_entry_still_resolves() {
        // This is the pairing the IR builder depends on: no impl for `Any` args,
        // yet the entry proves the symbol is a primop and must lower as one.
        let nss = Namespaces::new_default();
        let (_, me) = nss.resolve_method("", "+").expect("+ must resolve");
        assert!(me.find_impl(&[Type::Any, Type::Any]).is_none());
    }

    #[test]
    fn impl_misses_on_variadic_arity_but_the_entry_still_resolves() {
        let nss = Namespaces::new_default();
        let (_, me) = nss.resolve_method("", "list").expect("list must resolve");
        assert!(me.find_impl(&[Type::Int, Type::Int, Type::Int]).is_none());
    }

    // --- fallback caching -------------------------------------------------

    #[test]
    fn fallback_written_through_the_referring_ns_id_is_globally_visible() {
        // Resolution from the *referring* ns ("user") yields the same core id,
        // so a fallback cached through it is seen from every namespace —
        // otherwise the wrapper would be re-created on every reference.
        let mut nss = Namespaces::new_default();
        assert_eq!(fallback_of(&nss, "", "+"), None);

        let (id, _) = nss.resolve_method("", "+").expect("+ must resolve");
        nss.method_entry_mut(id).expect("entry must exist").fallback = Some(FunctionId(11));

        assert_eq!(fallback_of(&nss, "", "+"), Some(FunctionId(11)), "visible via the referring ns");
        assert_eq!(fallback_of(&nss, "core", "+"), Some(FunctionId(11)), "visible fully qualified");
        assert_eq!(fallback_of(&nss, "", "-"), None, "unrelated operators must be untouched");
    }
}

impl std::fmt::Display for Namespaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "; Namespaces (current: {}), {} symbols",
            self.current_name,
            self.symbol_names.len())?;

        if !self.symbol_names.is_empty() {
            writeln!(f, "; Symbol Table:")?;
            let mut syms: Vec<_> = self.symbol_names.iter().collect();
            syms.sort_by_key(|(_, id)| id.0);
            for (fqs, id) in syms {
                writeln!(f, ";   {} = SymbolId({})", fqs, id.0)?;
            }
        }
        Ok(())
    }
}
