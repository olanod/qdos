//! `Response::Error` from the surface manager must surface as `io::Error`
//! to the caller — without this, an erroring daemon would make the
//! client hang forever inside the `expect!` macro.

#![cfg(all(feature = "transport-mock", feature = "surface", feature = "aipe"))]

use qdos_system_api::api::SurfaceApi;
use qdos_system_api::mock::MockTransport;
use qdos_system_api::msg::surface::{
    self, Content, Declaration, Hints, ProceduralKind, Response, Role, SurfaceId, Tone,
};
use qdos_system_api::msg::{Envelope, Msg};
use qdos_system_api::AipeId;

#[tokio::test(flavor = "current_thread")]
async fn declare_surface_propagates_response_error() {
    let mut client = MockTransport::builder()
        .on_publish(|env| match &env.msg {
            Msg::Surface(surface::Msg::Request(surface::Request::Declare { .. })) => {
                Some(qdos_system_api::msg::ServerMsg::Delivery(Envelope::new(
                    "surface/response",
                    Msg::Surface(surface::Msg::Response(Response::Error(
                        "no such aipe".into(),
                    ))),
                )))
            }
            _ => None,
        })
        .build();

    let decl = Declaration {
        role: Role::StatusBadge,
        content: Content::Procedural(ProceduralKind::StatusDot { tone: Tone::Info }),
        hints: Hints::default_for(Role::StatusBadge),
    };
    let err = client
        .declare_surface(AipeId(0), decl)
        .await
        .expect_err("expected error from Response::Error");
    assert!(err.to_string().contains("no such aipe"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn withdraw_surface_propagates_response_error() {
    let mut client = MockTransport::builder()
        .on_publish(|env| match &env.msg {
            Msg::Surface(surface::Msg::Request(surface::Request::Withdraw(_))) => {
                Some(qdos_system_api::msg::ServerMsg::Delivery(Envelope::new(
                    "surface/response",
                    Msg::Surface(surface::Msg::Response(Response::Error(
                        "unknown surface".into(),
                    ))),
                )))
            }
            _ => None,
        })
        .build();

    let err = client
        .withdraw_surface(SurfaceId(99))
        .await
        .expect_err("expected error from Response::Error");
    assert!(err.to_string().contains("unknown surface"), "got: {err}");
}
