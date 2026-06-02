use std::collections::{HashMap, HashSet};


use crate::macro_expander::MacroDef;

use super::ir_types::{BlockId, Constant, FunctionId, Operator, SsaId, SymbolId, Type, TypedValue};


#[derive(Debug, Clone)]
pub enum Instruction {
    // LOAD constant value 
    Const {
        dest: TypedValue,
        value: Constant
    },
    // Primitive (BuiltIn) operations (arithmetic, comparison)
    PrimOp {
        dest: TypedValue,
        op: Operator,
        args: Vec<SsaId>
    },
    // Call a statically known function (call direct, enables inlining)
    DirectCall {
        dest: TypedValue,
        func: FunctionId, // Statically known function ID
        args: Vec<SsaId>
    },
    // Call an arbitrary function (indirect, via pointer)
    Call {
        dest: TypedValue,
        func: SsaId,
        args: Vec<SsaId>
    },
    // Make closure (create lambda) - captures environment
    MakeClosure {
        dest: TypedValue,
        func: FunctionId,
        captures: Vec<SsaId>,
    },
    // Create a vector literal 
    MakeVector {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Create a map literal {k1 v1 k2 v2 ...}
    MakeMap {
        dest: TypedValue,
        elements: Vec<SsaId>  // [k1, v1, k2, v2, ...]
    },
    // Create a set literal #{e1 e2 ...}
    MakeSet {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Make list
    MakeList {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Increment reference count 
    Retain {
        value: SsaId
    },
    // Decrement reference count (may free)
    Release {
        value: SsaId
    },
    // Phi node
    Phi {
        dest: TypedValue,
        incoming: Vec<(SsaId, BlockId)>
    },
    // Boxing simple vals into BoxedLispVal
    Box {
        dest: TypedValue, // Type should always be BoxedLispVal
        value: SsaId      // value being boxed
    },
    Unbox {
        dest: TypedValue,
        value: SsaId, 
        expected_type: Type 
    },
    LoadGlobal {
        dest: TypedValue,
        sym_id: SymbolId,
        expected_type: Option<Type>
    },
    StoreGlobal {
        dest: TypedValue,
        sym_id: SymbolId,
        val_id: SsaId,
        expected_type: Option<Type>
    },
    LoadCapture {
        dest: TypedValue,
        index: u32
    }
}

impl Instruction {
    pub fn dest(&self) -> Option<&TypedValue> {
        match self {
            Instruction::Const { dest, .. } 
                    | Instruction::PrimOp { dest , ..} 
                    | Instruction::DirectCall { dest, ..} 
                    | Instruction::Call { dest, ..} 
                    | Instruction::MakeClosure { dest, ..}
                    | Instruction::MakeVector { dest, .. }
                    | Instruction::MakeMap { dest, .. }
                    | Instruction::MakeSet { dest, .. }
                    | Instruction::MakeList { dest, ..}
                    | Instruction::Phi { dest, ..} 
                    | Instruction::Box { dest,.. } 
                    | Instruction::Unbox { dest,.. } 
                    | Instruction::LoadGlobal { dest, .. }
                    | Instruction::StoreGlobal { dest, ..}
                    | Instruction::LoadCapture { dest, .. } => Some(dest),
            Instruction::Retain { .. } | Instruction::Release { .. } => None
        }
    }

    pub fn dest_mut(&mut self) -> Option<&mut TypedValue> {
        match self {
            Instruction::Const { dest, .. }
            | Instruction::PrimOp { dest , ..}
            | Instruction::DirectCall { dest, ..}
            | Instruction::Call { dest, ..}
            | Instruction::MakeClosure { dest, ..}
            | Instruction::MakeVector { dest, .. }
            | Instruction::MakeMap { dest, .. }
            | Instruction::MakeSet { dest, .. }
            | Instruction::MakeList { dest, ..}
            | Instruction::Phi { dest, ..}
            | Instruction::Box { dest,.. }
            | Instruction::Unbox { dest,.. }
            | Instruction::LoadGlobal { dest, ..}
            | Instruction::StoreGlobal { dest, .. }
            | Instruction::LoadCapture { dest, .. } => Some(dest),
            Instruction::Retain { .. } | Instruction::Release { .. } => None,
        }
    }

    /// Returns the SSA values that this instruction **consumes** (takes ownership of).
    ///
    /// # Ownership Semantics
    ///
    /// In the Tantalisp IR, instructions have two ways of using values:
    ///
    /// - **Borrow**: The instruction uses a value but doesn't take ownership.
    ///   The value must be released at its last use site by the ref-count optimizer.
    ///   Examples: arithmetic ops, comparisons, function calls, list/vector access.
    ///
    /// - **Consume**: The instruction takes ownership and transfers it elsewhere.
    ///   The value should NOT be released after this instruction - ownership has moved.
    ///   Instead, the optimizer inserts a `Retain` before the consuming instruction.
    ///   Examples: list construction, closure captures, storing to globals.
    ///
    /// # Reference Counting Integration
    ///
    /// The `RefCountOptimizer` uses this method to implement correct memory management:
    ///
    /// 1. For each consumed value: `Retain` is inserted **before** the consuming instruction
    /// 2. For each borrowed value: `Release` is inserted **after** the last use (if not consumed)
    ///
    /// This ensures:
    /// - Consumed values have their refcount incremented (ownership transfer)
    /// - Borrowed values are released when no longer needed
    /// - No use-after-free (values aren't released if consumed)
    /// - No double-free (consumed values aren't released at use site)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// // ListNew consumes its elements
    /// %1 = const 1
    /// %2 = const 2
    /// %3 = ListNew(%1, %2)    // consumes %1 and %2
    /// // Optimizer inserts: retain %1, retain %2 before this instruction
    /// // No release of %1 or %2 after - ownership transferred to list
    ///
    /// // Add borrows its arguments
    /// %4 = const 3
    /// %5 = const 4
    /// %6 = Add(%4, %5)        // borrows %4 and %5
    /// // No retains inserted
    /// // Optimizer inserts: release %4, release %5 after last use
    ///
    /// // Function calls borrow arguments (caller retains ownership)
    /// %7 = const 5
    /// %8 = call @foo(%7)      // borrows %7
    /// // No retain of %7
    /// // %7 released at last use in caller
    /// ```
    pub fn consumes(&self) -> Vec<SsaId> {
        match self {
            // Containers take ownership of their elements
            Instruction::MakeList {  elements, .. } => elements.clone(),
            Instruction::MakeVector { elements , ..} => elements.clone(),
            Instruction::MakeMap { elements, .. } => elements.clone(),
            Instruction::MakeSet { elements, .. } => elements.clone(),
            Instruction::MakeClosure { captures, .. } => captures.clone(),

            // PrimOps that consume their arguments
            Instruction::PrimOp { op, args, .. } => match op {
                // List/Vector construction takes ownership of elements
                Operator::ListNew |
                Operator::ListCons |
                Operator::VectorNew |
                Operator::MapNew |
                Operator::SetNew |
                Operator::StringConcat => args.clone(),

                // These operations BORROW (don't consume):
                // - ListHead/ListTail: Return reference to head/tail, don't own the list
                // - VectorGet/VectorSet: Access elements without taking ownership
                // - Arithmetic/Comparisons: Pure operations, don't transfer ownership
                _ => vec![]
            }

            // StoreGlobal transfers ownership to the global environment
            Instruction::StoreGlobal { val_id, .. } => vec![*val_id],

            // All other instructions borrow their inputs
            _ => vec![],
        }
    }

    /// Clone this instruction with remapped SSA IDs and Block IDs.
    /// FunctionIds (DirectCall targets, MakeClosure func) are NOT remapped —
    /// they reference other functions, not local SSAs.
    pub fn remap(
        &self,
        ssa: &HashMap<SsaId, SsaId>,
        blocks: &HashMap<BlockId, BlockId>,
    ) -> Instruction {
        let remap_ssa = |id: &SsaId| -> SsaId { ssa.get(id).copied().unwrap_or(*id) };
        let remap_tv = |tv: &TypedValue| -> TypedValue {
            TypedValue { id: remap_ssa(&tv.id), ty: tv.ty.clone() }
        };

        match self {
            Instruction::Const { dest, value } =>
                Instruction::Const { dest: remap_tv(dest), value: value.clone() },

            Instruction::PrimOp { dest, op, args } =>
                Instruction::PrimOp {
                    dest: remap_tv(dest),
                    op: op.clone(),
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::DirectCall { dest, func, args } =>
                Instruction::DirectCall {
                    dest: remap_tv(dest),
                    func: *func,
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::Call { dest, func, args } =>
                Instruction::Call {
                    dest: remap_tv(dest),
                    func: remap_ssa(func),
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeClosure { dest, func, captures } =>
                Instruction::MakeClosure {
                    dest: remap_tv(dest),
                    func: *func,
                    captures: captures.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeVector { dest, elements } =>
                Instruction::MakeVector {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeMap { dest, elements } =>
                Instruction::MakeMap {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeSet { dest, elements } =>
                Instruction::MakeSet {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeList { dest, elements } =>
                Instruction::MakeList {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::Retain { value } =>
                Instruction::Retain { value: remap_ssa(value) },

            Instruction::Release { value } =>
                Instruction::Release { value: remap_ssa(value) },

            Instruction::Phi { dest, incoming } =>
                Instruction::Phi {
                    dest: remap_tv(dest),
                    incoming: incoming.iter().map(|(id, blk)| {
                        (remap_ssa(id), blocks.get(blk).copied().unwrap_or(*blk))
                    }).collect(),
                },

            Instruction::Box { dest, value } =>
                Instruction::Box { dest: remap_tv(dest), value: remap_ssa(value) },

            Instruction::Unbox { dest, value, expected_type } =>
                Instruction::Unbox {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                    expected_type: expected_type.clone(),
                },

            Instruction::LoadGlobal { dest, sym_id, expected_type } =>
                Instruction::LoadGlobal {
                    dest: remap_tv(dest),
                    sym_id: *sym_id,
                    expected_type: expected_type.clone(),
                },

            Instruction::StoreGlobal { dest, sym_id, val_id, expected_type } =>
                Instruction::StoreGlobal {
                    dest: remap_tv(dest),
                    sym_id: *sym_id,
                    val_id: remap_ssa(val_id),
                    expected_type: expected_type.clone(),
                },

            Instruction::LoadCapture { dest, index } =>
                Instruction::LoadCapture {
                    dest: remap_tv(dest),
                    index: *index,
                },
        }
    }

    /// Gett all SSA variables used by this instruction
    /// very useful for variable lifetime tracking, like during reference counting
    pub fn uses(&self) -> Vec<SsaId> {
        match self {
            Instruction::Const { .. } => vec![],
            Instruction::PrimOp { args, .. } => args.clone(),
            Instruction::DirectCall { args, .. } => args.clone(),
            Instruction::Call { func, args, .. } => {
                        let mut uses = args.clone();
                        uses.push(*func);
                        uses
                    } ,
            Instruction::MakeClosure { captures, ..} => captures.clone(),
            Instruction::MakeVector { elements, .. } => elements.clone(),
            Instruction::MakeMap { elements, .. } => elements.clone(),
            Instruction::MakeSet { elements, .. } => elements.clone(),
            Instruction::MakeList { elements, .. } => elements.clone(),
            Instruction::Retain { value } => vec![*value],
            Instruction::Release { value } => vec![*value],
            Instruction::Phi { incoming, .. } => incoming
                                                                                    .iter()
                                                                                    .map(|(val, _)| *val)
                                                                                    .collect(),
            Instruction::Box { value, .. } => vec![*value],
            Instruction::Unbox { value, ..} => vec![*value],
            Instruction::LoadGlobal { .. } => vec![],
            Instruction::StoreGlobal { val_id, .. } => vec![val_id.clone()],
            Instruction::LoadCapture { .. } => vec![],
        }
    }
}

/// Terminator instructions (ones that end each Basic Block)
#[derive(Debug, Clone)]
pub enum Terminator {
    /// Function return
    Return {
        value: SsaId,
    },
    /// Unconditional jump
    Jump {
        target: BlockId
    },
    /// Conditional jump
    Branch {
        condition: SsaId,
        truthy_block: BlockId,
        falsy_block: BlockId,
    },
    /// Unreachable code (panic, infinite loop ets)
    Unreachable
}

impl Terminator {
    /// Clone this terminator with remapped SSA IDs and Block IDs.
    pub fn remap(
        &self,
        ssa: &HashMap<SsaId, SsaId>,
        blocks: &HashMap<BlockId, BlockId>,
    ) -> Terminator {
        let remap_ssa = |id: &SsaId| -> SsaId { ssa.get(id).copied().unwrap_or(*id) };
        let remap_blk = |id: &BlockId| -> BlockId { blocks.get(id).copied().unwrap_or(*id) };

        match self {
            Terminator::Return { value } =>
                Terminator::Return { value: remap_ssa(value) },
            Terminator::Jump { target } =>
                Terminator::Jump { target: remap_blk(target) },
            Terminator::Branch { condition, truthy_block, falsy_block } =>
                Terminator::Branch {
                    condition: remap_ssa(condition),
                    truthy_block: remap_blk(truthy_block),
                    falsy_block: remap_blk(falsy_block),
                },
            Terminator::Unreachable => Terminator::Unreachable,
        }
    }

    /// Successor blocks
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Jump { target } => vec![*target],
            Terminator::Branch { truthy_block,  falsy_block, .. } => vec![*truthy_block, *falsy_block],
            Terminator::Unreachable | Terminator::Return { .. } => vec![]
        }
    }    
}


/// Basic Block 
#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub id: BlockId,
    pub instructions: Vec<Instruction>,
    pub terminator: Terminator,
    /// for caching predecessor blocks, so they don't need to be repeatedly recallculated for various CFG algorithms
    pub predecessors: Vec<BlockId>
}

impl BasicBlock {
    pub fn emit(&mut self, i: Instruction) {
        self.instructions.push(i);
    }

    pub fn terminate(&mut self, t: Terminator) {
        self.terminator = t;
    }
}

/// Function in IR 
#[derive(Debug, Clone)]
pub struct Function {
    pub id: FunctionId,
    pub name: String,
    pub params: Vec<TypedValue>,  // TypedValue contains (SsId, Type) - perfect for Param
    pub return_type: Type,
    pub blocks: Vec<BasicBlock>,
    pub entry_block: BlockId,
    pub entry_point: bool,  // True if this is the top-level entry function
    /// Pristine copy of blocks before apply_types mutates them.
    /// Used by clone_function to produce clean clones for runtime specialization.
    pub lowered_ir: Option<Vec<BasicBlock>>,
}

impl Function {
    pub fn is_entry_point(&self) -> bool {
        self.entry_point
    }

    pub fn get_type(&self) -> Type {
        Type::Function {
            params: self.params.iter().map(|p| p.ty.clone()).collect(),
            return_type: Box::new(self.return_type.clone())
        }
    }

    pub fn find_bloc(&self, id: BlockId) -> Option<&BasicBlock> {
        self.blocks.iter().find(|bb| bb.id == id)
    }

    pub fn find_block_mut(&mut self, id: BlockId) -> Option<&mut BasicBlock> {
        self.blocks.iter_mut().find(|bb| bb.id == id)
    }

    pub fn find_instruction(&self, id: SsaId) -> Option<&Instruction> {
        for bb in &self.blocks {
            for i in &bb.instructions {
                if i.dest().map(|tv| tv.id) == Some(id) {
                    return Some(i);
                }
            }
        }
        None
    }

    pub fn find_instruction_mut(&mut self, id: SsaId) -> Option<&mut Instruction> {
        for bb in &mut self.blocks {
            for i in &mut bb.instructions {
                if i.dest().map(|tv| tv.id) == Some(id) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Populate predecessors for each Basic Block in the function
    pub fn compute_predecessors(&mut self) {
        // Clear existing 
        for bb in &mut self.blocks {
            bb.predecessors.clear();
        }

        let block_ids: Vec<_> = self.blocks.iter().map(|bb| bb.id).collect();
        for id in block_ids {
            let current_bb = self.find_bloc(id).unwrap(); 
            let successors = current_bb.terminator.successors();
            for succ_id in successors {
                if let Some(succ_bb) = self.find_block_mut(succ_id) {
                    succ_bb.predecessors.push(id);
                }
            }
        }
    }
}


pub fn find_instruction<'a>(blocks: &'a [BasicBlock], id: SsaId) -> Option<&'a Instruction> {
    for bb in blocks {
        for i in &bb.instructions {
            if i.dest().map(|tv| tv.id) == Some(id) {
                return Some(i);
            }
        }
    }
    None
}

pub fn find_instruction_mut<'a>(blocks: &'a mut [BasicBlock], id: SsaId) -> Option<&'a mut Instruction> {
    for bb in blocks {
        for i in &mut bb.instructions {
            if i.dest().map(|tv| tv.id) == Some(id) {
                return Some(i);
            }
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct GlobalBinding {
    pub name: String,
    pub ty: Type,
    pub function_id: Option<FunctionId>
}


#[derive(Clone, Debug)]
pub struct SsaInfo {
    pub ty: Type,
    pub function_id: Option<FunctionId>
}

pub const DEFAULT_NAMESPACE_NAME: &str = "user";
pub const CORE_NAMESPACE_NAME: &str = "core"; 

/// Per-namespace name-resolution state.
///
/// NOTE — divergence from Clojure: we store values (`defs`) and macros
/// (`macros`) in *two separate maps*. Clojure unifies both into a single
/// `Var` slot per name. Consequence: in tantalisp, `(def foo 1)` and
/// `(defmacro foo ...)` in the same ns silently coexist; in Clojure the
/// second would replace the first (with a warning).
///
/// Macros still win at call sites — `macro_expander.rs::expand_list` checks
/// `is_macro_sym` before falling through to value dispatch. So a same-name
/// value/macro pair is invisible in practice.
///
/// Long-term fix: unify into a single `bindings: HashMap<String, Binding>`
/// where `Binding` carries a kind tag (Value / Macro / Primop / SpecialForm).
/// Best landed alongside the Option C primop migration; see
/// `proposals/namespace-system-implementation.md` §7 and the entry in
/// `memory/TODO.md`.
pub struct Namespace {
    pub name: String,
    pub defs: HashMap<String, SymbolId>,
    pub aliases: HashMap<String, String>,
    /// Selective `:refer` imports — symbol name -> source ns name.
    /// Consulted by both `resolve` (against `source.defs`) and
    /// `resolve_macro` (against `source.macros`), since the same map
    /// covers both kinds. Diverges from Clojure (see struct doc).
    pub referred_syms: HashMap<String, String>,
    pub macros: HashMap<String, MacroDef>,
    pub referred_nss: Vec<String>
}

impl Namespace {
    pub fn new(name: &str) -> Namespace {
        Self {
            name: name.to_string(),
            defs: HashMap::new(),
            aliases: HashMap::new(),
            referred_syms: HashMap::new(),
            macros: HashMap::new(),
            referred_nss: Vec::new()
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
            if let Some(&id) = namespaces.get(ns_name)?.defs.get(name) {
                return Some(id);
            }
        }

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

pub(crate) const QUOTE:&str = "quote";
pub(crate) const IF: &str = "if";
pub(crate) const FN: &str = "fn";
pub(crate) const DEF: &str = "def";
pub(crate) const LET: &str = "let";
pub(crate) const DO: &str = "do";
pub(crate) const DEFMACRO: &str = "defmacro";
pub(crate) const NS: &str = "ns";
pub(crate) const NIL: &str = "nil";
pub(crate) const SPECIAL_FORMS: &[&str] = &[IF, FN, DEF, LET, DO, DEFMACRO, NS, NIL, QUOTE];
pub(crate) fn is_special_form(s: &str) -> bool {SPECIAL_FORMS.contains(&s)}
pub(crate) fn is_prim_op(ns: &str, op: &str) -> bool { Operator::parse_primop(ns, op).is_some()}                 

pub struct Namespaces {
    namespaces: HashMap<String, Namespace>,
    pub current_name: String
}

impl Namespaces {
    pub fn new(current: &str) -> Namespaces {
        let mut nss = Self {
            namespaces: HashMap::new(),
            current_name: current.to_string()
        };
        // Auto-create the core namespace (special forms + primops registered as
        // sentinels) so resolve fallthroughs to core succeed.
        nss.namespaces.insert(CORE_NAMESPACE_NAME.to_string(), Self::init_core_namespace());

        // Create the requested current namespace (unless it IS core).
        if current != CORE_NAMESPACE_NAME {
            nss.create_namespace(current);
        }

        nss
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

    fn init_core_namespace() -> Namespace {
        Namespace::new("core")
    }
    


}

/// Namespace (module) containing all functions in current compilation unit
pub struct CompilationState {
    pub functions: HashMap<FunctionId, Function>,
    // Ssa -> Type (and other metadata)
    pub ssa_types: HashMap<SsaId, SsaInfo>,

    // global env, SymbolId -> GlobalBinding
    pub globals: HashMap<SymbolId, GlobalBinding>,
    // string interning Name -> SymbolId
    pub symbol_names: HashMap<String, SymbolId>,

    pub lambda_creator_lookup: HashMap<FunctionId, FunctionId>,

    /// Original function IDs that appear in MakeClosure — callable indirectly.
    /// These need env as first LLVM param even without LoadCapture.
    pub closure_targets: HashSet<FunctionId>,

    /// Maps cloned FunctionIds to their original FunctionId (persists across REPL lines)
    pub clone_origins: HashMap<FunctionId, FunctionId>,

    /// Type specialization cache: (original_fn_id, refined_param_types, param_fn_ids) → clone_id
    pub specialization_cache: HashMap<(FunctionId, Vec<Type>, Vec<Option<FunctionId>>), FunctionId>,

    /// Eta-expansion cache for primops referenced in value position:
    /// `Operator::Add` → a `(fn [a b] (+ a b))` wrapper's FunctionId.
    /// Lazily populated by the IR builder the first time a primop flows as a value.
    pub primop_wrappers: HashMap<Operator, FunctionId>,

    pub next_function_id: u32,
    pub next_ssa_id: u32,  // Global SSA ID counter (unique across all functions)
    next_symbol_id: u32,

    pub entry_fn_id: Option<FunctionId>,
}

impl CompilationState {

    pub(crate) fn new() -> Self {
        Self {
            functions: HashMap::new(),
            ssa_types: HashMap::new(),
            globals: HashMap::new(),
            symbol_names: HashMap::new(),
            lambda_creator_lookup: HashMap::new(),
            closure_targets: HashSet::new(),
            clone_origins: HashMap::new(),
            specialization_cache: HashMap::new(),
            primop_wrappers: HashMap::new(),
            next_function_id: 0,
            next_ssa_id: 0,
            next_symbol_id: 0,
            entry_fn_id: None,
        }
    }

    pub(crate) fn add_function(&mut self, f: Function) -> FunctionId {
        let id = f.id;
        self.functions.insert(id, f);
        id
    }

    pub(crate) fn intern_symbol(&mut self, ns: &str, var_id: &str) -> SymbolId {
        let fqs = format!("{}/{}", ns, var_id); // fully qualified symbol
        if let Some(&id) = self.symbol_names.get(&fqs) {
            return id;
        }
        let id = SymbolId(self.next_symbol_id);
        self.next_symbol_id += 1;
        self.symbol_names.insert(fqs, id);
        id
    }

    
    pub(crate) fn lookup_function(&self, f_id: FunctionId) -> Option<&Function> {
        self.functions.get(&f_id)
    }

    /// Add a global variable definition
    pub(crate) fn add_def(&mut self, sym_id: SymbolId, name: &str, ssa_id: SsaId, val_type: Type) {
        self.ssa_types.insert(ssa_id, SsaInfo { ty: val_type.clone(), function_id: None });
        self.globals.insert(sym_id, GlobalBinding { 
                name: name.to_string(), 
                ty: val_type, 
                function_id: None });
    }

    pub(crate) fn add_fn_def(&mut self, sym_id: SymbolId, name: &str, ty: &Type,  fn_id: FunctionId)  {
        self.globals.insert(sym_id, GlobalBinding { 
            name: name.to_string(), 
            ty: ty.clone(), function_id: Some(fn_id) });
    }

    pub(crate) fn add_ssa_info(&mut self, id: SsaId, ty: Type, function_id: Option<FunctionId>) {
        self.ssa_types.insert(id, SsaInfo { ty , function_id });
    }

    pub(crate) fn set_ssa_type(&mut self, id: SsaId, ty: Type) {
        self.ssa_types
            .entry(id)
            .and_modify(|e| e.ty = ty.clone())
            .or_insert(SsaInfo { ty , function_id: None });
    }

    pub(crate) fn add_lambda_creator(&mut self, lambda_id: FunctionId, creator_id: FunctionId) {
        self.lambda_creator_lookup.insert(lambda_id, creator_id);
    }

    /// Look up a global variable's type info
    pub(crate) fn lookup_global(&self, sym_id: &SymbolId) -> Option<&Type> {
        self.globals.get(sym_id).map(|b| &b.ty)
    }

    pub(crate) fn lookup_global_binding(&self, sym_id: &SymbolId) -> Option<&GlobalBinding> {
        self.globals.get(sym_id)
    }


    pub(crate) fn lookup_global_fn_id(&self, f_id: FunctionId) -> Option<&GlobalBinding> {
        self.globals.iter().find_map(|(_, b)| if let Some(fun_id) = b.function_id {
            if fun_id == f_id {
                Some(b)
            } else {
                None
            }
        } else { None})
    }

    pub(crate) fn lookup_ssa_info(&self, id: &SsaId) -> Option<&SsaInfo> {
        self.ssa_types.get(id)
    }

    pub(crate) fn lookup_ssa_type(&self, id: &SsaId) -> Option<&Type> {
        self.ssa_types.get(id).map(|i| &i.ty)
    }

    /// Reverse lookup: SymbolId → String (useful for debugging)
    pub(crate) fn get_symbol_name(&self, id: SymbolId) -> Option<&str> {
        self.symbol_names.iter()
            .find(|(_, sym_id)| *sym_id == &id)
            .map(|(name, _)| name.as_str())
    }
    
    pub(crate) fn set_entry_fn(&mut self, fn_id: FunctionId)  {
        self.entry_fn_id = Some(fn_id);
    }

    pub(crate) fn get_entry_fn(&self) -> Option<&Function> {
        self.entry_fn_id.map(|id| self.functions.get(&id)).flatten()
    }
    
    
    /// Clone a function with fresh SSA IDs but same Block IDs.
    /// Returns the clone (not yet inserted into self.functions)
    /// and the SSA remap table so the caller can propagate type info.
    pub fn clone_function(
        &mut self,
        original_id: FunctionId,
    ) -> Option<(Function, HashMap<SsaId, SsaId>)> {
        let original = self.functions.get(&original_id)?.clone();

        let new_fn_id = FunctionId(self.next_function_id);
        self.next_function_id += 1;

        // Clone from lowered_ir (pristine pre-apply_types blocks) when available,
        // falling back to current blocks for functions that haven't been through apply_types yet.
        let source_blocks = original.lowered_ir.as_ref().unwrap_or(&original.blocks);

        // Build SSA remap table
        let mut ssa_remap: HashMap<SsaId, SsaId> = HashMap::new();
        let empty_block_remap: HashMap<BlockId, BlockId> = HashMap::new();

        // Allocate fresh SSA IDs for params
        for p in &original.params {
            let new_ssa = SsaId(self.next_ssa_id);
            self.next_ssa_id += 1;
            ssa_remap.insert(p.id, new_ssa);
        }

        // Allocate fresh SSA IDs for instruction dests
        for bb in source_blocks {
            for instr in &bb.instructions {
                if let Some(dest) = instr.dest() {
                    let new_ssa = SsaId(self.next_ssa_id);
                    self.next_ssa_id += 1;
                    ssa_remap.insert(dest.id, new_ssa);
                }
            }
        }

        // Build cloned function with remapped SSA IDs, same Block IDs
        let new_params: Vec<TypedValue> = original.params.iter().map(|p| {
            TypedValue { id: ssa_remap[&p.id], ty: p.ty.clone() }
        }).collect();

        let new_blocks: Vec<BasicBlock> = source_blocks.iter().map(|bb| {
            BasicBlock {
                id: bb.id,
                instructions: bb.instructions.iter()
                    .map(|i| i.remap(&ssa_remap, &empty_block_remap))
                    .collect(),
                terminator: bb.terminator.remap(&ssa_remap, &empty_block_remap),
                predecessors: bb.predecessors.clone(),
            }
        }).collect();

        let cloned = Function {
            id: new_fn_id,
            name: format!("{}_{}", original.name, new_fn_id.0),
            params: new_params,
            return_type: original.return_type.clone(),
            blocks: new_blocks,
            entry_block: original.entry_block,
            entry_point: false,
            lowered_ir: None,
        };

        Some((cloned, ssa_remap))
    }

}

// ============================================================================
// Pretty Printing (LLVM-style IR formatting)
// ============================================================================

use std::fmt;

fn fn_id_to_string(function_id: Option<FunctionId>) -> String {
    if let Some(f_id) = function_id { f_id.to_string() } else { "".to_string() }
}

impl fmt::Display for GlobalBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} {}", self.name, self.ty, fn_id_to_string(self.function_id))
    }
}

impl fmt::Display for SsaInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, ":{} {}", self.ty, fn_id_to_string(self.function_id))
    }
}

impl fmt::Display for FunctionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@f{}", self.0) 
    }
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Instruction::Const { dest, value } => {
                write!(f, "  {}: {} = const ", dest.id, dest.ty)?;
                match value {
                    Constant::Int(i) => write!(f, "{}", i),
                    Constant::Bool(b) => write!(f, "{}", b),
                    Constant::String(s) => write!(f, "\"{}\"", s.escape_debug()),
                    Constant::Unit => write!(f, "unit"),
                    Constant::Nil => write!(f, "nil"),
                    Constant::Symbol(s) => write!(f, "{}", s.escape_debug()),
                }
            }
            Instruction::PrimOp { dest, op, args } => {
                write!(f, "  {}: {} = {:?}(", dest.id, dest.ty, op)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::DirectCall { dest, func, args } => {
                write!(f, "  {}: {} = directcall @f{}(", dest.id, dest.ty, func.0)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::Call { dest, func, args } => {
                write!(f, "  {}: {} = call {}(", dest.id, dest.ty, func)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::MakeClosure { dest, func, captures } => {
                write!(f, "  {}: {} = makeclosure @f{}[", dest.id, dest.ty, func.0)?;
                for (i, cap) in captures.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", cap)?;
                }
                write!(f, "]")
            }
            Instruction::MakeVector { dest, elements } => {
                write!(f, "  {}: {} = makevector [", dest.id, dest.ty)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "]")
            }
            Instruction::MakeMap { dest, elements } => {
                write!(f, "  {}: {} = makemap {{", dest.id, dest.ty)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "}}")
            }
            Instruction::MakeSet { dest, elements } => {
                write!(f, "  {}: {} = makeset #{{", dest.id, dest.ty)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "}}")
            }
            Instruction::MakeList { dest, elements } => {
                write!(f, "  {}: {} = makelist (", dest.id, dest.ty)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, ")")
            }
            Instruction::Retain { value } => {
                write!(f, "  retain {}", value)
            }
            Instruction::Release { value } => {
                write!(f, "  release {}", value)
            }
            Instruction::Phi { dest, incoming } => {
                write!(f, "  {}: {} = phi [", dest.id, dest.ty)?;
                for (i, (val, block)) in incoming.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "({}, {})", val, block)?;
                }
                write!(f, "]")
            }
            Instruction::Box { dest, value } => {
                write!(f, "  {}: {} = box {}", dest.id, dest.ty, value)
            }
            Instruction::Unbox { dest, value, expected_type } => {
                write!(f, "  {}: {} = unbox {} as {}", dest.id, dest.ty, value, expected_type)
            }
            Instruction::LoadGlobal { dest, sym_id: id, expected_type } =>
                 write!(f, "  {}: {} = load_global {}{}", dest.id, dest.ty, *id, 
                    if let Some(ty) = expected_type { format!(" as {}", ty)} else {"".to_string()}),
            Instruction::StoreGlobal { dest, sym_id: id, val_id: val, expected_type } =>
                write!(f, "  {}: {} = store_global {}, {} {}", dest.id, dest.ty, *id, val,
                    if let Some(ty) = expected_type { format!(" as {}", ty)} else {"".to_string()}),
            Instruction::LoadCapture { dest, index } =>
                write!(f, "  {}: {} = load_capture {}", dest.id, dest.ty, index),
        }
    }
}

impl fmt::Display for Terminator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Terminator::Return { value } => {
                write!(f, "  return {}", value)
            }
            Terminator::Jump { target } => {
                write!(f, "  jump {}", target)
            }
            Terminator::Branch { condition, truthy_block, falsy_block } => {
                write!(f, "  branch {}, {}, {}", condition, truthy_block, falsy_block)
            }
            Terminator::Unreachable => {
                write!(f, "  unreachable")
            }
        }
    }
}

impl fmt::Display for BasicBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}:", self.id)?;
        for instr in &self.instructions {
            writeln!(f, "{}", instr)?;
        }
        writeln!(f, "{}", self.terminator)
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Function signature
        write!(f, "function @f{}(", self.id.0)?;
        for (i, param) in self.params.iter().enumerate() {
            if i > 0 { write!(f, ", ")?; }
            write!(f, "{}: {}", param.id, param.ty)?;
        }
        writeln!(f, ") -> {} {{", self.return_type)?;

        // Body
        if self.blocks.is_empty() {
            writeln!(f, "  ; runtime stub")?;
        } else {
            for block in &self.blocks {
                write!(f, "{}", block)?;
            }
        }

        writeln!(f, "}}")
    }
}

impl fmt::Display for CompilationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "; Namespace IR")?;
        writeln!(f, "; {} functions, {} symbols, {} globals\n",
            self.functions.len(),
            self.symbol_names.len(),
            self.globals.len())?;

        // Print symbol table
        if !self.symbol_names.is_empty() {
            writeln!(f, "; Symbol Table:")?;
            let mut syms: Vec<_> = self.symbol_names.iter().collect();
            syms.sort_by_key(|(_, id)| id.0);
            for (name, id) in syms {
                writeln!(f, ";   {} = SymbolId({})", name, id.0)?;
            }
            writeln!(f)?;
        }

        // Print global environment
        if !self.globals.is_empty() {
            writeln!(f, "; Global Environment:")?;
            for (sym_id, bnd) in &self.globals {
                let name = self.get_symbol_name(*sym_id).unwrap_or("?");
                writeln!(f, ";   {}: {}", name, bnd)?;
            }
            writeln!(f)?;
        }

        // Print SSA type info
        if !self.ssa_types.is_empty() {
            writeln!(f, "; SSA Types:")?;
            let mut ssa_ids: Vec<_> = self.ssa_types.keys().copied().collect();
            ssa_ids.sort_by_key(|id| id.0);
            for ssa_id in ssa_ids {
                let info = &self.ssa_types[&ssa_id];
                if let Some(fn_id) = info.function_id {
                    writeln!(f, ";   %{}: {} (fn @f{})", ssa_id.0, info.ty, fn_id.0)?;
                } else {
                    writeln!(f, ";   %{}: {}", ssa_id.0, info.ty)?;
                }
            }
            writeln!(f)?;
        }

        // Print functions in order
        let mut func_ids: Vec<_> = self.functions.keys().copied().collect();
        func_ids.sort_by_key(|id| id.0);

        for func_id in func_ids {
            let func = &self.functions[&func_id];
            writeln!(f, "{}", func)?;
        }

        Ok(())
    }
}


#[cfg(test)]
mod instructions_tests {
    use super::*;
    use Instruction::*;


    fn int_val(id: SsaId) -> TypedValue {
        TypedValue { id, ty: Type::Int }
    }

    #[test]
    fn test_compute_predecessors() {
        let entry_block_id = BlockId(0);
        let truthy_block_id = BlockId(1);
        let falsy_block_id = BlockId(2);
        let merge_block_id = BlockId(3);

        let arg_0 =  SsaId(0);
        let var_x  = SsaId(1); 
        let var_cmp =  SsaId(2);
        let var_t =  SsaId(3);
        let var_f =  SsaId(4);
        let ret_var = SsaId(5);

        let merge_bb = BasicBlock {
            id: merge_block_id,
            instructions: vec![ 
                Phi { dest: int_val(ret_var), incoming: vec![
                    (var_t, truthy_block_id),
                    (var_f, falsy_block_id)
                ] }
            ],
            terminator: Terminator::Return { value: ret_var },
            predecessors: vec![]
        };

        let truthy_bb = BasicBlock { 
                id: truthy_block_id, 
                instructions: vec![
                    Instruction::Const { dest: int_val(var_t), value: Constant::Int(42) }
                ], 
                terminator: Terminator::Jump { target: merge_block_id }, 
                predecessors: vec![] };

        let falsy_bb = BasicBlock { 
            id: falsy_block_id, 
            instructions: vec![
                Instruction::Const { dest: int_val(var_t), value: Constant::Int(-177) }
            ], 
            terminator: Terminator::Jump { target: merge_block_id }, 
            predecessors: vec![] };
    

        let entry_bb = BasicBlock{
            id: entry_block_id,
            instructions: vec![
                Instruction::Const { dest: int_val(var_x), value: Constant::Int(10) },
                Instruction::PrimOp { dest: int_val(var_cmp), op: Operator::Eq, args: vec![arg_0, var_x] }
            ],
            terminator: Terminator::Branch { condition: var_cmp, truthy_block: truthy_block_id, falsy_block: falsy_block_id },
            predecessors: vec![],
        };

        let mut f1 = Function {
            blocks: vec![entry_bb, truthy_bb, falsy_bb, merge_bb],
            id: FunctionId(0),
            name: "f".to_string(),
            params: vec![ int_val(arg_0) ],
            return_type: Type::Int,
            entry_block: entry_block_id,
            entry_point: false,
            lowered_ir: None,
        };

        f1.compute_predecessors();


        let entry_bb =  f1.find_bloc(entry_block_id).unwrap();
        assert_eq!(vec![truthy_block_id, falsy_block_id], 
            entry_bb.terminator.successors());

        assert!(entry_bb.predecessors.is_empty());

        let truthy_bb = f1.find_bloc(truthy_block_id).unwrap();
        assert_eq!(vec![merge_block_id], truthy_bb.terminator.successors());
        assert_eq!(vec![entry_block_id], truthy_bb.predecessors);

        let falsy_bb = f1.find_bloc(falsy_block_id).unwrap();
        assert_eq!(vec![merge_block_id], falsy_bb.terminator.successors());
        assert_eq!(vec![entry_block_id], falsy_bb.predecessors);

        let merge_bb = f1.find_bloc(merge_block_id).unwrap();
        assert!(merge_bb.terminator.successors().is_empty()); // function returns here
        assert_eq!(vec![truthy_block_id, falsy_block_id], merge_bb.predecessors);


    }

    // --- Namespace resolution tests (lazy refer) ---------------------------

    fn make_macro(name: &str, ns: &str) -> crate::macro_expander::MacroDef {
        crate::macro_expander::MacroDef {
            name: name.to_string(),
            params: vec![],
            rest_param: None,
            ns: ns.to_string(),
            body: crate::parser::SExpr::Int(0),
        }
    }

    #[test]
    fn late_bound_def_via_core_resolves_from_user() {
        // Headline test: this is the whole point of lazy refer.
        // Create user (which inherits core), THEN add `inc` to core,
        // THEN resolve `inc` from user — should succeed.
        let mut nss = Namespaces::new("user");
        nss.define_qualified_symbol("core", "inc", SymbolId(42));
        assert_eq!(nss.resolve_fqs("user", "inc"), Some(SymbolId(42)));
    }

    #[test]
    fn local_def_wins_over_core_refer() {
        let mut nss = Namespaces::new("user");
        nss.define_qualified_symbol("core", "+", SymbolId(1));
        nss.define_qualified_symbol("user", "+", SymbolId(99));
        assert_eq!(nss.resolve_fqs("user", "+"), Some(SymbolId(99)));
    }

    #[test]
    fn selective_refer_beats_inherits() {
        // user has referred_syms["map"] = "lib_a" AND inherits "lib_b".
        // Both lib_a and lib_b define `map`. The explicit :refer wins.
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "map", SymbolId(10));
        nss.define_qualified_symbol("lib_b", "map", SymbolId(20));

        nss.refer_into("user", "lib_b");
        nss.namespaces.get_mut("user").unwrap()
            .referred_syms.insert("map".to_string(), "lib_a".to_string());

        assert_eq!(nss.resolve_fqs("user", "map"), Some(SymbolId(10)));
    }

    #[test]
    fn last_refer_wins_among_inherits() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "foo", SymbolId(1));
        nss.define_qualified_symbol("lib_b", "foo", SymbolId(2));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b"); // pushed last → wins

        assert_eq!(nss.resolve_fqs("user", "foo"), Some(SymbolId(2)));
    }

    #[test]
    fn no_collision_resolves_through_chain() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "foo", SymbolId(1));
        nss.define_qualified_symbol("lib_b", "bar", SymbolId(2));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b");

        assert_eq!(nss.resolve_fqs("user", "foo"), Some(SymbolId(1)));
        assert_eq!(nss.resolve_fqs("user", "bar"), Some(SymbolId(2)));
        assert_eq!(nss.resolve_fqs("user", "baz"), None);
    }

    #[test]
    fn refer_into_dedups() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_a"); // second call should be a no-op

        let count = nss.namespaces.get("user").unwrap()
            .referred_nss.iter().filter(|n| *n == "lib_a").count();
        assert_eq!(count, 1);
    }

    #[test]
    fn late_bound_macro_via_core_resolves_from_user() {
        let mut nss = Namespaces::new("user");
        nss.define_qualified_macro("core", "when", make_macro("when", "core"));
        assert!(nss.resolve_macro_fqs("user", "when").is_some());
    }

    #[test]
    fn last_refer_wins_for_macros() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_macro("lib_a", "m", make_macro("m", "lib_a"));
        nss.define_qualified_macro("lib_b", "m", make_macro("m", "lib_b"));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b");

        let m = nss.resolve_macro_fqs("user", "m").unwrap();
        assert_eq!(m.ns, "lib_b");
    }
}