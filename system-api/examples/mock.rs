use std::collections::BTreeMap;

use tokio_stream::StreamExt;

use qdos_system_api::mock::MockTransport;
use qdos_system_api::msg::aipe::{self, AipeInfo, AipeStatus};
use qdos_system_api::msg::machine::{self, MachineInfo, MachineStatus};
use qdos_system_api::msg::region::{self, RegionInfo};
use qdos_system_api::msg::space::{self, SpaceInfo, SpaceKind};
use qdos_system_api::msg::{Envelope, Msg, ServerMsg};
use qdos_system_api::{
    AipeApi, AipeId, DeviceApi, H3Cell, MachineApi, RegionApi, SpaceApi, device,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let region_cell = H3Cell(0x872830828ffffff);
    let space_cell = H3Cell(0x8c2830828d4d3ff);
    let archie_id = AipeId(1);

    let mut client = MockTransport::builder()
        // Device events in the reusable sequence.
        .event(
            "device.added",
            device::Event::Added(device::Info {
                path:
                    "/sys/devices/pci0000:00/0000:00:1f.2/ata1/host0/target0:0:0/0:0:0:0/block/sda"
                        .into(),
                modalias: Some("scsi:t-0x00".into()),
                subsystem: Some("block".into()),
                devname: Some("sda".into()),
            }),
        )
        .event(
            "device.changed",
            device::Event::Changed(device::Info {
                path: "/sys/devices/platform/sensor0".into(),
                modalias: None,
                subsystem: Some("platform".into()),
                devname: None,
            }),
        )
        // CRUD responder.
        .on_publish(move |envelope| match &envelope.msg {
            Msg::Region(region::Msg::Request(region::Request::Create(req))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "region.create",
                    Msg::Region(region::Msg::Response(region::Response::Info(RegionInfo {
                        cell: req.cell,
                        parent: req.parent,
                        public_spaces: vec![space_cell],
                    }))),
                )))
            }
            Msg::Space(space::Msg::Request(space::Request::Create(req))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "space.create",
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
            Msg::Aipe(aipe::Msg::Request(aipe::Request::Create(req))) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "aipe.create",
                    Msg::Aipe(aipe::Msg::Response(aipe::Response::Info(AipeInfo {
                        id: archie_id,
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
            Msg::Machine(machine::Msg::Request(machine::Request::Allocate { aipe, .. })) => {
                Some(ServerMsg::Delivery(Envelope::new(
                    "machine.allocate",
                    Msg::Machine(machine::Msg::Response(machine::Response::Info(
                        MachineInfo {
                            aipe: *aipe,
                            status: MachineStatus::Running,
                            terminal: false,
                        },
                    ))),
                )))
            }
            _ => None,
        })
        .build();

    // --- Region CRUD ---
    println!("=== Create region ===");
    let info = client
        .create_region(region::CreateRegion {
            cell: region_cell,
            parent: None,
        })
        .await?;
    println!(
        "  created: cell={:x}, public_spaces={}",
        info.cell.0,
        info.public_spaces.len()
    );

    // --- Space CRUD ---
    println!("\n=== Create space ===");
    let space = client
        .create_space(space::CreateSpace {
            cell: space_cell,
            region: region_cell,
            parent: None,
            kind: SpaceKind::Library,
        })
        .await?;
    println!("  created: cell={:x}, kind={:?}", space.cell.0, space.kind);

    // --- Aipe CRUD ---
    println!("\n=== Create aipe ===");
    let aipe = client
        .create_aipe(aipe::CreateAipe {
            username: "archie".into(),
            bio: "research assistant".into(),
            space: space_cell,
            cell: None,
            skills: vec!["chat".into(), "web-search".into()],
            spawned_by: None,
        })
        .await?;
    println!(
        "  created: @{} (id={}), status={:?}",
        aipe.username, aipe.id.0, aipe.status
    );

    // --- Machine API ---
    println!("\n=== Allocate machine ===");
    let machine = client.allocate_machine(aipe.id).await?;
    println!(
        "  allocated: aipe={}, status={:?}, terminal={}",
        machine.aipe.0, machine.status, machine.terminal
    );

    // --- Device event stream ---
    println!("\n=== Device event stream ===");
    {
        let stream = client.device_events();
        tokio::pin!(stream);
        let mut count = 0;
        while let Some(result) = stream.next().await {
            let (topic, event) = result?;
            println!("  [{topic}] {event:?}");
            count += 1;
            if count >= 2 {
                break;
            }
        }
    }

    // --- Sent log ---
    println!("\n=== Sent log ({} messages) ===", client.sent.len());
    for msg in &client.sent {
        println!("  -> {msg:?}");
    }

    println!("\nDone.");
    Ok(())
}
