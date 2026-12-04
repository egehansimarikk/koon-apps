//! Prints the expected release tarball entries (used by `make dist-check`);
//! with `--browser`, those of the koon-browser tarball.

fn main() {
    let entries = match std::env::args().nth(1).as_deref() {
        None => koon_dist::tarball_entries(),
        Some("--browser") => koon_dist::browser_tarball_entries(),
        Some(other) => {
            eprintln!("koon-dist: unknown argument '{other}' (use --browser or nothing)");
            std::process::exit(2);
        }
    };
    for entry in entries {
        println!("{entry}");
    }
}
