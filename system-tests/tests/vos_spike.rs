//! P0 vos-spike, Bare mode: in-process `VosSpaceNode` lifecycle, invokes and
//! the stable `aipe::Event` surface on the space-local broker.
//!
//! Each test proves one clause of the embedding contract recorded in
//! `docs/vos-integration.md` (dedicated thread, on_tick mutation, idle-exit,
//! restart over persisted redb, shutdown grace).

use std::sync::Arc;
use std::time::Duration;

use kameo::prelude::*;
use qdos_broker::{Broker, Policy, Subscribe};
use qdos_system::vos::{BootMode, InitialAgent, VosError, VosSpaceConfig, VosSpaceNode};
use qdos_system_api::msg::{H3Cell, aipe};
use qdos_system_api::{Envelope, Msg};
use tokio::sync::mpsc;
use tokio::time::timeout;
use vos::abi::service::ServiceId;
use vos::value::{Msg as VosMsg, Value};

static MATH_PVM: &[u8] = include_bytes!("../fixtures/vos/math.pvm");

const CELL: H3Cell = H3Cell(0x8c2_a100_89ab_cdef);

/// Collects `(topic, aipe::Event)` pairs delivered via the broker.
#[derive(Actor)]
struct EventSink(mpsc::UnboundedSender<(String, aipe::Event)>);

impl Message<Arc<Envelope>> for EventSink {
    type Reply = ();
    async fn handle(&mut self, msg: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let envelope = Arc::unwrap_or_clone(msg);
        if let Msg::Aipe(aipe::Msg::Event(event)) = envelope.msg {
            let _ = self.0.send((envelope.topic, event));
        }
    }
}

type Events = mpsc::UnboundedReceiver<(String, aipe::Event)>;

async fn boot(mode: BootMode) -> (VosSpaceNode, Events, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (node, events) = boot_in(dir.path().to_path_buf(), mode).await;
    (node, events, dir)
}

async fn boot_in(data_dir: std::path::PathBuf, mode: BootMode) -> (VosSpaceNode, Events) {
    let broker = Broker::spawn(Broker::new());
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = EventSink::spawn(EventSink(tx));
    broker
        .ask(Subscribe {
            pattern: "aipe/**".into(),
            recipient: sink.recipient(),
            policy: Policy::Reliable,
        })
        .await
        .unwrap();

    let node = VosSpaceNode::boot(VosSpaceConfig::new(CELL, data_dir, broker, mode))
        .await
        .expect("boot");
    (node, rx)
}

fn math_agent(persist: bool) -> InitialAgent {
    InitialAgent { blob: MATH_PVM.to_vec(), name: Some("math".into()), persist }
}

/// Drain events until one matches `pred`; panic after 5 s.
async fn wait_for(
    events: &mut Events,
    pred: impl Fn(&str, &aipe::Event) -> bool,
) -> (String, aipe::Event) {
    timeout(Duration::from_secs(5), async {
        loop {
            let (topic, event) = events.recv().await.expect("event channel closed");
            if pred(&topic, &event) {
                return (topic, event);
            }
        }
    })
    .await
    .expect("timed out waiting for event")
}

fn created_id(events: &mut Events) -> impl Future<Output = ServiceId> + '_ {
    async {
        let (topic, event) =
            wait_for(events, |_, e| matches!(e, aipe::Event::Created(_))).await;
        assert_eq!(topic, "aipe/created");
        let aipe::Event::Created(info) = event else { unreachable!() };
        ServiceId(info.id.0)
    }
}

fn add(a: u64, b: u64) -> VosMsg {
    VosMsg::new("add").with("a", a).with("b", b)
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_register_invoke_emits_exec_done() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;

    // Boot emits Created (+ a lifecycle LogAppended on aipe/{id}/log).
    let id = created_id(&mut events).await;
    let (log_topic, _) =
        wait_for(&mut events, |_, e| matches!(e, aipe::Event::LogAppended { .. })).await;
    assert_eq!(log_topic, format!("aipe/{}/log", id.0));

    // Invoke returns the typed reply…
    let value = node.invoke(id, add(2, 3), None).await.expect("invoke");
    assert!(matches!(value, Value::U64(5)), "unexpected reply: {value:?}");

    // …and publishes ExecDone with the exact aipex topic shape.
    let (exec_topic, event) =
        wait_for(&mut events, |_, e| matches!(e, aipe::Event::ExecDone { .. })).await;
    assert_eq!(exec_topic, format!("aipe/{}/exec", id.0));
    let aipe::Event::ExecDone { aipe: eid, output, gas_used } = event else { unreachable!() };
    assert_eq!(eid.0, id.0);
    assert!(!output.is_empty());
    // P0 finding: gas does not cross the invoke seam.
    assert_eq!(gas_used, 0);

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn post_boot_register_via_on_tick() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    let _first = created_id(&mut events).await;

    // Register a second agent while the router loop runs (on_tick path).
    let second = node
        .register_agent(InitialAgent { blob: MATH_PVM.to_vec(), name: None, persist: false })
        .await
        .expect("post-boot register");
    let announced = created_id(&mut events).await;
    assert_eq!(announced.0, second.0);

    let value = node.invoke(second, add(20, 22), None).await.expect("invoke second");
    assert!(matches!(value, Value::U64(42)), "unexpected reply: {value:?}");

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_exit_is_a_state_not_a_crash() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    let id = created_id(&mut events).await;

    assert!(node.stop_agent(id).await.expect("stop"));
    let (topic, _) =
        wait_for(&mut events, |_, e| matches!(e, aipe::Event::Removed(_))).await;
    assert_eq!(topic, "aipe/removed");

    // The loop returns once every agent thread is done — an idle-exit, not a
    // shutdown. (The raw shutdown flag is unusable as the observable: our own
    // teardown flips it right after the loop returns, so the supervisor
    // captures the cause in `idle_exited` before collecting.)
    timeout(Duration::from_secs(2), async {
        while !node.has_exited() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("router loop did not idle-exit");
    assert!(node.idle_exited(), "loop return must be classified as idle-exit");

    let summaries = node.shutdown_and_collect().await.expect("collect");
    assert!(summaries.iter().all(|s| s.error.is_none() && s.panics == 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn invoke_unknown_target_maps_to_exec_error() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    let id = created_id(&mut events).await;

    let bogus = ServiceId(id.0 ^ 0x0000_7A5A);
    let err = node.invoke(bogus, add(1, 1), None).await.expect_err("must fail");
    assert!(matches!(err, VosError::TimeoutOrNoRoute(_)), "got {err:?}");

    let (topic, _) =
        wait_for(&mut events, |_, e| matches!(e, aipe::Event::ExecError { .. })).await;
    assert_eq!(topic, format!("aipe/{}/exec", bogus.0));

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn invoke_timeout_maps_to_exec_error() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    let id = created_id(&mut events).await;

    // 1 ns elapses before the reply lands → the timeout half of the
    // conflated None. The node must not be wedged afterwards.
    let err = node
        .invoke(id, add(1, 1), Some(Duration::from_nanos(1)))
        .await
        .expect_err("must time out");
    assert!(matches!(err, VosError::TimeoutOrNoRoute(_)), "got {err:?}");
    wait_for(&mut events, |_, e| matches!(e, aipe::Event::ExecError { .. })).await;

    let value = node.invoke(id, add(2, 2), None).await.expect("follow-up invoke");
    assert!(matches!(value, Value::U64(4)), "unexpected reply: {value:?}");

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_restart_reuses_redb() {
    let dir = tempfile::tempdir().unwrap();

    let (node, mut events) = boot_in(dir.path().to_path_buf(), BootMode::Bare {
        initial_agents: vec![math_agent(true)],
    })
    .await;
    let id = created_id(&mut events).await;
    node.invoke(id, add(3, 4), None).await.expect("invoke");
    node.shutdown_and_collect().await.expect("collect");

    // collect() released the redb; the persisted agent db is on disk.
    let db = dir.path().join(format!("agents/{:08x}.redb", id.0));
    assert!(db.exists(), "persisted agent redb missing at {db:?}");

    // Same dir, same node.key → same prefix, same registration order → the
    // agent re-registers over its persisted state and answers again.
    let (node, mut events) = boot_in(dir.path().to_path_buf(), BootMode::Bare {
        initial_agents: vec![math_agent(true)],
    })
    .await;
    let id2 = created_id(&mut events).await;
    assert_eq!(id2.0, id.0, "service id must be stable across restarts");
    let value = node.invoke(id2, add(5, 6), None).await.expect("invoke after restart");
    assert!(matches!(value, Value::U64(11)), "unexpected reply: {value:?}");

    node.shutdown_and_collect().await.expect("collect");
}

/// Q2 experiment (run manually: `cargo test -p qdos-system-tests --test
/// vos_spike -- --ignored`): PVM actor `log::*` output surfaces ONLY as raw
/// bytes on the process's fd 2 — the DEBUG_WRITE hostcall handler writes
/// straight to `std::io::stderr()` (vos runtime.rs:1537), bypassing the host
/// `log`/`tracing` facades, and carries no service id (just the guest-side
/// `[LEVEL target]` prefix). A push-shaped `aipe/{id}/log` needs a vos-side
/// DEBUG_WRITE sink hook carrying `svc_id`; capturing fd 2 is process-wide
/// and unattributable, hence experiment-only.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "redirects the process's stderr; run manually"]
async fn log_capture_experiment() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    let id = created_id(&mut events).await;

    // Swap fd 2 for a pipe writer around the invoke.
    let (read_end, write_end) = rustix::pipe::pipe().unwrap();
    let saved = rustix::io::dup(rustix::stdio::stderr()).unwrap();
    rustix::stdio::dup2_stderr(&write_end).unwrap();
    drop(write_end);

    let value = node.invoke(id, add(2, 3), None).await;

    // Restore stderr before asserting so failures print normally.
    rustix::stdio::dup2_stderr(&saved).unwrap();
    drop(saved);

    let mut buf = [0u8; 4096];
    let n = rustix::io::read(&read_end, &mut buf).unwrap();
    let captured = String::from_utf8_lossy(&buf[..n]);

    assert!(matches!(value, Ok(Value::U64(5))));
    assert!(
        captured.contains("[INFO math]"),
        "expected the actor's guest-formatted log line on fd 2, got: {captured:?}"
    );

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_flag_joins_within_grace() {
    let (node, mut events, _dir) = boot(BootMode::Bare {
        initial_agents: vec![math_agent(false)],
    })
    .await;
    created_id(&mut events).await;

    node.shutdown_handle().store(true, std::sync::atomic::Ordering::SeqCst);
    timeout(Duration::from_millis(500), async {
        while !node.has_exited() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("router loop did not notice the shutdown flag in time");

    node.shutdown_and_collect().await.expect("collect");
}
