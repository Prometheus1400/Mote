//! Linker settings needed for Lua 5.4 native modules.
//!
//! The vendored Lua interpreter is linked statically into the `mote`
//! executable. Native modules loaded with `require` resolve the Lua C API
//! from the host process, so the executable must export those symbols.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-export_dynamic");
        }
        Ok("linux" | "android" | "freebsd" | "netbsd" | "openbsd" | "dragonfly") => {
            println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic");
        }
        _ => {}
    }
}
