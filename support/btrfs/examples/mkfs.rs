//! Format a whole regular file as a btrfs image labelled "qdos".

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: mkfs <image-file>");
        std::process::exit(1);
    });
    let file = std::fs::File::options().read(true).write(true).open(&path).unwrap();
    let size = file.metadata().unwrap().len();
    btrfs::format(&file, 0, size, "qdos").unwrap();
    println!("formatted {path} ({size} bytes)");
}
