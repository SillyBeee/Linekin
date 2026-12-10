//! Current-user login autostart integration for Linux and macOS.
//!
//! The commands inspect the real per-user OS configuration rather than a shadow preference.

use std::path::{Path, PathBuf};

const DESKTOP_FILE: &str = "linekin.desktop";
const MACOS_LABEL: &str = "app.linekin.desktop.autostart";
const LAUNCH_ARGUMENT: &str = "--autostart";

#[derive(Debug, Clone, PartialEq, Eq)]
enum EntryState {
    Missing,
    Enabled,
    Disabled,
}

impl EntryState {
    fn enabled(&self) -> bool {
        matches!(self, Self::Enabled)
    }
}

#[tauri::command]
pub(crate) fn autostart_enabled() -> Result<bool, String> {
    Ok(platform_state()?.enabled())
}

#[tauri::command]
pub(crate) fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    set_platform_state(enabled)?;
    autostart_enabled()
}

#[cfg(windows)]
fn platform_state() -> Result<EntryState, String> {
    Ok(EntryState::Missing)
}

#[cfg(windows)]
fn set_platform_state(_enabled: bool) -> Result<(), String> {
    Err("Windows 开机启动暂不可用".into())
}

#[cfg(target_os = "linux")]
fn platform_state() -> Result<EntryState, String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = linux_desktop_path()?;
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(EntryState::Missing)
        }
        Err(error) => return Err(format!("读取 autostart 文件元数据失败: {error}")),
    };
    if metadata.file_type().is_symlink()
        || metadata.uid() != current_uid()
        || metadata.permissions().mode() & 0o022 != 0
    {
        return Err("autostart 文件所有者或权限不安全；拒绝采用".into());
    }
    let bytes =
        std::fs::read(&path).map_err(|error| format!("读取 autostart 文件失败: {error}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "autostart 文件不是有效 UTF-8".to_string())?;
    Ok(match linux_autostart_is_ours(&text) {
        Some(true) => EntryState::Enabled,
        Some(false) => EntryState::Disabled,
        None => EntryState::Missing,
    })
}

#[cfg(target_os = "linux")]
fn set_platform_state(enabled: bool) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = linux_desktop_path()?;
    let dir = path.parent().ok_or("autostart 路径没有父目录")?;
    std::fs::create_dir_all(dir).map_err(|error| format!("创建 autostart 目录失败: {error}"))?;
    if enabled {
        if std::fs::symlink_metadata(&path).is_ok() {
            match platform_state()? {
                EntryState::Enabled => return Ok(()),
                EntryState::Disabled => return write_linux_entry(&path, linux_entry(true)),
                EntryState::Missing => {
                    return Err(
                        "已有同名但非 Linekin 管理的 autostart 文件；为避免覆盖拒绝写入".into(),
                    )
                }
            }
        }
        write_linux_entry(&path, linux_entry(true))
    } else {
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        if metadata.file_type().is_symlink()
            || metadata.uid() != current_uid()
            || metadata.permissions().mode() & 0o022 != 0
        {
            return Err("autostart 文件所有者或权限不安全；拒绝移除".into());
        }
        let content = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
        if linux_autostart_is_ours(&content).is_none() {
            return Err("autostart 文件不是 Linekin 管理的文件；为避免删除用户数据拒绝移除".into());
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if meta.file_type().is_symlink() || meta.permissions().mode() & 0o022 != 0 {
            return Err("autostart 文件不安全；拒绝移除".into());
        }
        std::fs::remove_file(&path).map_err(|error| format!("移除 autostart 文件失败: {error}"))
    }
}

#[cfg(target_os = "linux")]
fn write_linux_entry(path: &Path, contents: String) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension(format!("desktop.tmp-{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|error| format!("创建 autostart 临时文件失败: {error}"))?;
        use std::io::Write;
        file.write_all(contents.as_bytes())
            .map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        std::fs::rename(&tmp, path).map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

#[cfg(target_os = "linux")]
fn linux_entry(enabled: bool) -> String {
    let executable = std::env::current_exe()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let quoted = desktop_exec_quote(&executable);
    format!("[Desktop Entry]\nType=Application\nName=Linekin\nComment=Linekin desktop client\nExec={quoted} {LAUNCH_ARGUMENT}\nTryExec={quoted}\nX-GNOME-Autostart-enabled={}\nX-Linekin-Autostart=true\n", if enabled { "true" } else { "false" })
}

#[cfg(target_os = "linux")]
fn desktop_exec_quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`");
    format!("\"{escaped}\"")
}

#[cfg(target_os = "linux")]
fn linux_autostart_is_ours(text: &str) -> Option<bool> {
    let mut in_entry = false;
    let mut is_linekin = false;
    let mut has_expected_exec = false;
    let expected_exec = format!(
        "{} {LAUNCH_ARGUMENT}",
        desktop_exec_quote(&std::env::current_exe().ok()?.to_string_lossy())
    );
    let mut disabled = None;
    let mut marker = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            if in_entry {
                break;
            }
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if line == "X-Linekin-Autostart=true" {
            marker = true;
        }
        if line == "Name=Linekin" {
            is_linekin = true;
        }
        if let Some(value) = line.strip_prefix("X-GNOME-Autostart-enabled=") {
            disabled = Some(value != "true");
        }
        if let Some(value) = line.strip_prefix("Hidden=") {
            if value == "true" {
                disabled = Some(true);
            }
        }
        if let Some(value) = line.strip_prefix("Exec=") {
            has_expected_exec = value == expected_exec;
        }
    }
    if marker && is_linekin {
        Some(!disabled.unwrap_or(false) && has_expected_exec)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_desktop_path() -> Result<PathBuf, String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".config"))
                .filter(|path| path.is_absolute())
        })
        .ok_or("无法确定当前用户的绝对配置目录")?;
    Ok(config.join("autostart").join(DESKTOP_FILE))
}

#[cfg(target_os = "macos")]
fn platform_state() -> Result<EntryState, String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = macos_plist_path()?;
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(EntryState::Missing)
        }
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink()
        || metadata.uid() != current_uid()
        || metadata.permissions().mode() & 0o022 != 0
    {
        return Err("LaunchAgent plist 所有者或权限不安全；拒绝采用".into());
    }
    let output = std::process::Command::new("/usr/bin/plutil")
        .args(["-lint", path.to_str().ok_or("plist 路径不是 UTF-8")?])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("LaunchAgent plist 格式无效".into());
    }
    let plist = read_macos_plist(&path)?;
    let program = plist_string(&plist, "ProgramArguments", 1);
    let disabled = launchctl_disabled()?;
    if plist_string(&plist, "Label", 0).as_deref() != Some(MACOS_LABEL) {
        return Ok(EntryState::Missing);
    }
    if program.as_deref() == Some(LAUNCH_ARGUMENT) {
        Ok(if disabled {
            EntryState::Disabled
        } else {
            EntryState::Enabled
        })
    } else {
        Ok(EntryState::Missing)
    }
}

#[cfg(target_os = "macos")]
fn set_platform_state(enabled: bool) -> Result<(), String> {
    let path = macos_plist_path()?;
    let dir = path.parent().ok_or("LaunchAgents 路径没有父目录")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if enabled {
        if std::fs::symlink_metadata(&path).is_ok() {
            return match platform_state()? {
                EntryState::Enabled => Ok(()),
                EntryState::Disabled => {
                    launchctl(&["enable", &format!("gui/{}/{MACOS_LABEL}", uid()?)])
                }
                EntryState::Missing => {
                    Err("已有同名且非 Linekin 管理的 LaunchAgent；为避免覆盖拒绝写入".into())
                }
            };
        }
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let plist = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>{MACOS_LABEL}</string><key>ProgramArguments</key><array><string>{}</string><string>{LAUNCH_ARGUMENT}</string></array><key>RunAtLoad</key><true/><key>KeepAlive</key><false/><key>LimitLoadToSessionType</key><string>Aqua</string></dict></plist>\n", xml_escape(&executable.to_string_lossy()));
        atomic_write(&path, plist.as_bytes())?;
        if let Err(error) = launchctl(&["enable", &format!("gui/{}/{MACOS_LABEL}", uid()?)]) {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(())
    } else {
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        if metadata.file_type().is_symlink() {
            return Err("LaunchAgent 路径是符号链接；拒绝删除".into());
        }
        if platform_state()? == EntryState::Missing {
            return Err("LaunchAgent 不是 Linekin 管理的文件；拒绝移除".into());
        }
        std::fs::remove_file(&path).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> Result<(), String> {
    let output = std::process::Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "launchctl {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn current_uid() -> u32 {
    unsafe {
        extern "C" {
            fn getuid() -> u32;
        }
        getuid()
    }
}

#[cfg(target_os = "macos")]
fn uid() -> Result<u32, String> {
    Ok(current_uid())
}

#[cfg(target_os = "macos")]
fn macos_plist_path() -> Result<PathBuf, String> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("无法确定当前用户 home")?);
    if !home.is_absolute() {
        return Err("当前用户 home 路径不是绝对路径".into());
    }
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{MACOS_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn read_macos_plist(path: &Path) -> Result<String, String> {
    let output = std::process::Command::new("/usr/bin/plutil")
        .args([
            "-convert",
            "xml1",
            "-o",
            "-",
            path.to_str().ok_or("plist 路径不是 UTF-8")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("读取 LaunchAgent plist 失败".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "macos")]
fn plist_string(xml: &str, key: &str, index: usize) -> Option<String> {
    let keytag = format!("<key>{key}</key>");
    let after = xml.split(&keytag).nth(1)?;
    if key == "ProgramArguments" {
        return after
            .split("<string>")
            .nth(index + 1)?
            .split("</string>")
            .next()
            .map(|s| {
                s.replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
            });
    }
    after
        .split("<string>")
        .nth(1)?
        .split("</string>")
        .next()
        .map(str::to_owned)
}

#[cfg(target_os = "macos")]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(target_os = "macos")]
fn launchctl_disabled() -> Result<bool, String> {
    let domain = format!("gui/{}", uid()?);
    let output = std::process::Command::new("/bin/launchctl")
        .args(["print-disabled", &domain])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "读取 launchd 登录项状态失败: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(
        parse_launchctl_disabled(&String::from_utf8_lossy(&output.stdout), MACOS_LABEL)
            .unwrap_or(false),
    )
}

#[cfg(target_os = "macos")]
fn parse_launchctl_disabled(output: &str, label: &str) -> Option<bool> {
    output.lines().find_map(|line| {
        let (entry, status) = line.split_once("=>")?;
        if entry.trim().trim_matches('"') != label {
            return None;
        }
        match status.trim().trim_end_matches(',') {
            "disabled" => Some(true),
            "enabled" => Some(false),
            _ => None,
        }
    })
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension(format!("autostart.tmp-{}", std::process::id()));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_disabled_entries_mean_default_off() {
        assert!(!EntryState::Missing.enabled());
        assert!(!EntryState::Disabled.enabled());
        assert!(EntryState::Enabled.enabled());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_exec_paths_are_escaped_for_desktop_entry_syntax() {
        assert_eq!(
            desktop_exec_quote("/opt/Linekin app/$x`y\\z\""),
            r#""/opt/Linekin app/\$x\`y\\z\"""#
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_parser_recognizes_only_owned_entries() {
        let enabled = linux_entry(true);
        assert_eq!(linux_autostart_is_ours(&enabled), Some(true));
        assert_eq!(linux_autostart_is_ours(&linux_entry(false)), Some(false));
        assert_eq!(
            linux_autostart_is_ours("[Desktop Entry]\nName=Other\nExec=other\n"),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_toggle_round_trip_is_confined_to_a_temporary_xdg_directory() {
        use std::ffi::OsString;
        struct RestoreXdg(Option<OsString>);
        impl Drop for RestoreXdg {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("XDG_CONFIG_HOME", value),
                    None => std::env::remove_var("XDG_CONFIG_HOME"),
                }
            }
        }
        let old = std::env::var_os("XDG_CONFIG_HOME");
        let _restore = RestoreXdg(old);
        let unique = format!(
            "linekin-autostart-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let temp = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", &temp);

        assert_eq!(platform_state().unwrap(), EntryState::Missing);
        set_platform_state(true).unwrap();
        assert_eq!(platform_state().unwrap(), EntryState::Enabled);
        set_platform_state(false).unwrap();
        assert_eq!(platform_state().unwrap(), EntryState::Missing);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn launchctl_state_parser_reads_only_exact_label() {
        let output = "disabled services = {\n \"app.linekin.desktop.autostart\" => disabled\n \"other\" => enabled\n}";
        assert_eq!(parse_launchctl_disabled(output, MACOS_LABEL), Some(true));
        assert_eq!(parse_launchctl_disabled(output, "other"), Some(false));
        assert_eq!(parse_launchctl_disabled(output, "missing"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn xml_escaping_is_reversible_for_plist_strings() {
        assert_eq!(
            xml_escape("/Applications/A&B<>'\""),
            "/Applications/A&amp;B&lt;&gt;'\""
        );
    }
}
