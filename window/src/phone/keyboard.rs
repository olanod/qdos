//! The phone's side of its keyboard (`crate::keyboard`). An `EditText`, new for each field, has the focus and is never
//! drawn, as our picture takes the whole window. Only Java of ours could be told of a change in it, and there is none:
//! so it is looked at while the user types.
//!
//! A keyboard edits it in two ways, for Delete both: by the connection that the `EditText` has with it, as for a word
//! that it still has in hand; or by a key, as on a keyboard with a cable. The phone gives each key to the window, whose
//! queue takes them all, and not to the `EditText`. So `types` hands those over, for each to count once.

use std::{
    mem,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use jni::{
    Env,
    errors::Result as Java,
    objects::{JObject, JString},
    refs::Global,
};
use panels::{Holds, Key, Written};
use qdos_shell::views::{Clip, Typed};
use winit::{
    event::KeyEvent as Event,
    event_loop::ActiveEventLoop,
    keyboard::{Key as Pressed, ModifiersState, NamedKey},
    platform::android::ActiveEventLoopExtAndroid,
};

use super::{Activity, AndroidApp, Context, Size, Token, View, call, insets, knows_kinds, measured};
use crate::{
    Wake,
    front::Front,
    keyboard::{Asks, Keyboard, There, Told, units, written},
};

jni::bind_java_type! {
    Edit => "android.widget.EditText",
    type_map {
        Context => "android.content.Context",
        View => "android.view.View",
        Editable => "android.text.Editable",
        KeyEvent => "android.view.KeyEvent",
        Parent => "android.view.ViewParent",
    },
    is_instance_of { View },
    constructors { fn new(context: Context) },
    methods {
        fn get_text() -> Editable,
        fn set_text(text: JCharSequence),
        fn get_selection_start() -> jint,
        fn get_selection_end() -> jint,
        fn set_selection(from: jint, to: jint),
        fn set_input_type(kind: jint),
        fn set_raw_input_type(kind: jint),
        fn set_ime_options(options: jint),
        fn set_important_for_autofill(mode: jint),
        fn request_focus() -> bool,
        fn dispatch_key_event(event: KeyEvent) -> bool,
        fn dispatch_key_shortcut_event(event: KeyEvent) -> bool,
        fn on_text_context_menu_item(item: jint) -> bool,
        fn get_parent() -> Parent,
    }
}
jni::bind_java_type! {
    Clipboard => "android.content.ClipboardManager",
    type_map { About => "android.content.ClipDescription" },
    methods { fn get_primary_clip_description() -> About }
}
jni::bind_java_type! {
    About => "android.content.ClipDescription",
    methods { fn has_mime_type(kind: JString) -> bool }
}
jni::bind_java_type! {
    Editable => "android.text.Editable",
    methods {
        fn to_string() -> JString,
        fn replace(from: jint, to: jint, text: JCharSequence) -> Editable,
    }
}
jni::bind_java_type! {
    KeyEvent => "android.view.KeyEvent",
    constructors { fn new(down: jlong, at: jlong, action: jint, code: jint, repeat: jint, held: jint) }
}
jni::bind_java_type! { Parent => "android.view.ViewParent" }
jni::bind_java_type! {
    Group => "android.view.ViewGroup",
    type_map { View => "android.view.View" },
    methods {
        fn get_child_at(nth: jint) -> View,
        fn remove_view(view: View),
    }
}
jni::bind_java_type! {
    Manager => "android.view.inputmethod.InputMethodManager",
    type_map { View => "android.view.View", Token => "android.os.IBinder" },
    methods {
        fn show_soft_input(view: View, flags: jint) -> bool,
        fn hide_soft_input_from_window(token: Token, flags: jint) -> bool,
    }
}

/// How often it is looked at.
const EVERY: Duration = Duration::from_millis(50);

/// `InputType`'s: text; or of many lines, which is corrected and whose sentences begin with a capital, as one line may
/// be a name, or a password that shows; or a password; and a number, with a sign and decimals.
const TEXT: i32 = 0x1;
const LINES: i32 = TEXT | 0x4000 | 0x8000 | 0x2_0000;
const SECRET: i32 = TEXT | 0x80;
const NUMBER: i32 = 0x2 | 0x1000 | 0x2000;

/// `EditorInfo`'s: the keyboard is to learn nothing of what is typed, and to have no page of its own over ours; and
/// Enter is a key, which goes on from a field of one line, or in one of many begins the next.
const OPTIONS: i32 = 0x100_0000 | 0x200_0000 | 0x1000_0000;
const GOES_ON: i32 = 0x2;
const NO_ACTION: i32 = 0x4000_0000;

/// `android.R.id`'s of what a field does.
const CUT: i32 = 0x102_0020;
const COPY: i32 = 0x102_0021;
const PASTE: i32 = 0x102_0022;
const ALL: i32 = 0x102_001f;

/// `View.IMPORTANT_FOR_AUTOFILL_NO`.
const NO_AUTOFILL: i32 = 2;
/// `WindowInsets.Type.ime()`.
const KEYBOARD: i32 = 1 << 3;
/// `KeyEvent.ACTION_DOWN` and `ACTION_UP`, some of its `KEYCODE_`s, `META_SHIFT_ON` and `META_CTRL_ON`.
const DOWN: i32 = 0;
const UP: i32 = 1;
const BACKSPACE: i32 = 67;
const DELETE: i32 = 112;
const A: i32 = 29;
const LEFT: i32 = 21;
const RIGHT: i32 = 22;
const SHIFT_LEFT: i32 = 59;
const SHIFT: i32 = 0x1;
const CTRL: i32 = 0x1000;

/// The phone's field, whether it is for many lines, and whether the keyboard came as it was asked for.
struct Its {
    edit: Global<Edit<'static>>,
    there: There,
    lines: bool,
    asked: bool,
}

/// Only for the thread that is for what the phone shows.
static ITS: Mutex<Option<Its>> = Mutex::new(None);
/// What that told and the window has yet to take.
static TOLD: Mutex<Vec<(u32, Told)>> = Mutex::new(Vec::new());
/// Whether the keyboard showed as it was looked at last.
static SHOWS: AtomicBool = AtomicBool::new(false);

fn lock<T>(what: &'static Mutex<T>) -> MutexGuard<'static, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window's side of it.
#[derive(Default)]
pub struct Keys {
    keyboard: Keyboard,
    looks: Option<Instant>,
}

impl Keys {
    /// Keeps the keyboard up with the field that the user types in, if they do, and that with it: when it is to be
    /// called again at the latest, while the keyboard is there or to come.
    pub fn go_on(&mut self, front: &mut Front, desktop: &ActiveEventLoop, wake: &Wake) -> Option<Instant> {
        let phone = desktop.android_app();
        let news = mem::take(&mut *lock(&TOLD));
        let now = Instant::now();
        match self.keyboard.goes_on(front, news) {
            Some(Asks::Opens { nth, holds, written }) => does(phone, wake, move |env, activity, its| {
                let (new, opened) = match open(env, activity, nth, holds, &written) {
                    Ok(new) => (Some(new), Ok(())),
                    Err(error) => {
                        // As if the user closed it: else what is typed with a cable's keys would go nowhere.
                        env.exception_clear();
                        lock(&TOLD).push((nth, Told::Closed));
                        (None, Err(error))
                    }
                };
                // Only now, for the keyboard to stay from one to the next.
                let last = mem::replace(its, new);
                last.map_or(Ok(()), |last| remove(env, &last.edit)).and(opened)
            }),
            Some(Asks::Has { was, written }) => does(phone, wake, move |env, activity, its| {
                look(env, activity, its)?;
                if let Some(Its { edit, there, .. }) = its
                    && there.has == was
                {
                    fill(env, edit, &was, &written)?;
                    // If the field made another of it, the next look tells that.
                    there.has = written;
                }
                Ok(())
            }),
            Some(Asks::Pastes) => does(phone, wake, |env, activity, its| {
                // What came before it goes first.
                look(env, activity, its)?;
                let found = service(env, activity, "clipboard")?;
                // What it is, and not the text itself: of that the phone would tell the user.
                let about = Clipboard::cast_local(env, found)?.get_primary_clip_description(env)?;
                let text = JString::new(env, "text/*")?;
                let pastes = !about.is_null() && about.has_mime_type(env, text)?;
                lock(&TOLD).extend(its.as_ref().map(|its| (its.there.nth, Told::Pastes(pastes))));
                Ok(())
            }),
            Some(Asks::Does(clip)) => does(phone, wake, move |env, activity, its| {
                // What came before it goes first.
                look(env, activity, its)?;
                let Some(Its { edit, there, .. }) = its else { return Ok(()) };
                let clip = match clip {
                    // The shell knows what there was.
                    Clip::Undo => {
                        lock(&TOLD).push((there.nth, Told::Typed(Typed::Key { key: Key::Undo, repeat: false })));
                        return Ok(());
                    }
                    Clip::Cut => CUT,
                    Clip::Copy => COPY,
                    Clip::Paste => PASTE,
                    Clip::All => ALL,
                };
                edit.on_text_context_menu_item(env, clip).map(|_| ())
            }),
            Some(Asks::Closes) => does(phone, wake, |env, activity, its| {
                let token = activity.get_window(env)?.get_decor_view(env)?.get_window_token(env)?;
                manager(env, activity)?.hide_soft_input_from_window(env, token, 0)?;
                its.take().map_or(Ok(()), |its| remove(env, &its.edit))
            }),
            None if self.looks.is_some_and(|at| at <= now) => does(phone, wake, |_, _, _| Ok(())),
            None => {}
        }
        let goes_on = !front.is_hidden() && (self.keyboard.holds().is_some() || SHOWS.load(Ordering::Relaxed));
        self.looks = self.looks.filter(|&at| at > now).or(Some(now + EVERY)).filter(|_| goes_on);
        self.looks
    }

    /// Has the phone's field looked at now, if there is one, and not only when that is due.
    pub fn look(&mut self) {
        self.looks = self.looks.map(|_| Instant::now());
    }

    /// Has the phone's field do what it does by itself for a letter with Ctrl, as copy, paste and undo; for ← and →
    /// with Shift, which select; and for those, Backspace and Delete with Ctrl, by words: whether `key` is one, with
    /// these `held`. It copies no password. Undo is left to the shell where only that knows what there was, as in a
    /// search that was cleared.
    pub fn edits(&self, key: &Event, held: ModifiersState, desktop: &ActiveEventLoop, wake: &Wake) -> bool {
        let (ctrl, shift) = (held.control_key(), held.shift_key());
        let code = match &key.logical_key {
            Pressed::Character(c) if ctrl => match c.to_ascii_lowercase().as_bytes() {
                // Once a press, as `Key::repeated` has it.
                b"c" | b"v" | b"x" if key.repeat => return self.keyboard.holds().is_some(),
                b"z" if !shift && self.keyboard.undoes() => return false,
                &[letter @ b'a'..=b'z'] => A + i32::from(letter - b'a'),
                _ => return false,
            },
            Pressed::Named(NamedKey::ArrowLeft) if ctrl || shift => LEFT,
            Pressed::Named(NamedKey::ArrowRight) if ctrl || shift => RIGHT,
            Pressed::Named(NamedKey::Backspace) if ctrl => BACKSPACE,
            Pressed::Named(NamedKey::Delete) if ctrl => DELETE,
            _ => return false,
        };
        let Some(holds) = self.keyboard.holds() else { return false };
        let is_letter = matches!(key.logical_key, Pressed::Character(_));
        // By words it would show where one of a password begins.
        let ctrl = ctrl && (is_letter || holds != Holds::Secret);
        let held = if ctrl { CTRL } else { 0 } | if shift { SHIFT } else { 0 };
        does(desktop.android_app(), wake, move |env, activity, its| {
            // What came before it goes first.
            look(env, activity, its)?;
            let Some(Its { edit, .. }) = its else { return Ok(()) };
            if is_letter {
                let event = KeyEvent::new(env, 0, 0, DOWN, code, 0, held)?;
                return edit.dispatch_key_shortcut_event(env, event).map(|_| ());
            }
            // It selects only while the key Shift is down for it too.
            let keys = [(DOWN, SHIFT_LEFT), (DOWN, code), (UP, SHIFT_LEFT)];
            for &(action, code) in if shift { &keys[..] } else { &keys[1..2] } {
                let event = KeyEvent::new(env, 0, 0, action, code, 0, held)?;
                edit.dispatch_key_event(env, event)?;
            }
            Ok(())
        });
        true
    }

    /// What was `typed` with a key: gives it back unless the phone's field takes it first.
    pub fn types(&self, typed: Typed, desktop: &ActiveEventLoop, wake: &Wake) -> Option<Typed> {
        if self.keyboard.holds().is_none() {
            return Some(typed);
        }
        does(desktop.android_app(), wake, move |env, activity, its| {
            // What came before it goes first.
            look(env, activity, its)?;
            let Some(Its { edit, there, lines, .. }) = its else { return Ok(()) };
            let c = match typed {
                Typed::Key { key: Key::Char(c), .. } => c,
                Typed::Key { key: Key::Space, .. } => ' ',
                Typed::Key { key: Key::Enter, .. } if *lines => '\n',
                Typed::Key { key: key @ (Key::Backspace | Key::Delete), .. } => {
                    let code = if key == Key::Delete { DELETE } else { BACKSPACE };
                    let event = KeyEvent::new(env, 0, 0, DOWN, code, 0, 0)?;
                    return edit.dispatch_key_event(env, event).map(|_| ());
                }
                _ => {
                    lock(&TOLD).push((there.nth, Told::Typed(typed)));
                    return Ok(());
                }
            };
            let [one, other] = selected(env, edit)?.map(|at| at.max(0));
            let (from, to) = (one.min(other), one.max(other));
            // Else what takes the place of what is selected is so itself, and the next takes its place.
            edit.set_selection(env, to, to)?;
            let c = JString::new(env, c.to_string())?;
            edit.get_text(env)?.replace(env, from, to, c).map(|_| ())
        });
        None
    }
}

/// Does this on the phone's own thread for what it shows, then looks there, and has the window look if there is news.
fn does(
    phone: &AndroidApp,
    wake: &Wake,
    act: impl FnOnce(&mut Env, &Activity, &mut Option<Its>) -> Java<()> + Send + 'static,
) {
    let (its_phone, wake) = (phone.clone(), wake.clone());
    phone.run_on_java_main_thread(Box::new(move || {
        let looked = call(&its_phone, |env, activity| {
            let its = &mut *lock(&ITS);
            act(env, activity, its)?;
            look(env, activity, its)
        });
        let moved = looked.unwrap_or_else(|error| {
            eprintln!("the phone's keyboard: {error}");
            SHOWS.store(false, Ordering::Relaxed);
            false
        });
        if moved || !lock(&TOLD).is_empty() {
            wake();
        }
    }));
}

/// Tells what is news of the field and of the keyboard, and has what that covers be as it is now: whether that moved.
fn look(env: &mut Env, activity: &Activity, its: &mut Option<Its>) -> Java<bool> {
    let Some(covered) = insets(env, activity)? else { return Ok(false) };
    let shows = if knows_kinds() {
        covered.is_visible(env, KEYBOARD)?
    } else {
        // Of all that comes and goes only the keyboard is there.
        covered.get_system_window_inset_bottom(env)? > covered.get_stable_inset_bottom(env)?
    };
    SHOWS.store(shows, Ordering::Relaxed);
    if let Some(Its { edit, there, asked, .. }) = its {
        // The phone refuses it until the window has the focus.
        *asked = *asked || manager(env, activity)?.show_soft_input(env, &*edit, 0)?;
        let now = reads(env, edit)?;
        lock(&TOLD).extend(there.news(now, shows));
    }
    measured(env, &covered)
}

/// Begins the phone's `nth` field, which `holds` such and has this `written` in it. If that fails none is left.
fn open(env: &mut Env, activity: &Activity, nth: u32, holds: Holds, written: &Written) -> Java<Its> {
    let context: &Context = activity.as_ref();
    // Android 14 asks what fills in forms about a field that is marked as none for that too, but about none that isn't
    // the activity's.
    let context = context.get_application_context(env)?;
    let edit = Edit::new(env, context)?;
    let lines = holds == Holds::Lines;
    let kind = match holds {
        Holds::Line | Holds::Number => TEXT,
        Holds::Lines => LINES,
        Holds::Secret => SECRET,
    };
    edit.set_input_type(env, kind)?;
    if holds == Holds::Number {
        // The keyboard has its digits; but the field itself would else refuse any other text that is in it.
        edit.set_raw_input_type(env, NUMBER)?;
    }
    edit.set_ime_options(env, OPTIONS | if lines { NO_ACTION } else { GOES_ON })?;
    edit.set_important_for_autofill(env, NO_AUTOFILL)?;
    let none = Written { text: String::new(), caret: 0, selected: 0 };
    fill(env, &edit, &none, written)?;
    let edit = env.new_global_ref(edit)?;
    let size = Size::new(env, 1, 1)?;
    activity.add_content_view(env, &*edit, size)?;
    // The keyboard comes only now, and finds the text.
    if let Err(error) = edit.request_focus(env) {
        env.exception_clear();
        remove(env, &edit)?;
        return Err(error);
    }
    Ok(Its { edit, there: There { nth, has: written.clone(), shown: false }, lines, asked: false })
}

/// Has the field, in which there `was` that, hold what is `written`.
fn fill(env: &mut Env, edit: &Edit, was: &Written, written: &Written) -> Java<()> {
    if was.text != written.text {
        let text = JString::new(env, &written.text)?;
        edit.set_text(env, text)?;
    }
    let [from, to] = units(written);
    edit.set_selection(env, from, to)
}

fn reads(env: &mut Env, edit: &Edit) -> Java<Written> {
    let text = edit.get_text(env)?.to_string(env)?.try_to_string(env)?;
    Ok(written(text, selected(env, edit)?))
}

fn selected(env: &mut Env, edit: &Edit) -> Java<[i32; 2]> {
    Ok([edit.get_selection_start(env)?, edit.get_selection_end(env)?])
}

/// Takes the field from what the phone shows, and has its focus go to the window's own view, the first there. Else the
/// focus would be nowhere, and the keyboard still for the field: it would take the next key of one with a cable.
fn remove(env: &mut Env, edit: &Edit) -> Java<()> {
    let parent = edit.get_parent(env)?;
    if parent.is_null() {
        return Ok(());
    }
    let group = Group::cast_local(env, parent)?;
    group.get_child_at(env, 0)?.set_focusable_in_touch_mode(env, true)?;
    group.remove_view(env, edit)
}

fn manager<'a>(env: &mut Env<'a>, activity: &Activity) -> Java<Manager<'a>> {
    let found = service(env, activity, "input_method")?;
    Manager::cast_local(env, found)
}

fn service<'a>(env: &mut Env<'a>, activity: &Activity, name: &str) -> Java<JObject<'a>> {
    let name = JString::new(env, name)?;
    let context: &Context = activity.as_ref();
    context.get_system_service(env, name)
}
