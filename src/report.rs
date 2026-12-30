//! The file a person sends to whoever helps them. It must not hold passwords or keys.

use std::{fs, path::Path};

use crate::{firewall, invite::Invite, platform, room};

/// The core repeats itself for hours, and the reason is usually near the start or the end.
const KEPT_LINES: usize = 300;

/// Slow: it asks the system and derives the keys of every room.
pub fn text(rooms: Vec<(Invite, Vec<String>)>) -> String {
    let mut secrets = Vec::new();
    let mut lines = vec![
        format!("Connecticus {}", env!("CARGO_PKG_VERSION")),
        format!("Система: {}", platform::system_name()),
        format!("Файрвол: {}", firewall::state()),
        "\nСетевые адаптеры:".into(),
        platform::adapters(),
    ];
    for (number, (invite, about)) in rooms.into_iter().enumerate() {
        let server = &invite.server;
        let keys = room::credentials(server.prefix(), &invite.room, &invite.password);
        lines.push(format!("\nКомната {}", number + 1));
        lines.push(format!("Адаптер: cnct-{}", keys.id));
        lines.extend(about);
        lines.push("Журнал:".into());
        lines.push(log(&crate::data_dir().join(format!("room-{}.log", keys.id))));
        secrets.extend([server.key().into(), server.prefix().into()]);
        secrets.extend([keys.secret, keys.network, invite.password]);
    }
    hide(lines.join("\n") + "\n", secrets)
}

fn log(path: &Path) -> String {
    let Ok(bytes) = fs::read(path) else {
        return "нет".into();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 2 * KEPT_LINES {
        return lines.join("\n");
    }
    let skipped = lines.len() - 2 * KEPT_LINES;
    format!(
        "{}\n… пропущено строк: {skipped} …\n{}",
        lines[..KEPT_LINES].join("\n"),
        lines[lines.len() - KEPT_LINES..].join("\n")
    )
}

fn hide(mut text: String, mut secrets: Vec<String>) -> String {
    // A short secret may be a part of a long one.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "[скрыто]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_do_not_get_into_the_report() {
        let secrets = ["пароль", "", "cnct-1", "cnct-12"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            hide("a cnct-12 b пароль c cnct-1".into(), secrets),
            "a [скрыто] b [скрыто] c [скрыто]"
        );
    }

    #[test]
    fn long_logs_keep_both_ends() {
        let path = std::env::temp_dir().join(format!("connecticus-report-{}", std::process::id()));
        let long: Vec<String> = (0..1000).map(|n| format!("line {n}")).collect();
        fs::write(&path, long.join("\n")).unwrap();
        let short = log(&path);
        assert!(short.starts_with("line 0\n") && short.ends_with("\nline 999"));
        assert!(short.contains("пропущено строк: 400"));
        fs::remove_file(&path).unwrap();
        assert_eq!(log(&path), "нет");
    }
}
