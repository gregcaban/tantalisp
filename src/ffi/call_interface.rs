use anyhow::{Result, anyhow, bail};
use libffi::middle::{Cif, Type};

use crate::ir::namespaces::{Namespaces, TypeDef};
use super::ffi_types::CType;

/// The libffi call interface of a native that passes or returns a struct by
/// value. `None` when every slot is a scalar or a pointer: those keep the
/// direct LLVM call.
pub fn by_value_cif(params: &[(String, CType)], ret: &CType, nss: &Namespaces) -> Result<Option<Cif>> {
    if !params.iter().map(|(_, ct)| ct).chain([ret]).any(|ct| matches!(ct, CType::Struct(_))) {
        return Ok(None);
    }
    let args = params.iter().map(|(_, ct)| ffi_type(ct, nss)).collect::<Result<Vec<_>>>()?;
    let ret = match ret {
        CType::Void => Type::void(),
        ct => ffi_type(ct, nss)?,
    };
    Cif::try_new(args, ret).map(Some).map_err(|e| anyhow!("libffi rejected the signature: {e:?}"))
}

fn ffi_type(ct: &CType, nss: &Namespaces) -> Result<Type> {
    Ok(match ct {
        CType::Bool | CType::U8 => Type::u8(),
        CType::I8 => Type::i8(),
        CType::U16 => Type::u16(),
        CType::I16 => Type::i16(),
        CType::U32 => Type::u32(),
        CType::I32 => Type::i32(),
        CType::U64 => Type::u64(),
        CType::I64 => Type::i64(),
        CType::USize => Type::usize(),
        CType::F32 => Type::f32(),
        CType::F64 => Type::f64(),
        CType::CStr | CType::Ptr(_) | CType::FnPtr { .. } => Type::pointer(),
        CType::Struct(tid) => match nss.type_def(*tid) {
            Some(TypeDef::CStruct { name, fields, .. }) if fields.is_empty() =>
                bail!("{name} is opaque and has no by-value form — declare (Ptr {name})"),
            Some(TypeDef::CStruct { fields, .. }) => {
                let mut elements = Vec::new();
                for (_, field) in fields {
                    match field {
                        CType::Array(elem, n) => for _ in 0..*n {
                            elements.push(ffi_type(elem, nss)?);
                        },
                        ct => elements.push(ffi_type(ct, nss)?),
                    }
                }
                Type::structure(elements)
            }
            _ => bail!("unregistered struct type #{}", tid.0),
        },
        CType::Void | CType::Array(..) => bail!("{ct} has no by-value form in a call"),
    })
}
