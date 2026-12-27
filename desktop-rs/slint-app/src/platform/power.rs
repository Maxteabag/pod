//! Whether the machine runs on its battery, for the animation clock. Linux
//! only: elsewhere it counts as plugged in. The kernel's files are read off
//! the UI thread (some answer only after asking the battery's controller),
//! and only while something animates.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON_BATTERY: AtomicBool = AtomicBool::new(false);
const LOOK_AGAIN: Duration = Duration::from_secs(20);

thread_local! {
    static LOOKED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// What was last read; looks again in the background when that is old.
pub fn on_battery() -> bool {
    if cfg!(target_os = "linux") && LOOKED.with(Cell::get).is_none_or(|at| at.elapsed() >= LOOK_AGAIN) {
        LOOKED.with(|l| l.set(Some(Instant::now())));
        super::runtime::handle().spawn_blocking(|| {
            ON_BATTERY.store(read(std::path::Path::new("/sys/class/power_supply")), Ordering::Relaxed);
        });
    }
    ON_BATTERY.load(Ordering::Relaxed)
}

/// A battery of the machine itself discharges and no charger is on. A
/// mouse's or keyboard's battery (`scope` "Device") says nothing about it.
fn read(supplies: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(supplies) else { return false };
    let mut discharging = false;
    for supply in entries.flatten().map(|entry| entry.path()) {
        let word = |name: &str| std::fs::read_to_string(supply.join(name)).map(|text| text.trim().to_owned()).unwrap_or_default();
        if word("scope") == "Device" {
            continue;
        }
        match word("type").as_str() {
            "Battery" => discharging |= word("status") == "Discharging",
            _ if word("online") == "1" => return false,
            _ => {}
        }
    }
    discharging
}

#[cfg(test)]
mod tests {
    use super::read;

    fn supplies(of: &[(&str, &[(&str, &str)])]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (name, files) in of {
            let folder = root.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            for (file, text) in *files {
                std::fs::write(folder.join(file), format!("{text}\n")).unwrap();
            }
        }
        root
    }

    #[test]
    fn only_the_machines_own_battery_without_a_charger_counts() {
        let unplugged = ("AC", &[("type", "Mains"), ("online", "0")][..]);
        let plugged = ("AC", &[("type", "Mains"), ("online", "1")][..]);
        let draining = ("BAT0", &[("type", "Battery"), ("status", "Discharging")][..]);
        let full = ("BAT0", &[("type", "Battery"), ("status", "Not charging")][..]);
        let mouse = ("hidpp_battery_0", &[("type", "Battery"), ("scope", "Device"), ("status", "Discharging")][..]);
        assert!(read(supplies(&[unplugged, draining]).path()));
        assert!(read(supplies(&[draining]).path()));
        // On a charger too weak to hold the charge, it is plugged in.
        assert!(!read(supplies(&[plugged, draining]).path()));
        assert!(!read(supplies(&[plugged, full, mouse]).path()));
        assert!(!read(supplies(&[mouse]).path()), "a desktop computer with a wireless mouse");
        assert!(!read(std::path::Path::new("/nonexistent")));
    }
}
