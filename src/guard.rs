//! Closes the network of a room to people, with the packet filter of the core.
//!
//! While there are bans, only those whose passport has been checked are let in: a banned one
//! who comes back with another address is a stranger until then. Both directions are closed,
//! because the filter takes packets for answers when a game here has sent something first.

use std::{io::Write, net::Ipv4Addr, path::Path, process::Stdio};

use crate::{passport, platform};

/// Who may exchange packets with this computer, sorted. `None` means everybody.
pub type Allowed = Option<Vec<Ipv4Addr>>;

/// Values of the core.
const INBOUND: u8 = 1;
const OUTBOUND: u8 = 2;
const ALLOW: u8 = 1;
const DROP: u8 = 2;
const ANY: u8 = 5;
const UDP: u8 = 2;

/// The filter as a part of the core's config. `subnet` looks like 10.64.1.0/24.
pub fn config(allowed: &Allowed, subnet: &str) -> String {
    let mut text = String::from("\n[acl.acl_v1]\n");
    for (name, direction, side) in [
        ("in", INBOUND, "source_ips"),
        ("out", OUTBOUND, "destination_ips"),
    ] {
        let default = if allowed.is_some() { DROP } else { ALLOW };
        text += &format!(
            "\n[[acl.acl_v1.chains]]\nname = \"{name}\"\nchain_type = {direction}\n\
             enabled = true\ndefault_action = {default}\n"
        );
        let Some(allowed) = allowed else { continue };
        // Otherwise nobody could ever show a passport.
        let ports = format!("ports = [\"{}\"]", passport::PORT);
        text += &rule("passport", 200, UDP, &ports);
        let mut addresses: Vec<String> = allowed.iter().map(|ip| format!("{ip}/32")).collect();
        if direction == OUTBOUND {
            // Games look for each other this way, and it has no single receiver.
            let everybody = subnet.replace(".0/24", ".255/32");
            addresses.extend([everybody, "255.255.255.255/32".into(), "224.0.0.0/4".into()]);
        }
        if !addresses.is_empty() {
            let addresses = format!("{side} = {addresses:?}");
            text += &rule("friends", 100, ANY, &addresses);
        }
    }
    text
}

fn rule(name: &str, priority: u32, protocol: u8, what: &str) -> String {
    format!(
        "\n[[acl.acl_v1.chains.rules]]\nname = \"{name}\"\npriority = {priority}\n\
         enabled = true\nprotocol = {protocol}\naction = {ALLOW}\n{what}\n"
    )
}

/// Gives the filter to a running core. Says whether the core has taken it.
pub fn apply(cli: &Path, rpc: &str, file: &Path, allowed: &Allowed, subnet: &str) -> bool {
    let written = platform::private_file(file)
        .and_then(|mut file| file.write_all(config(allowed, subnet).as_bytes()));
    if written.is_err() {
        return false;
    }
    let mut command = std::process::Command::new(cli);
    platform::hide_console(&mut command);
    let status = command
        .args(["-p", rpc, "acl", "set"])
        .arg(format!("@{}", file.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    status.is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_bans_nothing_is_closed() {
        let text = config(&None, "10.64.1.0/24");
        assert_eq!(text.matches("default_action = 1").count(), 2);
        assert!(!text.contains("rules"));
    }

    #[test]
    fn with_bans_only_checked_friends_pass() {
        let text = config(&Some(vec![Ipv4Addr::new(10, 64, 1, 7)]), "10.64.1.0/24");
        assert_eq!(text.matches("default_action = 2").count(), 2);
        assert_eq!(text.matches("ports = [\"11019\"]").count(), 2);
        assert!(text.contains("source_ips = [\"10.64.1.7/32\"]"));
        assert!(text.contains(
            "destination_ips = [\"10.64.1.7/32\", \"10.64.1.255/32\", \"255.255.255.255/32\", \"224.0.0.0/4\"]"
        ));
        // An empty list would mean everybody.
        let nobody = config(&Some(Vec::new()), "10.64.1.0/24");
        assert!(!nobody.contains("source_ips"));
        assert_eq!(nobody.matches("name = \"friends\"").count(), 1);
    }
}
