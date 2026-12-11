//! Compiles the windows. `@koon` is the shared Material You 3 library.

fn main() {
    let koon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/koon-m3/ui");
    let config = slint_build::CompilerConfiguration::new()
        .with_library_paths([("koon".to_owned(), koon)].into())
        .with_style("fluent".into())
        // Tests find elements by their accessible labels.
        .with_debug_info(std::env::var("PROFILE").is_ok_and(|p| p == "debug"));
    slint_build::compile_with_config("ui/main.slint", config).expect("the Slint UI compiles");
}
