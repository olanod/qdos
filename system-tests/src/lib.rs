#[cfg(test)]
mod tests {
    // ── btrfs format → probe roundtrip ──────────────────────────

    #[test]
    fn btrfs_format_probe_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.img");
        let size = 256 * 1024 * 1024u64; // 256 MB

        let file = std::fs::File::create(&path).unwrap();
        file.set_len(size).unwrap();
        btrfs::format(&file, 0, size, "test-label").expect("format");

        // Probe
        let info = btrfs::probe(&path).expect("probe").expect("should find btrfs");
        assert_eq!(info.label, "test-label");
        assert!(!info.uuid.is_empty());
        // UUID format: xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
        assert_eq!(info.uuid.len(), 36);
        assert_eq!(info.uuid.chars().filter(|c| *c == '-').count(), 4);
    }

    #[test]
    fn btrfs_probe_empty_disk_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.img");

        std::fs::write(&path, vec![0u8; 128 * 1024]).unwrap(); // 128KB of zeros
        let result = btrfs::probe(&path).expect("probe");
        assert!(result.is_none());
    }

    #[test]
    fn btrfs_format_rejects_bad_labels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.img");
        let size = 256 * 1024 * 1024;
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(size).unwrap();

        for label in ["has/slash", "has\0null", "..", ".", "has\\backslash"] {
            assert!(btrfs::format(&file, 0, size, label).is_err(), "{label:?}");
        }
    }
}
