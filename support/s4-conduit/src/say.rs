//! What an app has said aloud, by an effect of S4's: a call to the shell, which has the voices. S4 has one
//! answer to a call, so there are two for a text: to say it, answered as its sound begins, or with its end if
//! that comes first; and then one that is answered with its end. Another has a text's sound kept.

use s4_protocol::{CORE_MAJOR, FacilityCall, Identifier, Value};
use s4_rui::{BuildError, Effect, EffectOutput, EffectRequest};
use speech::speaker::{KEEP_MAX, Kept, Said, Text, Voice};

use crate::Received;

/// The facility that a shell offers an app which may speak, and what it does.
pub(crate) const SPEECH: &str = "qdos.speech";
const SAY: &str = "say";
const OVER: &str = "over";
pub(crate) const KEEP: &str = "keep";

/// The key of the effect: one, as the app says one text at a time.
pub(crate) const KEY: &str = "qdos.say";
/// And that of the one that has a text kept.
pub(crate) const KEEP_KEY: &str = "qdos.keep";

const VOICES: [(&str, Voice); 5] = [
    ("plain", Voice::Plain),
    ("calm", Voice::Calm),
    ("light", Voice::Light),
    ("deep", Voice::Deep),
    ("thin", Voice::Thin),
];
const SAID: [(&str, Said); 5] = [
    ("begun", Said::Begun),
    ("spoken", Said::Spoken),
    ("cut", Said::Cut),
    ("refused", Said::Refused),
    ("not kept", Said::NotKept),
];
const KEPT: [(&str, Kept); 3] = [("yes", Kept::Yes), ("too long", Kept::TooLong), ("no", Kept::No)];

/// What the effect is given as the sound begins: S4 keeps one that a resource is open for. No resource of
/// the app's has this id.
pub(crate) const BEGUN: EffectOutput = EffectOutput::Resource { id: u64::MAX, accepted: true };

/// The effect that has the shell say `text` aloud in this `voice`, and gives the app what `got` makes of how far that
/// is: [`Said::Begun`] as its sound begins, and then once how it ended. If it is over before the app could hear that it
/// began, there is only its end.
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
/// It needs no press: an app may greet the user as it starts. What it tells the user is to be on the view too, as a
/// text may end unheard:
///
/// - **It waits** up to 10 seconds until the view is the one before the user, as while the window opens, and for
///   something that speaks. Then it is [`Said::Refused`]. A press cuts no text that still waits: it is said once it can
///   be.
/// - **[`Said::Refused`] at once** if the shell doesn't let this app speak; while the microphone is open, or a field
///   waits for it; and if it is of more than 1000 characters, or far longer said than written, or has nothing to say in
///   it.
/// - **[`Said::Cut`]** as soon as the user presses anything, is to be heard, or turns to another view or window.
/// - **[`Said::NotKept`]** on a device, unless its sound was made ahead ([`keep_sound`]).
/// - **Nothing more** if the app says another text meanwhile: that one cuts it, and the app hears only of the newer.
pub fn say<M>(
    text: impl Into<String>,
    voice: Voice,
    got: impl Fn(Said) -> M + Send + 'static,
) -> Result<Effect<M>, BuildError> {
    Ok(Effect::new(KEY, request(SAY, text.into(), voice)?, move |output| {
        got(match output {
            BEGUN => Said::Begun,
            EffectOutput::Facility(Ok(said)) => heard(&said),
            _ => Said::Refused,
        })
    }))
}

/// The effect that has the sound of `text` in this `voice` made ahead and kept, so that [`say`] of the same begins at
/// once, and gives the app what `got` makes of whether it is there now. It is for short texts, of at most 120
/// characters, such as a greeting.
///
/// ```
/// # use s4_conduit::{Kept, Said, Voice, s4_rui::{App, Cx, View, ViewContext, view}, keep_sound, say};
/// struct Greeter;
///
/// const HELLO: (&str, Voice) = ("Good morning!", Voice::Calm);
///
/// #[derive(Clone)]
/// enum Message {
///     Kept(Kept),
///     Said(Said),
/// }
///
/// impl App for Greeter {
/// #   type Message = Message;
/// #   fn view(&self, _: &ViewContext) -> View<Message> { View::new(view::text("Good morning!")) }
///     fn start(&mut self, cx: &mut Cx<Message>) {
///         cx.effect(keep_sound(HELLO.0, HELLO.1, Message::Kept).expect("valid names"));
///     }
///
///     fn update(&mut self, message: Message, cx: &mut Cx<Message>) {
///         if let Message::Kept(Kept::Yes) = message {
///             cx.effect(say(HELLO.0, HELLO.1, Message::Said).expect("valid names"));
///         }
///     }
/// }
/// ```
///
/// **What the app hears:**
///
/// - One that is there already is answered at once. On a device it is there after a restart too.
/// - A longer text, or one far longer said than written, is [`Kept::TooLong`], and it is [`Kept::No`] for what else
///   [`say`] refuses.
/// - If the app has another text kept meanwhile, it hears only of the newer.
///
/// **To look out for:**
///
/// - On a device to make one can take more than three times as long as it sounds: an app keeps what it will say as soon
///   as it knows that, whatever the user does.
/// - The sounds of all apps have room for some three minutes together, and those go first that were not said or asked
///   for the longest.
/// - One text is made at a time, and to its end, also if nobody wants it any more. What is kept is said at once all the
///   same. On a PC, where one that isn't kept is said too, that one waits for all of the text being made, which takes
///   some seconds there.
pub fn keep_sound<M>(
    text: impl Into<String>,
    voice: Voice,
    got: impl Fn(Kept) -> M + Send + 'static,
) -> Result<Effect<M>, BuildError> {
    let request = request(KEEP, text.into(), voice)?;
    Ok(Effect::new(KEEP_KEY, request, move |output| {
        let EffectOutput::Facility(Ok(Value::Text(kept))) = output else { return got(Kept::No) };
        got(named(&KEPT, &kept).unwrap_or(Kept::No))
    }))
}

/// What asks for `operation` on this text.
fn request(operation: &str, text: String, voice: Voice) -> Result<EffectRequest, BuildError> {
    let args = Value::Array(vec![Value::Text(name(&VOICES, voice).into()), Value::Text(text)]);
    let FacilityCall { facility, operation, args, .. } = call(operation, args)?;
    Ok(EffectRequest::Facility { facility, operation, args })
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

/// The answer to a call that tells an app whether its text is kept.
pub(crate) fn kept(kept: Kept) -> Value {
    Value::Text(name(&KEPT, kept).into())
}

/// What an answer tells.
pub(crate) fn heard(answer: &Value) -> Said {
    let Value::Text(said) = answer else { return Said::Refused };
    named(&SAID, said).unwrap_or(Said::Refused)
}

/// What this call asks, if that is to say or keep a text that is not too long, in a voice there is, or for the end;
/// or the answer to one that is none of these.
pub(crate) fn asked(FacilityCall { call, operation, args, .. }: FacilityCall) -> Result<Received, Value> {
    match operation.as_str() {
        SAY => {
            let (voice, text) = spoken(args).ok_or(told(Said::Refused))?;
            let text = text.try_into().map_err(|_| told(Said::Refused))?;
            Ok(Received::Say { call, voice, text })
        }
        KEEP => {
            let (voice, text) = spoken(args).ok_or(kept(Kept::No))?;
            let short = Text::try_from(text).ok().filter(|text| text.as_str().chars().count() <= KEEP_MAX);
            Ok(Received::Keep { call, voice, text: short.ok_or(kept(Kept::TooLong))? })
        }
        OVER => Ok(Received::Over { call }),
        _ => Err(told(Said::Refused)),
    }
}

/// The voice and the text of a call, whose arguments are these.
fn spoken(args: Value) -> Option<(Voice, String)> {
    let Value::Array(args) = args else { return None };
    let [Value::Text(voice), Value::Text(text)]: [Value; 2] = args.try_into().ok()? else { return None };
    Some((named(&VOICES, &voice)?, text))
}

fn name<T: PartialEq>(names: &[(&'static str, T)], of: T) -> &'static str {
    names.iter().find(|(_, one)| *one == of).map_or("", |(name, _)| name)
}

fn named<T: Copy>(names: &[(&str, T)], name: &str) -> Option<T> {
    names.iter().find(|(one, _)| *one == name).map(|&(_, of)| of)
}
