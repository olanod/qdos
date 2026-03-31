use std::io;

use futures_core::Stream;

use super::no_response;
use crate::msg::aipe::{
    self, AipeInfo, CreateAipe, CreateTask, Event, InstalledSkill, LogEntry, Request, Response,
    Task,
};
use crate::msg::{AipeId, Envelope, H3Cell, Msg};
use crate::transport::Transport;

fn req(r: Request) -> Msg {
    Msg::Aipe(aipe::Msg::Request(r))
}

/// Expect a specific Response variant, map it with `f`, or return an error.
macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        loop {
            match $self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Aipe(aipe::Msg::Response($pat)),
                    ..
                }) => break Ok($val),
                // Skip non-response deliveries (e.g. echoed requests).
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait AipeApi: Transport {
    // -- CRUD --

    async fn create_aipe(&mut self, r: CreateAipe) -> io::Result<AipeInfo> {
        self.publish("aipe/request", req(Request::Create(r)))
            .await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn get_aipe(&mut self, id: AipeId) -> io::Result<AipeInfo> {
        self.publish("aipe/request", req(Request::Get(id))).await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn list_aipes(&mut self, space: Option<H3Cell>) -> io::Result<Vec<AipeInfo>> {
        self.publish("aipe/request", req(Request::List(space)))
            .await?;
        expect!(self, Response::Listed(list) => list)
    }

    async fn delete_aipe(&mut self, id: AipeId) -> io::Result<()> {
        self.publish("aipe/request", req(Request::Delete(id)))
            .await?;
        expect!(self, Response::Deleted => ())
    }

    // -- Skills --

    async fn list_skills(&mut self, aipe: AipeId) -> io::Result<Vec<InstalledSkill>> {
        self.publish("aipe/request", req(Request::ListSkills(aipe)))
            .await?;
        expect!(self, Response::Skills(skills) => skills)
    }

    async fn install_skill(&mut self, aipe: AipeId, skill: &str) -> io::Result<AipeInfo> {
        self.publish(
            "aipe/request",
            req(Request::InstallSkill {
                aipe,
                skill: skill.into(),
            }),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn uninstall_skill(&mut self, aipe: AipeId, skill: &str) -> io::Result<AipeInfo> {
        self.publish(
            "aipe/request",
            req(Request::UninstallSkill {
                aipe,
                skill: skill.into(),
            }),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    // -- Tasks --

    async fn assign_task(&mut self, aipe: AipeId, task: CreateTask) -> io::Result<Task> {
        self.publish("aipe/request", req(Request::Assign { aipe, task }))
            .await?;
        expect!(self, Response::TaskInfo(task) => task)
    }

    async fn list_tasks(&mut self, aipe: AipeId) -> io::Result<Vec<Task>> {
        self.publish("aipe/request", req(Request::ListTasks(aipe)))
            .await?;
        expect!(self, Response::Tasks(tasks) => tasks)
    }

    // -- Execution --

    /// Send a nushell script to an aipe. Returns once queued; output appears in the log.
    async fn exec(&mut self, aipe: AipeId, script: &str) -> io::Result<()> {
        self.publish(
            "aipe/request",
            req(Request::Exec {
                aipe,
                script: script.into(),
            }),
        )
        .await?;
        expect!(self, Response::Queued => ())
    }

    // -- Log --

    async fn read_log(&mut self, aipe: AipeId, after: Option<u64>) -> io::Result<Vec<LogEntry>> {
        self.publish("aipe/request", req(Request::ReadLog { aipe, after }))
            .await?;
        expect!(self, Response::Log(entries) => entries)
    }

    // -- Metadata --

    async fn set_meta(&mut self, aipe: AipeId, key: &str, value: &str) -> io::Result<AipeInfo> {
        self.publish(
            "aipe/request",
            req(Request::SetMeta {
                aipe,
                key: key.into(),
                value: value.into(),
            }),
        )
        .await?;
        expect!(self, Response::MetaUpdated(info) => info)
    }

    async fn delete_meta(&mut self, aipe: AipeId, key: &str) -> io::Result<AipeInfo> {
        self.publish(
            "aipe/request",
            req(Request::DeleteMeta {
                aipe,
                key: key.into(),
            }),
        )
        .await?;
        expect!(self, Response::MetaUpdated(info) => info)
    }

    // -- Events --

    fn aipe_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("aipe/**").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Aipe(aipe::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> AipeApi for T {}
