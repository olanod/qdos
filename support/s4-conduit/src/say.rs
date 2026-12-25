//! What an app has said aloud, by an effect of S4's: a call to the shell, which has the voices. S4 has one
//! answer to a call, so there are two for a text: to say it, answered as its sound begins, or with its end if
//! that comes first; and then one that is answered with its end.

use s4_protocol::{CORE_MAJOR, FacilityCall, Identifier, Value};
use s4_rui::{BuildError, Effect, EffectOutput, EffectRequest};
use speech::speaker::{Said, Voice};

use crate::Received;

/// The facility that a shell offers an app which may speak, and what it does.
pub(crate) const SPEECH: &str = "qdos.speech";
const SAY: &str = "say";
const OVER: &str = "over";

/// The key of the effect: one, as the app says one text at a time.
pub(crate) const KEY: &str = "qdos.say";

const VOICES: [(&str, Voice); 5] = [
    ("plain", Voice::Plain),
    ("calm", Voice::Calm),
    ("light", Voice::Light),
    ("deep", Voice::Deep),
    ("thin", Voice::Thin),
];
const SAID: [(&str, Said); 4] =
    [("begun", Said::Begun), ("spoken", Said::Spoken), ("cut", Said::Cut), ("refused", Said::Refused)];

/// What the effect is given as the sound begins: S4 keeps one that a resource is open for. No resource of
/// the app's has this id.
pub(crate) const BEGUN: EffectOutput = EffectOutput::Resource { id: u64::MAX, accepted: true };

/// The effect that has the shell say `text` aloud in this `voice`, and gives the app what `got` makes of how
/// far that is: [`Said::Begun`] as its sound begins, and then once how it ended. If it is over before the app
/// could hear that it began, there is only its end:
///
/// ```
/// # use s4_conduit::{Said, Voice, s4_rui::{App, Cx, View, ViewContext, view}, say};
/// struct Greeter;
///
/// #[derive(Clone)]
/// enum Message {
///     Greet,
///     Said(Said),
/// }
///
/// impl App for Greeter {
/// #   type Message = Message;
/// #   fn view(&self, _: &ViewContext) -> View<Message> { View::new(view::button("Greet", Message::Greet)) }
///     fn update(&mut self, message: Message, cx: &mut Cx<Message>) {
///         match message {
///             Message::Greet => cx.effect(say("Good morning!", Voice::Calm, Message::Said).expect("valid names")),
///             Message::Said(Said::Begun) => { /* The mouth moves from now on. */ }
///             Message::Said(_) => { /* And is still. */ }
///         }
///     }
/// }
/// ```
///
/// It needs no press: an app may greet the user as it starts. The text is said while the view is the one
/// before the user, and waits up to 10 seconds until it is, as while the window opens, and for something that
/// speaks. Then it is [`Said::Refused`]; and at once if the shell doesn't let this app speak; while the
/// microphone is open, or a field waits for it; and if it is of more than 1000 characters, or far longer said
/// than written, or has nothing to say in it. So what it tells the user is to be on the view too. It is
/// [`Said::Cut`] as soon as the user presses anything, is to be heard, or turns to another view or window. If
/// the app says another text meanwhile, that one cuts it, and the app hears only of the newer. A press cuts
/// no text that still waits: it is said once it can be.
pub fn say<M>(
    text: impl Into<String>,
    voice: Voice,
    got: impl Fn(Said) -> M + Send + 'static,
) -> Result<Effect<M>, BuildError> {
    let args = Value::Array(vec![Value::Text(name(&VOICES, voice).into()), Value::Text(text.into())]);
    let FacilityCall { facility, operation, args, .. } = call(SAY, args)?;
    let request = EffectRequest::Facility { facility, operation, args };
    Ok(Effect::new(KEY, request, move |output| {
        got(match output {
            BEGUN => Said::Begun,
            EffectOutput::Facility(Ok(said)) => heard(&said),
            _ => Said::Refused,
        })
    }))
}

/// The call for the end of the text whose sound has begun.
pub(crate) fn over() -> Result<FacilityCall, BuildError> {
    call(OVER, Value::Null)
}

/// Its id is still to be given.
fn call(operation: &str, args: Value) -> Result<FacilityCall, BuildError> {
    let facility = crate::kind(SPEECH, CORE_MAJOR).ok_or(BuildError::InvalidType)?;
    let operation = Identifier::new(operation).map_err(|_| BuildError::Identifier)?;
    Ok(FacilityCall { call: 0, facility, operation, args })
}

/// The answer to a call that tells an app how far its text is.
pub(crate) fn told(said: Said) -> Value {
    Value::Text(name(&SAID, said).into())
}

/// What an answer tells.
pub(crate) fn heard(answer: &Value) -> Said {
    let Value::Text(said) = answer else { return Said::Refused };
    named(&SAID, said).unwrap_or(Said::Refused)
}

/// What this call asks, if that is to say a text that is not too long, in a voice there is, or for the end.
pub(crate) fn asked(FacilityCall { call, operation, args, .. }: FacilityCall) -> Option<Received> {
    match (operation.as_str(), args) {
        (SAY, Value::Array(args)) => {
            let [Value::Text(voice), Value::Text(text)]: [Value; 2] = args.try_into().ok()? else { return None };
            Some(Received::Say { call, voice: named(&VOICES, &voice)?, text: text.try_into().ok()? })
        }
        (OVER, _) => Some(Received::Over { call }),
        _ => None,
    }
}

fn name<T: PartialEq>(names: &[(&'static str, T)], of: T) -> &'static str {
    names.iter().find(|(_, one)| *one == of).map_or("", |(name, _)| name)
}

fn named<T: Copy>(names: &[(&str, T)], name: &str) -> Option<T> {
    names.iter().find(|(one, _)| *one == name).map(|&(_, of)| of)
}
