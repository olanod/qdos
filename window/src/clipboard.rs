//! The desktop's clipboard. What was copied there comes from the program it was copied in, which
//! may take its time, or never give it, and nothing ends the wait. So a thread waits for it, which
//! the views then need not; and another copies, so that a copy gets through whatever that one
//! waits for. Until what it waits for came, or its program ended, nothing more is pasted.

use std::{
    error::Error,
    io,
    sync::mpsc::{Sender, SyncSender, channel, sync_channel},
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

/// What asks the two threads, which end once this is dropped.
pub struct Clipboard {
    copies: Sender<String>,
    pastes: Sender<SyncSender<String>>,
}

impl Clipboard {
    /// That of the desktop of `display`.
    pub fn new(display: OwnedDisplayHandle) -> io::Result<Clipboard> {
        Clipboard::of(move || open(&display))
    }

    /// The one that `open` gives each thread.
    fn of(open: impl Fn() -> Result<Provider, Box<dyn Error>> + Clone + Send + 'static) -> io::Result<Clipboard> {
        let copies = serve("copy", open.clone(), |clipboard, text| drop(clipboard.set_contents(text)))?;
        let pastes = serve("paste", open, |clipboard, give: SyncSender<String>| {
            if let Ok(text) = clipboard.get_contents() {
                // Nobody waits any more if it took too long.
                let _ = give.send(text);
            }
        })?;
        Ok(Clipboard { copies, pastes })
    }
}

/// A thread that opens a clipboard and `does` with it what it is asked, to `name` it. It keeps
/// `open` for as long, and so the display that is in it, which the clipboard needs.
fn serve<T: Send + 'static>(
    name: &'static str,
    open: impl Fn() -> Result<Provider, Box<dyn Error>> + Send + 'static,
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
        let (give, given) = sync_channel(1);
        self.pastes.send(give).ok()?;
        given.recv_timeout(SOON).ok()
    }
}

/// The clipboard of the desktop of `display`, which is to outlive it.
fn open(display: &OwnedDisplayHandle) -> Result<Provider, Box<dyn Error>> {
    match display.display_handle()?.as_raw() {
        RawDisplayHandle::Wayland(wayland) => {
            // SAFETY: a `wl_display`, which `display` keeps.
            let (_, clipboard) =
                unsafe { wayland_clipboard::create_clipboards_from_external(wayland.display.as_ptr()) };
            Ok(Box::new(clipboard))
        }
        // X11's, by a connection of its own.
        _ => Ok(Box::new(ClipboardContext::new().map_err(|e| -> Box<dyn Error> { e })?)),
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
        fn get_contents(&mut self) -> Result<String, Box<dyn Error + Send + Sync>> {
            loop {
                thread::park();
            }
        }

        fn set_contents(&mut self, text: String) -> Result<(), Box<dyn Error + Send + Sync>> {
            Ok(self.0.send(text)?)
        }
    }

    /// A paste that never comes is waited for no longer than `SOON`, and what is copied after it
    /// is on the clipboard all the same.
    #[test]
    fn a_paste_that_never_comes_holds_up_no_copy() {
        let (tell, told) = channel();
        let clipboard = Clipboard::of(move || Ok(Box::new(Stuck(tell.clone())))).unwrap();
        for text in ["seeds", "peas"] {
            let asked = Instant::now();
            assert_eq!(clipboard.paste(), None);
            assert!((SOON..5 * SOON).contains(&asked.elapsed()));
            clipboard.copy(text.into());
            assert_eq!(told.recv_timeout(5 * SOON).as_deref(), Ok(text));
        }
    }
}
