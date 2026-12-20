
use anyhow::{bail, anyhow, Result};

use crate::ir::special_forms::{ DEREF, QUOTE, is_prim_op, is_special_form};
use crate::ir::namespaces::Namespaces;
use crate::lexer::Token;

pub fn parse<'a>(tokens: &'a [Token], namespaces: &'a Namespaces) -> Result<Vec<SExpr>> {
    Parser::new(tokens, namespaces).collect()

}

fn qualify_template_sexpr(expr: SExpr, current_ns: &str) -> SExpr {
    match expr {
        SExpr::Symbol(ns, name)
            if ns.is_empty()
                && !is_special_form(&name)
                && !is_prim_op("", &name) =>
        {
            SExpr::Symbol(current_ns.to_string(), name)
        }
        SExpr::List(items) => SExpr::List(
            items.into_iter().map(|e| qualify_template_sexpr(e, current_ns)).collect()
        ),
        SExpr::Vector(items) => SExpr::Vector(
            items.into_iter().map(|e| qualify_template_sexpr(e, current_ns)).collect()
        ),
        SExpr::Set(items) => SExpr::Set(
            items.into_iter().map(|e| qualify_template_sexpr(e, current_ns)).collect()
        ),
        SExpr::Map(pairs) => SExpr::Map(
            pairs.into_iter()
                .map(|(k, v)| (qualify_template_sexpr(k, current_ns), qualify_template_sexpr(v, current_ns)))
                .collect()
        ),
        // Symbol with non-empty ns, special form, primop, or other variant: leave alone.
        other => other,
    }
}


#[derive(Clone)]
pub enum SExpr {
    Int(i64),
    Float(f64),
    Char(char),
    Bool(bool),
    String(String), 
    Symbol(String, String),
    Keyword(String, String),
    List(Vec<SExpr>),
    Vector(Vec<SExpr>),
    Map(Vec<(SExpr, SExpr)>),
    Set(Vec<SExpr>),
    BuiltinFn(String, fn(&[SExpr]) -> anyhow::Result<SExpr>),
    /// An atom in the tree-walking interpreter, where values are `SExpr`s.
    /// The reader never produces one and the JIT never sees one.
    Atom(std::rc::Rc<std::cell::RefCell<SExpr>>),
}

impl SExpr {
    pub fn symbol(s: &str) -> Self {
        Self::Symbol(String::new(), s.to_string())
    }

    pub fn qualified_symbol(ns: &str, s: &str) -> Self {
        Self::Symbol(ns.to_string(), s.to_string())
    }

    pub fn keyword(s: &str) -> Self {
        Self::Keyword(String::new(), s.to_string())
    }

    pub fn qualified_keyword(ns: &str, s: &str) -> Self {
        Self::Keyword(ns.to_string(), s.to_string())
    }

    pub fn string(s: &str) -> Self {
        Self::String(s.to_string())
    }

    pub fn list_of(elems: &[SExpr]) -> Self {
        Self::List(elems.to_vec())
    }

    pub fn empty() -> Self {
        Self::list_of(&[])
    }

    pub fn vector_of(elems: &[SExpr]) -> Self {
        Self::Vector(elems.to_vec())
    }

    pub fn quoted(expr: SExpr) -> Self {
        Self::list_of(&[Self::symbol(QUOTE), expr])
    }
}

pub struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    namespaces: &'a Namespaces,
}

impl<'a, 'b> Iterator for Parser<'a> {
    type Item = Result<SExpr>;

    fn next(&mut self) -> Option<Self::Item> {
        self.consume_with_type_annotation()
    }
}

impl<'a> Parser<'a> {

    pub fn new(tokens: &'a [Token], namespaces: &'a Namespaces) -> Self {
        Parser {
            tokens,
            pos: 0,
            namespaces,
        }
    }

    fn consume_with_type_annotation(&mut self) -> Option<Result<SExpr>> {
        match self.consume_expr() {
            Some(Ok(sexpr)) => {
                if matches!(self.peek(), Some(Token::At { space_before: false, space_after: false })) {
                    self.consume(); // consume '@'
                    let ty_expr = self.consume_type_expr();
                    match ty_expr {
                        Ok(ty_expr) => Some(Ok(SExpr::list_of(&[SExpr::symbol("@"), sexpr, ty_expr]))),
                        e => Some(e),
                    }
                } else {
                    Some(Ok(sexpr))
                }
            }
            e => e
        }
    }

    fn consume_expr(&mut self) -> Option<Result<SExpr>> {
        self.peek()
            .map(|e| {
                match e {
                    Token::Int(_) => self.consume_int(),
                    Token::Float(_) => self.consume_float(), 
                    Token::Char(_) => self.consume_char(),
                    Token::Bool(_) => self.consume_bool(),
                    Token::String(_) => self.consume_string(),
                    Token::Symbol(_) => self.consume_symbol(),
                    Token::Keyword(_) => self.consume_keyword(),
                    Token::LeftBracket => self.consume_vector(),
                    Token::LeftBrace => self.consume_map(),
                    Token::HashBrace => self.consume_set(),
                    Token::LeftParen => self.consume_list(),
                    Token::Quote => self.consume_quote(),
                    Token::QuasiQuote => self.consume_quasi_quote(),
                    Token::Unquote => self.consume_unquote(),
                    Token::UnquoteSplice => self.consume_unquote_splice(),
                    Token::At { space_after: false, .. } => self.consume_deref(),
                    Token::At { space_after: true, .. } => { self.consume(); Ok(SExpr::symbol("@")) }
                    c => Err(anyhow::anyhow!("Invalid Token stream, found: {:?}", c))
                }
        })
    }
        
    fn consume_type_expr(&mut self) -> Result<SExpr> {
        let expr = self.consume_expr()
            .ok_or(anyhow!("@ must be followed by type form"))??;
        
        match expr {
            expr @ (SExpr::Symbol(_,_) 
                | SExpr::List(_) 
                | SExpr::Vector(_)
                | SExpr::Map(_)
                | SExpr::Set(_)) => Ok(expr), 
            expr => Err(anyhow!("Type form needs to be a symbol, list, vector, map or set. Found: {}", expr))
        }
    }

    fn current_ns(&self) -> &str {
        &self.namespaces.current_name
    }

    fn consume_deref(&mut self) -> Result<SExpr> {
        self.consume(); // consume '@'
        let target = self.consume_expr()
            .ok_or(anyhow!("@ must be followed by the form to deref"))??;
        Ok(SExpr::list_of(&[SExpr::symbol(DEREF), target]))
    }

    /// One template element as an expression that evaluates to it. An infix
    /// `@` after the element annotates it, with the type read as a template
    /// element too, so both sides may be unquoted.
    fn qq_value(&mut self) -> Result<SExpr> {
        let value = match self.peek() {
            None => bail!("unexpected end of a quasiquoted form"),
            Some(Token::UnquoteSplice) =>
                bail!("unquote-splice (~@) is only supported directly inside a quasiquoted list"),
            Some(Token::Unquote) => {
                self.consume();
                self.consume_expr().ok_or(anyhow!("expected expression after ~"))??
            }
            Some(Token::LeftParen) => {
                self.consume();
                self.consume_qq_list()?
            }
            Some(Token::LeftBracket) => {
                self.consume();
                self.consume_qq_vector()?
            }
            Some(Token::LeftBrace) => {
                self.consume();
                self.consume_qq_map()?
            }
            Some(Token::HashBrace) => {
                self.consume();
                self.consume_qq_set()?
            }
            Some(Token::QuasiQuote) => {
                let inner = self.consume_expr().ok_or(anyhow!("expected expression after `"))??;
                SExpr::quoted(inner)
            }
            Some(Token::At { space_after: false, .. }) => {
                self.consume();
                let target = self.qq_value()?;
                SExpr::list_of(&[
                    SExpr::symbol("list"),
                    SExpr::quoted(SExpr::symbol(DEREF)),
                    target,
                ])
            }
            Some(_) => {
                let current_ns = self.current_ns().to_string();
                let e = self.consume_expr().ok_or(anyhow!("unexpected end of a quasiquoted form"))??;
                SExpr::quoted(qualify_template_sexpr(e, &current_ns))
            }
        };
        if matches!(self.peek(), Some(Token::At { space_before: false, space_after: false })) {
            self.consume();
            let ty = self.qq_value()?;
            return Ok(SExpr::list_of(&[
                SExpr::symbol("list"),
                SExpr::quoted(SExpr::symbol("@")),
                value,
                ty,
            ]));
        }
        Ok(value)
    }

    fn consume_qq_list(&mut self) -> Result<SExpr> {
        let mut parts = vec![SExpr::symbol("concat")];
        while self.peek() != Some(&Token::RightParen) {
            match self.next_quoted() {
                Some(Ok(expr)) => parts.push(expr),
                Some(Err(e)) => return Err(e),
                None => bail!("unclosed quasiquoted list"),
            }
        }
        self.consume(); // consume )
        Ok(SExpr::List(parts))
    }

    fn consume_qq_vector(&mut self) -> Result<SExpr> {
        let mut parts = vec![SExpr::symbol("vec")];
        loop {
            match self.peek() {
                Some(Token::RightBracket) => break,
                None => bail!("unclosed quasiquoted vector"),
                Some(Token::UnquoteSplice) =>
                    bail!("unquote-splice (~@) is not supported inside a quasiquoted vector"),
                Some(_) => parts.push(self.qq_value()?),
            }
        }
        self.consume(); // consume ]
        Ok(SExpr::List(parts))
    }

    /// The elements of a quasiquoted map or set, up to the closing brace.
    fn consume_qq_braced(&mut self, what: &str) -> Result<Vec<SExpr>> {
        let mut parts = vec![];
        loop {
            match self.peek() {
                Some(Token::RightBrace) => break,
                None => bail!("unclosed quasiquoted {what}"),
                Some(Token::UnquoteSplice) =>
                    bail!("unquote-splice (~@) is not supported inside a quasiquoted {what}"),
                Some(_) => parts.push(self.qq_value()?),
            }
        }
        self.consume(); // consume }
        Ok(parts)
    }

    /// `{:a ~b} => {(quote :a) b}`: a map literal whose keys and values are
    /// template elements, so an unquote inside it is evaluated.
    fn consume_qq_map(&mut self) -> Result<SExpr> {
        let parts = self.consume_qq_braced("map")?;
        if parts.len() % 2 != 0 {
            bail!("Map literal requires even number of forms (key-value pairs), got {}", parts.len());
        }
        Ok(SExpr::Map(parts.chunks(2).map(|kv| (kv[0].clone(), kv[1].clone())).collect()))
    }

    fn consume_qq_set(&mut self) -> Result<SExpr> {
        Ok(SExpr::Set(self.consume_qq_braced("set")?))
    }

    fn next_quoted(&mut self) -> Option<Result<SExpr>> {
        Some(match self.peek()? {
            Token::UnquoteSplice => {
                self.consume();
                self.next()?
            },
            _ => self.qq_value()
                .map(|value| SExpr::list_of(&[SExpr::symbol("list"), value])),
        })
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }
    
    fn consume(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos);
        self.pos += 1;
        tok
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

    fn consume_float(&mut self) -> Result<SExpr> {
        if let Some(Token::Float(f)) = self.consume() {
            Ok(SExpr::Float(*f))
        } else {
            bail!("Failed to parse FloatToken, expected Float")
        }
    }
    
    fn consume_char(&mut self) -> Result<SExpr> {
        if let Some(Token::Char(c)) = self.consume() {
            Ok(SExpr::Char(*c))
        } else {
            bail!("Failed to parse CharToken, expected Char")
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
        if let Some(Token::Symbol(s)) = self.consume() {
            // Only treat `/` as a namespace separator when both sides are non-empty.
            // The bare `/` symbol is the division operator, not a qualifier; and
            // `foo/` / `/foo` aren't valid qualified names.
            match s.split_once('/') {
                Some((ns, sym)) if !ns.is_empty() && !sym.is_empty() =>
                    Ok(SExpr::qualified_symbol(ns, sym)),
                _ => Ok(SExpr::symbol(s)),
            }
        } else {
            bail!("Failed to parse String, expected int.")
        }
    }

    fn consume_keyword(&mut self) -> Result<SExpr> {
        if let Some(Token::Keyword(body)) = self.consume() {
            if let Some(rest) = body.strip_prefix(':') {
                return match rest.split_once('/') {
                    Some((alias, name)) if !alias.is_empty() && !name.is_empty() => {
                        let ns = self.namespaces.resolve_alias(alias).ok_or_else(|| {
                            anyhow!("unknown namespace alias `{}` in `::{}`", alias, rest)
                        })?;
                        Ok(SExpr::qualified_keyword(ns, name))
                    }
                    None if !rest.is_empty() =>
                        Ok(SExpr::qualified_keyword(self.current_ns(), rest)),
                    _ => bail!("malformed auto-resolved keyword `::{}`", rest),
                };
            }
            match body.split_once('/') {
                Some((ns, name)) if !ns.is_empty() && !name.is_empty() =>
                    Ok(SExpr::qualified_keyword(ns, name)),
                _ => Ok(SExpr::keyword(body)),
            }
        } else {
            bail!("Expected a keyword token")
        }
    }
    
    
    fn consume_quote(&mut self) -> Result<SExpr> {
        self.consume(); //consume ' 

        self.next()
            .ok_or(anyhow!("Invalid Quoted expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::quoted(e))
    }

    fn consume_quasi_quote(&mut self) -> Result<SExpr> {
        self.consume(); // consume `
        match self.peek() {
            // `(a ~b ~@c) => (concat (list 'a) (list b) c)
            Some(Token::LeftParen) => {
                self.consume();
                self.consume_qq_list()
            }
            // `[a ~b] => (vec 'a b)
            Some(Token::LeftBracket) => {
                self.consume();
                self.consume_qq_vector()
            }
            // `{:a ~b} => {:a b}
            Some(Token::LeftBrace) => {
                self.consume();
                self.consume_qq_map()
            }
            // `#{a ~b} => #{'a b}
            Some(Token::HashBrace) => {
                self.consume();
                self.consume_qq_set()
            }
            // `x => 'x
            _ => self.next()
                .ok_or(anyhow!("expected expression after `"))?
                .map(|e| SExpr::quoted(e))
        }
    }

    fn consume_unquote(&mut self) -> Result<SExpr> {
        self.consume(); // consume ~
        self.next()
            .ok_or(anyhow!("Invalid Unquote expression, no expr after \'"))
            .flatten()
            .map(|e| SExpr::list_of(&[e]))
    }

    fn consume_unquote_splice(&mut self) -> Result<SExpr> {
        self.consume(); // consume ~
        self.next()
            .ok_or(anyhow!("Invalid UnquoteSplice expression, no expr after \'"))
            .flatten()
            .map(|e| e)
    }

    

}



impl std::fmt::Debug for SExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SExpr::Int(n) => write!(f, "Int({})", n),
            SExpr::Bool(b) => write!(f, "Bool({})", b),
            SExpr::String(s) => write!(f, "String({:?})", s),
            SExpr::Symbol(ns, s) => if ns.is_empty() { write!(f, "Symbol({})", s) } else { write!(f, "Symbol({}/{})", ns, s)} ,
            SExpr::List(l) => write!(f, "List({:?})", l),
            SExpr::Vector(v) => write!(f, "Vector({:?})", v),
            SExpr::Map(pairs) => write!(f, "Map({:?})", pairs),
            SExpr::Set(elems) => write!(f, "Set({:?})", elems),
            SExpr::BuiltinFn(name, _) => write!(f, "BuiltinFn({})", name),
            SExpr::Atom(cell) => write!(f, "Atom({:?})", cell.borrow()),
            SExpr::Keyword(ns, k) => if ns.is_empty() { write!(f, "Keyword({})", k) } else { write!(f, "Keyword({}/{})", ns, k)}
            SExpr::Float(v) => write!(f, "Float({})", v),
            SExpr::Char(c) => write!(f, "Char({:?})", c),
        }
    }
}

impl PartialEq for SExpr {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (SExpr::Int(a), SExpr::Int(b)) => a == b,
            (SExpr::Float(a), SExpr::Float(b)) => a == b,
            (SExpr::Char(a), SExpr::Char(b)) => a == b,
            (SExpr::Bool(a), SExpr::Bool(b)) => a == b,
            (SExpr::String(a), SExpr::String(b)) => a == b,
            (SExpr::Symbol(ns_a, a), SExpr::Symbol(ns_b, b)) => ns_a == ns_b && a == b,
            (SExpr::Keyword(ns_a, a), SExpr::Keyword(ns_b, b)) => ns_a == ns_b && a == b,
            (SExpr::List(a), SExpr::List(b)) => a == b,
            (SExpr::Vector(a), SExpr::Vector(b)) => a == b,
            // Map/Set are logically unordered — and when reflected from a runtime
            // HashMap (e.g. macro expansion) the iteration order is nondeterministic,
            // so compare order-independently.
            (SExpr::Map(a), SExpr::Map(b)) =>
                a.len() == b.len() && a.iter().all(|pair| b.contains(pair)),
            (SExpr::Set(a), SExpr::Set(b)) =>
                a.len() == b.len() && a.iter().all(|e| b.contains(e)),
            (SExpr::BuiltinFn(n1, _), SExpr::BuiltinFn(n2, _)) => n1 == n2,
            (SExpr::Atom(a), SExpr::Atom(b)) => std::rc::Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Reader syntax for a char: named literals for the whitespace chars
/// (`\newline`, `\space`, `\tab`, `\return`), `\c` otherwise. Shared by
/// every display path (SExpr, runtime values, map keys).
pub fn char_display(c: char) -> String {
    match c {
        '\n' => "\\newline".to_string(),
        ' ' => "\\space".to_string(),
        '\t' => "\\tab".to_string(),
        '\r' => "\\return".to_string(),
        c => format!("\\{c}"),
    }
}

impl std::fmt::Display for SExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SExpr::Int(n) => write!(f, "{}", n),
            SExpr::Float(n) => write!(f, "{:?}", n),
            SExpr::Char(c) => write!(f, "{}", char_display(*c)),
            SExpr::Bool(b) => write!(f, "{}", if *b { "true" } else { "false" }),
            SExpr::String(s) => write!(f, "\"{}\"", s),
            SExpr::Symbol(ns, s) => if ns.is_empty() { write!(f, "{}", s) } else {  write!(f, "{}/{}", ns, s) },
            SExpr::Keyword(ns, s) => if ns.is_empty() { write!(f, ":{}", s) } else {  write!(f, ":{}/{}", ns, s) },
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
            SExpr::Atom(cell) => match &*cell.borrow() {
                // The interpreter's nil is the `nil` symbol, which prints as itself.
                SExpr::String(s) => write!(f, "#<atom {}>", s),
                held => write!(f, "#<atom {}>", held),
            },
            
        }
    }
}


#[cfg(test)]
mod parser_tests {
    use super::*;

    // Helper that calls parse() with the default namespace.
    // Use everywhere in tests so we don't repeat the Namespaces setup.
    const AT: Token = Token::At { space_before: false, space_after: false };
    const AT_HEAD: Token = Token::At { space_before: false, space_after: true };

    fn parse_default(tokens: &[Token]) -> Result<Vec<SExpr>> {
        let ns = Namespaces::new_default();
        parse(tokens, &ns)
    }

    // Helper to parse and get first result
    fn parse_one(tokens: &[Token]) -> SExpr {
        parse_default(tokens).unwrap().into_iter().next().unwrap()
    }

    // Helper to parse and get all results
    fn parse_ok(tokens: &[Token]) -> Vec<SExpr> {
        parse_default(tokens).unwrap()
    }

    // ===== Scalar Values =====

    #[test]
    fn parse_int() {
        assert_eq!(parse_one(&[Token::Int(42)]), SExpr::Int(42));
    }

    #[test]
    fn parse_float() {
        assert_eq!(parse_one(&[Token::Float(3.5)]), SExpr::Float(3.5));
        assert_eq!(parse_one(&[Token::Float(0.0)]), SExpr::Float(0.0));
    }

    #[test]
    fn parse_negative_float() {
        // The lexer emits Token::Float(-3.5) for `-3.5`; consume_float must
        // round-trip the sign into the SExpr.
        assert_eq!(parse_one(&[Token::Float(-3.5)]), SExpr::Float(-3.5));
        assert_eq!(parse_one(&[Token::Char('a')]), SExpr::Char('a'));
    }

    #[test]
    fn parse_float_in_list() {
        // (+ 1.5 2) — a float mixes with an int inside a form
        assert_eq!(
            parse_one(&[
                Token::LeftParen, Token::symbol("+"),
                Token::Float(1.5), Token::Int(2),
                Token::RightParen,
            ]),
            SExpr::List(vec![SExpr::symbol("+"), SExpr::Float(1.5), SExpr::Int(2)])
        );
    }

    #[test]
    fn float_display_preserves_decimal() {
        // Display uses {:?} so whole-valued floats keep their `.0` and don't
        // render as ints (1.0, not 1).
        assert_eq!(format!("{}", SExpr::Float(1.0)), "1.0");
        assert_eq!(format!("{}", SExpr::Float(3.5)), "3.5");
        assert_eq!(format!("{}", SExpr::Float(-2.0)), "-2.0");
        assert_eq!(format!("{}", SExpr::Char('a')), "\\a");
        assert_eq!(format!("{}", SExpr::Char('\n')), "\\newline");
        assert_eq!(format!("{}", SExpr::Char(' ')), "\\space");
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

        // x@Int
        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::symbol("Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")])
        );

        // x@core/Int — qualified type symbols must keep their namespace,
        // not get silently rebuilt as a bare symbol (regression test)
        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::symbol("core/Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::qualified_symbol("core", "Int")])
        );

        // x@[Int]
        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::LeftBracket, Token::symbol("Int"), Token::RightBracket]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::vector_of(&[SExpr::symbol("Int")])])
        );

        // x@(fn [Int] Int)
        assert_eq!(
            parse_one(&[
                Token::symbol("x"), AT,
                Token::LeftParen, Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("Int"), Token::RightBracket,
                Token::symbol("Int"), Token::RightParen
            ]),
            SExpr::list_of(&[
                SExpr::symbol("@"),
                SExpr::symbol("x"),
                SExpr::list_of(&[SExpr::symbol("fn"), SExpr::vector_of(&[SExpr::symbol("Int")]), SExpr::symbol("Int")])
            ])
        );

        // x@{String Int}
        assert_eq!(
            parse_one(&[
                Token::symbol("x"), AT,
                Token::LeftBrace, Token::symbol("String"), Token::symbol("Int"), Token::RightBrace
            ]),
            SExpr::list_of(&[
                SExpr::symbol("@"),
                SExpr::symbol("x"),
                SExpr::Map(vec![(SExpr::symbol("String"), SExpr::symbol("Int"))])
            ])
        );

        // x@#{String}
        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::HashBrace, Token::symbol("String"), Token::RightBrace]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::Set(vec![SExpr::symbol("String")])])
        );

        // x@'(Int)
        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::Quote, Token::LeftParen, Token::symbol("Int"), Token::RightParen]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::quoted(SExpr::list_of(&[SExpr::symbol("Int")]))])
        );

        // trailing @ with no type form
        assert!(parse_default(&[Token::symbol("x"), AT]).is_err());

        // @ followed by a scalar literal isn't a valid type form
        assert!(parse_default(&[Token::symbol("x"), AT, Token::Int(1)]).is_err());

        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::symbol("Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")])
        );

        assert_eq!(
            parse_one(&[Token::symbol("x"), AT, Token::LeftBracket, Token::symbol("Int"), Token::RightBracket]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::vector_of(&[SExpr::symbol("Int")])])
        );
    }

    fn read(source: &str) -> Result<Vec<SExpr>> {
        parse_default(&crate::lexer::tokenize(source)?)
    }

    fn read_one(source: &str) -> SExpr {
        read(source).unwrap().into_iter().next().unwrap()
    }

    #[test]
    fn infix_annotation_applies_to_any_form() {
        assert_eq!(read_one("1@Int"), read_one("(@ 1 Int)"));
        assert_eq!(read_one("\"s\"@String"), read_one("(@ \"s\" String)"));
        assert_eq!(read_one("(+ (* 2 3) 4)@Int"), read_one("(@ (+ (* 2 3) 4) Int)"));
        assert_eq!(read_one("[1 2]@[Int]"), read_one("(@ [1 2] [Int])"));
        assert_eq!(read_one("(atom 0)@(Atom Int)"), read_one("(@ (atom 0) (Atom Int))"));
    }

    #[test]
    fn whitespace_separates_an_annotation_from_a_deref() {
        // `a @Int` is two forms; only `a@Int` annotates.
        assert_eq!(
            read_one("(f a @b)"),
            SExpr::list_of(&[
                SExpr::symbol("f"),
                SExpr::symbol("a"),
                SExpr::list_of(&[SExpr::symbol("deref"), SExpr::symbol("b")]),
            ])
        );
        assert_eq!(read_one("(f a@b)"), read_one("(f (@ a b))"));
        assert_eq!(
            read_one("[x @a]"),
            SExpr::vector_of(&[
                SExpr::symbol("x"),
                SExpr::list_of(&[SExpr::symbol("deref"), SExpr::symbol("a")]),
            ])
        );
    }

    #[test]
    fn deref_sugar_takes_one_whole_form() {
        let deref = |e: SExpr| SExpr::list_of(&[SExpr::symbol("deref"), e]);
        assert_eq!(read_one("@a"), deref(SExpr::symbol("a")));
        assert_eq!(read_one("@@a"), deref(deref(SExpr::symbol("a"))));
        assert_eq!(read_one("@(f x)"), deref(read_one("(f x)")));
        assert_eq!(read_one("'@a"), SExpr::quoted(deref(SExpr::symbol("a"))));
        // `(@x Int)` calls what the atom holds; `(@ x Int)` annotates.
        assert_eq!(
            read_one("(@x 1)"),
            SExpr::list_of(&[deref(SExpr::symbol("x")), SExpr::Int(1)])
        );
        // A deref can itself be annotated: the read is asserted, not the atom.
        assert_eq!(read_one("@a@Int"), read_one("(@ (deref a) Int)"));
    }

    #[test]
    fn an_at_sign_standing_alone_reads_as_the_symbol() {
        let at = SExpr::symbol("@");
        assert_eq!(read_one("@"), at);
        assert_eq!(read_one("(f x @ Int)"),
            SExpr::list_of(&[SExpr::symbol("f"), SExpr::symbol("x"), at.clone(), SExpr::symbol("Int")]));
        assert_eq!(read("x@ Int").unwrap(), vec![SExpr::symbol("x"), at.clone(), SExpr::symbol("Int")]);
        assert_eq!(read_one("(f x @)"),
            SExpr::list_of(&[SExpr::symbol("f"), SExpr::symbol("x"), at.clone()]));
        assert_eq!(read_one("(@ x)"), SExpr::list_of(&[at.clone(), SExpr::symbol("x")]));
        assert_eq!(read_one("(@ x Int extra)"),
            SExpr::list_of(&[at.clone(), SExpr::symbol("x"), SExpr::symbol("Int"), SExpr::symbol("extra")]));
    }

    #[test]
    fn unquote_splice_is_not_a_deref() {
        assert_eq!(
            crate::lexer::tokenize("`(f ~@xs)").unwrap(),
            vec![
                Token::QuasiQuote, Token::LeftParen, Token::symbol("f"),
                Token::UnquoteSplice, Token::symbol("xs"), Token::RightParen,
            ]
        );
    }

    #[test]
    fn annotations_inside_a_quasiquote_template_read() {
        // Each of these was a reader error, or read the unquote as a type name.
        for source in [
            "`(@ ~v Int)",
            "`(@ ~v ~t)",
            "`(let [x@~t ~v] x)",
            "`(@ (atom ~v) (Atom ~t))",
            "`(atom ~v)@(Atom ~t)",
            "`(f @~a)",
        ] {
            assert!(read(source).is_ok(), "{source}: {:?}", read(source).err());
        }
    }

    // ===== Prefix `(@ expr Type)` form =====

    /// `x@Type` is documented as reader *sugar* for `(@ x Type)`
    /// (proposals/type-annotations-implementation.md §3.2), so the two surfaces
    /// must read to the same SExpr for every type form in the grammar. If this
    /// ever diverges, the sugar isn't sugar and the IR builder sees two shapes.
    ///
    /// `Token` isn't `Clone`, so each case rebuilds its tokens via a thunk.
    #[test]
    fn parse_prefix_at_form_is_identical_to_infix_sugar() {
        let type_forms: Vec<(&str, fn() -> Vec<Token>)> = vec![
            ("Int", || vec![Token::symbol("Int")]),
            ("core/Int", || vec![Token::symbol("core/Int")]),
            ("[Int]", || vec![Token::LeftBracket, Token::symbol("Int"), Token::RightBracket]),
            ("(fn [Int] Int)", || vec![
                Token::LeftParen, Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("Int"), Token::RightBracket,
                Token::symbol("Int"), Token::RightParen,
            ]),
            ("{String Int}", || vec![
                Token::LeftBrace, Token::symbol("String"), Token::symbol("Int"), Token::RightBrace,
            ]),
            ("#{String}", || vec![Token::HashBrace, Token::symbol("String"), Token::RightBrace]),
            ("'(Int)", || vec![
                Token::Quote, Token::LeftParen, Token::symbol("Int"), Token::RightParen,
            ]),
        ];

        for (label, make_type) in type_forms {
            // x@T
            let mut sugar = vec![Token::symbol("x"), AT];
            sugar.extend(make_type());

            // (@ x T)
            let mut prefix = vec![Token::LeftParen, AT_HEAD, Token::symbol("x")];
            prefix.extend(make_type());
            prefix.push(Token::RightParen);

            assert_eq!(
                parse_one(&sugar), parse_one(&prefix),
                "sugar and prefix surfaces diverged for type form: {}", label
            );
        }
    }

    #[test]
    fn parse_prefix_at_form_in_fn_param_position() {
        // (fn [(@ x Int)] x)
        let parsed = parse_one(&[
            Token::LeftParen, Token::symbol("fn"),
                Token::LeftBracket,
                    Token::LeftParen, AT_HEAD, Token::symbol("x"), Token::symbol("Int"), Token::RightParen,
                Token::RightBracket,
                Token::symbol("x"),
            Token::RightParen,
        ]);

        assert_eq!(
            parsed,
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[
                    SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")])
                ]),
                SExpr::symbol("x"),
            ])
        );

        // ...and is indistinguishable from the sugar spelling `(fn [x@Int] x)`
        assert_eq!(parsed, parse_one(&[
            Token::LeftParen, Token::symbol("fn"),
                Token::LeftBracket, Token::symbol("x"), AT, Token::symbol("Int"), Token::RightBracket,
                Token::symbol("x"),
            Token::RightParen,
        ]));
    }

    #[test]
    fn parse_prefix_at_form_in_let_binding_position() {
        // (let [(@ x Int) 5] x)
        let parsed = parse_one(&[
            Token::LeftParen, Token::symbol("let"),
                Token::LeftBracket,
                    Token::LeftParen, AT_HEAD, Token::symbol("x"), Token::symbol("Int"), Token::RightParen,
                    Token::Int(5),
                Token::RightBracket,
                Token::symbol("x"),
            Token::RightParen,
        ]);

        assert_eq!(
            parsed,
            SExpr::list_of(&[
                SExpr::symbol("let"),
                SExpr::vector_of(&[
                    SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")]),
                    SExpr::Int(5),
                ]),
                SExpr::symbol("x"),
            ])
        );

        // ...and is indistinguishable from the sugar spelling `(let [x@Int 5] x)`
        assert_eq!(parsed, parse_one(&[
            Token::LeftParen, Token::symbol("let"),
                Token::LeftBracket, Token::symbol("x"), AT, Token::symbol("Int"), Token::Int(5), Token::RightBracket,
                Token::symbol("x"),
            Token::RightParen,
        ]));
    }

    /// The prefix form is the documented escape hatch for exactly the cases the
    /// sugar refuses (§3.2 Change 2), so it must accept non-symbol expressions.
    /// Enforcing symbol-ness in *binding* position is the IR builder's job
    /// (`extract_type_annotation`), not the reader's.
    #[test]
    fn parse_prefix_at_form_allows_non_symbol_expressions() {
        // (@ 5 Int) — `5@Int` is a parse error; this spelling is not
        assert_eq!(
            parse_one(&[Token::LeftParen, AT_HEAD, Token::Int(5), Token::symbol("Int"), Token::RightParen]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::Int(5), SExpr::symbol("Int")])
        );

        // (@ (foo) Int) — annotation on a call result
        assert_eq!(
            parse_one(&[
                Token::LeftParen, AT_HEAD,
                    Token::LeftParen, Token::symbol("foo"), Token::RightParen,
                    Token::symbol("Int"),
                Token::RightParen,
            ]),
            SExpr::list_of(&[
                SExpr::symbol("@"),
                SExpr::list_of(&[SExpr::symbol("foo")]),
                SExpr::symbol("Int"),
            ])
        );
    }

    #[test]
    fn an_unclosed_prefix_at_form_is_a_reader_error() {
        assert!(parse_default(&[Token::LeftParen, AT_HEAD, Token::symbol("x")]).is_err());
        assert!(parse_default(&[Token::LeftParen, AT_HEAD]).is_err());
    }

    #[test]
    fn the_infix_sugar_rejects_a_scalar_type_form() {
        assert!(parse_default(&[Token::symbol("x"), AT, Token::Int(1)]).is_err());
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

    // Quasiquote tests — parser desugars inline to concat/list calls.
    // `(a b)        => (concat (list 'a) (list 'b))
    // `(a ~x b)     => (concat (list 'a) (list x) (list 'b))
    // `(a ~@xs b)   => (concat (list 'a) xs (list 'b))
    // `(a (b c))    => (concat (list 'a) (list (concat (list 'b) (list 'c))))

    /// `qq_list("x")` for a regular template symbol — qualified to "user" by
    /// parse-time hygiene. Use `qq_list_bare` for special forms / primops
    /// (e.g., `if`, `+`) which stay bare.
    fn qq_list(sym: &str) -> SExpr {
        SExpr::list_of(&[
            SExpr::symbol("list"),
            SExpr::quoted(SExpr::Symbol("user".to_string(), sym.to_string())),
        ])
    }

    fn qq_list_bare(sym: &str) -> SExpr {
        SExpr::list_of(&[SExpr::symbol("list"), SExpr::quoted(SExpr::symbol(sym))])
    }

    fn qq_int(n: i64) -> SExpr {
        SExpr::list_of(&[SExpr::symbol("list"), SExpr::quoted(SExpr::Int(n))])
    }

    fn qq_unquote(expr: SExpr) -> SExpr {
        SExpr::list_of(&[SExpr::symbol("list"), expr])
    }

    fn qq_concat(parts: &[SExpr]) -> SExpr {
        let mut v = vec![SExpr::symbol("concat")];
        v.extend_from_slice(parts);
        SExpr::List(v)
    }

    #[test]
    fn parse_quasiquoted_symbol() {
        // `x => 'x
        assert_eq!(
            parse_one(&[Token::QuasiQuote, Token::symbol("x")]),
            SExpr::quoted(SExpr::symbol("x"))
        );
    }

    #[test]
    fn parse_quasiquoted_list() {
        // `(a b c) => (concat (list 'a) (list 'b) (list 'c))
        assert_eq!(
            parse_one(&[
                Token::QuasiQuote,
                Token::LeftParen,
                Token::symbol("a"), Token::symbol("b"), Token::symbol("c"),
                Token::RightParen
            ]),
            qq_concat(&[qq_list("a"), qq_list("b"), qq_list("c")])
        );
    }

    #[test]
    fn parse_unquote_symbol() {
        // ~x => (list x)  (bare unquote outside quasiquote)
        assert_eq!(
            parse_one(&[Token::Unquote, Token::symbol("x")]),
            SExpr::list_of(&[SExpr::symbol("x")])
        );
    }

    #[test]
    fn parse_unquote_splice_symbol() {
        // ~@xs => xs  (bare splice outside quasiquote)
        assert_eq!(
            parse_one(&[Token::UnquoteSplice, Token::symbol("xs")]),
            SExpr::symbol("xs")
        );
    }

    #[test]
    fn parse_quasiquoted_map_and_set_evaluate_their_unquotes() {
        // `{:a ~x} => {(quote :a) x}
        let tokens = crate::lexer::tokenize("`{:a ~x b 1}").unwrap();
        assert_eq!(
            parse_one(&tokens),
            SExpr::Map(vec![
                (SExpr::quoted(SExpr::keyword("a")), SExpr::symbol("x")),
                (SExpr::quoted(SExpr::qualified_symbol("user", "b")), SExpr::quoted(SExpr::Int(1))),
            ])
        );
        // `#{~x 2} => #{x (quote 2)}, also nested in a quasiquoted list
        let tokens = crate::lexer::tokenize("`(f #{~x 2})").unwrap();
        assert_eq!(
            parse_one(&tokens),
            qq_concat(&[
                SExpr::list_of(&[SExpr::symbol("list"), SExpr::quoted(SExpr::qualified_symbol("user", "f"))]),
                SExpr::list_of(&[SExpr::symbol("list"), SExpr::Set(vec![SExpr::symbol("x"), SExpr::quoted(SExpr::Int(2))])]),
            ])
        );
        let tokens = crate::lexer::tokenize("`{:a}").unwrap();
        assert!(parse_default(&tokens).is_err(), "an odd number of forms is not a map");
    }

    #[test]
    fn parse_quasiquote_with_unquote() {
        // `(+ ~(* 2 3) 4)
        // => (concat (list '+) (list (* 2 3)) (list '4))
        assert_eq!(
            parse_one(&[
                Token::QuasiQuote,
                Token::LeftParen,
                Token::symbol("+"),
                Token::Unquote,
                Token::LeftParen,
                Token::symbol("*"), Token::Int(2), Token::Int(3),
                Token::RightParen,
                Token::Int(4),
                Token::RightParen
            ]),
            qq_concat(&[
                qq_list_bare("+"),  // primop, stays bare
                qq_unquote(SExpr::list_of(&[SExpr::symbol("*"), SExpr::Int(2), SExpr::Int(3)])),
                qq_int(4),
            ])
        );
    }

    #[test]
    fn parse_quasiquote_with_splice() {
        // `(do ~@body) => (concat (list 'do) body)
        assert_eq!(
            parse_one(&[
                Token::QuasiQuote,
                Token::LeftParen,
                Token::symbol("do"),
                Token::UnquoteSplice, Token::symbol("body"),
                Token::RightParen
            ]),
            qq_concat(&[qq_list_bare("do"), SExpr::symbol("body")])  // do is special form, stays bare
        );
    }

    #[test]
    fn parse_quasiquote_with_unquote_and_splice() {
        // `(if ~test (do ~@body) nil)
        // => (concat (list 'if) (list test) (list (concat (list 'do) body)) (list 'nil))
        assert_eq!(
            parse_one(&[
                Token::QuasiQuote,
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
            qq_concat(&[
                qq_list_bare("if"),     // special form
                qq_unquote(SExpr::symbol("test")),
                SExpr::list_of(&[SExpr::symbol("list"), qq_concat(&[qq_list_bare("do"), SExpr::symbol("body")])]),  // do is special form
                qq_list_bare("nil"),    // special form
            ])
        );
    }

    #[test]
    fn parse_nested_quasiquote() {
        // `(a `(b ~c))
        // inner `(b ~c) => (concat (list 'b) (list c))
        // outer wraps it: (concat (list 'a) (list (concat (list 'b) (list c))))
        // BUT: inner ` hits next_quoted's fallback (not LeftParen), so it goes through
        // self.next() which calls consume_quasi_quote, producing the desugared inner form,
        // then next_quoted wraps it in (list '...)
        // Actually: Token::QuasiQuote in next_quoted hits the _ arm, calls self.next()
        // which dispatches to consume_quasi_quote, returning the desugared inner.
        // Then wraps in (list (quoted <desugared>)).
        assert_eq!(
            parse_one(&[
                Token::QuasiQuote,
                Token::LeftParen,
                Token::symbol("a"),
                Token::QuasiQuote,
                Token::LeftParen,
                Token::symbol("b"),
                Token::Unquote, Token::symbol("c"),
                Token::RightParen,
                Token::RightParen
            ]),
            qq_concat(&[
                qq_list("a"),
                SExpr::list_of(&[
                    SExpr::symbol("list"),
                    SExpr::quoted(qq_concat(&[qq_list("b"), qq_unquote(SExpr::symbol("c"))])),
                ]),
            ])
        );
    }

    #[test]
    fn parse_unquote_expression() {
        // ~(+ 1 2) => (list (+ 1 2))  (bare unquote wraps in list)
        assert_eq!(
            parse_one(&[
                Token::Unquote,
                Token::LeftParen,
                Token::symbol("+"), Token::Int(1), Token::Int(2),
                Token::RightParen
            ]),
            SExpr::list_of(&[SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)])])
        );
    }

    #[test]
    fn parse_splice_expression() {
        // ~@(rest args) => (rest args)  (bare splice passes through)
        assert_eq!(
            parse_one(&[
                Token::UnquoteSplice,
                Token::LeftParen,
                Token::symbol("rest"), Token::symbol("args"),
                Token::RightParen
            ]),
            SExpr::list_of(&[SExpr::symbol("rest"), SExpr::symbol("args")])
        );
    }

    #[test]
    fn parse_macro_defn_style() {
        // (defmacro when [test body] `(if ~test ~body nil))
        // The quasiquote body desugars to:
        // (concat (list 'if) (list test) (list body) (list 'nil))
        assert_eq!(
            parse_one(&[
                Token::LeftParen,
                Token::symbol("defmacro"), Token::symbol("when"),
                Token::LeftBracket,
                Token::symbol("test"), Token::symbol("body"),
                Token::RightBracket,
                Token::QuasiQuote,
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
                qq_concat(&[
                    qq_list_bare("if"),    // special form
                    qq_unquote(SExpr::symbol("test")),
                    qq_unquote(SExpr::symbol("body")),
                    qq_list_bare("nil"),   // special form
                ]),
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
        assert!(parse_default(&[Token::LeftParen, Token::Int(1)]).is_err());
    }

    #[test]
    fn unclosed_vector() {
        assert!(parse_default(&[Token::LeftBracket, Token::Int(1)]).is_err());
    }

    #[test]
    fn unexpected_closing_paren() {
        assert!(parse_default(&[Token::RightParen]).is_err());
    }

    #[test]
    fn unexpected_closing_bracket() {
        assert!(parse_default(&[Token::RightBracket]).is_err());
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