//! Who holds a lane's owner lock, from the kernel rather than from the lock file's words, and
//! whether a process group is still the lane's tool (issue #772). A lane writes its id into its
//! owner lock only after it took it, so the file can still name the lane before it, whose id
//! may since name another process; `/proc/locks` names the process that holds the lock now.

use std::path::Path;

/// A file system as the kernel's lists name it: the major and the minor of its device.
#[cfg(target_os = "linux")]
type Device = (u64, u64);

/// The process that holds the flock on `lock`, as `/proc/locks` says, if one does.
#[cfg(target_os = "linux")]
pub(super) fn of(lock: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;

    let file = std::fs::File::open(lock).ok()?;
    let about = file.metadata().ok()?;
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    let told = (
        nix::sys::stat::major(about.dev()),
        nix::sys::stat::minor(about.dev()),
    );
    // A file system with volumes in it tells each file another device than the kernel lists
    // its locks under, which is the one its mount is listed under.
    let devices = mounted(&file).into_iter().chain([told]);
    devices
        .into_iter()
        .find_map(|device| holding(&locks, device, about.ino()))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn of(_lock: &Path) -> Option<u32> {
    None
}

/// The device of the mount an open file is on.
#[cfg(target_os = "linux")]
fn mounted(file: &std::fs::File) -> Option<Device> {
    use std::os::fd::AsRawFd as _;

    let about = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).ok()?;
    let mount = about
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    device_of(&mounts, mount.trim())
}

/// The device of a mount in `/proc/self/mountinfo` text: a line
/// `<mount> <parent> <major>:<minor> ...`, all of them decimal.
#[cfg(target_os = "linux")]
fn device_of(mounts: &str, mount: &str) -> Option<Device> {
    mounts.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let device = (fields.next()? == mount).then(|| fields.nth(1))??;
        let (major, minor) = device.split_once(':')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    })
}

/// The holder of a flock on the file of a device and inode `ino`, in `/proc/locks` text: a
/// line `N: FLOCK ADVISORY WRITE <pid> <major>:<minor>:<inode> 0 EOF`, the major and minor in
/// hexadecimal. A line of a process waiting for the lock (`->`) holds nothing.
#[cfg(target_os = "linux")]
fn holding(locks: &str, device: Device, ino: u64) -> Option<u32> {
    let wanted = (device.0, device.1, ino);
    locks.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.get(1) != Some(&"FLOCK") {
            return None;
        }
        let pid = fields.get(4)?.parse::<u32>().ok()?;
        let mut file = fields.get(5)?.split(':');
        let major = u64::from_str_radix(file.next()?, 16).ok()?;
        let minor = u64::from_str_radix(file.next()?, 16).ok()?;
        let inode = file.next()?.parse::<u64>().ok()?;
        ((major, minor, inode) == wanted).then_some(pid)
    })
}

/// Whether `group` is a process group whose leader is still a child of the lane's process
/// `lane`: the tool the lane started and has not reaped. A leader not yet reaped keeps its id,
/// so it names that tool and nothing else; a group whose leader the lane reaped is left alone,
/// as its id may since name another process.
pub(super) fn leads_for(group: u32, lane: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{group}/stat"))
        .ok()
        .is_some_and(|stat| parent_and_group(&stat) == Some((lane, group)))
}

/// The parent and the group of a process, from its `/proc/<pid>/stat` text: the fields after
/// the command's closing parenthesis are its state, its parent and its group.
fn parent_and_group(stat: &str) -> Option<(u32, u32)> {
    let (_, after) = stat.rsplit_once(')')?;
    let mut fields = after.split_whitespace().skip(1);
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    Some((parent, group))
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{device_of, holding, of, parent_and_group};

    #[test]
    fn the_holder_is_found_on_the_file_system_the_lock_is_on() {
        let name = format!("clarp-holder-{}.lock", std::process::id());
        let path = std::env::temp_dir().join(name);
        let file = std::fs::File::create(&path).unwrap();
        assert_eq!(of(&path), None);
        let held = nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusive).unwrap();
        assert_eq!(of(&path), Some(std::process::id()));
        drop(held);
        std::fs::remove_file(&path).unwrap();
        // The device is the mount's own, not the one of the mount it is in.
        let mounts =
            "36 25 0:31 /@home /home rw - btrfs /dev/dm-0 rw\n25 1 0:29 / / rw - btrfs x rw";
        assert_eq!(device_of(mounts, "36"), Some((0, 31)));
        assert_eq!(device_of(mounts, "31"), None);
    }

    #[test]
    fn the_holder_of_a_lanes_lock_is_read_from_the_kernels_list() {
        let dev = (0x103, 0x2);
        let locks = "\
1: POSIX  ADVISORY  WRITE 900 103:02:77 0 EOF
2: FLOCK  ADVISORY  WRITE 4242 103:02:131 0 EOF
2: -> FLOCK  ADVISORY  WRITE 5151 103:02:131 0 EOF
3: FLOCK  ADVISORY  WRITE 6262 103:03:131 0 EOF
4: FLOCK  ADVISORY  READ 7373 103:02:999 0 EOF
";
        assert_eq!(holding(locks, dev, 131), Some(4242));
        // Another device's file of the same inode, a POSIX lock, or no line: no holder.
        assert_eq!(holding(locks, (0x103, 0x4), 131), None);
        assert_eq!(holding(locks, dev, 77), None);
        assert_eq!(holding(locks, dev, 5), None);
        assert_eq!(holding("", dev, 131), None);
        // A shared flock is held too.
        assert_eq!(holding(locks, dev, 999), Some(7373));
    }

    #[test]
    fn a_processs_parent_and_group_are_read_past_its_command() {
        // A command may hold spaces and parentheses of its own.
        let stat = "4321 (codex (app) x) S 1234 4321 4321 0 -1 4194560 0 0";
        assert_eq!(parent_and_group(stat), Some((1234, 4321)));
        assert_eq!(parent_and_group("garbage"), None);
    }
}
