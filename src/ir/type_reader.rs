use crate::{ir::{ir_types::Type, namespaces::Namespaces, special_forms::{is_fn, is_quote}}, parser::SExpr};
use anyhow::{Result, anyhow, bail};

pub(crate) fn read_type(nss: &Namespaces, e: &SExpr) -> Result<Type> {
    match e {
        SExpr::Symbol(_, n) => nss.resolve_type(n).ok_or(anyhow!("Type: {} not found.", n)),
        SExpr::Vector(xs) if xs.len() == 1 => {
            let _elem_ty = read_type(nss, &xs[0])?;
            Ok(Type::vector_of_any())
        },
        SExpr::Map(kvs) if kvs.len() == 1 => {
            let (k, v) = &kvs[0];
            let _k_ty = read_type(nss, k)?;
            let _v_ty = read_type(nss, v)?;
            Ok(Type::map_of_any())
        },
        SExpr::Set(xs) if xs.len() == 1 => {
            let _elem_ty = read_type(nss, &xs[0])?;
            Ok(Type::set_of_any())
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
                let _elem_ty = read_type(nss, elem)?;
                Ok(Type::list_of_any())
            },
            // '(Int)
            [q, elem] if is_quote(q) => {
                let _elem_ty = read_type(nss, elem)?;
                Ok(Type::list_of_any())
            },
            // (Int)
            [elem] => {
                let _elem_ty = read_type(nss, elem)?;
                Ok(Type::list_of_any())
            },
            _ => bail!("Invalid type form: {}", e)
        },
        _ => bail!("Expected type expression, got: {}", e)
    }
}
