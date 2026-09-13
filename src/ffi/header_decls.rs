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
pub enum ConstValue { Int(i64), Float(f64) }

#[derive(Debug, Clone, PartialEq)]
pub enum Decl {
    Function { name: String, params: Vec<(String, CType)>, ret: CType },
    /// An enum member, or an object-like macro whose body is one numeric
    /// literal (`#define SQLITE_ROW 100`). Every other macro is ignored —
    /// not skipped-with-a-reason, because a header has hundreds of them.
    Constant { name: String, value: ConstValue },
    Skipped { name: String, reason: String },
}

/// Every declaration in `header` (found through the compiler's own include
/// search, plus `include_paths`), each bindable function as `Function`,
/// numeric constants as `Constant`, and everything else as `Skipped` with the
/// reason.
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
            &mut unsaved, 1,
            CXTranslationUnit_SkipFunctionBodies | CXTranslationUnit_DetailedPreprocessingRecord,
            &mut tu);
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
        let mut ctx = Visit { tu, header: header.to_string(), decls: Vec::new() };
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
    tu: CXTranslationUnit,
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

fn in_header(ctx: &Visit, cursor: CXCursor) -> bool {
    let file = unsafe { cursor_file(cursor) };
    file == ctx.header || file.ends_with(&format!("/{}", ctx.header))
}

extern "C" fn visit_top_level(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let ctx = unsafe { &mut *(data as *mut Visit) };
    unsafe {
        match clang_getCursorKind(cursor) {
            CXCursor_FunctionDecl if in_header(ctx, cursor) => {
                let name = cx_string(clang_getCursorSpelling(cursor));
                ctx.decls.push(match function_decl(cursor, &name) {
                    Ok(d) => d,
                    Err(reason) => Decl::Skipped { name, reason },
                });
            }
            CXCursor_EnumDecl if in_header(ctx, cursor) => {
                clang_visitChildren(cursor, visit_enum, data);
            }
            CXCursor_MacroDefinition if in_header(ctx, cursor) && clang_Cursor_isMacroFunctionLike(cursor) == 0 => {
                if let Some(d) = macro_constant(ctx.tu, cursor) {
                    ctx.decls.push(d);
                }
            }
            _ => {}
        }
    }
    CXChildVisit_Continue
}

extern "C" fn visit_enum(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let ctx = unsafe { &mut *(data as *mut Visit) };
    unsafe {
        if clang_getCursorKind(cursor) == CXCursor_EnumConstantDecl {
            ctx.decls.push(Decl::Constant {
                name: cx_string(clang_getCursorSpelling(cursor)),
                value: ConstValue::Int(clang_getEnumConstantDeclValue(cursor) as i64),
            });
        }
    }
    CXChildVisit_Continue
}

/// `#define NAME <literal>`, with an optional sign and parentheses. Anything
/// else (expressions, strings, casts, other macros) is not a constant we can
/// answer, and is silently not one.
unsafe fn macro_constant(tu: CXTranslationUnit, cursor: CXCursor) -> Option<Decl> {
    let mut tokens: *mut CXToken = std::ptr::null_mut();
    let mut n: c_uint = 0;
    unsafe { clang_tokenize(tu, clang_getCursorExtent(cursor), &mut tokens, &mut n) };
    let spellings: Vec<String> = (0..n as usize)
        .map(|i| unsafe { cx_string(clang_getTokenSpelling(tu, *tokens.add(i))) })
        .collect();
    unsafe { clang_disposeTokens(tu, tokens, n) };
    let (name, body) = spellings.split_first()?;
    let mut body: Vec<&str> = body.iter().map(String::as_str).collect();
    while body.len() >= 2 && body[0] == "(" && body[body.len() - 1] == ")" {
        body = body[1..body.len() - 1].to_vec();
    }
    let (negate, lit) = match body.as_slice() {
        [lit] => (false, *lit),
        ["-", lit] => (true, *lit),
        _ => return None,
    };
    let value = parse_c_literal(lit, negate)?;
    Some(Decl::Constant { name: name.clone(), value })
}

fn parse_c_literal(lit: &str, negate: bool) -> Option<ConstValue> {
    let s = lit.trim_end_matches(|c| matches!(c, 'u' | 'U' | 'l' | 'L'));
    let int = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()
    } else if s.len() > 1 && s.starts_with('0') && s.chars().all(|c| c.is_ascii_digit()) {
        i64::from_str_radix(&s[1..], 8).ok()
    } else if s.chars().all(|c| c.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    };
    if let Some(i) = int {
        return Some(ConstValue::Int(if negate { -i } else { i }));
    }
    let f = lit.trim_end_matches(|c| matches!(c, 'f' | 'F' | 'l' | 'L'));
    let f: f64 = f.parse().ok()?;
    Some(ConstValue::Float(if negate { -f } else { f }))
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
                    _ => CType::Ptr(None),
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

    fn get(decls: &[Decl], n: &str) -> Option<Decl> {
        decls.iter().find(|d| match d {
            Decl::Function { name, .. } | Decl::Skipped { name, .. } | Decl::Constant { name, .. } => name == n
        }).cloned()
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
        let get = |n: &str| get(&decls, n).unwrap();
        assert_eq!(get("f_size"), Decl::Function { name: "f_size".into(),
            params: vec![("s".into(), CType::CStr), ("buf".into(), CType::Ptr(None)), ("b".into(), CType::U8)],
            ret: CType::U64 });
        assert_eq!(get("f_typedef"), Decl::Function { name: "f_typedef".into(),
            params: vec![("a".into(), CType::I32), ("u".into(), CType::U32), ("s".into(), CType::I16),
                         ("f".into(), CType::F32), ("d".into(), CType::F64), ("q".into(), CType::Bool)],
            ret: CType::I64 });
        assert_eq!(get("f_void"), Decl::Function { name: "f_void".into(), params: vec![], ret: CType::Void });
        assert_eq!(get("f_handle"), Decl::Function { name: "f_handle".into(),
            params: vec![("out".into(), CType::Ptr(None)), ("c".into(), CType::I32), ("xs".into(), CType::Ptr(None))],
            ret: CType::Ptr(None) });
        assert_eq!(get("f_byval"), Decl::Skipped { name: "f_byval".into(), reason: "struct by value".into() });
        assert_eq!(get("f_varargs"), Decl::Skipped { name: "f_varargs".into(), reason: "variadic".into() });
        // A function-pointer PARAM binds as Ptr (NULL is the common case).
        assert_eq!(get("f_callback"), Decl::Function { name: "f_callback".into(),
            params: vec![("cb".into(), CType::Ptr(None)), ("arg".into(), CType::Ptr(None))], ret: CType::Void });
        assert_eq!(get("f_utext"), Decl::Function { name: "f_utext".into(),
            params: vec![("bytes".into(), CType::Ptr(None))], ret: CType::CStr });
        assert_eq!(get("RED"), Decl::Constant { name: "RED".into(), value: ConstValue::Int(0) });
        assert_eq!(get("GREEN"), Decl::Constant { name: "GREEN".into(), value: ConstValue::Int(1) });
        // 8 functions + 2 enum members; nothing from <stddef.h> leaked in.
        assert_eq!(decls.len(), 10, "{decls:?}");
    }

    #[test]
    fn constants_from_macros_and_enums() {
        let dir = write_header("tl_consts.h", r#"
            #define K_INT   42
            #define K_NEG   (-3)
            #define K_HEX   0x10
            #define K_OCT   010
            #define K_UL    7UL
            #define K_F     2.5f
            #define K_D     -1.5
            #define K_FN(x) (x)
            #define K_STR   "s"
            #define K_EXPR  (1 + 2)
            #define K_ALIAS K_INT
            #define K_EMPTY
            typedef enum { E_A = 5, E_B, E_C = -2 } e_t;
        "#);
        let decls = header_decls("tl_consts.h", &[dir]).unwrap();
        let c = |n: &str| match get(&decls, n) { Some(Decl::Constant { value, .. }) => Some(value), _ => None };
        assert_eq!(c("K_INT"), Some(ConstValue::Int(42)));
        assert_eq!(c("K_NEG"), Some(ConstValue::Int(-3)));
        assert_eq!(c("K_HEX"), Some(ConstValue::Int(16)));
        assert_eq!(c("K_OCT"), Some(ConstValue::Int(8)));
        assert_eq!(c("K_UL"), Some(ConstValue::Int(7)));
        assert_eq!(c("K_F"), Some(ConstValue::Float(2.5)));
        assert_eq!(c("K_D"), Some(ConstValue::Float(-1.5)));
        assert_eq!(c("E_A"), Some(ConstValue::Int(5)));
        assert_eq!(c("E_B"), Some(ConstValue::Int(6)));
        assert_eq!(c("E_C"), Some(ConstValue::Int(-2)));
        for absent in ["K_FN", "K_STR", "K_EXPR", "K_ALIAS", "K_EMPTY"] {
            assert!(get(&decls, absent).is_none(), "{absent} is not a numeric constant");
        }
        assert_eq!(decls.len(), 10, "{decls:?}");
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
        assert_eq!(get(&decls, "sqlite3_open"), Some(Decl::Function { name: "sqlite3_open".into(),
            params: vec![("filename".into(), CType::CStr), ("ppDb".into(), CType::Ptr(None))], ret: CType::I32 }));
        assert_eq!(get(&decls, "sqlite3_mprintf"), Some(Decl::Skipped { name: "sqlite3_mprintf".into(), reason: "variadic".into() }));
        assert_eq!(get(&decls, "SQLITE_OK"), Some(Decl::Constant { name: "SQLITE_OK".into(), value: ConstValue::Int(0) }));
        assert_eq!(get(&decls, "SQLITE_ROW"), Some(Decl::Constant { name: "SQLITE_ROW".into(), value: ConstValue::Int(100) }));
        assert!(decls.iter().filter(|d| matches!(d, Decl::Function { .. })).count() > 200);
    }
}
