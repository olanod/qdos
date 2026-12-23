//! Files of the user's, which an app asks for by an effect of S4's: a service of the app's own
//! host, so that no request for one goes to the shell.

use std::sync::{Arc, Mutex, PoisonError};

use qdos::files::{Chosen, Endings, NoFile};
use s4_protocol::{EncodeError, Identifier, Value};
use s4_rui::{Effect, EffectRequest};

use crate::Error;

type Answer = Result<Arc<Chosen>, NoFile>;

/// What the app of a [`Host`](crate::Host) asks the user for a file by:
///
/// ```
/// # use std::{fs::File, io::Read, sync::Arc};
/// # use qdos::files::{Chosen, Endings, NoFile};
/// # use s4_conduit::{Files, s4_rui::{App, Cx, View, ViewContext, view}};
/// struct Notes {
///     files: Files,
///     text: String,
/// }
///
/// #[derive(Clone)]
/// enum Message {
///     Open,
///     Opened(Result<Arc<Chosen>, NoFile>),
/// }
///
/// impl App for Notes {
/// #   type Message = Message;
/// #   fn view(&self, _: &ViewContext) -> View<Message> {
/// #       View::new(view::column().text(&self.text).button("Open…", Message::Open))
/// #   }
///     fn update(&mut self, message: Message, cx: &mut Cx<Message>) {
///         match message {
///             Message::Open => {
///                 let endings = Endings::new(["txt", "md"]).expect("they are short");
///                 cx.effect(self.files.choose("open", endings, Message::Opened));
///             }
///             Message::Opened(Ok(chosen)) => {
///                 let file = chosen.fd.try_clone().map(File::from);
///                 self.text = match file.and_then(std::io::read_to_string) {
///                     Ok(text) => text,
///                     Err(e) => format!("{} can't be read: {e}", &*chosen.name),
///                 };
///             }
///             Message::Opened(Err(NoFile::Cancelled)) => {}
///             Message::Opened(Err(_)) => self.text = "No file can be opened now".into(),
///         }
///     }
/// }
/// ```
#[derive(Clone)]
pub struct Files {
    /// The service of the host's, and what it is asked to do.
    asks: [Identifier; 2],
    /// The answer to the effect that ends now: a value of S4's holds no descriptor.
    answer: Arc<Mutex<Option<Answer>>>,
}

impl Files {
    pub(crate) fn new() -> Result<Files, Error> {
        let name = |name| Identifier::new(name).map_err(|_| Error::Encode(EncodeError::Invalid("service")));
        Ok(Files { asks: [name("qdos.files")?, name("choose")?], answer: Arc::default() })
    }

    /// The effect that has the user choose a file whose name ends in one of `endings`, and then
    /// gives the app what `got` makes of it, or of why there is none. That may take minutes, and it
    /// goes on though the shell opens the view anew. An app asks as the user wants a file, and one
    /// at a time.
    ///
    /// Another effect of the same `key` takes the place of this one, and `Cx::cancel_effect` ends
    /// it: a file that is chosen after that comes to nothing, though what the user chooses it in
    /// stays open.
    pub fn choose<M>(
        &self,
        key: impl Into<String>,
        endings: Endings,
        got: impl Fn(Result<Arc<Chosen>, NoFile>) -> M + Send + 'static,
    ) -> Effect<M> {
        let [service, choose] = self.asks.clone();
        let endings = Value::Array(endings.iter().map(|ending| Value::from(&**ending)).collect());
        let files = self.clone();
        Effect::host_service(key, service, choose, endings, move |_| {
            // None only if another host than that of these `Files` runs the app.
            got(files.answer(None).unwrap_or(Err(NoFile::NoPicker)))
        })
    }

    /// The files that this effect asks for, if it is one of `choose`.
    pub(crate) fn asked(&self, request: EffectRequest) -> Option<Endings> {
        let EffectRequest::HostService { service, operation, args: Value::Array(endings) } = request else {
            return None;
        };
        let text = |ending| if let Value::Text(ending) = ending { Some(ending) } else { None };
        let endings = endings.into_iter().map(text).collect::<Option<Vec<_>>>()?;
        (self.asks == [service, operation]).then(|| endings.try_into().ok())?
    }

    /// Puts the `answer` there for the effect that ends next: the one that was.
    pub(crate) fn answer(&self, answer: Option<Answer>) -> Option<Answer> {
        std::mem::replace(&mut self.answer.lock().unwrap_or_else(PoisonError::into_inner), answer)
    }
}
