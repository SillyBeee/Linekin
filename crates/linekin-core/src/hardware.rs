use std::{collections::HashMap, process::Command};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoryDetails {
    total_bytes: Option<u64>,
    available_bytes: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskDetails {
    mount: String,
    total_bytes: Option<u64>,
    available_bytes: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemDetails {
    #[serde(default)]
    pub usb_ipv4: Option<std::net::Ipv4Addr>,
    pub hostname: Option<String>,
    pub os: String,
    distro_id: Option<String>,
    #[serde(default)]
    distro_like: Vec<String>,
    #[serde(default)]
    gpus: Vec<String>,
    os_version: Option<String>,
    kernel: Option<String>,
    pub architecture: String,
    cpu: Option<String>,
    memory: MemoryDetails,
    disks: Vec<DiskDetails>,
}

pub fn local_hostname() -> Option<String> {
    let mut command = std::process::Command::new("hostname");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

pub fn collect_system_details() -> SystemDetails {
    let release = linux_release();
    SystemDetails {
        usb_ipv4: None,
        hostname: local_hostname(),
        distro_id: release.get("ID").cloned(),
        distro_like: release
            .get("ID_LIKE")
            .into_iter()
            .flat_map(|v| v.split_ascii_whitespace().map(String::from))
            .collect(),
        gpus: gpu_models(),
        os: std::env::consts::OS.into(),
        os_version: os_version(),
        kernel: kernel_version(),
        architecture: std::env::consts::ARCH.into(),
        cpu: cpu_model(),
        memory: memory_details(),
        disks: disk_details(),
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_release(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            let value = value.trim().trim_matches(['\"', '\'']);
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

pub fn linux_release() -> HashMap<String, String> {
    #[cfg(target_os = "linux")]
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            return parse_release(&text);
        }
    }
    HashMap::new()
}

#[cfg(any(target_os = "linux", test))]
fn linux_cpu(text: &str) -> Option<String> {
    for key in ["model name", "hardware", "cpu model", "processor"] {
        for line in text.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let v = v.trim();
            if k.trim().eq_ignore_ascii_case(key) && v.chars().any(char::is_alphabetic) {
                return Some(v.to_owned());
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn pci_display_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let (_, controller) = line.split_once(char::is_whitespace)?;
            let (class, model) = controller.split_once(": ")?;
            if ![
                "VGA compatible controller",
                "3D controller",
                "Display controller",
            ]
            .contains(&class.trim())
            {
                return None;
            }
            Some(model.split(" (rev ").next()?.trim().to_owned())
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn gpu_models() -> Vec<String> {
    let models = run_text("lspci", &[])
        .map(|s| pci_display_names(&s))
        .unwrap_or_default();
    if !models.is_empty() {
        return models;
    }
    let Ok(cards) = std::fs::read_dir("/sys/class/drm") else {
        return vec![];
    };
    cards
        .flatten()
        .filter_map(|card| {
            let name = card.file_name();
            name.to_str()?.strip_prefix("card")?.parse::<usize>().ok()?;
            let id = |key: &str| {
                std::fs::read_to_string(card.path().join("device").join(key))
                    .ok()
                    .map(|s| s.trim().to_owned())
            };
            let vendor = id("vendor")?;
            let vendor = match vendor.as_str() {
                "0x10de" => "NVIDIA",
                "0x8086" => "Intel",
                "0x1002" => "AMD",
                v => v,
            };
            Some(format!("{vendor} · PCI {}", id("device")?))
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn gpu_models() -> Vec<String> {
    let Some(json) = run_text(
        "/usr/sbin/system_profiler",
        &["-json", "SPDisplaysDataType"],
    ) else {
        return vec![];
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
        return vec![];
    };
    value["SPDisplaysDataType"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            row["sppci_model"]
                .as_str()
                .or_else(|| row["_name"].as_str())
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(windows)]
fn ps(script: &str) -> Option<String> {
    run_text(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); {script}"),
        ],
    )
}
#[cfg(windows)]
fn gpu_models() -> Vec<String> {
    ps("(Get-CimInstance Win32_VideoController).Name")
        .into_iter()
        .flat_map(|s| s.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn gpu_models() -> Vec<String> {
    vec![]
}

fn run_text(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.env("LC_ALL", "C").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

#[cfg(target_os = "macos")]
fn os_version() -> Option<String> {
    let product = run_text("sw_vers", &["-productVersion"])?;
    run_text("sw_vers", &["-productName"]).map(|name| format!("{name} {product}"))
}
#[cfg(target_os = "linux")]
fn os_version() -> Option<String> {
    linux_release().remove("PRETTY_NAME")
}
#[cfg(target_os = "windows")]
fn os_version() -> Option<String> {
    ps("(Get-CimInstance Win32_OperatingSystem).Caption")
}
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn os_version() -> Option<String> {
    None
}

#[cfg(not(windows))]
fn kernel_version() -> Option<String> {
    run_text("uname", &["-r"])
}
#[cfg(windows)]
fn kernel_version() -> Option<String> {
    ps("[Environment]::OSVersion.Version.ToString()")
}

#[cfg(target_os = "macos")]
fn cpu_model() -> Option<String> {
    run_text("sysctl", &["-n", "machdep.cpu.brand_string"])
}
#[cfg(target_os = "linux")]
fn cpu_model() -> Option<String> {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| linux_cpu(&s))
        .or_else(|| run_text("lscpu", &[]).and_then(|s| linux_cpu(&s)))
}
#[cfg(target_os = "windows")]
fn cpu_model() -> Option<String> {
    ps("(Get-CimInstance Win32_Processor | Select-Object -First 1).Name")
}
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn cpu_model() -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn memory_details() -> MemoryDetails {
    let total_bytes = run_text("sysctl", &["-n", "hw.memsize"]).and_then(|v| v.parse().ok());
    let available_bytes = run_text("vm_stat", &[]).and_then(|text| {
        let page_size: u64 = text
            .lines()
            .find_map(|line| {
                line.strip_prefix("Mach Virtual Memory Statistics:")
                    .and_then(|v| {
                        v.split("page size of ")
                            .nth(1)?
                            .split(' ')
                            .next()?
                            .parse()
                            .ok()
                    })
            })
            .unwrap_or(4096);
        let pages = text
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once(':')?;
                if ["Pages free", "Pages inactive", "Pages speculative"]
                    .iter()
                    .any(|prefix| key.trim().starts_with(prefix))
                {
                    value.trim().trim_end_matches('.').parse::<u64>().ok()
                } else {
                    None
                }
            })
            .fold(0_u64, u64::saturating_add);
        Some(pages.saturating_mul(page_size))
    });
    MemoryDetails {
        total_bytes,
        available_bytes,
    }
}
#[cfg(target_os = "linux")]
fn memory_details() -> MemoryDetails {
    let fields = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    let (key, rest) = line.split_once(':')?;
                    let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                    Some((key.to_owned(), kb.saturating_mul(1024)))
                })
                .collect::<std::collections::HashMap<_, _>>()
        })
        .unwrap_or_default();
    MemoryDetails {
        total_bytes: fields.get("MemTotal").copied(),
        available_bytes: fields.get("MemAvailable").copied(),
    }
}
#[cfg(target_os = "windows")]
fn memory_details() -> MemoryDetails {
    let output = run_text("powershell", &["-NoProfile", "-Command", "[pscustomobject]@{Total=(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory;Available=(Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory * 1KB}|ConvertTo-Json -Compress"]);
    let value: serde_json::Value = output
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    MemoryDetails {
        total_bytes: value.get("Total").and_then(serde_json::Value::as_u64),
        available_bytes: value.get("Available").and_then(serde_json::Value::as_u64),
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn memory_details() -> MemoryDetails {
    MemoryDetails {
        total_bytes: None,
        available_bytes: None,
    }
}

fn disk_details() -> Vec<DiskDetails> {
    #[cfg(target_os = "macos")]
    let output = run_text("df", &["-kP", "/"]);
    #[cfg(target_os = "linux")]
    let output = run_text("df", &["-kP", "/"]);
    #[cfg(target_os = "windows")]
    let output = run_text("powershell", &["-NoProfile", "-Command", "Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3'|Select-Object DeviceID,Size,FreeSpace|ConvertTo-Json -Compress"]);
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let output: Option<String> = None;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if let Some(text) = output {
            return text
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let fields = line.split_whitespace().collect::<Vec<_>>();
                    if fields.len() < 6 {
                        return None;
                    }
                    let total = fields[1].parse::<u64>().ok()?.saturating_mul(1024);
                    let free = fields[3].parse::<u64>().ok()?.saturating_mul(1024);
                    Some(DiskDetails {
                        mount: fields[5].to_owned(),
                        total_bytes: Some(total),
                        available_bytes: Some(free),
                    })
                })
                .collect();
        }
        return Vec::new();
    }
    #[cfg(target_os = "windows")]
    {
        let value: serde_json::Value = output
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let rows = value.as_array().cloned().unwrap_or_else(|| vec![value]);
        return rows
            .into_iter()
            .filter_map(|row| {
                Some(DiskDetails {
                    mount: row.get("DeviceID")?.as_str()?.to_owned(),
                    total_bytes: row.get("Size").and_then(serde_json::Value::as_u64),
                    available_bytes: row.get("FreeSpace").and_then(serde_json::Value::as_u64),
                })
            })
            .collect();
    }
    #[allow(unreachable_code)]
    Vec::new()
}

#[cfg(test)]
mod system_details_tests {
    use super::*;
    #[test]
    fn system_details_are_graceful_when_optional_values_are_unavailable() {
        let details = collect_system_details();
        assert!(!details.os.is_empty());
        assert!(!details.architecture.is_empty());
        let json = serde_json::to_string(&details).unwrap();
        serde_json::from_str::<SystemDetails>(&json).unwrap();
        assert!(details.disks.iter().all(|disk| !disk.mount.is_empty()));
    }
    #[test]
    fn linux_cpuinfo_whitespace_and_distro_family() {
        assert_eq!(
            linux_cpu("processor\t: 0\nmodel name\t: Intel Core i5-14600K").as_deref(),
            Some("Intel Core i5-14600K")
        );
        let release =
            parse_release("ID=ubuntu\nID_LIKE=debian\nPRETTY_NAME=\"Ubuntu 22.04.5 LTS\"");
        assert_eq!(release["PRETTY_NAME"], "Ubuntu 22.04.5 LTS");
        assert_eq!(release["ID"], "ubuntu");
    }
    #[test]
    fn pci_filters_display_devices_and_preserves_model() {
        let rows = "01:00.0 VGA compatible controller: NVIDIA Corporation GA102 [GeForce RTX 3090] (rev a1)\n01:00.1 Audio device: NVIDIA GA102 High Definition Audio";
        assert_eq!(
            pci_display_names(rows),
            vec!["NVIDIA Corporation GA102 [GeForce RTX 3090]"]
        );
    }
    #[test]
    fn linux_meminfo_parser_extracts_byte_values() {
        let text = "MemTotal:       1024 kB\nMemAvailable:    512 kB\n";
        let values = text
            .lines()
            .filter_map(|line| {
                let (key, rest) = line.split_once(':')?;
                Some((
                    key,
                    rest.split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()?
                        .saturating_mul(1024),
                ))
            })
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(values.get("MemTotal"), Some(&1_048_576));
        assert_eq!(values.get("MemAvailable"), Some(&524_288));
    }
}
