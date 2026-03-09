use qdos_system_api::mock::MockTransport;
use qdos_system_api::msg::{Envelope, Msg, ServerMsg};
use qdos_system_api::{DeviceApi, SystemApi, Transport, device, system};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    // Build once — auto-acks subscribes, events are reusable.
    let mut client = MockTransport::builder()
        .event(
            "device.added",
            device::Event::Added(device::Info {
                path: "/dev/sda".into(),
                modalias: Some("scsi:t-0x00".into()),
            }),
        )
        .event(
            "device.removed",
            device::Event::Removed(device::Info {
                path: "/dev/sdb".into(),
                modalias: None,
            }),
        )
        .on_publish(|envelope| {
            Some(ServerMsg::Delivery(Envelope::new(
                format!("echo.{}", envelope.topic),
                envelope.msg.clone(),
            )))
        })
        // Emit a sensor reading every 2 recv calls.
        .on_interval(2, |ctx| {
            // Only emit if the client subscribed to device events.
            if !ctx.subscriptions.iter().any(|s| s.starts_with("device")) {
                return None;
            }
            Some(Envelope::new(
                "device.changed",
                device::Event::Changed(device::Info {
                    path: format!("/dev/sensor{}", ctx.tick),
                    modalias: None,
                }),
            ))
        })
        .build();

    // --- Test 1: subscribe + drain device events ---
    println!("=== Test 1: Device events ===");
    client.subscribe_devices().await?;
    while let Some((topic, event)) = client.recv_device_event().await? {
        println!("  [{topic}] {event:?}");
    }

    // --- Test 2: reset + replay the same events ---
    println!("\n=== Test 2: Replay after reset ===");
    client.reset();
    while let Some((topic, event)) = client.recv_device_event().await? {
        println!("  [{topic}] {event:?}");
    }

    // --- Test 3: push a runtime event ---
    println!("\n=== Test 3: Runtime push ===");
    client.subscribe_system().await?;
    client.push("system.ready", system::Event::Ready);
    if let Some((topic, event)) = client.recv_system_event().await? {
        println!("  [{topic}] {event:?}");
    }

    // --- Test 4: publish handler fires on every publish ---
    println!("\n=== Test 4: Publish echo handler ===");
    client
        .publish("system.status", Msg::System(system::Event::Ready))
        .await?;
    if let Some(envelope) = client.recv().await? {
        println!("  [{topic}] {msg:?}", topic = envelope.topic, msg = envelope.msg);
    }

    // Publish again — handler is still alive.
    client
        .publish("device.ping", Msg::System(system::Event::Ready))
        .await?;
    if let Some(envelope) = client.recv().await? {
        println!("  [{topic}] {msg:?}", topic = envelope.topic, msg = envelope.msg);
    }

    // --- Test 5: interval events ---
    println!("\n=== Test 5: Interval sensor readings ===");
    // The interval fires every 2 recv calls.
    // recv calls so far: several from above. Let's do a fresh batch.
    for _ in 0..6 {
        if let Some(envelope) = client.recv().await? {
            println!("  [{topic}] {msg:?}", topic = envelope.topic, msg = envelope.msg);
        } else {
            println!("  (none)");
        }
    }

    // --- Test 6: subscriptions tracked ---
    println!("\n=== Subscriptions ===");
    for pattern in &client.subscriptions {
        println!("  {pattern}");
    }

    // --- Test 7: sent log ---
    println!("\n=== Sent log ({} messages) ===", client.sent.len());
    for msg in &client.sent {
        println!("  -> {msg:?}");
    }

    println!("\nDone.");
    Ok(())
}
