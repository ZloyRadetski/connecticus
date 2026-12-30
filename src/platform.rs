//! The few things that differ between Linux and Windows.

pub use imp::*;

#[cfg(unix)]
mod imp {
    use std::{
        collections::HashMap,
        ffi::CString,
        fs::{self, File, OpenOptions},
        io,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        thread,
        time::Duration,
    };

    pub const CORE: &str = "easytier-core";
    pub const CLI: &str = "easytier-cli";

    /// install.sh grants the core network capabilities, so the app itself never needs root.
    pub fn check_rights(core: &Path) -> Result<(), String> {
        let path = CString::new(core.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: both strings are NUL-terminated; a null buffer of size 0 only asks for the length.
        let size = unsafe {
            libc::getxattr(
                path.as_ptr(),
                c"security.capability".as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: geteuid has no preconditions.
        if size > 0 || unsafe { libc::geteuid() } == 0 {
            Ok(())
        } else {
            Err("Нет прав на создание сети. Установите программу через install.sh.".into())
        }
    }

    /// The shell holds our pipe: when the app goes away, even by a crash, the pipe
    /// closes and the core is stopped. PDEATHSIG does not work with file capabilities.
    pub fn core_command(core: &Path) -> Command {
        const GUARD: &str = r#"exec 3<&0
"$0" "$@" 3<&- &
core=$!
(read -r _ <&3; kill $core; sleep 4; kill -9 $core) >/dev/null 2>&1 &
guard=$!
exec 3<&-
wait $core
kill $guard"#;
        let mut command = Command::new("sh");
        command.args(["-c", GUARD]).arg(core).stdin(Stdio::piped());
        command
    }

    pub fn stop(child: &mut Child) {
        drop(child.stdin.take());
        let _ = child.wait();
    }

    pub fn die_with_us(_: &Child) {}

    pub fn hide_console(_: &mut Command) {}

    pub fn system_command(name: &str) -> Command {
        Command::new(name)
    }

    /// install.sh registers the file type.
    pub fn register_file_type() {}

    /// At login the app may start before the panel that shows tray icons.
    pub fn wait_for_tray() -> bool {
        const TRAY: &str = "org.kde.StatusNotifierWatcher";
        const BUS: &str = "org.freedesktop.DBus";
        let Ok(bus) = zbus::blocking::Connection::session() else {
            return false;
        };
        for _ in 0..60 {
            let answer = bus.call_method(
                Some(BUS),
                "/org/freedesktop/DBus",
                Some(BUS),
                "NameHasOwner",
                &TRAY,
            );
            if answer.is_ok_and(|a| a.body().deserialize().unwrap_or(false)) {
                return true;
            }
            thread::sleep(Duration::from_millis(500));
        }
        false
    }

    pub fn notify(title: &str, text: &str) {
        // Names come from other people, and the desktop may read the text as markup.
        let text = text.replace('&', "&amp;").replace('<', "&lt;");
        let actions: [&str; 0] = [];
        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        if let Ok(bus) = zbus::blocking::Connection::session() {
            let _ = bus.call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "Connecticus",
                    0u32,
                    "connecticus",
                    title,
                    text.as_str(),
                    &actions[..],
                    hints,
                    -1i32,
                ),
            );
        }
    }

    pub fn system_name() -> String {
        let read = |path| fs::read_to_string(path).unwrap_or_default();
        let release = read("/etc/os-release");
        let name = release
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="));
        format!(
            "{}, ядро {}",
            name.unwrap_or("Linux").trim_matches('"'),
            read("/proc/sys/kernel/osrelease").trim()
        )
    }

    pub fn adapters() -> String {
        let out = Command::new("ip").args(["-br", "address"]).output();
        out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default()
    }

    pub fn autostart() -> bool {
        autostart_file().is_some_and(|file| starts(&file))
    }

    pub fn set_autostart(on: bool) -> io::Result<()> {
        let file = autostart_file().ok_or(io::ErrorKind::NotFound)?;
        let exe = std::env::current_exe()?;
        // Linux adds this when the program file was replaced by an update.
        let exe = exe.to_string_lossy();
        write_autostart(&file, exe.trim_end_matches(" (deleted)"), on)
    }

    fn autostart_file() -> Option<PathBuf> {
        let var = |key| std::env::var_os(key).filter(|v| !v.is_empty());
        let config = var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(var("HOME")?).join(".config")))?;
        Some(config.join("autostart/connecticus.desktop"))
    }

    /// Desktops switch an entry off with a line of their own instead of deleting the file.
    fn starts(file: &Path) -> bool {
        fs::read_to_string(file).is_ok_and(|text| {
            !text
                .lines()
                .any(|line| matches!(line, "Hidden=true" | "X-GNOME-Autostart-enabled=false"))
        })
    }

    fn write_autostart(file: &Path, exe: &str, on: bool) -> io::Result<()> {
        if !on {
            return match fs::remove_file(file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        // Quoting rules of desktop entries: once for the argument, once more for the line.
        let mut quoted = String::new();
        for c in exe.chars() {
            match c {
                '"' | '`' | '$' => quoted.extend(['\\', '\\', c]),
                '\\' => quoted.push_str(r"\\\\"),
                '%' => quoted.push_str("%%"),
                _ => quoted.push(c),
            }
        }
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Connecticus\nIcon=connecticus\n\
             TryExec={}\nExec=\"{quoted}\" {}\n",
            exe.replace('\\', r"\\"),
            crate::IN_TRAY,
        );
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(file, text)
    }

    pub fn private_file(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn autostart_turns_on_and_off() {
            let dir = std::env::temp_dir().join(format!("connecticus-auto-{}", std::process::id()));
            let file = dir.join("autostart/connecticus.desktop");
            write_autostart(&file, "/opt/a b/$c%", true).unwrap();
            assert!(starts(&file));
            let text = fs::read_to_string(&file).unwrap();
            assert!(
                text.contains("\nExec=\"/opt/a b/\\\\$c%%\" --tray\n"),
                "{text}"
            );
            assert!(text.contains("\nTryExec=/opt/a b/$c%\n"), "{text}");
            fs::write(&file, text + "Hidden=true\n").unwrap();
            assert!(!starts(&file));
            for _ in 0..2 {
                write_autostart(&file, "", false).unwrap();
                assert!(!file.exists());
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::{
        fs::{self, File},
        io,
        os::windows::{io::AsRawHandle, process::CommandExt},
        path::Path,
        process::{Child, Command, Stdio},
        sync::OnceLock,
    };
    use windows::{
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        core::HSTRING,
    };
    use windows_sys::Win32::System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW},
    };

    pub const CORE: &str = "easytier-core.exe";
    pub const CLI: &str = "easytier-cli.exe";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The manifest already asks for administrator rights.
    pub fn check_rights(_: &Path) -> Result<(), String> {
        Ok(())
    }

    pub fn core_command(core: &Path) -> Command {
        let mut command = Command::new(core);
        command.stdin(Stdio::null());
        hide_console(&mut command);
        command
    }

    pub fn stop(child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Windows closes the job when the app exits for any reason, which kills the core.
    pub fn die_with_us(child: &Child) {
        static JOB: OnceLock<usize> = OnceLock::new();
        // SAFETY: the job handle lives until the process ends, and `info` outlives the call
        // that reads it.
        unsafe {
            let job = *JOB.get_or_init(|| {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of_val(&info) as u32,
                );
                job as usize
            });
            AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
        }
    }

    pub fn hide_console(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    /// By full path: the app runs as administrator, so a stray curl.exe next to it must not win.
    pub fn system_command(name: &str) -> Command {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut command = Command::new(
            Path::new(&root)
                .join("System32")
                .join(name)
                .with_extension("exe"),
        );
        hide_console(&mut command);
        command
    }

    /// Lets a double click on a .connecticus file open the app, wherever it was unpacked.
    pub fn register_file_type() {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exe = exe.display();
        for (key, value) in [
            (r".connecticus", "Connecticus.Invite".to_owned()),
            (r"Connecticus.Invite", "Приглашение Connecticus".to_owned()),
            (r"Connecticus.Invite\DefaultIcon", format!("\"{exe}\",0")),
            (
                r"Connecticus.Invite\shell\open\command",
                format!("\"{exe}\" \"%1\""),
            ),
        ] {
            write_class(key, "", &value);
        }
    }

    /// Writes a text under `Software\Classes`. An empty name means the value of the key itself.
    fn write_class(key: &str, name: &str, value: &str) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(&format!(r"Software\Classes\{key}"));
        let (name, value) = (wide(name), wide(value));
        // SAFETY: the buffers are NUL-terminated and outlive the call; the size is in bytes.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                size_of_val(&value[..]) as u32,
            );
        }
    }

    pub fn notify(title: &str, text: &str) {
        let _ = show_toast(title, text);
    }

    fn show_toast(title: &str, text: &str) -> windows::core::Result<()> {
        // Windows takes the name and the picture of the sender from the registry.
        const SENDER: &str = "Connecticus";
        let icon = crate::data_dir().join("icon.png");
        if !icon.exists() {
            let _ = fs::write(&icon, include_bytes!("../assets/logo-256.png"));
        }
        let key = format!(r"AppUserModelId\{SENDER}");
        write_class(&key, "DisplayName", SENDER);
        write_class(&key, "IconUri", &icon.to_string_lossy());

        // Names come from other people.
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(format!(
            "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text>\
             <text>{}</text></binding></visual></toast>",
            escape(title),
            escape(text)
        )))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(SENDER))?.Show(&toast)
    }

    pub fn system_name() -> String {
        in_utf8("ver")
    }

    pub fn adapters() -> String {
        in_utf8("ipconfig")
    }

    /// Console programs answer in the old encoding of the system language unless told otherwise.
    fn in_utf8(program: &str) -> String {
        let out = system_command("cmd")
            .raw_arg(format!("/D /C chcp 65001 >nul & {program}"))
            .output();
        out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default()
    }

    /// Windows itself puts the icon back as soon as there is a taskbar.
    pub fn wait_for_tray() -> bool {
        true
    }

    // Windows does not start programs that ask for administrator rights from the usual
    // autostart places, but the task scheduler does.
    const TASK: &str = "Connecticus";

    pub fn autostart() -> bool {
        let query = system_command("schtasks")
            .args(["/Query", "/XML", "/TN", TASK])
            .output();
        // Someone may have switched the task off in the scheduler.
        let on = query.is_ok_and(|out| {
            out.status.success()
                && !String::from_utf8_lossy(&out.stdout).contains("<Enabled>false</Enabled>")
        });
        if on {
            // The folder of the program may have been moved.
            let _ = set_autostart(true);
        }
        on
    }

    pub fn set_autostart(on: bool) -> io::Result<()> {
        let mut command = system_command("schtasks");
        if !on {
            command.args(["/Delete", "/F", "/TN", TASK]);
            return run(command);
        }
        let var = |key| std::env::var(key).unwrap_or_default();
        let user = format!(r"{}\{}", var("USERDOMAIN"), var("USERNAME"));
        let exe = std::env::current_exe()?;
        let file = crate::data_dir().join("autostart.xml");
        let text: Vec<u8> = task(&exe.to_string_lossy(), &user)
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(&file, text)?;
        command
            .args(["/Create", "/F", "/TN", TASK, "/XML"])
            .arg(&file);
        let result = run(command);
        let _ = fs::remove_file(file);
        result
    }

    fn run(mut command: Command) -> io::Result<()> {
        let out = command.output()?;
        if out.status.success() {
            return Ok(());
        }
        Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }

    /// By default a task waits for mains power, is killed after three days and gets a low
    /// priority. None of that suits a network for games.
    fn task(exe: &str, user: &str) -> String {
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
        let (exe, user, argument) = (escape(exe), escape(user), crate::IN_TRAY);
        format!(
            "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-16\"?>
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">
  <Triggers>
    <LogonTrigger><UserId>{user}</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id=\"Author\">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context=\"Author\">
    <Exec><Command>{exe}</Command><Arguments>{argument}</Arguments></Exec>
  </Actions>
</Task>
"
        )
    }

    pub fn private_file(path: &Path) -> io::Result<File> {
        File::create(path)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_system_describes_itself() {
            assert!(system_name().contains("Windows"), "{}", system_name());
            assert!(adapters().contains("IP"), "{}", adapters());
        }

        #[test]
        #[ignore = "shows a notification"]
        fn toasts_are_accepted() {
            fs::create_dir_all(crate::data_dir()).unwrap();
            show_toast("Петя & <Вася> в сети", "Комната «Пятница»").unwrap();
        }

        #[test]
        #[ignore = "changes the task scheduler"]
        fn autostart_turns_on_and_off() {
            fs::create_dir_all(crate::data_dir()).unwrap();
            assert!(!autostart());
            set_autostart(true).unwrap();
            assert!(autostart());
            set_autostart(false).unwrap();
            assert!(!autostart());
        }
    }
}
