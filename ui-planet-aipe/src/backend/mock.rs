//! Shared mock backend configuration.
//!
//! Provides a pre-configured [`MockTransport`] with realistic demo data,
//! usable both from integration tests and from the live app (via the
//! `mock-backend` cargo feature).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use qdos_system_api::mock::MockTransport;
use qdos_system_api::msg::aipe;
use qdos_system_api::msg::space::{self, SpaceInfo, SpaceKind};
use qdos_system_api::msg::{Envelope, Msg, ServerMsg};
use qdos_system_api::{AipeId, H3Cell};

use super::Backend;

/// Counter for generating unique aipe IDs across create requests.
static NEXT_AIPE_ID: AtomicU32 = AtomicU32::new(100);
/// Counter for cycling through space colors.
static NEXT_SPACE_COLOR: AtomicU32 = AtomicU32::new(0);

/// Muted, warm palette for demo space tints — subtle enough to let the
/// cardboard grain show through while giving each space its own feel.
const SPACE_COLORS: &[&str] = &[
    "#E8D5C0", // warm sand
    "#C9D4C5", // sage mist
    "#D4C5D9", // lavender haze
    "#C5D4E0", // sky wash
    "#E0D4C0", // wheat
    "#D9C5C5", // dusty rose
    "#C5D9D4", // seafoam
    "#E0D9C5", // parchment
];

/// Well-known cell used by the demo Home space.
pub const HOME_CELL: H3Cell = H3Cell(0x8c2830828d4d3ff);
/// Region cell that contains [`HOME_CELL`].
pub const HOME_REGION: H3Cell = H3Cell(0x872830828ffffff);

/// Build a [`MockTransport`] that responds to all standard CRUD operations
/// with realistic demo data.
///
/// The transport handles:
/// - `space.list` — one Home space at [`HOME_CELL`]
/// - `space.create` — echoes back the request as a SpaceInfo
/// - `aipe.list` — one idle aipe "archie" with web-search skill
/// - `aipe.create` — echoes back the request as an AipeInfo (id=42)
/// - `aipe.log` — one "aipe started" log entry
/// - `aipe.exec` — returns Queued
/// - `aipe.skill.list` — one installed skill (web-search 0.1.0)
/// - `aipe.task.list` — empty task list
pub fn mock_transport() -> MockTransport {
    let space_cell = HOME_CELL;
    let region_cell = HOME_REGION;

    MockTransport::builder()
        .on_publish(move |envelope| match &envelope.msg {
            // ── Spaces ───────────────────────────────────────────────────
            Msg::Space(space::Msg::Request(space::Request::List(_))) => {
                let color = next_space_color();
                Some(ServerMsg::Delivery(Envelope::new(
                    "space.list",
                    Msg::Space(space::Msg::Response(space::Response::Listed(vec![
                        SpaceInfo {
                            cell: space_cell,
                            region: region_cell,
                            parent: None,
                            kind: SpaceKind::Home,
                            layers: BTreeMap::new(),
                            meta: BTreeMap::from([("ui.space.color".into(), color)]),
                        },
                    ]))),
                )))
            }
            Msg::Space(space::Msg::Request(space::Request::Create(req))) => {
                let color = next_space_color();
                Some(ServerMsg::Delivery(Envelope::new(
                    "space.create",
                    Msg::Space(space::Msg::Response(space::Response::Info(SpaceInfo {
                        cell: req.cell,
                        region: req.region,
                        parent: req.parent,
                        kind: req.kind.clone(),
                        layers: BTreeMap::new(),
                        meta: BTreeMap::from([("ui.space.color".into(), color)]),
                    }))),
                )))
            }

            // ── Aipes ────────────────────────────────────────────────────
            Msg::Aipe(aipe::Msg::Request(aipe::Request::List(_))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.list",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Listed(vec![
                        aipe::AipeInfo {
                            id: AipeId(1),
                            username: "archie".into(),
                            bio: "research assistant".into(),
                            space: space_cell,
                            cell: None,
                            status: aipe::AipeStatus::Idle,
                            skills: vec!["web-search".into()],
                            spawned_by: None,
                            spawned: vec![],
                            meta: BTreeMap::new(),
                        },
                    ]))),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Create(req))) => {
                let new_id = NEXT_AIPE_ID.fetch_add(1, Ordering::Relaxed);
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.create",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(aipe::AipeInfo {
                        id: AipeId(new_id),
                        username: req.username.clone(),
                        bio: req.bio.clone(),
                        space: req.space,
                        cell: req.cell,
                        status: aipe::AipeStatus::Idle,
                        skills: req.skills.clone(),
                        spawned_by: req.spawned_by,
                        spawned: vec![],
                        meta: BTreeMap::new(),
                    }))),
                )))
            }

            // ── Aipe operations ──────────────────────────────────────────
            Msg::Aipe(aipe::Msg::Request(aipe::Request::ReadLog { .. })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.log",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Log(vec![
                        aipe::LogEntry {
                            seq: 1,
                            timestamp: 0,
                            source: "sys".into(),
                            content: "aipe started".into(),
                        },
                    ]))),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Exec { .. })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.exec",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Queued)),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::ListSkills(_))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.skill.list",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Skills(vec![
                        aipe::InstalledSkill {
                            name: "web-search".into(),
                            version: "0.1.0".into(),
                        },
                    ]))),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::ListTasks(_))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.task.list",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Tasks(vec![]))),
                )))
            }

            // ── Delete operations ────────────────────────────────────────
            Msg::Space(space::Msg::Request(space::Request::Delete(_))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "space.delete",
                    Msg::Space(space::Msg::Response(space::Response::Deleted)),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Delete(_))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.delete",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Deleted)),
                )))
            }

            // ── Skill install/uninstall ──────────────────────────────────
            Msg::Aipe(aipe::Msg::Request(aipe::Request::InstallSkill { aipe: id, skill })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.skill.install",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(aipe::AipeInfo {
                        id: *id,
                        username: "archie".into(),
                        bio: "research assistant".into(),
                        space: space_cell,
                        cell: None,
                        status: aipe::AipeStatus::Idle,
                        skills: vec![skill.clone()],
                        spawned_by: None,
                        spawned: vec![],
                        meta: BTreeMap::new(),
                    }))),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::UninstallSkill { aipe: id, .. })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.skill.uninstall",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(aipe::AipeInfo {
                        id: *id,
                        username: "archie".into(),
                        bio: "research assistant".into(),
                        space: space_cell,
                        cell: None,
                        status: aipe::AipeStatus::Idle,
                        skills: vec![],
                        spawned_by: None,
                        spawned: vec![],
                        meta: BTreeMap::new(),
                    }))),
                )))
            }

            // ── Metadata ─────────────────────────────────────────────────
            Msg::Aipe(aipe::Msg::Request(aipe::Request::SetMeta {
                aipe: id,
                key,
                value,
            })) => {
                let mut meta = BTreeMap::new();
                meta.insert(key.clone(), value.clone());
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.meta.set",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::MetaUpdated(
                        aipe::AipeInfo {
                            id: *id,
                            username: "archie".into(),
                            bio: "research assistant".into(),
                            space: space_cell,
                            cell: None,
                            status: aipe::AipeStatus::Idle,
                            skills: vec![],
                            spawned_by: None,
                            spawned: vec![],
                            meta,
                        },
                    ))),
                )))
            }
            Msg::Aipe(aipe::Msg::Request(aipe::Request::DeleteMeta { aipe: id, .. })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.meta.delete",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::MetaUpdated(
                        aipe::AipeInfo {
                            id: *id,
                            username: "archie".into(),
                            bio: "research assistant".into(),
                            space: space_cell,
                            cell: None,
                            status: aipe::AipeStatus::Idle,
                            skills: vec![],
                            spawned_by: None,
                            spawned: vec![],
                            meta: BTreeMap::new(),
                        },
                    ))),
                )))
            }

            // ── Task assignment ──────────────────────────────────────────
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Assign { aipe: _id, task })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.task.assign",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::TaskInfo(aipe::Task {
                        id: 1,
                        goal: task.goal.clone(),
                        assigned_by: task.assigned_by,
                        status: aipe::TaskStatus::Pending,
                    }))),
                )))
            }

            _ => None,
        })
        .build()
}

/// Pick the next color from the palette, cycling round-robin.
fn next_space_color() -> String {
    let idx = NEXT_SPACE_COLOR.fetch_add(1, Ordering::Relaxed) as usize % SPACE_COLORS.len();
    SPACE_COLORS[idx].to_string()
}

/// Build a [`Backend`] backed by [`mock_transport()`].
pub fn mock_backend() -> Backend {
    Backend::spawn(mock_transport())
}
