#![allow(non_upper_case_globals)]
//! Reads a C header through libclang and answers the declarations tantalisp
//! can bind — the one job of import-native (proposals/ffi-import-native.md)
//! a macro cannot do. libclang is loaded at runtime on first use (clang-sys
//! `runtime`), so a session that never imports a header never loads it.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint};
use std::sync::OnceLock;
use anyhow::{Result, anyhow, bail};
use clang_sys::*;
use super::ffi_types::CType;

#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    Int(i64),
    Float(f64),
    /// `#define RAYWHITE CLITERAL(Color){ 245, 245, 245, 255 }`
    Struct { name: String, values: Vec<ConstValue> },
}

/// A C type as a header names it: a `CType` for scalars and untyped
/// pointers, and a struct by NAME where a `CType` would need a registered
/// type id.
#[derive(Debug, Clone, PartialEq)]
pub enum DeclType {
    C(CType),
    Struct(String),
    StructPtr(String),
    Array(Box<DeclType>, usize),
}

impl std::fmt::Display for DeclType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeclType::C(ct) => write!(f, "{ct}"),
            DeclType::Struct(name) => write!(f, "{name}"),
            DeclType::StructPtr(name) => write!(f, "(Ptr {name})"),
            DeclType::Array(elem, n) => write!(f, "(Array {elem} {n})"),
        }
    }
}

impl DeclType {
    fn struct_names(&self, out: &mut Vec<String>) {
        match self {
            DeclType::C(_) => {}
            DeclType::Struct(name) | DeclType::StructPtr(name) => out.push(name.clone()),
            DeclType::Array(elem, _) => elem.struct_names(out),
        }
    }

    fn by_value_struct(&self) -> Option<&str> {
        match self {
            DeclType::Struct(name) => Some(name),
            DeclType::Array(elem, _) => elem.by_value_struct(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decl {
    Function { name: String, params: Vec<(String, DeclType)>, ret: DeclType },
    Struct { name: String, fields: Vec<(String, DeclType)> },
    /// An enum member, an object-like macro whose body is one numeric
    /// literal (`#define SQLITE_ROW 100`), or a compound literal of a
    /// declared struct. Every other macro is ignored — not
    /// skipped-with-a-reason, because a header has hundreds of them.
    Constant { name: String, value: ConstValue },
    Skipped { name: String, reason: String },
}

impl Decl {
    pub fn name(&self) -> &str {
        match self {
            Decl::Function { name, .. } | Decl::Struct { name, .. }
            | Decl::Constant { name, .. } | Decl::Skipped { name, .. } => name,
        }
    }

    fn direct_structs(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            Decl::Function { params, ret, .. } => {
                params.iter().for_each(|(_, t)| t.struct_names(&mut out));
                ret.struct_names(&mut out);
            }
            Decl::Struct { fields, .. } => fields.iter().for_each(|(_, t)| t.struct_names(&mut out)),
            Decl::Constant { value: ConstValue::Struct { name, .. }, .. } => out.push(name.clone()),
            _ => {}
        }
        out
    }
}

/// The structs `d` needs defined before it binds, transitively, in the
/// order `decls` declares them.
pub fn struct_deps(decls: &[Decl], d: &Decl) -> Vec<String> {
    let mut wanted = HashSet::new();
    let mut stack = d.direct_structs();
    while let Some(name) = stack.pop() {
        if wanted.insert(name.clone()) {
            if let Some(s) = decls.iter().find(|x| matches!(x, Decl::Struct { .. }) && x.name() == name) {
                stack.extend(s.direct_structs());
            }
        }
    }
    decls.iter()
        .filter(|x| matches!(x, Decl::Struct { .. }) && wanted.contains(x.name()) && x.name() != d.name())
        .map(|x| x.name().to_string())
        .collect()
}

/// Every declaration in `header` (found through the compiler's own include
/// search, plus `include_paths`): structs first, then each bindable function
/// as `Function`, constants as `Constant`, and everything else as `Skipped`
/// with the reason.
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
        let mut ctx = Visit {
            tu, header: header.to_string(), typedef_names: HashMap::new(),
            decls: Vec::new(), literals: Vec::new(),
        };
        let root = clang_getTranslationUnitCursor(tu);
        clang_visitChildren(root, visit_typedefs, &mut ctx as *mut Visit as CXClientData);
        clang_visitChildren(root, visit_top_level, &mut ctx as *mut Visit as CXClientData);
        clang_disposeTranslationUnit(tu);
        clang_disposeIndex(index);
        Ok(resolve(ctx.decls, ctx.literals))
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
    /// record USR → the typedef naming it, for `typedef struct { … } div_t`
    typedef_names: HashMap<String, String>,
    decls: Vec<Decl>,
    /// (constant, struct, values): compound-literal macros, resolved against
    /// the structs once the whole header is read — raylib defines its colours
    /// before `Color`.
    literals: Vec<(String, String, Vec<ConstValue>)>,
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

extern "C" fn visit_typedefs(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let ctx = unsafe { &mut *(data as *mut Visit) };
    unsafe {
        if clang_getCursorKind(cursor) == CXCursor_TypedefDecl {
            let underlying = clang_getCanonicalType(clang_getTypedefDeclUnderlyingType(cursor));
            if underlying.kind == CXType_Record {
                let usr = cx_string(clang_getCursorUSR(clang_getTypeDeclaration(underlying)));
                let name = cx_string(clang_getCursorSpelling(cursor));
                ctx.typedef_names.entry(usr).or_insert(name);
            }
        }
    }
    CXChildVisit_Continue
}

extern "C" fn visit_top_level(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let ctx = unsafe { &mut *(data as *mut Visit) };
    unsafe {
        match clang_getCursorKind(cursor) {
            CXCursor_FunctionDecl if in_header(ctx, cursor) => {
                let name = cx_string(clang_getCursorSpelling(cursor));
                let decl = match function_decl(ctx, cursor, &name) {
                    Ok(d) => d,
                    Err(reason) => Decl::Skipped { name, reason },
                };
                ctx.decls.push(decl);
            }
            CXCursor_StructDecl if in_header(ctx, cursor) && clang_isCursorDefinition(cursor) != 0 => {
                let name = record_name(ctx, cursor);
                let decl = match struct_decl(ctx, cursor) {
                    Ok(fields) => Decl::Struct { name, fields },
                    Err(reason) => Decl::Skipped { name, reason },
                };
                ctx.decls.push(decl);
            }
            CXCursor_UnionDecl if in_header(ctx, cursor) && clang_isCursorDefinition(cursor) != 0 => {
                let name = record_name(ctx, cursor);
                ctx.decls.push(Decl::Skipped { name, reason: "union".into() });
            }
            CXCursor_EnumDecl if in_header(ctx, cursor) => {
                clang_visitChildren(cursor, visit_enum, data);
            }
            CXCursor_MacroDefinition if in_header(ctx, cursor) && clang_Cursor_isMacroFunctionLike(cursor) == 0 => {
                macro_constant(ctx, cursor);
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

/// A struct's tag, or the typedef that names an unnamed one.
unsafe fn record_name(ctx: &Visit, decl: CXCursor) -> String {
    unsafe {
        let spelling = cx_string(clang_getCursorSpelling(decl));
        if !spelling.is_empty() && !spelling.contains(' ') {
            return spelling;
        }
        let usr = cx_string(clang_getCursorUSR(decl));
        ctx.typedef_names.get(&usr).cloned().unwrap_or(spelling)
    }
}

struct Fields<'a> {
    ctx: &'a Visit,
    fields: Vec<(String, DeclType)>,
    /// (offset in bits, size, align) per field, for the layout check
    layout: Vec<(i64, i64, i64)>,
    error: Option<String>,
}

unsafe fn struct_decl(ctx: &Visit, cursor: CXCursor) -> std::result::Result<Vec<(String, DeclType)>, String> {
    let mut acc = Fields { ctx, fields: Vec::new(), layout: Vec::new(), error: None };
    unsafe { clang_visitChildren(cursor, visit_field, &mut acc as *mut Fields as CXClientData) };
    if let Some(reason) = acc.error {
        return Err(reason);
    }
    if acc.fields.is_empty() {
        return Err("no fields".into());
    }
    let ty = unsafe { clang_getCursorType(cursor) };
    let (size, align) = unsafe { (clang_Type_getSizeOf(ty), clang_Type_getAlignOf(ty)) };
    if natural_layout(&acc.layout) != Some((size, align)) {
        return Err("layout is not natural alignment (packed or aligned)".into());
    }
    Ok(acc.fields)
}

/// The (size, align) the natural-alignment rule gives these fields, or
/// `None` when a field does not sit where that rule puts it — the rule
/// `layout.rs` lays out by, so a struct that breaks it would bind wrong.
fn natural_layout(fields: &[(i64, i64, i64)]) -> Option<(i64, i64)> {
    let (mut end, mut max_align) = (0i64, 1i64);
    for &(offset_bits, size, align) in fields {
        if align <= 0 || offset_bits != (end + align - 1) / align * align * 8 {
            return None;
        }
        end = offset_bits / 8 + size;
        max_align = max_align.max(align);
    }
    Some(((end + max_align - 1) / max_align * max_align, max_align))
}

extern "C" fn visit_field(cursor: CXCursor, _parent: CXCursor, data: CXClientData) -> CXChildVisitResult {
    let acc = unsafe { &mut *(data as *mut Fields) };
    unsafe {
        if clang_getCursorKind(cursor) != CXCursor_FieldDecl {
            return CXChildVisit_Continue;
        }
        let name = cx_string(clang_getCursorSpelling(cursor));
        let ty = clang_getCursorType(cursor);
        let field = if clang_Cursor_isBitField(cursor) != 0 {
            Err(format!("bitfield '{name}'"))
        } else if name.is_empty() {
            Err("anonymous member".to_string())
        } else {
            ctype_of(acc.ctx, ty, Position::Field).map_err(|reason| format!("field '{name}': {reason}"))
        };
        match field {
            Ok(t) => {
                acc.layout.push((clang_Cursor_getOffsetOfField(cursor), clang_Type_getSizeOf(ty), clang_Type_getAlignOf(ty)));
                acc.fields.push((name, t));
                CXChildVisit_Continue
            }
            Err(reason) => {
                acc.error = Some(reason);
                CXChildVisit_Break
            }
        }
    }
}

/// `#define NAME <literal>`, with an optional sign and parentheses, or
/// `#define NAME CLITERAL(T){ literals }` / `(T){ literals }`. Anything else
/// (expressions, strings, casts, other macros) is not a constant we can
/// answer, and is silently not one.
unsafe fn macro_constant(ctx: &mut Visit, cursor: CXCursor) {
    let tu = ctx.tu;
    let mut tokens: *mut CXToken = std::ptr::null_mut();
    let mut n: c_uint = 0;
    unsafe { clang_tokenize(tu, clang_getCursorExtent(cursor), &mut tokens, &mut n) };
    let spellings: Vec<String> = (0..n as usize)
        .map(|i| unsafe { cx_string(clang_getTokenSpelling(tu, *tokens.add(i))) })
        .collect();
    unsafe { clang_disposeTokens(tu, tokens, n) };
    let Some((name, body)) = spellings.split_first() else { return };
    let mut body: Vec<&str> = body.iter().map(String::as_str).collect();
    if let Some((struct_name, values)) = compound_literal(&body) {
        ctx.literals.push((name.clone(), struct_name, values));
        return;
    }
    while body.len() >= 2 && body[0] == "(" && body[body.len() - 1] == ")" {
        body = body[1..body.len() - 1].to_vec();
    }
    let (negate, lit) = match body.as_slice() {
        [lit] => (false, *lit),
        ["-", lit] => (true, *lit),
        _ => return,
    };
    if let Some(value) = parse_c_literal(lit, negate) {
        ctx.decls.push(Decl::Constant { name: name.clone(), value });
    }
}

fn compound_literal(body: &[&str]) -> Option<(String, Vec<ConstValue>)> {
    let (struct_name, rest) = match body {
        [m, "(", t, ")", "{", rest @ ..] if m.starts_with(|c: char| c.is_alphabetic() || c == '_') => (*t, rest),
        ["(", t, ")", "{", rest @ ..] => (*t, rest),
        _ => return None,
    };
    let inner = rest.strip_suffix(&["}"])?;
    let mut values = Vec::new();
    for item in inner.split(|t| *t == ",") {
        match item {
            [] => {}
            [lit] => values.push(parse_c_literal(lit, false)?),
            ["-", lit] => values.push(parse_c_literal(lit, true)?),
            _ => return None,
        }
    }
    Some((struct_name.to_string(), values))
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

/// After the walk: a declaration needing a struct by value that did not bind
/// is skipped (to a fixpoint — a skipped struct can take others with it), a
/// pointer to such a struct degrades to `Ptr`, compound literals of bindable
/// all-number structs become constants (short initializers zero-filled, as C
/// does), and structs move first so every later form can name them.
fn resolve(mut decls: Vec<Decl>, literals: Vec<(String, String, Vec<ConstValue>)>) -> Vec<Decl> {
    loop {
        let bound: HashSet<String> = decls.iter()
            .filter(|d| matches!(d, Decl::Struct { .. }))
            .map(|d| d.name().to_string())
            .collect();
        let reasons: HashMap<String, String> = decls.iter()
            .filter_map(|d| match d { Decl::Skipped { name, reason } => Some((name.clone(), reason.clone())), _ => None })
            .collect();
        let mut changed = false;
        for d in decls.iter_mut() {
            let name = d.name().to_string();
            let types: Vec<&mut DeclType> = match d {
                Decl::Function { params, ret, .. } => params.iter_mut().map(|(_, t)| t).chain([ret]).collect(),
                Decl::Struct { fields, .. } => fields.iter_mut().map(|(_, t)| t).collect(),
                _ => continue,
            };
            let mut missing = None;
            for t in types {
                if let DeclType::StructPtr(target) = t {
                    if !bound.contains(target.as_str()) {
                        *t = DeclType::C(CType::Ptr(None));
                    }
                }
                if missing.is_none() {
                    missing = t.by_value_struct().filter(|s| !bound.contains(*s)).map(str::to_string);
                }
            }
            if let Some(s) = missing {
                let reason = match reasons.get(&s) {
                    Some(why) => format!("struct {s} cannot be bound ({why})"),
                    None => format!("struct {s} is not declared in the header"),
                };
                *d = Decl::Skipped { name, reason };
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (name, struct_name, mut values) in literals {
        let Some(Decl::Struct { fields, .. }) = decls.iter().find(|d| matches!(d, Decl::Struct { .. }) && d.name() == struct_name) else {
            continue;
        };
        let numeric = fields.iter().all(|(_, t)| matches!(t, DeclType::C(
            CType::Bool | CType::I8 | CType::I16 | CType::I32 | CType::I64 | CType::U8 | CType::U16
            | CType::U32 | CType::U64 | CType::USize | CType::F32 | CType::F64)));
        if !numeric || values.len() > fields.len() {
            continue;
        }
        values.resize(fields.len(), ConstValue::Int(0));
        decls.push(Decl::Constant { name, value: ConstValue::Struct { name: struct_name, values } });
    }
    let (structs, rest): (Vec<Decl>, Vec<Decl>) = decls.into_iter().partition(|d| matches!(d, Decl::Struct { .. }));
    structs.into_iter().chain(rest).collect()
}

unsafe fn function_decl(ctx: &Visit, cursor: CXCursor, name: &str) -> std::result::Result<Decl, String> {
    unsafe {
        let fn_type = clang_getCursorType(cursor);
        if clang_isFunctionTypeVariadic(fn_type) != 0 {
            return Err("variadic".into());
        }
        let ret = ctype_of(ctx, clang_getCursorResultType(cursor), Position::Return)?;
        let n = clang_Cursor_getNumArguments(cursor);
        let mut params = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n.max(0) as c_uint {
            let arg = clang_Cursor_getArgument(cursor, i);
            let mut pname = cx_string(clang_getCursorSpelling(arg));
            if pname.is_empty() { pname = format!("arg{i}"); }
            params.push((pname, ctype_of(ctx, clang_getCursorType(arg), Position::Param)?));
        }
        Ok(Decl::Function { name: name.to_string(), params, ret })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Position { Param, Return, Field }

unsafe fn record_decl_name(ctx: &Visit, ty: CXType) -> std::result::Result<String, String> {
    unsafe {
        let decl = clang_getTypeDeclaration(ty);
        if clang_getCursorKind(decl) == CXCursor_UnionDecl {
            return Err("union by value".into());
        }
        Ok(record_name(ctx, decl))
    }
}

/// The canonical clang type → DeclType table (proposals/ffi-import-native.md).
unsafe fn ctype_of(ctx: &Visit, ty: CXType, pos: Position) -> std::result::Result<DeclType, String> {
    unsafe {
        let ty = clang_getCanonicalType(ty);
        Ok(DeclType::C(match ty.kind {
            CXType_Void if pos == Position::Return => CType::Void,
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
            CXType_ConstantArray if pos == Position::Field => {
                let elem = ctype_of(ctx, clang_getArrayElementType(ty), Position::Field)?;
                return Ok(DeclType::Array(Box::new(elem), clang_getArraySize(ty) as usize));
            }
            CXType_IncompleteArray if pos == Position::Field => return Err("flexible array member".into()),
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
                    CXType_UChar if is_const && pos == Position::Return => CType::CStr,
                    // A struct pointer in a FIELD stays `Ptr`: the pointee may
                    // be declared later, or be the struct itself.
                    CXType_Record if pos != Position::Field => match record_decl_name(ctx, pointee) {
                        Ok(name) => return Ok(DeclType::StructPtr(name)),
                        Err(_) => CType::Ptr(None),
                    },
                    _ => CType::Ptr(None),
                }
            }
            CXType_Record => return record_decl_name(ctx, ty).map(DeclType::Struct),
            CXType_FunctionProto | CXType_FunctionNoProto => return Err("callback".into()),
            other => return Err(format!("unsupported C type (kind {other})")),
        }))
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
        decls.iter().find(|d| d.name() == n).cloned()
    }

    fn c(ct: CType) -> DeclType { DeclType::C(ct) }

    fn st(n: &str) -> DeclType { DeclType::Struct(n.into()) }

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
            params: vec![("s".into(), c(CType::CStr)), ("buf".into(), c(CType::Ptr(None))), ("b".into(), c(CType::U8))],
            ret: c(CType::U64) });
        assert_eq!(get("f_typedef"), Decl::Function { name: "f_typedef".into(),
            params: vec![("a".into(), c(CType::I32)), ("u".into(), c(CType::U32)), ("s".into(), c(CType::I16)),
                         ("f".into(), c(CType::F32)), ("d".into(), c(CType::F64)), ("q".into(), c(CType::Bool))],
            ret: c(CType::I64) });
        assert_eq!(get("f_void"), Decl::Function { name: "f_void".into(), params: vec![], ret: c(CType::Void) });
        // A pointer to a struct the header never defines is an opaque Ptr.
        assert_eq!(get("f_handle"), Decl::Function { name: "f_handle".into(),
            params: vec![("out".into(), c(CType::Ptr(None))), ("c".into(), c(CType::I32)), ("xs".into(), c(CType::Ptr(None)))],
            ret: c(CType::Ptr(None)) });
        assert_eq!(get("pt"), Decl::Struct { name: "pt".into(),
            fields: vec![("x".into(), c(CType::F64)), ("y".into(), c(CType::F64))] });
        assert_eq!(get("f_byval"), Decl::Function { name: "f_byval".into(),
            params: vec![("p".into(), st("pt"))], ret: st("pt") });
        assert_eq!(get("f_varargs"), Decl::Skipped { name: "f_varargs".into(), reason: "variadic".into() });
        // A function-pointer PARAM binds as Ptr (NULL is the common case).
        assert_eq!(get("f_callback"), Decl::Function { name: "f_callback".into(),
            params: vec![("cb".into(), c(CType::Ptr(None))), ("arg".into(), c(CType::Ptr(None)))], ret: c(CType::Void) });
        assert_eq!(get("f_utext"), Decl::Function { name: "f_utext".into(),
            params: vec![("bytes".into(), c(CType::Ptr(None)))], ret: c(CType::CStr) });
        assert_eq!(get("RED"), Decl::Constant { name: "RED".into(), value: ConstValue::Int(0) });
        assert_eq!(get("GREEN"), Decl::Constant { name: "GREEN".into(), value: ConstValue::Int(1) });
        // 8 functions + 1 struct + 2 enum members; nothing from <stddef.h> leaked in.
        assert_eq!(decls.len(), 11, "{decls:?}");
    }

    #[test]
    fn struct_decls_compound_literals_and_what_cannot_bind() {
        let dir = write_header("tl_structs.h", r#"
            #define CLITERAL(type) (type)
            #define RED      CLITERAL(Color){ 230, 41, 55, 255 }
            #define BLANKISH (Color){ 0, 0, 0 }
            #define ORIGIN   CLITERAL(Rect){ 0.5f, -1, 0, 0 }
            #define NOPE     CLITERAL(Unknown){ 1, 2 }
            #define PTRS     CLITERAL(Cam){ 0 }
            typedef struct Color { unsigned char r, g, b, a; } Color;
            typedef struct { int quot; int rem; } div_t;
            typedef struct Rect { float x, y, w, h; } Rect;
            typedef struct Cam { Rect view; Color tint; float zoom[2]; struct Cam *next; } Cam;
            typedef struct Texture { unsigned int id; int w; } Texture;
            typedef Texture Texture2D;
            typedef struct Packed { char c; int i; } __attribute__((packed)) Packed;
            typedef struct Bits { int a : 3; int b; } Bits;
            typedef union U { int i; float f; } U;
            typedef struct UsesBits { Bits b; } UsesBits;
            struct Undeclared;
            Color     fade(Color c, float alpha);
            Rect     *rects(Color *colors, const Rect *r, struct Undeclared *u);
            div_t     my_div(int a, int b);
            Texture2D load_tex(const char *path);
            void      use_union(U u);
            void      use_bits(Bits b);
            void      use_uses_bits(UsesBits b);
        "#);
        let decls = header_decls("tl_structs.h", &[dir]).unwrap();
        let get = |n: &str| get(&decls, n).unwrap();
        assert_eq!(get("Color"), Decl::Struct { name: "Color".into(), fields: vec![
            ("r".into(), c(CType::U8)), ("g".into(), c(CType::U8)), ("b".into(), c(CType::U8)), ("a".into(), c(CType::U8))] });
        assert_eq!(get("div_t"), Decl::Struct { name: "div_t".into(), fields: vec![
            ("quot".into(), c(CType::I32)), ("rem".into(), c(CType::I32))] });
        assert_eq!(get("Cam"), Decl::Struct { name: "Cam".into(), fields: vec![
            ("view".into(), st("Rect")), ("tint".into(), st("Color")),
            ("zoom".into(), DeclType::Array(Box::new(c(CType::F32)), 2)), ("next".into(), c(CType::Ptr(None)))] });
        assert_eq!(get("fade"), Decl::Function { name: "fade".into(),
            params: vec![("c".into(), st("Color")), ("alpha".into(), c(CType::F32))], ret: st("Color") });
        assert_eq!(get("rects"), Decl::Function { name: "rects".into(),
            params: vec![("colors".into(), DeclType::StructPtr("Color".into())), ("r".into(), DeclType::StructPtr("Rect".into())),
                         ("u".into(), c(CType::Ptr(None)))],
            ret: DeclType::StructPtr("Rect".into()) });
        assert_eq!(get("my_div"), Decl::Function { name: "my_div".into(),
            params: vec![("a".into(), c(CType::I32)), ("b".into(), c(CType::I32))], ret: st("div_t") });
        assert_eq!(get("load_tex"), Decl::Function { name: "load_tex".into(),
            params: vec![("path".into(), c(CType::CStr))], ret: st("Texture") });
        assert!(decls.iter().all(|d| d.name() != "Texture2D"), "an alias is not a name");

        let reason = |n: &str| match get(n) { Decl::Skipped { reason, .. } => reason, other => panic!("{n}: {other:?}") };
        assert!(reason("Packed").contains("natural alignment"), "{}", reason("Packed"));
        assert!(reason("Bits").contains("bitfield"), "{}", reason("Bits"));
        assert_eq!(reason("U"), "union");
        assert!(reason("use_union").contains("union"), "{}", reason("use_union"));
        assert!(reason("use_bits").contains("Bits") && reason("use_bits").contains("bitfield"), "{}", reason("use_bits"));
        assert!(reason("UsesBits").contains("Bits"), "{}", reason("UsesBits"));
        assert!(reason("use_uses_bits").contains("UsesBits"), "{}", reason("use_uses_bits"));

        let k = |n: &str| match get(n) { Decl::Constant { value, .. } => value, other => panic!("{n}: {other:?}") };
        let ints = |vs: &[i64]| vs.iter().map(|v| ConstValue::Int(*v)).collect::<Vec<_>>();
        assert_eq!(k("RED"), ConstValue::Struct { name: "Color".into(), values: ints(&[230, 41, 55, 255]) });
        assert_eq!(k("BLANKISH"), ConstValue::Struct { name: "Color".into(), values: ints(&[0, 0, 0, 0]) });
        assert_eq!(k("ORIGIN"), ConstValue::Struct { name: "Rect".into(), values: vec![
            ConstValue::Float(0.5), ConstValue::Int(-1), ConstValue::Int(0), ConstValue::Int(0)] });
        assert!(decls.iter().all(|d| d.name() != "NOPE"), "a literal of an unknown struct is not a constant");
        assert!(decls.iter().all(|d| d.name() != "PTRS"), "a literal of a struct with non-number fields is not a constant");

        let first_non_struct = decls.iter().position(|d| !matches!(d, Decl::Struct { .. })).unwrap();
        assert!(decls[first_non_struct..].iter().all(|d| !matches!(d, Decl::Struct { .. })), "structs come first");
        assert_eq!(struct_deps(&decls, &get("Cam")), vec!["Color".to_string(), "Rect".to_string()]);
        assert_eq!(struct_deps(&decls, &get("rects")), vec!["Color".to_string(), "Rect".to_string()]);
        assert_eq!(struct_deps(&decls, &get("RED")), vec!["Color".to_string()]);
        assert!(struct_deps(&decls, &get("my_div")) == vec!["div_t".to_string()]);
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
            params: vec![("filename".into(), c(CType::CStr)), ("ppDb".into(), c(CType::Ptr(None)))], ret: c(CType::I32) }));
        assert_eq!(get(&decls, "sqlite3_mprintf"), Some(Decl::Skipped { name: "sqlite3_mprintf".into(), reason: "variadic".into() }));
        assert_eq!(get(&decls, "SQLITE_OK"), Some(Decl::Constant { name: "SQLITE_OK".into(), value: ConstValue::Int(0) }));
        assert_eq!(get(&decls, "SQLITE_ROW"), Some(Decl::Constant { name: "SQLITE_ROW".into(), value: ConstValue::Int(100) }));
        assert!(decls.iter().filter(|d| matches!(d, Decl::Function { .. })).count() > 200);
    }
}
