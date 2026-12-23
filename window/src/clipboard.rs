//! The desktop's clipboard. What was copied there comes from the program it was copied in, which
//! may take its time, or never give it, and nothing ends the wait. So a thread waits for it, which
//! the views then need not; and another copies, so that a copy gets through whatever that one
//! waits for. Until what it waits for came, or its program ended, a paste is none at once.

use std::{
    error::Error,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, SyncSender, channel, sync_channel},
    },
    thread,
    time::Duration,
};

use copypasta::{ClipboardContext, ClipboardProvider, wayland_clipboard};
use qdos_shell::views;
use winit::{
    event_loop::OwnedDisplayHandle,
    raw_window_handle::{HasDisplayHandle, RawDisplayHandle},
};

/// How long a paste is waited for.
const SOON: Duration = Duration::from_secs(1);

type Provider = Box<dyn ClipboardProvider>;
type Result<T, E = Box<dyn Error + Send + Sync>> = std::result::Result<T, E>;

/// What asks the two threads, which end once this is dropped.
pub struct Clipboard {
    copies: Sender<String>,
    pastes: Sender<SyncSender<String>>,
    /// Whether the desktop has yet to answer a paste.
    waits: Arc<AtomicBool>,
}

impl Clipboard {
    /// That of the desktop of `display`.
    pub fn new(display: OwnedDisplayHandle) -> io::Result<Clipboard> {
        Clipboard::of(move || open(display))
    }

    /// The one that `open` gives each thread.
    fn of(open: impl FnOnce() -> Result<Provider> + Clone + Send + 'static) -> io::Result<Clipboard> {
        let copies = serve("copy", open.clone(), |clipboard, text| {
            let _ = clipboard.set_contents(text);
        })?;
        let waits = Arc::new(AtomicBool::new(false));
        let waited = waits.clone();
        let pastes = serve("paste", open, move |clipboard, give: SyncSender<String>| {
            let text = clipboard.get_contents();
            waited.store(false, Ordering::Relaxed);
            if let Ok(text) = text {
                // Nobody waits any more if it took too long.
                let _ = give.send(text);
            }
        })?;
        Ok(Clipboard { copies, pastes, waits })
    }
}

/// A thread that opens a clipboard and `does` with it what it is asked, to `name` it.
fn serve<T: Send + 'static>(
    name: &'static str,
    open: impl FnOnce() -> Result<Provider> + Send + 'static,
    does: impl Fn(&mut Provider, T) + Send + 'static,
) -> io::Result<Sender<T>> {
    let (ask, asked) = channel();
    thread::Builder::new().name(name.into()).spawn(move || match open() {
        Ok(mut clipboard) => asked.into_iter().for_each(|ask| does(&mut clipboard, ask)),
        Err(e) => eprintln!("Nothing to {name} by, as the desktop gives no clipboard: {e}"),
    })?;
    Ok(ask)
}

impl views::Clipboard for Clipboard {
    fn copy(&self, text: String) {
        let _ = self.copies.send(text);
    }

    fn paste(&self) -> Option<String> {
        if self.waits.swap(true, Ordering::Relaxed) {
            return None;
        }
        let (give, given) = sync_channel(1);
        self.pastes.send(give).ok()?;
        given.recv_timeout(SOON).ok()
    }
}

/// The clipboard of the desktop of `display`.
fn open(display: OwnedDisplayHandle) -> Result<Provider> {
    match display.display_handle()?.as_raw() {
        RawDisplayHandle::Wayland(wayland) => {
            // SAFETY: a `wl_display`, which the `Wayland` keeps for as long as the clipboard.
            let (_, clipboard) =
                unsafe { wayland_clipboard::create_clipboards_from_external(wayland.display.as_ptr()) };
            Ok(Box::new(Wayland { clipboard, _display: display }))
        }
        // X11's, by a connection of its own.
        _ => Ok(Box::new(ClipboardContext::new()?)),
    }
}

/// Wayland's clipboard, and the display it is reached by. The clipboard is first, to be dropped
/// first, as it uses the display until then.
struct Wayland {
    clipboard: wayland_clipboard::Clipboard,
    _display: OwnedDisplayHandle,
}

impl ClipboardProvider for Wayland {
    fn get_contents(&mut self) -> Result<String> {
        self.clipboard.get_contents()
    }

    fn set_contents(&mut self, text: String) -> Result<()> {
        self.clipboard.set_contents(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use qdos_shell::views::Clipboard as _;

    /// A desktop's clipboard that tells what is copied to it, and never gives any of it.
    struct Stuck(Sender<String>);

    impl ClipboardProvider for Stuck {
        fn get_contents(&mut self) -> Result<String> {
            loop {
                thread::park();
            }
        }

        fn set_contents(&mut self, text: String) -> Result<()> {
            Ok(self.0.send(text)?)
        }
    }

    /// A paste that never comes is waited for once, no longer than `SOON`, and what is copied after
    /// it is on the clipboard all the same.
    #[test]
    fn a_paste_that_never_comes_holds_up_no_copy() {
        let (tell, told) = channel();
        let clipboard = Clipboard::of(move || Ok(Box::new(Stuck(tell.clone())))).unwrap();
        for (text, waited) in [("seeds", SOON..5 * SOON), ("peas", Duration::ZERO..SOON / 2)] {
            let asked = Instant::now();
            assert_eq!(clipboard.paste(), None);
            assert!(waited.contains(&asked.elapsed()), "{text}");
            clipboard.copy(text.into());
            assert_eq!(told.recv_timeout(5 * SOON).as_deref(), Ok(text));
        }
    }
}
