//! The desktop's clipboard, on a thread of its own: the desktop has another program give what was
//! copied there, which may take its time, or never do.

use std::{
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

/// What asks that thread, which ends once this is dropped.
pub struct Clipboard(Sender<Ask>);

enum Ask {
    Copy(String),
    Paste(SyncSender<String>),
}

impl Clipboard {
    /// That of the desktop of `display`.
    pub fn new(display: OwnedDisplayHandle) -> io::Result<Clipboard> {
        let (ask, asked) = channel();
        thread::Builder::new().name("clipboard".into()).spawn(move || {
            let Some(mut clipboard) = open(&display) else { return };
            for ask in asked {
                match ask {
                    Ask::Copy(text) => drop(clipboard.set_contents(text)),
                    Ask::Paste(give) => drop(clipboard.get_contents().map(|text| give.send(text))),
                }
            }
        })?;
        Ok(Clipboard(ask))
    }
}

impl views::Clipboard for Clipboard {
    fn copy(&self, text: String) {
        let _ = self.0.send(Ask::Copy(text));
    }

    fn paste(&self) -> Option<String> {
        let (give, given) = sync_channel(1);
        self.0.send(Ask::Paste(give)).ok()?;
        given.recv_timeout(SOON).ok()
    }
}

/// The clipboard of the desktop of `display`, which is to outlive it.
fn open(display: &OwnedDisplayHandle) -> Option<Box<dyn ClipboardProvider>> {
    match display.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Wayland(wayland) => {
            // SAFETY: a `wl_display`, which `display` keeps.
            let (_, clipboard) =
                unsafe { wayland_clipboard::create_clipboards_from_external(wayland.display.as_ptr()) };
            Some(Box::new(clipboard))
        }
        // X11's, by a connection of its own.
        _ => Some(Box::new(ClipboardContext::new().ok()?)),
    }
}
