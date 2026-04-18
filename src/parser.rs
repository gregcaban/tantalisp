
use anyhow::{bail, anyhow, Result};

use crate::lexer::Token;

pub fn parse(tokens: &[Token]) -> Result<Vec<SExpr>> {
    Parser::new(tokens).collect()

}


#[derive(Clone)]
pub enum SExpr {
    Int(i64),
    Bool(bool),
    String(String),
    Symbol(String),
    List(Vec<SExpr>),
    Quoted(Box<SExpr>),
    QuasiQuoted(Box<SExpr>),
    Unquote(Box<SExpr>),
    UnquoteSplice(Box<SExpr>),
    Vector(Vec<SExpr>),
    Map(Vec<(SExpr, SExpr)>),
    Set(Vec<SExpr>),
    BuiltinFn(String, fn(&[SExpr]) -> anyhow::Result<SExpr>),
}

impl SExpr {
    pub fn symbol(s: &str) -> SExpr {
        SExpr::Symbol(s.to_string())
    }

    pub fn string(s: &str) -> SExpr {
        SExpr::String(s.to_string())
    }

    pub fn list_of(elems: &[SExpr]) -> SExpr {
        SExpr::List(elems.to_vec())
    }

    pub fn empty() -> SExpr {
        SExpr::list_of(&[])
    }

    pub fn vector_of(elems: &[SExpr]) -> SExpr {
        SExpr::Vector(elems.to_vec())
    }

    pub fn quoted(expr: SExpr) -> SExpr {
        SExpr::Quoted(Box::new(expr))
    }

    pub fn quasiquoted(expr: SExpr) -> SExpr {
        SExpr::QuasiQuoted(Box::new(expr))
    }

    pub fn unquote(expr: SExpr) -> SExpr {
        SExpr::Unquote(Box::new(expr))
    }

    pub fn unquote_splice(expr: SExpr) -> SExpr {
        SExpr::UnquoteSplice(Box::new(expr))
    }
}

pub struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize
}

impl<'a> Iterator for Parser<'a> {
    type Item = Result<SExpr>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(
        match self.peek()? {
            Token::Int(_) => self.consume_int(), 
            Token::Bool(_) => self.consume_bool(),
            Token::String(_) => self.consume_string(),
            Token::Symbol(_) => self.consume_symbol(),
            Token::LeftBracket => self.consume_vector(),
            Token::LeftBrace => self.consume_map(),
            Token::HashBrace => self.consume_set(),
            Token::LeftParen => self.consume_list(),
            Token::Quote => self.consume_quote(),
            Token::QuasiQuote => self.consume_quasi_quote(),
            Token::Unquote => self.consume_unquote(),
            Token::UnquoteSplice => self.consume_unquote_splice(),
            c => Err(anyhow::anyhow!("Invalid Token stream, found: {:?}", c))
        })
    }
}


impl<'a> Parser<'a> {
    pub fn new(tokens: &'a [Token]) -> Self {
        Parser {
            tokens: tokens, 
            pos: 0
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }
    
    fn consume(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        self.pos += 1;
        tok
    }

    fn peek_ahead(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    fn consume_while<F>(&mut self, predicate: F) -> Result<Vec<SExpr>> where F: Fn(&Token) -> bool {
        let mut res = vec![];
        while let Some(t) = self.peek() {
            if predicate(t) {
                res.push(self.next().unwrap()?);
            } else  {
                break;
            }
        }
        Ok(res)
    }
    
    fn consume_vector(&mut self) -> Result<SExpr> {
        self.consume(); // consume `[`
        let vec_contents = self.consume_while(|t| t != &Token::RightBracket);
        if let Some(&Token::RightBracket) = self.peek() {
            // consume the ']'
            self.consume();
            Ok(SExpr::Vector(vec_contents?))
        } else {
            bail!("Unclosed vector, expected ')', found: {:?}", 
                self.peek()
                    .map_or(" END_OF_TOKENS".to_string(), 
                    |t| format!("{:?}", t)));
        }
    }

    fn consume_map(&mut self) -> Result<SExpr> {
        self.consume(); // consume `{`
        let elements = self.consume_while(|t| t != &Token::RightBrace)?;
        if elements.len() % 2 != 0 {
            bail!("Map literal requires even number of forms (key-value pairs), got {}", elements.len());
        }
        if let Some(&Token::RightBrace) = self.peek() {
            self.consume();
            let pairs: Vec<(SExpr, SExpr)> = elements.chunks(2)
                .map(|chunk| (chunk[0].clone(), chunk[1].clone()))
                .collect();
            Ok(SExpr::Map(pairs))
        } else {
            bail!("Unclosed map, expected '}}', found: {:?}",
                self.peek().map_or(" END_OF_TOKENS".to_string(), |t| format!("{:?}", t)));
        }
    }

    fn consume_set(&mut self) -> Result<SExpr> {
        self.consume(); // consume HashBrace `#{`
        let elements = self.consume_while(|t| t != &Token::RightBrace)?;
        if let Some(&Token::RightBrace) = self.peek() {
            self.consume();
            Ok(SExpr::Set(elements))
        } else {
            bail!("Unclosed set, expected '}}', found: {:?}",
                self.peek().map_or(" END_OF_TOKENS".to_string(), |t| format!("{:?}", t)));
        }
    }

    fn close_list_and_return(&mut self, ret_val: SExpr) -> Result<SExpr> {
        if let Some(&Token::RightParen) = self.peek() {
            // consume the ')'
            self.consume();
            Ok(ret_val)
        } else {
            bail!("Unclosed list, expected ')', found: {:?}", 
              self.peek()
                  .map_or(" END_OF_TOKENS".to_string(), 
                  |t| format!("{:?}", t)));
        }
    }
    
    fn consume_list(&mut self) -> Result<SExpr> {
        self.consume(); // consume `(`
          let vec_contents = self.consume_while(|t| t != &Token::RightParen);
          self.close_list_and_return(SExpr::List(vec_contents?))
    }

    fn consume_bool(&mut self) -> Result<SExpr> {
        if let Some(Token::Bool(b)) = self.consume() {
            Ok(SExpr::Bool(*b))
        } else {
            bail!("Failed to parse BoolToken, expected bool.")
        }
    }
    
    fn consume_int(&mut self) -> Result<SExpr> {
        if let Some(Token::Int(v)) =  self.consume() {
            Ok(SExpr::Int(*v))
        } else {
            bail!("Failed to parse IntToken, expected int.")
        }
    }
    
    fn consume_string(&mut self) -> Result<SExpr> {
        if let Some(Token::String(s)) =  self.consume() {
            Ok(SExpr::String(s.clone()))
        } else {
            bail!("Failed to parse String, expected int.")
        }
    }
    
    fn consume_symbol(&mut self) -> Result<SExpr> {
        if let Some(Token::Symbol(s)) =  self.consume() {
            Ok(SExpr::Symbol(s.clone()))
        } else {
            bail!("Failed to parse String, expected int.")
        }
    }
    
    fn consume_quote(&mut self) -> Result<SExpr> {
        self.consume(); //consume ' 

        self.next()
            .ok_or(anyhow!("Invalid Quoted expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::Quoted(Box::new(e)))
    }

    fn consume_quasi_quote(&mut self) -> Result<SExpr> {
        self.consume(); // consume ` 
        self.next()
            .ok_or(anyhow!("Invalid QuasiQuoted expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::QuasiQuoted(Box::new(e)))
    }

    fn consume_unquote(&mut self) -> Result<SExpr> {
        self.consume(); // consume ~
        self.next()
            .ok_or(anyhow!("Invalid Unquote expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::Unquote(Box::new(e)))
    }

    fn consume_unquote_splice(&mut self) -> Result<SExpr> {
        self.consume(); // consume ~
        self.next()
            .ok_or(anyhow!("Invalid UnquoteSplice expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::UnquoteSplice(Box::new(e)))
    }

    

}



impl std::fmt::Debug for SExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SExpr::Int(n) => write!(f, "Int({})", n),
            SExpr::Bool(b) => write!(f, "Bool({})", b),
            SExpr::String(s) => write!(f, "String({:?})", s),
            SExpr::Symbol(s) => write!(f, "Symbol({})", s),
            SExpr::List(l) => write!(f, "List({:?})", l),
            SExpr::Vector(v) => write!(f, "Vector({:?})", v),
            SExpr::Map(pairs) => write!(f, "Map({:?})", pairs),
            SExpr::Set(elems) => write!(f, "Set({:?})", elems),
            SExpr::BuiltinFn(name, _) => write!(f, "BuiltinFn({})", name),
            SExpr::Quoted(sexpr) => write!(f, "Quoted({:?})", *sexpr),
            SExpr::QuasiQuoted(sexpr) => write!(f, "QuasiQuoted({:?})", *sexpr),
            SExpr::Unquote(sexpr) => write!(f, "Unquote({:?})", *sexpr),
            SExpr::UnquoteSplice(sexpr) => write!(f, "UnquoteSplice({:?})", *sexpr),
        }
    }
}

impl PartialEq for SExpr {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (SExpr::Int(a), SExpr::Int(b)) => a == b,
            (SExpr::Bool(a), SExpr::Bool(b)) => a == b,
            (SExpr::String(a), SExpr::String(b)) => a == b,
            (SExpr::Symbol(a), SExpr::Symbol(b)) => a == b,
            (SExpr::List(a), SExpr::List(b)) => a == b,
            (SExpr::Vector(a), SExpr::Vector(b)) => a == b,
            (SExpr::BuiltinFn(n1, _), SExpr::BuiltinFn(n2, _)) => n1 == n2,
            (SExpr::Quoted(xs), SExpr::Quoted(ys)) => *xs == *ys,
            (SExpr::QuasiQuoted(xs), SExpr::QuasiQuoted(ys)) => *xs == *ys,
            (SExpr::Unquote(xs), SExpr::Unquote(ys)) => *xs == *ys,
            (SExpr::UnquoteSplice(xs), SExpr::UnquoteSplice(ys)) => *xs == *ys,
            _ => false,
        }
    }
}

impl std::fmt::Display for SExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SExpr::Int(n) => write!(f, "{}", n),
            SExpr::Bool(b) => write!(f, "{}", if *b { "true" } else { "false" }),
            SExpr::String(s) => write!(f, "\"{}\"", s),
            SExpr::Symbol(s) => write!(f, "{}", s),
            SExpr::List(exprs) => {
                        write!(f, "(")?;
                        for (i, expr) in exprs.iter().enumerate() {
                            if i > 0 {
                                write!(f, " ")?;
                            }
                            write!(f, "{}", expr)?;
                        }
                        write!(f, ")")
                    }
            SExpr::Vector(exprs) => {
                        write!(f, "[")?;
                        for (i, expr) in exprs.iter().enumerate() {
                            if i > 0 { write!(f, " ")?; }
                            write!(f, "{}", expr)?;
                        }
                        write!(f, "]")
                    }
            SExpr::Map(pairs) => {
                        write!(f, "{{")?;
                        for (i, (k, v)) in pairs.iter().enumerate() {
                            if i > 0 { write!(f, " ")?; }
                            write!(f, "{} {}", k, v)?;
                        }
                        write!(f, "}}")
                    }
            SExpr::Set(elems) => {
                        write!(f, "#{{")?;
                        for (i, e) in elems.iter().enumerate() {
                            if i > 0 { write!(f, " ")?; }
                            write!(f, "{}", e)?;
                        }
                        write!(f, "}}")
                    }
            SExpr::BuiltinFn(name, _) => write!(f, "#<builtin:{}>", name),
            SExpr::Quoted(expr) => write!(f, "'{}", expr),
            SExpr::QuasiQuoted(expr) => write!(f, "`{}", expr),
            SExpr::Unquote(expr) => write!(f, "~{}", expr),
            SExpr::UnquoteSplice(expr) => write!(f, "~@{}", expr),
        }
    }
}


#[cfg(test)]
mod parser_tests {
    use super::*;

    // Helper to parse and get first result
    fn parse_one(tokens: &[Token]) -> SExpr {
        parse(tokens).unwrap().into_iter().next().unwrap()
    }

    // Helper to parse and get all results
    fn parse_ok(tokens: &[Token]) -> Vec<SExpr> {
        parse(tokens).unwrap()
    }

    // ===== Scalar Values =====

    #[test]
    fn parse_int() {
        assert_eq!(parse_one(&[Token::Int(42)]), SExpr::Int(42));
    }

    #[test]
    fn parse_bool() {
        assert_eq!(parse_one(&[Token::Bool(true)]), SExpr::Bool(true));
        assert_eq!(parse_one(&[Token::Bool(false)]), SExpr::Bool(false));
    }


    #[test]
    fn parse_string() {
        assert_eq!(
            parse_one(&[Token::string("BOOM!")]),
            SExpr::string("BOOM!")
        );
    }

    #[test]
    fn parse_symbol() {
        assert_eq!(
            parse_one(&[Token::symbol("fn")]),
            SExpr::symbol("fn")
        );
    }

    // ===== Lists =====

    #[test]
    fn parse_empty_list() {
        assert_eq!(
            parse_one(&[Token::LeftParen, Token::RightParen]),
            SExpr::empty()
        );
    }

    #[test]
    fn parse_list_with_ints() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::Int(1), Token::Int(2), Token::Int(3),
                Token::RightParen
            ]),
            SExpr::list_of(&[SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)])
        );
    }

    #[test]
    fn parse_nested_list() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("+"),
                Token::LeftParen,
                Token::symbol("*"), Token::Int(2), Token::Int(3),
                Token::RightParen,
                Token::Int(4),
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("+"),
                SExpr::list_of(&[SExpr::symbol("*"), SExpr::Int(2), SExpr::Int(3)]),
                SExpr::Int(4)
            ])
        );
    }

    // ===== Quote =====

    #[test]
    fn parse_quoted_list_with_ints() {
        assert_eq!(
            parse_one(&[
                Token::Quote,
                Token::LeftParen,
                Token::Int(1), Token::Int(2), Token::Int(3),
                Token::RightParen
            ]),
            SExpr::quoted(SExpr::list_of(&[SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)]))
        );
    }

    // ===== Quasiquote =====

    #[test]
    fn parse_quasiquoted_symbol() {
        assert_eq!(
            parse_one(&[Token::Backtick, Token::symbol("x")]),
            SExpr::quasiquoted(SExpr::symbol("x"))
        );
    }

    #[test]
    fn parse_quasiquoted_list() {
        assert_eq!(
            parse_one(&[
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("a"), Token::symbol("b"), Token::symbol("c"),
                Token::RightParen
            ]),
            SExpr::quasiquoted(SExpr::list_of(&[
                SExpr::symbol("a"), SExpr::symbol("b"), SExpr::symbol("c"),
            ]))
        );
    }

    #[test]
    fn parse_unquote_symbol() {
        assert_eq!(
            parse_one(&[Token::Unquote, Token::symbol("x")]),
            SExpr::unquote(SExpr::symbol("x"))
        );
    }

    #[test]
    fn parse_unquote_splice_symbol() {
        assert_eq!(
            parse_one(&[Token::UnquoteSplice, Token::symbol("xs")]),
            SExpr::unquote_splice(SExpr::symbol("xs"))
        );
    }

    #[test]
    fn parse_quasiquote_with_unquote() {
        // `(+ ~(* 2 3) 4)
        assert_eq!(
            parse_one(&[
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("+"),
                Token::Unquote,
                Token::LeftParen,
                Token::symbol("*"), Token::Int(2), Token::Int(3),
                Token::RightParen,
                Token::Int(4),
                Token::RightParen
            ]),
            SExpr::quasiquoted(SExpr::list_of(&[
                SExpr::symbol("+"),
                SExpr::unquote(SExpr::list_of(&[SExpr::symbol("*"), SExpr::Int(2), SExpr::Int(3)])),
                SExpr::Int(4),
            ]))
        );
    }

    #[test]
    fn parse_quasiquote_with_splice() {
        // `(do ~@body)
        assert_eq!(
            parse_one(&[
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("do"),
                Token::UnquoteSplice, Token::symbol("body"),
                Token::RightParen
            ]),
            SExpr::quasiquoted(SExpr::list_of(&[
                SExpr::symbol("do"),
                SExpr::unquote_splice(SExpr::symbol("body")),
            ]))
        );
    }

    #[test]
    fn parse_quasiquote_with_unquote_and_splice() {
        // `(if ~test (do ~@body) nil)
        assert_eq!(
            parse_one(&[
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("if"),
                Token::Unquote, Token::symbol("test"),
                Token::LeftParen,
                Token::symbol("do"),
                Token::UnquoteSplice, Token::symbol("body"),
                Token::RightParen,
                Token::symbol("nil"),
                Token::RightParen
            ]),
            SExpr::quasiquoted(SExpr::list_of(&[
                SExpr::symbol("if"),
                SExpr::unquote(SExpr::symbol("test")),
                SExpr::list_of(&[
                    SExpr::symbol("do"),
                    SExpr::unquote_splice(SExpr::symbol("body")),
                ]),
                SExpr::symbol("nil"),
            ]))
        );
    }

    #[test]
    fn parse_nested_quasiquote() {
        // `(a `(b ~c))
        assert_eq!(
            parse_one(&[
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("a"),
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("b"),
                Token::Unquote, Token::symbol("c"),
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::quasiquoted(SExpr::list_of(&[
                SExpr::symbol("a"),
                SExpr::quasiquoted(SExpr::list_of(&[
                    SExpr::symbol("b"),
                    SExpr::unquote(SExpr::symbol("c")),
                ])),
            ]))
        );
    }

    #[test]
    fn parse_unquote_expression() {
        // ~(+ 1 2)
        assert_eq!(
            parse_one(&[
                Token::Unquote,
                Token::LeftParen,
                Token::symbol("+"), Token::Int(1), Token::Int(2),
                Token::RightParen
            ]),
            SExpr::unquote(SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]))
        );
    }

    #[test]
    fn parse_splice_expression() {
        // ~@(rest args)
        assert_eq!(
            parse_one(&[
                Token::UnquoteSplice,
                Token::LeftParen,
                Token::symbol("rest"), Token::symbol("args"),
                Token::RightParen
            ]),
            SExpr::unquote_splice(SExpr::list_of(&[SExpr::symbol("rest"), SExpr::symbol("args")]))
        );
    }

    #[test]
    fn parse_macro_defn_style() {
        // (defmacro when [test body] `(if ~test ~body nil))
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("defmacro"), Token::symbol("when"),
                Token::LeftBracket,
                Token::symbol("test"), Token::symbol("body"),
                Token::RightBracket,
                Token::Backtick,
                Token::LeftParen,
                Token::symbol("if"),
                Token::Unquote, Token::symbol("test"),
                Token::Unquote, Token::symbol("body"),
                Token::symbol("nil"),
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("defmacro"),
                SExpr::symbol("when"),
                SExpr::vector_of(&[SExpr::symbol("test"), SExpr::symbol("body")]),
                SExpr::quasiquoted(SExpr::list_of(&[
                    SExpr::symbol("if"),
                    SExpr::unquote(SExpr::symbol("test")),
                    SExpr::unquote(SExpr::symbol("body")),
                    SExpr::symbol("nil"),
                ])),
            ])
        );
    }

    // ===== Vectors =====

    #[test]
    fn parse_empty_vector() {
        assert_eq!(
            parse_one(&[Token::LeftBracket, Token::RightBracket]),
            SExpr::vector_of(&[])
        );
    }

    #[test]
    fn parse_vector_with_ints() {
        assert_eq!(
            parse_one(&[
                Token::LeftBracket,
                Token::Int(1), Token::Int(2), Token::Int(3),
                Token::RightBracket
            ]),
            SExpr::vector_of(&[SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)])
        );
    }

    #[test]
    fn parse_nested_vectors() {
        assert_eq!(
            parse_one(&[
                Token::LeftBracket,
                Token::LeftBracket, Token::Int(1), Token::RightBracket,
                Token::LeftBracket, Token::Int(2), Token::RightBracket,
                Token::RightBracket
            ]),
            SExpr::vector_of(&[
                SExpr::vector_of(&[SExpr::Int(1)]),
                SExpr::vector_of(&[SExpr::Int(2)]),
            ])
        );
    }

    #[test]
    fn parse_list_with_vector() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("vec"),
                Token::LeftBracket, Token::Int(1), Token::Int(2), Token::RightBracket,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("vec"),
                SExpr::vector_of(&[SExpr::Int(1), SExpr::Int(2)]),
            ])
        );
    }

    #[test]
    fn parse_vector_with_list() {
        assert_eq!(
            parse_one(&[
                Token::LeftBracket,
                Token::LeftParen,
                Token::symbol("+"), Token::Int(1), Token::Int(2),
                Token::RightParen,
                Token::RightBracket
            ]),
            SExpr::vector_of(&[
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]),
            ])
        );
    }

    // ===== Multiple Expressions =====

    #[test]
    fn parse_multiple_expressions() {
        assert_eq!(
            parse_ok(&[
                Token::Int(42),
                Token::symbol("foo"),
                Token::LeftParen,
                Token::symbol("+"), Token::Int(1), Token::Int(2),
                Token::RightParen
            ]),
            vec![
                SExpr::Int(42),
                SExpr::symbol("foo"),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]),
            ]
        );
    }

    // ===== Error Cases =====

    #[test]
    fn unclosed_list() {
        let result = parse(&[Token::LeftParen, Token::Int(1)]);
        assert!(result.is_err());
    }

    #[test]
    fn unclosed_vector() {
        let result = parse(&[Token::LeftBracket, Token::Int(1)]);
        assert!(result.is_err());
    }

    #[test]
    fn unexpected_closing_paren() {
        let result = parse(&[Token::RightParen]);
        assert!(result.is_err());
    }

    #[test]
    fn unexpected_closing_bracket() {
        let result = parse(&[Token::RightBracket]);
        assert!(result.is_err());
    }

    #[test]
    fn deeply_nested_lists() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::LeftParen,
                Token::LeftParen,
                Token::Int(42),
                Token::RightParen,
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::list_of(&[
                    SExpr::list_of(&[SExpr::Int(42)])
                ])
            ])
        );
    }

    // ===== Lambda Expression Tests =====

    #[test]
    fn parse_simple_lambda() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("x"), Token::RightBracket,
                Token::Int(42),
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::Int(42),
            ])
        );
    }

    #[test]
    fn parse_lambda_multiple_params() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("x"), Token::symbol("y"), Token::RightBracket,
                Token::LeftParen,
                Token::symbol("+"), Token::symbol("x"), Token::symbol("y"),
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x"), SExpr::symbol("y")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::symbol("y")]),
            ])
        );
    }

    #[test]
    fn parse_lambda_no_params() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("fn"),
                Token::LeftBracket, Token::RightBracket,
                Token::Int(42),
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[]),
                SExpr::Int(42),
            ])
        );
    }

    // ===== If Expression Tests =====

    #[test]
    fn parse_simple_if() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("if"), Token::Int(1), Token::Int(2), Token::Int(3),
                Token::RightParen
            ]),
            SExpr::list_of(&[SExpr::symbol("if"), SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)])
        );
    }

    #[test]
    fn parse_if_with_expression() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("if"),
                Token::LeftParen,
                Token::symbol(">"), Token::symbol("x"), Token::Int(0),
                Token::RightParen,
                Token::symbol("x"), Token::Int(0),
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("if"),
                SExpr::list_of(&[SExpr::symbol(">"), SExpr::symbol("x"), SExpr::Int(0)]),
                SExpr::symbol("x"),
                SExpr::Int(0),
            ])
        );
    }

    // ===== Def Expression Tests =====

    #[test]
    fn parse_simple_def() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("def"), Token::symbol("x"), Token::Int(42),
                Token::RightParen
            ]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("x"), SExpr::Int(42)])
        );
    }

    #[test]
    fn parse_def_with_expression() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("def"), Token::symbol("y"),
                Token::LeftParen,
                Token::symbol("+"), Token::Int(2), Token::Int(3),
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("def"),
                SExpr::symbol("y"),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(2), SExpr::Int(3)]),
            ])
        );
    }

    #[test]
    fn parse_def_lambda() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("def"), Token::symbol("square"),
                Token::LeftParen,
                Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("x"), Token::RightBracket,
                Token::LeftParen,
                Token::symbol("*"), Token::symbol("x"), Token::symbol("x"),
                Token::RightParen,
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("def"),
                SExpr::symbol("square"),
                SExpr::list_of(&[
                    SExpr::symbol("fn"),
                    SExpr::vector_of(&[SExpr::symbol("x")]),
                    SExpr::list_of(&[SExpr::symbol("*"), SExpr::symbol("x"), SExpr::symbol("x")]),
                ]),
            ])
        );
    }

    #[test]
    fn parse_def_macro() {
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("defmacro"), Token::symbol("when"),
                Token::LeftBracket, Token::symbol("test"), Token::symbol("body"), Token::RightBracket,
                Token::LeftParen,
                Token::symbol("list"), Token::symbol("if"),
                Token::symbol("test"), Token::symbol("body"), Token::symbol("nil"),
                Token::RightParen,
                Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("defmacro"),
                SExpr::symbol("when"),
                SExpr::vector_of(&[SExpr::symbol("test"), SExpr::symbol("body")]),
                SExpr::list_of(&[
                    SExpr::symbol("list"), SExpr::symbol("if"),
                    SExpr::symbol("test"), SExpr::symbol("body"), SExpr::symbol("nil"),
                ]),
            ])
        );
    }
}