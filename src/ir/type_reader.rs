use crate::{ir::{ir_types::Type, namespaces::Namespaces, special_forms::{is_fn, is_quote}}, parser::SExpr};
use anyhow::{Result, anyhow, bail};

pub(crate) fn read_type(nss: &Namespaces, e: &SExpr) -> Result<Type> {
    match e {
        SExpr::Symbol(_, n) => nss.resolve_type(n).ok_or(anyhow!("Type: {} not found.", n)),
        SExpr::Vector(xs) if xs.len() == 1 => {
            let elem_ty = read_type(nss, &xs[0])?;
            Ok(Type::vector(elem_ty))
        },
        SExpr::Map(kvs) if kvs.len() == 1 => {
            let (k, v) = &kvs[0];
            let k_ty = read_type(nss, k)?;
            let v_ty = read_type(nss, v)?;
            Ok(Type::map(k_ty, v_ty))
        },
        SExpr::Set(xs) if xs.len() == 1 => {
            let elem_ty = read_type(nss, &xs[0])?;
            Ok(Type::set(elem_ty))
        },
        SExpr::List(elems) => match elems.as_slice() {
            [op, SExpr::Vector(params), ret] if is_fn(op) => {
                let param_types = params.iter().map(|p| read_type(nss, p))
                    .collect::<Result<Vec<Type>>>()?;
                let return_type = read_type(nss, ret)?;
                Ok(Type::Function { params: param_types, return_type: Box::new(return_type) })
            },
            // (list Int)
            [SExpr::Symbol(_, s), elem] if s == "list" => {
                let elem_ty = read_type(nss, elem)?;
                Ok(Type::list(elem_ty))
            },
            // '(Int) — the quote is syntax, not a constructor: its payload is
            // already the `(Int)` list-type form below. Wrapping here too would
            // read `'(Int)` as List<List<Int>>.
            [q, inner] if is_quote(q) => read_type(nss, inner),
            // (? T) — nilable shorthand for the union `T | Nil`. Built via
            // `join` so `(? Any)` stays `Any` and `(? Nil)` collapses to `Nil`
            // instead of minting degenerate unions.
            [SExpr::Symbol(_, s), inner] if s == "?" => {
                let inner_ty = read_type(nss, inner)?;
                Ok(Type::Nil.join(&inner_ty))
            },
            // (Int)
            [elem] => {
                let elem_ty = read_type(nss, elem)?;
                Ok(Type::list(elem_ty))
            },
            _ => bail!("Invalid type form: {}", e)
        },
        _ => bail!("Expected type expression, got: {}", e)
    }
}

#[cfg(test)]
mod type_reader_tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse;

    /// Read the type denoted by one type expression, e.g. `"[Int]"`.
    fn ty(source: &str) -> Type {
        let nss = Namespaces::new_default();
        let tokens = tokenize(source).expect("tokenize");
        let ast = parse(&tokens[..], &nss).expect("parse");
        read_type(&nss, &ast[0]).expect("read_type")
    }

    #[test]
    fn reads_scalar_and_container_forms() {
        assert_eq!(Type::Int, ty("Int"));
        assert_eq!(Type::vector(Type::Int), ty("[Int]"));
        assert_eq!(Type::set(Type::Int), ty("#{Int}"));
        assert_eq!(Type::map(Type::String, Type::Int), ty("{String Int}"));
        assert_eq!(Type::list(Type::Int), ty("(list Int)"));
        assert_eq!(Type::list(Type::Int), ty("(Int)"));
    }

    #[test]
    fn quote_is_syntax_not_a_constructor() {
        // Regression: `'(Int)` used to read as List<List<Int>> because the
        // quote arm wrapped a payload that was already the `(Int)` list form.
        // The symptom was a *call-site* type error blaming the argument.
        assert_eq!(Type::list(Type::Int), ty("'(Int)"));
        assert_eq!(ty("(Int)"), ty("'(Int)"));
        assert_eq!(Type::list(Type::vector(Type::Int)), ty("'([Int])"));
    }

    #[test]
    fn reads_nested_and_function_forms() {
        assert_eq!(Type::vector(Type::vector(Type::Int)), ty("[[Int]]"));
        assert_eq!(Type::list(Type::vector(Type::Int)), ty("(list [Int])"));
        assert_eq!(
            Type::Function { params: vec![Type::Int], return_type: Box::new(Type::Int) },
            ty("(fn [Int] Int)"));
        assert_eq!(
            Type::Function {
                params: vec![Type::vector(Type::Int)],
                return_type: Box::new(Type::list(Type::String)),
            },
            ty("(fn [[Int]] (list String))"));
    }

    #[test]
    fn nilable_shorthand_reads_as_a_nil_union() {
        assert_eq!(Type::Nil, ty("Nil"));
        assert_eq!(Type::Union(vec![Type::Int, Type::Nil]), ty("(? Int)"));
        // Degenerate forms normalize instead of minting unions…
        assert_eq!(Type::Any, ty("(? Any)"));
        assert_eq!(Type::Nil, ty("(? Nil)"));
        // …and a nilable LIST is just the list (empty list IS nil).
        assert_eq!(Type::list(Type::Int), ty("(? (Int))"));
    }

    #[test]
    fn rejects_unknown_and_malformed_types() {
        let nss = Namespaces::new_default();
        let read = |src: &str| {
            let tokens = tokenize(src).unwrap();
            let ast = parse(&tokens[..], &nss).unwrap();
            read_type(&nss, &ast[0])
        };
        assert!(read("Nope").is_err(), "unknown type name must not resolve");
        assert!(read("(Int Int Int)").is_err(), "3-element list is not a type form");
        assert!(read("(? Nope)").is_err(), "nilable of an unknown type must not resolve");
    }
}
