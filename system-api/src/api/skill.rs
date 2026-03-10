use std::io;

use futures_core::Stream;

use super::{no_response, unexpected};
use crate::msg::skill::{self, Event, PublishSkill, Request, Response, SkillInfo};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

fn req(r: Request) -> Msg {
    Msg::Skill(skill::Msg::Request(r))
}

macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        match $self.recv().await? {
            Some(Envelope {
                msg: Msg::Skill(skill::Msg::Response($pat)),
                ..
            }) => Ok($val),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait SkillRegistry: Transport {
    /// Search the skill registry by keyword.
    async fn search_skills(&mut self, query: &str) -> io::Result<Vec<SkillInfo>> {
        self.publish("skill.search", req(Request::Search(query.into())))
            .await?;
        expect!(self, Response::Listed(list) => list)
    }

    /// Get full details for a skill by name.
    async fn get_skill(&mut self, name: &str) -> io::Result<SkillInfo> {
        self.publish("skill.get", req(Request::Get(name.into())))
            .await?;
        expect!(self, Response::Info(info) => info)
    }

    /// List all available skills in the registry.
    async fn list_registry(&mut self) -> io::Result<Vec<SkillInfo>> {
        self.publish("skill.list", req(Request::List)).await?;
        expect!(self, Response::Listed(list) => list)
    }

    /// Publish a new skill or version to the registry.
    async fn publish_skill(&mut self, skill: PublishSkill) -> io::Result<()> {
        self.publish("skill.publish", req(Request::Publish(skill)))
            .await?;
        expect!(self, Response::Published => ())
    }

    /// Remove a skill from the registry.
    async fn unpublish_skill(&mut self, name: &str) -> io::Result<()> {
        self.publish("skill.unpublish", req(Request::Unpublish(name.into())))
            .await?;
        expect!(self, Response::Unpublished => ())
    }

    fn skill_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("skill.*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Skill(skill::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> SkillRegistry for T {}
