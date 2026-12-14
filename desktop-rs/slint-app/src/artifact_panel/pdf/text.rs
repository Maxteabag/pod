//! Text belongs to one open navigator, never to the preview LRU. Only the
//! worker locks the cache, opens the selected file or scans its contents.
use std::fs::File;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use clarp_core::text::ReportFind;

use super::{ACTIVE, Kind, LocalFile, MAX_INLINE_PDF_PAGES, Ticket};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(8);

enum Cache {
    Unread,
    Unavailable,
    Pages(Vec<String>),
}

pub(in crate::artifact_panel) struct PreviewText {
    ticket: Ticket,
    file: Option<Weak<LocalFile>>,
    cache: Mutex<Cache>,
}

impl PreviewText {
    pub(in crate::artifact_panel) fn new() -> Option<Self> {
        ACTIVE.with_borrow(|slot| {
            let active = slot.as_ref().filter(|a| a.selection.kind == Kind::Pdf)?;
            Some(Self {
                ticket: Arc::downgrade(&active.ticket),
                file: active.file.as_ref().map(Arc::downgrade),
                cache: Mutex::new(Cache::Unread),
            })
        })
    }

    pub(in crate::artifact_panel) fn find(
        &self,
        count: usize,
        text: &str,
        cancelled: &AtomicBool,
    ) -> Option<Vec<(usize, String)>> {
        let retired = || cancelled.load(Ordering::Acquire) || self.ticket.strong_count() == 0;
        let mut cache = self.cache.lock().ok()?;
        if retired() || !(1..=MAX_INLINE_PDF_PAGES).contains(&count) {
            return None;
        }
        if matches!(*cache, Cache::Unread) {
            let file = self.file.as_ref()?.upgrade()?;
            let pages = extract(&file, count, retired);
            // An interrupted read must not poison the next query.
            if retired() {
                return None;
            }
            *cache = pages.map_or(Cache::Unavailable, Cache::Pages);
        }
        let Cache::Pages(pages) = &*cache else {
            return None;
        };
        if pages.len() != count {
            return None;
        }
        let query = ReportFind::new(text)?;
        let mut hits = Vec::new();
        for (index, page) in pages.iter().enumerate() {
            if retired() {
                return None;
            }
            if let Some(excerpt) = query.excerpt(0, page) {
                hits.push((index, excerpt));
            }
        }
        Some(hits)
    }
}

// Poppler terminates every page with a form feed, including blank pages.
// Reject incomplete output instead of shifting matches onto the wrong page.
fn read_pages(output: impl Read, count: usize) -> Option<Vec<String>> {
    let mut text = String::new();
    output
        .take(MAX_TEXT as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MAX_TEXT
        || !text.ends_with('\x0c')
        || text.matches('\x0c').count() != count
        || text.trim().is_empty()
    {
        return None;
    }
    Some(text.split_terminator('\x0c').map(str::to_owned).collect())
}

// An external viewer may replace or edit the private file. The raster
// still shows the original pages. A later Find must not switch editions.
fn unchanged(snapshot: &std::fs::Metadata, input: &File) -> bool {
    let Ok(current) = input.metadata() else {
        return false;
    };
    if !current.is_file()
        || snapshot.len() != current.len()
        || snapshot.modified().ok() != current.modified().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        snapshot.dev() == current.dev()
            && snapshot.ino() == current.ino()
            && snapshot.ctime() == current.ctime()
            && snapshot.ctime_nsec() == current.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        snapshot.created().ok() == current.created().ok()
    }
}

fn extract(file: &LocalFile, count: usize, retired: impl Fn() -> bool) -> Option<Vec<String>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        // An external viewer can also have this file. Never follow a
        // replacement symlink or block opening a substituted pipe.
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let input = options.open(&file.path).ok()?;
    let snapshot = file.published.as_ref()?;
    if retired() || !unchanged(snapshot, &input) {
        return None;
    }
    let pages = extract_poppler(&input, count, &retired);
    #[cfg(target_os = "macos")]
    let pages = pages.or_else(|| {
        use std::io::Seek;

        if retired() || !unchanged(snapshot, &input) {
            return None;
        }
        // A failed converter may have advanced the shared file offset.
        let mut input = &input;
        input.rewind().ok()?;
        let mut bytes = Vec::new();
        input.take(snapshot.len()).read_to_end(&mut bytes).ok()?;
        if retired() || !unchanged(snapshot, input) {
            return None;
        }
        macos::extract(&bytes, count, &retired)
    });
    pages.filter(|_| unchanged(snapshot, &input))
}

fn extract_poppler(input: &File, count: usize, retired: impl Fn() -> bool) -> Option<Vec<String>> {
    // A renderer wrapper can return while a descendant still holds
    // stdout. On Unix the supervisor can shut down the reader on timeout.
    #[cfg(unix)]
    let (reader, writer) = std::os::unix::net::UnixStream::pair().ok()?;
    #[cfg(unix)]
    let stop = reader.try_clone().ok()?;

    let spawn = |program: &str| {
        #[cfg(unix)]
        let output = Stdio::from(std::os::fd::OwnedFd::from(writer.try_clone()?));
        #[cfg(not(unix))]
        let output = Stdio::piped();
        Command::new(program)
            .args(["-f", "1", "-l"])
            .arg(count.to_string())
            .args(["-enc", "UTF-8", "-", "-"])
            .stdin(input.try_clone()?)
            .stdout(output)
            .stderr(Stdio::null())
            .spawn()
    };
    // Neither the local path nor the user's query goes into argv.
    let child = spawn("pdftotext");
    #[cfg(target_os = "macos")]
    let child = child
        .or_else(|_| spawn("/opt/homebrew/bin/pdftotext"))
        .or_else(|_| spawn("/usr/local/bin/pdftotext"));
    let mut child = child.ok()?;
    #[cfg(unix)]
    drop(writer);
    #[cfg(windows)]
    return windows::collect(&mut child, count, retired, EXTRACT_TIMEOUT);

    #[cfg(not(windows))]
    std::thread::scope(|scope| {
        use std::sync::mpsc;

        let start = std::time::Instant::now();
        // Supervise the process even while a silent child blocks the pipe.
        let (send, receive) = mpsc::sync_channel(1);
        #[cfg(not(unix))]
        let reader = child.stdout.take().expect("piped stdout");
        let _reader = std::thread::Builder::new().spawn_scoped(scope, move || {
            if let Some(text) = read_pages(reader, count) {
                let _ = send.send(text);
            }
        });
        let mut pages = None;
        while !retired() && start.elapsed() < EXTRACT_TIMEOUT {
            if pages.is_none() {
                match receive.recv_timeout(Duration::from_millis(15)) {
                    Ok(text) => pages = Some(text),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return pages.filter(|_| status.success());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(_) => break,
            }
        }
        #[cfg(unix)]
        let _ = stop.shutdown(std::net::Shutdown::Read);
        let _ = child.kill();
        let _ = child.wait();
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn pdfkit_extracts_searchable_text_and_keeps_blank_page_indices() {
        let bytes = super::super::raster::native_test_pdf();
        let pages = macos::extract(&bytes, 2, &|| false).unwrap();
        assert!(pages[0].contains("Native PDF"));
        assert!(pages[1].is_empty());
    }

    #[test]
    fn only_the_mounted_file_can_supply_text() {
        let file = tempfile::tempfile().unwrap();
        let original = file.metadata().unwrap();
        assert!(unchanged(&original, &file));
        #[cfg(unix)]
        assert!(!unchanged(&original, &tempfile::tempfile().unwrap()));
        file.set_len(64).unwrap();
        assert!(!unchanged(&original, &file));
    }

    #[test]
    fn missing_blank_partial_or_oversize_output_is_not_a_negative_match() {
        for bytes in [
            b"" as &[u8],
            b" \n\x0c\x0c",
            b"one\x0c",
            b"one\x0ctwo",
            b"one\x0ctwo\x0c\x0c",
            b"\xff\x0c\x0c",
        ] {
            assert!(read_pages(bytes, 2).is_none());
        }
        let mut large = std::io::repeat(b'x').take(MAX_TEXT as u64 + 10);
        assert!(read_pages(&mut large, 1).is_none());
        assert_eq!(large.limit(), 9);
    }

    #[test]
    fn page_indices_survive_blanks_and_repeated_queries_but_not_retirement() {
        let ticket = Arc::new(());
        let pages = read_pages("one\x0c\x0cÆØÅ.* twice ÆØÅ.*\x0c".as_bytes(), 3).unwrap();
        let text = PreviewText {
            ticket: Arc::downgrade(&ticket),
            file: None,
            cache: Mutex::new(Cache::Pages(pages)),
        };
        let stop = AtomicBool::new(false);
        assert_eq!(
            text.find(3, "æøå.*", &stop).unwrap(),
            [(2, "ÆØÅ.* twice ÆØÅ.*".to_owned())]
        );
        assert!(text.find(3, "o.*e", &stop).unwrap().is_empty());
        assert_eq!(text.find(3, "ONE", &stop).unwrap()[0].0, 0);
        assert!(text.find(2, "one", &stop).is_none());
        assert!(text.find(MAX_INLINE_PDF_PAGES + 1, "one", &stop).is_none());
        assert!(text.find(3, "one", &AtomicBool::new(true)).is_none());
        drop(ticket);
        assert!(text.find(3, "one", &stop).is_none());
    }
}
