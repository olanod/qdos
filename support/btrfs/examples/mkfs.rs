//! Format a regular file as a btrfs disk image.
//! For block devices, use the system installer (calls the checked API).

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: mkfs <image-file>");
        std::process::exit(1);
    });
    let size = std::fs::metadata(&path)
        .map(|m| m.len())
        .unwrap_or(512 * 1024 * 1024);
    btrfs::format_btrfs_image(std::path::Path::new(&path), "qdos", size).unwrap();
    println!("formatted {path} ({size} bytes)");
}
