//! Measures what decides #27's pool, on each pair of cores worth comparing: what a
//! conduit carries by message size (round trip, and a one-way stream), and what a
//! pool of slots in a sealed memfd carries by frame size when the consumer copies
//! each frame out with `pread`, next to a plain `pread`, a `memcpy` and the
//! consumer's own touch of a frame where it lies, which is what a mapping costs.
//! Says it is ready, prints one table on stderr once all is measured, and stays
//! until the system closes its connection.

use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    hint::black_box,
    io,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::FileExt,
    },
    thread::{self, Scope, ScopedJoinHandle},
    time::{Duration, Instant},
};

use qdos::{
    CONNECTION_FD, System,
    conduits::{self, Conduit, LEN_CEILING, Message},
};
use rustix::{
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create},
    thread::{CpuSet, sched_getaffinity, sched_setaffinity},
};
use serde::{Deserialize, Serialize};

/// A message of bytes, encoded as its length and the bytes.
#[derive(Serialize, Deserialize)]
struct Payload(#[serde(with = "serde_bytes")] Vec<u8>);

impl Message for Payload {
    const MAX_LEN: usize = LEN_CEILING;
}

/// The longest payload that fits: its length takes 3 bytes.
const LARGEST: usize = LEN_CEILING - 3;
const SIZES: [usize; 5] = [64, 1 << 10, 4 << 10, 16 << 10, LARGEST];

/// The producer's: a slot holds a frame of `len` bytes.
#[derive(Serialize, Deserialize)]
struct Filled {
    slot: u32,
    len: u32,
}

impl Message for Filled {
    const MAX_LEN: usize = 10;
}

/// The consumer's: a slot is read, and free again.
#[derive(Serialize, Deserialize)]
struct Free {
    slot: u32,
}

impl Message for Free {
    const MAX_LEN: usize = 5;
}

const SLOTS: u32 = 4;
const FRAMES: [usize; 5] = [64 << 10, 256 << 10, 1 << 20, 4 << 20, 8 << 20];

/// Each measurement starts once this has passed and `WARM_MIN` have come.
const WARM: Duration = Duration::from_millis(100);
const WARM_MIN: u64 = 2 * SLOTS as u64;
/// What a producer sends at least, so that a slow machine still measures some.
const PRODUCE_MIN: u64 = WARM_MIN + 24;
const PING_RUN: Duration = Duration::from_millis(250);
const PING_MIN: usize = 2000;
const STREAM_RUN: Duration = Duration::from_secs(1);
const POOL_RUN: Duration = Duration::from_millis(500);
const BASE_RUN: Duration = Duration::from_millis(200);
const BASE_MIN: usize = 10;

fn main() {
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    match System::connect(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) }) {
        Ok(sys) => {
            if let Err(e) = sys.ready() {
                eprintln!("ready: {e}");
            }
            eprint!("{}", report());
            loop {
                match sys.next() {
                    Ok(_) => {}
                    Err(qdos::Error::Closed) => break,
                    Err(e) => break eprintln!("next: {e}"),
                }
            }
        }
        Err(e) => eprintln!("connect: {e}"),
    }
    loop {
        thread::park();
    }
}

/// Measures all, and the table, a line each.
fn report() -> String {
    let started = Instant::now();
    let uname = rustix::system::uname();
    let mut out = vec![format!("kernel {}, page {} B", uname.release().to_string_lossy(), rustix::param::page_size())];
    let clusters = match clusters() {
        Ok(clusters) => clusters,
        Err(e) => {
            out.push(format!("cpus: {e}"));
            Vec::new()
        }
    };
    let ids: Vec<Vec<usize>> = clusters.iter().map(|c| c.iter().map(|cpu| cpu.id).collect()).collect();
    let (places, note) = match pinnable() {
        Ok(()) => placements(&ids),
        Err(e) => (vec![Place { name: "free", producer: None, consumer: None }], format!("unpinned: {e}")),
    };
    let rows = measure(&places);
    out.push("cpu cluster part   capacity max-MHz cur-MHz cur-MHz-after governor".into());
    for (n, cluster) in clusters.iter().enumerate() {
        for cpu in cluster {
            let Cpu { id, part, capacity, max_khz, cur_khz, governor } = cpu;
            let mhz = |khz: Option<u32>| show(&khz.map(|khz| khz / 1000));
            out.push(format!(
                "{id:<3} {n:<7} {:<6} {:<8} {:<7} {:<7} {:<13} {}",
                show(part),
                show(capacity),
                mhz(*max_khz),
                mhz(*cur_khz),
                mhz(cpu_number(*id, "cpufreq/scaling_cur_freq")),
                show(governor)
            ));
        }
    }
    let shown: Vec<String> = places.iter().map(Place::to_string).collect();
    out.push(format!("places (producer>consumer): {}; {note}", shown.join(", ")));
    out.extend(rows);
    out.push(format!("done in {:.1} s", started.elapsed().as_secs_f64()));
    out.iter().map(|line| format!("{line}\n")).collect()
}

/// Runs each measurement in each of `places`: the tables, a line each.
fn measure(places: &[Place]) -> Vec<String> {
    let mut out = Vec::new();
    out.push("A conduit: round trip median/p99 (us); one-way stream, msg/s and MB/s".into());
    out.push("place size    rtt-med  rtt-p99   stream/s     MB/s".into());
    for place in places {
        for size in SIZES {
            let rtt = match ping_pong(place, size) {
                Ok(rtts) => format!("{:>8} {:>8}", us(percentile(&rtts, 50)), us(percentile(&rtts, 99))),
                Err(e) => format!("rtt: {e}"),
            };
            let stream = match stream(place, size) {
                Ok(Some(rate)) => format!("{rate:>10.0} {:>8.1}", rate * size as f64 / 1e6),
                Ok(None) => "stream: too few".into(),
                Err(e) => format!("stream: {e}"),
            };
            out.push(format!("{:<5} {:<6} {rtt} {stream}", place.name, bytes(size)));
        }
    }

    out.push(format!("B pool of {SLOTS} slots, pread: frames/s, GB/s, pread median; then in the consumer's place"));
    out.push("medians of alone: a pread; memcpy(eyra): copy_from_slice, not".into());
    out.push("the floor; inplace: the consumer's touch with no copy, mmap's floor".into());
    out.push("place frame  frames/s   GB/s    pread    alone memcpy(eyra)  inplace".into());
    for place in places {
        for frame in FRAMES {
            let pool = match pool(place, frame) {
                Ok((Some(rate), preads)) => {
                    let gb = rate * frame as f64 / 1e9;
                    format!("{rate:>8.0} {gb:>6.2} {:>8}", us(percentile(&preads, 50)))
                }
                Ok((None, _)) => "pool: too few".into(),
                Err(e) => format!("pool: {e}"),
            };
            let alone = match baselines(place.consumer, frame) {
                Ok(Baselines { preads, copies, inplace }) => format!(
                    "{:>8} {:>12} {:>8}",
                    us(percentile(&preads, 50)),
                    us(percentile(&copies, 50)),
                    us(percentile(&inplace, 50))
                ),
                Err(e) => format!("alone: {e}"),
            };
            out.push(format!("{:<5} {:<6} {pool} {alone}", place.name, bytes(frame)));
        }
    }
    out
}

/// Round trips of `size` bytes: the producer sends, the consumer sends it back.
fn ping_pong(place: &Place, size: usize) -> io::Result<Vec<Duration>> {
    let (ping, pong) = Conduit::<Payload, Payload>::pair()?;
    thread::scope(|s| {
        let echo = on(s, place.consumer, move || {
            loop {
                match pong.recv() {
                    Ok((msg, _)) => pong.send(&msg, &[])?,
                    Err(conduits::Error::Closed) => return Ok(()),
                    Err(e) => return Err(e.into()),
                }
            }
        });
        let rtts = on(s, place.producer, move || {
            let msg = Payload(vec![1; size]);
            let mut round = || -> io::Result<()> {
                ping.send(&msg, &[])?;
                ping.recv()?;
                Ok(())
            };
            sample(WARM, WARM_MIN as usize, &mut round)?;
            sample(PING_RUN, PING_MIN, round)
        });
        let rtts = join(rtts);
        join(echo)?;
        rtts
    })
}

/// Messages of `size` bytes a second, sent as fast as the consumer takes them.
fn stream(place: &Place, size: usize) -> io::Result<Option<f64>> {
    let (tx, rx) = Conduit::<Payload, Payload>::pair()?;
    thread::scope(|s| {
        let consumer = on(s, place.consumer, move || {
            let mut meter = Meter::default();
            loop {
                match rx.recv() {
                    Ok(_) => {
                        meter.tick();
                    }
                    Err(conduits::Error::Closed) => return Ok(meter.per_second()),
                    Err(e) => return Err(e.into()),
                }
            }
        });
        let producer = on(s, place.producer, move || {
            let msg = Payload(vec![1; size]);
            let start = Instant::now();
            let mut sent = 0;
            while sent < PRODUCE_MIN || start.elapsed() < WARM + STREAM_RUN {
                tx.send(&msg, &[])?;
                sent += 1;
            }
            Ok(())
        });
        join(producer)?;
        join(consumer)
    })
}

/// Frames of `frame` bytes a second through a pool, and the consumer's `pread`s.
fn pool(place: &Place, frame: usize) -> io::Result<(Option<f64>, Vec<Duration>)> {
    let memfd = sealed_memfd(frame)?;
    let len = u32::try_from(frame).map_err(io::Error::other)?;
    let (producer, consumer) = Conduit::<Filled, Free>::pair()?;
    thread::scope(|s| {
        let memfd = &memfd;
        let consumer = on(s, place.consumer, move || {
            let (mut buf, mut meter, mut preads, mut sum) = (vec![0; frame], Meter::default(), Vec::new(), 0);
            loop {
                let (Filled { slot, len }, _) = match consumer.recv() {
                    Ok(filled) => filled,
                    Err(conduits::Error::Closed) => break,
                    Err(e) => return Err(e.into()),
                };
                let warm = meter.tick();
                let dst = usize::try_from(len).ok().and_then(|len| buf.get_mut(..len));
                let dst = dst.ok_or_else(|| io::Error::other("a frame over its slot"))?;
                let read = Instant::now();
                memfd.read_exact_at(dst, offset(slot, frame))?;
                if warm {
                    preads.push(read.elapsed());
                }
                sum += touch(dst);
                match consumer.send(&Free { slot }, &[]) {
                    Ok(()) | Err(conduits::Error::Closed) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            black_box(sum);
            preads.sort();
            Ok((meter.per_second(), preads))
        });
        let producer = on(s, place.producer, move || {
            let src = vec![0x5a; frame];
            let mut free: VecDeque<u32> = (0..SLOTS).collect();
            let start = Instant::now();
            let mut sent = 0;
            while sent < PRODUCE_MIN || start.elapsed() < WARM + POOL_RUN {
                while let Some((Free { slot }, _)) = producer.try_recv()? {
                    free.push_back(slot);
                }
                let slot = match free.pop_front() {
                    Some(slot) => slot,
                    None => producer.recv()?.0.slot,
                };
                memfd.write_all_at(&src, offset(slot, frame))?;
                producer.send(&Filled { slot, len }, &[])?;
                sent += 1;
            }
            Ok(())
        });
        join(producer)?;
        join(consumer)
    })
}

/// On `cpu`, the times of a `pread` of a slot alone, of a copy of a frame, and of a
/// touch of a frame where it lies; the frames, of a buffer of `SLOTS`, are taken in
/// turn as the slots are.
fn baselines(cpu: Option<usize>, frame: usize) -> io::Result<Baselines> {
    let memfd = sealed_memfd(frame)?;
    let src = vec![0x5a; SLOTS as usize * frame];
    memfd.write_all_at(&src, 0)?;
    thread::scope(|s| {
        join(on(s, cpu, || {
            let mut dst = vec![0; frame];
            let mut slots = (0..SLOTS).cycle();
            let mut pread = || -> io::Result<()> {
                memfd.read_exact_at(&mut dst, offset(slots.next().unwrap_or(0), frame))?;
                black_box(&dst);
                Ok(())
            };
            sample(WARM, BASE_MIN, &mut pread)?;
            let preads = sample(BASE_RUN, BASE_MIN, pread)?;
            let mut frames = src.chunks_exact(frame).cycle();
            let mut copy = || -> io::Result<()> {
                dst.copy_from_slice(black_box(frames.next().unwrap_or_default()));
                black_box(&dst);
                Ok(())
            };
            sample(WARM, BASE_MIN, &mut copy)?;
            let copies = sample(BASE_RUN, BASE_MIN, copy)?;
            let mut frames = src.chunks_exact(frame).cycle();
            let mut inplace = || -> io::Result<()> {
                black_box(touch(black_box(frames.next().unwrap_or_default())));
                Ok(())
            };
            sample(WARM, BASE_MIN, &mut inplace)?;
            Ok(Baselines { preads, copies, inplace: sample(BASE_RUN, BASE_MIN, inplace)? })
        }))
    })
}

/// The times of what a consumer could do instead of the pool's `pread`.
struct Baselines {
    /// A `pread` of a slot, with no conduit.
    preads: Vec<Duration>,
    /// A copy of a frame between two buffers.
    copies: Vec<Duration>,
    /// The consumer's touch of a frame where it lies, as with a mapping.
    inplace: Vec<Duration>,
}

/// A memfd of `SLOTS` frames, sealed at that size.
fn sealed_memfd(frame: usize) -> io::Result<File> {
    let memfd = memfd_create("pool", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
    ftruncate(&memfd, offset(SLOTS, frame))?;
    fcntl_add_seals(&memfd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
    Ok(memfd.into())
}

fn offset(slot: u32, frame: usize) -> u64 {
    u64::from(slot) * frame as u64
}

/// Every 64th byte summed, so that the copy is not left out.
fn touch(frame: &[u8]) -> u64 {
    frame.iter().step_by(64).map(|&b| u64::from(b)).sum()
}

/// The times of `f`, sorted, run until both `run` has passed and it ran `min` times.
fn sample(run: Duration, min: usize, mut f: impl FnMut() -> io::Result<()>) -> io::Result<Vec<Duration>> {
    let start = Instant::now();
    let mut times = Vec::with_capacity(min);
    while times.len() < min || start.elapsed() < run {
        let one = Instant::now();
        f()?;
        times.push(one.elapsed());
    }
    times.sort();
    Ok(times)
}

fn percentile(sorted: &[Duration], p: usize) -> Duration {
    sorted.get(sorted.len() * p / 100).or(sorted.last()).copied().unwrap_or_default()
}

/// Counts arrivals once warm: from the first after `WARM` and `WARM_MIN` arrivals.
#[derive(Default)]
struct Meter {
    arrived: u64,
    first: Option<Instant>,
    /// The first counted, the last, and how many came after the first.
    window: Option<(Instant, Instant, u64)>,
}

impl Meter {
    /// Counts an arrival now; true once warm.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        self.arrived += 1;
        let first = *self.first.get_or_insert(now);
        match &mut self.window {
            Some((_, last, n)) => {
                (*last, *n) = (now, *n + 1);
                true
            }
            None => {
                if self.arrived >= WARM_MIN && now - first >= WARM {
                    self.window = Some((now, now, 0));
                }
                false
            }
        }
    }

    fn per_second(&self) -> Option<f64> {
        let (first, last, n) = self.window?;
        let secs = (last - first).as_secs_f64();
        (n > 0 && secs > 0.0).then(|| n as f64 / secs)
    }
}

/// Runs `f` on a thread of `s` pinned to `cpu`.
fn on<'s, T: Send + 's>(
    s: &'s Scope<'s, '_>,
    cpu: Option<usize>,
    f: impl FnOnce() -> io::Result<T> + Send + 's,
) -> ScopedJoinHandle<'s, io::Result<T>> {
    s.spawn(move || {
        if let Some(cpu) = cpu {
            let mut set = CpuSet::new();
            set.set(cpu);
            sched_setaffinity(None, &set)?;
        }
        f()
    })
}

fn join<T>(thread: ScopedJoinHandle<'_, io::Result<T>>) -> io::Result<T> {
    thread.join().unwrap_or_else(|_| Err(io::Error::other("a thread panicked")))
}

/// Whether a thread may set its affinity: sets the one it has.
fn pinnable() -> io::Result<()> {
    Ok(sched_setaffinity(None, &sched_getaffinity(None)?)?)
}

/// Where the two ends run.
struct Place {
    name: &'static str,
    producer: Option<usize>,
    consumer: Option<usize>,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {}>{}", self.name, show(&self.producer), show(&self.consumer))
    }
}

/// Little to big cores; each pair from the ends of a cluster, away from cpu 0.
fn placements(clusters: &[Vec<usize>]) -> (Vec<Place>, String) {
    let place = |name, producer, consumer| Place { name, producer: Some(producer), consumer: Some(consumer) };
    let last_two = |cluster: &[usize]| match cluster {
        [.., a, b] => Some((*a, *b)),
        _ => None,
    };
    match clusters {
        [] => (vec![Place { name: "free", producer: None, consumer: None }], "no cpus found".into()),
        [one] => {
            let pair = last_two(one).map(|(a, b)| place("same", a, b));
            let note = "one cluster: one placement";
            (pair.into_iter().collect(), note.into())
        }
        [little, .., big] => {
            let mut places = Vec::new();
            places.extend(last_two(little).map(|(a, b)| place("LL", a, b)));
            places.extend(last_two(big).map(|(a, b)| place("BB", a, b)));
            if let (Some(&a), Some(&b)) = (little.last(), big.first()) {
                places.push(place("L>B", a, b));
            }
            (places, format!("{} clusters", clusters.len()))
        }
    }
}

/// A CPU this process may run on.
struct Cpu {
    id: usize,
    /// From `/proc/cpuinfo`'s "CPU part".
    part: Option<String>,
    capacity: Option<u32>,
    max_khz: Option<u32>,
    cur_khz: Option<u32>,
    governor: Option<String>,
}

/// The CPUs this process may run on, grouped by what they are, the slowest first.
fn clusters() -> io::Result<Vec<Vec<Cpu>>> {
    let allowed = sched_getaffinity(None)?;
    let mut parts = cpu_parts();
    let mut cpus: Vec<Cpu> = (0..CpuSet::MAX_CPU)
        .filter(|&id| allowed.is_set(id))
        .map(|id| Cpu {
            id,
            part: parts.remove(&id),
            capacity: cpu_number(id, "cpu_capacity"),
            max_khz: cpu_number(id, "cpufreq/cpuinfo_max_freq"),
            cur_khz: cpu_number(id, "cpufreq/scaling_cur_freq"),
            governor: cpu_file(id, "cpufreq/scaling_governor"),
        })
        .collect();
    let kind = |cpu: &Cpu| (cpu.capacity, cpu.max_khz, cpu.part.clone());
    cpus.sort_by_key(|cpu| (kind(cpu), cpu.id));
    let mut clusters: Vec<Vec<Cpu>> = Vec::new();
    for cpu in cpus {
        match clusters.last_mut() {
            Some(cluster) if cluster.last().map(kind) == Some(kind(&cpu)) => cluster.push(cpu),
            _ => clusters.push(vec![cpu]),
        }
    }
    Ok(clusters)
}

/// What the file `file` of the CPU `id` in `/sys` holds, trimmed.
fn cpu_file(id: usize, file: &str) -> Option<String> {
    let value = fs::read_to_string(format!("/sys/devices/system/cpu/cpu{id}/{file}")).ok()?;
    Some(value.trim().to_owned())
}

fn cpu_number(id: usize, file: &str) -> Option<u32> {
    cpu_file(id, file)?.parse().ok()
}

/// Each CPU's "CPU part" in `/proc/cpuinfo`.
fn cpu_parts() -> BTreeMap<usize, String> {
    let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut parts = BTreeMap::new();
    let mut cpu = None;
    for (key, value) in info.lines().filter_map(|line| line.split_once(':')) {
        match key.trim() {
            "processor" => cpu = value.trim().parse().ok(),
            "CPU part" => {
                if let Some(cpu) = cpu {
                    parts.insert(cpu, value.trim().to_owned());
                }
            }
            _ => {}
        }
    }
    parts
}

fn show<T: std::fmt::Display>(value: &Option<T>) -> String {
    value.as_ref().map_or("-".into(), T::to_string)
}

fn us(time: Duration) -> String {
    format!("{:.1}", time.as_secs_f64() * 1e6)
}

fn bytes(n: usize) -> String {
    match n {
        n if n.is_multiple_of(1 << 20) => format!("{}M", n >> 20),
        n if n.is_multiple_of(1 << 10) => format!("{}K", n >> 10),
        n => format!("{n}"),
    }
}
