//! Announces the app on the local network as `<name>.local` (multicast DNS), so a phone can open
//! `http://xdcc.local:8080` without knowing the IP address. Needs no root and no avahi: the
//! responder lives inside the app and runs alongside an existing avahi/Bonjour daemon.

use anyhow::{Context, Result, bail};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

/// DNS label rules for the host name: 1-63 chars of a-z, 0-9 and '-', not starting/ending with '-'.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Interfaces that are never useful for a phone on the LAN (container bridges, VPN, ...).
fn is_virtual(name: &str) -> bool {
    [
        "docker",
        "br-",
        "veth",
        "virbr",
        "lxc",
        "lxd",
        "tun",
        "tap",
        "vbox",
        "vmnet",
        "tailscale",
        "wg",
        "zt",
    ]
    .iter()
    .any(|p| name.starts_with(p))
}

/// Start answering mDNS queries for `<name>.local` with this machine's LAN addresses.
/// Keep the returned daemon alive for as long as the name should be announced.
pub fn announce(name: &str, port: u16) -> Result<ServiceDaemon> {
    if !valid_name(name) {
        bail!("mdns.name '{name}' must be a DNS label: a-z, 0-9 and '-' (max 63 characters)");
    }
    let daemon = ServiceDaemon::new().context("start mDNS responder")?;
    // loopback and virtual interfaces would only confuse other devices with unreachable addresses
    daemon.disable_interface(IfKind::LoopbackV4).ok();
    daemon.disable_interface(IfKind::IPv6).ok();
    if let Ok(addrs) = if_addrs_names() {
        for n in addrs.into_iter().filter(|n| is_virtual(n)) {
            daemon.disable_interface(IfKind::Name(n)).ok();
        }
    }
    let host = format!("{name}.local.");
    let info = ServiceInfo::new(
        "_http._tcp.local.",
        name,
        &host,
        "",
        port,
        &[("path", "/")][..],
    )
    .context("build mDNS record")?
    .enable_addr_auto();
    daemon.register(info).context("register mDNS name")?;
    tracing::info!("mDNS: reachable as http://{name}.local:{port}/ on the local network");
    Ok(daemon)
}

/// Names of the network interfaces (from /sys/class/net; empty on systems without it).
fn if_addrs_names() -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_dir("/sys/class/net")?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_name_rules() {
        for ok in ["xdcc", "xdcc-hub", "a1", "x"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "x-",
            "XDCC",
            "xdcc.local",
            "xd cc",
            "x_y",
            "ä",
            &"a".repeat(64),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn virtual_interfaces_are_recognised() {
        for v in [
            "docker0",
            "br-5f43ca35c023",
            "veth1234",
            "virbr0",
            "tailscale0",
            "wg0",
        ] {
            assert!(is_virtual(v), "{v}");
        }
        for r in ["eno1", "wlp0s20f3", "eth0", "enp3s0", "wlan0"] {
            assert!(!is_virtual(r), "{r}");
        }
    }

    #[test]
    fn invalid_names_are_rejected_before_any_socket_is_opened() {
        assert!(announce("Bad Name", 8080).is_err());
    }
}
