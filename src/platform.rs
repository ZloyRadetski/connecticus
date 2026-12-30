//! The few things that differ between Linux and Windows.

pub use imp::*;

#[cfg(unix)]
mod imp {
    use std::{
        ffi::CString,
        fs::{File, OpenOptions},
        io,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        path::Path,
        process::{Child, Command, Stdio},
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

    /// The desktop draws the title bar and picks its colours.
    pub fn dark_title_bar(_: &slint::Window, _: bool) {}

    pub fn system_command(name: &str) -> Command {
        Command::new(name)
    }

    /// install.sh registers the file type.
    pub fn register_file_type() {}

    pub fn private_file(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
    }
}

#[cfg(windows)]
mod imp {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{
        fs::File,
        io,
        os::windows::{io::AsRawHandle, process::CommandExt},
        path::Path,
        process::{Child, Command, Stdio},
        sync::OnceLock,
    };
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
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

    pub fn dark_title_bar(window: &slint::Window, dark: bool) {
        let handle = window.window_handle();
        let Ok(handle) = handle.window_handle() else {
            return;
        };
        if let RawWindowHandle::Win32(handle) = handle.as_raw() {
            let dark = i32::from(dark);
            // SAFETY: the window is alive while its handle is borrowed; `dark` is a BOOL.
            unsafe {
                DwmSetWindowAttribute(
                    handle.hwnd.get() as _,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    (&raw const dark).cast(),
                    size_of_val(&dark) as u32,
                );
            }
        }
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
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let (key, value) = (wide(&format!(r"Software\Classes\{key}")), wide(&value));
            // SAFETY: both buffers are NUL-terminated and outlive the call; the size is in bytes.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    std::ptr::null(),
                    REG_SZ,
                    value.as_ptr().cast(),
                    size_of_val(&value[..]) as u32,
                );
            }
        }
    }

    pub fn private_file(path: &Path) -> io::Result<File> {
        File::create(path)
    }
}
