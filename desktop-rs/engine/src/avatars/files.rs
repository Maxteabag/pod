//! File opens on the two background portrait workers can fail while
//! a large roster is using all the available sockets.

use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// One per cropper or decoder. Share a deadline across a burst so the
/// queue cannot wait a whole media timeout for each individual file.
#[derive(Default)]
pub struct PortraitFiles {
    pressure: Option<Instant>,
}

impl PortraitFiles {
    /// For background file operations only. No sleeping on the UI thread.
    pub fn open<T>(&mut self, mut read: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            let result = read();
            if !result.as_ref().is_err_and(|e| clarp_net::descriptor_exhausted(e)) {
                self.pressure = None;
                return result;
            }
            let elapsed = self.pressure.get_or_insert_with(Instant::now).elapsed();
            if elapsed >= clarp_net::MEDIA_READ_TIMEOUT {
                return result;
            }
            let delay = elapsed.clamp(Duration::from_millis(1), super::HAND_OVER);
            std::thread::sleep(delay.min(clarp_net::MEDIA_READ_TIMEOUT - elapsed));
        }
    }

    /// Other sessions may see the file before this worker reports the
    /// result. Only publish a complete PNG, even on a shared URL.
    pub fn save(&mut self, path: &Path, png: &[u8]) -> io::Result<()> {
        let temporary = path.with_file_name(format!(".portrait-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = self.open(|| std::fs::File::create_new(&temporary))?;
        let result = file.write_all(png);
        drop(file);
        if let Err(e) = result.and_then(|()| std::fs::rename(&temporary, path)) {
            let _ = std::fs::remove_file(&temporary);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_keep_the_previous_source_until_a_complete_replacement_exists() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let source = root.join("source.png");
        let mut files = PortraitFiles::default();
        files.save(&source, b"first").unwrap();
        let mut original = std::fs::File::open(&source).unwrap();
        files.save(&source, b"second").unwrap();
        assert_eq!(io::read_to_string(&mut original).unwrap(), "first");
        assert_eq!(std::fs::read(&source).unwrap(), b"second");
        let blocked = root.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(files.save(&blocked, b"failure").is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
