use anyhow::{Result, bail};

use crate::{ir::{ir_types::{Type, TypeId, TypeRep}, special_forms::{is_at_op, is_fn}}, parser::SExpr};

/// C types for FFI boundaries only. Never appears in IR types or inference —
/// `defnative` projects a `CType` signature into `TypeRep`s at declaration
/// time and the compiler only ever sees the projection (proposals/ffi.md,
/// §CType and its projection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CType {
    Void,
    Bool,
    I8, I16, I32, I64,
    U8, U16, U32, U64,
    F32, F64, USize,
    CStr,           // null-terminated char*
    Ptr,            // opaque void*
    Struct(TypeId), // registered via defcstruct (Phase 2)
    Array(Box<CType>, usize),
    FnPtr { args: Vec<CType>, return_type: Box<CType> }
}

impl CType {
    /// The scalar names, C-only spellings first, then the Lisp aliases that
    /// resolve at read time (`Int` → `I64`, ...). The alias is what the user
    /// wrote; the `CType` is what's stored.
    fn from_name(name: &str) -> Option<CType> {
        Some(match name {
            "Void"  => CType::Void,
            "Bool"  => CType::Bool,
            "I8"    => CType::I8,
            "I16"   => CType::I16,
            "I32"   => CType::I32,
            "I64"   => CType::I64,
            "U8"    => CType::U8,
            "U16"   => CType::U16,
            "U32"   => CType::U32,
            "U64"   => CType::U64,
            "F32"   => CType::F32,
            "F64"   => CType::F64,
            "USize" => CType::USize,
            "CStr"  => CType::CStr,
            "Ptr"   => CType::Ptr,
            // Lisp aliases
            "Int"    => CType::I64,
            "Float"  => CType::F64,
            "String" => CType::CStr,
            _ => return None,
        })
    }

    pub fn type_rep(&self) -> TypeRep {
        TypeRep::of(self.into())
    }
}


impl From<&CType> for Type {
    fn from(value: &CType) -> Self {
        match value {
            CType::Void => Type::Nil,
            CType::Bool => Type::Bool,
            CType::CStr => Type::String,
            CType::I8 | CType::I16 | CType::I32 | 
            CType::I64 | CType::U8 | CType::U16 | 
            CType::U32 | CType::U64 | CType::USize => Type::Int, 
            CType::F32 | CType::F64 => Type::Float,
            CType::Struct(type_id) => Type::Record {tid: *type_id, sum: None },
            CType::Array(ctype, _) => Type::Array(Box::new(Type::from(ctype.as_ref()))),
            CType::FnPtr { args, return_type } => Type::Function {
                params: args.iter().map(Type::from).collect(),
                return_type: Box::new(Type::from(return_type.as_ref())),
            },
            CType::Ptr => Type::CPtr(None),          
        }
    }
}

/// Read a `CType` from a `defnative` / `defcstruct` annotation. A SIBLING of
/// `type_reader::read_type_in_scope`, not an extension: FFI type names are
/// deliberately NOT registered in `Namespace::types`, so `x@U8` on an
/// ordinary `let` stays an error and this reader is the only place they
/// resolve.
///
/// Recognized: the scalar names in `CType::from_name`, and the callback form
/// `(fn [CType …] CType)` — the same shape `read_type` parses for lisp
/// function types. `defcstruct` names and fixed-size arrays are Phase 2.
pub fn read_ctype(e: &SExpr) -> Result<CType> {
    match e {
        SExpr::Symbol(_, name) => match CType::from_name(name) {
            Some(ct) => Ok(ct),
            // No `Char` alias, deliberately: Lisp `Char` is a Unicode scalar
            // (i64 payload), C `char` is a byte. Aliasing them would silently
            // truncate `é`.
            None if name == "Char" =>
                bail!("CType: Char has no C equivalent — Lisp Char is a Unicode scalar, C char is a byte. Use I8/U8 for a byte or CStr for text"),
            None => bail!("CType: unknown C type '{name}'. Expected one of Void Bool I8 I16 I32 I64 U8 U16 U32 U64 F32 F64 USize CStr Ptr (or the aliases Int Float String), or (fn [CTypes…] CType)"),
        },
        SExpr::List(elems) => match elems.as_slice() {
            // (fn [Ptr Ptr] I32) — a C function pointer (callbacks, Phase 3)
            [op, SExpr::Vector(args), ret] if is_fn(op) => {
                let args = args.iter().map(read_ctype).collect::<Result<Vec<_>>>()?;
                if args.iter().any(|a| *a == CType::Void) {
                    bail!("CType: Void is not a valid parameter type in {e}");
                }
                let return_type = Box::new(read_ctype(ret)?);
                Ok(CType::FnPtr { args, return_type })
            },
            [op, ..] if is_fn(op) =>
                bail!("CType: expected (fn [CType …] CType), found {e}"),
            _ => bail!("CType: unexpected list form {e}"),
        },
        other => bail!("CType: expected a C type name or (fn [CType …] CType), found {other}"),
    }
}

/// Read one `defnative` parameter binding. The parser rewrites `s@CStr` into
/// `(@ s CStr)`, so this is the FFI sibling of the IR builder's
/// `extract_type_annotation` — except that a C parameter has no default
/// type, so a bare `s` is an error rather than `Any`, and `Void` is rejected
/// here rather than at the call.
pub fn read_cparam(e: &SExpr) -> Result<(String, CType)> {
    match e {
        SExpr::List(xs) => match xs.as_slice() {
            [op, SExpr::Symbol(_, name), ty_form] if is_at_op(op) => {
                let ct = read_ctype(ty_form)?;
                if ct == CType::Void {
                    bail!("defnative: parameter '{name}' cannot be Void");
                }
                Ok((name.clone(), ct))
            },
            _ => bail!("defnative: expected a parameter binding name@CType, found {e}"),
        },
        SExpr::Symbol(_, name) =>
            bail!("defnative: parameter '{name}' needs a C type annotation ({name}@CType) — a native has no default parameter type"),
        other => bail!("defnative: expected a parameter binding name@CType, found {other}"),
    }
}

pub fn read_param_ctype(e: &SExpr) -> Result<CType> {
    read_cparam(e).map(|(_, ct)| ct)
}

#[cfg(test)]
mod ffi_types_test {
    use super::*;
    use crate::parser::SExpr;

    fn sym(s: &str) -> SExpr { SExpr::symbol(s) }

    fn read(s: &str) -> Result<CType> {
        let tokens = crate::lexer::tokenize(s).expect("tokenize");
        let nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        assert_eq!(ast.len(), 1, "one form expected in {s:?}");
        read_ctype(&ast[0])
    }

    #[test]
    fn every_c_name_round_trips() {
        let table = [
            ("Void", CType::Void), ("Bool", CType::Bool),
            ("I8", CType::I8), ("I16", CType::I16), ("I32", CType::I32), ("I64", CType::I64),
            ("U8", CType::U8), ("U16", CType::U16), ("U32", CType::U32), ("U64", CType::U64),
            ("F32", CType::F32), ("F64", CType::F64), ("USize", CType::USize),
            ("CStr", CType::CStr), ("Ptr", CType::Ptr),
        ];
        for (name, expected) in table {
            assert_eq!(read_ctype(&sym(name)).unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn lisp_aliases_resolve_to_their_c_width() {
        assert_eq!(read_ctype(&sym("Int")).unwrap(),    CType::I64);
        assert_eq!(read_ctype(&sym("Float")).unwrap(),  CType::F64);
        assert_eq!(read_ctype(&sym("String")).unwrap(), CType::CStr);
        assert_eq!(read_ctype(&sym("Bool")).unwrap(),   CType::Bool);
    }

    #[test]
    fn char_is_rejected_with_the_truncation_reason() {
        let err = read_ctype(&sym("Char")).unwrap_err().to_string();
        assert!(err.contains("Unicode scalar"), "{err}");
        assert!(err.contains("CStr"), "{err}");
    }

    #[test]
    fn an_unknown_name_lists_the_alternatives() {
        let err = read_ctype(&sym("Widget")).unwrap_err().to_string();
        assert!(err.contains("'Widget'"), "{err}");
        assert!(err.contains("USize"), "{err}");
    }

    #[test]
    fn a_lisp_only_type_name_is_not_a_ctype() {
        // `x@U8` on a let is guarded by the ordinary reader; the mirror-image
        // rule is that ordinary collection types don't sneak in here.
        for name in ["List", "Vector", "Map", "Any", "Nil"] {
            assert!(read_ctype(&sym(name)).is_err(), "{name} must not read as a CType");
        }
    }

    #[test]
    fn a_callback_type_reads_recursively() {
        let ct = read("(fn [Ptr Ptr] I32)").unwrap();
        assert_eq!(ct, CType::FnPtr {
            args: vec![CType::Ptr, CType::Ptr],
            return_type: Box::new(CType::I32),
        });
        // aliases inside the callback form resolve too, and Void returns are fine
        let ct = read("(fn [Int String] Void)").unwrap();
        assert_eq!(ct, CType::FnPtr {
            args: vec![CType::I64, CType::CStr],
            return_type: Box::new(CType::Void),
        });
    }

    #[test]
    fn void_is_not_a_parameter_type() {
        let err = read("(fn [Void] I32)").unwrap_err().to_string();
        assert!(err.contains("Void is not a valid parameter"), "{err}");
    }

    fn read_param(s: &str) -> Result<(String, CType)> {
        let tokens = crate::lexer::tokenize(s).expect("tokenize");
        let nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        assert_eq!(ast.len(), 1, "one form expected in {s:?}");
        read_cparam(&ast[0])
    }

    #[test]
    fn an_annotated_param_reads_as_name_and_ctype() {
        assert_eq!(read_param("s@CStr").unwrap(), ("s".to_string(), CType::CStr));
        assert_eq!(read_param("n@Int").unwrap(),  ("n".to_string(), CType::I64));
        assert_eq!(read_param("cmp@(fn [Ptr Ptr] I32)").unwrap(),
            ("cmp".to_string(), CType::FnPtr {
                args: vec![CType::Ptr, CType::Ptr], return_type: Box::new(CType::I32) }));
    }

    #[test]
    fn an_unannotated_param_is_an_error_naming_the_param() {
        let err = read_param("s").unwrap_err().to_string();
        assert!(err.contains("'s'"), "{err}");
        assert!(err.contains("s@CType"), "{err}");
    }

    #[test]
    fn a_void_param_is_rejected_at_the_binding() {
        let err = read_param("x@Void").unwrap_err().to_string();
        assert!(err.contains("'x' cannot be Void"), "{err}");
    }

    #[test]
    fn a_non_binding_form_is_a_clean_error() {
        for form in ["42", "[s CStr]", "(s CStr)"] {
            let err = read_param(form).unwrap_err().to_string();
            assert!(err.starts_with("defnative:"), "{form} → {err}");
        }
    }

    #[test]
    fn a_malformed_fn_form_is_a_clean_error() {
        for form in ["(fn Ptr I32)", "(fn [Ptr])", "(Ptr)", "[Ptr]"] {
            let err = read(form).unwrap_err().to_string();
            assert!(err.starts_with("CType:"), "{form} → {err}");
        }
    }
}
