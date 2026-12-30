//! Updates from GitHub releases. curl and tar ship with Windows 10 and every desktop Linux.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use sha2::{Digest, Sha256};

use crate::platform;

const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");
const ARCHIVE: &str = if cfg!(windows) {
    "connecticus-windows-x86_64.zip"
} else {
    "connecticus-linux-x86_64.tar.gz"
};

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub sha256: String,
}

impl Release {
    pub fn new(version: &str, sha256: &str) -> Self {
        Self {
            version: version.into(),
            sha256: sha256.into(),
        }
    }
}

/// The latest release if it is newer than this program; problems count as "no update".
pub fn check() -> Option<Release> {
    let out = curl(&format!("{RELEASES}/latest/download/latest.json"), 20)
        .output()
        .ok()?;
    let release = parse(&out.stdout)?;
    (number(&release.version)? > number(env!("CARGO_PKG_VERSION"))?).then_some(release)
}

/// Downloads the release into `dir` and unpacks it there. Returns the unpacked folder.
fn download(release: &Release, dir: &Path) -> Result<PathBuf, String> {
    let text = |e: io::Error| format!("Не удалось сохранить обновление: {e}");
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(text)?;
    }
    fs::create_dir_all(dir).map_err(text)?;
    let archive = dir.join(ARCHIVE);
    let url = format!("{RELEASES}/download/v{}/{ARCHIVE}", release.version);
    let ok = curl(&url, 900)
        .arg("-o")
        .arg(&archive)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err("Не удалось скачать обновление. Проверьте интернет.".into());
    }
    let digest: String = Sha256::digest(fs::read(&archive).map_err(text)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != release.sha256 {
        return Err("Обновление скачалось с ошибкой. Попробуйте ещё раз.".into());
    }
    let mut tar = platform::system_command("tar");
    tar.arg("-xf").arg(&archive).arg("-C").arg(dir);
    if !tar.status().is_ok_and(|s| s.success()) {
        return Err("Не удалось распаковать обновление".into());
    }
    let _ = fs::remove_file(archive);
    Ok(dir.join("Connecticus"))
}

/// Replaces the installed program and returns what to start next.
/// The core must not be running any more.
#[cfg(unix)]
pub fn install(release: &Release) -> Result<PathBuf, String> {
    let dir = crate::data_dir().join("update");
    let new = download(release, &dir)?;
    let status = Command::new("pkexec")
        .arg("/bin/sh")
        .arg(new.join("install.sh"))
        .stdin(Stdio::null())
        .status();
    match status.map(|s| s.code()) {
        Ok(Some(0)) => {
            let _ = fs::remove_dir_all(dir);
            Ok("/opt/connecticus/connecticus".into())
        }
        Ok(Some(126)) => Err("Обновление отменено".into()),
        _ => Err(format!(
            "Не удалось установить. Запустите вручную: {}",
            new.join("install.sh").display()
        )),
    }
}

#[cfg(windows)]
pub fn install(release: &Release) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let home = exe.parent().ok_or("Не найдена папка программы")?;
    // Inside the program folder, so that files can be moved instead of copied.
    let work = home.join(WORK);
    let new = download(release, &work)?;
    swap(&new, home, &work.join("old"))
        .map_err(|e| format!("Не удалось заменить файлы программы: {e}"))?;
    Ok(home.join("Connecticus.exe"))
}

#[cfg(windows)]
const WORK: &str = "connecticus-update";

/// Removes what the previous version left behind: it could not delete itself while running.
pub fn clean_up() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe()
        && let Some(home) = exe.parent()
    {
        let _ = fs::remove_dir_all(home.join(WORK));
    }
}

/// Windows lets a running .exe be moved but not overwritten. Undoes everything on failure.
#[cfg(any(windows, test))]
fn swap(new: &Path, home: &Path, old: &Path) -> io::Result<()> {
    fs::create_dir_all(old)?;
    let mut undo: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut step = |from: PathBuf, to: PathBuf| {
        fs::rename(&from, &to)?;
        undo.push((to, from));
        io::Result::Ok(())
    };
    let result = fs::read_dir(new)?.try_for_each(|entry| {
        let name = entry?.file_name();
        let target = home.join(&name);
        if target.exists() {
            step(target.clone(), old.join(&name))?;
        }
        step(new.join(&name), target)
    });
    if result.is_err() {
        for (from, to) in undo.into_iter().rev() {
            let _ = fs::rename(from, to);
        }
    }
    result
}

fn curl(url: &str, seconds: u32) -> Command {
    let mut command = platform::system_command("curl");
    command
        .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https"])
        .args([
            "--connect-timeout",
            "15",
            "--max-time",
            &seconds.to_string(),
        ])
        .arg(url)
        .stdin(Stdio::null());
    command
}

fn parse(json: &[u8]) -> Option<Release> {
    let json: serde_json::Value = serde_json::from_slice(json).ok()?;
    let version = json["version"].as_str()?;
    number(version)?;
    Some(Release {
        version: version.into(),
        sha256: json[ARCHIVE].as_str()?.into(),
    })
}

fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connecticus-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(number("0.10.0") > number("0.9.9"));
        for bad in ["1.0", "1.0.0.0", "1.0.x", "../../1", ""] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }

    #[test]
    fn reads_the_release_description() {
        let json = format!(r#"{{"version":"1.2.3","{ARCHIVE}":"abc"}}"#);
        let release = parse(json.as_bytes()).unwrap();
        assert_eq!((&*release.version, &*release.sha256), ("1.2.3", "abc"));
        assert_eq!(parse(b"Not Found"), None);
    }

    #[test]
    fn swap_replaces_files_and_keeps_others() {
        let home = folder("swap");
        let (new, old) = (home.join("work/new"), home.join("work/old"));
        fs::create_dir_all(&new).unwrap();
        for (path, text) in [
            (home.join("app"), "1"),
            (home.join("mine"), "x"),
            (new.join("app"), "2"),
            (new.join("extra"), "2"),
        ] {
            fs::write(path, text).unwrap();
        }
        swap(&new, &home, &old).unwrap();
        let read = |name: &str| fs::read_to_string(home.join(name)).unwrap();
        assert_eq!([read("app"), read("extra"), read("mine")], ["2", "2", "x"]);
        assert_eq!(read("work/old/app"), "1");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn failed_swap_restores_everything() {
        let home = folder("undo");
        let (new, old) = (home.join("work/new"), home.join("work/old"));
        fs::create_dir_all(&new).unwrap();
        // A non-empty folder in the way makes moving "b" aside fail.
        fs::create_dir_all(old.join("b/full")).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(home.join(name), "1").unwrap();
            fs::write(new.join(name), "2").unwrap();
        }
        assert!(swap(&new, &home, &old).is_err());
        for name in ["a", "b", "c"] {
            assert_eq!(fs::read_to_string(home.join(name)).unwrap(), "1");
            assert_eq!(fs::read_to_string(new.join(name)).unwrap(), "2");
        }
        fs::remove_dir_all(home).unwrap();
    }

    /// Run after a release: `cargo test -- --ignored`.
    #[test]
    #[ignore = "downloads the published release"]
    fn published_release_replaces_a_running_program() {
        let json = curl(&format!("{RELEASES}/latest/download/latest.json"), 20)
            .output()
            .unwrap();
        let release = parse(&json.stdout).expect("latest.json");
        let home = folder("release");
        let new = download(&release, &home.join("work")).unwrap();
        let core = home.join(platform::CORE);
        fs::copy(new.join(platform::CORE), &core).unwrap();
        // Keeps running like the program that updates itself.
        let mut running = Command::new(&core)
            .args(["--no-tun", "true", "--listeners", "tcp://127.0.0.1:0"])
            .args(["--rpc-portal", "127.0.0.1:0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert!(running.try_wait().unwrap().is_none(), "core did not start");
        let swapped = swap(&new, &home, &home.join("work/old"));
        let _ = running.kill();
        let _ = running.wait();
        swapped.unwrap();
        assert!(core.is_file() && home.join("work/old").join(platform::CORE).is_file());
        let damaged = Release {
            sha256: "0".into(),
            ..release
        };
        assert!(download(&damaged, &home.join("bad")).is_err());
        fs::remove_dir_all(home).unwrap();
    }
}
