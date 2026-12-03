//! Prints the expected release tarball entries (used by `make dist-check`).

fn main() {
    for entry in koon_dist::tarball_entries() {
        println!("{entry}");
    }
}
