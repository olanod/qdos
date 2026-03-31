//! Integration tests for the backend channel: listing and creating
//! spaces/aipes via the mock transport.

mod harness;

use std::collections::BTreeMap;

use bevy::prelude::*;

use planet_aipe::backend::{Backend, Cmd};

use qdos_system_api::mock::MockTransport;
use qdos_system_api::msg::aipe::{self, AipeInfo, AipeStatus, CreateAipe};
use qdos_system_api::msg::space::{self, CreateSpace, SpaceInfo, SpaceKind};
use qdos_system_api::msg::{Envelope, Msg, ServerMsg};
use qdos_system_api::{AipeId, H3Cell};

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Synchronous helper: send a command and wait for the response event.
fn send_and_poll(backend: &Backend, cmd: Cmd) -> Vec<planet_aipe::backend::Evt> {
    backend.send(cmd);
    // Mock transport responds instantly on its thread; give it a moment.
    std::thread::sleep(std::time::Duration::from_millis(10));
    backend.poll()
}

// ── Space listing ───────────────────────────────────────────────────────────

#[test]
fn list_spaces_returns_configured_spaces() {
    let backend = harness::mock_backend();

    let events = send_and_poll(&backend, Cmd::ListSpaces);

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::Spaces(spaces) => {
            assert_eq!(spaces.len(), 1);
            assert_eq!(spaces[0].cell, H3Cell(0x8c2830828d4d3ff));
            assert!(matches!(spaces[0].kind, SpaceKind::Home));
        }
        other => panic!("expected Evt::Spaces, got {:?}", other),
    }
}

// ── Aipe listing ────────────────────────────────────────────────────────────

#[test]
fn list_aipes_returns_configured_aipes() {
    let backend = harness::mock_backend();

    let events = send_and_poll(
        &backend,
        Cmd::ListAipes {
            space: H3Cell(0x8c2830828d4d3ff),
        },
    );

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::Aipes(aipes) => {
            assert_eq!(aipes.len(), 1);
            assert_eq!(aipes[0].username, "archie");
            assert_eq!(aipes[0].id, AipeId(1));
            assert_eq!(aipes[0].status, AipeStatus::Idle);
            assert_eq!(aipes[0].skills, vec!["web-search".to_string()]);
        }
        other => panic!("expected Evt::Aipes, got {:?}", other),
    }
}

// ── Read log ────────────────────────────────────────────────────────────────

#[test]
fn read_log_returns_entries() {
    let backend = harness::mock_backend();

    let events = send_and_poll(
        &backend,
        Cmd::ReadLog {
            aipe: AipeId(1),
            after: None,
        },
    );

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::Log(entries) => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].source, "sys");
            assert_eq!(entries[0].content, "aipe started");
            assert_eq!(entries[0].seq, 1);
        }
        other => panic!("expected Evt::Log, got {:?}", other),
    }
}

// ── Exec ────────────────────────────────────────────────────────────────────

#[test]
fn exec_returns_queued() {
    let backend = harness::mock_backend();

    let events = send_and_poll(
        &backend,
        Cmd::Exec {
            aipe: AipeId(1),
            script: "echo hello".into(),
        },
    );

    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], planet_aipe::backend::Evt::Queued));
}

// ── List skills ─────────────────────────────────────────────────────────────

#[test]
fn list_skills_returns_installed() {
    let backend = harness::mock_backend();

    let events = send_and_poll(&backend, Cmd::ListSkills(AipeId(1)));

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::Skills(skills) => {
            assert_eq!(skills.len(), 1);
            assert_eq!(skills[0].name, "web-search");
            assert_eq!(skills[0].version, "0.1.0");
        }
        other => panic!("expected Evt::Skills, got {:?}", other),
    }
}

// ── List tasks ──────────────────────────────────────────────────────────────

#[test]
fn list_tasks_returns_empty() {
    let backend = harness::mock_backend();

    let events = send_and_poll(&backend, Cmd::ListTasks(AipeId(1)));

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::Tasks(tasks) => {
            assert!(tasks.is_empty());
        }
        other => panic!("expected Evt::Tasks, got {:?}", other),
    }
}

// ── Space creation ──────────────────────────────────────────────────────────

#[test]
fn create_space_via_backend() {
    let new_cell = H3Cell(0x8c2830829abcdef);
    let region_cell = H3Cell(0x872830828ffffff);

    // Configure mock to respond to create requests.
    let transport = MockTransport::builder()
        .on_publish(move |envelope| match &envelope.msg {
            Msg::Space(space::Msg::Request(space::Request::Create(req))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "space/request",
                    Msg::Space(space::Msg::Response(space::Response::Info(SpaceInfo {
                        cell: req.cell,
                        region: req.region,
                        parent: req.parent,
                        kind: req.kind.clone(),
                        layers: BTreeMap::new(),
                        meta: BTreeMap::new(),
                    }))),
                )))
            }
            _ => None,
        })
        .build();

    let backend = Backend::spawn(transport);

    let events = send_and_poll(
        &backend,
        Cmd::CreateSpace(CreateSpace {
            cell: new_cell,
            region: region_cell,
            parent: None,
            kind: SpaceKind::Workshop,
        }),
    );

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::SpaceCreated(info) => {
            assert_eq!(info.cell, new_cell);
            assert_eq!(info.region, region_cell);
            assert!(matches!(info.kind, SpaceKind::Workshop));
        }
        other => panic!("expected Evt::SpaceCreated, got {:?}", other),
    }
}

// ── Aipe creation ───────────────────────────────────────────────────────────

#[test]
fn create_aipe_via_backend() {
    let space_cell = H3Cell(0x8c2830828d4d3ff);

    let transport = MockTransport::builder()
        .on_publish(move |envelope| match &envelope.msg {
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Create(req))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe/request",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(AipeInfo {
                        id: AipeId(42),
                        username: req.username.clone(),
                        bio: req.bio.clone(),
                        space: req.space,
                        cell: req.cell,
                        status: AipeStatus::Idle,
                        skills: req.skills.clone(),
                        spawned_by: req.spawned_by,
                        spawned: vec![],
                        meta: BTreeMap::new(),
                    }))),
                )))
            }
            _ => None,
        })
        .build();

    let backend = Backend::spawn(transport);

    let events = send_and_poll(
        &backend,
        Cmd::CreateAipe(CreateAipe {
            username: "nova".into(),
            bio: "data analyst".into(),
            space: space_cell,
            cell: None,
            skills: vec!["code-exec".into(), "web-search".into()],
            spawned_by: None,
        }),
    );

    assert_eq!(events.len(), 1);
    match &events[0] {
        planet_aipe::backend::Evt::AipeCreated(info) => {
            assert_eq!(info.id, AipeId(42));
            assert_eq!(info.username, "nova");
            assert_eq!(info.bio, "data analyst");
            assert_eq!(info.space, space_cell);
            assert_eq!(info.skills, vec!["code-exec", "web-search"]);
        }
        other => panic!("expected Evt::AipeCreated, got {:?}", other),
    }
}

// ── Backend events flow into Bevy messages ──────────────────────────────────

#[test]
fn backend_events_become_bevy_messages() {
    let mut app = harness::TestApp::new(harness::mock_backend());
    app.tick();

    // Send a ListSpaces command through the backend.
    app.res::<Backend>().send(Cmd::ListSpaces);

    // Give the mock thread time to respond.
    std::thread::sleep(std::time::Duration::from_millis(10));

    // Tick to let process_backend_events drain the channel and write messages.
    app.tick();

    // The SpaceDataReady message should have been written.
    // We can verify by checking if message readers would see it.
    // Since we can't easily read messages from outside a system, we verify
    // the backend poll is empty (all events were consumed).
    let remaining = app.res::<Backend>().poll();
    assert!(remaining.is_empty(), "backend should be drained after tick");
}

// ── Error handling ──────────────────────────────────────────────────────────

#[test]
fn unknown_command_returns_error_or_empty() {
    // Build a transport with no handlers — all commands get no response.
    let transport = MockTransport::builder().build();
    let backend = Backend::spawn(transport);

    let events = send_and_poll(&backend, Cmd::ListSpaces);

    // With no handler, the mock returns None from recv, which the API
    // treats as "no response" error.
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], planet_aipe::backend::Evt::Error(_)));
}
