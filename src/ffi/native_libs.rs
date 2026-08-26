use std::{collections::HashMap, ffi::c_void};
use anyhow::{Result, anyhow, bail};
use libloading::{Library, Symbol};
use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};


pub struct NativeLibs {
    libs: HashMap<String, libloading::Library>,
    global_symbol_object: Option<Library>,  // RTLD_DEFAULT handle for dlsym for searching the main executable and libs loaded with RTLD_GLOBAL
}

impl NativeLibs {
    pub fn new() -> Self {
        NativeLibs { 
            libs: HashMap::new(), 
            global_symbol_object: NativeLibs::global_symbol_object() }
    }

    #[cfg(unix)]
    fn global_symbol_object() -> Option<Library> {
        Some(Library::from(libloading::os::unix::Library::this()))
    }

    #[cfg(not(unix))]
    fn global_scope() -> Option<Library> {
        None
    }

    pub fn open(&mut self, spec: &str) -> Result<&Library> {
        let key = self.load(spec)?;
        Ok(&self.libs[&key])
    }

    pub fn load(&mut self, spec: &str) -> Result<String> {
        if spec.is_empty() {
            bail!("empty native library name")
        }
        let mut failed_attempts = vec![];

        for c in candidates(spec) {
            if self.libs.contains_key(&c) {
                return Ok(c)
            }

            match unsafe {Library::new(spec) } {
                Ok(lib) => { 
                    self.libs.insert(c.clone(), lib); 
                    return Ok(c);
                },
                Err(e) => {failed_attempts.push(format!(" {c}: {e}")); }
            }

            
        }

        bail!("failed to load native library: {spec} not found, attempts:\n{}",
             failed_attempts.join("\n") )
    }

    pub fn symbol(&mut self, lib: Option<&str>, sym: &str) -> Result<u64> {
        let lib = match lib {
            Some(lib) => self.open(lib)?,
            None => self.global_symbol_object
                .as_ref()
                .ok_or_else(||  
                    anyhow!("This platform has no global symbol object, please provide :lib given for symbol: '{sym}'."))?
        };
        let sym_addr: Symbol<*mut c_void> = unsafe { lib.get(sym)? };
        let sym_addr = unsafe { 
            sym_addr.try_as_raw_ptr()
                .ok_or_else(|| 
                    anyhow!("no raw address found for symbol '{}'", sym))?
        }; 
       
        Ok(sym_addr as u64)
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
    use std::ffi::CString;

    use libloading::Symbol;

    use crate::ffi::native_libs::NativeLibs;

    #[test]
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
    fn test_global_symbol_object() {
        let mut nl = NativeLibs::new();
        let sym_addr = nl.symbol(None, "strlen")
            .expect("failed to NativeLibs::open");


        let strlen: extern "C" fn(*const i8) -> usize = unsafe { 
                std::mem::transmute(sym_addr as usize) };

        let test_str = CString::new("hello world").unwrap();

        assert_eq!("hello world".len(), strlen(test_str.as_ptr()) )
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
}