use std::collections::{HashMap, HashSet, VecDeque};
use anyhow::{anyhow, bail, Result};
use crate::ffi::ffi_types::CType;
use crate::ir::compilation_state::{CompilationState, SpecKey};
use crate::ir::ir_types::{Constant, Operator, SpecAbi, TypeRep};
use crate::ir::method_table::Resolution;
use crate::ir::namespaces::{CORE_NAMESPACE_NAME, Namespaces, TypeDef};

use super::instructions::{BasicBlock, Function, Instruction, SsaInfo, Terminator};
use super::ir_types::{BlockId, FunctionId, Rep, SsaId, Type};

const MAX_ITERATIONS: usize = 1000;

/// Rounds of Kleene iteration allowed for one recursive function's return type
/// (see `iterate_return_type`). Two rounds settle a `cons`-shaped recursion;
/// the rest is a backstop for non-convergence, not a measured bound. Too high
/// costs compile time on shapes that hit it; too low silently degrades a real
/// program to `Any` — so it is deliberately generous.
const MAX_FIXPOINT_ROUNDS: usize = 8;

/// Where a key stands in the analysis. One enum in one map: `spec_cache`,
/// `in_progress` and `guard_fired` used to be three containers keyed by the
/// same `SpecKey`, and Stage 7's bug was them disagreeing.
enum SpecState {
    /// On the stack, no result yet. A lookup landing here IS the cycle
    /// detection: flips `recursive` and answers ⊥.
    InProgress { recursive: bool },
    /// Cycle head mid-Kleene-iteration; payload is the current seed self-calls
    /// read back. Distinct from `Provisional` because it must ALSO count as an
    /// open cycle — fold the two together and `under_open_cycle` goes false
    /// mid-iteration, every callee marks itself `Settled`, and nothing gets
    /// evicted again.
    UnderIteration(Type),
    /// Computed while someone else's cycle was open, so it rests on that ⊥.
    /// Evicted and re-derived every round. Payload is NOT ⊥ in general — only
    /// when the body is strict in the cycle; after the first eviction it tracks
    /// the head's improving seed.
    Provisional(Type),
    /// Fixpoint, or a result no cycle ever touched.
    Settled(Type)
}

/// `fid` is the CLONE analyzed for this key, not the original — it is what
/// `take_spec_cache` hands `rewrite_calls`, so an original here rewrites every
/// call to the unspecialized all-`Any` function.
struct AnalysisState { fid: FunctionId, state: SpecState}

impl AnalysisState {
    fn in_progress(fid: FunctionId) -> AnalysisState {
        AnalysisState { fid, state: SpecState::InProgress { recursive: false } }
    }
}

pub(crate) struct AbstractInterpreter<'n> {
    pub(crate) cs: &'n mut CompilationState,
    /// Read-only: the method table (site 1 of the funnel) lives here.
    pub(crate) nss: &'n Namespaces,
    specs: HashMap<SpecKey, AnalysisState>,
    scope: FunctionScope,
}

/// What the analysis of ONE function knows mid-flight. Analyses nest (a call
/// analyzes its callee mid-block), so `process_function` swaps a fresh one in
/// and the caller's back out.
#[derive(Default)]
struct FunctionScope {
    /// SSAs typed so far. A phi input not yet in it — a loop back-edge on
    /// the header's first visit — reads as `Bottom`, not as the build-time
    /// seed its instruction still carries: `(- n 1)` is seeded `Numeric`, and
    /// `Int ⊔ Numeric` would never come back down to the `Int` the loop
    /// actually computes.
    typed: HashSet<SsaId>,
    /// Blocks visited so far. A phi joins only the inputs arriving from a
    /// reached block along an edge its branch has not ruled out.
    reached: HashSet<BlockId>,
    /// `LoadGlobal` dests of a function that is compiled once and called
    /// later: the global can be redefined to another type, so nothing is
    /// decided from its current one. Empty for a top-level form.
    redefinable: HashSet<SsaId>,
}

impl FunctionScope {
    fn of(f: &Function) -> FunctionScope {
        let redefinable = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| match i {
                Instruction::LoadGlobal { dest, .. } if !f.is_entry_point() => Some(dest.id),
                _ => None,
            })
            .collect();
        FunctionScope { redefinable, ..FunctionScope::default() }
    }
}

impl<'n> AbstractInterpreter<'n> {
    pub fn new(cs: &'n mut CompilationState, nss: &'n Namespaces) -> Self {
        Self {
            cs,
            nss,
            specs: HashMap::new(),
            scope: FunctionScope::default(),
        }
    }

    /// Drop every result derived under an open cycle so the next round
    /// re-derives it against the improved seed. Entries go entirely; re-analysis
    /// reuses the same clone via `cs.specialization_cache`.
    fn evict_provisional(&mut self) {
        self.specs.retain(|_, s| !matches!(s.state, SpecState::Provisional(_)))
    }

    /// Is any cycle still open? Ask only AFTER clearing your own marker —
    /// otherwise a head sees itself and marks itself provisional forever.
    fn under_open_cycle(&self) -> bool {
        self.specs
        .values()
        .any(|s| 
            matches!(s.state, 
                SpecState::InProgress { recursive : true }
                | SpecState::UnderIteration(_)))
    }

    /// Transfer ownership out when analysis is complete. Only the clone ids
    /// escape — `rewrite_calls` and `runtime_specialize` never read the types.
    pub fn take_spec_cache(self) -> HashMap<SpecKey, FunctionId> {
       HashMap::from_iter(self
            .specs
            .into_iter()
            .map(|(k, s)| (k, s.fid)))
    }


    /// Transition a key. Separate from the lookup so no `&mut` entry borrow is
    /// held across the `&mut self` calls between transitions.
    fn set_state(&mut self, key: &SpecKey, state: SpecState) {
        if let Some(s) = self.specs.get_mut(key) {
            s.state = state;
        }
    }

    /// Recursively analyze a function with concrete argument types.
    /// Returns the inferred return type.
    ///
    /// For entry functions, analyzes directly. For others, creates/reuses
    /// a specialized clone. `specs` is both the memo and the recursion guard:
    /// a lookup that lands on `InProgress` is the cycle, and answers ⊥.
    pub fn analyze_function(
        &mut self,
        func_id: FunctionId,
        param_types: &[Type],
        param_fn_ids: &[Option<FunctionId>],
        abi: SpecAbi,
    ) -> Result<Type> {
        // The key sanitizes the param types (Bottom/Numeric → Any, at every
        // depth) — see `Type::sanitize_abstract`. Everything downstream, the
        // clone's own params included, reads them back off the key so the
        // sanitized form is the only one in play.
        let spec_key = SpecKey::new(self.cs.original_of(func_id), param_types, param_fn_ids, abi);
        let param_types = spec_key.param_types().to_vec();

        // Cache hit
        if let Some(s) = self.specs.get_mut(&spec_key) {
            match &mut s.state {
                SpecState::Settled(ty) 
                | SpecState::UnderIteration(ty) 
                | SpecState::Provisional(ty) => return Ok(ty.clone()),
                SpecState::InProgress { recursive } => {
                    *recursive = true;
                    return Ok(Type::Bottom);
                 }
            }
        }


        // Entry functions: analyze directly. Others: create/lookup clone.
        let is_entry = self.cs.functions.get(&func_id)
            .map(|f| f.is_entry_point()).unwrap_or(false);
        let analyze_id = if is_entry {
            func_id
        } else {
            self.get_or_create_clone(&spec_key, &param_types)?
        };

        // insert analyse_id: FunctionId as InProgress 
        self.specs.insert(spec_key.clone(), AnalysisState::in_progress(analyze_id));


        let return_type = self.process_function(&analyze_id, abi)?;
        let recursive = match self.specs.get(&spec_key).map(|s| &s.state) {
            Some(SpecState::InProgress { recursive }) => *recursive,
            _ => bail!("analyze_function: {spec_key:?} left InProgress by its own analysis"),
        };
        let return_type = if recursive {
            // cycle head
            self.set_state(&spec_key, SpecState::UnderIteration(return_type.clone()));
            self.iterate_return_type(&spec_key, analyze_id, abi, return_type)?
        } else {
            return_type
        };
        // Clear current fn open-cycle (state == Settled)
        self.set_state(&spec_key, SpecState::Settled(return_type.clone()));
        // before asking if any other function under analysis has a hope cycle
        if self.under_open_cycle() {
            // if yes we cannot be sure it's the final type, mark as Provisional
            self.set_state(&spec_key, SpecState::Provisional(return_type.clone()));
        } else {
            // if no open-cycles, mark all provisinal Types as Settled
            self.settle_provisional();
        }

        Ok(return_type)
    }

    /// Kleene iteration for a recursive function's return type.
    ///
    /// `first` is F(⊥): the body analyzed with the recursion guard answering
    /// every self-call with `Bottom`. Re-analyze with that answer seeded as
    /// `UnderIteration` — a lookup reads the seed instead of firing the guard —
    /// until the result stops moving. For `range-helper` that is two rounds:
    ///
    ///   F(⊥)          = phi[List<Bottom> (nil), ListCons(Int, ⊥) = ⊥] = List<Bottom>
    ///   F(List<⊥>)    = phi[List<Bottom>, ListCons(Int, List<Bottom>)] = List<Int>
    ///   F(List<Int>)  = List<Int>                                       ← fixed
    ///
    /// The chain ascends (each round can only widen what the previous one knew)
    /// and `cap_depth` keeps its height finite, so it settles. A shape that
    /// gains a wrapper per round — `(cons (f x) '())` — settles at the cap
    /// rather than climbing forever. `MAX_FIXPOINT_ROUNDS` is a backstop for
    /// anything that still fails to converge; it degrades to `Any`, which is
    /// sound, just imprecise.
    ///
    /// Mutual recursion: re-seeding the head alone is not enough, because a
    /// callee reached through the cycle was cached against the head's ⊥ and
    /// would hit that stale entry every round. Each round evicts the provisional
    /// entries, so the whole cycle re-derives. Cycle length costs no extra
    /// rounds — one round makes a full trip, since each member is evicted and
    /// re-derived transitively.
    fn iterate_return_type(
        &mut self,
        spec_key: &SpecKey,
        analyze_id: FunctionId,
        abi: SpecAbi,
        first: Type,
    ) -> Result<Type> {
        let mut current = first;

        for _ in 0..MAX_FIXPOINT_ROUNDS {
            self.set_state(spec_key, SpecState::UnderIteration(current.clone()));
            self.evict_provisional();

            let next = self.process_function(&analyze_id, abi)?;
            if next == current {
                return Ok(current);
            }
            current = next;
        }

        // Gave up: seed the erased answer and take one more pass, so the body's
        // SSA types agree with what callers are told. Returning `Any` while the
        // clone kept the last (arbitrarily deep) round's types would leave the
        // two disagreeing — and that depth is exactly what the Stage 6 cap is
        // for. By monotonicity the result under `Any` over-approximates the
        // real fixpoint, so this is sound, just imprecise.
        self.set_state(spec_key, SpecState::UnderIteration(Type::Any));
        self.evict_provisional();
        self.process_function(&analyze_id, abi)
    }

    /// Create or reuse the specialized clone `spec_key` identifies.
    /// Checks namespace.specialization_cache for cross-REPL persistence first.
    /// `param_types` are the key's own (sanitized) types, passed separately only
    /// to keep them borrowable while `self` is mutated.
    fn get_or_create_clone(
        &mut self,
        spec_key: &SpecKey,
        param_types: &[Type],
    ) -> Result<FunctionId> {
        let original_id = spec_key.func();
        let abi = spec_key.abi();
        let param_fn_ids = spec_key.param_fn_ids().to_vec();

        // Check cross-REPL specialization cache first
        if let Some(&clone_id) = self.cs.specialization_cache.get(spec_key) {
            return Ok(clone_id);
        }

        // Create new specialized clone
        let (mut cloned, ssa_remap) = self.cs
            .clone_function(original_id)
            .ok_or(anyhow!(
                "get_or_create_clone: FunctionId {:?} not found", original_id
            ))?;

        let original_param_ssas: Vec<SsaId> = self.cs.functions
            .get(&original_id)
            .map(|f| f.params.iter().map(|p| p.id).collect())
            .unwrap_or_default();

        for (i, param_ty) in param_types.iter().enumerate() {
            if i < cloned.params.len() {
                let declared_ty = self.cs.functions[&original_id].params[i].ty().clone();
                // Same reason as the TypeAssert arm: an annotated param whose
                // element conflicts with the argument's meets to a `Vector<Bottom>`
                // that is not itself `Bottom`, so a top-level test lets the call
                // through and the failure surfaces later as an internal message.
                if declared_ty.contradicts(param_ty) {
                    bail!("TypeError: {} (FunctionId: {original_id}) declares parameter {i} as {}, cannot be called with {}",
                        self.cs.functions[&original_id].name,
                        self.nss.display_type(&declared_ty), self.nss.display_type(param_ty));
                }
                // …and a PROTOCOL annotation is a bound, which `contradicts`
                // cannot see: `meet` narrows a protocol to whatever it meets,
                // optimistically, because the membership question needs the
                // registry (§9.4 consumer 2). Answering it here means the
                // error names the offending argument at the boundary instead
                // of surfacing as a method-miss deep in the callee's body —
                // and it fires BEFORE the clone is cached, so a rejected call
                // leaves no half-analyzed specialization behind.
                self.check_protocol_bound(&declared_ty, param_ty, original_id, i)?;
                let clone_ty = declared_ty.meet(param_ty);
                let param_rep = match abi {
                    SpecAbi::Canonical => Rep::canonical(&clone_ty),
                    SpecAbi::AllBoxed => Rep::Boxed
                };
                cloned.params[i].ty = TypeRep { ty: clone_ty.clone(), rep: param_rep };
                // SsaInfo must carry the same rep as the param — passes that
                // read stored reps (normalize_call_args) depend on it.
                if let Some(&orig_ssa) = original_param_ssas.get(i) {
                    let new_ssa = ssa_remap[&orig_ssa];
                    if let Some(fn_id) = param_fn_ids.get(i).copied().flatten() {
                        self.cs.add_ssa_info_with_rep(new_ssa, param_ty.clone(), param_rep, Some(fn_id));
                    } else {
                        self.cs.set_ssa_type_and_rep(new_ssa, param_ty.clone().with_rep(param_rep));
                    }
                }
            }
        }

        // Copy SSA type info for all remapped SSAs from the original
        for (orig_ssa, new_ssa) in &ssa_remap {
            if let Some(info) = self.cs.lookup_ssa_info(orig_ssa).cloned() {
                // Don't overwrite params we just set above.
                // Carries the rep, not just the type: `add_ssa_info` would
                // stamp the canonical rep and silently demote the original's
                // `Int^boxed` (a `count`/`first` dest) to native Int.
                if !self.cs.ssa_types.contains_key(new_ssa) {
                    self.cs.add_ssa_info_with_rep(*new_ssa, info.ty, info.rep, info.function_id);
                }
            }
        }

        let clone_id = cloned.id;

        // Always rewrite self-recursive DirectCalls to point to clone
        for bb in &mut cloned.blocks {
            for instr in &mut bb.instructions {
                if let Instruction::DirectCall { func, .. } = instr {
                    if *func == original_id {
                        *func = clone_id;
                    }
                }
            }
        }

        self.cs.clone_origins.insert(clone_id, original_id);
        self.cs.specialization_cache.insert(spec_key.clone(), clone_id);
        self.cs.functions.insert(clone_id, cloned);

        Ok(clone_id)
    }

    /// The declared return of a dynamically-dispatched method call, read
    /// through the receiver (§9.4 consumer 3). A `Protocol(p, args)`-typed
    /// receiver binds `p`'s type variables for the call, so a method DECLARED
    /// by `p` returns its signature with those bindings substituted; anything
    /// else keeps today's answer.
    ///
    /// The result still sanitizes: a protocol-valued return (`rest` promises
    /// `(? (Seq T))`) is an abstract type at a dynamic boundary, so it lands
    /// as `Any` exactly as before — substitution buys the ELEMENT-typed
    /// returns (`first`, `nth`), which is where the payoff is.
    fn declared_return_for(&self, entry: &crate::ir::method_table::MethodEntry, receiver: Option<&Type>) -> Type {
        use crate::ir::method_table::MethodKind;
        let declared = &entry.sig.return_type;
        let (Some(Type::Protocol(rtid, rargs)), MethodKind::Protocol(ptid)) = (receiver, entry.kind)
            else { return declared.sanitize_abstract() };
        if *rtid != ptid {
            // A method of a DIFFERENT protocol on this receiver: nothing here
            // binds that protocol's variables (a `(Seq T)` says nothing about
            // `Counted`'s parameter), so the declared sig stays abstract.
            return declared.sanitize_abstract();
        }
        let Some(crate::ir::namespaces::TypeDef::Protocol { params, .. }) = self.nss.type_def(ptid) else {
            return declared.sanitize_abstract();
        };
        if params.len() != rargs.len() {
            return declared.sanitize_abstract();
        }
        let bindings: HashMap<String, Type> =
            params.iter().cloned().zip(rargs.iter().cloned()).collect();
        declared.substitute(&bindings).sanitize_abstract()
    }

    /// Does `actual` satisfy every protocol bound `declared` states (§9.4
    /// consumer 2)? Only CONCRETE arguments are judged: an abstract one has
    /// no membership fact to check yet, and the dynamic tier's method-miss is
    /// already the right runtime answer for it. Recurses into containers, so
    /// `xs@[(Seq Int)]` binds the elements too.
    ///
    /// Note the asymmetry with `satisfies?`, which reads the same registry:
    /// there a Top-type fallback deliberately does not count, and here it
    /// cannot either — the bound promises the protocol's methods resolve for
    /// this type, and a fallback is not that promise. A type that only
    /// reduces through `(extend-type Any Reducible …)` is rejected by a
    /// `(Reducible T)` bound, which is the honest reading of the annotation.
    fn check_protocol_bound(&self, declared: &Type, actual: &Type, fid: FunctionId, idx: usize) -> Result<()> {
        match (declared, actual) {
            (Type::Protocol(ptid, _), a) if a.is_concrete() => {
                if self.nss.implements(a, *ptid).is_none() {
                    bail!("TypeError: {} does not implement {} — FunctionId: {fid} declares parameter {idx} with that bound",
                        self.nss.display_type(a), self.nss.display_type(declared));
                }
                Ok(())
            }
            (Type::List(d), Type::List(a))
            | (Type::Vector(d), Type::Vector(a))
            | (Type::Set(d), Type::Set(a)) => self.check_protocol_bound(d, a, fid, idx),
            (Type::Map(dk, dv), Type::Map(ak, av)) => {
                self.check_protocol_bound(dk, ak, fid, idx)?;
                self.check_protocol_bound(dv, av, fid, idx)
            }
            _ => Ok(()),
        }
    }

    /// Run worklist-based type inference on a single function (analysis only).
    /// Returns the predicted return type without mutating the function's IR.
    pub fn process_function(&mut self, func_id: &FunctionId, abi: SpecAbi) -> Result<Type> {
        let mut function = self.cs.functions.get(func_id)
            .ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?
            .clone();

        function.compute_predecessors();
        let outer = std::mem::replace(&mut self.scope, FunctionScope::of(&function));
        self.initialize_types(&function);
        let result = self.run_worklist(&function);
        self.scope = outer;
        result?;

        Ok(self.compute_return_type(&function, abi))
    }

    fn run_worklist(&mut self, function: &Function) -> Result<()> {
        let users = Self::using_blocks(function);
        let mut worklist = VecDeque::new();
        let mut queued = HashSet::new();
        let mut iterations = 0;
        worklist.push_back(function.entry_block);
        queued.insert(function.entry_block);

        while let Some(bb_id) = worklist.pop_front() {
            queued.remove(&bb_id);
            // A block's first processing is a change to every successor: a
            // successor's phi that ran earlier read this block's values as
            // `Bottom` (not yet in `typed`), even if the values' types match
            // their seeds and nothing here "changed".
            let first_visit = self.scope.reached.insert(bb_id);
            let changed = self.process_block(function, bb_id)?;

            if let Some(bb) = function.find_bloc(bb_id) {
                for successor_id in self.cs.live_successors(bb) {
                    if (first_visit || !changed.is_empty() || !self.scope.reached.contains(&successor_id))
                        && queued.insert(successor_id)
                    {
                        worklist.push_back(successor_id);
                    }
                }
            }
            for user in changed.iter().filter_map(|id| users.get(id)).flatten() {
                if self.scope.reached.contains(user) && queued.insert(*user) {
                    worklist.push_back(*user);
                }
            }

            iterations += 1;
            if iterations > MAX_ITERATIONS {
                bail!("Type inference pass did not converge in {} iterations", MAX_ITERATIONS);
            }
        }
        Ok(())
    }

    /// The blocks that read each value from OUTSIDE the instruction sequence
    /// that defined it: a use in another block, a phi, or a branch condition.
    /// A change to the value requeues them; a use later in the defining block
    /// is already covered by processing that block in order.
    fn using_blocks(f: &Function) -> HashMap<SsaId, Vec<BlockId>> {
        let mut users: HashMap<SsaId, Vec<BlockId>> = HashMap::new();
        for bb in &f.blocks {
            let mut defined_here = HashSet::new();
            let mut record = |id: SsaId| {
                let blocks = users.entry(id).or_default();
                if !blocks.contains(&bb.id) {
                    blocks.push(bb.id);
                }
            };
            for i in &bb.instructions {
                let is_phi = matches!(i, Instruction::Phi { .. });
                for used in i.uses() {
                    if is_phi || !defined_here.contains(&used) {
                        record(used);
                    }
                }
                if let Some(dest) = i.dest() {
                    defined_here.insert(dest.id);
                }
            }
            if let Terminator::Branch { condition, .. } = &bb.terminator {
                if !defined_here.contains(condition) {
                    record(*condition);
                }
            }
        }
        users
    }

    fn edge_is_live(&self, f: &Function, from: BlockId, to: BlockId) -> bool {
        self.scope.reached.contains(&from)
            && f.find_bloc(from).is_some_and(|bb| self.cs.live_successors(bb).contains(&to))
    }

    /// Predict the return type after box removal, without mutating IR.
    /// This mirrors what apply_types would compute.
    fn compute_return_type(&self, f: &Function, abi: SpecAbi) -> Type {
        if f.is_entry_point() {
            // Entry functions return from JIT boundary — always boxed
            return f.blocks.iter()
                .find_map(|bb| match &bb.terminator {
                    Terminator::Return { value } => Some(value),
                    _ => None,
                })
                .and_then(|v| self.cs.lookup_ssa_type(v).cloned())
                .unwrap_or(Type::Any);
        }

        let has_any_params = f.params.iter().any(|p| *p.ty() == Type::Any);
        let mut return_type = Type::Bottom;
        let live = self.cs.live_blocks(f);

        for bb in f.blocks.iter().filter(|bb| live.contains(&bb.id)) {
            if let Terminator::Return { value: return_value } = &bb.terminator {
                let mut effective_type = self.cs.lookup_ssa_type(return_value)
                    .cloned().unwrap_or(Type::Any);

                // Predict box removal: if the return value is a Box whose input
                // is a concrete scalar (Int/Bool), apply_types will remove the box
                if !has_any_params && abi == SpecAbi::Canonical {
                    if let Some(Instruction::Box { value: unboxed_id, .. }) =
                        bb.instructions.iter().find(|i| {
                            matches!(i, Instruction::Box { dest, .. } if dest.id == *return_value)
                        })
                    {
                        if let Some(ty) = self.cs.lookup_ssa_type(unboxed_id) {
                            if Rep::canonical(ty) == Rep::Native {
                                effective_type = ty.clone();
                            }
                        }
                    }
                }

                return_type = return_type.join(&effective_type);
            }
        }

        // Mirror the applicator's §5e: an arithmetic result inference could
        // only call `Numeric` is emitted as a runtime-dispatched op with an
        // `Any^boxed` dest, so that is what a caller receives. Reporting
        // `Numeric` let the caller's own §5e read it as Int and unbox a
        // record.
        if return_type == Type::Numeric { Type::Any } else { return_type }
    }

    fn initialize_types(&mut self, f: &Function) {
        for param in &f.params {
            // Preserve the param's declared rep — set_ssa_type would stamp the
            // canonical one, wiping an AllBoxed clone's (T, Boxed) params.
            self.cs.set_ssa_type_and_rep(param.id, param.ty.clone());
            self.scope.typed.insert(param.id);
        }

        for bb in &f.blocks {
            bb.instructions
                .iter()
                .filter_map(|i| match i {
                    Instruction::Const { dest, value } =>
                        Some((dest.id, Self::const_type(value))),
                    _ => None
                }).for_each(|(id, ty)| {
                    self.cs.set_ssa_type(id, ty);
                    self.scope.typed.insert(id);
                });
        }
    }

    /// Process a single basic block, returning whether any SSA types changed.
    fn const_type(value: &Constant) -> Type {
        match value {
            Constant::Bool(b) => Type::BoolConst(*b),
            _ => value.ty(),
        }
    }

    fn process_block(&mut self, f: &Function, bb_id: BlockId) -> Result<Vec<SsaId>> {
        let bb = f.find_bloc(bb_id)
                                .ok_or(anyhow!("Unknown blockId: {} in FunctionId: {:?}", bb_id, f.id))?;

        let mut changed = Vec::new();
        for i in &bb.instructions {
            let new_tr = self.infer_instruction(f, i, bb)?;
            if let Some(dest) = i.dest() {
                // Compare the PAIR, not just the type. A dest seeded with the
                // canonical rep (a clone's copied SSA info) whose inferred type
                // is unchanged would otherwise keep the wrong rep forever —
                // `Count` re-infers to `Int` either way, and the `Int^boxed`
                // never lands.
                let old_tr = self.cs.lookup_ssa_info(&dest.id)
                    .map(|i| (i.ty.clone(), i.rep));

                if old_tr.as_ref() != Some(&(new_tr.ty.clone(), new_tr.rep)) {
                    self.cs.set_ssa_type_and_rep(dest.id, new_tr);
                    changed.push(dest.id);
                }
                self.scope.typed.insert(dest.id);
            }
        }

        Ok(changed)
    }

    /// Site 1 of the method-table funnel: "what does this operator do with
    /// these types?" is answered by the resolved method impl. `Intrinsic`
    /// impls delegate back to the operator's own typing rule (a return type is
    /// a *function* of the arg types — `(first xs)` projects the element type —
    /// which a per-tuple constant cannot express), so the operator core is
    /// behavior-preserving by construction. A `Function` impl (Phase P's
    /// `extend-type`) contributes its declared return type. `Unresolved`,
    /// no entry, or an unnamed operator → the operator rule, exactly as
    /// before the table existed. `Ambiguous` also falls back for now; it
    /// becomes a compile error when user registration exists.
    /// A record type with its own `lazy?` row: a lazy seq.
    fn is_lazy_record(&self, ty: &Type) -> bool {
        matches!(ty, Type::Record { .. })
            && self.nss.resolve_fqs(CORE_NAMESPACE_NAME, "lazy?")
                .and_then(|id| self.nss.method_entry(id))
                .is_some_and(|entry| matches!(entry.resolve(std::slice::from_ref(ty)),
                    Resolution::One(mi) if matches!(mi.body, crate::ir::method_table::MethodBody::Function(_))))
    }

    fn method_result_type(&self, op: &Operator, arg_types: &[Type]) -> Type {
        // `cons` onto a seq record or a collection that is not a list builds
        // a `core/Cons` record (`runtime_cons_onto`), so that is its type.
        if matches!(op, Operator::ListCons) {
            if let Some(Type::Record { .. } | Type::Vector(_) | Type::String | Type::Map(..) | Type::Set(_)) = arg_types.get(1) {
                if let Some(cons @ Type::Record { .. }) = self.nss.resolve_type_fqn(CORE_NAMESPACE_NAME, "Cons") {
                    return cons;
                }
            }
        }
        // `(reduced? x)` on a record: true for `core/Reduced`, false for
        // every other record type.
        if matches!(op, Operator::IsReduced) {
            if let Some(Type::Record { tid, .. }) = arg_types.first() {
                let is_reduced = matches!(self.nss.resolve_type_fqn(CORE_NAMESPACE_NAME, "Reduced"),
                    Some(Type::Record { tid: reduced, .. }) if reduced == *tid);
                return Type::BoolConst(is_reduced);
            }
        }
        // `concat` with a lazy seq among its arguments answers a chain of
        // `core/Concat` views (`runtime_list_concat`); with one argument that
        // is not nil, that argument.
        if matches!(op, Operator::ListConcat) && arg_types.iter().all(|t| t.is_concrete())
            && arg_types.iter().any(|t| self.is_lazy_record(t))
        {
            let kept: Vec<&Type> = arg_types.iter().filter(|t| **t != Type::Nil).collect();
            match kept.as_slice() {
                [only] => return (*only).clone(),
                _ => if let Some(view @ Type::Record { .. }) = self.nss.resolve_type_fqn(CORE_NAMESPACE_NAME, "Concat") {
                    return view;
                },
            }
        }
        if let Some(entry) = op.name()
            .and_then(|n| self.nss.resolve_fqs(CORE_NAMESPACE_NAME, n))
            .and_then(|id| self.nss.method_entry(id))
        {
            let widened: Vec<Type> = arg_types.iter().map(Type::widen_consts).collect();
            if let Resolution::One(mi) = entry.resolve(&widened) {
                return mi.result_type_rep(&widened).ty;
            }
        }
        op.result_type(arg_types)
    }

    /// `call-with-prompt` answers what its thunk returns or what its handler
    /// returns; `unwind-protect` answers what its thunk returns.
    fn prompt_result_type(&mut self, op: &Operator, args: &[SsaId]) -> Result<Option<Type>> {
        let ty = match (op, args) {
            (Operator::CallWithPrompt, [_, thunk, handler]) => {
                let returned = self.function_value_result_type(thunk, &[])?;
                let handled = self.function_value_result_type(handler, &[Type::Any])?;
                returned.join(&handled)
            }
            (Operator::UnwindProtect, [thunk, _]) => self.function_value_result_type(thunk, &[])?,
            _ => return Ok(None),
        };
        Ok(Some(match ty.widen_consts() {
            Type::Numeric => Type::Any,
            ty => ty,
        }))
    }

    /// What a function value answers when the runtime calls it with
    /// arguments of these types.
    fn function_value_result_type(&mut self, func: &SsaId, param_types: &[Type]) -> Result<Type> {
        let known = self.cs.lookup_ssa_info(func).and_then(|i| i.function_id)
            .filter(|f_id| self.cs.functions.get(&self.cs.original_of(*f_id))
                .is_some_and(|f| !f.variadic && f.params.len() == param_types.len()));
        match known {
            Some(f_id) => self.analyze_function(f_id, param_types, &vec![None; param_types.len()], SpecAbi::Canonical),
            None => Ok(match self.cs.lookup_ssa_type(func) {
                Some(Type::Function { return_type, .. }) => return_type.widen_consts(),
                _ => Type::Any,
            }),
        }
    }

    fn infer_instruction(&mut self, f: &Function, i: &Instruction, bb: &BasicBlock) -> Result<TypeRep> {
        let ty = self.infer_instruction_type(f, i, bb)?;
        // A proved Bool is a fact about ONE value. Only a value that is that
        // Bool — a constant, a predicate, a merge, a call result — keeps it;
        // anything built from it (a list, a closure, a global) forgets it.
        let ty = match i {
            Instruction::Const { .. } | Instruction::Phi { .. } | Instruction::Narrow { .. }
            | Instruction::TypeAssert { .. } | Instruction::DirectCall { .. }
            | Instruction::Call { .. } | Instruction::MethodCall { .. } => ty,
            Instruction::PrimOp { args, .. } if !args.iter().any(|a| self.scope.redefinable.contains(a)) => ty,
            _ => ty.widen_consts(),
        };
        let rep = match i {
            // A MethodCall resolving to an Intrinsic row IS that operator —
            // the applicator rewrites it to the PrimOp — so the dest rep must
            // be the OPERATOR's contract, not MethodCall's canonical default
            // (the poly collection ops return boxed ptrs; canonical Int^Native
            // for a `count` dest would misread the pointer as an integer).
            Instruction::MethodCall { method, args, .. } => {
                let arg_types: Vec<Type> = args.iter()
                    .map(|a| self.cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();
                match self.nss.method_entry(*method).map(|e| e.resolve(&arg_types)) {
                    Some(Resolution::One(mi)) => {
                        if let crate::ir::method_table::MethodBody::Intrinsic(op) = &mi.body {
                            op.dest_rep(&ty)
                        } else {
                            i.dest_rep(&ty)
                        }
                    }
                    _ => i.dest_rep(&ty),
                }
            }
            _ => i.dest_rep(&ty),
        };
        Ok(TypeRep {ty, rep})
    }

    fn infer_instruction_type(&mut self, f: &Function, i: &Instruction, bb: &BasicBlock) -> Result<Type> {
        match i {
            Instruction::Const { value, .. } => Ok(Self::const_type(value)),
            Instruction::PrimOp { op, args, dest } => {
                let arg_types: Vec<_> = args
                                            .iter()
                                            .map(|a| self.cs.lookup_ssa_type(a).unwrap_or(&Type::Any))
                                            .cloned()
                                            .collect();
                match (op, &dest.ty.ty, arg_types.as_slice()) {
                    // A creation the builder typed from an `(Atom T)`
                    // annotation: the cell is a `T` cell from birth.
                    (Operator::AtomNew, Type::Atom(elem), [held]) if **elem != Type::Any => {
                        if !held.coerces_to(elem) && held.contradicts(elem) {
                            bail!("atom: cannot create an (Atom {}) holding {}",
                                self.nss.display_type(elem), self.nss.display_type_with_article(held));
                        }
                        return Ok(dest.ty.ty.clone());
                    }
                    (Operator::AtomReset, _, [Type::Atom(elem), stored]) if **elem != Type::Any => {
                        if !stored.coerces_to(elem) && stored.contradicts(elem) {
                            bail!("reset!: cannot store {} into an (Atom {})",
                                self.nss.display_type_with_article(stored), self.nss.display_type(elem));
                        }
                    }
                    _ => {}
                }
                if let Some(ty) = self.prompt_result_type(op, args)? {
                    return Ok(ty);
                }
                Ok(self.method_result_type(op, &arg_types))
            },
            Instruction::LoadGlobal { late_bound: true, .. } => Ok(Type::Any),
            Instruction::LoadGlobal { dest, sym_id, expected_type, .. } => {
                if let Some(bnd) = self.cs.lookup_global_binding(sym_id).cloned() {
                    // A top-level form reads a global defined from a call
                    // at the type its value was found to have.
                    let ty = match self.cs.top_level_value_types.get(sym_id) {
                        Some(found) if bnd.ty == Type::Any && f.is_entry_point() => found.clone(),
                        _ => bnd.ty.widen_consts(),
                    };
                    self.cs.add_ssa_info(dest.id, ty.clone(), bnd.function_id);
                    Ok(ty)
                } else {
                    Ok(expected_type.clone().unwrap_or(Type::Any))
                }
            },
            // Captured vals are always boxed at runtime: (Any, Boxed).
            // type_applicator will inject Unbox if downstream usage needs a refined type
            Instruction::LoadCapture { .. } => Ok(Type::Any),
            // THE static-dispatch decision point (§9.2): a protocol call with
            // resolvable argument types analyzes the chosen impl like any
            // DirectCall — the caller sees the impl's INFERRED return type
            // (which may be more specific than the declared contract, the
            // §4.2 property). EVERY other outcome keeps the declared return
            // and stays a dynamic-dispatch boundary — including NoMethod and
            // Ambiguous. Bailing here is NOT an option: an error thrown
            // mid-analyze_function leaves a half-analyzed clone in the
            // persistent specialization cache, and the next line reuses the
            // poisoned clone (found the hard way — a failed `(dyn 7)` then
            // extend-type then retry called a stale clone with the wrong
            // return ABI). runtime_method_dispatch reports the miss
            // gracefully with the same "no method …" message.
            Instruction::MethodCall { method, args, .. } => {
                let arg_types: Vec<Type> = args.iter()
                    .map(|a| self.cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();
                let entry = self.nss.method_entry(*method)
                    .ok_or_else(|| anyhow!("MethodCall to unknown method {method}"))?;
                let fallback = entry.fallback;
                match entry.resolve(&arg_types) {
                    Resolution::One(mi) => match &mi.body {
                        crate::ir::method_table::MethodBody::Function(fid) => {
                            let fid = *fid;
                            let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                                .map(|a| self.cs.lookup_ssa_info(a).and_then(|i| i.function_id))
                                .collect();
                            self.analyze_function(fid, &arg_types, &arg_fn_ids, SpecAbi::Canonical)
                        }
                        crate::ir::method_table::MethodBody::Intrinsic(op) => {
                            let op = *op;
                            match self.prompt_result_type(&op, args)? {
                                Some(ty) => Ok(ty),
                                None => Ok(self.method_result_type(&op, &arg_types)),
                            }
                        }
                    },
                    // The Top-type impl (`extend-type Any …`, the fallback
                    // slot): NoMethod with a registered fallback analyzes it
                    // like a chosen impl — Julia-style, the "most general
                    // method". It even specializes per concrete receiver.
                    Resolution::NoMethod if fallback.is_some() => {
                        let fid = fallback.unwrap();
                        let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                            .map(|a| self.cs.lookup_ssa_info(a).and_then(|i| i.function_id))
                            .collect();
                        self.analyze_function(fid, &arg_types, &arg_fn_ids, SpecAbi::Canonical)
                    }
                    // Mixed numerics reach the PrimOp through the coercion
                    // pass, so they must TYPE as it does — `(+ 1 2.5)` is
                    // Float, not the declared summary sanitized to Any.
                    Resolution::NoMethod => match entry.intrinsic_fallback(&arg_types) {
                        Some(op) => Ok(self.method_result_type(&op, &arg_types)),
                        None => Ok(self.declared_return_for(entry, arg_types.first())),
                    },
                    // sanitize: a parametric protocol's declared return may
                    // mention type vars / protocol types — at a dynamic
                    // boundary those are Any. Unless the RECEIVER is typed by
                    // the very protocol that declares this method (§9.4
                    // consumer 3, the typeclass payoff): then its type
                    // arguments bind the protocol's variables and the
                    // declared sig is a real type fact — `(first s@(Seq Int))`
                    // is `(? Int)`, so `(+ (first s) 1)` types in the GENERIC
                    // function without waiting for a specialized clone.
                    // Dispatch is unaffected and stays dynamic.
                    _ => Ok(self.declared_return_for(entry, arg_types.first())),
                }
            }
            // Field access is typed with no inference work at all (§7.2): the
            // declared field type is a def-table lookup. `dest_rep` forces
            // Boxed, so a declared Int field is honest `Int^boxed`.
            Instruction::MakeRecord { type_id, .. } => Ok(self.nss.record_type(*type_id)),
            Instruction::RecordGet { type_id, field_index, .. } => {
                Ok(self.nss.type_def(*type_id)
                    .and_then(|def| match def {
                        TypeDef::Record { fields, .. } =>
                            fields.get(*field_index as usize).map(|(_, ty)| ty.clone()),
                        _ => None,
                    })
                    .unwrap_or(Type::Any))
            },
            Instruction::NativeCall { func, args, .. } => {
                let nat_sig = self.cs.native_functions.get(func)
                    .ok_or_else(|| anyhow!("infer_instruction_type cannot find NativeCall func, SymbolId: {func}"))?;
                for (i, ((pname, ctype), arg)) in nat_sig.params.iter().zip(args).enumerate() {
                    let arg_ty = self.cs.lookup_ssa_type(arg).cloned().unwrap_or(Type::Any);
                    let promotes = matches!(ctype, CType::F32 | CType::F64) && arg_ty == Type::Int;
                    if !promotes && Type::from(ctype).contradicts(&arg_ty) {
                        let declared = match ctype {
                            CType::Struct(tid) => self.nss.type_def(*tid).map(|d| d.name().to_string())
                                .unwrap_or_else(|| ctype.to_string()),
                            CType::Ptr(Some(_)) => self.nss.display_type(&Type::from(ctype)),
                            _ => ctype.to_string(),
                        };
                        bail!("TypeError: {} declares parameter {i} ({pname}) as {declared}, cannot be called with {}",
                            nat_sig.name, self.nss.display_type(&arg_ty));
                    }
                }
                Ok(nat_sig.return_type.type_rep().ty)
            },
            Instruction::PtrLoad { ptr, slot, guard, .. } => {
                let ptr_ty = self.cs.lookup_ssa_type(ptr).cloned().unwrap_or(Type::Any);
                if Type::CPtr(None).contradicts(&ptr_ty) {
                    let op = if guard.is_some() { "field access" } else { "ptr-deref" };
                    bail!("TypeError: {op} expects a Ptr, found {ptr_ty}");
                }
                Ok(Type::from(&slot.ctype))
            },
            Instruction::MakeCStruct { type_id, slots, args, .. } => {
                for (i, (slot, arg)) in slots.iter().zip(args).enumerate() {
                    let arg_ty = self.cs.lookup_ssa_type(arg).cloned().unwrap_or(Type::Any);
                    let promotes = matches!(slot.ctype, CType::F32 | CType::F64) && arg_ty == Type::Int;
                    if !promotes && Type::from(&slot.ctype).contradicts(&arg_ty) {
                        let name = self.nss.type_def(*type_id).map(|d| d.name().to_string()).unwrap_or_default();
                        bail!("TypeError: {name} field {i} is {}, cannot construct it from {}",
                            slot.ctype, self.nss.display_type(&arg_ty));
                    }
                }
                Ok(Type::CPtr(Some(*type_id)))
            },
            Instruction::PtrStore { ptr, slot, value, guard } => {
                let op = if guard.is_some() { "set!" } else { "ptr-set!" };
                let ptr_ty = self.cs.lookup_ssa_type(ptr).cloned().unwrap_or(Type::Any);
                if Type::CPtr(None).contradicts(&ptr_ty) {
                    bail!("TypeError: {op} expects a Ptr, found {ptr_ty}");
                }
                let val_ty = self.cs.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                let promotes = matches!(slot.ctype, CType::F32 | CType::F64) && val_ty == Type::Int;
                if !promotes && Type::from(&slot.ctype).contradicts(&val_ty) {
                    bail!("TypeError: {op} stores a {}, cannot store {}", slot.ctype, self.nss.display_type(&val_ty));
                }
                Ok(Type::Nil)
            },
            Instruction::StoreGlobal { .. } => {
                Ok(Type::Any)
            },
            Instruction::DirectCall { func, args, .. } => {
                let arg_types: Vec<_> = args.iter()
                    .map(|a| self.cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();
                let arg_fn_ids: Vec<_> = args.iter()
                    .map(|a| self.cs.lookup_ssa_info(a).and_then(|i| i.function_id))
                    .collect();
                self.analyze_function(*func, &arg_types, &arg_fn_ids, SpecAbi::Canonical)
            },
            Instruction::Call { func, args, packed, .. } => {
                if let Some(SsaInfo { function_id: Some(f_id), .. }) = self.cs.lookup_ssa_info(func).cloned() {
                    // A RAW-shape call to a variadic callee (e.g. a HOF body
                    // calling a threaded variadic lambda) must NOT be
                    // monomorphized: the runtime indirect path packs the rest
                    // args. Packed-shape calls (emit_call packed them, and
                    // stamped the flag) specialize normally — arity guessing
                    // is ambiguous for rest-only fns.
                    let original = self.cs.original_of(f_id);
                    let raw_variadic_call = self.cs.functions.get(&original)
                        .map(|f| f.variadic && !*packed)
                        .unwrap_or(false);
                    if raw_variadic_call {
                        return Ok(Type::Any);
                    }
                    // Monomorphize only when EVERY arg type is concrete;
                    // abstract-arg sites stay indirect and get tag-typed at
                    // runtime. The gate lives in `for_concrete_call` so it
                    // cannot drift from rewrite_calls', which would have this
                    // analysis create keys the rewrite never looks up.
                    if let Some(key) = SpecKey::for_concrete_call(
                        self.cs, f_id, args, SpecAbi::Canonical)
                    {
                        self.analyze_function(
                            f_id, key.param_types(), key.param_fn_ids(), key.abi())
                    } else {
                        // A record constructor answers its record whatever
                        // it is handed: the call stays indirect, its result
                        // is known.
                        let constructed = self.cs.functions.get(&original)
                            .filter(|f| matches!(f.blocks.as_slice(), [bb]
                                if matches!(bb.instructions.as_slice(), [Instruction::MakeRecord { .. }])))
                            .map(|f| f.return_type.clone());
                        // Any other unknown/abstract call: boxed unknown
                        // result, like the no-identity case below.
                        Ok(constructed.unwrap_or(Type::Any))
                    }
                } else if let Some(Type::Function { return_type, .. }) = self.cs.lookup_ssa_type(func) {
                    Ok(return_type.widen_consts())
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeClosure { func, .. } => {
                // Try global binding first (for named functions)
                if let Some(fn_type) = self.cs.lookup_global_fn_id(*func).map(|b| b.ty.clone()) {
                    Ok(fn_type.clone())
                } else if let Some(f) = self.cs.functions.get(func) {
                    // For inline lambdas, construct type from function signature
                    Ok(Type::Function {
                        params: f.params.iter().map(|p| p.ty().clone()).collect(),
                        return_type: Box::new(f.return_type.clone())
                    })
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeVector { elements, .. } => Ok(Type::vector(self.compute_element_type(elements))),
            Instruction::MakeMap { elements, .. } => {
                Ok(Type::map(
                    self.type_join_elements(elements.iter().step_by(2)),
                    self.type_join_elements(elements.iter().skip(1).step_by(2))                
                ))
            },
            Instruction::MakeSet { elements, .. } => Ok(Type::set(self.compute_element_type(elements))),
            Instruction::MakeList { elements, .. } => Ok(Type::list(self.compute_element_type(elements))),
            Instruction::Retain { .. } | Instruction::Release { .. } => Ok(Type::Any),
            // The join is over what this pass has typed so far (`typed`):
            // an input not yet visited — a loop back-edge on the header's
            // first visit, or the phi itself when a loop variable is passed
            // through unchanged — contributes `Bottom` rather than the seed
            // its instruction still carries, and the worklist revisits the
            // header once the input's real type is known. Joining the seed
            // would pin the variable at `Numeric` (or at `Any`, for a
            // pass-through) with nothing to bring it back down.
            Instruction::Phi { dest, incoming } => {
                let inputs: Vec<SsaId> = incoming
                    .iter()
                    .filter(|(id, pred)| *id != dest.id
                        && self.scope.typed.contains(id)
                        && self.edge_is_live(f, *pred, bb.id))
                    .map(|(id, _)| *id)
                    .collect();
                let joined_type = inputs
                    .iter()
                    .map(|id| self.cs.lookup_ssa_type(id).unwrap_or(&Type::Any))
                    .fold(Type::Bottom, |acc, ty| acc.join(ty));
                // A function IDENTITY survives the phi when every input agrees
                // — the `f` a HOF helper threads unchanged through `(recur f
                // (rest s))`. Without it `(f x)` in the loop is a
                // `runtime_specialize_and_call` per element (respec: 6.7 µs →
                // 1.16 ms), with it a `DirectCall` to the callee's clone.
                let identity = inputs.first()
                    .and_then(|id| self.cs.lookup_ssa_info(id).and_then(|i| i.function_id))
                    .filter(|fid| inputs.iter().all(|id|
                        self.cs.lookup_ssa_info(id).and_then(|i| i.function_id) == Some(*fid)));
                self.cs.set_ssa_function_id(dest.id, identity);
                Ok(joined_type)
            },
            Instruction::Box { .. } => Ok(Type::Any),
            Instruction::Unbox { expected_type, .. } => Ok(expected_type.clone()),
            Instruction::Coerce { to, ..} => Ok(to.clone()),
            // Occurrence narrowing: the dest type is a pure function of the
            // value's CURRENT type and the branch polarity — recomputed on
            // every inference pass, so a clone whose param refined to
            // `(? Int)` = Union[Nil, Int] discharges the Nil here. Never
            // bails: an unnarrowable (or unreachable-branch) type passes
            // through unchanged.
            Instruction::Narrow { value, truthy, .. } => {
                let current = self.cs.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                Ok(if *truthy { current.narrow_truthy() } else { current.narrow_falsy() })
            }
            Instruction::TypeAssert { value, expected_type, .. } => {
                let current = self.cs.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                if current.coerces_to(expected_type) {
                    return Ok(expected_type.clone())
                }
                // `contradicts`, not `meet(..) == Bottom`: an element-level
                // conflict leaves the CONTAINER intact (`Vector<Bottom>`), so a
                // top-level emptiness test never fires for `[Int]` vs `[String]`
                // and the annotation's lie reaches codegen instead.
                if current.contradicts(expected_type) {
                    bail!("Type assertion conflict: value has type {current}, asserted {expected_type}");
                }
                Ok(current.meet(expected_type))
            },
            // ---- Native arrays (Phase A) ----
            Instruction::MakeArray { elem_ty, .. }
            | Instruction::MakeArrayFrom { elem_ty, .. } =>
                Ok(Type::Array(Box::new(elem_ty.clone()))),
            // Element type when the receiver is statically an array — this
            // is what makes the loop unboxed. Unknown receiver ⇒ Any (the
            // boxed generic escape path).
            Instruction::ArrayGet { arr, .. } => {
                match self.cs.lookup_ssa_type(arr) {
                    Some(Type::Array(elem)) => Ok((**elem).clone()),
                    _ => Ok(Type::Any),
                }
            }
            Instruction::ArrayLen { .. } => Ok(Type::Int),
            // A membership probe is a Bool whatever the receiver turns out to
            // be — no transfer work, and deliberately no constant folding
            // (see the instruction's comment).
            Instruction::Satisfies { .. } => Ok(Type::Bool),
            // `inferred-type` reports the type it is HANDED, so its own dest is a
            // String from the start; the applicator turns it into the
            // constant with the answer in it.
            Instruction::InferredType { .. } => Ok(Type::String),
            // The nominal id is a native Int whatever the scrutinee is —
            // non-records read as the never-matching sentinel at runtime.
            Instruction::RecordTypeId { .. } => Ok(Type::Int),
            // The no-match arm reports through the runtime-error channel and
            // yields nil.
            Instruction::MatchFail { .. } => Ok(Type::Nil),
            // No dest; check the write is storable. Only a PROVEN
            // contradiction bails (meet = Bottom and not the Int→Float
            // widening) — abstract values mid-fixpoint must pass through.
            Instruction::ArraySet { arr, value, .. } => {
                if let Some(Type::Array(elem)) = self.cs.lookup_ssa_type(arr).cloned() {
                    let val_ty = self.cs.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                    let widens = matches!((&val_ty, elem.as_ref()), (Type::Int, Type::Float));
                    if !widens && val_ty.meet(&elem) == Type::Bottom {
                        bail!("aset!: cannot store {val_ty} into an Array<{elem}> (widening only)");
                    }
                }
                Ok(Type::Any)
            }
        }
    }

    fn compute_element_type(&mut self, element_ids: &[SsaId]) -> Type {
        self.type_join_elements(element_ids.iter())
    }

    fn type_join_elements<'a>(&mut self, element_ids: impl Iterator<Item = &'a SsaId>) -> Type {
        Type::join_all(
        element_ids
            .map(|e| 
                self.cs
                .lookup_ssa_type(e)
                .unwrap_or(&Type::Any)))
    }
    
    /// No cycle is open, so every cycle that made an entry provisional has
    /// closed and its result is final. Without this they stay evictable, and a
    /// later unrelated cycle drops finished work — including its call rewrites.
    fn settle_provisional(&mut self)  {
        for s in self.specs.values_mut() {
            if let SpecState::Provisional(ty) = &s.state {
                s.state = SpecState::Settled(ty.clone())
            }
        }
    }
}
