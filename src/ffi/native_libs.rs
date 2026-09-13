use std::ffi::c_void;
use anyhow::{Result, anyhow, bail};
use libloading::{Library, Symbol};
use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::error::Error as StdError;


pub struct NativeLibs {
    libs: Vec<(String, Library)>,   // in load order — the search order for a :lib-less symbol
    global_symbol_object: Option<Library>,  // RTLD_DEFAULT handle for dlsym for searching the main executable and libs loaded with RTLD_GLOBAL
}

impl NativeLibs {
    pub fn new() -> Self {
        NativeLibs { 
            libs: Vec::new(),
            global_symbol_object: NativeLibs::global_symbol_object() }
    }

    #[cfg(unix)]
    fn global_symbol_object() -> Option<Library> {
        Some(Library::from(libloading::os::unix::Library::this()))
    }

    #[cfg(not(unix))]
    fn global_symbol_object() -> Option<Library> {
        None
    }

    pub fn open(&mut self, spec: &str) -> Result<&Library> {
        let key = self.load(spec)?;
        Ok(&self.libs.iter().find(|(k, _)| *k == key).unwrap().1)
    }

    pub fn load(&mut self, spec: &str) -> Result<String> {
        if spec.is_empty() {
            bail!("empty native library name")
        }
        let mut failed_attempts = vec![];

        for c in candidates(spec) {
            if self.libs.iter().any(|(k, _)| *k == c) {
                return Ok(c)
            }

            match Self::open_local(&c) {
                Ok(lib) => {
                    self.libs.push((c.clone(), lib));
                    return Ok(c);
                },
                Err(e) => {failed_attempts.push(format!(" {c}: {}", dl_error_detail(&e))); }
            }

            
        }

        bail!("failed to load native library: {spec} not found, attempts:\n{}",
             failed_attempts.join("\n") )
    }

    // macOS defaults dlopen to RTLD_GLOBAL (Linux to LOCAL): say LOCAL so a
    // loaded library is reachable only through the ordered search everywhere.
    #[cfg(unix)]
    fn open_local(path: &str) -> Result<Library, libloading::Error> {
        use libloading::os::unix::{Library as UnixLibrary, RTLD_LOCAL, RTLD_NOW};
        unsafe { UnixLibrary::open(Some(path), RTLD_NOW | RTLD_LOCAL) }.map(Library::from)
    }

    #[cfg(not(unix))]
    fn open_local(path: &str) -> Result<Library, libloading::Error> {
        unsafe { Library::new(path) }
    }

    pub fn symbol(&mut self, lib: Option<&str>, sym: &str) -> Result<u64> {
        if let Some(lib) = lib {
            let lib = self.open(lib)?;
            return Self::lookup(lib, sym)
                .map_err(|e| anyhow!("symbol '{sym}' not found: {e}"));
        }
        // No :lib — classpath-style: the process image first, then every
        // loaded library in load order. Libraries stay RTLD_LOCAL, so this
        // walk is the only way a loaded symbol becomes visible.
        if self.global_symbol_object.is_none() && self.libs.is_empty() {
            bail!("This platform has no global symbol object, please provide :lib given for symbol: '{sym}'.");
        }
        self.global_symbol_object.iter()
            .chain(self.libs.iter().map(|(_, l)| l))
            .find_map(|lib| Self::lookup(lib, sym).ok())
            .ok_or_else(|| anyhow!(
                "symbol '{sym}' not found in the process image or the {} loaded native librar{}",
                self.libs.len(), if self.libs.len() == 1 { "y" } else { "ies" }))
    }

    fn lookup(lib: &Library, sym: &str) -> Result<u64> {
        let sym_addr: Symbol<*mut c_void> = unsafe { lib.get(sym) }
            .map_err(|e| anyhow!("{}", dl_error_detail(&e)))?;
        let sym_addr = unsafe {
            sym_addr.try_as_raw_ptr()
                .ok_or_else(|| anyhow!("no raw address found for symbol '{sym}'"))?
        };
        Ok(sym_addr as u64)
    }
}

// libloading renders every DlOpen variant as the bare string "dlopen failed" —
// the OS reason (missing file vs wrong architecture vs bad code signature) is
// only reachable through source(). That reason is the whole diagnostic for FFI.
fn dl_error_detail(e: &libloading::Error) -> String {
    match e.source() {
        Some(cause) => format!("{e}: {cause}"),
        None => e.to_string(),
    }
}

fn candidates(spec: &str) -> Vec<String> {
    candidates_for(spec, DLL_PREFIX, DLL_SUFFIX)
}

fn candidates_for(spec: &str, prefix: &str, suffix: &str) -> Vec<String> {
    if is_file_path(spec, suffix) {
        vec![spec.to_string()]
    } else {
        // "c" -> "libc.dylib" / "libc.so" | "c.dll" and bare spec for libs that don't follow the convention 
        vec![format!("{prefix}{spec}{suffix}"), spec.to_string()]
    }

}
 
fn is_file_path(spec: &str, suffix: &str) -> bool {
    spec.contains('/')
        || spec.contains('\\')
        || spec.ends_with(suffix)
        || spec.contains(&format!("{suffix}.")) // ELF versioned so names, libsqlite3.so.0.8.6 etc
}

#[cfg(test)]
mod native_libs_test {
    use super::*;
    use std::ffi::{CString, c_char};

    use libloading::Symbol;

    use crate::ffi::native_libs::NativeLibs;

    #[test]
    #[cfg(target_os = "macos")]
    fn a_loaded_library_is_searched_after_the_process_image() {
        // libcurl: not linked into this binary and used by NO other test — on
        // macOS a shared-cache dylib stays process-visible once ANY test has
        // loaded it, so a "not found before load" control needs a library of
        // its own (the session test owns sqlite).
        let mut nl = NativeLibs::new();
        let strlen = nl.symbol(None, "strlen").unwrap();
        let err = nl.symbol(None, "curl_version").unwrap_err().to_string();
        assert!(err.contains("curl_version") && err.contains("0 loaded"), "{err}");
        nl.load("curl").unwrap();
        // …then found with no :lib, and the same address the :lib path gives.
        let searched = nl.symbol(None, "curl_version").unwrap();
        assert_eq!(searched, nl.symbol(Some("curl"), "curl_version").unwrap());
        // The process image is still searched first and still answers.
        assert_eq!(nl.symbol(None, "strlen").unwrap(), strlen);
        let err = nl.symbol(None, "no_such_symbol_xyz").unwrap_err().to_string();
        assert!(err.contains("1 loaded native library"), "{err}");
    }

    #[test]
    #[cfg(target_os =  "macos")]
    fn test_open() {
        let mut nl = NativeLibs::new();
        let lib = nl.open("/usr/lib/libSystem.B.dylib").expect("failed to NativeLibs::open");

        let strlen: Symbol<unsafe extern "C" fn(*const i8) -> usize>  = unsafe {
                lib.get("strlen")
                    .expect("failed to get 'strlen'")
                };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), unsafe { strlen(test_str.as_ptr()) } )
    }

    #[test]
    #[cfg(target_os =  "macos")]
    fn test_symbol() {
        let mut nl = NativeLibs::new();
        let sym_addr = nl.symbol(Some("/usr/lib/libSystem.B.dylib"), "strlen")
            .expect("failed to NativeLibs::open");


        let strlen: extern "C" fn(*const i8) -> usize = unsafe { 
                std::mem::transmute(sym_addr as usize) };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), strlen(test_str.as_ptr()) )
    }

    #[test]
    #[cfg(target_os =  "macos")]
    fn test_global_symbol_object() {
        let mut nl = NativeLibs::new();
        let sym_addr = nl.symbol(None, "strlen")
            .expect("failed to NativeLibs::open");


        let strlen: extern "C" fn(*const i8) -> usize = unsafe { 
                std::mem::transmute(sym_addr as usize) };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), strlen(test_str.as_ptr()) )
    }


    // A library exporting `strlen`, spelled the way each platform actually
    // ships it. Not derivable from `candidates()`: on glibc systems the bare
    // `libc.so` is a linker SCRIPT (ASCII text, dlopen rejects it) and only
    // the versioned soname is loadable, while musl uses neither spelling.
    #[cfg(target_os = "macos")]
    const C_LIBRARY_CANDIDATES: &[&str] =
        &["/usr/lib/libSystem.B.dylib", "libSystem.dylib", "libc.dylib"];

    #[cfg(all(unix, not(target_os = "macos")))]
    const C_LIBRARY_CANDIDATES: &[&str] =
        &["libc.so.6", "libc.musl-x86_64.so.1", "libc.musl-aarch64.so.1", "libc.so"];

    #[cfg(windows)]
    const C_LIBRARY_CANDIDATES: &[&str] = &["msvcrt.dll", "ucrtbase.dll"];

    // Returns the key the library landed under, or PANICS with every attempt.
    // Deliberately not a skip: a test that quietly finds nothing to run is
    // indistinguishable from one that passes.
    fn open_a_c_library(nl: &mut NativeLibs) -> String {
        let mut failed = vec![];
        for spec in C_LIBRARY_CANDIDATES {
            match nl.load(spec) {
                Ok(key) => return key,
                Err(e) => failed.push(format!("  {spec}: {e}")),
            }
        }
        panic!(
            "no C library could be opened on this platform, tried:\n{}",
            failed.join("\n")
        );
    }

    #[test]
    fn a_library_opens_and_resolves_a_symbol_on_any_platform() {
        let mut nl = NativeLibs::new();
        let key = open_a_c_library(&mut nl);
        let lib = nl.open(&key).expect("failed to NativeLibs::open");

        let strlen: Symbol<unsafe extern "C" fn(*const c_char) -> usize> =
            unsafe { lib.get("strlen").expect("failed to get 'strlen'") };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), unsafe { strlen(test_str.as_ptr()) })
    }

    #[test]
    fn a_symbol_address_is_callable_on_any_platform() {
        let mut nl = NativeLibs::new();
        let key = open_a_c_library(&mut nl);
        let sym_addr = nl
            .symbol(Some(&key), "strlen")
            .expect("failed to NativeLibs::symbol");

        let strlen: extern "C" fn(*const c_char) -> usize =
            unsafe { std::mem::transmute(sym_addr as usize) };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), strlen(test_str.as_ptr()))
    }

    // The global symbol object is `dlopen(NULL)`, which searches the main
    // program and its dependencies — libc is one of those on every unix.
    #[test]
    #[cfg(unix)]
    fn the_global_symbol_object_resolves_a_libc_symbol() {
        let mut nl = NativeLibs::new();
        let sym_addr = nl
            .symbol(None, "strlen")
            .expect("failed to NativeLibs::symbol");

        let strlen: extern "C" fn(*const c_char) -> usize =
            unsafe { std::mem::transmute(sym_addr as usize) };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), strlen(test_str.as_ptr()))
    }

    // Off unix there IS no global symbol object, so the contract under test is
    // the error, and that it names the symbol the caller asked for.
    #[test]
    #[cfg(not(unix))]
    fn without_a_global_symbol_object_the_error_names_the_symbol() {
        let mut nl = NativeLibs::new();
        let err = nl.symbol(None, "strlen").unwrap_err().to_string();

        assert!(err.contains("strlen"), "{err}");
        assert!(err.contains(":lib"), "{err}");
    }

    #[test]
    fn a_bare_name_is_decorated_per_platform() {
        assert_eq!(candidates_for("m", "lib", ".so"),     ["libm.so",     "m"]);
        assert_eq!(candidates_for("m", "lib", ".dylib"),  ["libm.dylib",  "m"]);
        assert_eq!(candidates_for("m", "",    ".dll"),    ["m.dll",       "m"]);
    }

    #[test]
    fn an_already_decorated_name_is_left_alone() {
        assert_eq!(candidates_for("libm.so",    "lib", ".so"),    ["libm.so"]);
        assert_eq!(candidates_for("libm.dylib", "lib", ".dylib"), ["libm.dylib"]);
        assert_eq!(candidates_for("m.dll",      "",    ".dll"),   ["m.dll"]);
    }

    #[test]
    fn a_versioned_soname_is_never_decorated() {
        assert_eq!(candidates_for("libm.so.6", "lib", ".so"), ["libm.so.6"]);
    }

    #[test]
    fn the_public_wrapper_uses_this_targets_convention() {
        assert_eq!(candidates("m")[0], format!("{DLL_PREFIX}m{DLL_SUFFIX}"));
    }   

    #[test]
    #[cfg(unix)]
    fn a_failed_load_reports_the_os_reason() {
        let mut nl = NativeLibs::new();
        let err = nl.load("definitely_not_a_real_library").unwrap_err().to_string();

        // libloading's own Display stops at "dlopen failed"; without the
        // source() chain a missing file and a wrong-architecture dylib read
        // identically.
        assert!(err.contains("dlopen failed"), "{err}");
        assert!(
            err.to_lowercase().contains("no such file"),
            "expected the dlerror detail in:\n{err}"
        );
    }
}
