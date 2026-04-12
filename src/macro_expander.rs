use std::collections::HashMap;

use crate::parser::SExpr;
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

    pub fn expand(&mut self, expr: SExpr) -> Result<SExpr> {
        match expr {
            SExpr::Int(_) | 
            SExpr::Bool(_)|
            SExpr::String(_) => Ok(expr),
            SExpr::Symbol(s) => Ok(SExpr::Symbol(s)),
            SExpr::Vector(sexprs) =>  {
              let elems: Result<Vec<SExpr>> = sexprs.into_iter().map(|e| self.expand( e)).collect();
              Ok(SExpr::Vector(elems?))
            },
            SExpr::Map(pairs) => {
                let elems: Result<Vec<(SExpr, SExpr)>> = pairs.into_iter()
                    .map(|(k, v)| Ok((self.expand( k)?, self.expand( v)?)))
                    .collect();
                Ok(SExpr::Map(elems?))
            },
            SExpr::Set(elems) => {
                let elems: Result<Vec<SExpr>> = elems.into_iter().map(|e| self.expand( e)).collect();
                Ok(SExpr::Set(elems?))
            },
            SExpr::Quoted(_) => Ok(expr.clone()),
            SExpr::List(sexprs) => {
                self.expand_list(sexprs)
            },
            SExpr::BuiltinFn(_, _) => Ok(expr.clone()),
        }
    }

    fn expand_macro(&mut self, name: &String, args: &[SExpr]) -> Result<SExpr> {
        let MacroDef { params, body, .. } = self.macro_table.get(name)
          .ok_or_else(|| anyhow!("Failed to find macro definition for symbol: {}", name))?;
        let params = params.clone();
        let body = body.clone();

        let expanded_macro = substitude(&body, &params, args);
        self.expand(expanded_macro)
    }



    fn expand_list(&mut self, exprs: Vec<SExpr>) -> Result<SExpr> {
        match &exprs[..] {
            [SExpr::Symbol(fn_sym), SExpr::Symbol(macro_name), SExpr::Vector(params), body] 
                if fn_sym == "defmacro" => self.define_macro(
                        macro_name.to_string(), params.to_owned(), body.to_owned() ),
            [SExpr::Symbol(macro_sym), args @ ..] if self.macro_table.get(macro_sym).is_some() => 
                self.expand_macro(macro_sym, args), 
            _ => {
                let elems: Result<Vec<SExpr>> = exprs.into_iter().map(|e| self.expand( e)).collect();
                Ok(SExpr::List(elems?))
            }  
        }
    }

    fn define_macro(&mut self, name: String, params: Vec<SExpr>, body: SExpr) -> Result<SExpr>  {
        let macro_name = name.clone();
        let res = SExpr::Symbol(name.clone());
        let param_names = params.iter().map(|p| match p {
            SExpr::Symbol(s) => Ok(s.clone()),
            _ => bail!("Macro parameter must be a symbo, got: {:?}", p)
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
                args[i].clone()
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
    use crate::{lexer::tokenize, parser::parse};

    use super::*;

    fn source_to_ast(input: &str ) -> Result<SExpr> {
        let tokens = tokenize(input)?;
        let mut ast = parse(&tokens[..])?;

        Ok(ast.remove(0))
    }

    #[test]
    fn test_when() {
        let mut e = MacroExpander::new();
        let expr = source_to_ast("(defmacro when [p x] (list 'if p x '()))").expect("failed to parse");
        e.expand(expr).expect("macro definition");

        let expr = source_to_ast("(when (> 2 1) 42)").expect("failed to parse");
        let result = e.expand(expr).expect("failed to expand");

      assert_eq!(result, SExpr::list_of(&[
          SExpr::symbol("list"),
          SExpr::Quoted(Box::new(SExpr::symbol("if"))),
          SExpr::list_of(&[SExpr::symbol(">"), SExpr::Int(2), SExpr::Int(1)]),
          SExpr::Int(42),
          SExpr::Quoted(Box::new(SExpr::List(vec![]))),
      ]));
    }
}