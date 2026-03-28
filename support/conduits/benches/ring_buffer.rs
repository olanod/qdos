use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

use conduits::buffer::{RingConsumer, RingProducer};

// Real-time audio/video frame sizes
const AUDIO_SPEECH: usize = 512 * 2; // 16kHz mono i16, 512 samples = 1024 bytes
const AUDIO_STEREO: usize = 1024 * 2 * 2; // 48kHz stereo i16, 1024 samples = 4096 bytes
const VIDEO_720P: usize = 1280 * 720 * 2; // 720p YUYV = 1,843,200 bytes
const VIDEO_1080P: usize = 1920 * 1080 * 2; // 1080p YUYV = 4,147,200 bytes

fn bench_push(c: &mut Criterion) {
    let mut group = c.benchmark_group("push");

    for (name, frame_size) in [
        ("audio_speech_1KB", AUDIO_SPEECH),
        ("audio_stereo_4KB", AUDIO_STEREO),
        ("video_720p_1.8MB", VIDEO_720P),
        ("video_1080p_4MB", VIDEO_1080P),
    ] {
        let producer = RingProducer::new(8, frame_size).unwrap();
        let data = vec![0u8; frame_size];

        group.throughput(Throughput::Bytes(frame_size as u64));
        group.bench_with_input(BenchmarkId::new("single", name), &frame_size, |b, _| {
            b.iter(|| producer.push(&data));
        });
    }

    group.finish();
}

fn bench_push_latest(c: &mut Criterion) {
    let mut group = c.benchmark_group("push_then_latest");

    for (name, frame_size) in [
        ("audio_speech_1KB", AUDIO_SPEECH),
        ("audio_stereo_4KB", AUDIO_STEREO),
        ("video_720p_1.8MB", VIDEO_720P),
        ("video_1080p_4MB", VIDEO_1080P),
    ] {
        let producer = RingProducer::new(8, frame_size).unwrap();
        let mut consumer = RingConsumer::from_fd(producer.fd(), 8, frame_size).unwrap();
        let data = vec![0u8; frame_size];

        group.throughput(Throughput::Bytes(frame_size as u64));
        group.bench_with_input(
            BenchmarkId::new("roundtrip", name),
            &frame_size,
            |b, _| {
                b.iter(|| {
                    producer.push(&data);
                    consumer.latest().unwrap();
                });
            },
        );
    }

    group.finish();
}

fn bench_fanout(c: &mut Criterion) {
    let mut group = c.benchmark_group("fanout");

    // Simulate multiple aipes consuming the same audio stream
    for n_consumers in [1, 2, 4, 8] {
        let producer = RingProducer::new(8, AUDIO_SPEECH).unwrap();
        let mut consumers: Vec<_> = (0..n_consumers)
            .map(|_| RingConsumer::from_fd(producer.fd(), 8, AUDIO_SPEECH).unwrap())
            .collect();
        let data = vec![0u8; AUDIO_SPEECH];

        group.bench_with_input(
            BenchmarkId::new("audio_speech", format!("{n_consumers}_consumers")),
            &n_consumers,
            |b, _| {
                b.iter(|| {
                    producer.push(&data);
                    for consumer in &mut consumers {
                        consumer.latest().unwrap();
                    }
                });
            },
        );
    }

    group.finish();
}

fn bench_sustained_audio(c: &mut Criterion) {
    let mut group = c.benchmark_group("sustained");

    // Simulate 1 second of 16kHz audio at 512-sample periods
    // = ~31 periods per second (16000 / 512)
    let periods_per_sec = 16000 / 512;
    let producer = RingProducer::new(8, AUDIO_SPEECH).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 8, AUDIO_SPEECH).unwrap();
    let data = vec![0u8; AUDIO_SPEECH];

    group.throughput(Throughput::Elements(periods_per_sec as u64));
    group.bench_function("audio_speech_1sec", |b| {
        b.iter(|| {
            for _ in 0..periods_per_sec {
                producer.push(&data);
                consumer.latest().unwrap();
            }
        });
    });

    // Simulate 1 second of 48kHz stereo at 1024-sample periods
    // = ~47 periods per second (48000 / 1024)
    let periods_per_sec = 48000 / 1024;
    let producer = RingProducer::new(8, AUDIO_STEREO).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 8, AUDIO_STEREO).unwrap();
    let data = vec![0u8; AUDIO_STEREO];

    group.throughput(Throughput::Elements(periods_per_sec as u64));
    group.bench_function("audio_stereo_1sec", |b| {
        b.iter(|| {
            for _ in 0..periods_per_sec {
                producer.push(&data);
                consumer.latest().unwrap();
            }
        });
    });

    // Simulate 1 second of 720p video at 30fps
    let producer = RingProducer::new(4, VIDEO_720P).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, VIDEO_720P).unwrap();
    let data = vec![0u8; VIDEO_720P];

    group.throughput(Throughput::Elements(30));
    group.bench_function("video_720p_1sec", |b| {
        b.iter(|| {
            for _ in 0..30 {
                producer.push(&data);
                consumer.latest().unwrap();
            }
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_push,
    bench_push_latest,
    bench_fanout,
    bench_sustained_audio,
);
criterion_main!(benches);
