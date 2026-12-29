use std::collections::HashMap;
use crate::ir::special_forms::{ AT_OP, DEF, DEFMACRO, DEFNATIVE, DEFNATIVESTRUCT, DO, FN, IF, IN_NS, LET, LOOP, NATIVE_LOAD, NIL, PTR_DEREF, PTR_SET, RECUR, SET_BANG, is_quote};
use crate::ir::namespaces::{CORE_NAMESPACE_NAME, Namespaces};
use crate::{MacroEvaluator, ir::{ir_types::SymbolId}, macro_expander::MacroFunction, parser::SExpr};
use anyhow::{anyhow, bail, Result};

// ===== Builtin Functions =====

fn builtin_add(args: &[SExpr]) -> Result<SExpr> {
    let mut sum = 0;
    for arg in args {
        match arg {
            SExpr::Int(n) => sum += n,
            _ => bail!("+ expects integers, got: {:?}", arg),
        }
    }
    Ok(SExpr::Int(sum))
}

fn builtin_sub(args: &[SExpr]) -> Result<SExpr> {
    if args.is_empty() {
        bail!("- requires at least 1 argument");
    }
    match &args[0] {
        SExpr::Int(first) => {
            let mut result = *first;
            if args.len() == 1 {
                // Unary negation: (- 5) => -5
                return Ok(SExpr::Int(-result));
            }
            for arg in &args[1..] {
                match arg {
                    SExpr::Int(n) => result -= n,
                    _ => bail!("- expects integers, got: {:?}", arg),
                }
            }
            Ok(SExpr::Int(result))
        }
        _ => bail!("- expects integers, got: {:?}", args[0]),
    }
}

fn builtin_mul(args: &[SExpr]) -> Result<SExpr> {
    let mut product = 1;
    for arg in args {
        match arg {
            SExpr::Int(n) => product *= n,
            _ => bail!("* expects integers, got: {:?}", arg),
        }
    }
    Ok(SExpr::Int(product))
}

fn builtin_div(args: &[SExpr]) -> Result<SExpr> {
    if args.is_empty() {
        bail!("/ requires at least 1 argument");
    }
    match &args[0] {
        SExpr::Int(first) => {
            let mut result = *first;
            for arg in &args[1..] {
                match arg {
                    SExpr::Int(n) => {
                        if *n == 0 {
                            bail!("Division by zero");
                        }
                        result /= n;
                    }
                    _ => bail!("/ expects integers, got: {:?}", arg),
                }
            }
            Ok(SExpr::Int(result))
        }
        _ => bail!("/ expects integers, got: {:?}", args[0]),
    }
}

fn builtin_list(args: &[SExpr]) -> Result<SExpr> {
    Ok(SExpr::List(args.to_vec()))
}

/// The interpreter's nil VALUE is the self-evaluating `nil` symbol — the same
/// spelling the JIT's macro boundary uses (`lisp_val_to_sexpr` maps TAG_NIL
/// to the symbol, and lowering maps the symbol back to `Constant::Nil`).
/// Phase 2 separated nil from the empty list, and `SExpr` has no nil
/// variant, so the symbol is the shared honest representation. Quoting is
/// consistent too: `'nil` IS nil, exactly as in Clojure.
fn nil_value() -> SExpr {
    SExpr::symbol(NIL)
}
fn is_nil_value(v: &SExpr) -> bool {
    matches!(v, SExpr::Symbol(ns, s) if ns.is_empty() && s == NIL)
}

/// Variadic list concatenation — the quasiquote desugar target (`(concat
/// (list 'def) (list name) …)`), so every macro body needs it at expansion
/// time. Before this existed, `concat` resolved through the NAMESPACES-side
/// symbol id (interned by operator seeding) and indexed the interpreter's
/// own globals vec — a different id space — silently landing on `cons`.
/// nil contributes nothing, matching Clojure's `(concat nil '(1))` → `(1)`.
fn builtin_concat(args: &[SExpr]) -> Result<SExpr> {
    let mut out = Vec::new();
    for a in args {
        match a {
            SExpr::List(xs) | SExpr::Vector(xs) => out.extend(xs.iter().cloned()),
            v if is_nil_value(v) => {}
            other => bail!("concat requires list arguments, found {}", other),
        }
    }
    Ok(SExpr::List(out))
}

/// The seq entry point, statically: a non-empty list is its own seq, an
/// EMPTY collection (or nil) answers nil — the total-Seq contract the JIT's
/// phase 2 settled. Vectors and strings materialize. Enough for the
/// prelude's map/filter/take/drop/reverse/append family; the PROTOCOL seq
/// (core.tlsp's VecSeq/StrSeq/Range3 world) stays JIT-only — core.tlsp
/// doesn't load here.
/// `(gensym "t")` — a fresh symbol `t__N`, from the counter the JIT draws on.
fn builtin_gensym(args: &[SExpr]) -> Result<SExpr> {
    let [SExpr::String(prefix)] = args else { bail!("gensym: expected a string prefix, as in (gensym \"t\")") };
    Ok(SExpr::symbol(&crate::codegen::runtime::next_gensym(prefix)))
}

fn builtin_seq(args: &[SExpr]) -> Result<SExpr> {
    let [coll] = args else { bail!("seq requires exactly 1 argument") };
    let elems: Vec<SExpr> = match coll {
        v if is_nil_value(v) => vec![],
        SExpr::List(xs) => xs.clone(),
        SExpr::Vector(xs) => xs.clone(),
        SExpr::String(s) => s.chars().map(SExpr::Char).collect(),
        other => bail!("seq: cannot seq {}", other),
    };
    if elems.is_empty() { Ok(nil_value()) } else { Ok(SExpr::List(elems)) }
}

/// `(empty? coll)` — the emptiness QUESTION the total seq protocol is built
/// around (partial-operations-and-optional-types.md §3.2). The prelude guards
/// every walk with it, so the interpreter needs it or nothing loads.
///
/// nil counts as empty, matching the JIT's `runtime_poly_empty_q`.
fn builtin_empty_q(args: &[SExpr]) -> Result<SExpr> {
    let [coll] = args else { bail!("empty? requires exactly 1 argument") };
    let empty = match coll {
        SExpr::List(xs) | SExpr::Vector(xs) | SExpr::Set(xs) => xs.is_empty(),
        SExpr::Map(pairs) => pairs.is_empty(),
        SExpr::String(s) => s.is_empty(),
        // nil counts as empty (the arm below catches the nil symbol).
        // Not a collection: no elements to speak of, same answer the JIT's
        // builtin gives for an unrecognised receiver.
        _ => true,
    };
    Ok(SExpr::Bool(empty))
}

fn builtin_cons(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!("cons requires exactly 2 arguments");
    }
    match &args[1] {
        SExpr::List(tail) => {
            let mut new_list = vec![args[0].clone()];
            new_list.extend(tail.iter().cloned());
            Ok(SExpr::List(new_list))
        }
        // A nil tail ends the list — `(cons 1 nil)` is `(1)`, as in the JIT.
        v if is_nil_value(v) => Ok(SExpr::List(vec![args[0].clone()])),
        _ => bail!("cons: second argument must be a list, got: {:?}", args[1]),
    }
}

fn builtin_first(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 1 {
        bail!("first requires exactly 1 argument");
    }
    match &args[0] {
        SExpr::List(items) if !items.is_empty() => Ok(items[0].clone()),
        SExpr::List(_) => bail!("first: empty list"),
        _ => bail!("first: expected a list, got: {:?}", args[0]),
    }
}

fn builtin_rest(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 1 {
        bail!("rest requires exactly 1 argument");
    }
    match &args[0] {
        SExpr::List(items) if !items.is_empty() => Ok(SExpr::List(items[1..].to_vec())),
        SExpr::List(_) => Ok(SExpr::List(vec![])),
        _ => bail!("rest: expected a list, got: {:?}", args[0]),
    }
}

fn builtin_vec(args: &[SExpr]) -> Result<SExpr> {
    Ok(SExpr::Vector(args.to_vec()))
}

fn builtin_print(args: &[SExpr]) -> Result<SExpr> {
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            print!(" ");
        }
        // Use Display for pretty printing
        print!("{}", arg);
    }
    println!();
    Ok(nil_value())
}

// Type predicates. Mirrors the JIT's phase-2 semantics: nil and the empty
// list are DISTINCT values — `()` is a (truthy) list, only nil is nil.
// fn? recognizes BuiltinFn — the interpreter's only first-class function
// value today.
fn type_pred(args: &[SExpr], name: &str, f: fn(&SExpr) -> bool) -> Result<SExpr> {
    match args {
        [v] => Ok(SExpr::Bool(f(v))),
        _ => bail!("{name} expects exactly 1 argument"),
    }
}
fn builtin_is_symbol(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "symbol?", |v| matches!(v, SExpr::Symbol(_, _))) }
fn builtin_is_keyword(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "keyword?", |v| matches!(v, SExpr::Keyword(_, _))) }
fn builtin_is_string(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "string?", |v| matches!(v, SExpr::String(_))) }
fn builtin_is_list(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "list?", |v| matches!(v, SExpr::List(_))) }
fn builtin_is_nil(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "nil?", is_nil_value) }
fn builtin_is_number(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "number?", |v| matches!(v, SExpr::Int(_) | SExpr::Float(_))) }
fn builtin_is_int(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "int?", |v| matches!(v, SExpr::Int(_))) }
fn builtin_is_float(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "float?", |v| matches!(v, SExpr::Float(_))) }
fn builtin_is_char(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "char?", |v| matches!(v, SExpr::Char(_))) }
fn builtin_is_bool(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "bool?", |v| matches!(v, SExpr::Bool(_))) }
fn builtin_is_fn(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "fn?", |v| matches!(v, SExpr::BuiltinFn(_, _))) }
fn builtin_is_map(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "map?", |v| matches!(v, SExpr::Map(_))) }
fn builtin_is_vector(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "vector?", |v| matches!(v, SExpr::Vector(_))) }
fn builtin_is_set(a: &[SExpr]) -> Result<SExpr> { type_pred(a, "set?", |v| matches!(v, SExpr::Set(_))) }

/// (str a b ...) — parity with Operator::Str: display forms concatenated,
/// nil contributes "", a Char is its raw character, strings unquoted.
fn builtin_str(args: &[SExpr]) -> Result<SExpr> {
    let mut out = String::new();
    for a in args {
        match a {
            v if is_nil_value(v) => {}
            SExpr::Char(c) => out.push(*c),
            SExpr::String(s) => out.push_str(s),
            other => out.push_str(&other.to_string()),
        }
    }
    Ok(SExpr::String(out))
}

/// (char-at s i) — parity with Operator::CharAt: char at BYTE offset i,
/// nil past the end or on a non-boundary offset.
fn builtin_char_at(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::String(s), SExpr::Int(i)] => {
            let bytes = s.as_bytes();
            let c = if *i < 0 || *i as usize >= bytes.len() {
                None
            } else {
                std::str::from_utf8(&bytes[*i as usize..]).ok().and_then(|r| r.chars().next())
            };
            Ok(c.map(SExpr::Char).unwrap_or_else(nil_value))
        }
        _ => bail!("char-at expects (char-at string int)"),
    }
}

/// (char-int c) — parity with Operator::CharInt: the Unicode codepoint.
fn builtin_char_int(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::Char(c)] => Ok(SExpr::Int(*c as i64)),
        _ => bail!("char-int expects a char"),
    }
}

fn int_args<const N: usize>(name: &str, args: &[SExpr]) -> Result<[i64; N]> {
    let ints: Vec<i64> = args.iter().map(|a| match a {
        SExpr::Int(i) => Ok(*i),
        other => bail!("{} expects Int arguments, got {:?}", name, other),
    }).collect::<Result<_>>()?;
    ints.try_into().map_err(|_| anyhow!("{} expects {} argument(s), got {}", name, N, args.len()))
}

fn fold_ints(name: &str, args: &[SExpr], f: fn(i64, i64) -> i64) -> Result<SExpr> {
    if args.len() < 2 {
        bail!("{} expects at least 2 arguments, got {}", name, args.len());
    }
    let mut acc = int_args::<1>(name, &args[..1])?[0];
    for a in &args[1..] {
        acc = f(acc, int_args::<1>(name, std::slice::from_ref(a))?[0]);
    }
    Ok(SExpr::Int(acc))
}

// Parity with the JIT's bit operators: a shift count is taken modulo 64.
fn builtin_bit_and(args: &[SExpr]) -> Result<SExpr> { fold_ints("bit-and", args, |a, b| a & b) }
fn builtin_bit_or(args: &[SExpr]) -> Result<SExpr> { fold_ints("bit-or", args, |a, b| a | b) }
fn builtin_bit_xor(args: &[SExpr]) -> Result<SExpr> { fold_ints("bit-xor", args, |a, b| a ^ b) }
fn builtin_bit_not(args: &[SExpr]) -> Result<SExpr> {
    let [a] = int_args("bit-not", args)?;
    Ok(SExpr::Int(!a))
}
fn builtin_bit_shift_left(args: &[SExpr]) -> Result<SExpr> {
    let [a, n] = int_args("bit-shift-left", args)?;
    Ok(SExpr::Int(a.wrapping_shl(n as u32)))
}
fn builtin_bit_shift_right(args: &[SExpr]) -> Result<SExpr> {
    let [a, n] = int_args("bit-shift-right", args)?;
    Ok(SExpr::Int(a.wrapping_shr(n as u32)))
}
fn builtin_unsigned_bit_shift_right(args: &[SExpr]) -> Result<SExpr> {
    let [a, n] = int_args("unsigned-bit-shift-right", args)?;
    Ok(SExpr::Int((a as u64).wrapping_shr(n as u32) as i64))
}
fn builtin_bit_count(args: &[SExpr]) -> Result<SExpr> {
    let [a] = int_args("bit-count", args)?;
    Ok(SExpr::Int(a.count_ones() as i64))
}

// Parity with the JIT's `double`/`long`: `as` saturates and maps NaN to 0.
fn builtin_to_float(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::Int(i)] => Ok(SExpr::Float(*i as f64)),
        [SExpr::Float(f)] => Ok(SExpr::Float(*f)),
        _ => bail!("double expects one number"),
    }
}
fn builtin_to_int(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::Int(i)] => Ok(SExpr::Int(*i)),
        [SExpr::Float(f)] => Ok(SExpr::Int(*f as i64)),
        _ => bail!("long expects one number"),
    }
}

fn builtin_nano_time(args: &[SExpr]) -> Result<SExpr> {
    if !args.is_empty() {
        bail!("nano-time expects no arguments");
    }
    Ok(SExpr::Int(crate::codegen::runtime_nano_time()))
}

// ===== Comparison Functions =====

fn builtin_eq(args: &[SExpr]) -> Result<SExpr> {
    if args.len() < 2 {
        bail!("= requires at least 2 arguments");
    }

    match &args[0] {
        first @ SExpr::Atom(_) => Ok(SExpr::Bool(args[1..].iter().all(|a| a == first))),
        SExpr::Int(first) => {
            for arg in &args[1..] {
                match arg {
                    SExpr::Int(n) if n == first => continue,
                    SExpr::Int(_) => return Ok(SExpr::Bool(false)),
                    _ => bail!("= expects integers, got: {:?}", arg),
                }
            }
            Ok(SExpr::Bool(true))
        }
        _ => bail!("= expects integers, got: {:?}", args[0]),
    }
}

/// `(atom v)` — every interpreter atom is dynamic: the walker is untyped, so
/// an `(Atom T)` annotation is dropped like any other.
fn builtin_atom(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [v] => Ok(SExpr::Atom(std::rc::Rc::new(std::cell::RefCell::new(v.clone())))),
        _ => bail!("atom takes 1 argument, got {}", args.len()),
    }
}

fn builtin_deref(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::Atom(cell)] => Ok(cell.borrow().clone()),
        [other] => bail!("deref: expected an Atom, found {}", other),
        _ => bail!("deref takes 1 argument, got {}", args.len()),
    }
}

fn builtin_reset(args: &[SExpr]) -> Result<SExpr> {
    match args {
        [SExpr::Atom(cell), v] => {
            *cell.borrow_mut() = v.clone();
            Ok(v.clone())
        }
        [other, _] => bail!("reset!: expected an Atom, found {}", other),
        _ => bail!("reset! takes 2 arguments, got {}", args.len()),
    }
}

fn builtin_ne(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!("!= requires exactly 2 arguments");
    }

    match (&args[0], &args[1]) {
        (SExpr::Int(a), SExpr::Int(b)) => Ok(SExpr::Bool(a != b)),
        _ => bail!("!= expects integers"),
    }
}

fn builtin_lt(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!("< requires exactly 2 arguments");
    }

    match (&args[0], &args[1]) {
        (SExpr::Int(a), SExpr::Int(b)) => Ok(SExpr::Bool(a < b)),
        _ => bail!("< expects integers"),
    }
}

fn builtin_gt(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!("> requires exactly 2 arguments");
    }

    match (&args[0], &args[1]) {
        (SExpr::Int(a), SExpr::Int(b)) => Ok(SExpr::Bool(a > b)),
        _ => bail!("> expects integers"),
    }
}

fn builtin_le(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!("<= requires exactly 2 arguments");
    }

    match (&args[0], &args[1]) {
        (SExpr::Int(a), SExpr::Int(b)) => Ok(SExpr::Bool(a <= b)),
        _ => bail!("<= expects integers"),
    }
}

fn builtin_ge(args: &[SExpr]) -> Result<SExpr> {
    if args.len() != 2 {
        bail!(">= requires exactly 2 arguments");
    }

    match (&args[0], &args[1]) {
        (SExpr::Int(a), SExpr::Int(b)) => Ok(SExpr::Bool(a >= b)),
        _ => bail!(">= expects integers"),
    }
}

/// Locals — `let` bindings and `fn` params. Snapshotted at scope entry and
/// restored on exit (mirroring `IrLoweringContext::env` in codegen).
pub type Locals = HashMap<String, SExpr>;

/// Tree-walking interpreter. Mirrors codegen's split:
///   * `globals` — flat `Vec<Option<SExpr>>` indexed by `SymbolId`,
///     analog of `runtime_env` in codegen.
///   * SymbolIds come from the SHARED `Namespaces` interner (proposal step 5,
///     done). The interpreter used to run its own parallel interner, and the
///     two id spaces silently ALIASED: a name interned only Namespaces-side
///     (`concat` by operator seeding, `seq` by core adoption) resolved to an
///     id that indexed the interpreter's globals into some unrelated
///     builtin's slot — `(seq coll)` invoked `str` and handed `first` a
///     String. One interner makes a foreign name an honest "no value" error.
/// Locals (let / fn params) live in a separate `Locals` HashMap that's
/// snapshotted per scope and threaded through the eval methods as a
/// parameter (so we don't need a parent-pointer chain).
pub struct Interpreter {
    /// Flat slot array indexed by the SHARED interner's `SymbolId`.
    /// `None` = interned but unbound (or bound only JIT-side).
    globals: Vec<Option<SExpr>>,
}

impl Interpreter {
    /// Construct an interpreter whose built-ins are registered against the
    /// caller-provided `Namespaces`. The same `Namespaces` should be passed
    /// to subsequent `eval` calls so the built-ins (and any user `def`s)
    /// stay resolvable.
    pub fn new(ns: &mut Namespaces) -> Self {
        let mut interp = Self {
            globals: Vec::new(),
        };
        // Built-ins go in `core` so the auto-refer of core into every other
        // namespace makes them resolvable as bare names.
        interp.register_builtins(ns);
        interp
    }

    /// Intern a `(ns, name)` pair through the SHARED `Namespaces` interner —
    /// the same ids `resolve`/`resolve_fqs` answer at lookup time.
    fn intern_symbol(&mut self, ns: &mut Namespaces, sym_ns: &str, name: &str) -> SymbolId {
        ns.resolve_or_intern(sym_ns, name)
            .expect("intern_symbol: target namespace missing")
    }

    /// Look up a global by SymbolId. Returns `None` if interned but unbound,
    /// or if the SymbolId is past the slot array (e.g., a sentinel from core).
    fn lookup_global(&self, sym_id: SymbolId) -> Option<&SExpr> {
        self.globals.get(sym_id.0 as usize).and_then(|s| s.as_ref())
    }

    /// Define a new global: intern + grow slots + assign + register in target ns.
    fn define_global(&mut self, ns: &mut Namespaces, sym_ns: &str, name: &str, value: SExpr) -> SymbolId {
        let sym_id = self.intern_symbol(ns, sym_ns, name);
        let idx = sym_id.0 as usize;
        if self.globals.len() <= idx {
            self.globals.resize(idx + 1, None);
        }
        self.globals[idx] = Some(value);
        if sym_ns.is_empty() || ns.is_current(sym_ns) {
            ns.define_symbol(name, sym_id);
        } else {
            ns.define_qualified_symbol(sym_ns, name, sym_id);
        }
        sym_id
    }

    fn register_builtins(&mut self, ns: &mut Namespaces) {
        // Built-ins live in `core` so that any namespace's auto-refer of core
        // makes them visible as bare names.
        let core = CORE_NAMESPACE_NAME;
        for (name, func) in [
            ("+", builtin_add as fn(&[SExpr]) -> Result<SExpr>),
            ("-", builtin_sub),
            ("*", builtin_mul),
            ("/", builtin_div),
            ("=", builtin_eq),
            ("!=", builtin_ne),
            ("<", builtin_lt),
            (">", builtin_gt),
            ("<=", builtin_le),
            (">=", builtin_ge),
            ("list", builtin_list),
            ("vec", builtin_vec),
            ("cons", builtin_cons),
            ("concat", builtin_concat),
            ("gensym", builtin_gensym),
            ("seq", builtin_seq),
            ("empty?", builtin_empty_q),
            ("first", builtin_first),
            ("rest", builtin_rest),
            ("car", builtin_first),
            ("cdr", builtin_rest),
            ("print", builtin_print),
            // parity with the JIT's PrimOps (see backend-parity TODO)
            ("println", builtin_print),
            ("nano-time", builtin_nano_time),
            ("str", builtin_str),
            ("char-at", builtin_char_at),
            ("char-int", builtin_char_int),
            ("bit-and", builtin_bit_and),
            ("bit-or", builtin_bit_or),
            ("bit-xor", builtin_bit_xor),
            ("bit-not", builtin_bit_not),
            ("bit-shift-left", builtin_bit_shift_left),
            ("bit-shift-right", builtin_bit_shift_right),
            ("unsigned-bit-shift-right", builtin_unsigned_bit_shift_right),
            ("bit-count", builtin_bit_count),
            ("double", builtin_to_float),
            ("float", builtin_to_float),
            ("long", builtin_to_int),
            ("int", builtin_to_int),
            ("symbol?", builtin_is_symbol),
            ("keyword?", builtin_is_keyword),
            ("string?", builtin_is_string),
            ("list?", builtin_is_list),
            ("nil?", builtin_is_nil),
            ("number?", builtin_is_number),
            ("int?", builtin_is_int),
            ("float?", builtin_is_float),
            ("char?", builtin_is_char),
            ("bool?", builtin_is_bool),
            ("fn?", builtin_is_fn),
            ("map?", builtin_is_map),
            ("vector?", builtin_is_vector),
            ("set?", builtin_is_set),
            ("atom", builtin_atom),
            ("deref", builtin_deref),
            ("reset!", builtin_reset),
        ] {
            self.define_global(ns, core, name, SExpr::BuiltinFn(name.to_string(), func));
        }
    }

    /// Public entry point — evaluate a sequence of forms, returning the last.
    pub fn eval(&mut self, ns: &mut Namespaces, exprs: Vec<SExpr>) -> Result<SExpr> {
        let mut locals = Locals::new();
        let mut last = Ok(nil_value());
        for e in exprs {
            last = self.eval_expr(ns, &mut locals, e);
        }
        last
    }

    /// Evaluate a single expression. `locals` is the current lexical scope —
    /// caller saves/restores around scope-entry constructs (let, fn).
    pub fn eval_expr(&mut self, ns: &mut Namespaces, locals: &mut Locals, expr: SExpr) -> Result<SExpr> {
        match expr {
            SExpr::Int(n) => Ok(SExpr::Int(n)),
            SExpr::Float(f) => Ok(SExpr::Float(f)),
            SExpr::Char(c) => Ok(SExpr::Char(c)),
            SExpr::Bool(b) => Ok(SExpr::Bool(b)),
            SExpr::String(s) => Ok(SExpr::String(s)),
            SExpr::Keyword(ns, s) => Ok(SExpr::Keyword(ns, s)),
            SExpr::Symbol(sym_ns, sym) => self.lookup_symbol(ns, locals, &sym_ns, &sym),
            SExpr::Vector(sexprs) => {
                let vs: Result<Vec<SExpr>> = sexprs.into_iter().map(|e| self.eval_expr(ns, locals, e)).collect();
                Ok(SExpr::Vector(vs?))
            }
            SExpr::Map(pairs) => {
                let evaled: Result<Vec<(SExpr, SExpr)>> = pairs.into_iter()
                    .map(|(k, v)| Ok((self.eval_expr(ns, locals, k)?, self.eval_expr(ns, locals, v)?)))
                    .collect();
                Ok(SExpr::Map(evaled?))
            }
            SExpr::Set(elems) => {
                let evaled: Result<Vec<SExpr>> = elems.into_iter().map(|e| self.eval_expr(ns, locals, e)).collect();
                Ok(SExpr::Set(evaled?))
            }
            SExpr::BuiltinFn(name, func) => Ok(SExpr::BuiltinFn(name, func)),
            SExpr::Atom(cell) => Ok(SExpr::Atom(cell)),
            SExpr::List(sexprs) => {
                if sexprs.is_empty() {
                    // `()` is a value since phase 2 — a truthy empty list,
                    // distinct from nil, same as the JIT's Constant::EmptyList.
                    return Ok(SExpr::List(sexprs));
                }
                self.eval_list(ns, locals, sexprs)
            }
        }
    }

    /// Symbol lookup: locals first (only when ns is empty/current — qualified
    /// refs to other namespaces never shadow locally), then via Namespaces →
    /// SymbolId → globals slot.
    fn lookup_symbol(&mut self, ns: &mut Namespaces, locals: &Locals, sym_ns: &str, name: &str) -> Result<SExpr> {
        // Bare `nil` is the nil value (self-evaluating symbol) — nothing
        // ever defs a global `nil`, and `when`/`unless` expansions evaluate
        // it as a real branch value.
        if name == NIL && (sym_ns.is_empty() || ns.is_current(sym_ns)) {
            return Ok(nil_value());
        }
        if ns.is_current(sym_ns) {
            if let Some(v) = locals.get(name) {
                return Ok(v.clone());
            }
        }

        let resolved_ns = ns.resolve_alias(sym_ns).map(|s| s.to_string());
        let sym_ns =  resolved_ns.as_deref().unwrap_or(sym_ns); 
        let sym_id = if ns.is_current(sym_ns) {
            ns.resolve(name)
        } else {
            ns.resolve_fqs(sym_ns, name)
        };
        let sym_id = sym_id.ok_or_else(|| {
            if sym_ns.is_empty() {
                anyhow!("Undefined variable: {}", name)
            } else {
                anyhow!("Undefined variable: {}/{}", sym_ns, name)
            }
        })?;
        self.lookup_global(sym_id)
            .cloned()
            .ok_or_else(|| if sym_ns.is_empty() {
                anyhow!("Symbol {} resolves but has no value (JIT-only? core.tlsp does not load in interpreter mode)", name)
            } else {
                anyhow!("Symbol {}/{} resolves but has no value (JIT-only? core.tlsp does not load in interpreter mode)", sym_ns, name)
            })
    }

    fn eval_list(&mut self, ns: &mut Namespaces, locals: &mut Locals, items: Vec<SExpr>) -> Result<SExpr> {
        match &items[..] {
            [e, inner] if is_quote(e) => Ok(inner.clone()),
            // (@ expr T) in expression position: the walker is untyped, so
            // the annotation is dropped, as it is on a binding.
            [SExpr::Symbol(_, at), inner, _] if at == AT_OP =>
                self.eval_expr(ns, locals, inner.clone()),
            [SExpr::Symbol(_, if_sym), pred, then_, else_] if if_sym == IF => {
                self.eval_if(ns, locals, pred.clone(), then_.clone(), else_.clone())
            }
            [SExpr::Symbol(_, fn_sym), SExpr::Vector(params), body] if fn_sym == FN => {
                Ok(SExpr::List(vec![SExpr::Vector(params.clone()), body.clone()]))
            }
            [SExpr::Symbol(_, fn_sym), SExpr::Symbol(_, macro_name), SExpr::Vector(params), body]
                if fn_sym == DEFMACRO =>
            {
                let macro_val = SExpr::List(vec![
                    SExpr::Vector(params.clone()),
                    body.clone(),
                    SExpr::Bool(true),
                ]);
                self.define_global(ns, "", macro_name, macro_val.clone());
                Ok(macro_val)
            }
            [SExpr::Symbol(_, def_sym), SExpr::Symbol(_, var_sym), val] if def_sym == DEF => {
                self.eval_def(ns, locals, var_sym, val.clone())
            }
            // (in-ns name) — bug #12's missing arm, mirroring `emit_in_ns`:
            // create-if-absent (which refers core), switch current, yield nil.
            [SExpr::Symbol(_, s), SExpr::Symbol(_, ns_name)] if s == IN_NS => {
                ns.create_namespace(ns_name);
                ns.set_current(ns_name);
                Ok(nil_value())
            }
            // (def-arities name f …) only steers the compiler's call lowering.
            [SExpr::Symbol(_, s), ..] if s == crate::ir::special_forms::DEF_ARITIES => Ok(nil_value()),
            [SExpr::Symbol(_, s), ..] if s == DEFNATIVE || s == DEFNATIVESTRUCT || s == NATIVE_LOAD || s == PTR_DEREF || s == PTR_SET || s == SET_BANG || s == "native-decls" => {
                Err(anyhow!("{s}: FFI is JIT-only (not available in --interpreter mode)"))
            }
            // (let [a 1 b (+ a 1)] body…) — sequential binds in a child scope;
            // multi-expression body returns the last value, like the JIT's
            // lower_block. Annotations aren't meaningful here (untyped
            // walker), so only bare symbols bind.
            [SExpr::Symbol(_, s), SExpr::Vector(bindings), body @ ..] if s == LET => {
                if bindings.len() % 2 != 0 {
                    bail!("let: bindings must be [name value] pairs, got {} forms", bindings.len());
                }
                let mut scope = locals.clone();
                for pair in bindings.chunks(2) {
                    let [target, val] = pair else {
                        bail!("let: bindings must come in name/value pairs, found a lone {}", pair[0]);
                    };
                    let Some(name) = binding_name(target) else {
                        bail!("let: binding name must be a symbol (optionally annotated), found {}", target);
                    };
                    let v = self.eval_expr(ns, &mut scope, val.clone())?;
                    scope.insert(name.to_string(), v);
                }
                let mut result = nil_value();
                for e in body {
                    result = self.eval_expr(ns, &mut scope, e.clone())?;
                }
                Ok(result)
            }
            // (do e1 e2 …) — evaluate in order, return the last (nil when empty).
            [SExpr::Symbol(_, s), rest @ ..] if s == DO => {
                let mut result = nil_value();
                for e in rest {
                    result = self.eval_expr(ns, locals, e.clone())?;
                }
                Ok(result)
            }
            // (loop [x init …] body…) — `let`-style sequential binds, then the
            // body runs until it yields something other than a `recur`
            // signal; a signal rebinds every variable at once and goes round.
            [SExpr::Symbol(_, s), SExpr::Vector(bindings), body @ ..] if s == LOOP => {
                if bindings.len() % 2 != 0 {
                    bail!("loop: bindings need an even number of forms, got {}", bindings.len());
                }
                let mut scope = locals.clone();
                let mut names = Vec::with_capacity(bindings.len() / 2);
                for pair in bindings.chunks(2) {
                    let [target, val] = pair else { unreachable!("chunks(2) of an even-length slice") };
                    let Some(name) = binding_name(target) else {
                        bail!("loop: binding name must be a symbol (optionally annotated), found {}", target);
                    };
                    let v = self.eval_expr(ns, &mut scope, val.clone())?;
                    scope.insert(name.to_string(), v);
                    names.push(name.to_string());
                }
                loop {
                    let mut result = nil_value();
                    for e in body {
                        result = self.eval_expr(ns, &mut scope, e.clone())?;
                    }
                    let Some(vals) = recur_values(&result) else { return Ok(result) };
                    if vals.len() != names.len() {
                        bail!("recur: expected {} argument(s), got {}", names.len(), vals.len());
                    }
                    for (name, v) in names.iter().zip(vals) {
                        scope.insert(name.clone(), v.clone());
                    }
                }
            }
            // (recur args…) — evaluate the arguments, then hand the enclosing
            // loop (or fn) a signal carrying them.
            [SExpr::Symbol(_, s), args @ ..] if s == RECUR => {
                let vals = args.iter()
                    .map(|a| self.eval_expr(ns, locals, a.clone()))
                    .collect::<Result<Vec<_>>>()?;
                Ok(recur_signal(vals))
            }
            _ => self.eval_apply(ns, locals, items),
        }
    }

    fn eval_if(&mut self, ns: &mut Namespaces, locals: &mut Locals, pred: SExpr, then_: SExpr, else_: SExpr) -> Result<SExpr> {
        let pred_value = self.eval_expr(ns, locals, pred)?;
        if is_expr_true(pred_value) {
            self.eval_expr(ns, locals, then_)
        } else {
            self.eval_expr(ns, locals, else_)
        }
    }

    fn eval_def(&mut self, ns: &mut Namespaces, locals: &mut Locals, name: &str, val: SExpr) -> Result<SExpr> {
        let val = self.eval_expr(ns, locals, val)?;
        self.define_global(ns, "", name, val.clone());
        Ok(val)
    }

    fn eval_apply(&mut self, ns: &mut Namespaces, locals: &mut Locals, sexprs: Vec<SExpr>) -> Result<SExpr> {
        let fn_value = self.eval_expr(ns, locals, sexprs[0].clone())?;
        match fn_value {
            SExpr::BuiltinFn(_, func) => {
                let args: Result<Vec<SExpr>> = sexprs[1..]
                    .iter()
                    .map(|e| self.eval_expr(ns, locals, e.clone()))
                    .collect();
                func(&args?)
            }
            SExpr::List(exprs) => match &exprs[..] {
                [SExpr::Vector(params), body, SExpr::Bool(true)] => {
                    // Macro: don't evaluate args; bind raw SExprs.
                    // Inherit caller's locals so the body can see lexical surroundings.
                    let mut new_locals = locals.clone();
                    for (i, p) in params.iter().enumerate() {
                        let Some(param_sym) = binding_name(p) else {
                            bail!("Function parameter must be a symbol, got: {:?}", p);
                        };
                        new_locals.insert(param_sym.to_string(), sexprs[i + 1].clone());
                    }
                    let expanded = self.eval_expr(ns, &mut new_locals, body.clone())?;
                    self.eval_expr(ns, locals, expanded)
                }
                [SExpr::Vector(params), body] => {
                    let args: Result<Vec<SExpr>> = sexprs[1..]
                        .iter()
                        .map(|e| self.eval_expr(ns, locals, e.clone()))
                        .collect();
                    let args = args?;
                    // Variadic `[x & xs]` — same surface as the JIT: bind the
                    // fixed params, pack the rest into a list (empty ⇒ nil,
                    // which the evaluator spells as the empty list).
                    let amp = params.iter().position(
                        |p| matches!(p, SExpr::Symbol(_, s) if s == "&"));
                    let (fixed_params, rest_param) = match amp {
                        Some(i) if i + 2 == params.len() => (&params[..i], Some(&params[i + 1])),
                        Some(_) => bail!("fn params: `&` must appear exactly once, directly before the final rest parameter"),
                        None => (&params[..], None),
                    };
                    match rest_param {
                        None if fixed_params.len() != args.len() =>
                            bail!("Arity mismatch: expected {} args, got {}", fixed_params.len(), args.len()),
                        Some(_) if args.len() < fixed_params.len() =>
                            bail!("Arity mismatch: expected at least {} args, got {}", fixed_params.len(), args.len()),
                        _ => {}
                    }
                    // Inherit caller's locals (matches existing dynamic-ish semantics).
                    let mut new_locals = locals.clone();
                    for (i, p) in fixed_params.iter().enumerate() {
                        let Some(param_sym) = binding_name(p) else {
                            bail!("Function parameter must be a symbol, got: {:?}", p);
                        };
                        new_locals.insert(param_sym.to_string(), args[i].clone());
                    }
                    if let Some(rp) = rest_param {
                        let Some(rest_sym) = binding_name(rp) else {
                            bail!("Function rest parameter must be a symbol, got: {:?}", rp);
                        };
                        new_locals.insert(rest_sym.to_string(),
                            SExpr::List(args[fixed_params.len()..].to_vec()));
                    }
                    // A fn body is a `recur` target over its params, as in the
                    // JIT (which also lowers a tail self-call this way).
                    loop {
                        let result = self.eval_expr(ns, &mut new_locals, body.clone())?;
                        let Some(vals) = recur_values(&result) else { return Ok(result) };
                        if rest_param.is_some() {
                            bail!("recur: not supported in a variadic fn yet");
                        }
                        if vals.len() != fixed_params.len() {
                            bail!("recur: expected {} argument(s), got {}", fixed_params.len(), vals.len());
                        }
                        for (p, v) in fixed_params.iter().zip(vals) {
                            let name = binding_name(p).expect("checked while binding the params");
                            new_locals.insert(name.to_string(), v.clone());
                        }
                    }
                }
                fn_val => bail!("Not a function: {:?}", fn_val),
            },
            _ => bail!("Not a function: {:?}", fn_value),
        }
    }
}

impl MacroEvaluator for Interpreter {
    fn define_macro_fn(&mut self, _ns: &mut Namespaces, fn_form: &SExpr) -> Result<MacroFunction> {
        Ok(MacroFunction::Interpreted(fn_form.clone()))
    }

    /// A call of the macro's function with every argument form quoted.
    fn call_macro_fn(&mut self, ns: &mut Namespaces, function: &MacroFunction, args: &[SExpr]) -> Result<SExpr> {
        let MacroFunction::Interpreted(fn_form) = function else {
            bail!("this macro was defined for the JIT");
        };
        let call = std::iter::once(fn_form.clone())
            .chain(args.iter().cloned().map(SExpr::quoted))
            .collect();
        let mut locals = Locals::new();
        self.eval_expr(ns, &mut locals, SExpr::List(call))
    }
}


/// The name a binding form binds, ignoring any type annotation.
///
/// The reader turns `x@Int` into `(@ x Int)`, so a param or `let` target may
/// arrive as either a bare `Symbol` or that three-element list. The
/// interpreter is untyped, so the annotation is simply dropped — but it must
/// not be an ERROR, or an annotated prelude (`(defn take [n@Int coll] …)`)
/// stops loading in `--interpreter` mode.
/// A `recur` unwinds to its loop as a value no source form can spell: a list
/// headed by `recur` in a namespace with a NUL in it.
const RECUR_SIGNAL_NS: &str = "\u{0}recur";

fn recur_signal(vals: Vec<SExpr>) -> SExpr {
    let head = SExpr::Symbol(RECUR_SIGNAL_NS.to_string(), RECUR.to_string());
    SExpr::List(std::iter::once(head).chain(vals).collect())
}

fn recur_values(v: &SExpr) -> Option<&[SExpr]> {
    match v {
        SExpr::List(items) => match items.as_slice() {
            [SExpr::Symbol(ns, _), vals @ ..] if ns == RECUR_SIGNAL_NS => Some(vals),
            _ => None,
        },
        _ => None,
    }
}

fn binding_name(target: &SExpr) -> Option<&str> {
    match target {
        SExpr::Symbol(_, name) => Some(name),
        SExpr::List(parts) => match &parts[..] {
            [SExpr::Symbol(_, at), SExpr::Symbol(_, name), _] if at == AT_OP => Some(name),
            _ => None,
        },
        _ => None,
    }
}

/// Truthiness, matching the JIT's `to_truthy`: nil and `false` are falsy,
/// EVERYTHING else is truthy — including `0` and the empty list, which
/// phase 2 made a real (truthy) value distinct from nil.
fn is_expr_true(pred_value: SExpr) -> bool {
    match pred_value {
        SExpr::Bool(b) => b,
        v => !is_nil_value(&v),
    }
}

#[cfg(test)]
mod evaluator_tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse;

    // Helper to tokenize, parse, and eval in one go
    fn eval_str(input: &str) -> Result<SExpr> {
        let tokens = tokenize(input)?;
        let mut ns = Namespaces::new_default();
        let ast = parse(&tokens, &ns)?;
        let mut i = Interpreter::new(&mut ns);
        i.eval(&mut ns, ast)
    }

    // Helper to get Display string
    fn eval_display(input: &str) -> String {
        eval_str(input).unwrap().to_string()
    }

    #[test]
    fn eval_quoted_exprs() {
        assert_eq!(eval_display("'(+ 1 2 3)"), "(+ 1 2 3)");
    }

    // ===== Interpreter-parity arms (bug #12 batch: in-ns / let / do / nil) =====

    #[test]
    fn eval_let_binds_sequentially_in_a_child_scope() {
        assert_eq!(eval_display("(let [a 1 b (+ a 1)] (+ a b))"), "3");
        // Multi-expression body returns the last value.
        assert_eq!(eval_display("(let [x 5] (+ x 1) (+ x 2))"), "7");
        // Inner shadow does not leak out.
        assert_eq!(eval_display("(let [x 1] (let [x 2] x))"), "2");
        assert!(eval_str("(let [x] x)").is_err(), "odd binding forms error");
    }

    #[test]
    fn eval_loop_and_recur_rebind_and_go_round() {
        assert_eq!(eval_display("(loop [i 0 acc 0] (if (< i 10) (recur (+ i 1) (+ acc i)) acc))"), "45");
        // All arguments are evaluated before any variable is rebound.
        assert_eq!(eval_display("(loop [a 1 b 2 n 0] (if (< n 1) (recur b a (+ n 1)) (list a b)))"), "(2 1)");
        // A fn body is a recur target over its params.
        assert_eq!(eval_display("((fn [i acc] (if (< i 5) (recur (+ i 1) (+ acc i)) acc)) 0 0)"), "10");
        let err = eval_str("(loop [i 0] (if (< i 1) (recur 1 2) i))").unwrap_err().to_string();
        assert!(err.contains("recur: expected 1 argument(s), got 2"), "{err}");
    }

    #[test]
    fn eval_do_returns_last_and_nil_when_empty() {
        assert_eq!(eval_display("(do 1 2 3)"), "3");
        assert_eq!(eval_str("(do)").unwrap(), nil_value());
    }

    #[test]
    fn eval_bare_nil_is_nil_not_the_empty_list() {
        assert_eq!(eval_str("nil").unwrap(), nil_value());
        // ...and behaves as the falsy branch value `when`-style expansions
        // produce: (if false 1 nil).
        assert_eq!(eval_str("(if false 1 nil)").unwrap(), nil_value());
        // Phase 2: nil and () are DIFFERENT values with different truthiness.
        assert_eq!(eval_str("'()").unwrap(), SExpr::List(vec![]));
        assert_eq!(eval_str("(if '() 1 2)").unwrap(), SExpr::Int(1));
        assert_eq!(eval_str("(if nil 1 2)").unwrap(), SExpr::Int(2));
    }

    #[test]
    fn eval_nil_and_empty_list_predicates_follow_the_split() {
        assert_eq!(eval_str("(nil? nil)").unwrap(), SExpr::Bool(true));
        assert_eq!(eval_str("(nil? '())").unwrap(), SExpr::Bool(false));
        assert_eq!(eval_str("(list? '())").unwrap(), SExpr::Bool(true));
        assert_eq!(eval_str("(list? nil)").unwrap(), SExpr::Bool(false));
        // seq is the emptiness QUESTION: nil for an empty collection.
        assert_eq!(eval_str("(seq '())").unwrap(), nil_value());
        assert_eq!(eval_str("(seq nil)").unwrap(), nil_value());
        assert_eq!(eval_str("(cons 1 nil)").unwrap(), SExpr::List(vec![SExpr::Int(1)]));
        // 0 is truthy — only nil and false are falsy.
        assert_eq!(eval_str("(if 0 1 2)").unwrap(), SExpr::Int(1));
    }

    #[test]
    fn eval_in_ns_switches_and_creates() {
        let tokens = tokenize("(in-ns scratch) (def x 42) x").unwrap();
        let mut ns = Namespaces::new_default();
        let ast = parse(&tokens, &ns).unwrap();
        let mut i = Interpreter::new(&mut ns);
        assert_eq!(i.eval(&mut ns, ast).unwrap(), SExpr::Int(42));
        assert!(ns.is_current("scratch"), "in-ns must switch the current namespace");
    }

    #[test]
    fn eval_atom_holds_and_replaces_a_value() {
        assert_eq!(eval_display("(def a (atom 1)) (deref a)"), "1");
        assert_eq!(eval_display("(def a (atom 1)) @a"), "1");
        assert_eq!(eval_display("(def a (atom 1)) (reset! a 2)"), "2");
        assert_eq!(eval_display("(def a (atom 1)) (reset! a 2) @a"), "2");
        assert_eq!(eval_display("(def a (atom 1)) (reset! a (list 1 2)) @a"), "(1 2)");
        assert_eq!(eval_display("(atom 5)"), "#<atom 5>");
    }

    #[test]
    fn eval_atom_is_shared_through_every_name_for_it() {
        assert_eq!(eval_display("(def a (atom 1)) (let [b a] (reset! b 7)) @a"), "7");
        assert_eq!(eval_display("(def a (atom 1)) (def f (fn [c] (reset! c 9))) (f a) @a"), "9");
        assert_eq!(eval_display("(def a (atom 1)) (let [v @a] (do (reset! a 2) v))"), "1");
    }

    #[test]
    fn eval_atoms_compare_by_identity() {
        assert_eq!(eval_display("(def a (atom 1)) (= a a)"), "true");
        assert_eq!(eval_display("(= (atom 1) (atom 1))"), "false");
        assert_eq!(eval_display("(if (atom nil) 1 2)"), "1");
    }

    #[test]
    fn eval_deref_and_reset_reject_a_non_atom() {
        assert!(eval_str("(deref 5)").unwrap_err().to_string().contains("expected an Atom"));
        assert!(eval_str("(reset! 5 1)").unwrap_err().to_string().contains("expected an Atom"));
    }

    #[test]
    fn eval_an_annotation_in_expression_position_is_dropped() {
        assert_eq!(eval_display("(@ 5 Int)"), "5");
        assert_eq!(eval_display("(+ 5@Int 1)"), "6");
        assert_eq!(eval_display("(deref (atom 3)@(Atom Int))"), "3");
    }

    #[test]
    fn interpreter_mode_runs_swap_from_the_prelude() {
        let mut lisp = crate::Tantalisp::new(false, true, false).unwrap();
        lisp.eval("(def a (atom 1))").unwrap();
        assert_eq!(lisp.eval("(swap! a + 10 20)").unwrap(), "31");
        assert_eq!(lisp.eval("@a").unwrap(), "31");
    }

    #[test]
    fn interpreter_mode_calls_a_macro_as_a_function_of_forms() {
        let mut lisp = crate::Tantalisp::new_without_prelude(false, true, false).unwrap();
        lisp.eval("(defmacro shadow [x] (let [x (list 'quote x)] x))").unwrap();
        assert_eq!(lisp.eval("(shadow hello)").unwrap(), "hello");
        lisp.eval("(defmacro my-or [a b] `(let [t# ~a] (if t# t# ~b)))").unwrap();
        assert_eq!(lisp.eval("(my-or false 7)").unwrap(), "7");
        assert_eq!(lisp.eval("(let [t 9] (my-or false t))").unwrap(), "9");
        lisp.eval("(defmacro rest-of [a & more] (list 'quote more))").unwrap();
        assert_eq!(lisp.eval("(rest-of 1 b (c d))").unwrap(), "(b (c d))");
        let err = lisp.eval("(rest-of)").unwrap_err().to_string();
        assert_eq!(err, "macro rest-of takes at least 1 argument(s), got 0");
        let g1 = lisp.eval("(gensym \"t\")").unwrap();
        let g2 = lisp.eval("(gensym \"t\")").unwrap();
        assert!(g1.starts_with("t__") && g1 != g2, "{g1} {g2}");
    }

    #[test]
    fn interpreter_mode_loads_the_prelude_and_runs_macros() {
        // Bug #12 end-to-end: constructing an interpreted-mode Tantalisp
        // loads prelude.tlsp (whose first form is `(in-ns core)`), and the
        // defn/when/unless macros both EXPAND and their expansions RUN
        // (let/do/nil arms all exercised).
        let mut lisp = crate::Tantalisp::new(false, true, false)
            .expect("interpreted-mode construction must survive prelude loading");
        lisp.eval("(defn double [x] (* x 2))").unwrap();
        assert_eq!(lisp.eval("(double 21)").unwrap(), "42");
        assert_eq!(lisp.eval("(when true 7)").unwrap(), "7");
        assert_eq!(lisp.eval("(unless false 9)").unwrap(), "9");
        assert_eq!(lisp.eval("(let [a 2 b 3] (do (* a b)))").unwrap(), "6");
        // Prelude HOFs work through the builtin `seq` (lists/vectors/strings
        // statically — the protocol seq stays JIT-only with core.tlsp).
        assert_eq!(lisp.eval("(map (fn [x] (* x 2)) (list 1 2 3))").unwrap(), "(2 4 6)");
        assert_eq!(lisp.eval("(filter (fn [x] (> x 1)) (list 1 2 3))").unwrap(), "(2 3)");
        assert_eq!(lisp.eval("(reverse (list 1 2 3))").unwrap(), "(3 2 1)");
        assert_eq!(lisp.eval("(take 2 (range 9))").unwrap(), "(0 1)");
        // The L1 control-flow macros expand and run here too — and `take`'s
        // `n@Int` annotation above is why the evaluator's binding arms had to
        // learn to drop annotations (see `binding_name`).
        assert_eq!(lisp.eval("(and 1 2 3)").unwrap(), "3");
        assert_eq!(lisp.eval("(or nil 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(cond false 1 :else 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(-> 5 (* 2))").unwrap(), "10");
        assert_eq!(lisp.eval("(inc 5)").unwrap(), "6");
        // A JIT-only name fails HONESTLY — the old parallel interner aliased
        // foreign ids into unrelated builtin slots (seq silently called str).
        let e = lisp.eval("(reduce-internal (list 1) 0 0)").unwrap_err().to_string();
        assert!(e.contains("no value") || e.contains("Undefined variable"),
            "foreign names must error honestly, not alias into builtin slots: {e}");
    }

    #[test]
    fn ffi_forms_are_an_honest_error_in_interpreter_mode() {
        let mut lisp = crate::Tantalisp::new(false, true, false).unwrap();
        for form in ["(defnative strlen [s@CStr] Int)", "(defnativestruct P [x@F64])", "(set! (.x p) 1)", r#"(native-load "sqlite3")"#,
                     "(ptr-deref p I32)", "(ptr-set! p I32 1)", r#"(native-decls "m" "math.h" [])"#] {
            let e = lisp.eval(form).unwrap_err().to_string();
            assert!(e.contains("JIT-only") && !e.contains("Undefined variable"), "{form}: {e}");
        }
    }

    // ===== Arithmetic Tests =====

    #[test]
    fn eval_addition() {
        assert_eq!(eval_display("(+ 1 2 3)"), "6");
    }

    #[test]
    fn eval_addition_single() {
        assert_eq!(eval_display("(+ 42)"), "42");
    }

    #[test]
    fn eval_subtraction() {
        assert_eq!(eval_display("(- 10 3)"), "7");
    }

    #[test]
    fn eval_subtraction_multiple() {
        assert_eq!(eval_display("(- 10 3 2)"), "5");
    }

    #[test]
    fn eval_unary_negation() {
        assert_eq!(eval_display("(- 5)"), "-5");
    }

    #[test]
    fn eval_multiplication() {
        assert_eq!(eval_display("(* 2 3 4)"), "24");
    }

    #[test]
    fn eval_division() {
        assert_eq!(eval_display("(/ 24 2 3)"), "4");
    }

    #[test]
    fn eval_nested_arithmetic() {
        assert_eq!(eval_display("(* (+ 2 3) (- 10 4))"), "30");
    }

    // ===== Data Structure Tests =====

    #[test]
    fn eval_list() {
        assert_eq!(eval_display("(list 1 2 3)"), "(1 2 3)");
    }

    #[test]
    fn eval_list_with_expression() {
        assert_eq!(eval_display("(list 1 2 (+ 3 4))"), "(1 2 7)");
    }

    #[test]
    fn eval_vector() {
        assert_eq!(eval_display("(vec 1 2 3)"), "[1 2 3]");
    }

    #[test]
    fn eval_nested_list_vector() {
        assert_eq!(eval_display("(list (list 1 2) (vec 3 4) 5)"), "((1 2) [3 4] 5)");
    }

    #[test]
    fn eval_empty_list() {
        assert_eq!(eval_display("(list)"), "()");
    }

    #[test]
    fn eval_empty_vector() {
        assert_eq!(eval_display("(vec)"), "[]");
    }

    // ===== Literal Tests =====

    #[test]
    fn eval_integer() {
        assert_eq!(eval_display("42"), "42");
    }

    #[test]
    fn eval_string() {
        assert_eq!(eval_display(r#""hello""#), r#""hello""#);
    }

    #[test]
    fn eval_vector_literal() {
        assert_eq!(eval_display("[1 2 3]"), "[1 2 3]");
    }

    // ===== Complex Expressions =====

    #[test]
    fn eval_nested_lists() {
        assert_eq!(eval_display("(list (+ 1 2) (* 3 4) (- 10 5))"), "(3 12 5)");
    }

    #[test]
    fn eval_mixed_operations() {
        assert_eq!(eval_display("(+ (* 2 3) (/ 8 2) (- 10 5))"), "15");
    }

    // ===== Error Tests =====

    #[test]
    fn eval_division_by_zero() {
        let result = eval_str("(/ 10 0)");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Division by zero"));
    }

    #[test]
    fn eval_undefined_variable() {
        let result = eval_str("undefined_var");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Undefined variable"));
    }

    #[test]
    fn eval_type_error_addition() {
        let result = eval_str(r#"(+ 1 "string")"#);
        assert!(result.is_err());
    }

    #[test]
    fn eval_empty_list_is_a_value_not_a_call() {
        // Phase 2: bare `()` is the empty-list value, same as the JIT's
        // Constant::EmptyList — it used to be an "empty list call" error.
        assert_eq!(eval_str("()").unwrap(), SExpr::List(vec![]));
    }

    #[test]
    fn eval_not_a_function() {
        let result = eval_str("(42 1 2)");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Not a function"));
    }

    // ===== Display Format Tests =====

    #[test]
    fn display_builtin_function() {
        // Pull `+` straight out of a freshly-made interpreter's globals via the
        // standard symbol resolution chain (bare → core).
        let mut ns = Namespaces::new_default();
        let mut interp = Interpreter::new(&mut ns);
        let locals = Locals::new();
        let plus = interp.lookup_symbol(&mut ns, &locals, "", "+").unwrap();
        assert_eq!(plus.to_string(), "#<builtin:+>");
    }

    #[test]
    fn display_nested_structure() {
        let result = eval_str("(list 1 (vec 2 3) (list 4 5))").unwrap();
        assert_eq!(result.to_string(), "(1 [2 3] (4 5))");
    }

    // ===== Comparison Tests =====

    #[test]
    fn eval_eq_true() {
        assert_eq!(eval_display("(= 5 5)"), "true");
    }

    #[test]
    fn eval_eq_false() {
        assert_eq!(eval_display("(= 5 6)"), "false");
    }

    #[test]
    fn eval_eq_multiple_true() {
        assert_eq!(eval_display("(= 5 5 5 5)"), "true");
    }

    #[test]
    fn eval_eq_multiple_false() {
        assert_eq!(eval_display("(= 5 5 6 5)"), "false");
    }

    #[test]
    fn eval_ne_true() {
        assert_eq!(eval_display("(!= 5 6)"), "true");
    }

    #[test]
    fn eval_ne_false() {
        assert_eq!(eval_display("(!= 5 5)"), "false");
    }

    #[test]
    fn eval_lt_true() {
        assert_eq!(eval_display("(< 3 5)"), "true");
    }

    #[test]
    fn eval_lt_false() {
        assert_eq!(eval_display("(< 5 3)"), "false");
    }

    #[test]
    fn eval_lt_equal() {
        assert_eq!(eval_display("(< 5 5)"), "false");
    }

    #[test]
    fn eval_gt_true() {
        assert_eq!(eval_display("(> 5 3)"), "true");
    }

    #[test]
    fn eval_gt_false() {
        assert_eq!(eval_display("(> 3 5)"), "false");
    }

    #[test]
    fn eval_gt_equal() {
        assert_eq!(eval_display("(> 5 5)"), "false");
    }

    #[test]
    fn eval_le_true_less() {
        assert_eq!(eval_display("(<= 3 5)"), "true");
    }

    #[test]
    fn eval_le_true_equal() {
        assert_eq!(eval_display("(<= 5 5)"), "true");
    }

    #[test]
    fn eval_le_false() {
        assert_eq!(eval_display("(<= 5 3)"), "false");
    }

    #[test]
    fn eval_ge_true_greater() {
        assert_eq!(eval_display("(>= 5 3)"), "true");
    }

    #[test]
    fn eval_ge_true_equal() {
        assert_eq!(eval_display("(>= 5 5)"), "true");
    }

    #[test]
    fn eval_ge_false() {
        assert_eq!(eval_display("(>= 3 5)"), "false");
    }

    #[test]
    fn eval_comparison_with_expressions() {
        assert_eq!(eval_display("(< (+ 2 3) (* 2 4))"), "true");
    }

    #[test]
    fn eval_comparison_nested() {
        assert_eq!(eval_display("(= (+ 1 2) (- 5 2))"), "true");
    }

    // ===== Bool Literal Tests =====

    #[test]
    fn eval_bool_literal() {
        let result = eval_str("(= 5 5)").unwrap();
        match result {
            SExpr::Bool(true) => (),
            _ => panic!("Expected Bool(true), got {:?}", result),
        }
    }

    #[test]
    fn display_bool_true() {
        let b = SExpr::Bool(true);
        assert_eq!(b.to_string(), "true");
    }

    #[test]
    fn display_bool_false() {
        let b = SExpr::Bool(false);
        assert_eq!(b.to_string(), "false");
    }

    // ===== Comparison Error Tests =====

    #[test]
    fn eval_eq_insufficient_args() {
        let result = eval_str("(= 5)");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("requires at least 2"));
    }

    #[test]
    fn eval_ne_wrong_arity() {
        let result = eval_str("(!= 5 6 7)");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("exactly 2"));
    }

    #[test]
    fn eval_lt_wrong_arity() {
        let result = eval_str("(< 5)");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("exactly 2"));
    }

    #[test]
    fn eval_eq_type_error() {
        let result = eval_str(r#"(= 5 "hello")"#);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("expects integers"));
    }

    #[test]
    fn eval_lt_type_error() {
        let result = eval_str(r#"(< 5 "hello")"#);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("expects integers"));
    }
}