fn main() {
    // eyra supplies the program startup (`_start`).
    println!("cargo:rustc-link-arg=-nostartfiles");
}
