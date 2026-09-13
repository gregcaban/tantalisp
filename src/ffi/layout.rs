use anyhow::{Result, bail};

use crate::ir::namespaces::{Namespaces, TypeDef};
use super::ffi_types::CType;

/// Byte offsets of a `defnativestruct`'s fields plus its size and alignment,
/// by the natural-alignment rule every ABI tantalisp targets shares (x86-64
/// SysV, AAPCS64): a scalar aligns to its own width, a struct to its widest
/// member, and the size rounds up to the alignment. Bitfields, `#pragma pack`
/// and unions have no spelling here, so they cannot be laid out wrongly.
#[derive(Debug)]
pub struct StructLayout {
    pub offsets: Vec<u64>,
    pub size: u64,
    pub align: u64,
}

/// One field's place in C memory, as an instruction carries it: the IR is
/// self-describing so codegen never consults the def table.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldSlot {
    pub offset: u64,
    pub size: u64,
    pub ctype: CType,
}

pub fn struct_layout(fields: &[(String, CType)], nss: &Namespaces) -> Result<StructLayout> {
    let mut offsets = Vec::with_capacity(fields.len());
    let mut size = 0u64;
    let mut align = 1u64;
    for (name, ct) in fields {
        let (field_size, field_align) = size_align(ct, nss)
            .map_err(|e| anyhow::anyhow!("field '{name}': {e}"))?;
        size = round_up(size, field_align);
        offsets.push(size);
        size += field_size;
        align = align.max(field_align);
    }
    Ok(StructLayout { offsets, size: round_up(size, align), align })
}

pub fn size_align(ct: &CType, nss: &Namespaces) -> Result<(u64, u64)> {
    Ok(match ct {
        CType::Void => bail!("Void has no size"),
        CType::Bool | CType::I8 | CType::U8 => (1, 1),
        CType::I16 | CType::U16 => (2, 2),
        CType::I32 | CType::U32 | CType::F32 => (4, 4),
        CType::I64 | CType::U64 | CType::F64 | CType::USize
        | CType::CStr | CType::Ptr(_) | CType::FnPtr { .. } => (8, 8),
        CType::Array(elem, n) => {
            let (elem_size, elem_align) = size_align(elem, nss)?;
            (elem_size * *n as u64, elem_align)
        }
        CType::Struct(tid) => match nss.type_def(*tid) {
            Some(TypeDef::CStruct { size, align, .. }) => (*size, *align),
            _ => bail!("unregistered struct type #{}", tid.0),
        },
    })
}

fn round_up(n: u64, align: u64) -> u64 {
    n.div_ceil(align) * align
}

#[cfg(test)]
mod layout_test {
    use super::*;
    use crate::ir::ir_types::TypeId;

    fn fields(spec: &[(&str, CType)]) -> Vec<(String, CType)> {
        spec.iter().map(|(n, c)| (n.to_string(), c.clone())).collect()
    }

    // Rust's `#[repr(C)]` IS the platform C layout, so `offset_of!` is the
    // reference answer, not a hand-copied number.
    #[repr(C)] struct CharThenLong { c: i8, x: i64 }
    #[repr(C)] struct Mixed { a: i8, b: i16, c: i8, d: i32 }
    #[repr(C)] struct Vec2 { x: f32, y: f32 }
    #[repr(C)] struct Camera { offset: Vec2, target: Vec2, rotation: f32, flag: u8 }
    #[repr(C)] struct Tail { a: i8, d: f64, e: i8 }

    #[test]
    fn padding_between_and_after_fields_matches_repr_c() {
        let nss = Namespaces::new_default();
        let l = struct_layout(&fields(&[("c", CType::I8), ("x", CType::I64)]), &nss).unwrap();
        assert_eq!(l.offsets, vec![0, std::mem::offset_of!(CharThenLong, x) as u64]);
        assert_eq!((l.size, l.align), (std::mem::size_of::<CharThenLong>() as u64, 8));

        let l = struct_layout(&fields(&[("a", CType::I8), ("b", CType::I16), ("c", CType::I8), ("d", CType::I32)]), &nss).unwrap();
        assert_eq!(l.offsets, vec![0,
            std::mem::offset_of!(Mixed, b) as u64,
            std::mem::offset_of!(Mixed, c) as u64,
            std::mem::offset_of!(Mixed, d) as u64]);
        assert_eq!(l.size, std::mem::size_of::<Mixed>() as u64);

        let l = struct_layout(&fields(&[("a", CType::I8), ("d", CType::F64), ("e", CType::I8)]), &nss).unwrap();
        assert_eq!(l.offsets, vec![0, 8, 16]);
        assert_eq!(l.size, std::mem::size_of::<Tail>() as u64);
    }

    #[test]
    fn an_embedded_struct_aligns_to_its_widest_member() {
        let mut nss = Namespaces::new_default();
        let v2 = struct_layout(&fields(&[("x", CType::F32), ("y", CType::F32)]), &nss).unwrap();
        let tid = nss.add_type_def(TypeDef::CStruct {
            name: "Vec2".into(), fields: fields(&[("x", CType::F32), ("y", CType::F32)]),
            offsets: v2.offsets, size: v2.size, align: v2.align });
        let l = struct_layout(&fields(&[
            ("offset", CType::Struct(tid)), ("target", CType::Struct(tid)),
            ("rotation", CType::F32), ("flag", CType::U8)]), &nss).unwrap();
        assert_eq!(l.offsets, vec![0,
            std::mem::offset_of!(Camera, target) as u64,
            std::mem::offset_of!(Camera, rotation) as u64,
            std::mem::offset_of!(Camera, flag) as u64]);
        assert_eq!((l.size, l.align), (std::mem::size_of::<Camera>() as u64, 4));
    }

    #[test]
    fn void_and_unregistered_structs_are_errors_naming_the_field() {
        let nss = Namespaces::new_default();
        let err = struct_layout(&fields(&[("v", CType::Void)]), &nss).unwrap_err().to_string();
        assert!(err.contains("'v'") && err.contains("Void"), "{err}");
        let err = struct_layout(&fields(&[("s", CType::Struct(TypeId(9999)))]), &nss).unwrap_err().to_string();
        assert!(err.contains("'s'") && err.contains("unregistered"), "{err}");
    }
}
