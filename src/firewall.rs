//! Finds out whether the firewall keeps friends out of the games on this computer.
//!
//! Only ufw on Linux is asked. On Windows the core opens the firewall for its adapter itself.

#[cfg(unix)]
pub use ufw::{blocks, open, state};

#[cfg(windows)]
pub fn blocks(_: &str) -> bool {
    false
}

#[cfg(windows)]
pub fn open() -> Result<bool, String> {
    Ok(true)
}

#[cfg(windows)]
pub fn state() -> &'static str {
    "открывает само ядро"
}

#[cfg(unix)]
mod ufw {
    use std::{
        fs,
        net::Ipv4Addr,
        path::{Path, PathBuf},
        process::Command,
    };

    /// Every adapter of the app starts with this, and "+" stands for the rest of the name.
    const ADAPTERS: &str = "cnct-+";

    /// `ip` is the address of this computer in the room.
    pub fn blocks(ip: &str) -> bool {
        let read = |path| fs::read_to_string(path).unwrap_or_default();
        if !refuses(&read("/etc/ufw/ufw.conf"), &read("/etc/default/ufw")) {
            return false;
        }
        match rules() {
            Some(rules) => !lets_in(&rules, ip),
            // Some systems show the rules only to root, so the app has to remember its own.
            None => !opened_file().exists(),
        }
    }

    /// Asks for the password of an administrator. `false` means the person changed their mind.
    pub fn open() -> Result<bool, String> {
        const FAILED: &str = "Не удалось открыть доступ в файрволе";
        let ufw = ["/usr/sbin/ufw", "/usr/bin/ufw", "/sbin/ufw"]
            .into_iter()
            .find(|path| Path::new(path).exists())
            .ok_or(FAILED)?;
        let status = Command::new("pkexec")
            .args([ufw, "allow", "in", "on", ADAPTERS])
            .status()
            .map_err(|_| FAILED)?;
        match status.code() {
            Some(0) => {
                let _ = fs::write(opened_file(), "");
                Ok(true)
            }
            Some(126) => Ok(false),
            _ => Err(FAILED.into()),
        }
    }

    /// One line for the report.
    pub fn state() -> &'static str {
        let read = |path| fs::read_to_string(path).unwrap_or_default();
        if !Path::new("/etc/ufw/ufw.conf").exists() {
            "ufw не установлен"
        } else if !refuses(&read("/etc/ufw/ufw.conf"), &read("/etc/default/ufw")) {
            "ufw не мешает"
        } else {
            match rules() {
                None => "ufw включён, правила видны только администратору",
                Some(rules) if lets_in(&rules, "10.64.0.1") => {
                    "ufw включён, сеть Connecticus разрешена"
                }
                Some(_) => "ufw включён, правила для адаптеров Connecticus нет",
            }
        }
    }

    fn rules() -> Option<String> {
        fs::read_to_string("/etc/ufw/user.rules").ok()
    }

    fn opened_file() -> PathBuf {
        crate::data_dir().join("firewall-opened")
    }

    /// Whether ufw is on and drops what no rule allows.
    fn refuses(config: &str, defaults: &str) -> bool {
        let value = |text: &str, key: &str| {
            text.lines()
                .filter_map(|line| line.trim().split_once('='))
                .rfind(|(name, _)| *name == key)
                .map(|(_, value)| value.trim_matches('"').to_lowercase())
        };
        value(config, "ENABLED").as_deref() == Some("yes")
            && value(defaults, "DEFAULT_INPUT_POLICY").as_deref() != Some("accept")
    }

    /// Looks for a rule that allows everything on our adapters or from the room's addresses.
    /// ufw describes each rule in a comment:
    /// `### tuple ### allow any any 0.0.0.0/0 any 0.0.0.0/0 in_cnct-+`
    fn lets_in(rules: &str, ip: &str) -> bool {
        rules
            .lines()
            .filter_map(|line| line.strip_prefix("### tuple ### "))
            .any(|rule| {
                let words: Vec<&str> = rule.split_whitespace().collect();
                let [action, "any", "any", to, "any", from, direction, ..] = words[..] else {
                    return false;
                };
                let adapter = direction.strip_prefix("in_");
                action.starts_with("allow")
                    && (adapter.is_some_and(|name| name.starts_with("cnct-"))
                        || direction == "in" && holds(to, ip) && holds(from, ip))
            })
    }

    /// Whether the network, written as `10.0.0.0/8`, holds the address.
    fn holds(network: &str, ip: &str) -> bool {
        let (base, bits) = network.split_once('/').unwrap_or((network, "32"));
        let (Ok(base), Ok(bits), Ok(ip)) = (
            base.parse::<Ipv4Addr>(),
            bits.parse::<u32>(),
            ip.parse::<Ipv4Addr>(),
        ) else {
            return false;
        };
        let differ = base.to_bits() ^ ip.to_bits();
        differ.checked_shr(32 - bits.min(32)).unwrap_or(0) == 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn knows_when_ufw_refuses() {
            let drop = "IPV6=yes\nDEFAULT_INPUT_POLICY=\"DROP\"\n";
            assert!(refuses("# comment\nENABLED=yes\n", drop));
            assert!(!refuses("ENABLED=no\n", drop));
            assert!(!refuses("", ""));
            assert!(!refuses("ENABLED=yes", "DEFAULT_INPUT_POLICY=\"ACCEPT\""));
        }

        #[test]
        fn finds_the_rule_that_lets_friends_in() {
            let lets = |rule: &str| lets_in(&format!("### tuple ### {rule}\n"), "10.64.0.2");
            for rule in [
                "allow any any 0.0.0.0/0 any 0.0.0.0/0 in_cnct-+",
                "allow any any 0.0.0.0/0 any 0.0.0.0/0 in_cnct-+ comment=43",
                "allow any any 0.0.0.0/0 any 10.0.0.0/8 in",
                "allow any any 0.0.0.0/0 any 0.0.0.0/0 in",
            ] {
                assert!(lets(rule), "{rule}");
            }
            for rule in [
                "allow udp 1714:1764 0.0.0.0/0 any 0.0.0.0/0 KDE%20Connect - in",
                "allow tcp 22 0.0.0.0/0 any 0.0.0.0/0 in",
                "deny any any 0.0.0.0/0 any 0.0.0.0/0 in_cnct-+",
                "allow any any 0.0.0.0/0 any 192.168.0.0/16 in",
                "allow any any 0.0.0.0/0 any 0.0.0.0/0 out_cnct-+",
                "allow any any 0.0.0.0/0 any 0.0.0.0/0 in_eth0",
            ] {
                assert!(!lets(rule), "{rule}");
            }
        }
    }
}
