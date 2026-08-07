use std::collections::HashMap;

use crate::{ir::{ir_types::{Operator, SymbolId, Type, ground_types}, method_table::{MethodEntry, MethodId}}, macro_expander::MacroDef};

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
}

impl Namespaces {
    pub fn new(current: &str) -> Namespaces {
        let mut nss = Self {
            namespaces: HashMap::new(),
            current_name: current.to_string(),
            symbol_names: HashMap::new(),
            next_symbol_id: 0,
            methods: HashMap::new(),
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

    /// By name — 3-tier namespace resolution, then the id lookup. The id is
    /// returned alongside the entry so callers can come back for a `&mut`
    /// (e.g. to cache the fallback wrapper) without re-resolving.
    pub fn resolve_method(&self, ns: &str, name: &str) -> Option<(MethodId, &MethodEntry)> {
        let ns = if ns.is_empty() { self.current_name.as_str() } else { ns };
        let sym_id = self.resolve_fqs(ns, name)?;
        Some((sym_id, self.methods.get(&sym_id)?))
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
