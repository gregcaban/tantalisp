//! Diagnostics for lazy sequences (proposals/lazy-seqs.md §10): the places
//! where the choice between the eager arm and the lazy arm costs something
//! and nothing but the compiler can say so.
//!
//! The pass reads a function after types have been applied to it and before
//! the refcount pass, and only user code: the entry function and functions
//! defined after the standard library was loaded. Everything it reports is
//! decided from types and local data flow in one function.
//!
//! "A view" is a value whose type is one of the records a sequence function
//! answers in its lazy arm. A source, a `Lazy`, a `Cons` and a `LazySeq` are
//! not views here: walking a source twice costs nothing extra, and a
//! `LazySeq` remembers.

use std::collections::{HashMap, HashSet};

use crate::ir::compilation_state::CompilationState;
use crate::ir::instructions::{Function, Instruction, Terminator};
use crate::ir::ir_types::{Constant, FunctionId, Operator, SsaId, SymbolId, Type, TypeId};
use crate::ir::method_table::MethodBody;
use crate::ir::namespaces::{Namespaces, CORE_NAMESPACE_NAME};

/// The records a sequence function answers in its lazy arm, and their cursors.
const VIEW_TYPES: &[&str] = &[
    "Mapped", "MappedSeq", "Mapped2", "Mapped2Seq", "MapIndexed", "MapIndexedSeq",
    "Filtered", "FilteredSeq", "Taken", "TakenSeq", "Dropped",
    "TakenWhile", "TakenWhileSeq", "DroppedWhile", "TakeNth", "TakeNthSeq",
    "Concat", "ConcatSeq", "Mapcat", "MapcatSeq",
    "Interleaved", "InterleavedSeq", "Interposed", "InterposedSeq",
    "Partitioned", "PartitionedSeq", "PartitionedBy", "PartitionedBySeq",
    "Distinct", "DistinctSeq", "Deduped", "DedupedSeq", "Reductions", "ReductionsSeq",
];

/// Protocol methods the lints name. A call of one may have been resolved to a
/// row's function, which no global names.
const METHODS: &[&str] = &["first", "rest", "count", "nth", "doall", "reduce-internal"];

/// Sequence functions that, over an eager collection, process every element.
const WHOLE_PASS: &[&str] = &[
    "map", "filter", "remove", "keep", "keep-indexed", "map-indexed", "mapcat", "distinct",
    "dedupe", "interpose", "interleave", "partition", "partition-all", "partition-by",
    "flatten", "reductions", "map2", "take-nth", "drop-while", "concat",
];

/// Consumers that read part of a sequence, with the position of the
/// collection among their arguments.
const PARTIAL: &[(&str, usize)] =
    &[("first", 0), ("second", 0), ("nth", 0), ("take", 1), ("take-while", 1), ("some", 1)];

/// Consumers that reduce a whole sequence, with the position of the
/// collection among their arguments.
const REDUCING: &[(&str, usize)] = &[
    ("reduce", 2), ("sum", 0), ("into", 1), ("count", 0), ("length", 0), ("mapv", 1), ("filterv", 1),
    ("doall", 0), ("dorun", 0), ("run!", 1), ("frequencies", 0), ("group-by", 1), ("reduce-internal", 0),
];

/// Operators that are typed, and so compiled natively, only when their
/// operands are.
const ARITHMETIC: &[&str] = &["+", "-", "*", "/", "<", ">", "<=", ">=", "mod"];

const RANGES: &[&str] = &["range-to", "range-from", "range-step"];
const UNBOUNDED: &[&str] = &["range-all", "iterate", "repeat", "cycle"];

/// A literal range bound below this is not worth a hint.
const SMALL_RANGE: i64 = 1000;

enum Level {
    Warning,
    Hint,
}

/// Lint each of `fids` that is user code, and report what was found.
pub(crate) fn lint(cs: &mut CompilationState, nss: &Namespaces, fids: &[FunctionId]) {
    // Nothing is user code while the standard library loads.
    if cs.library_fn_limit == u32::MAX {
        return;
    }
    let user: Vec<FunctionId> = fids.iter().copied()
        .filter(|fid| cs.functions.get(fid).is_some_and(|f|
            f.is_entry_point() || cs.clone_origins.get(fid).copied().unwrap_or(*fid).0 >= cs.library_fn_limit))
        .collect();
    if user.is_empty() {
        return;
    }
    let found = {
        let Some(tables) = Tables::new(cs, nss) else { return };
        let mut found: Vec<(Level, String)> = Vec::new();
        for fid in &user {
            let Some(f) = cs.functions.get(fid) else { continue };
            FunctionLints::new(cs, &tables, f).run(&mut found);
        }
        found
    };
    for (level, msg) in found {
        if !cs.lints_reported.insert(msg.clone()) {
            continue;
        }
        match level {
            Level::Warning => cs.warn(msg),
            Level::Hint => cs.hint(msg),
        }
    }
}

/// What the lints need to know about the standard library, looked up once
/// per batch.
struct Tables {
    views: HashSet<TypeId>,
    /// Library functions bound to a global, by function id.
    globals: HashMap<FunctionId, String>,
    /// Rows of the methods in `METHODS`, by the function that implements them.
    rows: HashMap<FunctionId, &'static str>,
    methods: HashMap<SymbolId, &'static str>,
    /// The arithmetic and ordering methods of core.
    arithmetic: HashSet<SymbolId>,
    /// `core/LazySeq`, once the cell exists.
    lazy_seq: Option<TypeId>,
}

impl Tables {
    /// `None` before core's view records exist: there is nothing to lint.
    fn new(cs: &CompilationState, nss: &Namespaces) -> Option<Tables> {
        let views: HashSet<TypeId> = VIEW_TYPES.iter()
            .filter_map(|name| match nss.resolve_type_fqn(CORE_NAMESPACE_NAME, name) {
                Some(Type::Record { tid, .. }) => Some(tid),
                _ => None,
            })
            .collect();
        if views.is_empty() {
            return None;
        }
        let globals = cs.globals.values()
            .filter_map(|b| b.function_id.filter(|f| f.0 < cs.library_fn_limit).map(|f| (f, b.name.clone())))
            .collect();
        let mut rows = HashMap::new();
        let mut methods = HashMap::new();
        for name in METHODS {
            let Some(mid) = nss.resolve_fqs(CORE_NAMESPACE_NAME, name) else { continue };
            methods.insert(mid, *name);
            let Some(entry) = nss.method_entry(mid) else { continue };
            for row in &entry.impls {
                if let MethodBody::Function(fid) = row.body {
                    rows.insert(fid, *name);
                }
            }
            if let Some(fid) = entry.fallback {
                rows.insert(fid, *name);
            }
        }
        let arithmetic = ARITHMETIC.iter()
            .filter_map(|name| nss.resolve_fqs(CORE_NAMESPACE_NAME, name))
            .collect();
        let lazy_seq = match nss.resolve_type_fqn(CORE_NAMESPACE_NAME, "LazySeq") {
            Some(Type::Record { tid, .. }) => Some(tid),
            _ => None,
        };
        Some(Tables { views, globals, rows, methods, arithmetic, lazy_seq })
    }
}

struct FunctionLints<'a> {
    cs: &'a CompilationState,
    tables: &'a Tables,
    f: &'a Function,
    defs: HashMap<SsaId, &'a Instruction>,
    types: HashMap<SsaId, Type>,
    /// How many instructions and terminators read each value, a value that
    /// only passes through a box, an unbox or a narrowing counted as itself.
    uses: HashMap<SsaId, usize>,
}

impl<'a> FunctionLints<'a> {
    fn new(cs: &'a CompilationState, tables: &'a Tables, f: &'a Function) -> Self {
        let mut defs = HashMap::new();
        let mut types = HashMap::new();
        for p in &f.params {
            types.insert(p.id, p.ty().clone());
        }
        for i in f.blocks.iter().flat_map(|bb| bb.instructions.iter()) {
            if let Some(dest) = i.dest() {
                defs.insert(dest.id, i);
                types.insert(dest.id, dest.ty().clone());
            }
        }
        let mut lints = FunctionLints { cs, tables, f, defs, types, uses: HashMap::new() };
        let mut uses: HashMap<SsaId, usize> = HashMap::new();
        for bb in &f.blocks {
            for i in &bb.instructions {
                if lints.passes_through(i).is_some() || matches!(i, Instruction::Retain { .. } | Instruction::Release { .. }) {
                    continue;
                }
                for u in i.uses() {
                    *uses.entry(lints.origin(u)).or_insert(0) += 1;
                }
            }
            let read = match &bb.terminator {
                Terminator::Return { value } => Some(*value),
                Terminator::Branch { condition, .. } => Some(*condition),
                _ => None,
            };
            if let Some(v) = read {
                *uses.entry(lints.origin(v)).or_insert(0) += 1;
            }
        }
        lints.uses = uses;
        lints
    }

    /// The value an instruction only re-represents, if it is one of those.
    fn passes_through(&self, i: &Instruction) -> Option<SsaId> {
        match i {
            Instruction::Box { value, .. }
            | Instruction::Unbox { value, .. }
            | Instruction::Coerce { value, .. }
            | Instruction::TypeAssert { value, .. }
            | Instruction::Narrow { value, .. } => Some(*value),
            _ => None,
        }
    }

    /// `id`, seen through boxes, unboxes and narrowings.
    fn origin(&self, id: SsaId) -> SsaId {
        let mut id = id;
        while let Some(v) = self.defs.get(&id).and_then(|i| self.passes_through(i)) {
            id = v;
        }
        id
    }

    fn def(&self, id: SsaId) -> Option<&'a Instruction> {
        self.defs.get(&self.origin(id)).copied()
    }

    fn type_of(&self, id: SsaId) -> Type {
        self.types.get(&self.origin(id)).cloned().unwrap_or(Type::Any)
    }

    fn is_view_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Record { tid, .. } => self.tables.views.contains(tid),
            Type::Union(members) => members.iter().any(|m| self.is_view_type(m)),
            _ => false,
        }
    }

    fn is_view(&self, id: SsaId) -> bool {
        self.is_view_type(&self.type_of(id))
    }

    /// The library name a call instruction calls, and its arguments.
    fn call(&self, i: &'a Instruction) -> Option<(String, &'a [SsaId])> {
        match i {
            Instruction::DirectCall { func, args, .. } => {
                let origin = self.cs.clone_origins.get(func).copied().unwrap_or(*func);
                let name = self.tables.rows.get(&origin).map(|n| n.to_string())
                    .or_else(|| self.tables.globals.get(&origin).cloned())?;
                Some((name, args.as_slice()))
            }
            Instruction::MethodCall { method, args, .. } =>
                self.tables.methods.get(method).map(|n| (n.to_string(), args.as_slice())),
            Instruction::PrimOp { op, args, .. } => op.name().map(|n| (n.to_string(), args.as_slice())),
            _ => None,
        }
    }

    fn call_of(&self, id: SsaId) -> Option<(String, &'a [SsaId])> {
        self.def(id).and_then(|i| self.call(i))
    }

    fn local_name(&self, id: SsaId) -> Option<&'a str> {
        self.cs.local_names.get(&self.origin(id)).map(String::as_str)
    }

    fn instructions(&self) -> impl Iterator<Item = &'a Instruction> {
        self.f.blocks.iter().flat_map(|bb| bb.instructions.iter())
    }

    fn run(&self, found: &mut Vec<(Level, String)>) {
        self.discarded_views(found);
        self.traversed_twice(found);
        self.def_of_a_view(found);
        self.partial_consumer_over_a_whole_pass(found);
        self.reduced_range_pipeline(found);
        self.cursor_walk(found);
        self.lazy_seq_capture_arithmetic(found);
    }

    /// `(lazy-seq … (+ i 1) …)` with `i` a variable of the enclosing
    /// function: inside the body `i` is a capture, a capture is untyped, and
    /// arithmetic on it is dispatched at runtime.
    fn lazy_seq_capture_arithmetic(&self, found: &mut Vec<(Level, String)>) {
        let Some(lazy_seq) = self.tables.lazy_seq else { return };
        for i in self.instructions() {
            // (LazySeq. (atom (fn [] body))): the record, its atom, its thunk.
            let Some(dest) = i.dest() else { continue };
            if !matches!(dest.ty(), Type::Record { tid, .. } if *tid == lazy_seq) {
                continue;
            }
            let args = match i {
                Instruction::Call { args, .. } | Instruction::DirectCall { args, .. }
                | Instruction::MakeRecord { args, .. } => args,
                _ => continue,
            };
            let Some(Instruction::PrimOp { op: Operator::AtomNew, args: held, .. }) =
                args.first().and_then(|a| self.def(*a)) else { continue };
            let Some(Instruction::MakeClosure { func, .. }) = held.first().and_then(|c| self.def(*c)) else { continue };
            let Some(thunk) = self.cs.functions.get(func) else { continue };
            let body = thunk.lowered_ir.as_ref().unwrap_or(&thunk.blocks);
            let captures: HashSet<SsaId> = body.iter().flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| match i {
                    Instruction::LoadCapture { dest, .. } => Some(dest.id),
                    _ => None,
                })
                .collect();
            let mut named: Vec<&str> = Vec::new();
            for instr in body.iter().flat_map(|bb| bb.instructions.iter()) {
                let operands = match instr {
                    Instruction::MethodCall { method, args, .. } if self.tables.arithmetic.contains(method) => args,
                    Instruction::PrimOp { op, args, .. }
                        if op.name().is_some_and(|n| ARITHMETIC.contains(&n)) => args,
                    _ => continue,
                };
                for operand in operands.iter().filter(|o| captures.contains(o)) {
                    if let Some(name) = self.cs.capture_names.get(operand) {
                        if !named.contains(&name.as_str()) {
                            named.push(name);
                        }
                    }
                }
            }
            for name in named {
                found.push((Level::Hint, format!(
                    "`{name}` is captured by a lazy-seq body, where it is untyped, so arithmetic on it is \
                     dispatched at runtime. `(let [{name}@Int {name}] …)` inside the body types it.")));
            }
        }
    }

    /// A view nobody reads, and `doall` called for an effect it does not have.
    fn discarded_views(&self, found: &mut Vec<(Level, String)>) {
        for i in self.instructions() {
            let Some(dest) = i.dest() else { continue };
            if self.uses.get(&dest.id).copied().unwrap_or(0) > 0 || self.cs.inspected_values.contains(&dest.id) {
                continue;
            }
            let Some((name, args)) = self.call(i) else { continue };
            if name == "doall" {
                if let Some(arg) = args.first().filter(|a| self.is_view(**a)) {
                    let what = match self.local_name(*arg) {
                        Some(n) => format!("`{n}` itself"),
                        None => "its argument".to_string(),
                    };
                    found.push((Level::Warning, format!(
                        "`doall` returns the realized list; {what} is still a view. Bind the result: `(let [s (doall …)] …)`.")));
                }
                continue;
            }
            if self.is_view_type(dest.ty()) && !METHODS.contains(&name.as_str()) {
                found.push((Level::Warning, format!(
                    "this `{name}` is lazy and its result is not used, so nothing it describes ever runs. \
                     Use `doseq` or `run!` for effects.")));
            }
        }
    }

    /// A named local holding a view, read by more than one expression.
    fn traversed_twice(&self, found: &mut Vec<(Level, String)>) {
        let mut names: Vec<(&str, SsaId)> = self.types.keys()
            .filter_map(|id| self.cs.local_names.get(id).map(|n| (n.as_str(), *id)))
            .collect();
        names.sort_by(|a, b| a.0.cmp(b.0));
        for (name, id) in names {
            if self.is_view(id) && self.uses.get(&id).copied().unwrap_or(0) > 1 {
                found.push((Level::Warning, format!(
                    "`{name}` is a lazy view and is traversed twice here; its function runs twice per element. \
                     Bind `(doall …)` to compute once, or `(lazy-seq …)` to compute once lazily.")));
            }
        }
    }

    /// `(def name <view>)`, unless the view's source has no end.
    fn def_of_a_view(&self, found: &mut Vec<(Level, String)>) {
        if !self.f.is_entry_point() {
            return;
        }
        for i in self.instructions() {
            let Instruction::StoreGlobal { sym_id, val_id, .. } = i else { continue };
            if !self.is_view(*val_id) || self.source_is_unbounded(*val_id) {
                continue;
            }
            let Some(binding) = self.cs.globals.get(sym_id) else { continue };
            let name = &binding.name;
            found.push((Level::Hint, format!(
                "`{name}` is a lazy view: every use recomputes it. `(def {name} (doall …))` to compute once.")));
        }
    }

    /// Follow a pipeline down its collection arguments to its source.
    fn source_is_unbounded(&self, id: SsaId) -> bool {
        let mut id = id;
        for _ in 0..64 {
            let Some((name, args)) = self.call_of(id) else { return false };
            if UNBOUNDED.contains(&name.as_str()) {
                return true;
            }
            let Some(coll) = args.last() else { return false };
            id = *coll;
        }
        false
    }

    /// `(first (filter p v))`: the whole of `v` is filtered to read one element.
    fn partial_consumer_over_a_whole_pass(&self, found: &mut Vec<(Level, String)>) {
        for i in self.instructions() {
            let Some((consumer, args)) = self.call(i) else { continue };
            let Some((_, at)) = PARTIAL.iter().find(|(n, _)| *n == consumer) else { continue };
            let Some(coll) = args.get(*at) else { continue };
            let Some((transformer, t_args)) = self.call_of(*coll) else { continue };
            if !WHOLE_PASS.contains(&transformer.as_str()) {
                continue;
            }
            let Some(source) = t_args.last() else { continue };
            let kind = match self.type_of(*source) {
                Type::List(_) => "a list",
                Type::Vector(_) => "a vector",
                Type::String => "a string",
                Type::Map(..) => "a map",
                Type::Set(_) => "a set",
                _ => continue,
            };
            found.push((Level::Hint, format!(
                "`{transformer}` over {kind} processes every element before `{consumer}` takes what it needs. \
                 `({transformer} … (lazy coll))` stops as soon as `{consumer}` has enough.")));
        }
    }

    /// `(reduce + 0 (map f (range n)))`: a whole pass over a lazy range.
    fn reduced_range_pipeline(&self, found: &mut Vec<(Level, String)>) {
        for i in self.instructions() {
            let Some((consumer, args)) = self.call(i) else { continue };
            let Some((_, at)) = REDUCING.iter().find(|(n, _)| *n == consumer) else { continue };
            let Some(coll) = args.get(*at) else { continue };
            if self.starts_from_a_big_range(*coll) {
                found.push((Level::Hint,
                    "this pipeline starts from a lazy `(range n)`, so its elements are untyped. \
                     `(into [] (range n))` gives a typed eager collection.".to_string()));
            }
        }
    }

    fn starts_from_a_big_range(&self, id: SsaId) -> bool {
        let mut id = id;
        let mut transformers = 0;
        for _ in 0..64 {
            let Some((name, args)) = self.call_of(id) else { return false };
            if RANGES.contains(&name.as_str()) {
                let bound = if name == "range-to" { args.first() } else { args.get(1) };
                let small = bound.and_then(|b| self.def(*b)).is_some_and(|d| matches!(d,
                    Instruction::Const { value: Constant::Int(n), .. } if *n < SMALL_RANGE));
                return transformers > 0 && !small;
            }
            // A partial consumer bounds the pipeline.
            if name == "take" || name == "take-while" {
                return false;
            }
            if !WHOLE_PASS.contains(&name.as_str()) && name != "drop" {
                return false;
            }
            transformers += 1;
            let Some(coll) = args.last() else { return false };
            id = *coll;
        }
        false
    }

    /// `rest` on a view inside a loop: every step dispatches at runtime once
    /// per layer.
    fn cursor_walk(&self, found: &mut Vec<(Level, String)>) {
        let index: HashMap<_, usize> = self.f.blocks.iter().enumerate().map(|(n, bb)| (bb.id, n)).collect();
        let origin = self.cs.clone_origins.get(&self.f.id).copied().unwrap_or(self.f.id);
        let loops = self.f.blocks.iter().enumerate().any(|(n, bb)|
                bb.terminator.successors().iter().any(|s| index.get(s).is_some_and(|m| *m <= n)))
            || self.instructions().any(|i| matches!(i, Instruction::DirectCall { func, .. }
                if self.cs.clone_origins.get(func).copied().unwrap_or(*func) == origin));
        if !loops {
            return;
        }
        let steps_a_view = self.instructions().any(|i| match self.call(i) {
            Some((name, args)) if name == "rest" => args.first().is_some_and(|s| self.steps_a_view(*s)),
            _ => false,
        });
        if steps_a_view {
            found.push((Level::Hint,
                "stepping a view costs a runtime dispatch per layer; `reduce`, or `(doall …)` first, avoids it."
                    .to_string()));
        }
    }

    /// The value is a view, or a loop variable that starts as one.
    fn steps_a_view(&self, id: SsaId) -> bool {
        if self.is_view(id) {
            return true;
        }
        match self.def(id) {
            Some(Instruction::Phi { incoming, .. }) => incoming.iter().any(|(v, _)| self.is_view(*v)),
            _ => false,
        }
    }
}
