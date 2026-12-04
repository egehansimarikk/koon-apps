//! `libcef.so` and the other CEF files are installed next to the binary
//! (`/usr/lib/koon-browser/`), so the binary looks for its libraries there.

fn main() {
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    println!("cargo::rerun-if-changed=build.rs");
}
