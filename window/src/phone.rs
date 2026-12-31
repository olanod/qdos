//! The window as an app of an Android phone, whose whole screen it has.

use std::{
    mem::{self, MaybeUninit},
    process, ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{TryRecvError, channel},
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};

use jni::{Env, JavaVM, errors::Result as Java, objects::JString, refs::Cast};
use qdos_shell::views::Clipboard;
use rustix::process::{Signal, getpid, kill_process};
use winit::event_loop::{ActiveEventLoop, EventLoop};
pub use winit::platform::android::activity::AndroidApp;
use winit::platform::android::activity::{InputStatus, MainEvent, PollEvent};
use winit::platform::android::{ActiveEventLoopExtAndroid, EventLoopBuilderExtAndroid};

use crate::{App, MOVES, Settings, Wake, show, tilt::Tilt};

mod keyboard;

pub use keyboard::Keys;

jni::bind_java_type! {
    Context => "android.content.Context",
    methods {
        fn get_application_context() -> Context,
        fn get_system_service(name: JString) -> JObject,
    }
}
jni::bind_java_type! {
    Activity => "android.app.Activity",
    type_map {
        Context => "android.content.Context",
        Window => "android.view.Window",
        View => "android.view.View",
        Size => "android.view.ViewGroup$LayoutParams",
    },
    is_instance_of { Context },
    methods {
        fn finish(),
        fn is_destroyed() -> bool,
        fn move_task_to_back(any_activity: jboolean) -> jboolean,
        fn get_window() -> Window,
        fn add_content_view(view: View, size: Size),
    }
}
jni::bind_java_type! {
    Size => "android.view.ViewGroup$LayoutParams",
    constructors { fn new(width: jint, height: jint) }
}
jni::bind_java_type! {
    Window => "android.view.Window",
    type_map { View => "android.view.View" },
    methods { fn get_decor_view() -> View }
}
jni::bind_java_type! {
    View => "android.view.View",
    type_map {
        Insets => "android.view.WindowInsets",
        Screen => "android.view.Display",
        Token => "android.os.IBinder",
    },
    methods {
        fn get_root_window_insets() -> Insets,
        fn get_display() -> Screen,
        fn get_window_token() -> Token,
        fn set_focusable_in_touch_mode(focusable: bool),
        fn perform_haptic_feedback(kind: jint) -> bool,
    }
}
jni::bind_java_type! { Token => "android.os.IBinder" }
jni::bind_java_type! { Screen => "android.view.Display", methods { fn get_rotation() -> jint } }
jni::bind_java_type! {
    Insets => "android.view.WindowInsets",
    type_map { Sides => "android.graphics.Insets" },
    methods {
        fn get_system_window_inset_left() -> jint,
        fn get_system_window_inset_top() -> jint,
        fn get_system_window_inset_right() -> jint,
        fn get_system_window_inset_bottom() -> jint,
        fn get_stable_inset_bottom() -> jint,
        #[jni(requires = knows_kinds())]
        fn is_visible(kinds: jint) -> bool,
        #[jni(requires = goes_back_by_swipe())]
        fn get_system_gesture_insets() -> Sides,
    }
}
jni::bind_java_type! { Sides => "android.graphics.Insets", fields { left: jint, right: jint } }
jni::bind_java_type! {
    Animator => "android.animation.ValueAnimator",
    methods { static fn are_animators_enabled() -> jboolean }
}
jni::bind_java_type! {
    ViewConfiguration => "android.view.ViewConfiguration",
    methods { static fn get_long_press_timeout() -> jint }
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

/// Whether the phone tells what it is that covers the window, as from Android 11 on.
fn knows_kinds() -> bool {
    AndroidApp::sdk_version() >= 30
}

/// Whether the phone may go back by a swipe from its side, as from Android 10 on.
fn goes_back_by_swipe() -> bool {
    AndroidApp::sdk_version() >= 29
}

/// How long until it looks again at what the phone does.
const SOON: Duration = Duration::from_millis(100);
/// A toast's own word for that it shows for long, and how long that is.
const LONG: (i32, Duration) = (1, Duration::from_millis(3500));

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
    let shown = events.map_err(Into::into).and_then(|events| show(events, Copied::default(), settings, apps));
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

/// How much of the window the phone's bars, keyboard and camera cover, from its left, top, right and lower edge.
static EDGES: Mutex<[f32; 4]> = Mutex::new([0.0; 4]);

pub fn edges() -> [f32; 4] {
    EDGES.lock().map_or([0.0; 4], |edges| *edges)
}

/// How wide the window's sides are, the left and the right one, from which a swipe aside is the phone's, as one that
/// goes back: not at all where it has buttons for that.
static SIDES: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);

pub fn sides() -> [f32; 2] {
    SIDES.lock().map_or([0.0; 2], |sides| *sides)
}

/// How long a finger is held for the phone to take it as that, in milliseconds: its own time, which its user may set.
static HOLDS_AFTER: AtomicU32 = AtomicU32::new(500);

pub fn holds_after() -> Duration {
    Duration::from_millis(HOLDS_AFTER.load(Ordering::Relaxed).into())
}

/// By how many quarters what the phone shows is turned.
static QUARTERS: AtomicU32 = AtomicU32::new(0);

/// Has [`edges`], [`sides`], [`MOVES`], [`holds_after`] and [`QUARTERS`] be as they are now, soon, and the window look
/// at them. Only the thread that is for what the phone shows knows them.
pub fn measure(desktop: &ActiveEventLoop, wake: Wake) {
    let phone = desktop.android_app().clone();
    desktop.android_app().run_on_java_main_thread(Box::new(move || {
        let measured = call(&phone, |env, activity| {
            let moves = Animator::are_animators_enabled(env)?;
            if let Ok(mut now) = MOVES.lock() {
                *now = Some(moves);
            }
            HOLDS_AFTER.store(ViewConfiguration::get_long_press_timeout(env)? as u32, Ordering::Relaxed);
            let Some(covered) = insets(env, activity)? else { return Ok(false) };
            let view = activity.get_window(env)?.get_decor_view(env)?;
            QUARTERS.store(view.get_display(env)?.get_rotation(env)? as u32, Ordering::Relaxed);
            measured(env, &covered)
        });
        match measured {
            Ok(_) => wake(),
            Err(error) => eprintln!("the phone: {error}"),
        }
    }));
}

/// `HapticFeedbackConstants`' `CONTEXT_CLICK`, a light one, for what goes down under a finger; and `LONG_PRESS`.
pub const CLICK: i32 = 6;
pub const LONG_PRESS: i32 = 0;

/// Has a finger feel one of these, unless the phone's user set that off.
pub fn feels(desktop: &ActiveEventLoop, kind: i32) {
    let phone = desktop.android_app().clone();
    desktop.android_app().run_on_java_main_thread(Box::new(move || {
        let clicked = call(&phone, |env, activity| {
            activity.get_window(env)?.get_decor_view(env)?.perform_haptic_feedback(env, kind)
        });
        if let Err(error) = clicked {
            eprintln!("the phone: {error}");
        }
    }));
}

/// What the phone covers of the window, unless that is on no screen yet.
fn insets<'a>(env: &mut Env<'a>, activity: &Activity) -> Java<Option<Insets<'a>>> {
    let covered = activity.get_window(env)?.get_decor_view(env)?.get_root_window_insets(env)?;
    Ok(Some(covered).filter(|covered| !covered.is_null()))
}

/// Has [`edges`] and [`sides`] be as what is `covered` says: whether the edges are news.
fn measured(env: &mut Env, covered: &Insets) -> Java<bool> {
    let now = [
        covered.get_system_window_inset_left(env)?,
        covered.get_system_window_inset_top(env)?,
        covered.get_system_window_inset_right(env)?,
        covered.get_system_window_inset_bottom(env)?,
    ];
    let now = now.map(|edge| edge as f32);
    let is_news = EDGES.lock().is_ok_and(|mut edges| mem::replace(&mut *edges, now) != now);
    if goes_back_by_swipe() {
        let sides = covered.get_system_gesture_insets(env)?;
        let sides = [sides.left(env)?, sides.right(env)?].map(|side| side as f32);
        if let Ok(mut now) = SIDES.lock() {
            *now = sides;
        }
    }
    Ok(is_news)
}

/// Whether it is followed how the phone is tilted, and how far the user leans by that.
static FOLLOWS: AtomicBool = AtomicBool::new(false);
static LEANS: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);

pub fn leans() -> [f32; 2] {
    LEANS.lock().map_or([0.0; 2], |leans| *leans)
}

/// Has [`leans`] follow how the phone is tilted, or not: its sensor is at work only while this has it so. A phone
/// without one is never tilted.
pub fn follows_tilt(follows: bool, wake: &Wake) {
    static THREAD: OnceLock<Option<Thread>> = OnceLock::new();
    if FOLLOWS.swap(follows, Ordering::Relaxed) == follows || !follows {
        return;
    }
    let begins = || {
        let wake = wake.clone();
        let thread = thread::Builder::new().spawn(move || follow(&wake)).ok()?;
        Some(thread.thread().clone())
    };
    if let Some(thread) = THREAD.get_or_init(begins) {
        thread.unpark();
    }
}

/// Follows it for good, on a thread of its own.
fn follow(wake: &Wake) {
    use ndk_sys::*;
    /// How long from one time that the sensor tells to the next, in microseconds: a phone asks nobody for that.
    const EVERY: i32 = 20_000;
    // SAFETY: the looper is this thread's own, which never ends, and with it the queue; the manager and the sensor are
    // the phone's, for good. Either may be none.
    let (sensor, queue) = unsafe {
        // A queue without a callback, as this is, wakes no looper that doesn't say so.
        let looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS as i32);
        let manager = ASensorManager_getInstance();
        if manager.is_null() {
            return;
        }
        let sensor = ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_GYROSCOPE);
        if sensor.is_null() {
            return;
        }
        (sensor, ASensorManager_createEventQueue(manager, looper, 1, None, ptr::null_mut()))
    };
    if queue.is_null() {
        return;
    }
    let mut tilt = Tilt::default();
    loop {
        // SAFETY: the queue and the sensor are as above.
        unsafe { ASensorEventQueue_registerSensor(queue, sensor, EVERY, 0) };
        tilt.begins();
        let mut last = None;
        while FOLLOWS.load(Ordering::Relaxed) {
            // It wakes as the sensor tells something, or a while later, to look whether that is still wanted.
            // SAFETY: the looper is this thread's; what it could tell of why it woke isn't asked for.
            unsafe { ALooper_pollOnce(SOON.as_millis() as i32, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
            let mut event = MaybeUninit::<ASensorEvent>::uninit();
            // SAFETY: there is room for one event, which is there if it says so.
            while unsafe { ASensorEventQueue_getEvents(queue, event.as_mut_ptr(), 1) } == 1 {
                // SAFETY: as the gyroscope's it holds how fast the phone turns.
                let (now, [x, y, ..]) = unsafe {
                    let event = event.assume_init();
                    (Duration::from_nanos(event.timestamp as u64), event.__bindgen_anon_1.__bindgen_anon_1.data)
                };
                let past = last.replace(now).map_or(Duration::ZERO, |last| now.saturating_sub(last));
                tilt.turns([x, y], past.min(SOON), QUARTERS.load(Ordering::Relaxed));
            }
            lean(tilt.leans(), wake);
        }
        // SAFETY: as above.
        unsafe { ASensorEventQueue_disableSensor(queue, sensor) };
        lean([0.0; 2], wake);
        while !FOLLOWS.load(Ordering::Relaxed) {
            thread::park();
        }
    }
}

/// The user leans so, and the window looks at that if it is news.
fn lean(leans: [f32; 2], wake: &Wake) {
    if let Ok(mut last) = LEANS.lock()
        && *last != leans
    {
        *last = leans;
        wake();
    }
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
