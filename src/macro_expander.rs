use std::collections::HashMap;

use crate::{MacroEvaluator, parser::SExpr};
use anyhow::{Result, bail, anyhow};

pub struct MacroExpander {
    pub macro_table: HashMap<String, MacroDef>,
}

struct MacroDef {
    pub name: String,
    pub params: Vec<String>,
    pub rest_param: Option<String>,
    pub body: SExpr
}

impl MacroExpander {
    pub fn new() -> MacroExpander {
        MacroExpander { macro_table: HashMap::new() }
    }

    pub fn expand(&mut self, evaluator: &mut dyn MacroEvaluator, expr: SExpr) -> Result<SExpr> {
        match expr {
            SExpr::Int(_) | 
            SExpr::Bool(_)|
            SExpr::String(_) => Ok(expr),
            SExpr::Symbol(s) => Ok(SExpr::Symbol(s)),
            SExpr::Vector(sexprs) =>  {
              let elems: Result<Vec<SExpr>> = sexprs.into_iter().map(|e| self.expand( evaluator, e)).collect();
              Ok(SExpr::Vector(elems?))
            },
            SExpr::Map(pairs) => {
                let elems: Result<Vec<(SExpr, SExpr)>> = pairs.into_iter()
                    .map(|(k, v)| Ok((self.expand(evaluator,  k)?, self.expand(evaluator,  v)?)))
                    .collect();
                Ok(SExpr::Map(elems?))
            },
            SExpr::Set(elems) => {
                let elems: Result<Vec<SExpr>> = elems.into_iter().map(|e| self.expand( evaluator, e)).collect();
                Ok(SExpr::Set(elems?))
            },
            SExpr::Quoted(_) => Ok(expr.clone()),
            SExpr::List(sexprs) => {
                self.expand_list(evaluator, sexprs)
            },
            SExpr::BuiltinFn(_, _) => Ok(expr.clone()),
        }
    }

    fn expand_macro(&mut self, evaluator: &mut dyn MacroEvaluator, name: &String, args: &[SExpr]) -> Result<SExpr> {
        let MacroDef { params, rest_param, body, .. } = self.macro_table.get(name)
          .ok_or_else(|| anyhow!("Failed to find macro definition for symbol: {}", name))?;
        let params = params.clone();
        let rest_param = rest_param.clone();
        let body = body.clone();

        let expanded_macro = substitude(&body, &params, &rest_param, args);
        let expr = evaluator.eval(&expanded_macro)?;
        self.expand(evaluator, expr)
    }



    fn expand_list(&mut self, evaluator: &mut dyn MacroEvaluator, exprs: Vec<SExpr>) -> Result<SExpr> {
        match &exprs[..] {
            [SExpr::Symbol(fn_sym), SExpr::Symbol(macro_name), SExpr::Vector(params), body] 
                if fn_sym == "defmacro" => self.define_macro(
                        macro_name.to_string(), params.to_owned(), body.to_owned() ),
            [SExpr::Symbol(macro_sym), args @ ..] if self.macro_table.get(macro_sym).is_some() => 
                self.expand_macro(evaluator, macro_sym, args), 
            _ => {
                let elems: Result<Vec<SExpr>> = exprs.into_iter().map(|e| self.expand(evaluator,  e)).collect();
                Ok(SExpr::List(elems?))
            }  
        }
    }

    fn define_macro(&mut self, name: String, param_exprs: Vec<SExpr>, body: SExpr) -> Result<SExpr>  {
        let macro_name = name.clone();
        let mut params = Vec::new();
        let mut params_iter = param_exprs.iter().peekable(); 
        let mut rest_param = None;

        while let Some(p) = params_iter.next() {
            match p {
                SExpr::Symbol(s) if s == "&" => {
                    match params_iter.next() {
                        Some(SExpr::Symbol(rest_name)) => rest_param = Some(rest_name.clone()),
                        _ => bail!("Invalid defmacro params, & must be followed by single symbol")
                    }
                }
                SExpr::Symbol(s) => params.push(s.clone()),
                _ => bail!("Macro parameter must be a symbol, got: {:?}", p)
            }
        }

        let def = MacroDef { name, params, rest_param, body };
        self.macro_table.insert(macro_name, def); 

        Ok(SExpr::Quoted(Box::new(SExpr::empty())))
    }
}

fn substitude(expr: &SExpr, params: &[String], rest_param: &Option<String>, args: &[SExpr]) -> SExpr {
    match expr {
        SExpr::Int(_) | 
        SExpr::Bool(_) |
        SExpr::String(_) | 
        SExpr::Quoted(_) | 
        SExpr::BuiltinFn(_, _) => expr.clone(),
        SExpr::Symbol(s) => {
            if let Some(i) = params.iter().position(|p| p == s) {
                SExpr::Quoted(Box::new(args[i].clone()))
            } else if rest_param.as_deref() == Some(s.as_str()) {
                // &rest_param - bind rest of args to rest_param 
                let rest_args = &args[params.len()..];
                SExpr::Quoted(Box::new(SExpr::list_of(rest_args)))
            } else {
                expr.clone()
            }
        }
        
        SExpr::List(sexprs) => SExpr::List(sexprs.iter().map(|e| substitude(e, params, rest_param, args)).collect()),
        SExpr::Vector(sexprs) => SExpr::Vector(sexprs.iter().map(|e| substitude(e, params, rest_param, args)).collect()),
        SExpr::Map(items) => SExpr::Map(items.into_iter()
                                                    .map(|(k, v)| 
                                                        (substitude(k, params, rest_param, args), 
                                                            substitude(v, params, rest_param, args)))
                                                    .collect()),
        SExpr::Set(sexprs) => SExpr::Set(sexprs.iter().map(|e| substitude(e, params, rest_param, args)).collect()),
    }
}


#[cfg(test)]
mod macro_expander_tests {
    use inkwell::context::Context;

    use crate::{codegen::CodeGen, lexer::tokenize, parser::parse};

    use super::*;

    fn source_to_ast(input: &str ) -> Result<SExpr> {
        let tokens = tokenize(input)?;
        let mut ast = parse(&tokens[..])?;

        Ok(ast.remove(0))
    }

    #[test]
    fn test_when() {
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro when [p x] (list 'if p x '()))").expect("failed to parse");
        e.expand(&mut codegen, expr).expect("macro definition");

        let expr = source_to_ast("(when (> 2 1) 42)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");

        // Auto-quoting: args stay as syntax trees
        // (list 'if '(> 2 1) '42 '()) => (if (> 2 1) 42 ())
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::Int(2), SExpr::Int(1)]),
            SExpr::Int(42),
            SExpr::List(vec![]),
        ]));
    }

    #[test]
    fn test_defmacro_returns_nil() {
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro nop [x] x)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("macro definition");

        // defmacro returns quoted empty list (nil)
        assert_eq!(result, SExpr::Quoted(Box::new(SExpr::empty())));
        assert!(e.macro_table.contains_key("nop"));
    }

    #[test]
    fn test_identity_macro() {
        // Simplest possible macro — just returns its argument
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro identity [x] x)").expect("failed to parse");
        e.expand(&mut codegen, expr).expect("macro definition");

        // (identity 42) — body is just `x`, substitution produces '42,
        // JIT evaluates '42 → 42
        let expr = source_to_ast("(identity 42)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");
        assert_eq!(result, SExpr::Int(42));
    }

    #[test]
    fn test_unless() {
        // (unless pred body) → (if pred '() body)
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro unless [p x] (list 'if p '() x))").expect("failed to parse");
        e.expand(&mut codegen, expr).expect("macro definition");

        let expr = source_to_ast("(unless (> 1 2) 99)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");

        // Auto-quoting: args stay as syntax trees
        // (list 'if '(> 1 2) '() '99) => (if (> 1 2) () 99)
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::Int(1), SExpr::Int(2)]),
            SExpr::List(vec![]),
            SExpr::Int(99),
        ]));
    }

    #[test]
    fn test_non_macro_list_passes_through() {
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        // (+ 1 2) is not a macro — should pass through unchanged
        let expr = source_to_ast("(+ 1 2)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");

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
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro const42 [] (list '+ 40 2))").expect("failed to parse");
        e.expand(&mut codegen, expr).expect("macro definition");

        // (def x (const42)) — macro in value position
        let expr = source_to_ast("(def x (const42))").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");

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
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = source_to_ast("(defmacro defconst [name val] (list 'def name val))").expect("failed to parse");
        e.expand(&mut codegen, expr).expect("macro definition");

        let expr = source_to_ast("(defconst x 42)").expect("failed to parse");
        let result = e.expand(&mut codegen, expr).expect("failed to expand");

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
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        assert_eq!(e.expand(&mut codegen, SExpr::Int(42)).unwrap(), SExpr::Int(42));
        assert_eq!(e.expand(&mut codegen, SExpr::Bool(true)).unwrap(), SExpr::Bool(true));
        assert_eq!(e.expand(&mut codegen, SExpr::String("hi".to_string())).unwrap(), SExpr::String("hi".to_string()));
        assert_eq!(e.expand(&mut codegen, SExpr::symbol("foo")).unwrap(), SExpr::symbol("foo"));
    }

    #[test]
    fn test_quoted_passthrough() {
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let expr = SExpr::Quoted(Box::new(SExpr::symbol("hello")));
        let result = e.expand(&mut codegen, expr.clone()).unwrap();
        assert_eq!(result, expr);
    }

    // ===== Quasiquote-based macros =====

    /// Helper: define a macro and expand an expression in one step.
    fn expand_with_macro(macro_def: &str, expr: &str) -> SExpr {
        let mut e = MacroExpander::new();
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let def = source_to_ast(macro_def).expect("failed to parse macro def");
        e.expand(&mut codegen, def).expect("macro definition failed");

        let input = source_to_ast(expr).expect("failed to parse expression");
        e.expand(&mut codegen, input).expect("macro expansion failed")
    }

    // ----- when -----

    #[test]
    fn test_when_quasiquote() {
        // (when test body) → (if test body nil)
        let result = expand_with_macro(
            "(defmacro when [test body] `(if ~test ~body nil))",
            "(when (> x 0) (print x))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("print"), SExpr::symbol("x")]),
            SExpr::symbol("nil"),
        ]));
    }

    #[test]
    fn test_when_with_literal_body() {
        let result = expand_with_macro(
            "(defmacro when [test body] `(if ~test ~body nil))",
            "(when :true 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::Bool(true),
            SExpr::Int(42),
            SExpr::symbol("nil"),
        ]));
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
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol("empty?"), SExpr::symbol("xs")]),
            SExpr::symbol("nil"),
            SExpr::list_of(&[SExpr::symbol("first"), SExpr::symbol("xs")]),
        ]));
    }

    // ----- and -----

    #[test]
    fn test_and_both_exprs() {
        // (and a b) → (if a b :false)
        let result = expand_with_macro(
            "(defmacro and [a b] `(if ~a ~b :false))",
            "(and (> x 0) (< x 100))"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("<"), SExpr::symbol("x"), SExpr::Int(100)]),
            SExpr::Bool(false),
        ]));
    }

    #[test]
    fn test_and_with_literals() {
        let result = expand_with_macro(
            "(defmacro and [a b] `(if ~a ~b :false))",
            "(and :true :false)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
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
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
            SExpr::list_of(&[SExpr::symbol("<"), SExpr::symbol("x"), SExpr::Int(100)]),
        ]));
    }

    #[test]
    fn test_or_with_literals() {
        let result = expand_with_macro(
            "(defmacro or [a b] `(if ~a ~a ~b))",
            "(or :false 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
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
                    SExpr::symbol("if"),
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
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let def1 = source_to_ast("(defmacro when [test body] `(if ~test ~body nil))").unwrap();
        e.expand(&mut codegen, def1).unwrap();

        let def2 = source_to_ast("(defmacro defn [name params body] `(def ~name (fn ~params ~body)))").unwrap();
        e.expand(&mut codegen, def2).unwrap();

        // (defn abs [x] (when (> x 0) x)) should expand both macros
        let input = source_to_ast("(defn abs [x] (when (> x 0) x))").unwrap();
        let result = e.expand(&mut codegen, input).unwrap();

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("abs"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[
                    SExpr::symbol("if"),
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
        let ctx = Context::create();
        let mut codegen = CodeGen::new(&ctx, false);

        let def1 = source_to_ast("(defmacro and [a b] `(if ~a ~b :false))").unwrap();
        e.expand(&mut codegen, def1).unwrap();

        let def2 = source_to_ast("(defmacro when [test body] `(if ~test ~body nil))").unwrap();
        e.expand(&mut codegen, def2).unwrap();

        // (when (and a b) x) → (if (if a b false) x nil)
        let input = source_to_ast("(when (and p q) 42)").unwrap();
        let result = e.expand(&mut codegen, input).unwrap();

        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[
                SExpr::symbol("if"),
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
            SExpr::symbol("if"),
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
            "(when :true 42)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::Bool(true),
            SExpr::list_of(&[SExpr::symbol("do"), SExpr::Int(42)]),
            SExpr::symbol("nil"),
        ]));
    }

    #[test]
    fn test_when_no_body() {
        let result = expand_with_macro(
            "(defmacro when [test & body] `(if ~test (do ~@body) nil))",
            "(when :true)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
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
            SExpr::symbol("if"),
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
        // nil evaluates to empty list (our nil representation)
        assert_eq!(result, SExpr::empty());
    }

    #[test]
    fn test_comment_no_args() {
        let result = expand_with_macro(
            "(defmacro comment [& body] nil)",
            "(comment)"
        );
        assert_eq!(result, SExpr::empty());
    }

    // ----- if-not -----

    #[test]
    fn test_if_not() {
        let result = expand_with_macro(
            "(defmacro if-not [test then else] `(if ~test ~else ~then))",
            "(if-not (empty? xs) (first xs) 0)"
        );
        assert_eq!(result, SExpr::list_of(&[
            SExpr::symbol("if"),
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
            "(defmacro and [a & rest] `(if ~a (and ~@rest) :false))",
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

}