//! The head's tracker: the motion sensor of the glasses the system gives (the
//! `glasses` grant), through a usbfs file of their USB device that holds the
//! sensor's interface. Its reports come on the interface's interrupt IN endpoint,
//! through transfers kept queued; the model turns each into a sample, and the
//! samples into the head's orientation.

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    time::Duration,
};

use glasses::{Fusion, Model, Quat};
use qdos::glasses::GlassesInfo;
use rusty_usb::{Queue, Reader};

use crate::{Result, failed};

/// The transfers kept queued: the reports of 64 ms at 1 kHz, more than a frame's
/// work keeps the loop away.
const QUEUED: usize = 64;
/// The longest the start command may take to go.
const TIMEOUT: Duration = Duration::from_secs(1);

pub struct Tracker {
    model: &'static Model,
    reader: Reader,
    fusion: Fusion,
}

impl Tracker {
    /// Starts the motion sensor of the glasses `info`, of `model`, whose device's
    /// file is `device`, and says so.
    pub fn start(info: &GlassesInfo, model: &'static Model, device: OwnedFd) -> Result<Tracker> {
        let descriptors = rusty_usb::descriptors(&device).map_err(failed("reading the glasses' descriptors"))?;
        let endpoints = glasses::usb::endpoints(&descriptors, model.imu)
            .ok_or("the glasses' motion sensor lacks an interrupt IN or OUT endpoint")?;
        // Queued first, for its first reports.
        let queued = Queue { address: endpoints.input, transfers: QUEUED, length: model.report };
        let reader = Reader::new(device, &[queued])
            .map_err(failed("queuing the motion sensor's transfers"))?;
        rusty_usb::write(&reader, endpoints.output, model.start, TIMEOUT)
            .map_err(failed("starting the motion sensor"))?;
        let (name, input, output) = (&info.name, endpoints.input, endpoints.output);
        eprintln!("Glasses {name}: {}, tracking the head through endpoints {input:#04x} and {output:#04x}", model.name);
        Ok(Tracker { model, reader, fusion: Fusion::default() })
    }

    /// Takes in the reports that came. Fails once the device is gone, which
    /// `rusty_usb::gone` tells, or the sensor failed.
    pub fn read(&mut self) -> io::Result<()> {
        let Tracker { model, reader, fusion } = self;
        reader.read(|_, report| {
            if let Some(sample) = (model.sample)(report) {
                fusion.update(&sample);
            }
        })
    }

    pub fn orientation(&self) -> Quat {
        self.fusion.orientation()
    }
}

impl AsFd for Tracker {
    /// Writable, for `poll`, once reports came.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.reader.as_fd()
    }
}
