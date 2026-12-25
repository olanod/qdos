//! Measures how long the speakers sound on once a stream to them is closed: `just rings`. It plays a soft
//! tone, cuts it, and listens by the microphone until it is gone. Only the time from the cut is told, with
//! what the microphone's own way takes: no sound is kept.

use std::{
    error::Error,
    f32::consts::TAU,
    io, thread,
    time::{Duration, Instant},
};

use pulse::{Player, Recorder};

const RATE: u32 = 48_000;
const TONE: f32 = 1000.0;
/// The tone's loudest sample, of 32,767.
const LOUD: f32 = 1500.0;
/// How often it plays, how long, and how long is listened before and after.
const TIMES: usize = 3;
const PLAYS: Duration = Duration::from_secs(1);
const LISTENS: Duration = Duration::from_millis(500);
/// How many samples are listened to at a time: ten turns of the tone.
const STEP: usize = RATE as usize / 100;

fn main() -> Result<(), Box<dyn Error>> {
    println!("In 5 seconds: {TIMES} soft tones of a second each, over some 7 seconds.");
    println!("The microphone listens only then, and no sound is kept. Ctrl+C stops it.");
    thread::sleep(Duration::from_secs(5));
    for _ in 0..TIMES {
        match rings()? {
            Some(time) => println!("it was heard until {} ms after the cut", time.as_millis()),
            None => println!("the microphone heard no tone: are the speakers on, and no headphones?"),
        }
    }
    Ok(())
}

/// How long after the cut the tone was heard, if it was at all.
fn rings() -> Result<Option<Duration>, Box<dyn Error>> {
    let mut microphone = Recorder::start("Measures the speakers", RATE)?;
    let before = hears(&mut microphone, Instant::now() + LISTENS, || Ok(()))?;
    let mut player = Some(Player::start("Measures the speakers", RATE)?);
    let (mut played, cut) = (0, Instant::now() + PLAYS);
    let heard = hears(&mut microphone, cut + LISTENS, || {
        player.take_if(|_| Instant::now() >= cut);
        if let Some(player) = &mut player {
            let tone: Vec<_> = (played..played + STEP * 5).map(|n| (turns(n).sin() * LOUD) as i16).collect();
            played += player.write(&tone)?;
        }
        Ok(())
    })?;
    let most = |steps: &[(Instant, f32)]| steps.iter().map(|(_, loud)| *loud).fold(0.0, f32::max);
    let (noise, tone) = (most(&before), most(&heard));
    let last = heard.iter().rev().find(|(_, loud)| *loud > (tone / 10.0).max(noise * 2.0));
    Ok(last.filter(|_| tone > noise * 10.0).map(|(at, _)| at.saturating_duration_since(cut)))
}

/// When each step had come, until `end`, and how loud the tone was in it. Meanwhile it `plays`.
fn hears(
    microphone: &mut Recorder,
    end: Instant,
    mut plays: impl FnMut() -> io::Result<()>,
) -> io::Result<Vec<(Instant, f32)>> {
    let (mut steps, mut sound, mut samples) = (Vec::new(), Vec::new(), [0; STEP]);
    while Instant::now() < end {
        plays()?;
        let some = microphone.read(&mut samples)?;
        if some == 0 {
            thread::sleep(Duration::from_millis(2));
        }
        sound.extend_from_slice(&samples[..some]);
        if let Some(step) = sound.get(..STEP) {
            steps.push((Instant::now(), loud(step)));
            sound.drain(..STEP);
        }
    }
    Ok(steps)
}

/// How loud the tone is in this `sound`, whatever else is.
fn loud(sound: &[i16]) -> f32 {
    let by = |wave: fn(f32) -> f32| sound.iter().enumerate().map(|(n, s)| f32::from(*s) * wave(turns(n))).sum::<f32>();
    by(f32::sin).hypot(by(f32::cos)) / sound.len() as f32
}

/// How far the tone has turned by its sample `n`.
fn turns(n: usize) -> f32 {
    (n % STEP) as f32 * TAU * TONE / RATE as f32
}
