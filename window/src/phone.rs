//! The window as an app of an Android phone, whose whole screen it has.

use std::sync::Mutex;

use qdos_shell::{Result, views::Clipboard};
use winit::event_loop::EventLoop;
use winit::platform::android::EventLoopBuilderExtAndroid;
pub use winit::platform::android::activity::AndroidApp;

use crate::{App, Settings, show};

/// Runs `apps`, each with the name that is shown of it, and shows their views on the phone, until all
/// have ended. Should one have crashed, this then fails. `phone` is what the `android_main` of the
/// program is given. The phone starts no program for it: each app is an [`App::Thread`], and nothing
/// hears or speaks. A process can do this once, and is to end with it.
pub fn run(
    phone: AndroidApp,
    settings: Settings,
    apps: impl IntoIterator<Item = (impl AsRef<str>, impl Into<App>)>,
) -> Result<()> {
    show(EventLoop::with_user_event().with_android_app(phone).build()?, Copied::default(), settings, apps)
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
