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
/// # use std::sync::Arc;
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
///                 cx.effect(self.files.choose(endings, Message::Opened));
///             }
///             Message::Opened(Ok(chosen)) => {
///                 self.text = match chosen.file().and_then(std::io::read_to_string) {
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
    /// The key of the effect that [`choose`](Files::choose) makes, to end it by `Cx::cancel_effect`.
    pub const KEY: &str = "qdos.files";

    pub(crate) fn new() -> Result<Files, Error> {
        let name = |name| Identifier::new(name).map_err(|_| Error::Encode(EncodeError::Invalid("service")));
        Ok(Files { asks: [name(Files::KEY)?, name("choose")?], answer: Arc::default() })
    }

    /// The effect that has the user choose a file whose name ends in one of `endings`, and then
    /// gives the app what `got` makes of it, or of why there is none. That may take minutes, and it
    /// goes on though the shell opens the view anew. An app asks as the user wants a file.
    ///
    /// The user chooses one file at a time. If the app asks again meanwhile, they are not asked twice:
    /// the one they choose then is for what it asked last. If that has other `endings`, or if the app
    /// ends the effect, the file comes to nothing, though what the user chooses in stays open, and
    /// only after that are they asked for the other endings.
    pub fn choose<M>(
        &self,
        endings: Endings,
        got: impl Fn(Result<Arc<Chosen>, NoFile>) -> M + Send + 'static,
    ) -> Effect<M> {
        let [service, choose] = self.asks.clone();
        let endings = Value::Array(endings.iter().map(|ending| Value::from(&**ending)).collect());
        let answer = Arc::clone(&self.answer);
        Effect::host_service(Files::KEY, service, choose, endings, move |_| {
            // None only if another host than that of these `Files` runs the app.
            let answer = answer.lock().unwrap_or_else(PoisonError::into_inner).take();
            got(answer.unwrap_or(Err(NoFile::NoPicker)))
        })
    }

    /// The files that this effect asks for, if it is one of `choose`.
    pub(crate) fn asked(&self, request: EffectRequest) -> Option<Endings> {
        let EffectRequest::HostService { service, operation, args: Value::Array(endings) } = request else {
            return None;
        };
        let text = |ending| if let Value::Text(ending) = ending { Some(ending) } else { None };
        let endings = endings.into_iter().map(text).collect::<Option<Vec<_>>>()?;
        (self.asks == [service, operation]).then_some(endings)?.try_into().ok()
    }

    /// Leaves the `answer` there for the effect that ends next.
    pub(crate) fn put(&self, answer: Answer) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
    }
}
