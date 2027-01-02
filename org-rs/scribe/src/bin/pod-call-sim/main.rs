//! `pod-call-sim`: one person on one device, for tests. It signs in with a code, uses the routes
//! that an app uses, and may do nothing that an app may not. It takes JSON lines on its input and
//! writes JSON lines, each with the time. It never writes a way into a call there.
mod person;
mod server;

use person::Person;
use pod_org_scribe::peer::Tones;
use server::Server;
use std::path::PathBuf;
use std::process;

const USAGE: &str = "\
usage: pod-call-sim --server URL --number N --tone HZ --hears HZ [--noise LOUDNESS]
                    [--speech DIR] [--session FILE] [--media-url URL]

  --number     what its pictures say, 1 to 255
  --tone       the tone that it sends all the time, by which others know its sound
  --hears      the tone of the one that it listens to
  --noise      how loud it is in its room, where 1 is as loud as it can be
  --speech     where the lines are that it can say, as LINE.flac
  --session    where it keeps its session, to go on after it was killed
  --media-url  where it reaches the media server, if not where the server says

  {\"do\":\"sign_in\",\"code\":\"...\",\"device_name\":\"...\"}    {\"do\":\"listen\"}
  {\"do\":\"call\",\"room_id\":\"...\",\"media\":\"audio|video\"}  {\"do\":\"answer|decline|cancel|end|join\",\"call_id\":\"...\"}
  {\"do\":\"consent\",\"answer\":\"yes|no|withdrawn\"}         {\"do\":\"signs\",\"on\":false}
  {\"do\":\"speak\",\"line\":\"alice-01\"}                     {\"do\":\"mute|camera\",\"on\":true}
  {\"do\":\"measure\"}  {\"do\":\"path\"}  {\"do\":\"leave\"}  {\"do\":\"quit\"}
  {\"do\":\"hush\",\"on\":true}  sends nothing but words from its next call on, as from a quiet room
  {\"do\":\"request\",\"method\":\"GET\",\"path\":\"/v1/dms\"}
  {\"do\":\"download\",\"path\":\"...\",\"file\":\"...\"}  writes what it gets into this file
  {\"do\":\"lose\",\"file\":\"...\"}      writes another way into its call into this file
  {\"do\":\"break_in\",\"file\":\"...\"}  goes by a way that it found in a file, whoever it is for";

fn person(mut args: impl Iterator<Item = String>) -> Result<Person, String> {
    let (mut at, mut number, mut own, mut theirs) = (None, None, None, None);
    let (mut speech, mut session, mut media_url) = (None, None, None);
    let mut noise = 0.0;
    while let Some(name) = args.next() {
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        let float = || value.parse::<f32>().map_err(|err| format!("{name}: {err}"));
        match name.as_str() {
            "--server" => at = Some(value),
            "--number" => number = Some(value.parse().map_err(|err| format!("{name}: {err}"))?),
            "--tone" => own = Some(float()?),
            "--hears" => theirs = Some(float()?),
            "--noise" => noise = float()?,
            "--speech" => speech = Some(PathBuf::from(value)),
            "--session" => session = Some(PathBuf::from(value)),
            "--media-url" => media_url = Some(value),
            _ => return Err(format!("{name} is unknown")),
        }
    }
    let missing = |name: &str| format!("{name} is missing");
    let server = Server::new(&at.ok_or_else(|| missing("--server"))?, session)?;
    let tones = Tones {
        own: Some(own.ok_or_else(|| missing("--tone"))?),
        theirs: theirs.ok_or_else(|| missing("--hears"))?,
        noise,
    };
    let number = number.ok_or_else(|| missing("--number"))?;
    Ok(Person::new(server, number, tones, speech, media_url))
}

#[tokio::main]
async fn main() {
    match person(std::env::args().skip(1)) {
        // Whoever returned from here would wait for a thread of the library that hangs.
        Ok(person) => {
            person.live().await;
            process::exit(0)
        }
        Err(why) => {
            eprintln!("{why}\n\n{USAGE}");
            process::exit(2)
        }
    }
}
