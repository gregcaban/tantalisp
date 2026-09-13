#![allow(non_upper_case_globals)]
//! Reads a C header through libclang and answers the declarations tantalisp
//! can bind — the one job of import-native (proposals/ffi-import-native.md)
//! a macro cannot do. libclang is loaded at runtime on first use (clang-sys
//! `runtime`), so a session that never imports a header never loads it.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint};
use std::sync::OnceLock;
use anyhow::{Result, anyhow, bail};
use clang_sys::*;
use super::ffi_types::CType;

#[derive(Debug, Clone, PartialEq)]
pub enum Decl {
    Function { name: String, params: Vec<(String, CType)>, ret: CType },
    Skipped { name: String, reason: String },
}

/// Every declaration in `header` (found through the compiler's own include
/// search, plus `include_paths`), each bindable function as `Function` and
/// everything else as `Skipped` with the reason.
pub fn header_decls(header: &str, include_paths: &[String]) -> Result<Vec<Decl>> {
    load_libclang()?;
    let mut args: Vec<CString> = vec![CString::new("-x")?, CString::new("c")?];
    if let Some(sdk) = sdk_path() {
        args.push(CString::new("-isysroot")?);
        args.push(CString::new(sdk.as_str())?);
    }
    if let Some(res) = resource_dir() {
        args.push(CString::new("-resource-dir")?);
        args.push(CString::new(res.as_str())?);
    }
    for p in include_paths {
        args.push(CString::new(format!("-I{p}"))?);
    }
    let arg_ptrs: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    let tu_name = CString::new("tantalisp_import.c")?;
    let contents = CString::new(format!("#include <{header}>\n"))?;
    let mut unsaved = CXUnsavedFile {
        Filename: tu_name.as_ptr(),
        Contents: contents.as_ptr(),
        Length: contents.as_bytes().len() as _,
    };

    unsafe {
        let index = clang_createIndex(0, 0);
        let mut tu: CXTranslationUnit = std::ptr::null_mut();
        let rc = clang_parseTranslationUnit2(
            index, tu_name.as_ptr(), arg_ptrs.as_ptr(), arg_ptrs.len() as c_int,
            &mut unsaved, 1, CXTranslationUnit_SkipFunctionBodies, &mut tu);
        if rc != CXError_Success || tu.is_null() {
            clang_disposeIndex(index);
            bail!("libclang could not parse <{header}> (error code {rc})");
        }
        let errors = diagnostics(tu);
        if !errors.is_empty() {
            clang_disposeTranslationUnit(tu);
            clang_disposeIndex(index);
            bail!("cannot read <{header}>:\n{}", errors.join("\n"));
        }
        let mut ctx = Visit { header: header.to_string(), decls: Vec::new() };
        clang_visitChildren(clang_getTranslationUnitCursor(tu), visit_top_level,
            &mut ctx as *mut Visit as CXClientData);
        clang_disposeTranslationUnit(tu);
        clang_disposeIndex(index);
        Ok(ctx.decls)
    }
}

// clang-sys binds the loaded library PER THREAD, so this is a per-call check,
// not a once-cell: the REPL thread and each test thread load it themselves.
fn load_libclang() -> Result<()> {
    if clang_sys::is_loaded() {
        return Ok(());
    }
    clang_sys::load().map_err(|e| anyhow!(
        "import-native needs libclang, which was not found ({e}). Install the \
         Xcode command-line tools (macOS) or the libclang package (Linux), or \
         point LIBCLANG_PATH at the directory containing it."))
}

/// macOS keeps system headers in the SDK, not /usr/include; the clang driver
/// finds it through xcrun, and libclang does not, so pass it as -isysroot.
fn sdk_path() -> Option<String> {
    static SDK: OnceLock<Option<String>> = OnceLock::new();
    SDK.get_or_init(|| {
        if let Ok(root) = std::env::var("SDKROOT") {
            return Some(root);
        }
        if !cfg!(target_os = "macos") {
            return None;
        }
        std::process::Command::new("xcrun").args(["--show-sdk-path"]).output().ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }).clone()
}

/// libclang's builtin headers (stddef.h, stdarg.h) live in
/// `<libdir>/clang/<version>/` beside the library; a runtime-loaded libclang
/// does not always find them by itself, so say where they are.
fn resource_dir() -> Option<String> {
    let lib = clang_sys::get_library()?;
    let clang_dir = lib.path().parent()?.join("clang");
    let mut versions: Vec<_> = std::fs::read_dir(&clang_dir).ok()?
        .flatten().map(|e| e.path())
        .filter(|p| p.join("include").is_dir())
        .collect();
    versions.sort();
    versions.pop().map(|p| p.to_string_lossy().into_owned())
}

struct Visit {
    header: String,
    decls: Vec<Decl>,
}

unsafe fn cx_string(s: CXString) -> String {
    let out = unsafe { CStr::from_ptr(clang_getCString(s)) }.to_string_lossy().into_owned();
    unsafe { clang_disposeString(s) };
    out
}

unsafe fn diagnostics(tu: CXTranslationUnit) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..unsafe { clang_getNumDiagnostics(tu) } {
        let d = unsafe { clang_getDiagnostic(tu, i) };
        if unsafe { clang_getDiagnosticSeverity(d) } >= CXDiagnostic_Error {
            out.push(unsafe { cx_string(clang_formatDiagnostic(d, clang_defaultDiagnosticDisplayOptions())) });
        }
        unsafe { clang_disposeDiagnostic(d) };
    }
    out
}

unsafe fn cursor_file(cursor: CXCursor) -> String {
    let mut file: CXFile = std::ptr::null_mut();
    let (mut line, mut col, mut off) = (0 as c_uint, 0 as c_uint, 0 as c_uint);
    unsafe {
        clang_getSpellingLocation(clang_getCursorLocation(cursor), &mut file, &mut line, &mut col, &mut off);
        if file.is_null() { String::new() } else { cx_string(clang_getFileName(file)) }
    }
}

extern "C" fn visit_top_level(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let ctx = unsafe { &mut *(data as *mut Visit) };
    unsafe {
        if clang_getCursorKind(cursor) != CXCursor_FunctionDecl {
            return CXChildVisit_Continue;
        }
        let file = cursor_file(cursor);
        if !(file == ctx.header || file.ends_with(&format!("/{}", ctx.header))) {
            return CXChildVisit_Continue;
        }
        let name = cx_string(clang_getCursorSpelling(cursor));
        ctx.decls.push(match function_decl(cursor, &name) {
            Ok(d) => d,
            Err(reason) => Decl::Skipped { name, reason },
        });
    }
    CXChildVisit_Continue
}

unsafe fn function_decl(cursor: CXCursor, name: &str) -> std::result::Result<Decl, String> {
    unsafe {
        let fn_type = clang_getCursorType(cursor);
        if clang_isFunctionTypeVariadic(fn_type) != 0 {
            return Err("variadic".into());
        }
        let ret = ctype_of(clang_getCursorResultType(cursor), true)?;
        let n = clang_Cursor_getNumArguments(cursor);
        let mut params = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n.max(0) as c_uint {
            let arg = clang_Cursor_getArgument(cursor, i);
            let mut pname = cx_string(clang_getCursorSpelling(arg));
            if pname.is_empty() { pname = format!("arg{i}"); }
            params.push((pname, ctype_of(clang_getCursorType(arg), false)?));
        }
        Ok(Decl::Function { name: name.to_string(), params, ret })
    }
}

/// The canonical clang type → CType table (proposals/ffi-import-native.md).
unsafe fn ctype_of(ty: CXType, is_return: bool) -> std::result::Result<CType, String> {
    unsafe {
        let ty = clang_getCanonicalType(ty);
        Ok(match ty.kind {
            CXType_Void if is_return => CType::Void,
            CXType_Void => return Err("void parameter".into()),
            CXType_Bool => CType::Bool,
            CXType_Char_S | CXType_SChar => CType::I8,
            CXType_Char_U | CXType_UChar => CType::U8,
            CXType_Short => CType::I16,
            CXType_UShort => CType::U16,
            CXType_Int => CType::I32,
            CXType_UInt => CType::U32,
            CXType_Long | CXType_LongLong => CType::I64,
            CXType_ULong | CXType_ULongLong => CType::U64,
            CXType_Float => CType::F32,
            CXType_Double => CType::F64,
            CXType_Enum => CType::I32,
            CXType_Pointer | CXType_ConstantArray | CXType_IncompleteArray => {
                let pointee = clang_getCanonicalType(if ty.kind == CXType_Pointer {
                    clang_getPointeeType(ty)
                } else {
                    clang_getArrayElementType(ty)
                });
                // A function pointer IS a pointer: bind it as `Ptr` so NULL
                // (the common case — sqlite3_exec's callback) works today; a
                // Lisp closure in that slot waits on Phase 3's libffi bridge.
                let is_const = clang_isConstQualifiedType(pointee) != 0;
                match pointee.kind {
                    CXType_Char_S | CXType_Char_U if is_const => CType::CStr,
                    // `const unsigned char *` is text when RETURNED (sqlite,
                    // libxml) and usually a byte buffer as a parameter.
                    CXType_UChar if is_const && is_return => CType::CStr,
                    _ => CType::Ptr,
                }
            }
            CXType_Record => return Err("struct by value".into()),
            CXType_FunctionProto | CXType_FunctionNoProto => return Err("callback".into()),
            other => return Err(format!("unsupported C type (kind {other})")),
        })
    }
}

#[cfg(test)]
mod header_decls_tests {
    use super::*;

    fn write_header(name: &str, body: &str) -> String {
        let dir = std::env::temp_dir().join(format!("tantalisp-hdr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), body).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn the_type_table_over_a_synthetic_header() {
        let dir = write_header("tl_probe.h", r#"
            #include <stddef.h>
            typedef long long my_i64;
            struct opaque;
            struct pt { double x, y; };
            enum color { RED, GREEN };
            size_t     f_size(const char *s, char *buf, unsigned char b);
            my_i64     f_typedef(int a, unsigned u, short s, float f, double d, _Bool q);
            void       f_void(void);
            struct opaque *f_handle(struct opaque **out, enum color c, const double *xs);
            struct pt  f_byval(struct pt p);
            int        f_varargs(const char *fmt, ...);
            void       f_callback(int (*cb)(void *), void *arg);
            const unsigned char *f_utext(const unsigned char *bytes);
        "#);
        let decls = header_decls("tl_probe.h", &[dir]).unwrap();
        let get = |n: &str| decls.iter().find(|d| match d {
            Decl::Function { name, .. } | Decl::Skipped { name, .. } => name == n }).cloned().unwrap();
        assert_eq!(get("f_size"), Decl::Function { name: "f_size".into(),
            params: vec![("s".into(), CType::CStr), ("buf".into(), CType::Ptr), ("b".into(), CType::U8)],
            ret: CType::U64 });
        assert_eq!(get("f_typedef"), Decl::Function { name: "f_typedef".into(),
            params: vec![("a".into(), CType::I32), ("u".into(), CType::U32), ("s".into(), CType::I16),
                         ("f".into(), CType::F32), ("d".into(), CType::F64), ("q".into(), CType::Bool)],
            ret: CType::I64 });
        assert_eq!(get("f_void"), Decl::Function { name: "f_void".into(), params: vec![], ret: CType::Void });
        assert_eq!(get("f_handle"), Decl::Function { name: "f_handle".into(),
            params: vec![("out".into(), CType::Ptr), ("c".into(), CType::I32), ("xs".into(), CType::Ptr)],
            ret: CType::Ptr });
        assert_eq!(get("f_byval"), Decl::Skipped { name: "f_byval".into(), reason: "struct by value".into() });
        assert_eq!(get("f_varargs"), Decl::Skipped { name: "f_varargs".into(), reason: "variadic".into() });
        // A function-pointer PARAM binds as Ptr (NULL is the common case).
        assert_eq!(get("f_callback"), Decl::Function { name: "f_callback".into(),
            params: vec![("cb".into(), CType::Ptr), ("arg".into(), CType::Ptr)], ret: CType::Void });
        assert_eq!(get("f_utext"), Decl::Function { name: "f_utext".into(),
            params: vec![("bytes".into(), CType::Ptr)], ret: CType::CStr });
        // Nothing from <stddef.h> leaked in.
        assert_eq!(decls.len(), 8, "{decls:?}");
    }

    #[test]
    fn a_missing_header_is_a_clean_error() {
        let err = header_decls("tantalisp_no_such_header.h", &[]).unwrap_err().to_string();
        assert!(err.contains("tantalisp_no_such_header.h"), "{err}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sqlite3_h_from_the_sdk() {
        let decls = header_decls("sqlite3.h", &[]).unwrap();
        let open = decls.iter().find(|d| matches!(d, Decl::Function { name, .. } if name == "sqlite3_open")).unwrap();
        assert_eq!(open, &Decl::Function { name: "sqlite3_open".into(),
            params: vec![("filename".into(), CType::CStr), ("ppDb".into(), CType::Ptr)], ret: CType::I32 });
        assert!(decls.iter().any(|d| matches!(d, Decl::Skipped { name, reason } if name == "sqlite3_mprintf" && reason == "variadic")));
        assert!(decls.iter().filter(|d| matches!(d, Decl::Function { .. })).count() > 200);
    }
}
