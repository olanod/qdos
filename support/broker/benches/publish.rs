use criterion::{Criterion, criterion_group, criterion_main, black_box};
use kameo::prelude::*;
use qdos_broker::{Broker, Policy, Publish, Subscribe};
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Msg(String);

#[derive(Actor)]
struct NullSink;

impl Message<Arc<Msg>> for NullSink {
    type Reply = ();
    async fn handle(&mut self, _msg: Arc<Msg>, _ctx: &mut Context<Self, Self::Reply>) {}
}

fn bench_publish_exact(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let (broker, _sinks) = rt.block_on(async {
        let broker = Broker::<Msg>::spawn(Broker::new());
        let mut sinks = Vec::new();
        for _ in 0..5 {
            let s = NullSink::spawn(NullSink);
            broker.ask(Subscribe {
                pattern: "bench/topic".into(),
                recipient: s.clone().recipient(),
                policy: Policy::BestEffort,
            }).await.unwrap();
            sinks.push(s);
        }
        (broker, sinks)
    });

    c.bench_function("publish_exact_5_subs", |b| {
        b.to_async(&rt).iter(|| async {
            broker.tell(Publish {
                topic: black_box("bench/topic".into()),
                message: Msg("hello".into()),
            }).await.unwrap();
        });
    });
}

fn bench_publish_glob(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let (broker, _sinks) = rt.block_on(async {
        let broker = Broker::<Msg>::spawn(Broker::new());
        let mut sinks = Vec::new();
        for _ in 0..5 {
            let s = NullSink::spawn(NullSink);
            broker.ask(Subscribe {
                pattern: "bench/*".into(),
                recipient: s.clone().recipient(),
                policy: Policy::BestEffort,
            }).await.unwrap();
            sinks.push(s);
        }
        (broker, sinks)
    });

    c.bench_function("publish_glob_5_subs", |b| {
        b.to_async(&rt).iter(|| async {
            broker.tell(Publish {
                topic: black_box("bench/topic".into()),
                message: Msg("hello".into()),
            }).await.unwrap();
        });
    });
}

fn bench_publish_no_match(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let broker = rt.block_on(async {
        let broker = Broker::<Msg>::spawn(Broker::new());
        let s = NullSink::spawn(NullSink);
        broker.ask(Subscribe {
            pattern: "other/*".into(),
            recipient: s.recipient(),
            policy: Policy::BestEffort,
        }).await.unwrap();
        broker
    });

    c.bench_function("publish_no_match", |b| {
        b.to_async(&rt).iter(|| async {
            broker.tell(Publish {
                topic: black_box("bench/topic".into()),
                message: Msg("hello".into()),
            }).await.unwrap();
        });
    });
}

fn bench_publish_fanout(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let (broker, _sinks) = rt.block_on(async {
        let broker = Broker::<Msg>::spawn(Broker::new());
        let mut sinks = Vec::new();
        for _ in 0..50 {
            let s = NullSink::spawn(NullSink);
            broker.ask(Subscribe {
                pattern: "bench/topic".into(),
                recipient: s.clone().recipient(),
                policy: Policy::BestEffort,
            }).await.unwrap();
            sinks.push(s);
        }
        (broker, sinks)
    });

    c.bench_function("publish_exact_50_subs", |b| {
        b.to_async(&rt).iter(|| async {
            broker.tell(Publish {
                topic: black_box("bench/topic".into()),
                message: Msg("hello".into()),
            }).await.unwrap();
        });
    });
}

criterion_group!(
    benches,
    bench_publish_exact,
    bench_publish_glob,
    bench_publish_no_match,
    bench_publish_fanout,
);
criterion_main!(benches);
