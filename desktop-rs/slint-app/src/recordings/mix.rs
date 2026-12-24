// Linux systems with PulseAudio or PipeWire's Pulse server expose the default
// output as a monitor. Only open it after explicit opt-in for this meeting.
use std::{
    io::{BufReader, Read},
    process::{Child, ChildStdout, Command, Stdio},
};
pub(super) struct Mixed {
    process: Child,
    samples: BufReader<ChildStdout>,
}
impl Mixed {
    pub fn open() -> Result<Self, String> {
        let mut process = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "pulse",
                "-i",
                "default",
                "-f",
                "pulse",
                "-i",
                "@DEFAULT_MONITOR@",
                "-filter_complex",
                "amix=inputs=2:duration=shortest",
                "-ar",
                "24000",
                "-ac",
                "1",
                "-f",
                "s16le",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .spawn()
            // i18n: Meetings, error when the computer's own sound can't be recorded; FFmpeg and PulseAudio are programs
            .map_err(|_| clarp_core::tr!("System audio requires FFmpeg and PulseAudio"))?;
        let samples = BufReader::new(process.stdout.take().unwrap());
        Ok(Self { process, samples })
    }
}
impl Iterator for Mixed {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let mut b = [0; 2];
        self.samples.read_exact(&mut b).ok()?;
        Some(f32::from(i16::from_le_bytes(b)) / 32768.)
    }
}
impl Drop for Mixed {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
