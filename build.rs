fn main() {
    println!("cargo:rerun-if-changed=csrc/tl_trap.c");
    cc::Build::new().file("csrc/tl_trap.c").compile("tl_trap");
}
