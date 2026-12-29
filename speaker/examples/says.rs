//! Says a text through the speakers of the desktop, `just says`, or writes its sound into a folder that an image is
//! to bring, `just renders`, and plays nothing.

use std::{env, error::Error, fs, path::Path, sync::mpsc, thread, time::Instant};

use pulse::Player;
use qdos::apps::{Name, is_sound};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use speaker::{KEEP_SOUND_MAX, RATE, Speaker, Utterance, Voice, name};

const VOICES: [(&str, Voice); 5] = [
    ("plain", Voice::Plain),
    ("calm", Voice::Calm),
    ("light", Voice::Light),
    ("deep", Voice::Deep),
    ("thin", Voice::Thin),
];

const USAGE: &str = "Usage: says <the models' folder> <voice> <text> [<app> <folder>]";

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [models, voice, text, to @ ..] = &args[..] else { return Err(USAGE.into()) };
    let names = VOICES.map(|(name, _)| name).join(", ");
    let (_, voice) = VOICES.iter().find(|(name, _)| name == voice).ok_or(format!("the voices are {names}"))?;
    let speaker = Speaker::load(Path::new(models))?;
    match to {
        [] => play(&speaker, *voice, text),
        [app, folder] => {
            let app = Name::try_from(app.clone())?;
            let what = Utterance { app: (&*app).into(), voice: *voice, text: text.clone().try_into()? };
            let file = Path::new(folder).join(name(&what));
            let sound = speaker.say(text, *voice, KEEP_SOUND_MAX)?.collect::<Result<Vec<_>, _>>()?.concat();
            let long = sound.len() as f32 / RATE as f32;
            let sound: Vec<_> = sound.iter().flat_map(|sample| sample.to_le_bytes()).collect();
            if !is_sound(sound.len() as u64) {
                return Err(format!("{long:.1} s is too long for a device, or nothing to hear").into());
            }
            fs::create_dir_all(folder)?;
            fs::write(&file, sound)?;
            Ok(println!("{}: {long:.1} s", file.display()))
        }
        _ => Err(USAGE.into()),
    }
}

fn play(speaker: &Speaker, voice: Voice, text: &str) -> Result<(), Box<dyn Error>> {
    let asked = Instant::now();
    let sounds = speaker.say(text, voice, usize::MAX)?;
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
