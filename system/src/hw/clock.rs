//! The system's clock. It is never earlier than the image is old, and a time server sets it
//! once a network is connected: a board without a battery starts again in 1970.

use std::{ffi::c_int, fmt, io, net::{Ipv4Addr, SocketAddr}};

use qdos::{Event, network, system};
use rustix::{
    ioctl::{Opcode, Setter, ioctl, opcode},
    time::{ClockId, Timespec, clock_gettime, clock_settime},
};
use tokio::{
    fs,
    net::UdpSocket,
    sync::broadcast::{Receiver, error::RecvError},
    time::{Duration, Instant, sleep, timeout, timeout_at},
};
use tracing::{info, warn};

use crate::{bus::{Bus, Sent}, network::RESOLV_CONF, random};

/// Whom the time is asked of.
const SERVER: &str = "time.cloudflare.com";
/// When the time is asked for again: after an answer, and after the first failure and at most
/// after a later one. A server may not be asked twice within 15 s (RFC 4330, 10).
const AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(16);
const RETRY_MAX: Duration = Duration::from_secs(1024);
/// How long an answer is waited for.
const ANSWER: Duration = Duration::from_secs(3);

/// The time of the commit that the image was built from, in seconds since 1970: `just build`
/// gives it. No time is right that is earlier.
fn built() -> i64 {
    option_env!("QDOS_DATE").and_then(|date| date.parse().ok()).unwrap_or(0)
}

/// Sets a clock that is earlier than the image to the image's date.
pub fn start() {
    if built() == 0 {
        warn!("The image has no date: it was not built by `just build`");
    }
    let now = clock_gettime(ClockId::Realtime).tv_sec;
    if now >= built() {
        return;
    }
    match clock_settime(ClockId::Realtime, Timespec { tv_sec: built(), tv_nsec: 0 }) {
        Ok(()) => info!("The clock said {}: it is set to the image's date, {}", Date::of(now), Date::of(built())),
        Err(e) => warn!("The clock says {} and can't be set: {e}", Date::of(now)),
    }
}

/// Keeps the clock right: asks for the time once an interface is connected, whenever one is again, as after a sleep, and
/// every day, and tells the apps the first time. After a failure it asks again when another one is connected, or after a
/// while. Doesn't end.
pub async fn run(bus: Bus) {
    let mut retry = RETRY;
    let mut told = false;
    loop {
        // Before the look at what is connected, so that nothing falls between.
        let mut events = bus.subscribe();
        if !bus.lock().snapshot().1.iter().any(is_connected) {
            connected(&mut events).await;
        }
        match ask().await.and_then(|(time, at)| set(time + at.elapsed())) {
            Ok(date) => {
                info!("The clock is set to {date}, by {SERVER}");
                if !told {
                    bus.lock().retain("system/clock", system::Event::ClockSet);
                    told = true;
                }
                retry = RETRY;
                sleep(RETRY).await;
                let _ = timeout(AGAIN, connected(&mut events)).await;
            }
            Err(e) => {
                warn!("The clock is not set: {e}; tried again in {} s", retry.as_secs());
                retry = match timeout(retry, connected(&mut events)).await {
                    Ok(()) => RETRY,
                    Err(_) => RETRY_MAX.min(retry * 2),
                };
            }
        }
    }
}

fn is_connected(event: &Event) -> bool {
    matches!(event, Event::Network(network::Event::Connected { .. }))
}

/// Waits until `events` tell of a connected interface, or may have.
async fn connected(events: &mut Receiver<Sent>) {
    loop {
        match events.recv().await {
            Ok((_, event)) if !is_connected(&event) => {}
            Ok(_) | Err(RecvError::Lagged(_) | RecvError::Closed) => return,
        }
    }
}

/// The time since 1970, as the time server says, and when it was that.
async fn ask() -> io::Result<(Duration, Instant)> {
    let id = random()?;
    let request = sntp::dns::request(id, SERVER).map_err(io::Error::other)?;
    // There is none before a lease has named one.
    let servers = fs::read_to_string(RESOLV_CONF).await.unwrap_or_default();
    let servers = servers.lines().filter_map(|line| line.strip_prefix("nameserver ")?.parse().ok());
    let (addresses, _) = first(servers, sntp::dns::PORT, &request, |answer| sntp::dns::addresses(answer, &request)).await?;
    let nonce = random()?;
    let (time, sent) = first(addresses.into_iter(), sntp::PORT, &sntp::request(nonce), |answer| {
        let time = sntp::time(answer, nonce)?;
        if time.as_secs() < built().unsigned_abs() { Err("the time server's time is earlier than the image") } else { Ok(time) }
    })
    .await?;
    // Read by the server about halfway between the request and its answer.
    Ok((time, sent + sent.elapsed() / 2))
}

/// What the first of `servers` that answers says to `request`, read by `parse`, and when it was
/// sent that. The first three are asked.
async fn first<T>(
    servers: impl Iterator<Item = Ipv4Addr>,
    port: u16,
    request: &[u8],
    parse: impl Fn(&[u8]) -> Result<T, sntp::Error>,
) -> io::Result<(T, Instant)> {
    let mut failed = io::Error::other("no name server is known");
    for server in servers.take(3) {
        match exchange((server, port).into(), request, &parse).await {
            Ok(answered) => return Ok(answered),
            Err(e) => failed = io::Error::new(e.kind(), format!("{server}: {e}")),
        }
    }
    Err(failed)
}

/// Sends `request` to `server`, and reads its answers until `parse` accepts one.
async fn exchange<T>(server: SocketAddr, request: &[u8], parse: impl Fn(&[u8]) -> Result<T, sntp::Error>) -> io::Result<(T, Instant)> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(server).await?;
    socket.send(request).await?;
    let sent = Instant::now();
    // More than a name server sends by UDP, unless asked for more.
    let mut answer = [0; 1024];
    let mut refused = None;
    while let Ok(received) = timeout_at(sent + ANSWER, socket.recv(&mut answer)).await {
        match parse(&answer[..received?]) {
            Ok(read) => return Ok((read, sent)),
            // Maybe another's, who hopes to be taken for the server.
            Err(e) => refused = Some(io::Error::other(e)),
        }
    }
    Err(refused.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no answer")))
}

/// Sets the clock to `time` since 1970, and the board's own, which runs on through a restart.
fn set(time: Duration) -> io::Result<Date> {
    let seconds = i64::try_from(time.as_secs()).map_err(io::Error::other)?;
    clock_settime(ClockId::Realtime, Timespec { tv_sec: seconds, tv_nsec: time.subsec_nanos().into() })?;
    let date = Date::of(seconds);
    if let Err(e) = set_rtc(date) {
        warn!("The board's own clock is not set: {e}");
    }
    Ok(date)
}

fn set_rtc(date: Date) -> io::Result<()> {
    /// `struct rtc_time` of `linux/rtc.h`, and `RTC_SET_TIME`.
    #[repr(C)]
    struct RtcTime([c_int; 9]);
    const SET_TIME: Opcode = opcode::write::<RtcTime>(b'p', 0x0a);
    let rtc = std::fs::File::open("/dev/rtc0")?;
    let Date { year, month, day, hour, minute, second } = date;
    // The kernel doesn't read the last three: the days of the week and the year, and whether
    // it is summer time.
    let time = RtcTime([second, minute, hour, day, month - 1, year - 1900, 0, 0, 0]);
    // SAFETY: RTC_SET_TIME reads a `struct rtc_time`.
    unsafe { ioctl(&rtc, Setter::<SET_TIME, RtcTime>::new(time)) }?;
    Ok(())
}

/// A second of UTC.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Date {
    year: c_int,
    month: c_int,
    day: c_int,
    hour: c_int,
    minute: c_int,
    second: c_int,
}

impl Date {
    /// That of `time`, in seconds since 1970.
    fn of(time: i64) -> Date {
        let (days, second) = (time.div_euclid(86400), time.rem_euclid(86400));
        // Counted in years from 1 March, so that a leap day is a year's last, and in 400 of
        // them, after which the days of the week and the leap years repeat.
        let days = days + 719_468;
        let day = days.rem_euclid(146_097);
        let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let next = i64::from(month >= 10);
        let int = |n: i64| n as c_int;
        Date {
            year: int(year + 400 * days.div_euclid(146_097) + next),
            month: int(month + 3 - 12 * next),
            day: int(day - (153 * month + 2) / 5 + 1),
            hour: int(second / 3600),
            minute: int(second / 60 % 60),
            second: int(second % 60),
        }
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Date { year, month, day, hour, minute, second } = self;
        write!(f, "{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_that_of_its_second() {
        for (time, date) in [
            (0, "1970-01-01 00:00:00 UTC"),
            (-1, "1969-12-31 23:59:59 UTC"),
            (951_782_399, "2000-02-28 23:59:59 UTC"),
            (951_782_400, "2000-02-29 00:00:00 UTC"),
            (1_735_689_599, "2024-12-31 23:59:59 UTC"),
            (2_099_999_999, "2036-07-18 13:19:59 UTC"),
            (4_107_542_400, "2100-03-01 00:00:00 UTC"),
        ] {
            assert_eq!(Date::of(time).to_string(), date);
        }
    }

    /// Asked for at once if an interface is connected already, and otherwise once one is.
    #[tokio::test]
    async fn a_connected_interface_is_waited_for() {
        let bus = Bus::new(4);
        let mut events = bus.subscribe();
        bus.lock().retain("system/ready", system::Event::Ready);
        let wait = connected(&mut events);
        tokio::pin!(wait);
        assert!(timeout(Duration::from_millis(10), &mut wait).await.is_err());
        bus.lock().retain("network/eth0/connected", network::Event::Connected { interface: "eth0".into() });
        timeout(Duration::from_secs(5), wait).await.expect("connected");
    }
}
