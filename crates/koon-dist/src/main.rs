//! Prints the expected release tarball entries (used by `make dist-check`).

fn main() {
    if let Some(other) = std::env::args().nth(1) {
        eprintln!("koon-dist: unexpected argument '{other}'");
        std::process::exit(2);
    }
    for entry in koon_dist::tarball_entries() {
        println!("{entry}");
    }
}
