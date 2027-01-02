//! Sound in files that hold exactly what was heard: whole numbers of 16 bits, one voice, at the
//! rate of [`RATE`].
use crate::{PER_MS, RATE};
use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream, StreamInfo};
use flacenc::config::Encoder;
use flacenc::encode_fixed_size_frame;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};
use std::fmt::Debug;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// How many samples are packed together.
const BLOCK: usize = 4_096;
/// How long that is.
pub const BLOCK_MS: i64 = BLOCK as i64 / PER_MS;

fn failed(err: impl Debug) -> io::Error {
    io::Error::other(format!("{err:?}"))
}

/// Writes a file as the sound comes. All of an hour at once would fill a small machine.
pub struct Writer {
    file: File,
    config: Verified<Encoder>,
    block: (FrameBuf, Context),
    info: StreamInfo,
}

impl Writer {
    /// A new file, which nobody else on this machine reads.
    pub fn begin(path: &Path) -> io::Result<Self> {
        let config = Encoder::default().into_verified();
        let config = config.map_err(|(_, err)| failed(err))?;
        let block = FrameBuf::with_size(1, BLOCK).map_err(failed)?;
        let info = StreamInfo::new(RATE as usize, 1, 16).map_err(failed)?;
        let mut options = OpenOptions::new();
        let options = options.create_new(true).write(true).mode(0o600);
        let mut writer = Self {
            file: options.open(path)?,
            config,
            block: (block, Context::new(16, 1)),
            info,
        };
        // It takes its place now. What stands in it is known at the end.
        writer.head()?;
        Ok(writer)
    }

    fn head(&mut self) -> io::Result<()> {
        let mut bytes = ByteSink::new();
        let head = Stream::with_stream_info(self.info.clone());
        head.write(&mut bytes).map_err(failed)?;
        self.file.write_all(bytes.as_slice())
    }

    /// Goes on with this. Only what comes last may end within a block.
    pub fn add(&mut self, samples: &[i16]) -> io::Result<()> {
        for block in samples.chunks(BLOCK) {
            let block: Vec<i32> = block.iter().map(|one| i32::from(*one)).collect();
            self.block.fill_interleaved(&block).map_err(failed)?;
            let (sound, so_far) = &self.block;
            let number = so_far.current_frame_number().unwrap_or_default();
            let frame = encode_fixed_size_frame(&self.config, sound, number, &self.info);
            let frame = frame.map_err(failed)?;
            self.info.update_frame_info(&frame);
            let mut bytes = ByteSink::new();
            frame.write(&mut bytes).map_err(failed)?;
            self.file.write_all(bytes.as_slice())?;
        }
        Ok(())
    }

    /// All of it is on the disk when this returns.
    pub fn finish(mut self) -> io::Result<()> {
        // That the last one is shorter is no news to whoever reads it.
        self.info.set_block_sizes(BLOCK, BLOCK).map_err(failed)?;
        self.info.set_md5_digest(&self.block.1.md5_digest());
        self.file.rewind()?;
        self.head()?;
        self.file.sync_all()
    }
}

/// Reads a file of this kind, and no other.
pub fn read(path: &Path) -> io::Result<Vec<i16>> {
    let wrong = |err| io::Error::new(ErrorKind::InvalidData, err);
    let mut reader = claxon::FlacReader::new(BufReader::new(File::open(path)?)).map_err(wrong)?;
    let info = reader.streaminfo();
    if (info.sample_rate, info.channels, info.bits_per_sample) != (RATE, 1, 16) {
        return Err(io::Error::new(ErrorKind::InvalidData, "other sound"));
    }
    let samples = reader.samples().map(|one| {
        let one = one.map_err(wrong)?;
        i16::try_from(one).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
    });
    samples.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::tests::Here;
    use crate::tone::Tone;
    use flacenc::source::MemSource;

    /// What the library makes of all of it at once. It counts the last block among the others, which
    /// the format does not.
    fn at_once(sound: &[i16]) -> Vec<u8> {
        let samples: Vec<i32> = sound.iter().map(|one| i32::from(*one)).collect();
        let samples = MemSource::from_samples(&samples, 1, 16, RATE as usize);
        let config = Encoder::default().into_verified().unwrap();
        let stream = flacenc::encode_with_fixed_block_size(&config, samples, BLOCK);
        let (mut stream, mut bytes) = (stream.unwrap(), ByteSink::new());
        let info = stream.stream_info_mut();
        info.set_block_sizes(BLOCK, BLOCK).unwrap();
        stream.write(&mut bytes).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn a_file_that_is_written_as_the_sound_comes_is_like_one_that_is_made_at_once() {
        let here = Here::new();
        let path = here.0.join("sound.flac");
        let sound: Vec<i16> = Tone::new(440.0, 0.3).take(BLOCK * 7 + 1_000).collect();
        let mut writer = Writer::begin(&path).unwrap();
        for some in sound.chunks(BLOCK * 3) {
            writer.add(some).unwrap();
        }
        writer.finish().unwrap();
        assert!(std::fs::read(&path).unwrap() == at_once(&sound), "another");
        assert!(read(&path).unwrap() == sound, "the sound is another");
    }
}
