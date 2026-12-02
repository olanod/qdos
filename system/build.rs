fn main() {
    // eyra supplies the program startup (`_start`), so every target of this
    // package linked with eyra must skip the C runtime's start files; without
    // eyra they must be kept.
    if std::env::var_os("CARGO_FEATURE_EYRA").is_some() {
        println!("cargo:rustc-link-arg=-nostartfiles");
    }
}
