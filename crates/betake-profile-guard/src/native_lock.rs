use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;

use rustix::fs::{FlockOperation, Mode, OFlags, fcntl_lock, open};
use rustix::io::Errno;

use crate::host::hostname;
use crate::probe::ProcessProbe;
use crate::python::parse_int;

const PARENT_LOCK: &str = ".parentlock";
const LEGACY_LOCK: &str = "lock";
const OBSOLETE_MARK: char = '+';
const LOCKING_UNSUPPORTED: [Errno; 5] = [
    Errno::INVAL,
    Errno::NOLCK,
    Errno::NOSYS,
    Errno::NOTSUP,
    Errno::OPNOTSUPP,
];

pub(crate) fn native_lock_is_safe(profile_dir: &Path, probe: &impl ProcessProbe) -> bool {
    let parent_lock = profile_dir.join(PARENT_LOCK);
    match fs::symlink_metadata(&parent_lock) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return symlink_is_safe_stale(&parent_lock, false, probe);
        }
        Ok(metadata) if !metadata.is_file() => return false,
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    let Ok(descriptor) = open(
        &parent_lock,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    ) else {
        return false;
    };
    let acquired = match fcntl_lock(&descriptor, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => true,
        Err(error) if LOCKING_UNSUPPORTED.contains(&error) => false,
        Err(_) => return false,
    };
    let legacy_lock = profile_dir.join(LEGACY_LOCK);
    let safe = match fs::symlink_metadata(&legacy_lock) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            symlink_is_safe_stale(&legacy_lock, acquired, probe)
        }
        Ok(_) => false,
        Err(error) => error.kind() == ErrorKind::NotFound,
    };
    if acquired {
        let _ = fcntl_lock(&descriptor, FlockOperation::NonBlockingUnlock);
    }
    safe
}

fn symlink_is_safe_stale(path: &Path, obsolete_is_stale: bool, probe: &impl ProcessProbe) -> bool {
    let Ok(target) = fs::read_link(path) else {
        return false;
    };
    let Some((host, raw_pid)) = target.to_str().and_then(|target| target.rsplit_once(':')) else {
        return false;
    };
    let obsolete = raw_pid.starts_with(OBSOLETE_MARK);
    let Some(pid) = parse_int(raw_pid.strip_prefix(OBSOLETE_MARK).unwrap_or(raw_pid)) else {
        return false;
    };
    let Ok(address) = host.parse::<IpAddr>() else {
        return false;
    };
    if pid <= 0 || !local_addresses().contains(&address) {
        return false;
    }
    if obsolete && obsolete_is_stale {
        return true;
    }
    i32::try_from(pid).is_ok_and(|pid| !probe.exists(pid))
}

fn local_addresses() -> Vec<IpAddr> {
    let mut addresses = vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    let resolved = hostname().and_then(|name| (name.as_str(), 0).to_socket_addrs().ok());
    for address in resolved.into_iter().flatten() {
        match address {
            SocketAddr::V4(address) => addresses.push(IpAddr::V4(*address.ip())),
            SocketAddr::V6(address) if address.scope_id() == 0 => {
                addresses.push(IpAddr::V6(*address.ip()));
            }
            SocketAddr::V6(_) => {}
        }
    }
    addresses
}
