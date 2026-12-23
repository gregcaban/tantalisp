use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, bail, Result};
use crate::ffi::ffi_types::{CType, read_cbinding, read_cparam, read_ctype};
use crate::ffi::layout::{FieldSlot, size_align, struct_layout};
use crate::ffi::call_interface::by_value_cif;
use crate::ir::compilation_state::{CompilationState, DeclaredAnswer};
use crate::ir::special_forms::{is_aget, is_alength, is_array, is_aset, is_at_op, is_def, is_def_arities, is_defmacro, is_defnative, is_defnativestruct, is_defprotocol, is_defsum, is_deftype, is_do, is_extend_type, is_fn, is_fn_type, is_if, is_in_ns, is_inferred_type, is_let, is_loop, is_make_array, is_match, is_native_load, is_new, is_nil, is_null_ptr, is_prim_op, is_ptr_deref, is_ptr_set, is_quote, is_recur, is_satisfies, is_set_bang, is_special_form};
use crate::ir::type_applicator::{coerce, CoerceAction};
use crate::ir::type_reader::read_type_in_scope;
use crate::ir::ir_types::{Rep, TypeId, TypeRep};
use crate::{ir::{instructions::Terminator, ir_types::{Constant, SsaId, SymbolId}}, parser::SExpr};
use crate::ir::namespaces::{CORE_NAMESPACE_NAME, Namespaces, TypeDef};
use crate::ir::method_table::{MethodEntry, MethodId, MethodKind, MethodSignature, Resolution};
use super::{
    instructions::{BasicBlock, Function, InferredField, Instruction},
    ir_types::{BlockId, FunctionId, Operator, Type, TypedValue},
};


/// A bare keyword S-expression — the building block of the `fn-type` /
/// `inferred-type` report data.
fn kw(name: &str) -> SExpr {
    SExpr::Keyword(String::new(), name.to_string())
}

pub struct FunctionIrBuilder {
    next_block_id: u32,
    current_block: BlockId,
    blocks: Vec<BasicBlock>,
}
const ENTRY_BLOCK_ID: u32 = 0;

impl FunctionIrBuilder {
    pub fn new() -> Self {
        let entry_bb_id = BlockId(ENTRY_BLOCK_ID);
        Self {
            next_block_id: ENTRY_BLOCK_ID + 1,
            current_block: entry_bb_id,
            blocks: vec![empty_block(entry_bb_id)],
        }
    }

    pub fn fresh_ssa(&mut self, global_ssa_counter: &mut u32, ty: Type) -> TypedValue {
        let id = SsaId(*global_ssa_counter);
        *global_ssa_counter += 1;

        TypedValue::new(id, ty)
    }

    pub fn fresh_ssa_with_rep(&mut self, global_ssa_counter: &mut u32, ty: TypeRep) -> TypedValue {
        let id = SsaId(*global_ssa_counter);
        *global_ssa_counter += 1;

        TypedValue::with_rep(id, ty)
    }

    pub fn fresh_bloc(&mut self) -> BlockId {
        let id = BlockId(self.next_block_id);
        self.next_block_id += 1;
        self.blocks.push(empty_block(id));
        id
    }

    pub fn has_instructions(&self) -> bool {
        self.blocks.iter().any(|bb| !bb.instructions.is_empty())
    }

    pub fn current_block_id(&self) -> BlockId {
        self.current_block
    }

    pub fn blocks_mut(&mut self) -> &mut [BasicBlock] {
        &mut self.blocks
    }

    pub fn current_block_mut(&mut self) -> Option<&mut BasicBlock> {
        self.blocks
            .iter_mut()
            .find(|bb| bb.id == self.current_block)
    }

    pub fn switch_block(&mut self, bb_id: BlockId) {
        self.current_block = bb_id;
    }

    /// A fresh block carries the `Unreachable` placeholder; any other
    /// terminator means the block already ended (a `recur` jumped away).
    pub fn current_is_terminated(&self) -> bool {
        self.blocks.iter()
            .find(|bb| bb.id == self.current_block)
            .is_some_and(|bb| !matches!(bb.terminator, Terminator::Unreachable))
    }

    pub fn emit(&mut self, bb: &mut BasicBlock, i: Instruction) {
        bb.instructions.push(i);
    }

    pub fn terminate(&mut self, bb: &mut BasicBlock, t: Terminator) {
        bb.terminator = t;
    }

    pub fn re_arrange_blocks(&mut self) {
        let new_blocks = reverse_post_order(&mut self.blocks, BlockId(ENTRY_BLOCK_ID));
        self.blocks = new_blocks;
    }

    pub fn finish(
        self,
        id: FunctionId,
        name: String,
        params: Vec<TypedValue>,
        return_type: Type,
        is_entry_point: bool,
    ) -> Function {
        Function {
            id,
            name,
            params,
            return_type,
            blocks: self.blocks,
            entry_block: BlockId(ENTRY_BLOCK_ID),
            entry_point: is_entry_point,
            lowered_ir: None,
            variadic: false, // emit_lambda stamps the parsed flag after finish
        }
    }
}


fn reverse_post_order(blocks: &mut Vec<BasicBlock>, entry_block: BlockId) -> Vec<BasicBlock> {
    let mut visited:HashSet<BlockId> = HashSet::new();
    let mut post_order = Vec::new();

    fn dfs(block: &BlockId, blocks: &mut Vec<BasicBlock>, visited: &mut HashSet<BlockId>, post_order: &mut Vec<BasicBlock>) {
        if visited.contains(block) {
            return;
        }

        visited.insert(*block);

        if let Some((index, _)) = blocks.iter_mut().enumerate().find(|(_, bb)| &bb.id == block) {
            let bb = blocks.remove(index);
            for succ in bb.terminator.successors() {
                dfs(&succ, blocks, visited, post_order);
            }
            post_order.push(bb);
        }
    }
    dfs(&entry_block, blocks, &mut visited, &mut post_order);

    post_order.reverse();
    post_order
}

// TODO maybe that belongs in BasicBlock ?
fn empty_block(id: BlockId) -> BasicBlock {
    BasicBlock {
        id,
        instructions: Vec::new(),
        terminator: Terminator::Unreachable,
        predecessors: Vec::new(),
    }
}

/// An open `recur` target: a header block whose phis are the loop variables.
/// A `loop` form pushes one; so does a `fn` body that recurs, explicitly or
/// through a direct self-call in tail position.
#[derive(Clone)]
struct LoopCtx {
    header: BlockId,
    /// Index of each loop variable's `Phi` in the header block, in binding order.
    phi_idx: Vec<usize>,
    /// Declared type per variable; a `recur` argument is asserted against it.
    annots: Vec<Option<Type>>,
}

/// One loop variable as `open_loop` receives it: `ty` seeds its phi, `annot`
/// is the declared type every `recur` argument is asserted against.
struct LoopVar {
    name: String,
    annot: Option<Type>,
    ty: Type,
    entry_val: SsaId,
}

/// What `scan_tail` found in a body's tail positions.
#[derive(Default)]
struct TailScan {
    any: bool,
    all: bool,
    explicit_recur: bool,
}

/// Lowering state of the function whose body is being built; swapped whole
/// around a nested body (the `builder` and `env` are swapped alongside).
#[derive(Default)]
struct FnScope {
    params: Vec<TypedValue>,
    /// Open `recur` targets, innermost last.
    loops: Vec<LoopCtx>,
}

/// A `fn` lowered to its function: what a closure over it needs.
struct LoweredLambda {
    fun_id: FunctionId,
    func_type: Type,
    captures: Vec<SsaId>,
}

/// `(fn [params…] body…)` taken apart, or `None` for any other form.
fn fn_literal(expr: &SExpr) -> Option<(&[SExpr], &[SExpr])> {
    let SExpr::List(items) = expr else { return None };
    match items.as_slice() {
        [e, SExpr::Vector(params), body @ ..] if is_fn(e) => Some((params, body)),
        _ => None,
    }
}

/// What a definition form lowered to. At top level, with nothing computed
/// before it, a definition is a declaration: it registers what it defines,
/// pushes the functions to bind onto `CompilationState::pending_binds` and
/// emits no instruction, so there is no SSA value to hand back.
enum Lowered {
    Value(SsaId),
    /// Declared; the form answers the function it bound last.
    Bound,
    /// Declared; the form answers nil.
    Nil,
}

impl Lowered {
    fn value(self) -> Result<SsaId> {
        match self {
            Lowered::Value(id) => Ok(id),
            Lowered::Bound | Lowered::Nil => bail!("a declaration was lowered where a value is needed"),
        }
    }
}

pub struct IrLoweringContext<'n> {
    builder: FunctionIrBuilder,
    env: HashMap<String, SsaId>,
    scope: FnScope,
    pub compilation_state: &'n mut CompilationState,
    /// Protocol type variables in scope while reading `defprotocol` method
    /// signatures (`T` in `(defprotocol (Seq T) …)`); empty everywhere else.
    type_var_scope: Vec<String>,
    /// Set while a macro function is lowered: every global it reads is read
    /// late (`LoadGlobal::late_bound`) and every global it calls is called
    /// dynamically, so nothing about a helper or a global is fixed when the
    /// macro is compiled.
    late_bound: bool,
    /// How many function bodies enclose what is being lowered; zero at top
    /// level.
    lambda_depth: usize,
    pub namespaces: &'n mut Namespaces
}

macro_rules! emit_collection {
    ($self:expr, $coll_type_ctor:ident, $instruction_type:ident, $elements_exprs:expr) => {{
            let elements: Vec<SsaId> = $elements_exprs
                .iter()
                .map(|e| $self.lower_expr(e))
                .collect::<Result<Vec<_>>>()?;
            let element_types = elements
                .iter()
                .map(|id| $self.get_ssa_type(*id).map(|tr| tr.ty))
                .collect::<Result<Vec<Type>>>()?;
            let collection_type = Type::$coll_type_ctor(Type::join_all(element_types.iter()));
            let dest = $self.builder.fresh_ssa(
                &mut $self.compilation_state.next_ssa_id, 
                collection_type);

            let dest_id = dest.id;
            let bb = $self.current_block()?;
            bb.emit(Instruction::$instruction_type { dest: dest, elements: elements });
            Ok(dest_id)

    }};
}


impl<'n> IrLoweringContext<'n> {
    pub fn new(compilation_state: &'n mut CompilationState, 
                namespaces: &'n mut Namespaces) -> Self {
        Self {
            builder: FunctionIrBuilder::new(),
            env: HashMap::new(),
            scope: FnScope::default(),
            compilation_state: compilation_state,
            namespaces,
            type_var_scope: Vec::new(),
            late_bound: false,
            lambda_depth: 0,
        }
    }

    pub fn lower_program(mut self, exprs: &[SExpr]) -> Result<()> {
        // Create a <toplevel> entry point function
        let toplevel_id = FunctionId(0); // entry point fn is always FunctionId(0)
        if self.compilation_state.next_function_id == 0 {
            // if it's the first time this Namespace is used, we need to bump next_function_id
            self.compilation_state.next_function_id += 1;
        }
        self.compilation_state.eval_counter += 1;

        self.scope = FnScope::default();
        self.compilation_state.pending_binds.clear();
        self.compilation_state.declared_answer = None;

        // Lower all expressions
        let mut last_val = None;
        let mut declared = None;
        for expr in exprs {
            match self.lower_toplevel(expr)? {
                Lowered::Value(id) => {
                    last_val = Some(id);
                    declared = None;
                }
                Lowered::Bound => declared = Some(DeclaredAnswer::LastBound),
                Lowered::Nil => declared = Some(DeclaredAnswer::Nil),
            }
        }

        // Nothing was computed: the program only declared, and there is no
        // entry function to build.
        if let (Some(answer), false) = (declared, self.builder.has_instructions()) {
            self.compilation_state.functions.remove(&toplevel_id);
            self.compilation_state.entry_fn_id = None;
            self.compilation_state.declared_answer = Some(answer);
            return Ok(());
        }

        // return last value or Nil
        let mut return_val = last_val.unwrap_or_else(|| {
            self.emit_constant(Type::list_of_any(), Constant::Nil).unwrap()
        });
        let return_type = self.get_ssa_type(return_val)?;

        // Entry point must always return BoxedLispVal for REPL
        // Box everything except values that are already boxed
        match return_type.rep {
            Rep::Boxed => {
                // Already boxed, no need to box again
            }
            _ => {
                // Box everything else (Int, Bool, String, List, etc.)
                return_val = self.emit_box(return_val)?;
            }
        }

        let bb = self.current_block()?;
        bb.terminate(Terminator::Return { value: return_val });


        self.builder.re_arrange_blocks();
        // finish the function and add it to namespace
        let func = self.builder.finish(
            toplevel_id,
            format!("<toplevel>_{}", self.compilation_state.eval_counter),
            vec![],
            Type::Any,
            true,
        );
        self.compilation_state.add_function(func);
        self.compilation_state.set_entry_fn(toplevel_id);
        
      Ok(())

    }

    /// A top-level form. A definition met before anything was computed is
    /// lowered as a declaration; once the entry function holds an
    /// instruction, later definitions emit theirs too, so the program's
    /// effects keep their order.
    fn lower_toplevel(&mut self, expr: &SExpr) -> Result<Lowered> {
        if let SExpr::List(items) = expr {
            let declaring = !self.builder.has_instructions();
            if let Some(lowered) = self.lower_definition(items, declaring) {
                return lowered;
            }
        }
        self.lower_expr(expr).map(Lowered::Value)
    }

    /// The forms that define: `in-ns`, `def`, `deftype`, `defnativestruct`,
    /// `defsum`, `defprotocol`, `extend-type`. `None` for anything else.
    fn lower_definition(&mut self, items: &[SExpr], declaring: bool) -> Option<Result<Lowered>> {
        Some(match items {
            [e, SExpr::Symbol(_, ns_name)] if is_in_ns(e) => self.emit_in_ns(ns_name, declaring),
            [e, SExpr::Symbol(_, var_sym), val] if is_def(e) => self.lower_def(var_sym, val, declaring),
            [e, SExpr::Symbol(_, name), fns @ ..] if is_def_arities(e) => self.lower_def_arities(name, fns, declaring),
            [e, ..] if is_def_arities(e) =>
                Err(anyhow!("def-arities: expected (def-arities name fn …), found {}", SExpr::List(items.to_vec()))),
            [e, SExpr::Symbol(_, ty_name), SExpr::Vector(fields)] if is_deftype(e) =>
                self.lower_deftype(ty_name, fields, declaring),
            [e, SExpr::Symbol(_, name), SExpr::Vector(fields)] if is_defnativestruct(e) =>
                self.lower_native_struct_def(name, fields, declaring),
            [e, SExpr::Symbol(_, name)] if is_defnativestruct(e) =>
                self.lower_native_struct_def(name, &[], declaring),
            [e, ..] if is_defnativestruct(e) =>
                Err(anyhow!("defnativestruct: expected (defnativestruct Name [field@CType …]) or the opaque (defnativestruct Name), found {}",
                    SExpr::List(items.to_vec()))),
            [e, SExpr::Symbol(_, sum_name), variant_forms @ ..] if is_defsum(e) => {
                let sum_name = sum_name.clone();
                self.lower_defsum(&sum_name, variant_forms, declaring)
            }
            [e, ..] if is_defsum(e) =>
                Err(anyhow!("defsum: expected (defsum Name (Variant [field@Type …]) …), found {}",
                    SExpr::List(items.to_vec()))),
            [e, SExpr::Symbol(_, proto_name), method_decls @ ..] if is_defprotocol(e) =>
                self.lower_defprotocol(proto_name, &[], method_decls, declaring),
            // Parametric form: (defprotocol (Seq T) (first [s] (? T)) …)
            [e, SExpr::List(name_form), method_decls @ ..] if is_defprotocol(e) =>
                self.lower_parametric_defprotocol(name_form, method_decls, declaring),
            // Target is a type FORM: a bare name (`Point`, `Vector`, `Any` —
            // the Top-type catch-all) or a parametric form (`(Array Float)`).
            [e, ty_form, groups @ ..] if is_extend_type(e) =>
                self.lower_extend_type(ty_form, groups, declaring),
            _ => return None,
        })
    }

    fn lower_parametric_defprotocol(&mut self, name_form: &[SExpr], method_decls: &[SExpr], declaring: bool) -> Result<Lowered> {
        let [SExpr::Symbol(_, proto_name), var_forms @ ..] = name_form else {
            bail!("defprotocol: parametric name must be (Name TypeVar …), found ({})",
                name_form.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(" "));
        };
        if var_forms.is_empty() {
            bail!("defprotocol {proto_name}: parametric form needs at least one type variable — write a bare name instead");
        }
        let mut type_params: Vec<String> = Vec::with_capacity(var_forms.len());
        for vf in var_forms {
            let SExpr::Symbol(_, v) = vf else {
                bail!("defprotocol {proto_name}: type parameter must be a bare symbol, found {vf}");
            };
            if type_params.contains(v) {
                bail!("defprotocol {proto_name}: duplicate type parameter '{v}'");
            }
            type_params.push(v.clone());
        }
        let proto_name = proto_name.clone();
        self.lower_defprotocol(&proto_name, &type_params, method_decls, declaring)
    }

    /// The value of a definition that answers nil.
    fn nil_answer(&mut self, declaring: bool) -> Result<Lowered> {
        if declaring {
            return Ok(Lowered::Nil);
        }
        self.emit_nil().map(Lowered::Value)
    }

    /// Bind a capture-free function to a global. Declaring, the bind is left
    /// for the driver (`CodeGen::bind_declarations`) and nothing is emitted;
    /// otherwise it is a `MakeClosure` and a `StoreGlobal`.
    fn bind_function(&mut self, sym_id: SymbolId, name: &str, func_type: Type, fun_id: FunctionId, declaring: bool) -> Result<Lowered> {
        self.compilation_state.add_fn_def(sym_id, name, &func_type, fun_id);
        if declaring {
            self.compilation_state.closure_targets.insert(fun_id);
            self.compilation_state.pending_binds.push((sym_id, fun_id));
            return Ok(Lowered::Bound);
        }
        let closure_dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, func_type.clone());
        let closure_id = closure_dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::MakeClosure { dest: closure_dest, func: fun_id, captures: vec![] });
        self.compilation_state.add_ssa_info(closure_id, func_type.clone(), Some(fun_id));

        let store_dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
        let store_id = store_dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::StoreGlobal { dest: store_dest, sym_id, val_id: closure_id, expected_type: Some(func_type) });
        Ok(Lowered::Value(store_id))
    }

    /// Lower a macro's function, `(fn [params…] body…)`, and nothing else:
    /// no entry function, no global name. The caller holds the returned id
    /// and is the only way to reach the function.
    pub fn lower_macro_function(mut self, fn_form: &SExpr) -> Result<FunctionId> {
        let Some((params, body)) = fn_literal(fn_form) else {
            bail!("a macro function must be a fn form, found {fn_form}");
        };
        if self.compilation_state.next_function_id == 0 {
            self.compilation_state.next_function_id += 1;
        }
        self.scope = FnScope::default();
        self.compilation_state.pending_binds.clear();
        self.compilation_state.declared_answer = None;
        self.compilation_state.functions.remove(&FunctionId(0));
        self.compilation_state.entry_fn_id = None;

        self.late_bound = true;
        let lambda = self.lower_lambda(None, params, body)?;
        self.compilation_state.closure_targets.insert(lambda.fun_id);
        Ok(lambda.fun_id)
    }

    fn extract_type(&mut self, e: &SExpr) -> Result<Type> {
        read_type_in_scope(self.namespaces, &self.type_var_scope, e)
    }

    fn lower_list(&mut self, items:&[SExpr]) -> Result<SsaId> {
        if let Some(lowered) = self.lower_definition(items, false) {
            return lowered?.value();
        }
        match items {
            [] => self.emit_empty_list(),
            [op, e, ty] if is_at_op(op) => {
                let id = self.lower_expr(e)?;
                let ty = self.extract_type(ty)?;
                let id = self.emit_type_assert(id, &ty)?;
                Ok(id)
            }
            [op, ..] if is_at_op(op) =>
                bail!("a type annotation takes a form and a type: `x@T` or `(@ x T)`, found {}", SExpr::List(items.to_vec())),
            [e, sexpr] if is_quote(e)=> self.emit_quoted(sexpr),
            [e, pred, truthy_exprs, falsy_exprs] if is_if(e) => self.emit_if(pred, truthy_exprs, falsy_exprs),
            [e, SExpr::Vector(params), body @ ..] if is_fn(e) => self.emit_lambda(None, params, body),
            // (match s (Circle [r] e1) (Rect [w h] e2) (_ e3)) — §11.2.
            // Guarded: unlike the other special forms, `match` collides with
            // a classic Lisp identifier (Gabriel's browse defines its own
            // matcher), so a local binding or a `(def match …)` shadows the
            // form — the same rule Phase M gave `(def + …)`.
            [e, scrutinee, arm_forms @ ..] if is_match(e) && !self.match_is_shadowed(e) =>
                self.lower_match(scrutinee, arm_forms),
            [e, ..] if is_match(e) && !self.match_is_shadowed(e) =>
                bail!("match: expected (match scrutinee (Variant [binds…] body) … (_ body)), found {}",
                    SExpr::List(items.to_vec())),
            // (.x p) — record field access; `..` etc. are not field syntax.
            [SExpr::Symbol(_, dot), receiver]
                if dot.len() > 1 && dot.starts_with('.') && !dot.starts_with("..") =>
                self.lower_field_access(&dot[1..], receiver),
            // (set! (.x p) v) — assignment to a defnativestruct field, and to
            // nothing else: the target shape is checked before anything is
            // lowered, so a record field or a bare symbol is a read-time error.
            [e, target, val_e] if is_set_bang(e) => match target {
                SExpr::List(t) => match t.as_slice() {
                    [SExpr::Symbol(_, dot), receiver]
                        if dot.len() > 1 && dot.starts_with('.') && !dot.starts_with("..") =>
                        self.lower_field_set(&dot[1..], receiver, val_e),
                    _ => bail!("set!: the target must be a struct field (.x p), found {target}"),
                },
                _ => bail!("set!: the target must be a struct field (.x p), found {target}"),
            },
            [e, ..] if is_set_bang(e) =>
                bail!("set!: expected (set! (.field struct) value), found {}", SExpr::List(items.to_vec())),
            // (Point. 1 2) — the Clojure constructor-call surface; (new Point
            // 1 2) below is the explicit form. Both validate the name as a
            // record type, then lower as a call to the constructor global the
            // type name binds (the bare (Point 1 2) call remains the
            // value-position factory fn, Clojure's ->Point role).
            [SExpr::Symbol(ns, head), args @ ..]
                if head.len() > 1 && head.ends_with('.') && !head.starts_with('.') => {
                let (ns, ty_name) = (ns.clone(), head[..head.len() - 1].to_string());
                self.lower_constructor_call(&ns, &ty_name, args, &format!("({ty_name}. …)"))
            }
            [e, SExpr::Symbol(tns, ty_name), args @ ..] if is_new(e) => {
                let (tns, ty_name) = (tns.clone(), ty_name.clone());
                self.lower_constructor_call(&tns, &ty_name, args, "new")
            }
            [e, ..] if is_new(e) =>
                bail!("new: expected (new TypeName args…), found {}", SExpr::List(items.to_vec())),
            // (satisfies? Proto x) — §9.4 consumer 1.
            [e, proto_form, val_e] if is_satisfies(e) =>
                self.lower_satisfies(proto_form, val_e),
            [e, ..] if is_satisfies(e) =>
                bail!("satisfies?: expected (satisfies? Protocol value), found {}", SExpr::List(items.to_vec())),
            // (inferred-type e) — static type + rep of `e`, resolved after inference.
            [e, val_e] if is_inferred_type(e) => self.lower_inferred_type(val_e),
            [e, ..] if is_inferred_type(e) =>
                bail!("inferred-type: expected (inferred-type expr), found {}", SExpr::List(items.to_vec())),
            // (fn-type f) — the compiled picture of a def'd function, as data.
            [e, sym_e] if is_fn_type(e) => self.lower_fn_type(sym_e),
            [e, ..] if is_fn_type(e) =>
                bail!("fn-type: expected (fn-type function-name), found {}", SExpr::List(items.to_vec())),
            // ---- Native arrays (native-arrays.md Phase A) ----
            [e, ty_form, len_e] if is_make_array(e) => {
                let elem = self.extract_array_elem_type(ty_form)?;
                let len = self.lower_expr(len_e)?;
                let dest = self.builder.fresh_ssa(
                    &mut self.compilation_state.next_ssa_id,
                    Type::Array(Box::new(elem.clone())));
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::MakeArray { dest, elem_ty: elem, len });
                Ok(dest_id)
            }
            [e, ..] if is_make_array(e) =>
                bail!("make-array: expected (make-array ElemType length)"),
            [e, ty_form, vals @ ..] if is_array(e) => {
                let elem = self.extract_array_elem_type(ty_form)?;
                let args = vals.iter().map(|v| self.lower_expr(v)).collect::<Result<Vec<_>>>()?;
                let dest = self.builder.fresh_ssa(
                    &mut self.compilation_state.next_ssa_id,
                    Type::Array(Box::new(elem.clone())));
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::MakeArrayFrom { dest, elem_ty: elem, args });
                Ok(dest_id)
            }
            [e, ..] if is_array(e) =>
                bail!("array: expected (array ElemType v1 v2 …) or (array ElemType coll)"),
            [e, arr_e, idx_e] if is_aget(e) => {
                let arr = self.lower_expr(arr_e)?;
                let idx = self.lower_expr(idx_e)?;
                // Dest type refined by inference (elem when arr is static);
                // the builder seeds the honest unknown.
                let seed = match self.get_ssa_type(arr)?.ty {
                    Type::Array(elem) => *elem,
                    _ => Type::Any,
                };
                let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, seed);
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::ArrayGet { dest, arr, idx });
                Ok(dest_id)
            }
            [e, ..] if is_aget(e) => bail!("aget: expected (aget array index)"),
            [e, arr_e, idx_e, val_e] if is_aset(e) => {
                let arr = self.lower_expr(arr_e)?;
                let idx = self.lower_expr(idx_e)?;
                let value = self.lower_expr(val_e)?;
                let bb = self.current_block()?;
                bb.emit(Instruction::ArraySet { arr, idx, value });
                // aset! yields the stored value (Clojure's aset) — the value
                // SSA itself, no extra instruction.
                Ok(value)
            }
            [e, ..] if is_aset(e) => bail!("aset!: expected (aset! array index value)"),
            [e, arr_e] if is_alength(e) => {
                let arr = self.lower_expr(arr_e)?;
                let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Int);
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::ArrayLen { dest, arr });
                Ok(dest_id)
            }
            [e, ..] if is_alength(e) => bail!("alength: expected (alength array)"),
            [e, SExpr::Vector(bindings), body@..]
                if is_let(e) => self.emit_let(bindings, body),
            [e, SExpr::Vector(bindings), body @ ..] if is_loop(e) => self.emit_loop(bindings, body),
            [e, ..] if is_loop(e) =>
                bail!("loop: expected (loop [name init …] body…), found {}", SExpr::List(items.to_vec())),
            [e, args @ ..] if is_recur(e) => self.emit_recur(args),
            [e, ptr_e, ty_form] if is_ptr_deref(e) => {
                let ptr = self.lower_expr(ptr_e)?;
                let slot = read_pointee_slot("ptr-deref", ty_form, self.namespaces)?;
                let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::from(&slot.ctype));
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::PtrLoad { dest, ptr, slot, guard: None });
                Ok(dest_id)
            }
            [e, ..] if is_ptr_deref(e) => bail!("ptr-deref: expected (ptr-deref ptr CType)"),
            [e, ptr_e, ty_form, val_e] if is_ptr_set(e) => {
                let ptr = self.lower_expr(ptr_e)?;
                let slot = read_pointee_slot("ptr-set!", ty_form, self.namespaces)?;
                let value = self.lower_expr(val_e)?;
                let bb = self.current_block()?;
                bb.emit(Instruction::PtrStore { ptr, slot, value, guard: None });
                self.emit_nil()
            }
            [e, ..] if is_ptr_set(e) => bail!("ptr-set!: expected (ptr-set! ptr CType value)"),
            [e, SExpr::String(spec)] if is_native_load(e) => {
                self.compilation_state.native_libs.load(spec)?;
                self.emit_nil()
            }
            [e, ..] if is_native_load(e) =>
                bail!("native-load: expected (native-load \"lib\"), found {}", SExpr::List(items.to_vec())),
            [e, SExpr::Symbol(_, fn_name), SExpr::Vector(params), return_type, SExpr::Keyword(_, lib_kw ), SExpr::String(lib_name)]
                if is_defnative(e) && lib_kw == "lib" => self.emit_defnative(fn_name, params, return_type, Some(lib_name)),
            [e, SExpr::Symbol(_, fn_name), SExpr::Vector(params), return_type] if is_defnative(e)
                 => self.emit_defnative(fn_name, params, return_type, None),
            // Anything else spelled `defnative` is a usage error here, not a
            // fall-through to `emit_call` (which would report the special
            // form "cannot be used as value" — true, but not the problem).
            [e, ..] if is_defnative(e) =>
                bail!("defnative: expected (defnative name [param@CType …] CType) or (defnative name [param@CType …] CType :lib \"lib\"), found {}",
                    SExpr::List(items.to_vec())),
            [e, exprs @ ..] if is_do(e) => self.lower_block(exprs),
            _ => self.emit_call(items)
         }
    }

    /// The element type of an `(Array T)`/`make-array`/`array` form —
    /// scalars only, same restriction the type reader enforces.
    fn extract_array_elem_type(&mut self, ty_form: &SExpr) -> Result<Type> {
        let ty = self.extract_type(ty_form)?;
        match ty {
            Type::Int | Type::Float | Type::Char | Type::Bool => Ok(ty),
            other => bail!("array element type must be an unboxed scalar (Int/Float/Char/Bool), found {other}"),
        }
    }

    /// Shared lowering of the two constructor surfaces, `(Point. …)` and
    /// `(new Point …)`: validate the name as a record type, then emit the
    /// ordinary call to the constructor global the type name binds.
    fn lower_constructor_call(&mut self, ns: &str, ty_name: &str, args: &[SExpr], form: &str) -> Result<SsaId> {
        let ty = if ns.is_empty() {
            self.namespaces.resolve_type(ty_name)
        } else {
            self.namespaces.resolve_type_fqn(ns, ty_name)
        };
        if let Some(Type::CPtr(Some(tid))) = ty {
            if let Some(TypeDef::CStruct { fields, .. }) = self.namespaces.type_def(tid) {
                if fields.is_empty() {
                    bail!("{form}: '{ty_name}' is an opaque struct and has no constructor");
                }
            }
        }
        match ty {
            Some(Type::Record { .. } | Type::CPtr(Some(_))) => {
                let mut items = Vec::with_capacity(args.len() + 1);
                items.push(if ns.is_empty() {
                    SExpr::symbol(ty_name)
                } else {
                    SExpr::qualified_symbol(ns, ty_name)
                });
                items.extend(args.iter().cloned());
                self.emit_call(&items)
            }
            Some(_) => bail!("{form}: '{ty_name}' is not a record or struct type"),
            None => bail!("{form}: unknown type '{ty_name}'"),
        }
    }

    fn emit_in_ns(&mut self, name: &str, declaring: bool) -> Result<Lowered> {
        self.namespaces.create_namespace(name);
        self.namespaces.set_current(name);
        self.nil_answer(declaring)
    }

    fn extract_type_annotation(&mut self, e: &SExpr) -> Result<(String, Option<Type>)> {
        match e {
            SExpr::Symbol(ns, s) => {
                    if !self.namespaces.is_current(ns) {
                        bail!("let / fn param binding name must be unqualified or in the current namespace, got: {}/{}", ns, s);
                    }
                Ok((s.clone(), None))
            },
            SExpr::List(xs) => match xs.as_slice() {
                [op, SExpr::Symbol(ns, s), ty_form] if is_at_op(op) => {
                    if !self.namespaces.is_current(ns) {
                        bail!("let / fn param binding name must be unqualified or in the current namespace, got: {}/{}", ns, s);
                    }
                    let ty = self.extract_type(ty_form)?;
                    Ok((s.clone(), Some(ty)))
                }
                _ => Err(anyhow!("Invalid binding form, only list (@ symbol Type) are supported, found: {}", e))
            }
            _ => Err(anyhow!("Invalid binding form, only symbol or (@ symbol Type) are supported, found: {}", e))
        }
    }

    fn emit_defnative(&mut self, fn_name: &str, params: &[SExpr], return_type: &SExpr, lib_name: Option<&str>) -> Result<SsaId> {
        let sym_id = self.namespaces.resolve_or_intern("", fn_name)
            .ok_or_else(|| anyhow!("failed to resolve_or_intern SymbolId for: {fn_name}"))?;
        if let Some(me) = self.namespaces.method_entry(sym_id) {
            let previous = match me.kind {
                MethodKind::Protocol(tid) => format!("protocol method {}/{fn_name}",
                    self.namespaces.type_def(tid).map(|d| d.name()).unwrap_or("?")),
                MethodKind::Operator(_) => format!("builtin operator {fn_name}"),
            };
            self.compilation_state.warn(format!("defnative {fn_name} replaces {previous}"));
        }
        let param_ctypes = params.iter().map(|p| read_cparam(p, self.namespaces)).collect::<Result<Vec<_>>>()?;
        let return_ctype = read_ctype(return_type, self.namespaces)?;
        if let Some((pname, _)) = param_ctypes.iter().find(|(_, ct)| matches!(ct, CType::Array(..))) {
            bail!("defnative {fn_name}: parameter '{pname}' is a C array, which decays to a pointer — declare it Ptr");
        }
        if let CType::Array(..) = return_ctype {
            bail!("defnative {fn_name}: a C function cannot return an array");
        }
        let cif = by_value_cif(&param_ctypes, &return_ctype, self.namespaces)
            .map_err(|e| anyhow!("defnative {fn_name}: {e}"))?;

        self.compilation_state.add_native_function(sym_id, fn_name, param_ctypes, return_ctype, lib_name, cif)?;

        self.emit_nil()
    }
    
    fn emit_let(&mut self, bindings: &[SExpr], body: &[SExpr]) -> Result<SsaId> {
        if bindings.len() % 2 != 0 {
            bail!("let form requires even number of binding forms, got: {}", bindings.len())
        }
        let current_env = self.env.clone();

        // expand local env with provided bindings
        for pair in bindings.chunks(2) {
            match pair {
                [e, val] => {
                    // A let binding is a plain local. It's normally unqualified,
                    // but parse-time macro hygiene can qualify a template-introduced
                    // local to the macro's defining namespace. Accept that (binding
                    // under the bare name, which is how `lower_get_var` resolves
                    // body references); reject only a binding qualified to a
                    // *different* namespace, which is meaningless.

                    let val_id = self.lower_expr(val)?;
                    let (name, ty) = self.extract_type_annotation(e)?;
                    let val_id = match ty {
                        Some(ty) =>  self.emit_type_assert(val_id, &ty)?,
                        None => val_id
                    };
                    self.compilation_state.local_names.insert(val_id, name.clone());
                    self.env.insert(name.clone(), val_id);
                }
                _ => bail!("let binding must be [symbol expr], got: {:?}", pair),
            }
        }
        // lower body using expanded local env
        let result = self.lower_block(body)?;

        self.env = current_env;
        Ok(result)
    }

    fn emit_quoted(&mut self, e: &SExpr) -> Result<SsaId> {
         match e {
                SExpr::List(xs) if xs.is_empty() => self.emit_empty_list(),
                SExpr::List(xs) => {
                    let quoted_xs: Vec<SExpr> = xs.iter()
                        .map(|x| SExpr::quoted(x.clone()))
                        .collect();
                    emit_collection!(self, list, MakeList, &quoted_xs)
                },
                SExpr::Vector(xs) => {
                    let quoted_xs: Vec<SExpr> = xs.iter()
                        .map(|x| SExpr::quoted(x.clone()))
                        .collect();
                    emit_collection!(self, vector, MakeVector, &quoted_xs)
                },
                SExpr::Set(xs) => {
                    let quoted_xs: Vec<SExpr> = xs.iter()
                        .map(|x| SExpr::quoted(x.clone()))
                        .collect();
                    emit_collection!(self, set, MakeSet, &quoted_xs)
                },
                SExpr::Map(pairs) => {
                    // Quote keys and values so map literals stay literal under
                    // quote (otherwise symbol keys/values compile as var lookups).
                    let flat: Vec<SExpr> = pairs.iter()
                        .flat_map(|(k, v)| [SExpr::quoted(k.clone()), SExpr::quoted(v.clone())])
                        .collect();
                    let elements = flat.iter().map(|e| self.lower_expr(e)).collect::<Result<Vec<_>>>()?;
                    let element_types = elements.iter()
                            .map(|id| self.get_ssa_type(*id).map(|tr| tr.ty))
                            .collect::<Result<Vec<Type>>>()?;
                    let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, 
                        Type::map_type_from_elems(&element_types));
                    let dest_id = dest.id;
                    let bb = self.current_block()?;
                    bb.emit(Instruction::MakeMap { dest, elements });
                    Ok(dest_id)
                },
                SExpr::Keyword(ns, k) => self.emit_constant(Type::Any, Constant::Keyword(self.keyword_fqn(ns, k))),
                SExpr::Symbol(ns, s) => self.emit_constant(Type::Any,
                        Constant::Symbol(self.symbol_fqn(ns, s))),
                _ => self.lower_expr(e)
            }
    }

    /// Format a symbol value for storage as a runtime string.
    /// Preserves the user's intent: bare symbols (empty ns) stay bare, qualified
    /// symbols stay qualified. Special forms and primops always stay bare.
    /// `lisp_val_to_sexpr` round-trips this format by splitting on "/".
    fn symbol_fqn(&self, ns: &str, name: &str) -> String {
        if ns.is_empty() || is_special_form(name) || is_prim_op(ns, name) {
            return name.to_string();
        }
        format!("{}/{}", ns, name)
    }

    fn keyword_fqn(&self, ns: &str, name: &str) -> String {
        if ns.is_empty() {
            return name.to_string();
        }
        format!("{}/{}", ns, name)
    }

    pub fn lower_expr(&mut self, expr: &SExpr) -> Result<SsaId> {
        match expr {
            SExpr::Int(i)  =>  self.emit_constant(Type::Int, Constant::Int(*i)),
            SExpr::Float(f) => self.emit_constant(Type::Float, Constant::Float(*f)),
            SExpr::Char(c) => self.emit_constant(Type::Char, Constant::Char(*c)),
            SExpr::Bool(b) => self.emit_constant( Type::Bool, Constant::Bool(*b)),
            SExpr::String(s) =>  self.emit_constant( Type::String, Constant::String(s.clone())),
            SExpr::Keyword(ns, k) => self.emit_constant(Type::Any, Constant::Keyword(self.keyword_fqn(ns, k))),
            e if is_nil(e) => self.emit_nil(),
            e if is_null_ptr(e) => self.emit_constant(Type::CPtr(None), Constant::NullPtr),
            e if is_at_op(e) =>
                bail!("a stray `@`: write a type annotation as `x@T` or `(@ x T)`, and a deref as `@x`"),
            SExpr::Symbol(ns, sym) => self.lower_get_var(ns,  sym),
            SExpr::List(args) => self.lower_list(args),
            SExpr::Vector(sexprs) => emit_collection!(self, vector, MakeVector, &sexprs),
            SExpr::Map(pairs) => {
                // Flatten pairs into [k1, v1, k2, v2, ...]
                let flat: Vec<SExpr> = pairs.iter()
                    .flat_map(|(k, v)| [k.clone(), v.clone()])
                    .collect();
                // Not `lower_sequence`: its empty-body nil is a block's value,
                // and a nil element in `{}` would be retained as consumed and
                // never adopted.
                let elements = flat.iter().map(|e| self.lower_expr(e)).collect::<Result<Vec<_>>>()?;
                let element_type = elements
                    .iter().map(|&id| self.get_ssa_type(id).map(|tr| tr.ty))
                    .collect::<Result<Vec<Type>>>()?;
                let map_ty = Type::map(Type::join_all(
                        element_type.iter().step_by(2)), 
                        Type::join_all(element_type.iter().skip(1).step_by(2)));
                let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, map_ty);
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::MakeMap { dest, elements });
                Ok(dest_id)
            },
            SExpr::Set(elems) => emit_collection!(self, set, MakeSet, &elems),
            SExpr::BuiltinFn(_, _) => bail!("BuiltinFn is only used in Interpreted mode!"),
            SExpr::Atom(_) => bail!("an atom value is only used in Interpreted mode!"),
        }
    }

    fn lower_get_var(&mut self, ns: &str, sym: &str) -> Result<SsaId> {
        // first check local env (fn params, let bindings)
        if self.namespaces.is_current(ns) {
            if let Some(local_val) =  self.env.get(sym) {
                return Ok(*local_val);
            }
        }

        // A macro's name exists only in the macro table: in call position it
        // expands, and it has no value. A global of the same name does.
        let macro_ns = self.namespaces.resolve_alias(ns).unwrap_or(ns).to_string();
        if self.namespaces.is_macro_sym(&macro_ns, sym) {
            let home = if macro_ns.is_empty() { self.namespaces.current_name.clone() } else { macro_ns };
            let is_global = self.namespaces.resolve_fqs(&home, sym)
                .is_some_and(|id| self.compilation_state.lookup_global_binding(&id).is_some());
            if !is_global {
                bail!("cannot take the value of a macro: {sym}");
            }
        }

        let sym_id = self.resolve_symbol(ns, sym)?;

        // A native referenced as a value gets the same eta treatment, and
        // first: `resolve_callee` puts natives ahead of method entries in call
        // position, so the two orders have to agree.
        if self.compilation_state.native_functions.contains_key(&sym_id) {
            let arity = self.compilation_state.native_functions[&sym_id].params.len();
            let fn_id = native_wrapper(&mut self.compilation_state, sym_id)?;
            return self.emit_primop_wrapper_closure(&fn_id, arity);
        }

        // Eta-expand binary primops referenced as values: `(reduce + 0 xs)` is
        // conceptually `(reduce (fn [a b] (+ a b)) 0 xs)`. The wrapper gets a real
        // FunctionId so monomorphization threads it through HOF params and DirectCalls
        // it; type inference specializes it to unboxed arithmetic at call sites.
        // Local shadowing was already handled above, so by here we know `sym` isn't
        // bound as a local — safe to dispatch the method entry. The wrapper caches
        // on the entry's `eta` slot — the flat table is the single owner, so
        // writing through the id resolved from ANY referring namespace lands on
        // the same entry.
        //
        // Order matters, and it is the reverse of the slots' history. A
        // Top-type impl OUTRANKS the wrapper: once the user has written
        // `(extend-type Any Arith (+ …))`, their `+` is what `(reduce + 0 xs)`
        // must reduce with, and handing back the cached intrinsic wrapper
        // would silently ignore it. `intrinsic_only` already excludes that
        // case, so the arms cannot both fire — the ordering just says which
        // question is asked first.
        let method_hit = self.namespaces.resolve_method(ns, sym)
            .map(|(id, me)| (id, me.eta, me.fallback, me.intrinsic_only()));
        match method_hit {
            Some((_, Some(fn_id), _, Some(op))) => {
                return self.emit_primop_wrapper_closure(&fn_id, eta_arity(op).unwrap_or(2));
            }
            Some((id, None, _, Some(op))) if eta_arity(op).is_some() => {
                let arity = eta_arity(op).unwrap_or(2);
                let fn_id = intrinsic_wrapper(&mut self.compilation_state, &op, arity);
                if let Some(entry) = self.namespaces.method_entry_mut(id) {
                    entry.eta = Some(fn_id);
                }
                return self.emit_primop_wrapper_closure(&fn_id, arity);
            }
            Some((_, _, Some(fn_id), _)) => {
                return self.emit_primop_wrapper_closure(&fn_id, 2);
            }
            // Non-binary primops have no wrapper yet; fall through to the
            // global load — for a declared protocol method that is the
            // dynamic-dispatch stub, which is the right value form anyway.
            _ => {}
        }


        if self.late_bound {
            let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
            let dest_id = dest.id;
            let bb = self.current_block()?;
            bb.emit(Instruction::LoadGlobal { dest, sym_id, expected_type: None, late_bound: true });
            return Ok(dest_id);
        }

        // try to to find type of this global in the global_env
        let dest_type = self.compilation_state
            .lookup_global(&sym_id)
            .map(|ty| ty.clone())
            .unwrap_or(Type::Any);

        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, dest_type.clone());
        let dest_id = dest.id;

        let bb = self.current_block()?;
        bb.emit(Instruction::LoadGlobal { dest, sym_id, expected_type:  Some(dest_type.clone()), late_bound: false });

        // Global slots always hold boxed LispVals; unbox scalars into their
        // canonical (native) local rep.
        let dest_id = match coerce(&TypeRep::boxed(dest_type.clone()), &TypeRep::of(dest_type.clone()))? {
            CoerceAction::UnboxChecked => self.emit_unbox(dest_id, dest_type)?,
            _ => dest_id,
        };


        Ok(dest_id)
    }

    fn resolve_symbol(&mut self, ns: &str, sym: &str) -> Result<SymbolId> {
        // `match` alone among the special forms is shadowable (see
        // `match_is_shadowed`): once user code claims the name, it resolves
        // like any symbol — browse's `(match p d b)` matcher, held as a
        // value or called, must keep working.
        if is_special_form(sym)
            && !(sym == crate::ir::special_forms::MATCH && self.match_name_claimed()) {
            bail!("Special form: '{}' cannot be used as value",  sym);
        }
        let resolved_ns = self.namespaces.resolve_alias(ns).map(|s|s.to_string());
        let ns =  resolved_ns.as_deref().unwrap_or(ns);

        let sym_id = 
        if self.namespaces.is_current(ns) {
            self.namespaces
                .resolve(sym)
                .or_else(|| {
                    self.namespaces.resolve_or_intern(ns, sym)
                })
                .ok_or_else(|| anyhow!("failed to resolve_or_intern: {}/{}", ns, sym))
        } else {
            // 
            self.namespaces
                .resolve_fqs(ns, sym)
                .ok_or_else(|| anyhow!("Undefined symbol: {}/{}", ns, sym))
        };
        sym_id
    }
    
    /// Emit a MakeClosure that wraps a binary primop. Lazily constructs (and
    /// caches) the wrapper function. Result SSA carries a proper Function type
    /// plus fn_id, so monomorphization can thread it through HOF params.
    fn emit_primop_wrapper_closure(&mut self, fn_id: &FunctionId, arity: usize) -> Result<SsaId> {
        let func_ty = Type::Function {
            params: vec![Type::Any; arity],
            return_type: Box::new(Type::Any),
        };
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, func_ty.clone());
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::MakeClosure { dest, func: *fn_id, captures: vec![] });
        self.compilation_state.add_ssa_info(dest_id, func_ty, Some(*fn_id));
        Ok(dest_id)
    }

    /// `(defprotocol Show (show [x] String))` — register the protocol type
    /// and one method entry per declaration (user-defined-types §9.1).
    ///
    /// Each method name is interned into the DEFINING namespace, so it lands
    /// in `defs` and travels through `require`/`refer` by the same 3-tier
    /// rule as any global. A same-namespace name that already has a method
    /// entry (another protocol's, or a builtin operator's) is an error —
    /// the sig is single-valued (§14.3).
    ///
    /// Phase P commit 4 adds the all-Any dynamic-dispatch fallback stub; until
    /// then a protocol method is callable only where static dispatch resolves.
    fn lower_defprotocol(&mut self, name: &str, type_params: &[String], method_decls: &[SExpr], declaring: bool) -> Result<Lowered> {
        let tid = self.namespaces.add_type_def(TypeDef::Protocol {
            name: name.to_string(),
            params: type_params.to_vec(),
            methods: vec![],
        });
        self.namespaces.define_type(name, Type::Protocol(tid, vec![]));

        // The protocol's type variables scope over the method signatures —
        // and nothing else. Reset even on error so a failed declaration
        // cannot leak `T` into later annotations of the same program.
        self.type_var_scope = type_params.to_vec();
        let methods = self.lower_defprotocol_methods(tid, name, method_decls, declaring);
        self.type_var_scope.clear();
        let methods = methods?;

        match self.namespaces.type_def_mut(tid) {
            Some(TypeDef::Protocol { methods: m, .. }) => *m = methods,
            _ => bail!("defprotocol {name}: type def vanished during registration"),
        }
        self.nil_answer(declaring)
    }

    fn lower_defprotocol_methods(&mut self, tid: TypeId, name: &str, method_decls: &[SExpr], declaring: bool)
        -> Result<Vec<(String, crate::ir::method_table::MethodId)>>
    {
        let mut methods: Vec<(String, crate::ir::method_table::MethodId)> = vec![];
        for decl in method_decls {
            let SExpr::List(parts) = decl else {
                bail!("defprotocol {name}: expected a method declaration list, found {decl}");
            };
            match parts.as_slice() {
                [SExpr::Symbol(_, mname), SExpr::Vector(params), rest @ ..] => {
                    if params.is_empty() {
                        bail!("defprotocol {name}: method {mname} needs at least the dispatched-on parameter");
                    }
                    let param_types: Vec<Type> = params.iter()
                        .map(|p| self.extract_type_annotation(p).map(|(_, t)| t.unwrap_or(Type::Any)))
                        .collect::<Result<_>>()?;
                    let return_type = match rest {
                        [] => Type::Any,
                        [ty_form] => self.extract_type(ty_form)?,
                        _ => bail!("defprotocol {name}: method {mname} has extra forms after the return type"),
                    };

                    let mid = self.namespaces.resolve_or_intern("", mname)
                        .ok_or_else(|| anyhow!("defprotocol: current namespace missing for '{mname}'"))?;
                    if let Some(nat) = self.compilation_state.native_functions.remove(&mid) {
                        self.compilation_state.warn(format!(
                            "defprotocol {name}: method {mname} replaces native function {}", nat.name));
                    }
                    // define-or-ADOPT: declaring over a builtin operator name
                    // (core.tlsp's whole point) converts that entry in place —
                    // which is what reroutes its call sites to MethodCall.
                    self.namespaces.define_or_adopt_method(mid, MethodEntry::declared(
                        MethodKind::Protocol(tid),
                        MethodSignature { params: param_types.clone(), return_type: return_type.clone() },
                    )).map_err(|e| anyhow!("defprotocol {name}: {e}"))?;
                    methods.push((mname.clone(), mid));

                    // The generic fallback STUB (§9.1): an all-Any function
                    // whose body is one MethodCall, bound as the method's
                    // global value — `(map show xs)` just works, and when a
                    // HOF runtime-specializes the stub for concrete arg tags,
                    // the MethodCall inside the clone resolves STATICALLY.
                    // The stub sits at a dynamic-dispatch boundary, so an
                    // unbound type var / protocol in the declared return is
                    // sanitized (it never keys anything here anyway).
                    self.synthesize_method_stub(mid, mname, param_types.len(), &return_type.sanitize_abstract(), declaring)?;
                }
                _ => bail!("defprotocol {name}: method declaration must be (name [params] ReturnType?), found {decl}"),
            }
        }
        Ok(methods)
    }

    /// The callable value form of a protocol method: `fn (Any…) -> Any
    /// { methodcall }`, mirroring the deftype-constructor binding shape.
    fn synthesize_method_stub(&mut self, mid: crate::ir::method_table::MethodId, mname: &str, arity: usize, declared_ret: &Type, declaring: bool) -> Result<()> {
        let old_builder = std::mem::replace(&mut self.builder, FunctionIrBuilder::new());
        let old_env = std::mem::replace(&mut self.env, HashMap::new());
        let old_scope = std::mem::take(&mut self.scope);

        let fun_id = FunctionId(self.compilation_state.next_function_id);
        self.compilation_state.next_function_id += 1;

        let typed_params: Vec<TypedValue> = (0..arity)
            .map(|_| self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any))
            .collect();
        self.scope.params = typed_params.clone();

        let dest = self.builder.fresh_ssa_with_rep(
            &mut self.compilation_state.next_ssa_id, TypeRep::of(declared_ret.clone()));
        let dest_id = dest.id;
        let args = typed_params.iter().map(|p| p.id).collect();
        let bb = self.current_block()?;
        bb.emit(Instruction::MethodCall { dest, method: mid, args });

        // Originals return boxed (uniform ptr ABI) — box a native result.
        let ret_val = if Rep::canonical(declared_ret) == Rep::Native {
            let box_dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
            let box_id = box_dest.id;
            let bb = self.current_block()?;
            bb.emit(Instruction::Box { dest: box_dest, value: dest_id });
            box_id
        } else {
            dest_id
        };
        let bb = self.current_block()?;
        bb.terminate(Terminator::Return { value: ret_val });

        let mut stub_builder = std::mem::replace(&mut self.builder, old_builder);
        self.env = old_env;
        self.scope = old_scope;

        stub_builder.re_arrange_blocks();
        let func = stub_builder.finish(
            fun_id, format!("{mname}_stub"), typed_params, Type::Any, false);
        self.compilation_state.add_function(func);

        let func_type = Type::Function {
            params: vec![Type::Any; arity],
            return_type: Box::new(Type::Any),
        };
        self.bind_function(mid, mname, func_type, fun_id, declaring)?;
        Ok(())
    }

    /// `(extend-type Point Show (show [p] …) OtherProto (m [p] …))` — register
    /// protocol impls for a type (user-defined-types §9.2). Open extension,
    /// Clojure-style: you may extend a protocol you didn't define over a type
    /// you didn't define; re-registration warns and last wins.
    ///
    /// A PARAMETRIC protocol is named applied to explicit type arguments —
    /// `(extend-type Range3 (Seq Int) …)` — which bind its type variables:
    /// every occurrence in the declared method signatures is substituted, so
    /// this impl's registered dispatch tail and return type are ground
    /// (`(? T)` with `T ↦ Int` registers as `Int | Nil`).
    ///
    /// Each impl body lowers as an ordinary lambda whose FIRST param is
    /// annotated with the implementing type (so the body gets typed field
    /// access), and registers `MethodImpl { dispatch: [ImplType, declared
    /// rest…], body: Function(fid) }` on the method's entry. Return-type
    /// validation is subtyping, checked at dispatch/inference time — an impl
    /// may return something MORE specific than the declared contract (§4.2).
    /// Impl form or next group head? Both are lists once protocols take type
    /// arguments (`(Seq Int)` vs `(first [s] …)`), so discriminate by whether
    /// the head symbol names a protocol TYPE. A method sharing a protocol's
    /// name would confuse this — the Clojure capitalization convention keeps
    /// them apart, and the failure mode is a clear per-form error either way.
    fn group_is_impl(nss: &Namespaces, group: &SExpr) -> bool {
        match group {
            SExpr::List(parts) => match parts.first() {
                Some(SExpr::Symbol(_, head)) =>
                    !matches!(nss.resolve_type(head), Some(Type::Protocol(..))),
                _ => true, // malformed impl — let the impl parser report it
            },
            _ => false,
        }
    }

    fn lower_extend_type(&mut self, ty_form: &SExpr, groups: &[SExpr], declaring: bool) -> Result<Lowered> {
        let ty_name = format!("{ty_form}");
        let ty_name = ty_name.as_str();
        let impl_ty = self.extract_type(ty_form)
            .map_err(|e| anyhow!("extend-type: unknown type '{ty_name}' ({e})"))?;
        // `(extend-type Any …)` is the universal catch-all registration —
        // Clojure's `extend-type Object` (CollReduce's own fallback is built
        // this way), Elixir's `defimpl … for: Any`. Userland it is an
        // ordinary Type => impl mapping entry at the Top type that every
        // specific impl beats; internally it lands in the entry's FALLBACK
        // slot rather than a dispatch row, so static resolution on abstract
        // args stays Unresolved and the dynamic tier keeps specializing
        // (the SP1 c2 starvation lesson — semantically invisible routing).
        let is_universal = matches!(impl_ty, Type::Any);
        if !is_universal && !impl_ty.is_concrete() {
            bail!("extend-type: '{ty_name}' is not a concrete type — only concrete types appear in dispatch tuples (Phases M/P)");
        }

        let mut i = 0;
        while i < groups.len() {
            // A group head is a bare protocol name (`Show`) or a parametric
            // application (`(Seq Int)`).
            let (proto_name, type_arg_forms): (&str, &[SExpr]) = match &groups[i] {
                SExpr::Symbol(_, n) => (n.as_str(), &[]),
                SExpr::List(parts) => match parts.as_slice() {
                    [SExpr::Symbol(_, n), rest @ ..] => (n.as_str(), rest),
                    _ => bail!("extend-type {ty_name}: expected a protocol name, found {}", groups[i]),
                },
                other => bail!("extend-type {ty_name}: expected a protocol name, found {other}"),
            };
            let proto_ty = self.namespaces.resolve_type(proto_name)
                .ok_or_else(|| anyhow!("extend-type: unknown protocol '{proto_name}'"))?;
            let Type::Protocol(ptid, _) = proto_ty else {
                bail!("extend-type: '{proto_name}' is not a protocol");
            };
            let (proto_methods, proto_params) = match self.namespaces.type_def(ptid) {
                Some(TypeDef::Protocol { methods, params, .. }) => (methods.clone(), params.clone()),
                _ => bail!("extend-type: protocol def for '{proto_name}' vanished"),
            };
            // Bind the protocol's type variables against the given arguments.
            // Arity is exact: a parametric protocol cannot be extended bare
            // (nothing to bind T against), a non-parametric one takes no args.
            if proto_params.len() != type_arg_forms.len() {
                bail!("extend-type {ty_name}: protocol {proto_name} takes {} type argument(s), found {} — write ({proto_name} {})",
                    proto_params.len(), type_arg_forms.len(), proto_params.join(" "));
            }
            let type_args: Vec<Type> = type_arg_forms.iter()
                .map(|f| self.extract_type(f))
                .collect::<Result<_>>()?;
            let bindings: HashMap<String, Type> =
                proto_params.iter().cloned().zip(type_args.clone()).collect();
            i += 1;

            let mut any_impl = false;
            while i < groups.len() && Self::group_is_impl(self.namespaces, &groups[i]) {
                let SExpr::List(parts) = &groups[i] else { unreachable!() };
                let [SExpr::Symbol(_, mname), SExpr::Vector(params), mbody @ ..] = parts.as_slice() else {
                    bail!("extend-type {ty_name}: impl must be (method [params] body…), found {}", groups[i]);
                };
                let Some((_, mid)) = proto_methods.iter().find(|(n, _)| n == mname) else {
                    bail!("protocol {proto_name} does not declare method '{mname}'");
                };
                let mid = *mid;
                let declared_sig = self.namespaces.method_entry(mid)
                    .map(|e| e.sig.clone())
                    .ok_or_else(|| anyhow!("extend-type: method entry for '{mname}' vanished"))?;
                if params.len() != declared_sig.params.len() {
                    bail!("extend-type {ty_name}: {mname} takes {} parameters, impl has {}",
                        declared_sig.params.len(), params.len());
                }
                // Ground this impl's view of the declared signature: protocol
                // type variables are bound now, per impl.
                let declared_params: Vec<Type> = declared_sig.params.iter()
                    .map(|t| t.substitute(&bindings)).collect();
                let declared_ret = declared_sig.return_type.substitute(&bindings);

                // What this impl dispatches on, position by position — which is
                // also what the body must see, so the two are decided together
                // and the bare params get annotated with the answer.
                //
                // Receiver-first is the protocol convention: `(first [s] …)`
                // dispatches on `s` alone and the declared sig types the rest.
                // The OPERATOR core is different. `(+ [a b] …)` on Complex
                // means Complex + Complex, not Complex + Numeric, because its
                // declared sig summarizes what is registered rather than
                // stating a contract this impl is filling in — so every bare
                // position defaults to the impl type. A mixed row is then an
                // explicit, separate registration: `(+ [a b@Int] …)`.
                let homogeneous = self.namespaces.method_entry(mid)
                    .map(|e| e.sig_is_a_summary()).unwrap_or(false);
                let mut impl_params = params.clone();
                let mut dispatch = Vec::with_capacity(params.len());
                for (k, p) in params.iter().enumerate() {
                    match self.extract_type_annotation(p)?.1 {
                        // An explicit annotation is left alone — it will be
                        // validated like any other.
                        Some(annotated) => dispatch.push(annotated),
                        None if k == 0 || homogeneous => {
                            impl_params[k] = SExpr::List(vec![
                                SExpr::symbol("@"), p.clone(), ty_form.clone()]);
                            dispatch.push(impl_ty.clone());
                        }
                        None => dispatch.push(declared_params[k].clone()),
                    }
                }

                // An impl is reached through the method table, never through
                // a global, so a declaration has nothing to bind: the function
                // only has to be known as one that is called with an env.
                let fn_id = if declaring {
                    let lambda = self.lower_lambda(None, &impl_params, mbody)?;
                    self.compilation_state.closure_targets.insert(lambda.fun_id);
                    lambda.fun_id
                } else {
                    let closure_ssa = self.emit_lambda(None, &impl_params, mbody)?;
                    self.compilation_state.lookup_ssa_info(&closure_ssa)
                        .and_then(|info| info.function_id)
                        .ok_or_else(|| anyhow!("extend-type: impl lambda produced no function id"))?
                };

                let method_display = format!("{proto_name}/{mname}");
                let entry = self.namespaces.method_entry_mut(mid)
                    .ok_or_else(|| anyhow!("extend-type: method entry for '{mname}' vanished"))?;
                if is_universal {
                    // The Top-type impl: the fallback slot, hit only when no
                    // specific impl matched (NoMethod at every resolution
                    // site). Never a row — see the routing note above.
                    if entry.fallback.is_some() {
                        self.compilation_state.warn(format!("overriding existing {method_display} impl for Any"));
                    }
                    entry.fallback = Some(fn_id);
                } else {
                    if let Some(pos) = entry.impls.iter().position(|m| m.dispatch == dispatch) {
                        // Replacing a USER impl warns (probable redefinition
                        // mistake); replacing an Intrinsic row is upgrading a
                        // default (e.g. deftype's auto-Counted row) — silent.
                        if matches!(entry.impls[pos].body, crate::ir::method_table::MethodBody::Function(_)) {
                            self.compilation_state.warn(format!("overriding existing {method_display} impl for {ty_name}"));
                        }
                        entry.impls.remove(pos);
                    }
                    // Phase O's sig-widening rule. For the operator core the
                    // declared sig is a SUMMARY of the registered dispatch
                    // types, and backward inference narrows unrefined params
                    // against it: leaving `+` declared `(Numeric, Numeric)`
                    // after a record registers would keep specializing
                    // `(fn [x] (+ x 1))` to `(Int) -> Int` for an operator
                    // that is no longer numeric-only. A protocol's sig is a
                    // contract instead, and an arriving impl cannot move it.
                    if entry.sig_is_a_summary() {
                        for (slot, arg) in entry.sig.params.iter_mut().zip(&dispatch) {
                            *slot = slot.join(arg);
                        }
                    }
                    entry.impls.push(crate::ir::method_table::MethodImpl {
                        dispatch,
                        return_type: TypeRep::boxed(declared_ret.clone()),
                        body: crate::ir::method_table::MethodBody::Function(fn_id),
                    });
                    if let (Type::Record { tid, .. }, "first") = (&impl_ty, mname.as_str()) {
                        if self.namespaces.resolve_fqs(CORE_NAMESPACE_NAME, "first") == Some(mid) {
                            self.compilation_state.seq_record_types.insert(*tid);
                        }
                    }
                }
                any_impl = true;
                i += 1;
            }
            if !any_impl {
                bail!("extend-type {ty_name}: protocol {proto_name} listed with no method impls");
            }
            // The membership fact (§9.4), recorded once per (type, protocol)
            // group rather than per method — a partial impl still counts as
            // implementing, exactly as in Clojure. The Top-type registration
            // is excluded on purpose: it is the fallback slot, and
            // `satisfies?` answers "has a SPECIFIC impl".
            if !is_universal {
                self.namespaces.register_implements(ptid, impl_ty.clone(), type_args);
            }
        }
        // The registrations above can change what an existing specialization's
        // MethodCall resolves to — evict those from the compile-time cache
        // (the static sibling of the per-line MethodDispatchCache clear).
        self.compilation_state.purge_method_call_specializations();
        self.nil_answer(declaring)
    }

    /// `(satisfies? Seq x)` / `(satisfies? (Seq Int) x)` — does `x`'s runtime
    /// type have a SPECIFIC impl of the protocol (§9.4 consumer 1)? The
    /// protocol name resolves at build time, like `extend-type`'s group heads;
    /// explicit type arguments are accepted and ignored — membership is per
    /// protocol, and the bound arguments a registration carries are inference
    /// information, not part of the runtime question.
    /// `(inferred-type e)` — emit the operand, then a `InferredType` placeholder whose
    /// dest is already the `String` the answer will be. The answer itself is
    /// not knowable here: inference has not run, and the same source lowers
    /// into every specialized clone with a different one. `TypeApplicator`
    /// fills it in per clone.
    fn lower_inferred_type(&mut self, val_e: &SExpr) -> Result<SsaId> {
        let value = self.lower_expr(val_e)?;
        // The ANSWER is data — `{:type "Int" :rep :Native}` — so it composes
        // with `get` instead of only printing, the same reason `(type x)`
        // answers a keyword. Only the two LEAVES are deferred to the
        // applicator; the map around them is built here, which keeps that
        // rewrite a 1:1 instruction replacement.
        let k_type = self.emit_constant(Type::Any, Constant::Keyword("type".to_string()))?;
        let v_type = self.emit_inferred_field(value, InferredField::Type, Type::String)?;
        let k_rep = self.emit_constant(Type::Any, Constant::Keyword("rep".to_string()))?;
        let v_rep = self.emit_inferred_field(value, InferredField::Rep, Type::Any)?;

        let elements = vec![k_type, v_type, k_rep, v_rep];
        let dest = self.builder.fresh_ssa(
            &mut self.compilation_state.next_ssa_id,
            Type::map(Type::Any, Type::Any));
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::MakeMap { dest, elements });
        Ok(dest_id)
    }

    /// One deferred leaf of `(inferred-type e)` — see `InferredField`.
    fn emit_inferred_field(&mut self, value: SsaId, field: InferredField, ty: Type)
        -> Result<SsaId> {
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, ty);
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::InferredType { dest, value, field });
        Ok(dest_id)
    }

    /// `(fn-type f)` — the compiled picture of a def'd function, as DATA.
    ///
    /// Unlike `(inferred-type e)` this needs no deferral: everything it
    /// reports is already in `CompilationState` by the time this line is
    /// lowered, because `f` was def'd (and specialized) on an earlier form.
    /// So it resolves here and lowers as an ordinary map literal.
    ///
    /// `:implied-params` is the backward solver's stored answer: one type
    /// name per parameter when the body pins them all, nil otherwise. It is
    /// there from the definition on; `:specializations` fills at calls.
    ///
    /// The point of it is the `:self-calls` counts. Both reverted `bake_for`
    /// attempts regressed fib from 2.4 ms to 413 ms by turning a `DirectCall`
    /// self-call into runtime dispatch, and BOTH were caught only by the
    /// benchmark suite, late. `(get-in (fn-type fib) [… :self-calls :direct])`
    /// makes that a unit test.
    fn lower_fn_type(&mut self, sym_e: &SExpr) -> Result<SsaId> {
        let SExpr::Symbol(ns, sym) = sym_e else {
            bail!("fn-type: expected a function NAME, found {sym_e}");
        };
        let sym_id = self.resolve_symbol(ns, sym)
            .map_err(|e| anyhow!("fn-type: unknown name '{sym}' ({e})"))?;
        let fid = self.compilation_state.lookup_global_binding(&sym_id)
            .and_then(|b| b.function_id)
            .ok_or_else(|| anyhow!("fn-type: '{sym}' is not a function"))?;
        let original = self.compilation_state.original_of(fid);

        // Every clone of this original, ordered so the answer is stable —
        // `specialization_cache` is a HashMap, and a report that reshuffles
        // between runs cannot be asserted on.
        let mut specs: Vec<(String, Vec<Type>, FunctionId)> = self.compilation_state
            .specialization_cache.iter()
            .filter(|(k, _)| k.func() == original)
            .map(|(k, cid)| (format!("{:?}", k.abi()), k.param_types().to_vec(), *cid))
            .collect();
        specs.sort_by(|a, b| {
            let key = |x: &(String, Vec<Type>, FunctionId)| (
                x.0.clone(),
                x.1.iter().map(|t| format!("{t}")).collect::<Vec<_>>().join(","),
            );
            key(a).cmp(&key(b))
        });

        let spec_entries: Vec<SExpr> = specs.iter()
            .map(|(abi, _, cid)| self.fn_type_entry(*cid, original, sym_id, Some(abi)))
            .collect::<Result<_>>()?;

        // A protocol/operator method NAME binds to its synthesized STUB, whose
        // body is one MethodCall. The `extend-type` impls are separate
        // functions with no global binding, so without this they are
        // unreachable by name — and the impl side is exactly where the
        // boxed<->native dispatch boundary lives, i.e. the seam
        // `one-abi-source-of-truth.md` fix (b) moves into the IR. A corpus
        // that could not see it would be blind to the thing it is meant to
        // pin.
        let impls = self.fn_type_impls(ns, sym, sym_id)?;

        let implied_params = match self.compilation_state.backward_solutions.get(&original) {
            Some(Some(params)) => SExpr::Vector(params.iter()
                .map(|t| SExpr::String(self.namespaces.display_type(t)))
                .collect()),
            _ => SExpr::symbol("nil"),
        };

        let report = SExpr::Map(vec![
            (kw("name"), kw(sym)),
            (kw("original"), self.fn_type_entry(original, original, sym_id, None)?),
            (kw("implied-params"), implied_params),
            (kw("specializations"), SExpr::Vector(spec_entries)),
            (kw("impls"), SExpr::Vector(impls)),
        ]);
        self.lower_expr(&report)
    }

    /// The `extend-type` rows behind a protocol/operator method name. Empty
    /// for an ordinary function, so the key is always present and a corpus
    /// assertion never has to branch on the kind of thing it is looking at.
    fn fn_type_impls(&self, ns: &str, sym: &str, sym_id: SymbolId) -> Result<Vec<SExpr>> {
        use crate::ir::method_table::MethodBody;
        let Some((_, entry)) = self.namespaces.resolve_method(ns, sym) else {
            return Ok(vec![]);
        };
        // Sorted by dispatch types: `impls` is resolution-ordered, which is a
        // fact about most-specific-wins, not a stable reporting order.
        let mut rows: Vec<(String, &crate::ir::method_table::MethodImpl)> = entry.impls.iter()
            .map(|m| (m.dispatch.iter().map(|t| format!("{t}")).collect::<Vec<_>>().join(","), m))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));

        let mut out = Vec::with_capacity(rows.len());
        for (_, m) in rows {
            let dispatch = SExpr::Vector(m.dispatch.iter()
                .map(|t| SExpr::String(self.namespaces.display_type(t)))
                .collect());
            let mut fields = vec![
                (kw("dispatch"), dispatch),
                (kw("declared-returns"), self.type_rep_map(&m.return_type.ty, m.return_type.rep)),
            ];
            match &m.body {
                // A builtin row — no function to report, and the operator's
                // own typing rule is authoritative rather than any recorded
                // per-tuple return.
                MethodBody::Intrinsic(op) => fields.push((kw("intrinsic"), kw(&format!("{op:?}")))),
                MethodBody::Function(fid) => {
                    let fid = *fid;
                    fields.push((kw("original"), self.fn_type_entry(fid, fid, sym_id, None)?));
                    let mut specs: Vec<(String, FunctionId)> = self.compilation_state
                        .specialization_cache.iter()
                        .filter(|(k, _)| k.func() == fid)
                        .map(|(k, cid)| (format!("{:?}|{}", k.abi(),
                            k.param_types().iter().map(|t| format!("{t}"))
                                .collect::<Vec<_>>().join(",")), *cid))
                        .collect();
                    specs.sort_by(|a, b| a.0.cmp(&b.0));
                    let entries: Vec<SExpr> = specs.iter()
                        .map(|(tag, cid)| {
                            let abi = tag.split('|').next().unwrap_or("");
                            self.fn_type_entry(*cid, fid, sym_id, Some(abi))
                        })
                        .collect::<Result<_>>()?;
                    fields.push((kw("specializations"), SExpr::Vector(entries)));
                }
            }
            out.push(SExpr::Map(fields));
        }
        Ok(out)
    }

    /// One function's row in a `(fn-type f)` report.
    fn fn_type_entry(&self, fid: FunctionId, original: FunctionId, own_sym: SymbolId,
        abi: Option<&str>) -> Result<SExpr> {
        let f = self.compilation_state.functions.get(&fid)
            .ok_or_else(|| anyhow!("fn-type: function {fid:?} vanished"))?;

        let params: Vec<SExpr> = f.params.iter()
            .map(|p| self.type_rep_map(&p.ty.ty, p.ty.rep))
            .collect();

        // `Function` stores the return as a BARE `Type` while params carry a
        // full `TypeRep`, so the return's rep is not recorded anywhere — it is
        // re-derived at codegen from `Rep::canonical`, which is also what
        // `compute_fn_signature` uses. Reporting the same derivation is
        // honest about what the signature will say; it is NOT a promise that
        // the terminator agrees, which nothing currently enforces.
        let returns = self.type_rep_map(&f.return_type, Rep::canonical(&f.return_type));

        // An indirect call is a SELF-call only when its callee SSA came from
        // a `LoadGlobal` of this function's OWN name. Counting every `Call`
        // as an indirect self-call is wrong the moment a function takes a
        // function argument — `(fn [f x] (f (f x)))` has two indirect calls
        // and zero self-calls, and reporting those as self-calls would make
        // the bake_for detector fire on a HOF that never regressed.
        let mut self_globals: HashSet<SsaId> = HashSet::new();
        for bb in &f.blocks {
            for i in &bb.instructions {
                if let Instruction::LoadGlobal { dest, sym_id, .. } = i {
                    if *sym_id == own_sym { self_globals.insert(dest.id); }
                }
            }
        }

        let (mut sd, mut si) = (0i64, 0i64);          // self-calls
        let (mut cd, mut ci, mut cm) = (0i64, 0i64, 0i64);  // ALL calls, by kind
        for bb in &f.blocks {
            for i in &bb.instructions {
                match i {
                    Instruction::DirectCall { func, .. } => {
                        cd += 1;
                        if self.compilation_state.original_of(*func) == original { sd += 1; }
                    }
                    Instruction::Call { func, .. } => {
                        ci += 1;
                        if self_globals.contains(func) { si += 1; }
                    }
                    Instruction::MethodCall { .. } => cm += 1,
                    _ => {}
                }
            }
        }

        let mut fields = vec![
            (kw("params"), SExpr::Vector(params)),
            (kw("returns"), returns),
            // The bake_for detector: `:direct` dropping to 0 is the exact
            // regression that cost fib 2.4 ms -> 413 ms, twice, caught only
            // by the benchmark suite.
            (kw("self-calls"), SExpr::Map(vec![
                (kw("direct"), SExpr::Int(sd)),
                (kw("indirect"), SExpr::Int(si)),
            ])),
            // Every call in the body by kind — which seam codegen uses, and
            // so what fix (b) has to keep unchanged. `:method` is an
            // unresolved protocol dispatch, the seam with the most inline
            // boxing in codegen today.
            (kw("calls"), SExpr::Map(vec![
                (kw("direct"), SExpr::Int(cd)),
                (kw("indirect"), SExpr::Int(ci)),
                (kw("method"), SExpr::Int(cm)),
            ])),
        ];
        if let Some(abi) = abi {
            fields.insert(0, (kw("abi"), kw(abi)));
        }
        Ok(SExpr::Map(fields))
    }

    /// `{:type "Int" :rep :Native}` — the one shape `inferred-type` and
    /// `fn-type` both answer in. `:type` is a String because static types are
    /// structured (`List<Int>`, `(Int | Nil)`) and a keyword cannot carry
    /// that; `:rep` is a keyword because it is a closed two-value set.
    fn type_rep_map(&self, ty: &Type, rep: Rep) -> SExpr {
        SExpr::Map(vec![
            (kw("type"), SExpr::String(self.namespaces.display_type(ty))),
            (kw("rep"), kw(match rep { Rep::Native => "Native", Rep::Boxed => "Boxed" })),
        ])
    }

    fn lower_satisfies(&mut self, proto_form: &SExpr, val_e: &SExpr) -> Result<SsaId> {
        let proto_ty = self.extract_type(proto_form)
            .map_err(|e| anyhow!("satisfies?: unknown protocol '{proto_form}' ({e})"))?;
        let Type::Protocol(ptid, _) = proto_ty else {
            bail!("satisfies?: '{proto_form}' is not a protocol");
        };
        let value = self.lower_expr(val_e)?;
        let dest = self.builder.fresh_ssa_with_rep(
            &mut self.compilation_state.next_ssa_id, TypeRep::boxed(Type::Bool));
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Satisfies { dest, protocol: ptid, value });
        Ok(dest_id)
    }

    /// `(deftype Point [x@Int y@Int])` — register the nominal type and
    /// synthesize its constructor (user-defined-types §5.3/§7.1).
    ///
    /// The type name lands in BOTH registries: `Namespace::types` (type
    /// position — annotations, later `extend-type`) and, via the constructor
    /// binding, `defs` (value position). A later `(def Point …)` shadows the
    /// value; the type-position meaning is unaffected.
    fn lower_deftype(&mut self, name: &str, fields: &[SExpr], declaring: bool) -> Result<Lowered> {
        let (tid, bound) = self.lower_record_def(name, fields, None, declaring)?;
        if name == "Reduced" && self.namespaces.current_name == CORE_NAMESPACE_NAME {
            self.compilation_state.reduced_type_id = Some(tid);
        }
        Ok(bound)
    }

    /// `(defnativestruct Point [x@F64 y@F64])` — a nominal C struct. Unlike
    /// `deftype` there is no register-then-patch: a struct cannot embed
    /// itself by value, and a self-pointer is a plain `Ptr`. The Lisp-side
    /// type name is the POINTER (`p@Point` is `CPtr(Some(tid))`) because a
    /// Lisp value can only ever hold a handle; the C-side reader spells the
    /// same thing `(Ptr Point)` and reserves bare `Point` for by-value.
    /// `(defnativestruct sqlite3)` with no fields is the opaque handle form.
    fn lower_native_struct_def(&mut self, name: &str, fields: &[SExpr], declaring: bool) -> Result<Lowered> {
        let form = format!("defnativestruct {name}");
        let mut seen = HashSet::new();
        let field_defs = fields.iter().map(|f| {
            let (fname, ct) = read_cbinding(f, self.namespaces, &form, "field")?;
            if !seen.insert(fname.clone()) {
                bail!("defnativestruct {name}: duplicate field '{fname}'");
            }
            Ok((fname, ct))
        }).collect::<Result<Vec<_>>>()?;
        if let Some(Type::CPtr(Some(existing))) = self.namespaces.resolve_type(name) {
            if let Some(TypeDef::CStruct { fields, .. }) = self.namespaces.type_def(existing) {
                if *fields == field_defs {
                    return self.nil_answer(declaring);
                }
            }
        }
        let layout = struct_layout(&field_defs, self.namespaces)
            .map_err(|e| anyhow!("defnativestruct {name}: {e}"))?;
        let slots = field_defs.iter().zip(&layout.offsets).map(|((_, ct), off)| {
            let (size, _) = size_align(ct, self.namespaces)?;
            Ok(FieldSlot { offset: *off, size, ctype: ct.clone() })
        }).collect::<Result<Vec<_>>>()?;
        // A float field takes an Int too — C's implicit conversion, which a
        // native call already grants — so the constructor declares Numeric
        // and the store promotes on the runtime tag. BOXED: there is no
        // native "Int or Float", and a canonical (native) Numeric param made
        // every unspecialized call fail to coerce an Int into it.
        let param_types: Vec<TypeRep> = field_defs.iter().map(|(_, ct)| match ct {
            CType::F32 | CType::F64 => TypeRep::boxed(Type::Numeric),
            ct => TypeRep::of(Type::from(ct)),
        }).collect();
        let has_array_field = field_defs.iter().any(|(_, ct)| matches!(ct, CType::Array(..)));
        let tid = self.namespaces.add_type_def(TypeDef::CStruct {
            name: name.to_string(), fields: field_defs,
            offsets: layout.offsets, size: layout.size, align: layout.align });
        let struct_ty = Type::CPtr(Some(tid));
        self.namespaces.define_type(name, struct_ty.clone());
        if slots.is_empty() || has_array_field {
            return self.nil_answer(declaring);
        }
        let size = layout.size;
        self.synthesize_constructor(name, param_types, struct_ty, declaring,
            move |dest, args| Instruction::MakeCStruct { dest, type_id: tid, size, slots, args })
    }

    /// The shared registration/constructor machinery behind `deftype` and each
    /// `defsum` variant — the only difference is the owning sum recorded on
    /// the `TypeDef` (from which `record_type` derives `Type::Record.sum`).
    fn lower_record_def(&mut self, name: &str, fields: &[SExpr], sum: Option<TypeId>, declaring: bool)
        -> Result<(TypeId, Lowered)> {
        // Register-then-patch so a field type can name the type being defined
        // (`(deftype Tree [value@Int kids@(list Tree)])`).
        let tid = self.namespaces.add_type_def(TypeDef::Record { name: name.to_string(), fields: vec![], sum });
        let record_ty = self.namespaces.record_type(tid);
        self.namespaces.define_type(name, record_ty.clone());

        let mut seen = HashSet::new();
        let field_defs: Vec<(String, Type)> = fields.iter().map(|f| {
            let (fname, ty) = self.extract_type_annotation(f)?;
            if !seen.insert(fname.clone()) {
                bail!("deftype {name}: duplicate field '{fname}'");
            }
            Ok((fname, ty.unwrap_or(Type::Any)))
        }).collect::<Result<_>>()?;

        match self.namespaces.type_def_mut(tid) {
            Some(TypeDef::Record { fields, .. }) => *fields = field_defs.clone(),
            _ => bail!("deftype {name}: type def vanished during registration"),
        }

        // Every record is Counted with its field count — R2's closed-map view,
        // expressed as a dispatch row now that `count` is a protocol method
        // (`runtime_poly_count` has carried the TAG_RECORD arm since R2).
        // Registered per-record because dispatch rows are types and the
        // lattice deliberately has no "any record" supertype.
        {
            use crate::ir::method_table::{MethodBody, MethodImpl, MethodKind};
            let count_hit = self.namespaces
                .resolve_method(CORE_NAMESPACE_NAME, "count")
                .map(|(id, me)| (id, me.kind));
            if let Some((count_id, MethodKind::Protocol(ptid))) = count_hit {
                let dispatch = vec![record_ty.clone()];
                let return_type = Operator::Count.result_type_rep(&dispatch);
                if let Some(entry) = self.namespaces.method_entry_mut(count_id) {
                    entry.impls.push(MethodImpl {
                        dispatch,
                        return_type,
                        body: MethodBody::Intrinsic(Operator::Count),
                    });
                }
                // …and the row's membership fact (§9.4): every record is
                // Counted, so `(satisfies? Counted p)` must say so.
                self.namespaces.register_implements_unbound(ptid, record_ty.clone());
            }
        }

        let param_types: Vec<TypeRep> = field_defs.iter().map(|(_, t)| TypeRep::of(t.clone())).collect();
        let bound = self.synthesize_constructor(name, param_types, record_ty, declaring,
            |dest, args| Instruction::MakeRecord { dest, type_id: tid, args })?;
        Ok((tid, bound))
    }

    /// Synthesize a constructor: a real IR function with the DECLARED
    /// signature `(param_types) -> ret_ty` and a one-instruction body from
    /// `make`, bound to the type name (value position: the name IS the
    /// constructor). It participates in analyze_function/clone-on-refine
    /// like any function, and the declared param types give backward
    /// inference its constructor-argument constraints without a call site.
    fn synthesize_constructor(&mut self, name: &str, param_types: Vec<TypeRep>, ret_ty: Type, declaring: bool,
                              make: impl FnOnce(TypedValue, Vec<SsaId>) -> Instruction) -> Result<Lowered> {
        let old_builder = std::mem::replace(&mut self.builder, FunctionIrBuilder::new());
        let old_env = std::mem::replace(&mut self.env, HashMap::new());
        let old_scope = std::mem::take(&mut self.scope);

        let fun_id = FunctionId(self.compilation_state.next_function_id);
        self.compilation_state.next_function_id += 1;

        let typed_params: Vec<TypedValue> = param_types.iter()
            .map(|tr| self.builder.fresh_ssa_with_rep(&mut self.compilation_state.next_ssa_id, tr.clone()))
            .collect();
        self.scope.params = typed_params.clone();

        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, ret_ty.clone());
        let dest_id = dest.id;
        let args = typed_params.iter().map(|p| p.id).collect();
        let bb = self.current_block()?;
        bb.emit(make(dest, args));
        let bb = self.current_block()?;
        bb.terminate(Terminator::Return { value: dest_id });

        let mut ctor_builder = std::mem::replace(&mut self.builder, old_builder);
        self.env = old_env;
        self.scope = old_scope;

        ctor_builder.re_arrange_blocks();
        let func = ctor_builder.finish(
            fun_id,
            name.to_string(),
            typed_params,
            ret_ty.clone(),
            false,
        );
        self.compilation_state.add_function(func);

        let sym_id = self.namespaces.resolve_or_intern("", name)
            .ok_or_else(|| anyhow!("current namespace missing for '{name}'"))?;
        let func_type = Type::Function {
            params: param_types.into_iter().map(|tr| tr.ty).collect(),
            return_type: Box::new(ret_ty),
        };
        self.bind_function(sym_id, name, func_type, fun_id, declaring)
    }

    /// `(defsum Shape (Circle [r@Float]) (Rect [w@Float h@Float]))` — a
    /// closed nominal union (§11.1). Each variant is a full record (own
    /// `TypeId`, own constructor) born with `sum: Some(sum_tid)`; the sum
    /// itself is `Type::SumT` in type position and exists only in the type
    /// system — there is no runtime "Shape" value and no `Shape` constructor.
    ///
    /// The sum name registers BEFORE the variants so a recursive sum
    /// (`(defsum Tree (Leaf [v@Int]) (Node [l@Tree r@Tree]))`) can name
    /// itself in variant fields — same two-step as recursive `deftype`.
    fn lower_defsum(&mut self, name: &str, variant_forms: &[SExpr], declaring: bool) -> Result<Lowered> {
        if variant_forms.is_empty() {
            bail!("defsum {name}: at least one variant required");
        }
        let sum_tid = self.namespaces.add_type_def(
            TypeDef::Sum { name: name.to_string(), variants: vec![] });
        self.namespaces.define_type(name, Type::SumT(sum_tid));

        let mut variant_tids = Vec::with_capacity(variant_forms.len());
        let mut seen = HashSet::new();
        let mut last_store = None;
        for form in variant_forms {
            let (vname, vfields) = match form {
                SExpr::List(items) => match items.as_slice() {
                    [SExpr::Symbol(_, vname), SExpr::Vector(vfields)] => (vname, vfields.as_slice()),
                    [SExpr::Symbol(_, vname)] => (vname, [].as_slice()),
                    _ => bail!("defsum {name}: malformed variant '{form}' — expected (Name [field@Type …])"),
                },
                _ => bail!("defsum {name}: malformed variant '{form}' — expected (Name [field@Type …])"),
            };
            if !seen.insert(vname.clone()) {
                bail!("defsum {name}: duplicate variant '{vname}'");
            }
            let (vtid, bound) = self.lower_record_def(vname, vfields, Some(sum_tid), declaring)?;
            variant_tids.push(vtid);
            last_store = Some(bound);
        }

        match self.namespaces.type_def_mut(sum_tid) {
            Some(TypeDef::Sum { variants, .. }) => *variants = variant_tids,
            _ => bail!("defsum {name}: sum def vanished during registration"),
        }
        Ok(last_store.expect("at least one variant lowered"))
    }

    /// Is the `match` NAME claimed by user code at this point? True when a
    /// local binds it, when the current namespace has a `(def match …)`, when
    /// it's referred in from elsewhere, or when the head symbol is qualified
    /// to some other namespace — in every one of those cases `(match …)` is
    /// an ordinary call, not the special form.
    fn match_is_shadowed(&self, head: &SExpr) -> bool {
        if let SExpr::Symbol(ns, _) = head {
            if !ns.is_empty() && !self.namespaces.is_current(ns) {
                return true;
            }
        }
        self.match_name_claimed()
    }

    /// The scope half of `match_is_shadowed`: a local binding, a
    /// `(def match …)` in the current namespace, or a referred `match`.
    fn match_name_claimed(&self) -> bool {
        self.env.contains_key(crate::ir::special_forms::MATCH)
            || self.namespaces.current().is_some_and(|n|
                n.defs.contains_key(crate::ir::special_forms::MATCH)
                || n.referred_syms.contains_key(crate::ir::special_forms::MATCH))
    }

    /// `(match s (Circle [r] e1) (Rect [w h] e2) (_ e3))` — §11.2.
    /// Deliberately minimal: variant patterns with positional field binds,
    /// plus an optional trailing `_`. Lowered as a chain of nominal-id tests
    /// (`RecordTypeId` + Eq + Branch), `RecordGet` binds per arm, and one
    /// N-ary Phi at the merge. Exhaustiveness is compile-time when the
    /// scrutinee is statically `SumT`; otherwise a runtime miss reaches
    /// `MatchFail` (the standard graceful-error channel).
    fn lower_match(&mut self, scrutinee_e: &SExpr, arm_forms: &[SExpr]) -> Result<SsaId> {
        struct VariantArm<'a> {
            name: String,
            tid: TypeId,
            sum: Option<TypeId>,
            fields: Vec<(String, Type)>,
            binds: Vec<String>,
            body: &'a SExpr,
        }
        if arm_forms.is_empty() {
            bail!("match: at least one arm required");
        }

        // Scrutinee first — evaluation order, and its static type drives the
        // exhaustiveness analysis below.
        let scrut_id = self.lower_expr(scrutinee_e)?;
        let scrut_ty = self.get_ssa_type(scrut_id)?.ty;

        // ---- parse arms -------------------------------------------------
        let mut variant_arms: Vec<VariantArm> = Vec::new();
        let mut catch_all: Option<&SExpr> = None;
        for (i, form) in arm_forms.iter().enumerate() {
            let SExpr::List(items) = form else {
                bail!("match: malformed arm '{form}' — expected (Variant [binds…] body) or (_ body)");
            };
            match items.as_slice() {
                [SExpr::Symbol(_, u), body] if u == "_" => {
                    if i != arm_forms.len() - 1 {
                        bail!("match: the catch-all _ must be the last arm");
                    }
                    catch_all = Some(body);
                }
                [vsym @ SExpr::Symbol(_, vname), SExpr::Vector(bind_forms), body] => {
                    let vty = self.extract_type(vsym)
                        .map_err(|e| anyhow!("match: unknown variant '{vname}' ({e})"))?;
                    let Type::Record { tid, sum } = vty else {
                        bail!("match: '{vname}' is not a record/variant type (found {vty})");
                    };
                    let fields = match self.namespaces.type_def(tid) {
                        Some(TypeDef::Record { fields, .. }) => fields.clone(),
                        _ => bail!("match: unregistered record type '{vname}'"),
                    };
                    if bind_forms.len() != fields.len() {
                        bail!("match: variant {vname} has {} field(s), pattern binds {}",
                            fields.len(), bind_forms.len());
                    }
                    let binds: Vec<String> = bind_forms.iter().map(|b| match b {
                        SExpr::Symbol(_, n) => Ok(n.clone()),
                        other => bail!("match: field bind must be a bare symbol, found {other}"),
                    }).collect::<Result<_>>()?;
                    if variant_arms.iter().any(|a| a.tid == tid) {
                        bail!("match: duplicate arm for variant {vname}");
                    }
                    variant_arms.push(VariantArm {
                        name: vname.clone(), tid, sum, fields, binds, body });
                }
                _ => bail!("match: malformed arm '{form}' — expected (Variant [binds…] body) or (_ body)"),
            }
        }

        // ---- static analysis --------------------------------------------
        if let Type::SumT(stid) = &scrut_ty {
            for arm in &variant_arms {
                if arm.sum != Some(*stid) {
                    bail!("match: variant {} is not a member of sum {}",
                        arm.name, self.namespaces.display_type(&scrut_ty));
                }
            }
            if catch_all.is_none() {
                let all = match self.namespaces.type_def(*stid) {
                    Some(TypeDef::Sum { variants, .. }) => variants.clone(),
                    _ => bail!("match: unregistered sum type"),
                };
                let missing: Vec<String> = all.iter()
                    .filter(|v| !variant_arms.iter().any(|a| a.tid == **v))
                    .map(|v| self.namespaces.type_def(*v)
                        .map(|d| d.name().to_string())
                        .unwrap_or_else(|| format!("#<record:{}>", v.0)))
                    .collect();
                if !missing.is_empty() {
                    bail!("match on {} is not exhaustive: missing {}",
                        self.namespaces.display_type(&scrut_ty), missing.join(", "));
                }
            }
        } else if scrut_ty.is_concrete()
            && !matches!(scrut_ty, Type::Record { .. } | Type::Union(_)) {
            // A scrutinee statically known to be a non-record (Int, String,
            // a list…) can match no variant pattern — the same
            // no-runtime-trap-for-a-static-mistake stance as field access.
            if !variant_arms.is_empty() {
                bail!("match: scrutinee has type {} — no variant pattern can match it",
                    self.namespaces.display_type(&scrut_ty));
            }
            let body = catch_all.expect("arms nonempty, all non-variant → catch-all present");
            return self.lower_expr(body);
        }
        if variant_arms.is_empty() {
            // Just a catch-all: no tests to emit.
            let body = catch_all.expect("arms nonempty and no variants → catch-all");
            return self.lower_expr(body);
        }

        // ---- the test chain ---------------------------------------------
        let tid_dest = self.builder.fresh_ssa(
            &mut self.compilation_state.next_ssa_id, Type::Int);
        let tid_val = tid_dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::RecordTypeId { dest: tid_dest, value: scrut_id });

        let merge_bb = self.builder.fresh_bloc();
        let mut incoming: Vec<(SsaId, BlockId)> = Vec::new();

        // Statically exhaustive (SumT scrutinee, every variant covered, no
        // `_` — the bail above proved coverage): the last arm needs no test,
        // and skipping it keeps the phi type the join of the ARMS — no
        // phantom Nil from an unreachable MatchFail. The arm's own RecordGet
        // nominal check remains as the corrupted-value backstop.
        let statically_exhaustive =
            matches!(scrut_ty, Type::SumT(_)) && catch_all.is_none();

        for (idx, arm) in variant_arms.iter().enumerate() {
            let unconditional =
                statically_exhaustive && idx == variant_arms.len() - 1;
            if !unconditional {
                let const_id = self.emit_constant(
                    Type::Int, Constant::Int(arm.tid.0 as i64))?;
                let ret = Operator::Eq.result_type_rep(&[Type::Int, Type::Int]);
                let cond = self.lower_primop(Operator::Eq, vec![tid_val, const_id], &ret)?;

                let arm_bb = self.builder.fresh_bloc();
                let next_bb = self.builder.fresh_bloc();
                let bb = self.current_block()?;
                bb.terminate(Terminator::Branch {
                    condition: cond, truthy_block: arm_bb, falsy_block: next_bb });

                self.builder.switch_block(arm_bb);
                let saved_env = self.env.clone();
                for (i, bind) in arm.binds.iter().enumerate() {
                    if bind == "_" { continue; }
                    // Field binds are typed by the matched variant — the meet
                    // SumT ∧ variant = variant, realized as a typed RecordGet.
                    let dest = self.builder.fresh_ssa_with_rep(
                        &mut self.compilation_state.next_ssa_id,
                        TypeRep { ty: arm.fields[i].1.clone(), rep: Rep::Boxed });
                    let dest_id = dest.id;
                    let bb = self.current_block()?;
                    bb.emit(Instruction::RecordGet {
                        dest, value: scrut_id, type_id: arm.tid, field_index: i as u32 });
                    self.env.insert(bind.clone(), dest_id);
                }
                let val = self.lower_expr(arm.body)?;
                self.env = saved_env;
                let bb = self.current_block()?;
                bb.terminate(Terminator::Jump { target: merge_bb });
                incoming.push((val, self.builder.current_block));

                self.builder.switch_block(next_bb);
                continue;
            }
            // Unconditional last arm: stay in the current (fallthrough) block.
            let saved_env = self.env.clone();
            for (i, bind) in arm.binds.iter().enumerate() {
                if bind == "_" { continue; }
                let dest = self.builder.fresh_ssa_with_rep(
                    &mut self.compilation_state.next_ssa_id,
                    TypeRep { ty: arm.fields[i].1.clone(), rep: Rep::Boxed });
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::RecordGet {
                    dest, value: scrut_id, type_id: arm.tid, field_index: i as u32 });
                self.env.insert(bind.clone(), dest_id);
            }
            let val = self.lower_expr(arm.body)?;
            self.env = saved_env;
            let bb = self.current_block()?;
            bb.terminate(Terminator::Jump { target: merge_bb });
            incoming.push((val, self.builder.current_block));
        }

        // ---- fallthrough: catch-all or the runtime no-match error --------
        // (Skipped entirely when the last arm was made unconditional above.)
        if !statically_exhaustive {
            let fall_val = match catch_all {
                Some(body) => self.lower_expr(body)?,
                None => {
                    let dest = self.builder.fresh_ssa_with_rep(
                        &mut self.compilation_state.next_ssa_id,
                        TypeRep { ty: Type::Nil, rep: Rep::Boxed });
                    let dest_id = dest.id;
                    let bb = self.current_block()?;
                    bb.emit(Instruction::MatchFail { dest, value: scrut_id });
                    dest_id
                }
            };
            let bb = self.current_block()?;
            bb.terminate(Terminator::Jump { target: merge_bb });
            incoming.push((fall_val, self.builder.current_block));
        }

        // ---- merge -------------------------------------------------------
        self.builder.switch_block(merge_bb);
        let mut phi_ty = Type::Bottom;
        for (val, _) in &incoming {
            phi_ty = phi_ty.join(&self.get_ssa_type(*val)?.ty);
        }
        let result = self.builder.fresh_ssa(
            &mut self.compilation_state.next_ssa_id, phi_ty);
        let result_id = result.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Phi { dest: result, incoming });
        Ok(result_id)
    }

    /// `(.field receiver)` — user-defined-types §7.3. A receiver statically
    /// known to be a record gets the typed `RecordGet` (index + declared type
    /// straight from the def table); an unknown receiver (`Any`/union/not yet
    /// derived) goes through the dynamic accessor, the posture the
    /// polymorphic collection ops take. A receiver statically known to be a
    /// NON-record is a compile error — no runtime trap for a mistake the
    /// types already expose.
    fn lower_field_access(&mut self, field: &str, receiver: &SExpr) -> Result<SsaId> {
        let recv_id = self.lower_expr(receiver)?;
        let recv_ty = self.get_ssa_type(recv_id)?.ty;

        match recv_ty {
            Type::Record { tid, .. } => {
                let (index, field_ty) = match self.namespaces.type_def(tid) {
                    Some(TypeDef::Record { name, fields, .. }) => {
                        match fields.iter().position(|(n, _)| n == field) {
                            Some(i) => (i as u32, fields[i].1.clone()),
                            None => bail!("no field :{field} on {name}"),
                        }
                    }
                    _ => bail!("field access .{field}: unregistered record type"),
                };
                let dest = self.builder.fresh_ssa_with_rep(
                    &mut self.compilation_state.next_ssa_id,
                    TypeRep { ty: field_ty, rep: Rep::Boxed });
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::RecordGet { dest, value: recv_id, type_id: tid, field_index: index });
                Ok(dest_id)
            }
            // A struct field is a guarded load at a byte offset with a native
            // result — `(.x p)` on an F64 field is `Float^Native`. An embedded
            // struct field answers a stamped pointer into the parent.
            Type::CPtr(Some(tid)) => {
                let slot = self.struct_field_slot(tid, field)?;
                let dest = self.builder.fresh_ssa(
                    &mut self.compilation_state.next_ssa_id, Type::from(&slot.ctype));
                let dest_id = dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::PtrLoad { dest, ptr: recv_id, slot, guard: Some(tid) });
                Ok(dest_id)
            }
            Type::CPtr(None) =>
                bail!("field access .{field} on a void* — annotate the receiver with its struct type (p@Point)"),
            ty @ (Type::Any | Type::Union(_) | Type::Bottom) => {
                let name_id = self.emit_constant(Type::String, Constant::String(field.to_string()))?;
                let ret = Operator::RecordGetDyn.result_type_rep(&[ty, Type::String]);
                self.lower_primop(Operator::RecordGetDyn, vec![recv_id, name_id], &ret)
            }
            ty => bail!("field access .{field} on non-record type {ty}"),
        }
    }

    fn lower_field_set(&mut self, field: &str, receiver: &SExpr, val_e: &SExpr) -> Result<SsaId> {
        let recv_id = self.lower_expr(receiver)?;
        let tid = match self.get_ssa_type(recv_id)?.ty {
            Type::CPtr(Some(tid)) => tid,
            Type::CPtr(None) =>
                bail!("set! .{field}: on a void* — annotate the receiver with its struct type (p@Point)"),
            Type::Record { .. } =>
                bail!("set! .{field}: records are immutable — assoc yields an updated copy; only a defnativestruct field can be assigned"),
            ty => bail!("set! .{field}: not a struct field, the receiver is {}", self.namespaces.display_type(&ty)),
        };
        let slot = self.struct_field_slot(tid, field)?;
        let value = self.lower_expr(val_e)?;
        let bb = self.current_block()?;
        bb.emit(Instruction::PtrStore { ptr: recv_id, slot, value, guard: Some(tid) });
        Ok(value)
    }

    fn struct_field_slot(&self, tid: TypeId, field: &str) -> Result<FieldSlot> {
        let Some(TypeDef::CStruct { name, fields, offsets, .. }) = self.namespaces.type_def(tid) else {
            bail!("field access .{field}: unregistered struct type");
        };
        let Some(i) = fields.iter().position(|(n, _)| n == field) else {
            bail!("no field :{field} on {name}");
        };
        let ctype = fields[i].1.clone();
        if let CType::Array(..) = ctype {
            bail!("field .{field} of {name} is a C array {ctype} — array field access is not supported yet");
        }
        let (size, _) = size_align(&ctype, self.namespaces)?;
        Ok(FieldSlot { offset: offsets[i], size, ctype })
    }

    /// `(def-arities name f0 f1 …)`: each `f` is a fixed-arity function
    /// already defined; a direct call of `name` with as many arguments as
    /// `f` takes is lowered as a call of `f`.
    fn lower_def_arities(&mut self, name: &str, fns: &[SExpr], declaring: bool) -> Result<Lowered> {
        let sym_id = self.namespaces
            .resolve_or_intern("", name)
            .ok_or_else(|| anyhow!("def-arities: current namespace missing for '{name}'"))?;
        let ns_name = self.namespaces.current_name.clone();
        let mut table: Vec<(usize, String, String)> = Vec::new();
        for f in fns {
            let SExpr::Symbol(f_ns, f_name) = f else {
                bail!("def-arities {name}: expected a function name, found {f}");
            };
            let f_id = self.resolve_symbol(f_ns, f_name)?;
            let arity = self.compilation_state.lookup_global_binding(&f_id)
                .and_then(|b| b.function_id)
                .and_then(|fid| self.compilation_state.functions.get(&fid))
                .filter(|func| !func.variadic)
                .map(|func| func.params.len())
                .ok_or_else(|| anyhow!("def-arities {name}: {f_name} is not a fixed-arity function"))?;
            if table.iter().any(|(n, _, _)| *n == arity) {
                bail!("def-arities {name}: two functions take {arity} argument(s)");
            }
            let f_ns = if f_ns.is_empty() { ns_name.clone() } else { f_ns.clone() };
            table.push((arity, f_ns, f_name.clone()));
        }
        self.compilation_state.arity_aliases.insert(sym_id, table);
        self.nil_answer(declaring)
    }

    fn lower_def(&mut self,  sym: &str,  val_expr: &SExpr, declaring: bool) -> Result<Lowered> {
        let sym_id = self.namespaces
            .resolve_or_intern("", sym)  // "" = current namespace
            .ok_or_else(|| anyhow!("lower_def: current namespace missing for '{}'", sym))?;
        self.compilation_state.arity_aliases.remove(&sym_id);

        // A `fn` literal at top level has no enclosing locals to capture, so
        // the whole form says "bind this symbol to that function".
        if let (true, Some((params, body))) = (declaring, fn_literal(val_expr)) {
            let lambda = self.lower_lambda(Some(sym_id), params, body)?;
            if lambda.captures.is_empty() {
                return self.bind_function(sym_id, sym, lambda.func_type, lambda.fun_id, true);
            }
            let val_id = self.emit_closure(lambda)?;
            return self.store_def(sym_id, sym, val_id).map(Lowered::Value);
        }

        let val_id = self.lower_def_value(sym_id, val_expr)?;
        self.store_def(sym_id, sym, val_id).map(Lowered::Value)
    }

    fn store_def(&mut self, sym_id: SymbolId, sym: &str, val_id: SsaId) -> Result<SsaId> {

        // try to find the type of this value
        let val_type = self.get_ssa_type(val_id)?;

        // Track function_id if this is a function definition
        let fn_id = if let Type::Function { .. } = val_type.ty {
            self.compilation_state.lookup_ssa_info(&val_id)
                .and_then(|info| info.function_id)
        } else {
            None
        };

        // The global slot is boxed — box native scalars before StoreGlobal.
        // Keyed on the value's actual rep: an `Int^boxed` PrimOp result is
        // already a ptr and must not be boxed a second time.
        let val_id = match coerce(&val_type, &TypeRep::boxed(Type::Any))? {
            CoerceAction::Box => self.emit_box(val_id)?,
            _ => val_id,
        };

        if self.lambda_depth > 0 {
            self.compilation_state.nested_def_syms.insert(sym_id);
            self.compilation_state.top_level_value_types.remove(&sym_id);
        }

        // Numeric is an inference-side constraint; the stored value is boxed
        // with an unknown concrete flavor, so the binding is honestly Any.
        // Registering Numeric would make a later LoadGlobal try to unbox it.
        // (The binding records a `Type` only — the slot's rep is always Boxed.)
        let val_type = if val_type.ty == Type::Numeric { Type::Any } else { val_type.ty };

        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
        let dest_id = dest.id;

        // Register the global binding with function_id if available
        if let Some(fn_id) = fn_id {
            self.compilation_state.add_fn_def(sym_id, sym, &val_type, fn_id);
        } else {
            self.compilation_state.add_def(sym_id, sym, dest.id, val_type.clone());
        }

        let bb = self.current_block()?;
        bb.emit(Instruction::StoreGlobal { dest, sym_id, val_id, expected_type: Some(val_type)});

        Ok(dest_id)
    }
    
    /// The value of a `def`. A `(def name (fn …))` tells the fn its own
    /// symbol, so a direct self-call in tail position can lower as a `recur`.
    fn lower_def_value(&mut self, sym_id: SymbolId, val_expr: &SExpr) -> Result<SsaId> {
        match fn_literal(val_expr) {
            Some((params, body)) => self.emit_lambda(Some(sym_id), params, body),
            None => self.lower_expr(val_expr),
        }
    }

    fn current_block(&mut self) -> Result<&mut BasicBlock>  {
        if self.builder.current_is_terminated() {
            bail!("recur: only allowed in tail position");
        }
        self.builder.current_block_mut().ok_or(anyhow!("IRBuilder current_block not found!"))
    }

    fn emit_constant(&mut self, ty: Type, v: Constant) -> Result<SsaId> {
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, ty);
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Const { dest: dest, value: v });
        Ok(dest_id)
    }

    fn lower_block(&mut self, exprs:&[SExpr]) -> Result<SsaId> {
        let body_exprs = self.lower_sequence(exprs)?;
        Ok(body_exprs.last().copied().expect("lower_sequence guarantees non-empty"))
    }

    /// `(recur args…)`: evaluate the arguments, then jump to the innermost
    /// loop's header with them as the next values of its variables. This
    /// terminates the current block, which is what makes tail position the
    /// only legal one — anything lowered after it would have to be emitted
    /// into a terminated block, and `current_block` refuses that. The
    /// returned SSA is a placeholder no instruction defines.
    fn emit_recur(&mut self, args: &[SExpr]) -> Result<SsaId> {
        let Some(ctx) = self.scope.loops.last().cloned() else {
            bail!("recur: not inside a loop or fn body");
        };
        if args.len() != ctx.phi_idx.len() {
            bail!("recur: expected {} argument(s), got {}", ctx.phi_idx.len(), args.len());
        }
        let mut vals = Vec::with_capacity(args.len());
        for (a, ann) in args.iter().zip(&ctx.annots) {
            let v = self.lower_expr(a)?;
            vals.push(match ann {
                Some(ty) => self.emit_type_assert(v, ty)?,
                None => v,
            });
        }
        let from = self.builder.current_block_id();
        self.current_block()?.terminate(Terminator::Jump { target: ctx.header });
        let header = self.builder.blocks.iter_mut().find(|b| b.id == ctx.header)
            .expect("loop header block exists");
        for (idx, v) in ctx.phi_idx.iter().zip(vals) {
            let Instruction::Phi { incoming, .. } = &mut header.instructions[*idx] else {
                unreachable!("loop header holds its phis at the recorded indices");
            };
            incoming.push((v, from));
        }
        Ok(self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Bottom).id)
    }

    /// Open a loop over `vars`: jump from the current block into a fresh
    /// header holding one phi per variable, seeded with the entry value, and
    /// bind each name to its phi. The context is pushed; the caller pops it
    /// after the body.
    fn open_loop(&mut self, vars: Vec<LoopVar>) -> Result<()> {
        let entry = self.builder.current_block_id();
        let header = self.builder.fresh_bloc();
        self.current_block()?.terminate(Terminator::Jump { target: header });
        self.builder.switch_block(header);
        let mut ctx = LoopCtx { header, phi_idx: vec![], annots: vec![] };
        for var in vars {
            let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, var.ty);
            let dest_id = dest.id;
            let bb = self.current_block()?;
            ctx.phi_idx.push(bb.instructions.len());
            bb.emit(Instruction::Phi { dest, incoming: vec![(var.entry_val, entry)] });
            ctx.annots.push(var.annot);
            self.env.insert(var.name, dest_id);
        }
        self.scope.loops.push(ctx);
        Ok(())
    }

    /// `(loop [x init …] body…)`: inits are bound sequentially like `let`,
    /// then each variable becomes a header phi the body reads through the
    /// env. An unannotated variable is `Any`, exactly like an unannotated fn
    /// param; inference recomputes the phi per clone from what flows in.
    fn emit_loop(&mut self, bindings: &[SExpr], body: &[SExpr]) -> Result<SsaId> {
        if bindings.len() % 2 != 0 {
            bail!("loop: bindings need an even number of forms, got {}", bindings.len());
        }
        let saved_env = self.env.clone();
        let mut vars = Vec::with_capacity(bindings.len() / 2);
        for pair in bindings.chunks(2) {
            let [e, val] = pair else { unreachable!("chunks(2) of an even-length slice") };
            let v = self.lower_expr(val)?;
            let (name, annot) = self.extract_type_annotation(e)?;
            let v = match &annot {
                Some(ty) => self.emit_type_assert(v, ty)?,
                None => v,
            };
            self.env.insert(name.clone(), v);
            let ty = annot.clone().unwrap_or(Type::Any);
            vars.push(LoopVar { name, annot, ty, entry_val: v });
        }
        self.open_loop(vars)?;
        let result = self.lower_block(body);
        self.scope.loops.pop();
        self.env = saved_env;
        let result = result?;
        if self.builder.current_is_terminated() {
            bail!("loop: every tail position recurs, so the loop never exits");
        }
        Ok(result)
    }

    fn emit_nil(&mut self) -> Result<SsaId> {
        self.emit_constant(Type::list(Type::Bottom), Constant::Nil)
    }

    /// `()` — the empty LIST, not nil. Phase 2 separates them
    /// (partial-operations-and-optional-types.md §3.2): `(if '() 1 2)` is now
    /// `1` and `(= '() nil)` is now false, both intended.
    fn emit_empty_list(&mut self) -> Result<SsaId> {
        self.emit_constant(Type::list(Type::Bottom), Constant::EmptyList)
    }

    /// An `(Atom T)` annotation on an atom this function creates types the
    /// cell itself: the `atom` instruction's declared dest becomes `Atom<T>`
    /// and the annotated value IS that instruction's value, so every use of
    /// the atom in this function, before or after the annotation, sees a
    /// typed cell. Answers false for an atom the function was handed.
    fn type_atom_creation(&mut self, value: SsaId, ty: &Type) -> Result<bool> {
        let Type::Atom(elem) = ty else { return Ok(false) };
        if **elem == Type::Any {
            return Ok(false);
        }
        for bb in self.builder.blocks_mut() {
            for instr in bb.instructions.iter_mut() {
                if let Instruction::PrimOp { dest, op: Operator::AtomNew, .. } = instr {
                    if dest.id != value {
                        continue;
                    }
                    match &dest.ty.ty {
                        Type::Atom(declared) if **declared != Type::Any && declared != elem =>
                            bail!("atom: this cell is annotated both (Atom {declared}) and (Atom {elem})"),
                        _ => dest.ty.ty = ty.clone(),
                    }
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn emit_type_assert(&mut self, value: SsaId, ty: &Type) -> Result<SsaId> {
        if self.type_atom_creation(value, ty)? {
            return Ok(value);
        }
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, ty.clone());
        let dest_id = dest.id;
        let bb = self.current_block()?;

        bb.emit(Instruction::TypeAssert {dest, value, expected_type: ty.clone() });
        Ok(dest_id)
    }

    /// Emit a branch-head `Narrow` def for `scrutinee` (if `emit_if` found a
    /// narrowable one) and rebind it in the env; returns what `restore_binding`
    /// needs to undo it after the branch body. The build-time dest type is the
    /// narrow of the CURRENT static type (usually a no-op on `Any`) — inference
    /// recomputes it per specialized clone, which is where the win lives.
    fn bind_narrowed(&mut self, scrutinee: &Option<String>, value: SsaId, truthy: bool)
        -> Result<Option<(String, SsaId)>>
    {
        let Some(name) = scrutinee else { return Ok(None) };
        let vty = self.get_ssa_type(value)?.ty;
        let ty = if truthy { vty.narrow_truthy() } else { vty.narrow_falsy() };
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, ty);
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Narrow { dest, value, truthy });
        let old = self.env.insert(name.clone(), dest_id)
            .expect("bind_narrowed: scrutinee was checked to be a local binding");
        Ok(Some((name.clone(), old)))
    }

    fn restore_binding(&mut self, saved: Option<(String, SsaId)>) {
        if let Some((name, old)) = saved {
            self.env.insert(name, old);
        }
    }

    fn lower_sequence(&mut self, exprs:&[SExpr]) -> Result<Vec<SsaId>> {
        if exprs.is_empty() {
            return    Ok(vec![self.emit_nil()?]); 
        }
        exprs
            .iter()
            .map(|e| self.lower_expr(e))
            .collect()
    }
    
    /// The SSA a `Branch` tests: a native Bool as is, anything else through
    /// `Operator::Truthy` so the (possibly boxed, owned) condition has an
    /// instruction use and is released after the test, not never.
    fn branch_condition(&mut self, cond: SsaId) -> Result<SsaId> {
        let tr = self.get_ssa_type(cond)?;
        if tr.ty == Type::Bool && tr.rep == Rep::Native {
            return Ok(cond);
        }
        let ret = Operator::Truthy.result_type_rep(&[Type::Any]);
        self.lower_primop(Operator::Truthy, vec![cond], &ret)
    }

    fn literal_truthiness(e: &SExpr) -> Option<bool> {
        match e {
            SExpr::Bool(b) => Some(*b),
            SExpr::Int(_) | SExpr::Float(_) | SExpr::Char(_) | SExpr::String(_) | SExpr::Keyword(..) => Some(true),
            e if is_nil(e) => Some(false),
            _ => None,
        }
    }

    /// An arm that `recur`s ends in its jump to the loop header, so it is not
    /// a predecessor of the merge block and contributes nothing to its phi.
    /// When both arms did, the `if` has no value: the current block stays
    /// terminated and the placeholder is returned, so a use of it is caught
    /// exactly as a use after a bare `recur` is.
    fn emit_if(&mut self, pred: &SExpr, truthy_exprs: &SExpr, falsy_exprs: &SExpr) -> Result<SsaId> {
        if let Some(truthy) = Self::literal_truthiness(pred) {
            return self.lower_expr(if truthy { truthy_exprs } else { falsy_exprs });
        }
        let cond_val = self.lower_expr(pred)?;

        // Occurrence narrowing (SP1): a bare-symbol scrutinee bound to a LOCAL
        // gets a `Narrow` def at each branch head, and the branch body's uses
        // resolve to the narrowed SSA through the env — no IR rewriting. This
        // also covers `if-let`, which macro-expands to (let [s e] (if s …)).
        // Globals are skipped: each use loads them fresh via LoadGlobal.
        let scrutinee = match pred {
            SExpr::Symbol(ns, name)
                if self.namespaces.is_current(ns) && self.env.contains_key(name) =>
                    Some(name.clone()),
            _ => None,
        };

        //define Basic Blocks for the branch
        let truthy_bb = self.builder.fresh_bloc();
        let falsy_bb = self.builder.fresh_bloc();
        let merge_bb = self.builder.fresh_bloc();

        let test = self.branch_condition(cond_val)?;
        let entry_bb = self.current_block()?;
        entry_bb.terminate(Terminator::Branch { condition: test, truthy_block: truthy_bb, falsy_block: falsy_bb });

        let mut incoming = Vec::with_capacity(2);
        let mut last_val = None;
        for (bb, arm, truthy) in [(truthy_bb, truthy_exprs, true), (falsy_bb, falsy_exprs, false)] {
            self.builder.switch_block(bb);
            let saved = self.bind_narrowed(&scrutinee, cond_val, truthy)?;
            let val = self.lower_expr(arm)?;
            self.restore_binding(saved);
            if !self.builder.current_is_terminated() {
                self.current_block()?.terminate(Terminator::Jump { target: merge_bb });
                incoming.push((val, self.builder.current_block_id()));
            }
            last_val = Some(val);
        }
        if incoming.is_empty() {
            return Ok(last_val.expect("two arms were lowered"));
        }

        // merge with Phi node — compute type from incoming values
        self.builder.switch_block(merge_bb);
        let arm_types = incoming.iter()
            .map(|(v, _)| self.get_ssa_type(*v).map(|tr| tr.ty))
            .collect::<Result<Vec<Type>>>()?;
        // Types join; the rep stays canonical. A phi over two `Int^boxed` arms
        // is therefore built as native Int and re-boxed by
        // `normalize_phi_inputs` — redundant but correct, and inference
        // overwrites this dest's rep anyway (`Instruction::dest_rep` has no
        // Phi arm). Revisit if phi-of-boxed shows up in a profile.
        let phi_type = Type::join_all(arm_types.iter());
        let result = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, phi_type);
        let result_id = result.id;
        let merge_block = self.current_block()?;
        merge_block.emit(Instruction::Phi { dest: result, incoming });

        Ok(result_id)
    }


    fn lookup_method_id(&self, ns: &str, name: &str) -> Result<MethodId> {
        match self.resolve_callee(ns, name) {
            Some(Callee::ProtocolMethod(m_id)) => Ok(m_id),
            _ => {
                let ns = if ns.is_empty() { self.namespaces.current_name.as_str() } else { ns };
                Err(anyhow!("first: {ns}/{name} is missing from the method table"))
            }
        }
    }

    /// `(first xs d)` ≡ `(if (empty? s) d (first s))` where `s` is `(seq xs)`,
    /// built directly on SSA values so it needs no gensym and no `let`.
    ///
    /// Both halves go through the method table, so a user `Seqable`/`Seq`
    /// impl serves them exactly as it serves the bare arity — which is the
    /// whole reason this is desugared rather than given a dispatch row of its
    /// own (`Operator::defaulted_arity`).
    ///
    /// `d` is lowered by the caller, in the entry block: a call evaluates all
    /// its arguments, and Clojure's `(nth coll i not-found)` is no different.
    ///
    /// The test is `empty?`, NOT the truthiness of `(seq xs)`: `seq` is TOTAL,
    /// so its result is always truthy and branching on it would take the
    /// then-arm for an empty collection and trap in `first` — the exact
    /// behaviour this arity exists to avoid.
    ///
    /// With that test, this reads as its own proof: `(first s)` runs only on
    /// the non-empty arm, so it can never be the call that traps.
    fn emit_first_with_default(&mut self, ns: &str, coll: SsaId, default: SsaId)
        -> Result<SsaId> {
        let coll_ty = self.get_ssa_type(coll)?.ty;
        let m_id = self.lookup_method_id(ns, "seq")?;
        let seq_val = self.lower_method_call(m_id, vec![coll], &[coll_ty])?;

        let truthy_bb = self.builder.fresh_bloc();
        let falsy_bb = self.builder.fresh_bloc();
        let merge_bb = self.builder.fresh_bloc();

        let seq_ty0 = self.get_ssa_type(seq_val)?.ty;
        let m_id = self.lookup_method_id(ns, "empty?")?;
        let is_empty = self.lower_method_call(m_id, vec![seq_val], &[seq_ty0])?;

        // Branches are ordered (empty → default, else → first), so the
        // TRUTHY arm is the default and the FALSY arm does the read.
        let test = self.branch_condition(is_empty)?;
        let entry_bb = self.current_block()?;
        entry_bb.terminate(Terminator::Branch {
            condition: test, truthy_block: falsy_bb, falsy_block: truthy_bb });

        self.builder.switch_block(truthy_bb);
        let seq_ty = self.get_ssa_type(seq_val)?.ty;
        let m_id = self.lookup_method_id(ns, "first")?;
        let t_val = self.lower_method_call(m_id, vec![seq_val], &[seq_ty])?;

        self.current_block()?.terminate(Terminator::Jump { target: merge_bb });
        let t_end_block = self.builder.current_block;

        self.builder.switch_block(falsy_bb);
        self.current_block()?.terminate(Terminator::Jump { target: merge_bb });
        let f_end_block = self.builder.current_block;

        self.builder.switch_block(merge_bb);
        let phi_type = self.get_ssa_type(t_val)?.ty
            .join(&self.get_ssa_type(default)?.ty);
        let result = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, phi_type);
        let result_id = result.id;
        self.current_block()?.emit(Instruction::Phi { dest: result, incoming: vec![
            (t_val, t_end_block),
            (default, f_end_block),
        ] });
        Ok(result_id)
    }

    fn free_var_collector(&self, expr: &SExpr, bound: &HashSet<String>, free: &mut HashSet<String>) {
        match expr {
            SExpr::Symbol(ns, name) if self.namespaces.is_current(ns)
                    &&  !bound.contains(name) => {
                // it's a free variable if either the namespace is current (or empty)
                // and the symbol name is not already bound 
                free.insert(name.to_string());               
            }
            SExpr::List(exprs)  => {
                match &exprs[..] {
                    [head, SExpr::Vector(params), body @ ..] if is_fn(head) => {
                        let mut new_bound = bound.clone();
                        for param in params {
                            if let SExpr::Symbol(_, p) = param {
                                new_bound.insert(p.clone());
                            }
                        }
                        for body_expr in body {
                            self.free_var_collector(body_expr, &new_bound, free);
                        }
                    },
                    [head, SExpr::Vector(bindings), body @ ..] if is_let(head) => {
                        let mut new_bound = bound.clone();
                        for pair in bindings.chunks(2) {
                            if let [target, val_expr] = pair {
                                self.free_var_collector(val_expr, &new_bound, free); // value expr sees outer bound + bindings defined before itself
                                if let Some(name) = Self::binding_name(target) {
                                    new_bound.insert(name.to_string()); // `name` is visible for further val_expr in further bindings
                                }
                            }
                        }
                        for body_expr in body {
                            self.free_var_collector(body_expr, &new_bound, free);
                        }
                    },
                    [head, SExpr::Symbol(_, _name), val] if is_def(head) => {
                        // skip the binding name; only walk the value
                        self.free_var_collector(val, bound, free);
                    }
                    [head, SExpr::Vector(_), _] if is_defmacro(head) => {
                        // macro body is data at this stage — skip entirely (or walk if needed)
                    }
                    [head, pred, then_, else_] if is_if(head) => {
                        self.free_var_collector(pred, bound, free);
                        self.free_var_collector(then_, bound, free);
                        self.free_var_collector(else_, bound, free);
                    }

                    [head, exprs @ ..] if is_do(head) => {
                        for e in exprs { self.free_var_collector(e, bound, free); }
                    }
                    // match introduces per-arm bindings: each variant arm's
                    // field binds are bound within THAT arm's body only. The
                    // pattern head (a type name) is not an expression.
                    // Same shadow rule as lowering: a claimed `match` name
                    // means this is an ordinary call (default walk below).
                    [head, scrut, arm_forms @ ..] if is_match(head)
                        && !bound.contains(crate::ir::special_forms::MATCH)
                        && !self.namespaces.current().is_some_and(|n|
                            n.defs.contains_key(crate::ir::special_forms::MATCH)
                            || n.referred_syms.contains_key(crate::ir::special_forms::MATCH)) => {
                        self.free_var_collector(scrut, bound, free);
                        for arm in arm_forms {
                            if let SExpr::List(items) = arm {
                                match items.as_slice() {
                                    [SExpr::Symbol(_, u), body] if u == "_" =>
                                        self.free_var_collector(body, bound, free),
                                    [SExpr::Symbol(_, _), SExpr::Vector(binds), body] => {
                                        let mut new_bound = bound.clone();
                                        for b in binds {
                                            if let SExpr::Symbol(_, n) = b {
                                                new_bound.insert(n.clone());
                                            }
                                        }
                                        self.free_var_collector(body, &new_bound, free);
                                    }
                                    _ => {
                                        for e in items {
                                            self.free_var_collector(e, bound, free);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        for e in exprs {
                            self.free_var_collector(e, bound, free);
                        }
                    }
                }
            },
            SExpr::Vector(exprs) | SExpr::Set(exprs) => {
                for e in exprs {
                    self.free_var_collector(e, bound, free);
                }
            }
            SExpr::Map(pairs) => {
                for (k, v) in pairs {
                    self.free_var_collector(k, bound, free);
                    self.free_var_collector(v, bound, free);
                }
            }
            _ => {}
        }
    }
  

    fn collect_free_vars(&self, body: &[SExpr], bound_params: &HashSet<String>) -> HashSet<String> {
        let mut free_vars = HashSet::new();
  
        for body_expr in body {
            self.free_var_collector(body_expr, bound_params, &mut free_vars);
        }
  
        free_vars
    }
    
    /// `self_sym` names the global a `(def name (fn …))` binds this lambda to;
    /// a direct call to it in tail position becomes a `recur`.
    fn emit_lambda(&mut self, self_sym: Option<SymbolId>, params: &[SExpr], body: &[SExpr]) -> Result<SsaId> {
        let lambda = self.lower_lambda(self_sym, params, body)?;
        self.emit_closure(lambda)
    }

    fn emit_closure(&mut self, lambda: LoweredLambda) -> Result<SsaId> {
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, lambda.func_type.clone());
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::MakeClosure { dest, func: lambda.fun_id, captures: lambda.captures });

        self.compilation_state.add_ssa_info(dest_id, lambda.func_type, Some(lambda.fun_id));
        Ok(dest_id)
    }

    /// Lower a `fn` to its function, without the closure that would hold it.
    fn lower_lambda(&mut self, self_sym: Option<SymbolId>, params: &[SExpr], body: &[SExpr]) -> Result<LoweredLambda> {
        // Variadic form `[x & xs]`: strip the `&`, remember the shape. The
        // compiled function's LAST param IS the rest-list; packing happens at
        // call boundaries (emit_call for known callees, the runtime vararg
        // table for indirect calls) so the body never sees raw extra args.
        let amp_positions: Vec<usize> = params.iter().enumerate()
            .filter(|(_, p)| matches!(p, SExpr::Symbol(_, s) if s == "&"))
            .map(|(i, _)| i)
            .collect();
        let (params, variadic): (Vec<SExpr>, bool) = match amp_positions.as_slice() {
            [] => (params.to_vec(), false),
            [i] if params.len() >= 2 && *i == params.len() - 2 => {
                let mut fixed: Vec<SExpr> = params[..*i].to_vec();
                fixed.push(params[*i + 1].clone());
                (fixed, true)
            }
            _ => bail!("fn params: `&` must appear exactly once, directly before the final rest parameter"),
        };
        let params = &params[..];

        // need to store current state, as new function needs fresh env and builder
        let old_builder = std::mem::replace(&mut self.builder, FunctionIrBuilder::new());
        self.lambda_depth += 1;
        let old_env = std::mem::replace(&mut self.env, HashMap::new());
        let old_scope = std::mem::take(&mut self.scope);

        let fun_id = FunctionId(self.compilation_state.next_function_id);
        self.compilation_state.next_function_id += 1;

        let param_names: HashSet<String> = params.iter().filter_map(|p| match p {
             SExpr::Symbol(_, sym) => Some(sym.clone()),
             _ => None
         })
         .collect();
        // recursively traverse body, keeping track of declared params to find free variables
        // i.e. variables used that are not a parameter
        let free_variables = self.collect_free_vars(body, &param_names);

        // only collect free_variables that were in local env of previous outer scope (parent functions params)
        let captured_free_variables:Vec<String> = free_variables
             .iter()
             .filter(|v| old_env.get(*v).is_some())
             .cloned()
             .collect();

        // Populate env with LoadCapture SSAs for captured vars.
        // A capture is (Any, Boxed): unknown type, boxed representation.
        for (i, var_name) in captured_free_variables.iter().enumerate() {
            let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
            let dest_id = dest.id;
            let bb = self.current_block()?;
            bb.emit(Instruction::LoadCapture { dest, index: i as u32 });
            self.compilation_state.capture_names.insert(dest_id, var_name.clone());
            self.env.insert(var_name.clone(), dest_id);
        }
        let last = params.len().saturating_sub(1);
        let typed_params: Vec<TypedValue> = params.iter().enumerate().map(|(i, p)| {
            let (sym, ty) = self.extract_type_annotation(p)?;
            // The rest param always holds a packed list — default its type
            // honestly instead of Any (an annotation may refine the elems).
            let default = if variadic && i == last { Type::list_of_any() } else { Type::Any };
            let param_type = ty.unwrap_or(default);
            let id = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, param_type);
                self.env.insert(sym, id.id);
            Ok(id)
         }).collect::<Result<_>>()?;
         self.scope.params = typed_params.clone();

         let mut result = self.lower_fn_body(self_sym, params, &typed_params, variadic, body)?;
         let result_type = self.get_ssa_type(result)?;

         // Originals always return BoxedLispVal (ptr ABI) so they can be called
         // indirectly via function pointers. Specialized clones will have their
         // return types refined by type inference. Native scalars get boxed here.
         if let CoerceAction::Box = coerce(&result_type, &TypeRep::boxed(Type::Any))?
         {
             result = self.emit_box(result)?;
         }
         let return_type = Type::Any;

         let bb = self.current_block()?;
         bb.terminate(Terminator::Return { value: result });

         // swap builder and env back
         let mut lambda_builder = std::mem::replace(&mut self.builder, old_builder);
        self.lambda_depth -= 1;
         self.env = old_env;
         self.scope = old_scope;

         // now lambda_builder can be consumed (with it's blocks etc.) to finish function definition
         // Lambda return type is inferred (Int, Bool, BoxedLispVal, etc.)
         // RPO-order the LAMBDA's blocks (mirrors the toplevel path). This used
         // to run on `self.builder` — the just-restored OUTER builder — whose
         // RPO drops not-yet-reachable blocks; with a lambda inside an if's
         // then-branch, the merge block isn't jump-targeted yet and vanished,
         // crashing emit_if with "current_block not found" (bug #15).
         lambda_builder.re_arrange_blocks();
        let mut func = lambda_builder.finish(
             fun_id,
             format!("lambda_{}", fun_id.0),  // Auto-generated name
             typed_params.clone(),
             return_type.clone(),
             false,
         );
         func.variadic = variadic;
         self.compilation_state.add_function(func);

         // we only want to capture those free_vars that are present in current env
         let captured_env = captured_free_variables
             .iter()
             .filter_map(|v| self.env.get(v).copied())
             .collect();

         // Build proper function type for the closure
         let func_type = Type::Function {
             params: typed_params.iter().map(|p| p.ty.ty.clone()).collect(),
             return_type: Box::new(return_type)
         };

         Ok(LoweredLambda { fun_id, func_type, captures: captured_env })
    }

    /// Lower a fn body, as a loop when some tail position recurs — explicitly
    /// or by a direct self-call. The params flow into header phis and the
    /// body reads those, so a recurring arm is a jump to the header instead
    /// of a call; there is nothing after the jump for a release to land on.
    ///
    /// A body EVERY tail position of which recurs never returns: with a
    /// self-call it stays a call, as it always was (an exitless loop has no
    /// value to return); with an explicit `recur` it is an error.
    fn lower_fn_body(&mut self, self_sym: Option<SymbolId>, params: &[SExpr], typed_params: &[TypedValue],
                     variadic: bool, body: &[SExpr]) -> Result<SsaId> {
        let names = params.iter()
            .map(|p| self.extract_type_annotation(p))
            .collect::<Result<Vec<_>>>()?;
        // The interned name is `ns/name`; the body spells it bare. A param
        // of the fn's own name shadows it throughout the body.
        let self_name = self_sym
            .and_then(|s| self.namespaces.symbol_name(s))
            .map(|q| q.rsplit_once('/').map_or(q, |(_, n)| n))
            .filter(|n| !names.iter().any(|(p, _)| p == n))
            .map(str::to_string);
        let Some((last, init)) = body.split_last() else { return self.lower_block(body) };
        let (last, scan) = self.recur_tail_self_calls(last, self_name.as_deref(), params.len());
        if scan.explicit_recur && variadic {
            bail!("recur: not supported in a variadic fn yet");
        }
        if scan.explicit_recur && scan.all {
            bail!("recur: every tail position of the fn recurs, so it never returns");
        }
        if !scan.any || scan.all || variadic {
            return self.lower_block(body);
        }

        let vars = names.into_iter().zip(typed_params)
            .map(|((name, annot), tv)| LoopVar { name, annot, ty: tv.ty.ty.clone(), entry_val: tv.id })
            .collect();
        self.open_loop(vars)?;
        let body: Vec<SExpr> = init.iter().cloned().chain(std::iter::once(last)).collect();
        let result = self.lower_block(&body);
        self.scope.loops.pop();
        result
    }

    /// Rewrite the tail-position self-calls of `e` — a direct call to
    /// `self_name` with the fn's arity — into `(recur …)`, and report what
    /// the tail positions hold. Lexical: a `let` rebinding the name shadows
    /// it for that body; nested `fn` and `loop` forms are not entered. The
    /// namespace of a self-call must be the current one, so `other/f` inside
    /// `f` is left alone.
    fn recur_tail_self_calls(&self, e: &SExpr, self_name: Option<&str>, arity: usize) -> (SExpr, TailScan) {
        let SExpr::List(items) = e else { return (e.clone(), TailScan::default()) };
        let rewrite = |e| self.recur_tail_self_calls(e, self_name, arity);
        let rewrite_last = |h: &SExpr, mid: &[SExpr], body: &[SExpr], self_name| {
            let Some((last, rest)) = body.split_last() else { return (e.clone(), TailScan::default()) };
            let (last, scan) = self.recur_tail_self_calls(last, self_name, arity);
            let items = std::iter::once(h).chain(mid).chain(rest).cloned().chain(std::iter::once(last)).collect();
            (SExpr::List(items), scan)
        };
        match items.as_slice() {
            [h, pred, t, f] if is_if(h) => match Self::literal_truthiness(pred) {
                Some(true) => rewrite(t),
                Some(false) => rewrite(f),
                None => {
                    let ((t, ts), (f, fs)) = (rewrite(t), rewrite(f));
                    let scan = TailScan { any: ts.any || fs.any, all: ts.all && fs.all,
                                          explicit_recur: ts.explicit_recur || fs.explicit_recur };
                    (SExpr::List(vec![h.clone(), pred.clone(), t, f]), scan)
                }
            },
            [h, bindings @ SExpr::Vector(binds), body @ ..] if is_let(h) => {
                let shadowed = binds.chunks(2)
                    .any(|pair| pair.first().and_then(Self::binding_name) == self_name);
                rewrite_last(h, std::slice::from_ref(bindings), body, if shadowed { None } else { self_name })
            }
            [h, body @ ..] if is_do(h) => rewrite_last(h, &[], body, self_name),
            [h, ..] if is_recur(h) => (e.clone(), TailScan { any: true, all: true, explicit_recur: true }),
            [SExpr::Symbol(ns, n), args @ ..]
                if Some(n.as_str()) == self_name && args.len() == arity && self.namespaces.is_current(ns) =>
            {
                let recur = SExpr::Symbol(String::new(), crate::ir::special_forms::RECUR.to_string());
                let items = std::iter::once(recur).chain(args.iter().cloned()).collect();
                (SExpr::List(items), TailScan { any: true, all: true, explicit_recur: false })
            }
            _ => (e.clone(), TailScan::default()),
        }
    }

    /// The name a `let`/`loop`/`fn` binding form binds: `x` or `(@ x T)`.
    fn binding_name(e: &SExpr) -> Option<&str> {
        match e {
            SExpr::Symbol(_, s) => Some(s),
            SExpr::List(xs) => match xs.as_slice() {
                [op, SExpr::Symbol(_, s), _] if is_at_op(op) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }

    fn emit_method_call(&mut self, ns:&str, m_id: MethodId, args: Vec<SsaId>) -> Result<SsaId> {
        let me = self.namespaces.method_entry(m_id).expect("just resolved by caller");
        let nary_arith = args.len() > 2 && me.intrinsic_core
            .is_some_and(|op| matches!(op, Operator::Add | Operator::Sub | Operator::Mul | Operator::Div
                | Operator::BitAnd | Operator::BitOr | Operator::BitXor));
        let first_with_default = args.len() == 2 && me.seeded_operator() == Some(Operator::First);

        if nary_arith {
            let mut acc = args[0];
            for next in &args[1..] {
                let pair_types = vec![self.get_ssa_type(acc)?.ty, self.get_ssa_type(*next)?.ty];
                acc = self.lower_method_call(m_id, vec![acc, *next], &pair_types)?;
            }
            return Ok(acc);
        }

        if first_with_default {
            return self.emit_first_with_default(ns, args[0], args[1]);
        }

        // `(nth coll i default)` is the operator itself, whatever rows the
        // two-argument method has gained: its runtime walks a seq record.
        if args.len() == 3 && me.seeded_operator() == Some(Operator::Nth) {
            let arg_types = args.iter()
                .map(|id| self.get_ssa_type(*id).map(|tr| tr.ty))
                .collect::<Result<Vec<Type>>>()?;
            return self.lower_primop(Operator::Nth, args, &Operator::Nth.result_type_rep(&arg_types));
        }

        let arg_types = args.iter()
            .map(|id| self.get_ssa_type(*id).map(|tr| tr.ty))
            .collect::<Result<Vec<Type>>>()?;
        self.lower_method_call(m_id, args, &arg_types)
    }

    fn lower_method_call(&mut self, m_id: MethodId, args: Vec<SsaId>, arg_types: &[Type]) -> Result<SsaId> { 
        let (op, seed_type) = {
            let me = self.namespaces.method_entry(m_id).expect("just resolved by caller");
            let op = me.operator().or_else(|| me.shortcut_for(arg_types));
            let seed = match me.resolve(arg_types) {
                Resolution::One(mi) => {
                    let tr = mi.result_type_rep(&arg_types);
                    TypeRep { ty: tr.ty.sanitize_abstract(), rep: tr.rep} 
                },
                _ => TypeRep::of(me.sig.return_type.sanitize_abstract())
            };
            (op, seed)
        };

        match op {
            Some(op) => self.lower_primop(op, args, &op.result_type_rep(arg_types)),
            None => {
                let dest = self.builder.fresh_ssa_with_rep(&mut self.compilation_state.next_ssa_id, seed_type);
                let dest_id = dest.id; 
                let bb = self.current_block()?;
                bb.emit(Instruction::MethodCall { dest, method: m_id, args });
                Ok(dest_id)
            }
        }
    }

    fn emit_native_call(&mut self, sym_id: SymbolId, args: Vec<SsaId>) -> Result<SsaId> {
        let nat_sig = self.compilation_state
            .native_functions
            .get(&sym_id)
            .ok_or_else(|| anyhow!("Cannot find native_function for symbol_id: {sym_id}"))?;
        if nat_sig.params.len() != args.len() {
            bail!("{} takes {} argument(s), got {}", nat_sig.name, nat_sig.params.len(), args.len())
        }

        let dest = self.builder.fresh_ssa_with_rep(&mut self.compilation_state.next_ssa_id,  
                nat_sig.return_type.type_rep());
        let dest_id = dest.id; 
        let bb = self.current_block()?;
        bb.emit(Instruction::NativeCall { dest, func: sym_id, args });
        Ok(dest_id)
    }

    fn emit_call(&mut self, args: &[SExpr]) -> Result<SsaId> {
        if args.is_empty() {
            bail!("Empty list in call position");
        }

        let fun = &args[0];
        let args = &args[1..];

        let arg_vals = args.iter()
                .map(|a| self.lower_expr(a))
                .collect::<Result<Vec<_>>>()?;

        if let SExpr::Symbol(ns, sym ) = fun {
            if !self.env.contains_key(sym) {
                match self.resolve_callee(ns, sym) {
                    Some(Callee::NativeFunction(sym_id)) => return self.emit_native_call(sym_id, arg_vals),
                    Some(Callee::ProtocolMethod(m_id)) => return self.emit_method_call(ns, m_id, arg_vals),
                    None => {},
                }
            }
        }

        self.emit_dynamic_call(fun, arg_vals)

    }

    fn emit_dynamic_call(&mut self, fun: &SExpr, args: Vec<SsaId>) -> Result<SsaId> {

        // `def-arities`: a direct call of a global with an arity table goes
        // to the function registered for this argument count.
        if let SExpr::Symbol(ns, sym) = fun {
            if !self.env.contains_key(sym) && !is_special_form(sym) && !self.compilation_state.arity_aliases.is_empty() {
                let alias = self.resolve_symbol(ns, sym).ok()
                    .and_then(|sid| self.compilation_state.arity_aliases.get(&sid))
                    .and_then(|table| table.iter().find(|(n, _, _)| *n == args.len()))
                    .map(|(_, a_ns, a_name)| SExpr::Symbol(a_ns.clone(), a_name.clone()));
                if let Some(alias) = alias {
                    return self.emit_dynamic_call(&alias, args);
                }
            }
        }

        let func_val = self.lower_expr(fun)?;
        let func_type = self.get_ssa_type(func_val)?;

        // Extract return type from function signature
        let return_type = match &func_type.ty {
            Type::Function { return_type, .. } => return_type.as_ref().clone(),
            _ => Type::Any,
        };

        // Variadic callee with a known identity: pack rest args into one list
        // AT BUILD TIME, so inference sees the packed shape (and can
        // specialize the rest-list's element type). Unknown identities pack
        // at runtime via the DispatchCache vararg table.
        let mut arg_vals = args;
        // Identity: the SSA info (same-line lambdas), or the global binding —
        // a cross-line `(f …)`'s LoadGlobal dest only gains its function_id
        // during inference, but the binding has it at build time already.
        let callee_fid = self.compilation_state.lookup_ssa_info(&func_val)
            .and_then(|i| i.function_id)
            .or_else(|| match fun {
                SExpr::Symbol(ns, sym) if !self.late_bound && !self.env.contains_key(sym) => {
                    self.resolve_symbol(ns, sym).ok()
                        .and_then(|sid| self.compilation_state.lookup_global_binding(&sid))
                        .and_then(|b| b.function_id)
                }
                _ => None,
            });
        let fixed_arity = callee_fid
            .and_then(|fid| self.compilation_state.functions.get(&fid))
            .filter(|f| !f.variadic)
            .map(|f| (f.params.len(), f.name.clone()));
        if let Some((arity, fn_name)) = fixed_arity {
            if arg_vals.len() != arity {
                let name = match fun {
                    SExpr::Symbol(_, sym) => sym.clone(),
                    _ => fn_name,
                };
                bail!("{name} takes {arity} argument(s), got {}", arg_vals.len());
            }
        }
        let callee_shape = callee_fid
            .and_then(|fid| self.compilation_state.functions.get(&fid))
            .filter(|f| f.variadic)
            .map(|f| (f.params.len().saturating_sub(1), f.name.clone()));
        let packed = callee_shape.is_some();
        if let Some((fixed, callee_name)) = callee_shape {
            if arg_vals.len() < fixed {
                bail!("{callee_name} takes at least {fixed} argument(s), got {}", arg_vals.len());
            }
            let rest_elems: Vec<SsaId> = arg_vals.split_off(fixed);
            let rest = if rest_elems.is_empty() {
                // `()`, not nil. Clojure binds nil for an empty `& xs`, but
                // that was only expressible here because `Nil` used to be a
                // subtype of every list; phase 2 made them disjoint, so nil
                // in a `List<Any>` rest param is now a type ERROR. `()` gives
                // the same answers to everything that reads it — `(count ())`
                // is 0, `(cons x ())` is `(x)`, `(seq ())` is nil — and it
                // makes the declared param type true.
                self.emit_empty_list()?
            } else {
                let elem_ty = Type::join_all(
                    rest_elems.iter()
                        .map(|id| self.get_ssa_type(*id).map(|tr| tr.ty))
                        .collect::<Result<Vec<Type>>>()?
                        .iter());
                let rest_dest = self.builder.fresh_ssa(
                    &mut self.compilation_state.next_ssa_id, Type::list(elem_ty));
                let rest_id = rest_dest.id;
                let bb = self.current_block()?;
                bb.emit(Instruction::MakeList { dest: rest_dest, elements: rest_elems });
                rest_id
            };
            arg_vals.push(rest);
        }

        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, return_type);
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Call { dest, func: func_val, args: arg_vals, packed });

        Ok(dest_id)
    }

    fn resolve_callee(&self, ns: &str, sym:&str) -> Option<Callee> {
        let ns = if ns.is_empty() { self.namespaces.current_name.as_str() } else { ns };
        let sym_id = self.namespaces.resolve_fqs(ns, sym)?;
        if self.compilation_state.native_functions.contains_key(&sym_id) {
            Some(Callee::NativeFunction(sym_id))
        } else {
            self.namespaces.method_entry(sym_id).map(|_| Callee::ProtocolMethod(sym_id))
        }
    }
    
    fn lower_primop(&mut self, prim_op: Operator, arg_vals: Vec<SsaId>, result_type: &TypeRep) -> Result<SsaId> {

        let dest = self.builder.fresh_ssa_with_rep(&mut self.compilation_state.next_ssa_id, result_type.clone());
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::PrimOp { dest: dest, op: prim_op, args: arg_vals});

        Ok(dest_id)
    }
    
    fn get_ssa_type(&self, val_id: SsaId) -> Result<TypeRep> {
        // first check current function's params
        for param in &self.scope.params {
            if param.id == val_id {
                return Ok(param.ty.clone());
            }
        }

        // search through all blocks in current function
        for bb in &self.builder.blocks {
            for instr in &bb.instructions {
                if let Some(dest) = instr.dest() {
                    if dest.id == val_id {
                        return Ok(dest.ty.clone())
                    }
                }
            }
        }

        // If not found, it might be a forward reference or parameter
        // For now, return Any (type inference will fix it later)
        Ok(TypeRep::boxed(Type::Any))
    }
    
    fn emit_box(&mut self, value: SsaId) -> Result<SsaId> {
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, Type::Any);
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Box{dest, value});
        Ok(dest_id)
    }
    

    fn emit_unbox(&mut self, value: SsaId, expected_type: Type) -> Result<SsaId> {
        let dest = self.builder.fresh_ssa(&mut self.compilation_state.next_ssa_id, expected_type.clone());
        let dest_id = dest.id;
        let bb = self.current_block()?;
        bb.emit(Instruction::Unbox {dest, value, expected_type});
        Ok(dest_id)
    }
    
}


enum Callee { NativeFunction(SymbolId), ProtocolMethod(MethodId) }
  

/// The arity of the wrapper a primop gets when referenced as a first-class
/// value. `None` for operators with no fixed arity (`list`, `str`, `concat`,
/// `vec`, `hash-map`, `hash-set`, `nano-time`) and for the two that are
/// compile-time forms (`require`, `native-decls`).
fn eta_arity(op: Operator) -> Option<usize> {
    use Operator::*;
    match op {
        Require | NativeDecls => None,
        _ => Some(op.required_arg_types().len()).filter(|n| *n > 0),
    }
}

/// Build a binary wrapper function for `op`. The caller caches the returned
/// FunctionId on the method entry's `fallback` slot — the single owner of
/// "the callable form of this operator" — so this runs once per operator.
/// Wrapper shape:
///   fn primop_<op>(x: Any, y: Any) -> BoxedLispVal {
///     bb0:
///       %r = PrimOp(op, [%x, %y])
///       %b = box %r                   ; only if %r's type needs boxing
///       return %b
///   }
/// Stays as an ORIGINAL (generic). When a monomorphizing caller resolves
/// `param_fn_ids` to this wrapper, the specialization machinery clones it
/// with concrete param types, and the PrimOp lowers to an inlinable instruction.
/// Get-or-create the arity-`n` all-Any wrapper for `op`, cached on the
/// compilation state. Used by BOTH callable-value eta-expansion (binary
/// primops referenced as values) and the dynamic-dispatch tier's
/// `MethodBody::Intrinsic` rows (SP1 c2), so the two paths can't drift.
pub(crate) fn intrinsic_wrapper(cs: &mut CompilationState, op: &Operator, arity: usize) -> FunctionId {
    if let Some(fid) = cs.intrinsic_wrappers.get(&(*op, arity as u8)) {
        return *fid;
    }
    let fid = create_primop_wrapper(cs, op, arity);
    // Callers reach the wrapper indirectly — as a closure value (the eta
    // path MakeClosures it) or through runtime_method_dispatch, whose call
    // ABI is (env, args…). Marking it a closure target here makes BOTH
    // paths' clones get the env-first LLVM signature; without it a dispatch
    // clone is declared env-less and the null env lands as its first real
    // argument (found as a segfault on the first true dynamic intrinsic).
    cs.closure_targets.insert(fid);
    cs.intrinsic_wrappers.insert((*op, arity as u8), fid);
    fid
}

/// Get-or-create the all-Any wrapper that makes a native callable as a VALUE
/// (`(map strlen xs)`). Same shape as [`intrinsic_wrapper`]: the params are
/// `Any` so the arg conversions go through the `Any` boundary `to_c` already
/// implements, and the native result is boxed for the uniform ptr ABI.
pub(crate) fn native_wrapper(cs: &mut CompilationState, sym_id: SymbolId) -> Result<FunctionId> {
    if let Some(fid) = cs.native_wrappers.get(&sym_id) {
        return Ok(*fid);
    }
    let nat = cs.native_functions.get(&sym_id)
        .ok_or_else(|| anyhow!("Cannot find native_function for symbol_id: {sym_id}"))?;
    let name = format!("native_{}", nat.name);
    let arity = nat.params.len();
    let return_rep = nat.return_type.type_rep();

    let fn_id = FunctionId(cs.next_function_id);
    cs.next_function_id += 1;

    let params: Vec<TypedValue> = (0..arity).map(|_| {
        let id = SsaId(cs.next_ssa_id); cs.next_ssa_id += 1;
        TypedValue::new(id, Type::Any)
    }).collect();
    let param_ids: Vec<SsaId> = params.iter().map(|p| p.id).collect();

    let call_dest_id = SsaId(cs.next_ssa_id); cs.next_ssa_id += 1;
    let call_dest = TypedValue::with_rep(call_dest_id, return_rep.clone());
    let mut instructions = vec![
        Instruction::NativeCall { dest: call_dest, func: sym_id, args: param_ids },
    ];

    let return_val = if return_rep.rep == Rep::Native {
        let box_id = SsaId(cs.next_ssa_id); cs.next_ssa_id += 1;
        let box_dest = TypedValue::new(box_id, return_rep.ty.clone());
        instructions.push(Instruction::Box { dest: box_dest, value: call_dest_id });
        box_id
    } else {
        call_dest_id
    };

    cs.add_function(Function {
        id: fn_id,
        name,
        params,
        return_type: Type::Any,
        blocks: vec![BasicBlock {
            id: BlockId(0),
            instructions,
            terminator: Terminator::Return { value: return_val },
            predecessors: Vec::new(),
        }],
        entry_block: BlockId(0),
        entry_point: false,
        lowered_ir: None,
        variadic: false,
    });
    cs.closure_targets.insert(fn_id);
    cs.native_wrappers.insert(sym_id, fn_id);
    Ok(fn_id)
}

fn create_primop_wrapper(namespace: &mut CompilationState, op: &Operator, arity: usize) -> FunctionId {
    let fn_id = FunctionId(namespace.next_function_id);
    namespace.next_function_id += 1;

    let params: Vec<TypedValue> = (0..arity).map(|_| {
        let id = SsaId(namespace.next_ssa_id); namespace.next_ssa_id += 1;
        TypedValue::new(id, Type::Any)
    }).collect();
    let param_ids: Vec<SsaId> = params.iter().map(|p| p.id).collect();

    let primop_result_ty = op.result_type_rep(&vec![Type::Any; arity]);
    let primop_dest_id = SsaId(namespace.next_ssa_id); namespace.next_ssa_id += 1;
    let primop_dest = TypedValue::with_rep(primop_dest_id, primop_result_ty.clone());

    let op = op.clone();
    let mut instructions = vec![
        Instruction::PrimOp { dest: primop_dest, op, args: param_ids },
    ];

    // Originals return BoxedLispVal (uniform ptr ABI) — box scalar results before return.
    let return_val = if primop_result_ty.rep == Rep::Native {
        let box_id = SsaId(namespace.next_ssa_id); namespace.next_ssa_id += 1;
        let box_dest = TypedValue::new(box_id, Type::Any);
        instructions.push(Instruction::Box { dest: box_dest, value: primop_dest_id });
        box_id
    } else {
        primop_dest_id
    };

    let bb = BasicBlock {
        id: BlockId(0),
        instructions,
        terminator: Terminator::Return { value: return_val },
        predecessors: Vec::new(),
    };

    let func = Function {
        id: fn_id,
        name: format!("primop_{:?}_{}", op, arity).to_lowercase(),
        params,
        return_type: Type::Any,
        blocks: vec![bb],
        entry_block: BlockId(0),
        entry_point: false,
        lowered_ir: None,
        variadic: false,
    };
    namespace.add_function(func);
    fn_id
}

/// The CTypes a pointer can be read or written as: every scalar, `CStr`, `Ptr`.
/// `Void` has no size, and structs/arrays/fn pointers wait on their phases.
/// Answers the slot at offset 0.
fn read_pointee_slot(op: &str, ty_form: &SExpr, nss: &Namespaces) -> Result<FieldSlot> {
    let ctype = read_ctype(ty_form, nss)?;
    match ctype {
        CType::Void | CType::Struct(_) | CType::Array(..) | CType::FnPtr { .. } =>
            bail!("{op}: cannot access memory as {ctype}"),
        _ => {
            let (size, _) = size_align(&ctype, nss)?;
            Ok(FieldSlot { offset: 0, size, ctype })
        }
    }
}
