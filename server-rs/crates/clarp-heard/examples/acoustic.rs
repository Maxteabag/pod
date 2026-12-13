//! Offline replay. Lengths on stdin are in samples, one per independent case.
use clarp_heard::vad::{Detector, Event, FRAME, PlaybackReference};
use std::{
    env,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let file = args.next().ok_or("missing audio")?;
    let mut narrowband = false;
    let mut continuous = false;
    for option in args {
        match option.as_str() {
            "--narrowband" if !narrowband => narrowband = true,
            "--continuous" if !continuous && file != "--stream" => continuous = true,
            _ => return Err("unexpected replay option".into()),
        }
    }
    if file == "--stream" {
        return stream(narrowband);
    }
    let mut audio = BufReader::new(File::open(file)?);
    let mut output = BufWriter::new(io::stdout().lock());
    for n in io::stdin().lines() {
        let len = n?.parse::<usize>()?;
        if len % FRAME != 0 {
            return Err("incomplete frame".into());
        }
        let mut vad = if narrowband {
            Detector::narrowband()
        } else {
            Detector::default()
        };
        let mut reference = PlaybackReference::default();
        let mut bytes = [0; FRAME * 8];
        for _ in 0..len / FRAME {
            audio.read_exact(&mut bytes)?;
            let mut frame = [0.0; FRAME];
            let mut far = [0.0; FRAME];
            for (i, pair) in bytes.as_chunks::<8>().0.iter().enumerate() {
                frame[i] = f32::from_le_bytes(pair[..4].try_into()?);
                far[i] = f32::from_le_bytes(pair[4..].try_into()?);
            }
            // Even a silent far end contributes time to the microphone
            // history. Delayed playback must not start with an empty window.
            let e = vad.process_with_playback(&frame, &far, &mut reference);
            let event = match e.event {
                Event::None => 0.0,
                Event::Start => 1.0,
                Event::End => -1.0,
            };
            for value in [
                event,
                e.power,
                e.fraction,
                e.periodicity,
                // The hold sweep needs the raw counter. Normal playback
                // comparisons use only evidence eligible for a faster pause.
                f32::from(if continuous {
                    e.voiced_ms
                } else {
                    e.confirmed_ms
                }),
            ] {
                output.write_all(&value.to_le_bytes())?;
            }
        }
    }
    if audio.read(&mut [0])? != 0 {
        return Err("extra audio".into());
    }
    output.flush()?;
    Ok(())
}

// One decision per frame with no output buffering, for paced latency probes.
fn stream(narrowband: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = io::stdout().lock();
    let mut detector = if narrowband {
        Detector::narrowband()
    } else {
        Detector::default()
    };
    let mut bytes = [0; FRAME * 4];
    let mut frame = [0.0; FRAME];
    while input.read(&mut bytes[..1])? != 0 {
        input.read_exact(&mut bytes[1..])?;
        for (sample, &data) in frame.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *sample = f32::from_le_bytes(data);
        }
        let edge = match detector.process(&frame).event {
            Event::None => 0,
            Event::Start => 1,
            Event::End => 2,
        };
        output.write_all(&[edge])?;
        output.flush()?;
    }
    Ok(())
}
