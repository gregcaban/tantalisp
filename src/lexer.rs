use std::{iter::Peekable, str::Chars};

use anyhow::{bail, anyhow, Result};

#[derive(PartialEq, Debug)]
pub enum Token {
    Bool(bool),
    Int(i64),
    Float(f64),
    Char(char),
    String(String),
    Symbol(String),
    Keyword(String),
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    LeftBrace,
    RightBrace,
    HashBrace,  // #{
    Quote,    // '
    QuasiQuote, // `
    Unquote,  // ~
    UnquoteSplice, // ~@
    At { space_before: bool, space_after: bool }, // @
}

impl Token {
    pub fn string(s: &str) -> Token {
        Token::String(s.to_string())
    }

    pub fn symbol(s: &str) -> Token {
        Token::Symbol(s.to_string())
    }
}

pub struct Tokenizer<'a> {
    chars: Peekable<Chars<'a>>,
}

impl<'a> Tokenizer<'a> {
    pub fn new(input:&'a str) -> Self {
        Tokenizer { chars: input.chars().peekable() }
    }

    fn peek(&mut self) -> Option<&char> {
        self.chars.peek()
    }

    fn consume(&mut self) -> Option<char> {
        self.chars.next()
    }

    fn consume_while<F>(&mut self, predicate: F) -> String where F: Fn(char) -> bool {
        let mut res = String::new();
        while let Some(&ch) = self.peek() {
            if predicate(ch) {
                res.push(self.consume().unwrap());
            } else {
                break;
            }
        }
        res
    }

    fn consume_number(&mut self) -> Result<Token> {
        let mut text = String::new();
        if matches!(self.peek(), Some(&'-') | Some(&'+')) {
            text.push(self.consume().ok_or_else(|| { anyhow!("Failed to consume number")})?); // consume leading '+' | '-' sign
        }
        let int_part = self.consume_while(|ch| ch.is_ascii_digit());
        if int_part == "0" && matches!(self.peek(), Some(&'x') | Some(&'X')) {
            self.consume(); // consume 'x'
            let digits = self.consume_while(|c| is_symbol_char(&c));
            if digits.is_empty() || digits.len() > 16 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("Invalid hexadecimal literal '{}0x{}': expected 1 to 16 hex digits", text, digits);
            }
            // The literal names a 64-bit pattern: 0xffffffffffffffff is -1.
            let bits = u64::from_str_radix(&digits, 16)? as i64;
            return Ok(Token::Int(if text == "-" { bits.wrapping_neg() } else { bits }));
        }
        // if no digits folow sign
       
        if int_part.is_empty() {
             // Consume the rest as a symbol, for cases like `-`, `+`, `-foo`, `->`. 
            text.push_str(&self.consume_while(|c| is_symbol_char(&c)));
            return Ok(Token::Symbol(text));
        }
        text.push_str(&int_part);
        let mut is_float = false;
        if self.peek() == Some(&'.') {
            self.consume(); // consume '.'
            let frac_part = self.consume_while(|ch| ch.is_ascii_digit());
            text.push('.');
            text.push_str(&frac_part);
            is_float = true;
        }
        if matches!(self.peek(), Some(&'e') | Some(&'E')) {
            self.consume(); // consume 'e'|'E'
            let mut exp_sign = String::new();
            if matches!(self.peek(), Some(&'-') | Some(&'+')) {
                exp_sign.push(self.consume()
                    .ok_or_else(|| {anyhow!("Invalid float exponent, '{}e'", text)})?); // consume '+' | '-' exp sign
            }
            let digits = self.consume_while(|ch| {ch.is_ascii_digit()});
            if digits.is_empty() {
                bail!("Invalid float exponent, '{}e{}'", text, exp_sign);
            }
            text.push('e');
            text.push_str(&exp_sign);
            text.push_str(&digits);
            is_float = true;
        }

        if is_float {
            Ok(Token::Float(text.parse()?))
        } else {
            Ok(Token::Int(text.parse()?))
        }
    }

    /// `\a`, plus the named literals `\newline` `\space` `\tab` `\return`.
    /// The name is read as one symbol-char run: a single char is itself, a
    /// known name maps, anything else (incl. a bare `\`) is an error.
    fn consume_char(&mut self) -> Result<Token> {
        self.consume(); // consume '\'
        let name = self.consume_while(|c| is_symbol_char(&c));
        let mut chars = name.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Ok(Token::Char(c)),
            _ => match name.as_str() {
                "newline" => Ok(Token::Char('\n')),
                "space" => Ok(Token::Char(' ')),
                "tab" => Ok(Token::Char('\t')),
                "return" => Ok(Token::Char('\r')),
                "" => bail!("Expected a character after '\\'"),
                other => bail!("Unsupported character literal: \\{}", other),
            },
        }
    }

    /// A string literal, with the escapes `\n` `\t` `\r` `\\` and `\"`. An
    /// unknown escape is an error rather than a silent pass-through — a
    /// mistyped `\d` that quietly became a literal `\d` is the sort of
    /// invisible wrong answer this project refuses to ship.
    ///
    /// `\0` is deliberately NOT accepted: a `TAG_STRING`'s payload is a
    /// nul-terminated C string, so an interior nul would truncate the value
    /// (or fail in `CString::new`) far from the source that wrote it.
    fn consume_string(&mut self) -> Result<Token> {
        // consume opening quote
        self.consume();
        let mut str_contents = String::new();
        loop {
            match self.consume() {
                None => bail!("Encountered unterminated string!"),
                Some('"') => break,
                Some('\\') => match self.consume() {
                    None => bail!("Encountered unterminated string!"),
                    Some('n') => str_contents.push('\n'),
                    Some('t') => str_contents.push('\t'),
                    Some('r') => str_contents.push('\r'),
                    Some('\\') => str_contents.push('\\'),
                    Some('"') => str_contents.push('"'),
                    Some(other) => bail!("Unsupported string escape: \\{}", other),
                },
                Some(ch) => str_contents.push(ch),
            }
        }

        Ok(Token::String(str_contents))
    }

    fn consume_symbol(&mut self) -> Result<Token> {
        let sym_contents = self.consume_while(|c|is_symbol_char(&c));
        match sym_contents.as_str() {
            "true" => Ok(Token::Bool(true)),
            "false" => Ok(Token::Bool(false)),
            _ => Ok(Token::Symbol(sym_contents))  
        }
    }

    fn consume_keyword(&mut self) -> Result<Token> {
        self.consume(); // consume first ':'
        let sym_contents = self.consume_while(|c|is_symbol_char(&c));
        if sym_contents.is_empty() {
            bail!("Expected a keyword name after ':'");
        }
        Ok(Token::Keyword(sym_contents))
    }

    fn consume_paren(&mut self) -> Result<Token> {
        match self.consume() {
            None => bail!("Expected '(' or ')' but found end of Stream" ),
            Some('(') => Ok(Token::LeftParen),
            Some(')') => Ok(Token::RightParen),
            Some(c) => bail!("Expected '(' or ')' but found: {}", c )
        }
    }
    
    fn consume_bracket(&mut self) -> Result<Token> {
        match self.consume() {
            None => bail!("Expected '[' or ']' but found end of Stream" ),
            Some('[') => Ok(Token::LeftBracket),
            Some(']') => Ok(Token::RightBracket),
            Some(c) => bail!("Expected '[' or ']' but found: {}", c )
        }
    }
    
    fn consume_brace(&mut self) -> Result<Token> {
        match self.consume() {
            Some('{') => Ok(Token::LeftBrace),
            Some('}') => Ok(Token::RightBrace),
            other => bail!("Expected '{{' or '}}' but found: {:?}", other)
        }
    }

    fn consume_hash(&mut self) -> Result<Token> {
        self.consume(); // consume '#'
        match self.peek() {
            Some('{') => {
                self.consume(); // consume '{'
                Ok(Token::HashBrace)
            }
            _ => bail!("Expected '{{' after '#'")
        }
    }

    fn consume_at(&mut self, space_before: bool) -> Result<Token> {
        self.consume();
        let space_after = match self.peek() {
            None | Some(')') | Some(']') | Some('}') | Some(';') => true,
            Some(c) => c.is_whitespace(),
        };
        Ok(Token::At { space_before, space_after })
    }

    fn consume_quote(&mut self) -> Result<Token> {
        self.consume();
        Ok(Token::Quote)
    }

    fn consume_backtick(&mut self) -> Result<Token> {
        self.consume();
        Ok(Token::QuasiQuote)
    }

    fn consume_unquote(&mut self) -> Result<Token> {
        self.consume();
        if self.peek() == Some(&'@') {
            self.consume();
            Ok(Token::UnquoteSplice)
        } else {
            Ok(Token::Unquote)
        }
    }
}

fn is_symbol_char(c: &char) -> bool {
    match c {
        '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';' | '~' | '@' | '\\' => false,
        c if c.is_whitespace() => false,
        _ => true
    }
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Result<Token>;
    
    fn next(&mut self) -> Option<Self::Item> {
        // consume whitespace and line comments (; to end of line — safe here:
        // a ; inside a string is consumed by consume_string, never seen here)
        let mut space_before = false;
        loop {
            match self.peek() {
                Some(' ') | Some('\t') | Some('\n') | Some('\r') => {
                    self.consume();
                    space_before = true;
                }
                Some(';') => {
                    space_before = true;
                    while !matches!(self.peek(), None | Some('\n')) {
                        self.consume();
                    }
                }
                _ => break,
            }
        }

        Some(match self.peek()? {
            '\'' => self.consume_quote(),
            '`'  => self.consume_backtick(),
            '~' => self.consume_unquote(),
            '@' => self.consume_at(space_before),
            '(' | ')' => self.consume_paren(),
            '[' | ']' => self.consume_bracket(),
            '{' | '}' => self.consume_brace(),
            '#' => self.consume_hash(),
            '"' => self.consume_string(), 
            ':' => self.consume_keyword(),
            '\\' => self.consume_char(),
            '0'..='9' | '+' | '-' => self.consume_number(),
            c if is_symbol_char(c) => self.consume_symbol(),
            c => Err(anyhow::anyhow!("Unexpected character: {}", c))
        })
    }

    
}


pub fn tokenize(input: &str) -> Result<Vec<Token>> {

    Tokenizer::new(input)
        .collect()
}


#[cfg(test)]
mod lexer_tests {
    use super::*;
    use Token::*;

    #[test]
    fn empty_input_empty_token() {
        assert_eq!(tokenize("").expect("Error in tokenize"), vec![]);
    }

    #[test]
    fn empty_paren() {
        assert_eq!(tokenize("()").unwrap(), vec![LeftParen, RightParen])
    }


    #[test]
    fn list_of_ints() {
        assert_eq!(tokenize("(1 2 3 4 5)").unwrap(), vec![LeftParen, 
                                                            Int(1), 
                                                            Int(2),
                                                            Int(3),
                                                            Int(4),
                                                            Int(5), 
                                                            RightParen])
    }





    #[test]
    fn quoted_symbol() {
        assert_eq!(tokenize("'foo").unwrap(),
            vec![Quote, Token::symbol("foo")]);
    }

    #[test]
    fn quoted_int() {
        assert_eq!(tokenize("'42").unwrap(),
            vec![Quote, Int(42)]);
    }

    fn at(space_before: bool, space_after: bool) -> Token {
        Token::At { space_before, space_after }
    }

    #[test]
    fn at_sign_is_one_token_that_records_the_space_around_it() {
        assert_eq!(tokenize("x@Int").unwrap(),
            vec![Token::symbol("x"), at(false, false), Token::symbol("Int")]);
        assert_eq!(tokenize("(f)@[Int]").unwrap(),
            vec![LeftParen, Token::symbol("f"), RightParen, at(false, false),
                 LeftBracket, Token::symbol("Int"), RightBracket]);
        assert_eq!(tokenize("(@ x Int)").unwrap(),
            vec![LeftParen, at(false, true), Token::symbol("x"), Token::symbol("Int"), RightParen]);
        assert_eq!(tokenize("(@a)").unwrap(),
            vec![LeftParen, at(false, false), Token::symbol("a"), RightParen]);
        assert_eq!(tokenize("x @a").unwrap(),
            vec![Token::symbol("x"), at(true, false), Token::symbol("a")]);
        assert_eq!(tokenize("x @ Int").unwrap(),
            vec![Token::symbol("x"), at(true, true), Token::symbol("Int")]);
        assert_eq!(tokenize("x@ Int").unwrap(),
            vec![Token::symbol("x"), at(false, true), Token::symbol("Int")]);
        assert_eq!(tokenize("@@a").unwrap(),
            vec![at(false, false), at(false, false), Token::symbol("a")]);
    }

    #[test]
    fn a_comment_or_a_closing_delimiter_counts_as_space_around_an_at_sign() {
        assert_eq!(tokenize("x ; note\n@a").unwrap(),
            vec![Token::symbol("x"), at(true, false), Token::symbol("a")]);
        assert_eq!(tokenize("(f x @)").unwrap(),
            vec![LeftParen, Token::symbol("f"), Token::symbol("x"), at(true, true), RightParen]);
        assert_eq!(tokenize("x@").unwrap(), vec![Token::symbol("x"), at(false, true)]);
        assert_eq!(tokenize("@;c").unwrap(), vec![at(false, true)]);
    }

    #[test]
    fn quoted_empty_list() {
        assert_eq!(tokenize("'()").unwrap(),
            vec![Quote, LeftParen, RightParen]);
    }

    #[test]
    fn quoted_list_of_ints() {
        assert_eq!(tokenize("'(1 2 3 4 5)").unwrap(),
            vec![Quote, LeftParen, Int(1), Int(2), Int(3), Int(4), Int(5), RightParen]);
    }

    #[test]
    fn quoted_nested_list() {
        assert_eq!(tokenize("'(a (b c))").unwrap(),
            vec![Quote, LeftParen,
                 Token::symbol("a"),
                 LeftParen, Token::symbol("b"), Token::symbol("c"), RightParen,
                 RightParen]);
    }

    #[test]
    fn quoted_list_of_symbols() {
        assert_eq!(tokenize("'(+ 1 2)").unwrap(),
            vec![Quote, LeftParen, Token::symbol("+"), Int(1), Int(2), RightParen]);
    }

    #[test]
    fn nested_quotes() {
        assert_eq!(tokenize("''x").unwrap(),
            vec![Quote, Quote, Token::symbol("x")]);
    }

    #[test]
    fn quote_in_list() {
        assert_eq!(tokenize("(list 'a 'b)").unwrap(),
            vec![LeftParen, Token::symbol("list"),
                 Quote, Token::symbol("a"),
                 Quote, Token::symbol("b"),
                 RightParen]);
    }



    #[test]
    fn multidigit_ints() {
        assert_eq!(tokenize("12345").unwrap(), vec![Int(12345)])
    }

    // ===== Integer Tests =====

    #[test]
    fn single_digit_int() {
        assert_eq!(tokenize("7").unwrap(), vec![Int(7)])
    }

    #[test]
    fn zero() {
        assert_eq!(tokenize("0").unwrap(), vec![Int(0)])
    }

    #[test]
    fn large_int() {
        assert_eq!(tokenize("2147483647").unwrap(), vec![Int(2147483647)])
    }

    #[test]
    fn multiple_ints_with_spaces() {
        assert_eq!(tokenize("1 22 333").unwrap(), vec![Int(1), Int(22), Int(333)])
    }

    // ===== Character Literal Tests =====

    #[test]
    fn char_literals() {
        use Token::Char;
        assert_eq!(tokenize("\\a").unwrap(), vec![Char('a')]);
        assert_eq!(tokenize("\\1").unwrap(), vec![Char('1')]);
        assert_eq!(tokenize("\\newline").unwrap(), vec![Char('\n')]);
        assert_eq!(tokenize("\\space").unwrap(), vec![Char(' ')]);
        assert_eq!(tokenize("\\tab").unwrap(), vec![Char('\t')]);
        assert_eq!(tokenize("\\return").unwrap(), vec![Char('\r')]);
        // \n is the LETTER n; \newline is the newline (Clojure semantics).
        assert_eq!(tokenize("\\n").unwrap(), vec![Char('n')]);
    }

    #[test]
    fn char_literals_in_forms() {
        use Token::*;
        assert_eq!(tokenize("(= \\a \\b)").unwrap(),
            vec![LeftParen, Symbol("=".to_string()), Char('a'), Char('b'), RightParen]);
    }

    #[test]
    fn malformed_char_literals_error() {
        assert!(tokenize("\\").is_err(), "bare backslash");
        assert!(tokenize("\\foo").is_err(), "unknown character name");
    }

    // ===== Signed / Negative Literal Tests =====

    #[test]
    fn negative_int() {
        assert_eq!(tokenize("-3").unwrap(), vec![Int(-3)]);
        assert_eq!(tokenize("-12345").unwrap(), vec![Int(-12345)]);
    }

    #[test]
    fn positive_signed_int() {
        assert_eq!(tokenize("+3").unwrap(), vec![Int(3)]);
    }

    #[test]
    fn hexadecimal_int_is_a_64_bit_pattern() {
        assert_eq!(tokenize("0xff 0XFF 0x0").unwrap(), vec![Int(255), Int(255), Int(0)]);
        assert_eq!(tokenize("0x7fffffffffffffff").unwrap(), vec![Int(i64::MAX)]);
        assert_eq!(tokenize("0xffffffffffffffff").unwrap(), vec![Int(-1)]);
        assert_eq!(tokenize("0x8000000000000000").unwrap(), vec![Int(i64::MIN)]);
        assert_eq!(tokenize("-0x10 +0x10").unwrap(), vec![Int(-16), Int(16)]);
        assert_eq!(tokenize("(f 0x1f)").unwrap(),
            vec![LeftParen, Token::symbol("f"), Int(31), RightParen]);
    }

    #[test]
    fn malformed_hexadecimal_int_is_an_error() {
        assert!(tokenize("0x").is_err());
        assert!(tokenize("0xfg").is_err());
        assert!(tokenize("0x12345678901234567").is_err());
    }

    #[test]
    fn float_with_an_exponent_and_no_point() {
        assert_eq!(tokenize("1e30").unwrap(), vec![Float(1e30)]);
        assert_eq!(tokenize("1E3 -2e3 +2e3").unwrap(), vec![Float(1000.0), Float(-2000.0), Float(2000.0)]);
        assert_eq!(tokenize("5e-1 5e+1").unwrap(), vec![Float(0.5), Float(50.0)]);
        assert_eq!(tokenize("(f 1e3)").unwrap(),
            vec![LeftParen, Token::symbol("f"), Float(1000.0), RightParen]);
        assert!(tokenize("1e").is_err());
        assert!(tokenize("1ex").is_err());
        assert!(tokenize("1e-").is_err());
        // Not numbers: a symbol that merely contains digits and an `e`.
        assert_eq!(tokenize("e30 x1e3").unwrap(), vec![Token::symbol("e30"), Token::symbol("x1e3")]);
    }

    #[test]
    fn negative_float() {
        assert_eq!(tokenize("-3.5").unwrap(), vec![Float(-3.5)]);
        assert_eq!(tokenize("-1.0e3").unwrap(), vec![Float(-1000.0)]);
        assert_eq!(tokenize("-1.5e-2").unwrap(), vec![Float(-0.015)]);
    }

    #[test]
    fn negative_literal_in_call() {
        // (+ -3 1) — the `+` head stays a symbol, `-3` is a negative literal
        assert_eq!(tokenize("(+ -3 1)").unwrap(),
            vec![LeftParen, Token::symbol("+"), Int(-3), Int(1), RightParen]);
    }

    #[test]
    fn bare_operators_stay_symbols() {
        // A sign not followed by a digit is an operator/symbol, never a number.
        assert_eq!(tokenize("-").unwrap(), vec![Token::symbol("-")]);
        assert_eq!(tokenize("+").unwrap(), vec![Token::symbol("+")]);
        assert_eq!(tokenize("(- 3 1)").unwrap(),
            vec![LeftParen, Token::symbol("-"), Int(3), Int(1), RightParen]);
        assert_eq!(tokenize("(+ 1 2)").unwrap(),
            vec![LeftParen, Token::symbol("+"), Int(1), Int(2), RightParen]);
    }

    #[test]
    fn sign_prefixed_symbols() {
        // `-foo` and `->` are symbols, not numbers.
        assert_eq!(tokenize("-foo").unwrap(), vec![Token::symbol("-foo")]);
        assert_eq!(tokenize("->").unwrap(), vec![Token::symbol("->")]);
        assert_eq!(tokenize("(- -foo 1)").unwrap(),
            vec![LeftParen, Token::symbol("-"), Token::symbol("-foo"), Int(1), RightParen]);
    }

    #[test]
    fn int_overflow() {
        // i64::MAX is 9223372036854775807, this should overflow
        let result = tokenize("99999999999999999999");
        assert!(result.is_err());
    }

    // ===== Parenthesis Tests =====

    #[test]
    fn nested_parens() {
        assert_eq!(tokenize("(())").unwrap(), vec![LeftParen, LeftParen, RightParen, RightParen])
    }

    #[test]
    fn multiple_nested_parens() {
        assert_eq!(tokenize("((()))").unwrap(),
            vec![LeftParen, LeftParen, LeftParen, RightParen, RightParen, RightParen])
    }

    #[test]
    fn parens_with_whitespace() {
        assert_eq!(tokenize("(  )").unwrap(), vec![LeftParen, RightParen])
    }

    // ===== Bracket Tests =====

    #[test]
    fn empty_brackets() {
        assert_eq!(tokenize("[]").unwrap(), vec![LeftBracket, RightBracket])
    }

    #[test]
    fn brackets_with_int() {
        assert_eq!(tokenize("[42]").unwrap(), vec![LeftBracket, Int(42), RightBracket])
    }

    #[test]
    fn mixed_parens_and_brackets() {
        assert_eq!(tokenize("([])").unwrap(),
            vec![LeftParen, LeftBracket, RightBracket, RightParen])
    }

    // ===== Quasiquote Tests =====

    #[test]
    fn backtick_alone() {
        assert_eq!(tokenize("`x").unwrap(),
            vec![QuasiQuote, Token::symbol("x")]);
    }

    #[test]
    fn unquote_alone() {
        assert_eq!(tokenize("~x").unwrap(),
            vec![Unquote, Token::symbol("x")]);
    }

    #[test]
    fn unquote_splice_alone() {
        assert_eq!(tokenize("~@xs").unwrap(),
            vec![UnquoteSplice, Token::symbol("xs")]);
    }

    #[test]
    fn backtick_with_list() {
        assert_eq!(tokenize("`(a b c)").unwrap(),
            vec![QuasiQuote, LeftParen,
                 Token::symbol("a"), Token::symbol("b"), Token::symbol("c"),
                 RightParen]);
    }

    #[test]
    fn quasiquote_with_unquote() {
        assert_eq!(tokenize("`(+ ~(* 2 3) 4)").unwrap(),
            vec![QuasiQuote, LeftParen, Token::symbol("+"), Unquote,
                    LeftParen, Token::symbol("*"), Int(2), Int(3), RightParen,
                    Int(4),
                    RightParen]);
    }

    #[test]
    fn quasiquote_with_splice() {
        assert_eq!(tokenize("`(do ~@body)").unwrap(),
            vec![QuasiQuote, LeftParen, Token::symbol("do"),
                 UnquoteSplice, Token::symbol("body"),
                 RightParen]);
    }

    #[test]
    fn quasiquote_with_unquote_and_splice() {
        assert_eq!(tokenize("`(if ~test (do ~@body) nil)").unwrap(),
            vec![QuasiQuote, LeftParen, Token::symbol("if"),
                 Unquote, Token::symbol("test"),
                 LeftParen, Token::symbol("do"), UnquoteSplice, Token::symbol("body"), RightParen,
                 Token::symbol("nil"),
                 RightParen]);
    }

    #[test]
    fn mixed_quote_and_quasiquote() {
        assert_eq!(tokenize("'a `b ~c ~@d").unwrap(),
            vec![Quote, Token::symbol("a"),
                 QuasiQuote, Token::symbol("b"),
                 Unquote, Token::symbol("c"),
                 UnquoteSplice, Token::symbol("d")]);
    }

    #[test]
    fn nested_quasiquote_2_levels() {
        // `(if ~test `(inner ~@body))
        assert_eq!(tokenize("`(if ~test `(inner ~@body))").unwrap(),
            vec![QuasiQuote, LeftParen, Token::symbol("if"),
                 Unquote, Token::symbol("test"),
                 QuasiQuote, LeftParen, Token::symbol("inner"),
                 UnquoteSplice, Token::symbol("body"), RightParen,
                 RightParen]);
    }

    #[test]
    fn nested_quasiquote_3_levels() {
        // `(a `(b `(c ~d ~@e)))
        assert_eq!(tokenize("`(a `(b `(c ~d ~@e)))").unwrap(),
            vec![QuasiQuote, LeftParen, Token::symbol("a"),
                 QuasiQuote, LeftParen, Token::symbol("b"),
                 QuasiQuote, LeftParen, Token::symbol("c"),
                 Unquote, Token::symbol("d"),
                 UnquoteSplice, Token::symbol("e"),
                 RightParen, RightParen, RightParen]);
    }

    #[test]
    fn unquote_with_expression() {
        // ~(+ 1 2) — unquote wrapping a full expression
        assert_eq!(tokenize("~(+ 1 2)").unwrap(),
            vec![Unquote, LeftParen, Token::symbol("+"), Int(1), Int(2), RightParen]);
    }

    #[test]
    fn splice_with_expression() {
        // ~@(rest args)
        assert_eq!(tokenize("~@(rest args)").unwrap(),
            vec![UnquoteSplice, LeftParen, Token::symbol("rest"),
                 Token::symbol("args"), RightParen]);
    }

    #[test]
    fn quasiquote_no_space_between_tokens() {
        assert_eq!(tokenize("`(~a~@b)").unwrap(),
            vec![QuasiQuote, LeftParen,
                 Unquote, Token::symbol("a"),
                 UnquoteSplice, Token::symbol("b"),
                 RightParen]);
    }

    #[test]
    fn quasiquote_macro_defn_style() {
        // Full macro-style usage: (defmacro when [test body] `(if ~test ~body nil))
        assert_eq!(tokenize("(defmacro when [test body] `(if ~test ~body nil))").unwrap(),
            vec![LeftParen, Token::symbol("defmacro"), Token::symbol("when"),
                 LeftBracket, Token::symbol("test"), Token::symbol("body"), RightBracket,
                 QuasiQuote, LeftParen, Token::symbol("if"),
                 Unquote, Token::symbol("test"),
                 Unquote, Token::symbol("body"),
                 Token::symbol("nil"), RightParen,
                 RightParen]);
    }

    // ===== Symbol Tests =====

    #[test]
    fn single_letter_symbol() {
        assert_eq!(tokenize("x").unwrap(), vec![Token::symbol("x")])
    }

    #[test]
    fn simple_symbol() {
        assert_eq!(tokenize("foo").unwrap(), vec![Token::symbol("foo")])
    }

    #[test]
    fn symbol_with_parens() {
        assert_eq!(tokenize("(foo)").unwrap(),
            vec![LeftParen, Token::symbol("foo"), RightParen])
    }

    #[test]
    fn multiple_symbols() {
        assert_eq!(tokenize("foo bar baz").unwrap(),
            vec![Token::symbol("foo"), Token::symbol("bar"), Token::symbol("baz")])
    }

    #[test]
    fn symbol_ends_at_paren() {
        // Symbol should stop consuming when it hits '('
        assert_eq!(tokenize("foo(bar)").unwrap(),
            vec![Token::symbol("foo"), LeftParen, Token::symbol("bar"), RightParen])
    }

    // ===== String Tests =====

    #[test]
    fn empty_string() {
        assert_eq!(tokenize(r#""""#).unwrap(), vec![Token::string("")])
    }

    #[test]
    fn simple_string() {
        assert_eq!(tokenize(r#""hello""#).unwrap(), vec![Token::string("hello")])
    }

    #[test]
    fn string_with_spaces() {
        assert_eq!(tokenize(r#""hello world""#).unwrap(), vec![Token::string("hello world")])
    }

    #[test]
    fn string_in_expression() {
        assert_eq!(tokenize(r#"("hello")"#).unwrap(),
            vec![LeftParen, Token::string("hello"), RightParen])
    }

    // ===== Whitespace Tests =====

    #[test]
    fn only_spaces() {
        assert_eq!(tokenize("   ").unwrap(), vec![])
    }

    #[test]
    fn only_tabs() {
        assert_eq!(tokenize("\t\t\t").unwrap(), vec![])
    }

    #[test]
    fn only_newlines() {
        assert_eq!(tokenize("\n\n\n").unwrap(), vec![])
    }

    #[test]
    fn mixed_whitespace() {
        assert_eq!(tokenize(" \t\n \t\n ").unwrap(), vec![])
    }

    #[test]
    fn whitespace_between_tokens() {
        assert_eq!(tokenize("( \t\n 42 \n\t )").unwrap(),
            vec![LeftParen, Int(42), RightParen])
    }

    // ===== Complex Expressions =====

    #[test]
    fn simple_addition() {
        assert_eq!(tokenize("(+ 1 2)").unwrap(),
            vec![LeftParen, Token::symbol("+"), Int(1), Int(2), RightParen])
    }

    #[test]
    fn nested_expression() {
        assert_eq!(tokenize("(+ (* 2 3) 4)").unwrap(),
            vec![LeftParen, Token::symbol("+"),
                 LeftParen, Token::symbol("*"), Int(2), Int(3), RightParen,
                 Int(4), RightParen])
    }

    #[test]
    fn multiple_expressions() {
        assert_eq!(tokenize("(foo 1) (bar 2)").unwrap(),
            vec![LeftParen, Token::symbol("foo"), Int(1), RightParen,
                 LeftParen, Token::symbol("bar"), Int(2), RightParen])
    }

    // ===== Edge Cases =====

    #[test]
    fn no_space_between_int_and_paren() {
        assert_eq!(tokenize("(42)").unwrap(),
            vec![LeftParen, Int(42), RightParen])
    }

    #[test]
    fn no_space_between_symbol_and_paren() {
        assert_eq!(tokenize("(foo)").unwrap(),
            vec![LeftParen, Token::symbol("foo"), RightParen])
    }

    #[test]
    fn int_at_start() {
        assert_eq!(tokenize("42 foo").unwrap(),
            vec![Int(42), Token::symbol("foo")])
    }

    #[test]
    fn symbol_at_start() {
        assert_eq!(tokenize("foo 42").unwrap(),
            vec![Token::symbol("foo"), Int(42)])
    }

    #[test]
    fn booleans() {
        assert_eq!(tokenize("true").unwrap(),
            vec![Bool(true)]);

        assert_eq!(tokenize("false").unwrap(),
            vec![Bool(false)]);

        assert_eq!(tokenize("true false").unwrap(),
            vec![Bool(true), Bool(false)]);
    }

    // ===== Known Limitations (TODO) =====

    #[test]
    fn unclosed_string() {
        let result = tokenize(r#""hello"#);
        assert!(result.is_err());
    }

    #[test]
    fn string_with_escaped_quote() {
        assert_eq!(tokenize(r#""hello \"world\"""#).unwrap(),
            vec![Token::string(r#"hello "world""#)])
    }

    #[test]
    fn string_escapes_are_interpreted() {
        // Until 2026-08-11 the lexer did no unescaping at all, so "\n" was a
        // literal backslash-n and no string could contain a newline.
        assert_eq!(tokenize(r#""a\nb""#).unwrap(), vec![Token::string("a\nb")]);
        assert_eq!(tokenize(r#""a\tb""#).unwrap(), vec![Token::string("a\tb")]);
        assert_eq!(tokenize(r#""a\rb""#).unwrap(), vec![Token::string("a\rb")]);
    }

    #[test]
    fn nul_escape_is_rejected_because_strings_are_nul_terminated() {
        // A TAG_STRING payload is a C string; an interior nul would truncate
        // the value far from the source that wrote it.
        assert!(tokenize(r#""a\0b""#).is_err());
    }

    #[test]
    fn escaped_backslash_is_one_backslash() {
        // core.tlsp's `strseq-elems` prints char literals and needs this.
        assert_eq!(tokenize(r#""\\""#).unwrap(), vec![Token::string("\\")]);
        assert_eq!(tokenize(r#""\\n""#).unwrap(), vec![Token::string("\\n")]);
    }

    #[test]
    fn unknown_escape_is_an_error_not_a_silent_passthrough() {
        let err = tokenize(r#""a\db""#).unwrap_err();
        assert!(err.to_string().contains("Unsupported string escape"), "got: {err}");
    }

    #[test]
    fn unterminated_string_after_escape() {
        assert!(tokenize(r#""abc\"#).is_err());
    }
}