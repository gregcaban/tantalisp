use std::collections::HashMap;

use crate::{MacroEvaluator, parser::SExpr};
use anyhow::{Result, bail, anyhow};

pub struct MacroExpander {
    pub macro_table: HashMap<String, MacroDef>,
}

struct MacroDef {
    pub name: String,
    pub params: Vec<String>,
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
        let MacroDef { params, body, .. } = self.macro_table.get(name)
          .ok_or_else(|| anyhow!("Failed to find macro definition for symbol: {}", name))?;
        let params = params.clone();
        let body = body.clone();

        let expanded_macro = substitude(&body, &params, args);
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

    fn define_macro(&mut self, name: String, params: Vec<SExpr>, body: SExpr) -> Result<SExpr>  {
        let macro_name = name.clone();
        let param_names = params.iter().map(|p| match p {
            SExpr::Symbol(s) => Ok(s.clone()),
            _ => bail!("Macro parameter must be a symbol, got: {:?}", p)
        }).collect::<Result<_>>()?;
        let def = MacroDef { name, params: param_names, body };
        self.macro_table.insert(macro_name, def); 

        Ok(SExpr::Quoted(Box::new(SExpr::empty())))
    }
}

fn substitude(expr: &SExpr, params: &[String], args: &[SExpr]) -> SExpr {
    match expr {
        SExpr::Int(_) | 
        SExpr::Bool(_) |
        SExpr::String(_) | 
        SExpr::Quoted(_) | 
        SExpr::BuiltinFn(_, _) => expr.clone(),
        SExpr::Symbol(s) => {
            if let Some(i) = params.iter().position(|p| p == s) {
                SExpr::Quoted(Box::new(args[i].clone()))
            } else {
                expr.clone()
            }
        }
        
        SExpr::List(sexprs) => SExpr::List(sexprs.iter().map(|e| substitude(e, params, args)).collect()),
        SExpr::Vector(sexprs) => SExpr::Vector(sexprs.iter().map(|e| substitude(e, params, args)).collect()),
        SExpr::Map(items) => SExpr::Map(items.into_iter()
                                                    .map(|(k, v)| 
                                                        (substitude(k, params, args), substitude(v, params, args)))
                                                    .collect()),
        SExpr::Set(sexprs) => SExpr::Set(sexprs.iter().map(|e| substitude(e, params, args)).collect()),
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
    #[ignore = "needs quasiquote to prevent eager apply during expansion"]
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
}