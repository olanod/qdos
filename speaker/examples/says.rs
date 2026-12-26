//! Says a text through the speakers of the desktop: `just says`.

use std::{env, error::Error, path::Path, sync::mpsc, thread, time::Instant};

use pulse::Player;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use speaker::{RATE, Speaker, Voice};

const VOICES: [(&str, Voice); 5] = [
    ("plain", Voice::Plain),
    ("calm", Voice::Calm),
    ("light", Voice::Light),
    ("deep", Voice::Deep),
    ("thin", Voice::Thin),
];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [models, voice, text] = &args[..] else { return Err("Usage: says <the models' folder> <voice> <text>".into()) };
    let names = VOICES.map(|(name, _)| name).join(", ");
    let (_, voice) = VOICES.iter().find(|(name, _)| name == voice).ok_or(format!("the voices are {names}"))?;
    let speaker = Speaker::load(Path::new(models))?;
    let asked = Instant::now();
    let sounds = speaker.say(text, *voice, usize::MAX)?;
    let mut player = Player::start("A text", RATE as u32)?;
    thread::scope(|scope| {
        // The next is made while one plays.
        let (made, to_play) = mpsc::sync_channel(1);
        scope.spawn(move || sounds.map(|sound| made.send(sound)).take_while(Result::is_ok).count());
        for (i, sound) in to_play.iter().enumerate() {
            if i == 0 {
                println!("the first sound after {} ms", asked.elapsed().as_millis());
            }
            let sound = sound?;
            let mut rest = &sound[..];
            while !rest.is_empty() {
                match player.write(rest)? {
                    0 => wait(&player)?,
                    some => rest = &rest[some..],
                }
            }
        }
        Ok::<_, Box<dyn Error>>(())
    })?;
    while !player.is_done()? {
        wait(&player)?;
    }
    Ok(())
}

/// Until the sound server says something: it does several times a second while it plays.
fn wait(player: &Player) -> Result<(), Box<dyn Error>> {
    match poll(&mut [PollFd::new(player, PollFlags::IN)], Some(&Timespec { tv_sec: 3, tv_nsec: 0 }))? {
        0 => Err("the sound server says nothing more".into()),
        _ => Ok(()),
    }
}
