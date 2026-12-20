use std::collections::HashMap;

use crate::ir::special_forms::{ is_defmacro, is_quote};
use crate::{MacroEvaluator, ir::namespaces::Namespaces, parser::SExpr};
use anyhow::{Result, bail, anyhow};

pub struct MacroExpander {
    pub gensyms: HashMap<String, String>,
    pub gensym_counter: u64,
}

pub struct MacroDef {
    pub name: String,
    pub params: Vec<String>,
    pub rest_param: Option<String>,
    pub ns: String,
    pub body: SExpr
}

impl MacroExpander {
    pub fn new() -> MacroExpander {
        MacroExpander { gensyms: HashMap::new(), gensym_counter: 0 }
    }

    pub fn expand(&mut self, ns: &mut Namespaces,  evaluator: &mut dyn MacroEvaluator, expr: SExpr) -> Result<SExpr> {
        match expr {
            SExpr::Int(_) | 
            SExpr::Bool(_) |
            SExpr::Float(_) |
            SExpr::Char(_) |
            SExpr::Keyword(_, _) |
            SExpr::String(_) => Ok(expr),
            SExpr::Symbol(ns, s) => Ok(SExpr::Symbol(ns, s)),
            SExpr::Vector(sexprs) =>  {
              let elems: Result<Vec<SExpr>> = sexprs.into_iter().map(|e| self.expand(ns,  evaluator, e)).collect();
              Ok(SExpr::Vector(elems?))
            },
            SExpr::Map(pairs) => {
                let elems: Result<Vec<(SExpr, SExpr)>> = pairs.into_iter()
                    .map(|(k, v)| Ok((self.expand(ns, evaluator,  k)?, 
                        self.expand(ns, evaluator,  v)?)))
                    .collect();
                Ok(SExpr::Map(elems?))
            },
            SExpr::Set(elems) => {
                let elems: Result<Vec<SExpr>> = elems.into_iter().map(|e| self.expand(ns, evaluator, e)).collect();
                Ok(SExpr::Set(elems?))
            },
            SExpr::List(sexprs) => {
                self.expand_list(ns, evaluator, sexprs)
            },
            SExpr::BuiltinFn(_, _) | SExpr::Atom(_) => Ok(expr.clone()),
        }
    }

    fn expand_macro(&mut self, n: &mut Namespaces, evaluator: &mut dyn MacroEvaluator, macro_ns: &str, name: &str, args: &[SExpr]) -> Result<SExpr> {
        let macro_ns = if macro_ns.is_empty() { n.current_name.clone() } else { macro_ns.to_string() };

        let MacroDef { params, rest_param, body, .. } = n.resolve_macro_fqs(&macro_ns, name)
          .ok_or_else(|| anyhow!("Failed to find macro definition for symbol: {}", name))?;
        let params = params.clone();
        let rest_param = rest_param.clone();
        let body = body.clone();

        // Hygiene is handled at parse time by the parser's quasiquote desugaring,
        // which qualifies bare template symbols to the macro's defining ns.
        // Args come in bare and are embedded as-is by `substitude` — no tagging
        // or post-eval qualification needed.
        self.gensyms.clear();
        let gensymed_body = self.replace_gensyms(&body);
        let expanded_macro = self.substitude(&gensymed_body, &params, &rest_param, args);
        let expr = evaluator.eval(n, &expanded_macro)?;
        self.expand(n, evaluator, expr)
    }

    fn expand_list(&mut self, ns: &mut Namespaces, evaluator: &mut dyn MacroEvaluator, exprs: Vec<SExpr>) -> Result<SExpr> {
        match &exprs[..] {
            [e] if is_quote(e) => Ok(SExpr::List(exprs)),
            [e, SExpr::Symbol(macro_ns, macro_name), SExpr::Vector(params), body]
                if is_defmacro(e) => self.define_macro(ns, macro_ns,
                        macro_name.to_string(), params.to_owned(), body.to_owned() ),
            // (macroexpand <form>) — a debugging primitive handled here, at the
            // expansion phase, rather than as a runtime fn. Fully expands <form>
            // and returns it as data (quoted), so the REPL prints the expansion
            // instead of evaluating it. The arg is normally quoted —
            // `(macroexpand '(when x y))` — so peel one `quote` layer to expand
            // the datum itself, not the `(quote ...)` wrapper.
            [SExpr::Symbol(mx_ns, mx_name), form]
                if mx_ns.is_empty() && mx_name == "macroexpand" => {
                let target = match form {
                    SExpr::List(xs) if xs.len() == 2 && is_quote(&xs[0]) => xs[1].clone(),
                    other => other.clone(),
                };
                let expanded = self.expand(ns, evaluator, target)?;
                Ok(SExpr::quoted(expanded))
            },
            [SExpr::Symbol(macro_ns, macro_sym), args @ ..] if if macro_ns.is_empty()  { ns.resolve_macro(macro_sym).is_some() } else {   ns.resolve_macro_fqs(macro_ns, macro_sym).is_some() } => 
                self.expand_macro(ns, evaluator, macro_ns, macro_sym, args), 
            _ => {
                let elems: Result<Vec<SExpr>> = exprs.into_iter().map(|e| self.expand(ns, evaluator,  e)).collect();
                Ok(SExpr::List(elems?))
            }  
        }
    }

    fn define_macro(&mut self, ns: &mut Namespaces, macro_ns:&str,  name: String, param_exprs: Vec<SExpr>, body: SExpr) -> Result<SExpr>  {
        let macro_name = name.clone();
        let mut params = Vec::new();
        let mut params_iter = param_exprs.iter().peekable(); 
        let mut rest_param = None;

        while let Some(p) = params_iter.next() {
            match p {
                SExpr::Symbol(ns, s) if ns.is_empty() && s == "&" => {
                    match params_iter.next() {
                        Some(SExpr::Symbol(ns, sym )) if !ns.is_empty() => bail!("Invalid macro parameter, only unqualified symbols are allowed. Got: {}/{}", ns, sym),
                        Some(SExpr::Symbol(_, rest_name)) => rest_param = Some(rest_name.clone()),
                        _ => bail!("Invalid defmacro params, & must be followed by single symbol")
                    }
                }
                SExpr::Symbol(ns, sym ) if !ns.is_empty() => bail!("Invalid macro parameter, only unqualified symbols are allowed. Got: {}/{}", ns, sym),                        
                SExpr::Symbol(_, s) => params.push(s.clone()),
                _ => bail!("Macro parameter must be a symbol, got: {:?}", p)
            }
        }

        let def = MacroDef { name, params, rest_param, body, ns: macro_ns.to_string() };
        let macro_ns = if macro_ns.is_empty() { ns.current_name.clone() } else { macro_ns.to_string() };
        ns.define_qualified_macro(&macro_ns, &macro_name, def);
       
        Ok(SExpr::quoted(SExpr::empty()))
    }

    fn substitude(&mut self, expr: &SExpr, params: &[String], rest_param: &Option<String>, args: &[SExpr]) -> SExpr {
        match expr {
            SExpr::Int(_) |
            SExpr::Float(_) |
            SExpr::Char(_) |
            SExpr::Bool(_) |
            SExpr::String(_) |
            SExpr::Keyword(_, _) |
            SExpr::BuiltinFn(_, _) | SExpr::Atom(_) => expr.clone(),
            SExpr::Symbol(ns, s) => {
                if let Some(i) = params.iter().position(|p| ns.is_empty() && p == s) {
                    SExpr::quoted(args[i].clone())
                } else if rest_param.as_deref() == Some(s.as_str()) && ns.is_empty() {
                    // &rest_param — bind rest of args to rest_param
                    let rest_args = &args[params.len()..];
                    SExpr::quoted(SExpr::list_of(rest_args))
                } else {
                    expr.clone()
                }
            }
            SExpr::List(sexprs) => SExpr::List(sexprs.iter().map(|e| self.substitude(e, params, rest_param, args)).collect()),
            SExpr::Vector(sexprs) => SExpr::Vector(sexprs.iter().map(|e| self.substitude(e, params, rest_param, args)).collect()),
            SExpr::Map(items) => SExpr::Map(items.into_iter()
                .map(|(k, v)| (self.substitude(k, params, rest_param, args), self.substitude(v, params, rest_param, args)))
                .collect()),
            SExpr::Set(sexprs) => SExpr::Set(sexprs.iter().map(|e| self.substitude(e, params, rest_param, args)).collect()),
        }
    }

    fn replace_gensyms(&mut self, expr: &SExpr) -> SExpr {
        match expr {
            SExpr::Symbol(_ns, s) if s.ends_with('#') => {
                let unique = self.gensyms.entry(s.clone()).or_insert_with(|| {
                    self.gensym_counter += 1;
                    format!("{}__{}", &s[..s.len()-1], self.gensym_counter)
                });
                // A gensym is a unique local introduced by the macro — it never
                // resolves through namespaces, so emit it UNQUALIFIED (drop the
                // ns that parse-time hygiene incidentally stamped onto the `t#`
                // template symbol). Keeping the defining-ns qualification broke
                // `(let [t# ...] ...)`: `emit_let` rejects qualified binding
                // names, and a defining-ns-qualified body reference fails to
                // resolve at a call site in a different namespace.
                SExpr::Symbol(String::new(), unique.clone())
            }
            SExpr::List(xs) => SExpr::List(xs.iter().map(|e| self.replace_gensyms(e)).collect()),
            SExpr::Vector(xs) => SExpr::Vector(xs.iter().map(|e| self.replace_gensyms(e)).collect()),
            SExpr::Map(pairs) => SExpr::Map(pairs.iter()
                .map(|(k, v)| (self.replace_gensyms(k), self.replace_gensyms(v))).collect()),
            SExpr::Set(xs) => SExpr::Set(xs.iter().map(|e| self.replace_gensyms(e)).collect()),
            _ => expr.clone(),
        }
    }
}



#[cfg(test)]
mod macro_expander_tests {
    use crate::{Backend, JitEvaluator, Tantalisp, ir::special_forms::{DO, IF, QUOTE}, lexer::tokenize, parser::parse};

    use super::*;

    fn source_to_ast(input: &str) -> Result<SExpr> {
        let tokens = tokenize(input)?;
        let ns = Namespaces::new_default();
        let mut ast = parse(&tokens[..], &ns)?;
        Ok(ast.remove(0))
    }

    fn new_lisp() -> Tantalisp<'static> {
        Tantalisp::new_without_prelude(false, false, false)
            .expect("Failed Tantalisp::new_without_prelude ")
    }

    fn new_jit<'a, 'l>(t: &'a mut Tantalisp<'l>) -> JitEvaluator<'a, 'l> {
        // let mut t = Tantalisp::new(false, false, false).expect("Failed to init Tantalisp");
        let tantalisp_ptr =  t as *mut Tantalisp as *mut std::ffi::c_void;
        match &mut t.backend {
            Backend::Jit { codegen, cs, jit } => 
                JitEvaluator { codegen, cs, jit, tantalisp_ptr },
            Backend::Interpreted(_) => panic!("new_jit called on interpreted backend"),
        }
        
    }

    #[test]
    fn test_when() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();
        

        let expr = source_to_ast("(defmacro when [p x] (list 'if p x '()))").expect("failed to parse");
        e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        let expr = source_to_ast("(when (> 2 1) 42)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");

        // Auto-quoting: args stay as syntax trees
        // (list 'if '(> 2 1) '42 '()) => (if (> 2 1) 42 ())
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::Int(2), SExpr::Int(1)]),
            SExpr::Int(42),
            SExpr::List(vec![]),
        ]));
    }

    #[test]
    fn test_defmacro_returns_nil() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = source_to_ast("(defmacro nop [x] x)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        // defmacro returns quoted empty list (nil)
        assert_eq!(result, SExpr::quoted(SExpr::empty()));
        assert!(ns.resolve_macro("nop").is_some());
    }

    #[test]
    fn test_identity_macro() {
        // Simplest possible macro — just returns its argument
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = source_to_ast("(defmacro identity [x] x)").expect("failed to parse");
        e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        // (identity 42) — body is just `x`, substitution produces '42,
        // JIT evaluates '42 → 42
        let expr = source_to_ast("(identity 42)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");
        assert_eq!(result, SExpr::Int(42));
    }

    #[test]
    fn test_unless() {
        // (unless pred body) → (if pred '() body)
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = source_to_ast("(defmacro unless [p x] (list 'if p '() x))").expect("failed to parse");
        e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        let expr = source_to_ast("(unless (> 1 2) 99)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");

        // Auto-quoting: args stay as syntax trees
        // (list 'if '(> 1 2) '() '99) => (if (> 1 2) () 99)
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::Int(1), SExpr::Int(2)]),
            SExpr::List(vec![]),
            SExpr::Int(99),
        ]));
    }

    #[test]
    fn test_non_macro_list_passes_through() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        // (+ 1 2) is not a macro — should pass through unchanged
        let expr = source_to_ast("(+ 1 2)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("+"),
            SExpr::Int(1),
            SExpr::Int(2),
        ]));
    }

    #[test]
    fn test_macro_in_nested_position() {
        // Macro call inside a larger expression
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = source_to_ast("(defmacro const42 [] (list '+ 40 2))").expect("failed to parse");
        e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        // (def x (const42)) — macro in value position
        let expr = source_to_ast("(def x (const42))").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("x"),
            SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(40), SExpr::Int(2)]),
        ]));
    }

    #[test]
    fn test_macro_with_list_construction() {
        // Macro that builds a def expression
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = source_to_ast("(defmacro defconst [name val] (list 'def name val))").expect("failed to parse");
        e.expand(&mut ns, &mut jit, expr).expect("macro definition");

        let expr = source_to_ast("(defconst x 42)").expect("failed to parse");
        let result = e.expand(&mut ns, &mut jit, expr).expect("failed to expand");

        // name and val are evaluated by JIT: Symbol("x") → error (undefined)
        // Actually 'x' needs to be quoted in the macro call for this to work.
        // With eager evaluation, bare symbols get looked up.
        // This test documents the current behavior — args are evaluated.
        // For this pattern to work properly, we need quasiquote (Phase 2).
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("x"),
            SExpr::Int(42),
        ]));
    }

    #[test]
    fn test_scalar_passthrough() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        assert_eq!(e.expand(&mut ns, &mut jit, SExpr::Int(42)).unwrap(), SExpr::Int(42));
        assert_eq!(e.expand(&mut ns, &mut jit, SExpr::Bool(true)).unwrap(), SExpr::Bool(true));
        assert_eq!(e.expand(&mut ns, &mut jit, SExpr::String("hi".to_string())).unwrap(), SExpr::String("hi".to_string()));
        assert_eq!(e.expand(&mut ns, &mut jit, SExpr::symbol("foo")).unwrap(), SExpr::symbol("foo"));
    }

    #[test]
    fn test_quoted_passthrough() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let expr = SExpr::quoted(SExpr::symbol("hello"));
        let result = e.expand(&mut ns, &mut jit, expr.clone()).unwrap();
        assert_eq!(result, expr);
    }

    // ===== Quasiquote-based macros =====

    /// Helper: define a macro and expand an expression in one step.
    fn expand_with_macro(macro_def: &str, expr: &str) -> SExpr {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let def = source_to_ast(macro_def).expect("failed to parse macro def");
        e.expand(&mut ns, &mut jit, def).expect("macro definition failed");

        let input = source_to_ast(expr).expect("failed to parse expression");
        e.expand(&mut ns, &mut jit, input).expect("macro expansion failed")
    }

    // ----- when -----

    // ===== Seam probes for procedural `defn` (Option B) =====

    #[test]
    fn probe_computed_unquote_first() {
        // ~(first xs) — a computed expression over a param (NOT a nested unquote).
        // This is the parser.rs:922 question: does `~(<fn> <param>)` work?
        let result = expand_with_macro(
            "(defmacro firstsym [xs] `(quote ~(first xs)))",
            "(firstsym (a b c))",
        );
        // expect (quote a)
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(QUOTE),
            SExpr::symbol("a"),
        ]));
    }

    #[test]
    fn probe_computed_unquote_first_rest() {
        // ~(first (rest xs)) — nested calls over a param.
        let result = expand_with_macro(
            "(defmacro secondsym [xs] `(quote ~(first (rest xs))))",
            "(secondsym (a b c))",
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(QUOTE),
            SExpr::symbol("b"),
        ]));
    }

    #[test]
    fn probe_unquote_splice_computed() {
        // ~@(rest xs) — splice a computed list. This is what a procedural defn
        // needs for the body forms.
        let result = expand_with_macro(
            "(defmacro tailcall [xs] `(do ~@(rest xs)))",
            "(tailcall (f a b))",
        );
        // expect (do a b)
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(DO),
            SExpr::symbol("a"),
            SExpr::symbol("b"),
        ]));
    }

    #[test]
    fn a_map_argument_with_a_symbol_key_is_an_error() {
        // A symbol key used to come back as the string "a": the runtime map
        // stored it as `MapKey::String`. It is refused now.
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let def = source_to_ast("(defmacro idm [m] `(quote ~m))").expect("failed to parse");
        e.expand(&mut ns, &mut jit, def).expect("macro definition");

        let err = e.expand(&mut ns, &mut jit, source_to_ast("(idm {a b})").unwrap())
            .expect_err("a symbol key must be refused");
        assert!(err.to_string().contains("Symbol") && err.to_string().contains("map key"), "got: {err}");

        let kept = e.expand(&mut ns, &mut jit, source_to_ast("(idm {:a b})").unwrap()).unwrap();
        assert_eq!(kept, SExpr::list_of(&[
            SExpr::symbol(QUOTE),
            SExpr::Map(vec![(SExpr::Keyword(String::new(), "a".into()), SExpr::symbol("b"))]),
        ]));
    }

    #[test]
    fn probe_quoted_set_roundtrip() {
        // Companion to the map fix: quoting a set must also lower + round-trip.
        let result = expand_with_macro(
            "(defmacro ids [s] `(quote ~s))",
            "(ids #{1 2})",
        );
        match result {
            SExpr::List(ref xs) if xs.len() == 2 => match &xs[1] {
                SExpr::Set(elems) => assert_eq!(elems.len(), 2),
                other => panic!("expected Set, got {:?}", other),
            },
            other => panic!("expected (quote #{{...}}), got {:?}", other),
        }
    }

    #[test]
    fn probe_branching_macro_body() {
        // A macro body that BRANCHES at expansion time (if over a predicate on a
        // substituted arg) and returns different forms. Uses existing `=` to
        // isolate "does branching work" from "does map? exist".
        let def = "(defmacro pick [n a b] (if (= n 0) `(took-zero ~a) `(took-other ~b)))";
        // bare template heads are qualified to the macro's ns (hygiene); the
        // unquoted args (~a/~b) come from the caller and stay bare.
        let zero = expand_with_macro(def, "(pick 0 x y)");
        assert_eq!(zero, SExpr::list_of(&[SExpr::qualified_symbol("user", "took-zero"), SExpr::symbol("x")]));
        let other = expand_with_macro(def, "(pick 1 x y)");
        assert_eq!(other, SExpr::list_of(&[SExpr::qualified_symbol("user", "took-other"), SExpr::symbol("y")]));
    }

    #[test]
    fn test_when_quasiquote() {
        // (when test body) → (if test body nil)
        let result = expand_with_macro(
            "(defmacro when [test body] `(if ~test ~body nil))",
            "(when (> x 0) (print x))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("print"), SExpr::symbol("x")]),
            SExpr::symbol("nil"),
        ]));
    }

    #[test]
    fn test_when_with_literal_body() {
        let result = expand_with_macro(
            "(defmacro when [test body] `(if ~test ~body nil))",
            "(when true 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::Bool(true),
            SExpr::Int(42),
            SExpr::symbol("nil"),
        ]));
    }

    // ----- gensy ----- 

    #[test]
    fn test_gensym_or_no_double_eval() {
        // or with gensym — a is evaluated once
        let result = expand_with_macro(
            "(defmacro or [a b] `(let [t# ~a] (if t# t# ~b)))",
            "(or (expensive) fallback)"
        );
        // t# should become a unique symbol like t__1, emitted UNQUALIFIED — a
        // gensym is a unique local and never resolves through namespaces.
        match &result {
            SExpr::List(items) => {
                assert_eq!(items[0], SExpr::symbol("let"));
                // The binding vector should have a gensym'd name
                if let SExpr::Vector(bindings) = &items[1] {
                    if let SExpr::Symbol(ns, name) = &bindings[0] {
                        assert_eq!(ns, "", "gensym must be unqualified");
                        assert!(name.starts_with("t__"), "expected gensym, got: {}", name);
                    }
                }
            }
            _ => panic!("expected list"),
        }
    }

    #[test]
    fn test_gensym_consistent_within_expansion() {
        // All occurrences of t# within one expansion get the same generated name
        let result = expand_with_macro(
            "(defmacro or [a b] `(let [t# ~a] (if t# t# ~b)))",
            "(or x y)"
        );
        // (let [t__N x] (if t__N t__N y)) — extract the gensym and check consistency.
        // Gensym is emitted unqualified (empty ns).
        if let SExpr::List(items) = &result {
            let bindings = match &items[1] { SExpr::Vector(v) => v, _ => panic!("expected vector") };
            let gensym_name = match &bindings[0] {
                SExpr::Symbol(ns, s) if ns.is_empty() => s.clone(),
                _ => panic!("expected unqualified gensym symbol"),
            };
            assert!(gensym_name.starts_with("t__"), "expected gensym, got: {}", gensym_name);

            // The if branch should use the same gensym (also unqualified)
            let qualified = SExpr::Symbol(String::new(), gensym_name.clone());
            if let SExpr::List(if_items) = &items[2] {
                assert_eq!(if_items[0], SExpr::symbol(IF));
                assert_eq!(if_items[1], qualified, "condition should match binding");
                assert_eq!(if_items[2], qualified, "then branch should match binding");
                // `y` came from a ~unquote arg — stays bare.
                assert_eq!(if_items[3], SExpr::symbol("y"));
            } else { panic!("expected if list"); }
        } else { panic!("expected let list"); }
    }

    #[test]
    fn test_gensym_different_across_expansions() {
        // Each expansion gets a different gensym — no collisions
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();


        let def = source_to_ast("(defmacro or [a b] `(let [t# ~a] (if t# t# ~b)))").unwrap();
        e.expand(&mut ns, &mut jit, def).unwrap();

        let r1 = e.expand(&mut ns, &mut jit, source_to_ast("(or a b)").unwrap()).unwrap();
        let r2 = e.expand(&mut ns, &mut jit, source_to_ast("(or c d)").unwrap()).unwrap();

        // Extract gensym name from each expansion's let binding.
        // Gensyms are emitted unqualified (empty ns).
        let get_gensym = |result: &SExpr| -> String {
            if let SExpr::List(items) = result {
                if let SExpr::Vector(bindings) = &items[1] {
                    if let SExpr::Symbol(ns, s) = &bindings[0] {
                        assert_eq!(ns, "", "gensym must be unqualified");
                        return s.clone();
                    }
                }
            }
            panic!("unexpected expansion shape");
        };

        let g1 = get_gensym(&r1);
        let g2 = get_gensym(&r2);
        assert!(g1.starts_with("t__"), "expected gensym, got: {}", g1);
        assert!(g2.starts_with("t__"), "expected gensym, got: {}", g2);
        assert_ne!(g1, g2, "different expansions must produce different gensyms");
    }

    // ----- unless -----

    #[test]
    fn test_unless_quasiquote() {
        // (unless test body) → (if test nil body)
        let result = expand_with_macro(
            "(defmacro unless [test body] `(if ~test nil ~body))",
            "(unless (empty? xs) (first xs))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol("empty?"), SExpr::symbol("xs")]),
            SExpr::symbol("nil"),
            SExpr::list_of(&[SExpr::symbol("first"), SExpr::symbol("xs")]),
        ]));
    }

    // ----- and -----

    #[test]
    fn test_and_both_exprs() {
        // (and a b) → (if a b false)
        let result = expand_with_macro(
            "(defmacro and [a b] `(if ~a ~b false))",
            "(and (> x 0) (< x 100))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("<"), SExpr::symbol("x"), SExpr::Int(100)]),
            SExpr::Bool(false),
        ]));
    }

    #[test]
    fn test_and_with_literals() {
        let result = expand_with_macro(
            "(defmacro and [a b] `(if ~a ~b false))",
            "(and true false)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::Bool(true),
            SExpr::Bool(false),
            SExpr::Bool(false),
        ]));
    }

    // ----- or -----

    #[test]
    fn test_or_both_exprs() {
        // (or a b) → (if a a b) — note: evaluates a twice (needs gensym to fix)
        let result = expand_with_macro(
            "(defmacro or [a b] `(if ~a ~a ~b))",
            "(or (> x 0) (< x 100))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("<"), SExpr::symbol("x"), SExpr::Int(100)]),
        ]));
    }

    #[test]
    fn test_or_with_literals() {
        let result = expand_with_macro(
            "(defmacro or [a b] `(if ~a ~a ~b))",
            "(or false 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::Bool(false),
            SExpr::Bool(false),
            SExpr::Int(42),
        ]));
    }

    // ----- defn -----

    #[test]
    fn test_defn_simple() {
        // (defn name params body) → (def name (fn params body))
        let result = expand_with_macro(
            "(defmacro defn [name params body] `(def ~name (fn ~params ~body)))",
            "(defn inc [x] (+ x 1))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("inc"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::Int(1)]),
            ]),
        ]));
    }

    #[test]
    fn test_defn_multiple_params() {
        let result = expand_with_macro(
            "(defmacro defn [name params body] `(def ~name (fn ~params ~body)))",
            "(defn add [a b] (+ a b))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("add"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("a"), SExpr::symbol("b")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("a"), SExpr::symbol("b")]),
            ]),
        ]));
    }

    #[test]
    fn test_defn_recursive() {
        // defn should work for recursive functions
        let result = expand_with_macro(
            "(defmacro defn [name params body] `(def ~name (fn ~params ~body)))",
            "(defn fact [n] (if (<= n 1) 1 (* n (fact (- n 1)))))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("fact"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("n")]),
                SExpr::list_of(&[
                    SExpr::symbol(IF),
                    SExpr::list_of(&[SExpr::symbol("<="), SExpr::symbol("n"), SExpr::Int(1)]),
                    SExpr::Int(1),
                    SExpr::list_of(&[
                        SExpr::symbol("*"),
                        SExpr::symbol("n"),
                        SExpr::list_of(&[
                            SExpr::symbol("fact"),
                            SExpr::list_of(&[SExpr::symbol("-"), SExpr::symbol("n"), SExpr::Int(1)]),
                        ]),
                    ]),
                ]),
            ]),
        ]));
    }

    // ----- defconst (list-based, no quasiquote) -----

    #[test]
    fn test_defconst_with_auto_quoting() {
        // This previously required quasiquote but now works with auto-quoting
        let result = expand_with_macro(
            "(defmacro defconst [name val] (list 'def name val))",
            "(defconst x 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("x"),
            SExpr::Int(42),
        ]));
    }

    // ----- nested macro expansion -----

    #[test]
    fn test_nested_when_in_defn() {
        // Define both macros, then use one inside the other
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();


        let def1 = source_to_ast("(defmacro when [test body] `(if ~test ~body nil))").unwrap();
        e.expand(&mut ns, &mut jit, def1).unwrap();

        let def2 = source_to_ast("(defmacro defn [name params body] `(def ~name (fn ~params ~body)))").unwrap();
        e.expand(&mut ns, &mut jit, def2).unwrap();

        // (defn abs [x] (when (> x 0) x)) should expand both macros
        let input = source_to_ast("(defn abs [x] (when (> x 0) x))").unwrap();
        let result = e.expand(&mut ns, &mut jit, input).unwrap();

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("abs"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[
                    SExpr::symbol(IF),
                    SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
                    SExpr::symbol("x"),
                    SExpr::symbol("nil"),
                ]),
            ]),
        ]));
    }

    #[test]
    fn test_and_in_when() {
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();


        let def1 = source_to_ast("(defmacro and [a b] `(if ~a ~b false))").unwrap();
        e.expand(&mut ns, &mut jit, def1).unwrap();

        let def2 = source_to_ast("(defmacro when [test body] `(if ~test ~body nil))").unwrap();
        e.expand(&mut ns, &mut jit, def2).unwrap();

        // (when (and a b) x) → (if (if a b false) x nil)
        let input = source_to_ast("(when (and p q) 42)").unwrap();
        let result = e.expand(&mut ns, &mut jit, input).unwrap();

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[
                SExpr::symbol(IF),
                SExpr::symbol("p"),
                SExpr::symbol("q"),
                SExpr::Bool(false),
            ]),
            SExpr::Int(42),
            SExpr::symbol("nil"),
        ]));
    }

    // ===== Variadic macros (& rest) =====

    // ----- when (variadic) -----

    #[test]
    fn test_when_multi_body() {
        let result = expand_with_macro(
            "(defmacro when [test & body] `(if ~test (do ~@body) nil))",
            "(when (> x 0) (println x) (+ x 1))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[
                SExpr::symbol("do"),
                SExpr::list_of(&[SExpr::symbol("println"), SExpr::symbol("x")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::Int(1)]),
            ]),
            SExpr::symbol("nil"),
        ]));
    }

    #[test]
    fn test_when_single_body() {
        // Single body expression — splice should still work
        let result = expand_with_macro(
            "(defmacro when [test & body] `(if ~test (do ~@body) nil))",
            "(when true 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::Bool(true),
            SExpr::list_of(&[SExpr::symbol("do"), SExpr::Int(42)]),
            SExpr::symbol("nil"),
        ]));
    }

    #[test]
    fn test_when_no_body() {
        let result = expand_with_macro(
            "(defmacro when [test & body] `(if ~test (do ~@body) nil))",
            "(when true)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::Bool(true),
            SExpr::list_of(&[SExpr::symbol("do")]),
            SExpr::symbol("nil"),
        ]));
    }

    // ----- unless (variadic) -----

    #[test]
    fn test_unless_multi_body() {
        let result = expand_with_macro(
            "(defmacro unless [test & body] `(if ~test nil (do ~@body)))",
            "(unless (empty? xs) (println xs) (first xs))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol("empty?"), SExpr::symbol("xs")]),
            SExpr::symbol("nil"),
            SExpr::list_of(&[
                SExpr::symbol("do"),
                SExpr::list_of(&[SExpr::symbol("println"), SExpr::symbol("xs")]),
                SExpr::list_of(&[SExpr::symbol("first"), SExpr::symbol("xs")]),
            ]),
        ]));
    }

    // ----- comment -----

    #[test]
    fn test_comment_discards_body() {
        let result = expand_with_macro(
            "(defmacro comment [& body] nil)",
            "(comment (launch-missiles) (delete-everything))"
        );
        // The `nil` SYMBOL, not an empty list. They were the same thing until
        // phase 2 gave `'()` its own value; a macro returning nil now has to
        // round-trip AS nil, or `(comment …)`/`(cond)`/`(or)` silently expand
        // to `()` — which is truthy.
        assert_eq!(result, SExpr::symbol("nil"));
    }

    #[test]
    fn test_comment_no_args() {
        let result = expand_with_macro(
            "(defmacro comment [& body] nil)",
            "(comment)"
        );
        assert_eq!(result, SExpr::symbol("nil"));
    }

    // ----- if-not -----

    #[test]
    fn test_if_not() {
        let result = expand_with_macro(
            "(defmacro if-not [test then else] `(if ~test ~else ~then))",
            "(if-not (empty? xs) (first xs) 0)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol(IF),
            SExpr::list_of(&[SExpr::symbol("empty?"), SExpr::symbol("xs")]),
            SExpr::Int(0),
            SExpr::list_of(&[SExpr::symbol("first"), SExpr::symbol("xs")]),
        ]));
    }

    // ----- defn (variadic body via do) -----

    #[test]
    fn test_defn_multi_body() {
        let result = expand_with_macro(
            "(defmacro defn [name params & body] `(def ~name (fn ~params ~@body)))",
            "(defn greet [x] (println x) (+ x 1))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("greet"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[SExpr::symbol("println"), SExpr::symbol("x")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::Int(1)]),
            ]),
        ]));
    }

    // ----- and / or / cond (recursive variadic) -----
    // NOTE: Fully recursive variadic macros (and, or, cond) need multi-arity
    // dispatch — different behavior for 0, 1, and N args. Our macro system
    // doesn't support this yet (calling a macro with fewer args than positional
    // params crashes). The 2-arg non-recursive versions work fine (tested above).
    // These tests document the limitation:

    #[test]
    #[ignore = "recursive variadic macros need multi-arity dispatch (0-arg base case)"]
    fn test_and_variadic_recursive() {
        // (and a b c) should expand to nested ifs
        // Blocked: (and) with 0 args panics — no base case
        let _result = expand_with_macro(
            "(defmacro and [a & rest] `(if ~a (and ~@rest) false))",
            "(and p q r)"
        );
    }

    #[test]
    #[ignore = "recursive variadic macros need multi-arity dispatch (0-arg base case)"]
    fn test_or_variadic_recursive() {
        let _result = expand_with_macro(
            "(defmacro or [a & rest] `(if ~a ~a (or ~@rest)))",
            "(or x y z)"
        );
    }

    #[test]
    #[ignore = "recursive variadic macros need multi-arity dispatch (0-arg base case)"]
    fn test_cond() {
        let _result = expand_with_macro(
            "(defmacro cond [test expr & rest] `(if ~test ~expr (cond ~@rest)))",
            "(cond (> x 0) 1 (< x 0) -1)"
        );
    }

    // ----- splice in various positions -----

    #[test]
    fn test_splice_at_start() {
        // ~@ at the start of a quasiquoted list
        let result = expand_with_macro(
            "(defmacro wrap [& body] `(do ~@body))",
            "(wrap 1 2 3)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("do"),
            SExpr::Int(1), SExpr::Int(2), SExpr::Int(3),
        ]));
    }

    #[test]
    fn test_splice_with_empty_rest() {
        let result = expand_with_macro(
            "(defmacro wrap [& body] `(do ~@body))",
            "(wrap)"
        );
        assert_eq!(result, SExpr::list_of(&[SExpr::symbol("do")]));
    }

    #[test]
    fn test_mixed_positional_and_rest() {
        // First arg is positional, rest are variadic
        let result = expand_with_macro(
            "(defmacro log [level & msgs] `(println ~level ~@msgs))",
            "(log 1 a b c)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("println"),
            SExpr::Int(1),
            SExpr::symbol("a"), SExpr::symbol("b"), SExpr::symbol("c"),
        ]));
    }

    // ===== Macros that use let =====

    #[test]
    fn test_when_let() {
        // (when-let [x expr] & body) → (let [x expr] (when x body...))
        // Uses list-based construction because quasiquote can't do nested ~(nth ~bindings 0)
        let mut e = MacroExpander::new();
        let mut t = new_lisp();
        let mut jit = new_jit(&mut t);
        let mut ns = Namespaces::new_default();

        let def1 = source_to_ast("(defmacro when [test & body] `(if ~test (do ~@body) nil))").unwrap();
        e.expand(&mut ns, &mut jit, def1).unwrap();

        let def2 = source_to_ast(
            "(defmacro when-let [bindings & body] (list 'let bindings (cons 'when (cons (nth bindings 0) body))))"
        ).unwrap();
        e.expand(&mut ns, &mut jit, def2).unwrap();

        let input = source_to_ast("(when-let [x (find item)] (println x) x)").unwrap();
        let result = e.expand(&mut ns, &mut jit, input).unwrap();

        // Expands to: (let [x (find item)] (if x (do (println x) x) nil))
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("let"),
            SExpr::vector_of(&[SExpr::symbol("x"), SExpr::list_of(&[SExpr::symbol("find"), SExpr::symbol("item")])]),
            SExpr::list_of(&[
                SExpr::symbol(IF),
                SExpr::symbol("x"),
                SExpr::list_of(&[
                    SExpr::symbol("do"),
                    SExpr::list_of(&[SExpr::symbol("println"), SExpr::symbol("x")]),
                    SExpr::symbol("x"),
                ]),
                SExpr::symbol("nil"),
            ]),
        ]));
    }

    #[test]
    fn test_if_let() {
        // (if-let [x expr] then else) → (let [x expr] (if x then else))
        let result = expand_with_macro(
            "(defmacro if-let [bindings then else] (list 'let bindings (list 'if (nth bindings 0) then else)))",
            "(if-let [x (find item)] (use x) default)"
        );

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("let"),
            SExpr::vector_of(&[SExpr::symbol("x"), SExpr::list_of(&[SExpr::symbol("find"), SExpr::symbol("item")])]),
            SExpr::list_of(&[
                SExpr::symbol(IF),
                SExpr::symbol("x"),
                SExpr::list_of(&[SExpr::symbol("use"), SExpr::symbol("x")]),
                SExpr::symbol("default"),
            ]),
        ]));
    }

}