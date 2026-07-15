
use anyhow::{bail, anyhow, Result};

use crate::ir::special_forms::{ QUOTE, is_prim_op, is_special_form};
use crate::ir::namespaces::Namespaces;
use crate::lexer::Token;

pub fn parse<'a>(tokens: &'a [Token], namespaces: &'a Namespaces) -> Result<Vec<SExpr>> {
    Parser::new(tokens, namespaces).collect()

}

/// Walk an SExpr and qualify bare symbols to the given namespace.
/// Used by quasiquote (`syntax-quote`) to bake current_ns into template
/// symbols at parse time, achieving Clojure-style hygiene without any
/// post-eval qualification of user code. Args passed via `~unquote` are
/// parsed via the regular path and stay bare; only template symbols
/// (the bare arm of `next_quoted`) flow through here.
///
/// Skipped (stay bare):
/// - Special forms (`if`, `fn`, `def`, `let`, `do`, `defmacro`, `nil`)
/// - Primops (`+`, `-`, `*`, `list`, `concat`, `count`, etc.)
/// - Symbols already qualified (non-empty ns)
/// - Quoted contents — `'foo` is an explicit symbol-as-data literal.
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
    Bool(bool),
    String(String), 
    Symbol(String, String),
    Keyword(String, String),
    List(Vec<SExpr>),
    Vector(Vec<SExpr>),
    Map(Vec<(SExpr, SExpr)>),
    Set(Vec<SExpr>),
    BuiltinFn(String, fn(&[SExpr]) -> anyhow::Result<SExpr>),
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
    /// Read-only reference for resolving the current namespace name when
    /// qualifying quasiquote template symbols. Read on demand so that if
    /// callers ever switch ns mid-program (e.g., via `(ns ...)` between
    /// parse calls), the next parse picks up the new value.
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
                if matches!(self.peek(), Some(Token::At)) {
                    if let sexpr @ SExpr::Symbol(_, _) = sexpr {
                        self.consume(); // consume '@'
                        let ty_expr = self.consume_type_expr();
                        match ty_expr {
                            Ok(ty_expr) => Some(Ok(SExpr::list_of(&[SExpr::symbol("@"), sexpr, ty_expr]))),
                            e => Some(e),
                        }

                    } else {
                        Some(Err(anyhow!("@ Type annotations only allowed on symbols, found: {}", sexpr)))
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

    /// Parse a quasiquoted list body: elements between ( and ), desugared to (concat ...).
    /// Caller must consume the opening '(' before calling. Consumes the closing ')'.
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

    /// Parse a quasiquoted vector body: elements between [ and ], desugared to
    /// (vec ...). Caller consumes the opening '['; this consumes the closing ']'.
    /// Unlike a list (built via concat of `(list ...)` parts), a vector is built
    /// by `vec`, a variadic vector constructor, so each element is a *direct*
    /// positional arg:
    ///   bare expr => 'expr   — template symbol; qualified to current_ns for hygiene.
    ///   ~expr     => expr    — unquoted; embedded as-is.
    ///   (...)     => (concat ...)   — nested qq list; evaluates to a list value.
    ///   [...]     => (vec ...)      — nested qq vector.
    /// `~@` splice is unsupported here: `vec` takes positional args, not a spliced
    /// sequence. The common case (binding vectors like `[t# ~a]`) needs no splice.
    fn consume_qq_vector(&mut self) -> Result<SExpr> {
        let mut parts = vec![SExpr::symbol("vec")];
        loop {
            match self.peek() {
                Some(Token::RightBracket) => break,
                None => bail!("unclosed quasiquoted vector"),
                Some(Token::UnquoteSplice) =>
                    bail!("unquote-splice (~@) is not supported inside a quasiquoted vector"),
                Some(Token::Unquote) => {
                    self.consume();
                    parts.push(self.next().ok_or(anyhow!("expected expression after ~"))??);
                }
                Some(Token::LeftParen) => {
                    self.consume();
                    parts.push(self.consume_qq_list()?);
                }
                Some(Token::LeftBracket) => {
                    self.consume();
                    parts.push(self.consume_qq_vector()?);
                }
                Some(Token::QuasiQuote) => {
                    let inner = self.next().ok_or(anyhow!("expected expression after `"))??;
                    parts.push(SExpr::quoted(inner));
                }
                Some(_) => {
                    let current_ns = self.current_ns().to_string();
                    let e = self.next().ok_or(anyhow!("unexpected end in quasiquoted vector"))??;
                    parts.push(SExpr::quoted(qualify_template_sexpr(e, &current_ns)));
                }
            }
        }
        self.consume(); // consume ]
        Ok(SExpr::List(parts))
    }

    /// Parse the next element inside a quasiquoted list.
    /// Wraps result for use as an arg to (concat ...):
    ///   bare expr => (list 'expr)   — template symbol; qualified to current_ns
    ///                                 here to bake in macro hygiene at parse time.
    ///   ~expr     => (list expr)    — unquoted; embedded as-is, no qualification.
    ///   ~@expr    => expr           — unquote-splice; same.
    ///   (...)     => (list (concat ...))   — recursive qq; symbols inside its
    ///                                        bare arms get qualified by recursion.
    ///   [...]     => (list (vec ...))      — recursive qq vector.
    fn next_quoted(&mut self) -> Option<Result<SExpr>> {
        Some(match self.peek()? {
            Token::Unquote => {
                self.consume();
                self.next()?
                    .map(|e| SExpr::list_of(&[SExpr::symbol("list"), e]))
            },
            Token::UnquoteSplice => {
                self.consume();
                self.next()?
            },
            Token::LeftParen => {
                self.consume();
                self.consume_qq_list()
                    .map(|concat| SExpr::list_of(&[SExpr::symbol("list"), concat]))
            }
            Token::LeftBracket => {
                self.consume();
                self.consume_qq_vector()
                    .map(|vec_form| SExpr::list_of(&[SExpr::symbol("list"), vec_form]))
            }
            Token::QuasiQuote => {
                // Nested quasiquote — the inner `\`` already applied its own
                // hygiene (qualified its template symbols). Don't re-qualify
                // the result here, just embed it as a literal.
                self.next()?.map(|inner|
                    SExpr::list_of(&[SExpr::symbol("list"), SExpr::quoted(inner)])
                )
            }
            _ => {
                let current_ns = self.current_ns().to_string();
                self.next()?.map(|e| {
                    let qualified = qualify_template_sexpr(e, &current_ns);
                    SExpr::list_of(&[SExpr::symbol("list"), SExpr::quoted(qualified)])
                })
            }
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
        if matches!(self.peek(), Some(Token::At)) {
            return self.consume_at_form();
        }
        let vec_contents = self.consume_while(|t| t != &Token::RightParen);
        self.close_list_and_return(SExpr::List(vec_contents?))
    }

    fn consume_at_form(&mut self) -> Result<SExpr> {
        self.consume(); // consume '@'

        let expr = self.consume_expr()
            .ok_or(anyhow!("(@ ...) form requires an expression before type form"))??;
        let type_expr = self.consume_type_expr()?;
        
        match self.peek() {
            Some(Token::RightParen) => {
                self.consume();
                Ok(SExpr::list_of(&[SExpr::symbol("@"), expr, type_expr]))
            }
            _ => bail!("(@ expr Type) takes exactly two forms, found extra input: {:?}", self.peek()),
        }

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
            // The lexer strips only the FIRST `:`. A `::`-prefixed keyword
            // therefore arrives with a leading `:` still on `body` — these are
            // auto-resolved: `::name` → current ns, `::alias/name` → the ns the
            // alias points to (resolved here, at read time).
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

            // Literal keyword. Only treat `/` as a ns separator when both sides
            // are non-empty; otherwise it's a bare keyword (e.g. `:/`). The ns of
            // a literal `:ns/name` is kept verbatim — not resolved or validated.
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
            SExpr::Keyword(ns, k) => if ns.is_empty() { write!(f, "Keyword({})", k) } else { write!(f, "Keyword({}/{})", ns, k)} 
        }
    }
}

impl PartialEq for SExpr {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (SExpr::Int(a), SExpr::Int(b)) => a == b,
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
            
        }
    }
}


#[cfg(test)]
mod parser_tests {
    use super::*;

    // Helper that calls parse() with the default namespace.
    // Use everywhere in tests so we don't repeat the Namespaces setup.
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
            parse_one(&[Token::symbol("x"), Token::At, Token::symbol("Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")])
        );

        // x@core/Int — qualified type symbols must keep their namespace,
        // not get silently rebuilt as a bare symbol (regression test)
        assert_eq!(
            parse_one(&[Token::symbol("x"), Token::At, Token::symbol("core/Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::qualified_symbol("core", "Int")])
        );

        // x@[Int]
        assert_eq!(
            parse_one(&[Token::symbol("x"), Token::At, Token::LeftBracket, Token::symbol("Int"), Token::RightBracket]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::vector_of(&[SExpr::symbol("Int")])])
        );

        // x@(fn [Int] Int)
        assert_eq!(
            parse_one(&[
                Token::symbol("x"), Token::At,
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
                Token::symbol("x"), Token::At,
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
            parse_one(&[Token::symbol("x"), Token::At, Token::HashBrace, Token::symbol("String"), Token::RightBrace]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::Set(vec![SExpr::symbol("String")])])
        );

        // x@'(Int)
        assert_eq!(
            parse_one(&[Token::symbol("x"), Token::At, Token::Quote, Token::LeftParen, Token::symbol("Int"), Token::RightParen]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::quoted(SExpr::list_of(&[SExpr::symbol("Int")]))])
        );

        // trailing @ with no type form
        assert!(parse_default(&[Token::symbol("x"), Token::At]).is_err());

        // @ followed by a scalar literal isn't a valid type form
        assert!(parse_default(&[Token::symbol("x"), Token::At, Token::Int(1)]).is_err());

        assert_eq!(
            parse_one(&[Token::symbol("x"), Token::At, Token::symbol("Int")]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::symbol("Int")])
        );

        assert_eq!(
            parse_one(&[Token::symbol("x"), Token::At, Token::LeftBracket, Token::symbol("Int"), Token::RightBracket]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::symbol("x"), SExpr::vector_of(&[SExpr::symbol("Int")])])
        );
    }

    #[test]
    fn parse_fails_for_type_annotations_on_non_symbols() {
        // 1@Int
        assert!(
            parse_default(&[Token::Int(1), Token::At, Token::symbol("Int")]).is_err(),
        );

        // (+ (* 2 3) 4)@Int
        assert!(parse_default(&[
            Token::LeftParen,
                Token::symbol("+"),
                Token::LeftParen,
                    Token::symbol("*"), Token::Int(2), Token::Int(3),
                Token::RightParen,
                Token::Int(4),
            Token::RightParen,
            Token::At, Token::symbol("Int")
        ]).is_err())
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
            let mut sugar = vec![Token::symbol("x"), Token::At];
            sugar.extend(make_type());

            // (@ x T)
            let mut prefix = vec![Token::LeftParen, Token::At, Token::symbol("x")];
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
                    Token::LeftParen, Token::At, Token::symbol("x"), Token::symbol("Int"), Token::RightParen,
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
                Token::LeftBracket, Token::symbol("x"), Token::At, Token::symbol("Int"), Token::RightBracket,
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
                    Token::LeftParen, Token::At, Token::symbol("x"), Token::symbol("Int"), Token::RightParen,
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
                Token::LeftBracket, Token::symbol("x"), Token::At, Token::symbol("Int"), Token::Int(5), Token::RightBracket,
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
            parse_one(&[Token::LeftParen, Token::At, Token::Int(5), Token::symbol("Int"), Token::RightParen]),
            SExpr::list_of(&[SExpr::symbol("@"), SExpr::Int(5), SExpr::symbol("Int")])
        );

        // (@ (foo) Int) — annotation on a call result
        assert_eq!(
            parse_one(&[
                Token::LeftParen, Token::At,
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
    fn parse_prefix_at_form_rejects_malformed_forms() {
        // (@ x) — no type form
        assert!(parse_default(&[
            Token::LeftParen, Token::At, Token::symbol("x"), Token::RightParen
        ]).is_err());

        // (@) — nothing at all
        assert!(parse_default(&[Token::LeftParen, Token::At, Token::RightParen]).is_err());

        // (@ x Int extra) — arity: exactly one expr + one type form
        assert!(parse_default(&[
            Token::LeftParen, Token::At, Token::symbol("x"), Token::symbol("Int"),
            Token::symbol("extra"), Token::RightParen
        ]).is_err());

        // (@ x  — EOF mid-form
        assert!(parse_default(&[Token::LeftParen, Token::At, Token::symbol("x")]).is_err());

        // (@  — EOF right after the marker
        assert!(parse_default(&[Token::LeftParen, Token::At]).is_err());
    }

    /// Both surfaces route the type slot through `consume_type_expr`, so a bad
    /// type form must be rejected identically whichever way it's spelled. This
    /// shared validator is what makes the two surfaces actually converge.
    #[test]
    fn parse_prefix_at_form_rejects_scalar_type_forms_like_the_sugar_does() {
        // x@1
        assert!(parse_default(&[Token::symbol("x"), Token::At, Token::Int(1)]).is_err());
        // (@ x 1)
        assert!(parse_default(&[
            Token::LeftParen, Token::At, Token::symbol("x"), Token::Int(1), Token::RightParen
        ]).is_err());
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