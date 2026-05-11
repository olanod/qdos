use conduits::stream::ring::{RingConsumer, RingProducer};

#[test]
fn single_push_and_read() {
    let producer = RingProducer::new(4, 64).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, 64).unwrap();

    assert!(consumer.latest().is_none(), "empty ring has no frames");

    let frame = [42u8; 64];
    let seq = producer.push(&frame);
    assert_eq!(seq, 1);

    let (data, read_seq) = consumer.latest().unwrap();
    assert_eq!(read_seq, 1);
    assert_eq!(&data[..64], &frame);
}

#[test]
fn multiple_pushes_consumer_sees_latest() {
    let producer = RingProducer::new(4, 16).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, 16).unwrap();

    // Push 3 frames, consumer reads none in between
    for i in 0u8..3 {
        producer.push(&[i; 16]);
    }

    // Consumer gets the latest (frame 2), skipping 0 and 1
    let (data, seq) = consumer.latest().unwrap();
    assert_eq!(seq, 3);
    assert_eq!(data[0], 2);

    // No new frame available
    assert!(consumer.latest().is_none());
}

#[test]
fn dropped_frames_tracked() {
    let producer = RingProducer::new(4, 8).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, 8).unwrap();

    // Push 5 frames without reading
    for i in 0u8..5 {
        producer.push(&[i; 8]);
    }

    assert_eq!(consumer.dropped(), 4); // 5 written, 0 read, expecting next=1 → 4 dropped

    // Read catches up to latest
    let (data, _) = consumer.latest().unwrap();
    assert_eq!(data[0], 4); // last frame written
    assert_eq!(consumer.dropped(), 0);
}

#[test]
fn wraps_around_capacity() {
    let producer = RingProducer::new(2, 8).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 2, 8).unwrap();

    // Fill past capacity (2 slots, 5 writes)
    for i in 0u8..5 {
        producer.push(&[i; 8]);
    }

    // Consumer still gets the latest frame
    let (data, seq) = consumer.latest().unwrap();
    assert_eq!(seq, 5);
    assert_eq!(data[0], 4);
}

#[test]
fn multiple_consumers_independent() {
    let producer = RingProducer::new(4, 8).unwrap();
    let mut consumer_a = RingConsumer::from_fd(producer.fd(), 4, 8).unwrap();
    let mut consumer_b = RingConsumer::from_fd(producer.fd(), 4, 8).unwrap();

    producer.push(&[10; 8]);

    // Both see the same frame independently
    let (a, _) = consumer_a.latest().unwrap();
    let (b, _) = consumer_b.latest().unwrap();
    assert_eq!(a[0], 10);
    assert_eq!(b[0], 10);

    // Push another, only consumer_a reads
    producer.push(&[20; 8]);
    let (a, seq_a) = consumer_a.latest().unwrap();
    assert_eq!(a[0], 20);
    assert_eq!(seq_a, 2);

    // consumer_b still sees new frame (it skipped nothing since it last read seq=1)
    let (b, seq_b) = consumer_b.latest().unwrap();
    assert_eq!(b[0], 20);
    assert_eq!(seq_b, 2);
}

#[test]
fn sequence_numbers_monotonic() {
    let producer = RingProducer::new(4, 8).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, 8).unwrap();

    let mut last_seq = 0;
    for _ in 0..20 {
        let seq = producer.push(&[0; 8]);
        assert!(seq > last_seq);

        let (_, read_seq) = consumer.latest().unwrap();
        assert_eq!(read_seq, seq);
        last_seq = seq;
    }
}

#[test]
#[should_panic(expected = "frame too large")]
fn push_oversized_panics() {
    let producer = RingProducer::new(4, 8).unwrap();
    producer.push(&[0; 16]); // 16 > frame_size of 8
}

#[test]
fn capacity_below_two_rejected() {
    assert!(RingProducer::new(0, 8).is_err());
    assert!(RingProducer::new(1, 8).is_err());
    assert!(RingProducer::new(2, 8).is_ok());
}

#[test]
fn consumer_rejects_dim_mismatch() {
    let producer = RingProducer::new(4, 64).unwrap();
    // Wrong capacity
    assert!(RingConsumer::from_fd(producer.fd(), 8, 64).is_err());
    // Wrong frame_size
    assert!(RingConsumer::from_fd(producer.fd(), 4, 32).is_err());
    // Correct dims still work
    assert!(RingConsumer::from_fd(producer.fd(), 4, 64).is_ok());
}

#[test]
fn undersized_push_ok() {
    let producer = RingProducer::new(4, 64).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, 64).unwrap();

    // Push fewer bytes than frame_size — valid, rest of slot is uninitialized
    producer.push(&[7u8; 4]);
    let (data, _) = consumer.latest().unwrap();
    assert_eq!(&data[..4], &[7; 4]);
}
