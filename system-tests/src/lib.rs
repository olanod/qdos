#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kameo::prelude::*;
    use qdos_broker::{Broker, Policy, Subscribe, Publish};
    use qdos_system_api::msg::install;
    use qdos_system_api::Envelope;

    // ── Helper: sink actor that captures deliveries ──────────────

    #[derive(Actor)]
    struct Sink(tokio::sync::mpsc::UnboundedSender<Envelope>);

    impl Message<Arc<Envelope>> for Sink {
        type Reply = ();
        async fn handle(&mut self, msg: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
            let _ = self.0.send(Arc::unwrap_or_clone(msg));
        }
    }

    // ── btrfs format → probe roundtrip ──────────────────────────

    #[test]
    fn btrfs_format_probe_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.img");
        let size = 256 * 1024 * 1024u64; // 256 MB

        // Create file
        std::fs::write(&path, []).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(size)
            .unwrap();

        // Format
        btrfs::format_btrfs_image(&path, "test-label", size).expect("format");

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
        std::fs::write(&path, []).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(256 * 1024 * 1024).unwrap();

        assert!(btrfs::format_btrfs_image(&path, "has/slash", 256 * 1024 * 1024).is_err());
        assert!(btrfs::format_btrfs_image(&path, "has\0null", 256 * 1024 * 1024).is_err());
        assert!(btrfs::format_btrfs_image(&path, "..", 256 * 1024 * 1024).is_err());
        assert!(btrfs::format_btrfs_image(&path, ".", 256 * 1024 * 1024).is_err());
        assert!(btrfs::format_btrfs_image(&path, "has\\backslash", 256 * 1024 * 1024).is_err());
    }

    // ── Installer actor: ListDisks request → response ───────────

    #[tokio::test]
    async fn installer_responds_to_list_disks() {
        let broker = Broker::spawn(Broker::new());

        // Spawn installer
        let _installer = qdos_system::installer::Installer::spawn(
            qdos_system::installer::Installer::new(broker.clone()),
        );

        // Subscribe to install/* to catch the response
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));
        let _ = broker.ask(Subscribe {
            pattern: "install/*".into(),
            recipient: sink.clone().recipient(),
            policy: Policy::Reliable,
        }).await.unwrap();

        // Wait for installer to finish on_start
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Send ListDisks request
        broker.tell(Publish {
            topic: "install/request".into(),
            message: Envelope::new("install/request",
                install::Msg::Request(install::Request::ListDisks)),
        }).send().await.unwrap();

        // Wait for response
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let msg = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .expect("timeout waiting for install response")
                .expect("channel closed");

            if let qdos_system_api::Msg::Install(install::Msg::Response(
                install::Response::Disks(disks),
            )) = msg.msg
            {
                // In a test environment, /sys/block may or may not have disks.
                // The important thing is we got a Response::Disks back.
                println!("got {} disk(s)", disks.len());
                break;
            }
            // Skip non-response messages (e.g., the request echo)
        }
    }

    // ── Broker Reliable delivery ────────────────────────────────

    #[tokio::test]
    async fn broker_reliable_never_drops() {
        let broker = Broker::spawn(Broker::new());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));

        // Subscribe with Reliable policy
        let _ = broker.ask(Subscribe {
            pattern: "test/*".into(),
            recipient: sink.clone().recipient(),
            policy: Policy::Reliable,
        }).await.unwrap();

        // Flood the broker with 200 messages
        for i in 0..200u32 {
            broker.tell(Publish {
                topic: "test/flood".into(),
                message: Envelope::new("test/flood",
                    qdos_system_api::msg::system::Event::Status(
                        qdos_system_api::msg::system::Status {
                            uptime_secs: i as u64,
                            device_count: 0,
                            module_count: 0,
                        }
                    )),
            }).send().await.unwrap();
        }

        // Give drain tasks time to forward
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        // Count received — should be exactly 200 with Reliable
        let mut count = 0;
        while rx.try_recv().is_ok() {
            count += 1;
        }
        assert_eq!(count, 200, "Reliable should deliver all 200 messages");
    }

    #[tokio::test]
    async fn broker_best_effort_may_drop_under_pressure() {
        let broker = Broker::spawn(Broker::new());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Sink::spawn(Sink(tx));

        // Subscribe with BestEffort (default 64 mailbox)
        let _ = broker.ask(Subscribe {
            pattern: "test/*".into(),
            recipient: sink.clone().recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();

        // Flood faster than the sink can drain
        for i in 0..200u32 {
            let _ = broker.tell(Publish {
                topic: "test/flood".into(),
                message: Envelope::new("test/flood",
                    qdos_system_api::msg::system::Event::Status(
                        qdos_system_api::msg::system::Status {
                            uptime_secs: i as u64,
                            device_count: 0,
                            module_count: 0,
                        }
                    )),
            }).try_send();
        }

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let mut count = 0;
        while rx.try_recv().is_ok() {
            count += 1;
        }
        // BestEffort may drop some — the exact count depends on scheduling.
        // Just verify it received some but potentially not all.
        println!("BestEffort delivered {count}/200");
        assert!(count > 0, "should receive at least some messages");
        // Don't assert count < 200 — under low load, all might arrive
    }
}
