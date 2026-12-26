//! The window as an app of an Android phone, whose whole screen it has.

use std::{
    process,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{TryRecvError, channel},
    },
    time::{Duration, Instant},
};

use jni::{Env, JavaVM, errors::Result as Java, objects::JString, refs::Cast};
use qdos_shell::views::Clipboard;
use rustix::process::{Signal, getpid, kill_process};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
pub use winit::platform::android::activity::AndroidApp;
use winit::platform::android::activity::{InputStatus, MainEvent, PollEvent};
use winit::platform::android::{ActiveEventLoopExtAndroid, EventLoopBuilderExtAndroid};

use crate::{App, Settings, show};

jni::bind_java_type! { Context => "android.content.Context" }
jni::bind_java_type! {
    Activity => "android.app.Activity",
    type_map {
        Context => "android.content.Context",
        Window => "android.view.Window",
    },
    is_instance_of { Context },
    methods {
        fn finish(),
        fn is_destroyed() -> bool,
        fn move_task_to_back(any_activity: jboolean) -> jboolean,
        fn get_window() -> Window,
    }
}
jni::bind_java_type! {
    Window => "android.view.Window",
    type_map { View => "android.view.View" },
    methods { fn get_decor_view() -> View }
}
jni::bind_java_type! {
    View => "android.view.View",
    type_map { Insets => "android.view.WindowInsets" },
    methods { fn get_root_window_insets() -> Insets }
}
jni::bind_java_type! {
    Insets => "android.view.WindowInsets",
    methods {
        fn get_system_window_inset_left() -> jint,
        fn get_system_window_inset_top() -> jint,
        fn get_system_window_inset_right() -> jint,
        fn get_system_window_inset_bottom() -> jint,
    }
}
jni::bind_java_type! {
    Animator => "android.animation.ValueAnimator",
    methods { static fn are_animators_enabled() -> jboolean }
}
jni::bind_java_type! {
    Toast => "android.widget.Toast",
    type_map { Context => "android.content.Context" },
    methods {
        static fn make_text(context: Context, text: JCharSequence, length: jint) -> Toast,
        fn show(),
    }
}
jni::bind_java_type! { OnClick => "android.content.DialogInterface$OnClickListener" }
jni::bind_java_type! { Dialog => "android.app.AlertDialog", methods { fn is_showing() -> bool } }
jni::bind_java_type! {
    Builder => "android.app.AlertDialog$Builder",
    type_map {
        Context => "android.content.Context",
        OnClick => "android.content.DialogInterface$OnClickListener",
        Dialog => "android.app.AlertDialog",
    },
    constructors { fn new(context: Context) },
    methods {
        fn set_title(title: JCharSequence) -> Builder,
        fn set_message(message: JCharSequence) -> Builder,
        fn set_positive_button(text: JCharSequence, pressed: OnClick) -> Builder,
        fn show() -> Dialog,
    }
}

/// How long until it looks again at what the phone does.
const SOON: Duration = Duration::from_millis(100);
/// A toast's own word for that it shows for long, and how long that is.
const LONG: (i32, Duration) = (1, Duration::from_millis(3500));

/// What wakes the window's loop, once it is.
static WINDOW: OnceLock<EventLoopProxy<()>> = OnceLock::new();

/// Runs `apps`, each with the name that is shown of it, and shows their views on the phone, until all
/// have ended, and with them the program. Should nothing show, as without a GPU for it, or an app have
/// crashed, the phone says so first. `phone` is what the `android_main` of the program is given. The phone
/// starts no program for it: each app is an [`App::Thread`], and nothing hears or speaks.
///
/// A process can have a window only once. If the user opens the app in the moment that its last one takes to end,
/// the phone may put it in there, and it ends with that: they open it again.
pub fn run(
    phone: AndroidApp,
    settings: Settings,
    apps: impl IntoIterator<Item = (impl AsRef<str>, impl Into<App>)>,
) -> ! {
    let title = settings.title.clone();
    let events = EventLoop::with_user_event().with_android_app(phone.clone()).build();
    let shown = events.map_err(Into::into).and_then(|events| {
        WINDOW.get_or_init(|| events.create_proxy());
        show(events, Copied::default(), settings, apps)
    });
    if let Err(error) = shown {
        eprintln!("{error}");
        let why = "It had to stop. If it never opened, this phone can’t show it: it needs a graphics driver with \
                   Vulkan 1.2, which this one doesn’t have.";
        tell(&phone, title, format!("{why}\n\n({error})"));
    }
    // In the same process it could show no window again. So that ends, but only once the phone is done with it.
    if with_activity(&phone, |env, activity| activity.finish(env)).is_none() {
        end();
    }
    loop {
        listen(&phone);
    }
}

/// How much of the window the phone's bars and its camera cover, from its left, top, right and lower edge.
static EDGES: Mutex<[f32; 4]> = Mutex::new([0.0; 4]);

pub fn edges() -> [f32; 4] {
    EDGES.lock().map_or([0.0; 4], |edges| *edges)
}

/// Whether the user has the phone show motion.
static MOVES: AtomicBool = AtomicBool::new(true);

pub fn moves() -> bool {
    MOVES.load(Ordering::Relaxed)
}

/// Has [`edges`] and [`moves`] be as they are now, soon, and the window look at them. Only the thread that is for what
/// the phone shows knows them.
pub fn measure(desktop: &ActiveEventLoop) {
    let phone = desktop.android_app().clone();
    desktop.android_app().run_on_java_main_thread(Box::new(move || {
        let measured = call(&phone, |env, activity| {
            MOVES.store(Animator::are_animators_enabled(env)?, Ordering::Relaxed);
            let covered = activity.get_window(env)?.get_decor_view(env)?.get_root_window_insets(env)?;
            // It is on no screen yet.
            if covered.is_null() {
                return Ok(edges());
            }
            let now = [
                covered.get_system_window_inset_left(env)?,
                covered.get_system_window_inset_top(env)?,
                covered.get_system_window_inset_right(env)?,
                covered.get_system_window_inset_bottom(env)?,
            ];
            Ok(now.map(|edge| edge as f32))
        });
        match measured {
            Ok(now) => {
                if let Ok(mut edges) = EDGES.lock() {
                    *edges = now;
                }
                if let Some(window) = WINDOW.get() {
                    let _ = window.send_event(());
                }
            }
            Err(error) => eprintln!("the phone: {error}"),
        }
    }));
}

/// Ends the process if the phone has done away with the activity while the window was still open, as after a swipe
/// in its list of apps. winit goes on then, for which the phone's own thread would wait for ever, and a next
/// window could show nothing.
pub fn end_if_gone(desktop: &ActiveEventLoop) {
    if call(desktop.android_app(), |env, activity| activity.is_destroyed(env)).is_ok_and(|gone| gone) {
        end();
    }
}

/// Leaves the app, which goes on once the user comes back.
pub fn leave(desktop: &ActiveEventLoop) {
    if let Err(error) = call(desktop.android_app(), |env, activity| activity.move_task_to_back(env, true)) {
        eprintln!("the phone: {error}");
    }
}

/// Has the phone show this until the user closes it, or for a while, if it can't ask.
fn tell(phone: &AndroidApp, title: String, message: String) {
    let word = message.clone();
    let dialog = with_activity(phone, move |env, activity| {
        let [title, message, close] = [title.as_str(), &message, "Close"].map(|text| JString::new(env, text));
        let builder = Builder::new(env, activity)?.set_title(env, title?)?.set_message(env, message?)?;
        let dialog = builder.set_positive_button(env, close?, OnClick::null())?.show(env)?;
        env.new_global_ref(dialog)
    });
    let Some(dialog) = dialog.map(Arc::new) else {
        let (long, lasts) = LONG;
        with_activity(phone, move |env, activity| {
            let word = JString::new(env, word)?;
            Toast::make_text(env, activity, word, long)?.show(env)
        });
        let until = Instant::now() + lasts;
        while Instant::now() < until {
            listen(phone);
        }
        return;
    };
    let shows = || {
        let dialog = dialog.clone();
        with_activity(phone, move |env, _| dialog.is_showing(env))
    };
    while shows() == Some(true) {}
}

/// What `act` gives, called with the activity on the thread that is for what the phone shows, unless it fails.
fn with_activity<T: Send + 'static>(
    phone: &AndroidApp,
    act: impl FnOnce(&mut Env, &Activity) -> Java<T> + Send + 'static,
) -> Option<T> {
    let (gives, given) = channel();
    let its = phone.clone();
    phone.run_on_java_main_thread(Box::new(move || {
        let _ = gives.send(call(&its, act).inspect_err(|error| eprintln!("the phone: {error}")).ok());
    }));
    loop {
        listen(phone);
        match given.try_recv() {
            Err(TryRecvError::Empty) => {}
            given => return given.ok().flatten(),
        }
    }
}

/// What `act` gives, called with the activity on this thread.
fn call<T>(phone: &AndroidApp, act: impl FnOnce(&mut Env, &Activity) -> Java<T>) -> Java<T> {
    // SAFETY: the phone's only one.
    let java = unsafe { JavaVM::from_raw(phone.vm_as_ptr().cast()) };
    java.attach_current_thread(|env| {
        let activity = phone.activity_as_ptr().cast();
        // SAFETY: the phone's activity, which `phone` keeps.
        let activity: Cast<Activity> = unsafe { env.as_cast_raw(&activity)? };
        act(env, &activity)
    })
}

/// Hears for a while what the phone tells, which waits for that at times, and what the user does, which goes
/// nowhere. Once the activity is gone the process ends.
fn listen(phone: &AndroidApp) {
    phone.poll_events(Some(SOON), |event| {
        if let PollEvent::Main(MainEvent::Destroy) = event {
            end();
        }
    });
    if let Ok(mut events) = phone.input_events_iter() {
        while events.next(|_| InputStatus::Unhandled) {}
    }
}

/// Ends the process at once: an `exit` would take down what the phone's own threads in it still use.
fn end() -> ! {
    let _ = kill_process(getpid(), Signal::KILL);
    process::abort()
}

/// What was copied in the apps, to be pasted there: only Java reaches the phone's own clipboard.
#[derive(Default)]
struct Copied(Mutex<Option<String>>);

impl Clipboard for Copied {
    fn copy(&self, text: String) {
        if let Ok(mut copied) = self.0.lock() {
            *copied = Some(text);
        }
    }

    fn paste(&self) -> Option<String> {
        self.0.lock().ok()?.clone()
    }
}
