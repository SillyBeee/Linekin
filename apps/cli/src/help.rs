use std::env;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    Chinese,
    English,
}

pub fn parse_args(args: &[String]) -> Result<(Language, Vec<&str>), String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    let mut language = None;
    let mut result = Vec::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        if arg == "--lang" {
            if language.is_some() {
                return Err("duplicate option --lang".into());
            }
            language = Some(match iter.next() {
                Some("zh") => Language::Chinese,
                Some("en") => Language::English,
                Some(_) => return Err("invalid --lang; expected zh or en".into()),
                None => return Err("missing value for --lang".into()),
            });
        } else {
            result.push(arg);
        }
    }
    Ok((
        language.unwrap_or(if locale.to_ascii_lowercase().starts_with("zh") {
            Language::Chinese
        } else {
            Language::English
        }),
        result,
    ))
}

pub fn topic(args: &[&str]) -> Option<&'static str> {
    match args {
        [] => Some("main"),
        ["usb", "inspect"] => Some("usb"),
        ["links"] | ["interface", "list"] => Some("links"),
        ["info"] | ["device", "info"] => Some("info"),
        ["pin"] | ["identity", "pin"] => Some("pin"),
        ["peers"] | ["trust", "list"] => Some("peers"),
        ["forget"] | ["trust", "revoke"] => Some("forget"),
        ["scan" | "discover"] => Some("scan"),
        ["pair"] => Some("pair"),
        ["connect"] => Some("connect"),
        ["start"] | ["session", "start"] => Some("start"),
        ["serve"] | ["session", "serve"] => Some("serve"),
        ["version"] => Some("version"),
        _ => None,
    }
}

pub fn session(lang: Language) -> &'static str {
    match lang {
        Language::Chinese => "会话命令\n  status  查看连接状态和待审批请求 ID\n  request supplier|receiver  请求本机供网或接收对端网络\n  approve ID supplier|receiver yes|no  按 status 显示的本机角色批准或拒绝\n  cancel ID  取消指定请求\n  stop  结束会话并恢复网络\n例如：approve 1:d:2 receiver yes",
        Language::English => "Session commands\n  status  Show connection status and pending request ID\n  request supplier|receiver  Request to supply or receive network access\n  approve ID supplier|receiver yes|no  Approve or reject using the local role shown by status\n  cancel ID  Cancel a request\n  stop  End the session and restore networking\nExample: approve 1:d:2 receiver yes",
    }
}

pub fn render(topic: &str, lang: Language) -> String {
    let zh = lang == Language::Chinese;
    if topic == "main" {
        return if zh {
"Linekin CLI — USB 直连与网络共享

开始使用
  usb inspect --json  查看 USB 后端与端口
  links       查看可用接口
  info        查看本机信息
  version     查看版本
配对与连接
  scan        扫描对端
  pair        比较六位安全码并配对
  connect     认证已信任的设备
  start       启动持续会话
信任管理
  pin         显示本机 PIN
  peers       列出已信任的 PIN
  forget      删除信任记录
共享与服务
  serve       运行 Linux 无人值守服务

首次配对
  linekin links
  linekin scan -i IFACE -t 15
  linekin pair -i IFACE -a PEER_IPV6 -p PEER_PIN
两端同时扫描，各自使用扫描结果中的对端地址和 PIN，比较并确认相同的六位码。
使用 linekin <命令> --help 查看详情。start 会话中输入 help 查看交互命令。
使用 --lang zh 或 --lang en 切换帮助语言。"
        } else {
"Linekin CLI — USB direct connections and network sharing

Getting started
  usb inspect --json  Inspect USB transports and ports
  links       List available interfaces
  info        Show local device information
  version     Show version
Pairing and connection
  scan        Find peers
  pair        Compare a six-digit safety code and pair
  connect     Authenticate a trusted peer
  start       Start a persistent session
Trust
  pin         Show the local PIN
  peers       List trusted PINs
  forget      Remove a trusted PIN
Sharing and service
  serve       Run an unattended Linux service

First pairing
  linekin links
  linekin scan -i IFACE -t 15
  linekin pair -i IFACE -a PEER_IPV6 -p PEER_PIN
Scan on both devices at the same time. Each side uses its own scan result for the peer address and PIN. Compare and confirm the same six-digit code.
Run linekin <command> --help for details. Type help inside a start session.
Use --lang zh or --lang en to select the help language."
        }.into();
    }
    let text = match (topic, zh) {
        ("usb", _) => "linekin usb inspect --json",
        ("links", true) => "linekin links [--json]\n列出 USB 接口、活动状态和地址。--json 输出 JSON。\n示例：linekin links",
        ("links", false) => "linekin links [--json]\nList USB interfaces, activity and addresses. --json emits JSON.\nExample: linekin links",
        ("info", true) => "linekin info [--json]\n显示本机名称、系统和架构。--json 输出详细 JSON。\n示例：linekin info --json",
        ("info", false) => "linekin info [--json]\nShow hostname, OS and architecture. --json emits detailed JSON.\nExample: linekin info --json",
        ("pin", true) => "linekin pin [-d PATH]\n显示本机身份 PIN，首次运行会创建身份。\n示例：linekin pin",
        ("pin", false) => "linekin pin [-d PATH]\nShow the local identity PIN, creating an identity if needed.\nExample: linekin pin",
        ("peers", true) => "linekin peers [-d PATH]\n每行显示一个已信任的对端 PIN。\n示例：linekin peers",
        ("peers", false) => "linekin peers [-d PATH]\nList trusted peer PINs, one per line.\nExample: linekin peers",
        ("forget", true) => "linekin forget PIN [-d PATH]\n删除指定 PIN 的信任记录。\n示例：linekin forget \"$PEER_PIN\"",
        ("forget", false) => "linekin forget PIN [-d PATH]\nRemove trust for a peer PIN.\nExample: linekin forget \"$PEER_PIN\"",
        ("scan", true) => "linekin scan -i IFACE [-t SECONDS] [--json] [-d PATH]\n两端同时扫描。结果依次是对端 IPv6 地址、PIN 和 trusted/untrusted 状态。--json 输出 JSON。默认 5 秒，范围 1–300 秒。\n示例：linekin scan -i en4 -t 15",
        ("scan", false) => "linekin scan -i IFACE [-t SECONDS] [--json] [-d PATH]\nScan both devices concurrently. Results contain peer IPv6 address, PIN and trusted/untrusted status. --json emits JSON. Default timeout is 5 seconds, range 1–300.\nExample: linekin scan -i en4 -t 15",
        ("pair", true) => "linekin pair -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [-d PATH]\n两端使用各自的扫描结果，比较同一组六位安全码并输入确认，成功后保存信任。\n示例：linekin pair -i en4 -a 'fe80::2%en4' -p \"$PEER_PIN\"",
        ("pair", false) => "linekin pair -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [-d PATH]\nUse each device's scan result. Compare and enter the same six-digit code on both sides to save trust.\nExample: linekin pair -i en4 -a 'fe80::2%en4' -p \"$PEER_PIN\"",
        ("connect", true) => "linekin connect -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [-d PATH]\n双方认证已信任的设备并退出。\n示例：linekin connect -i en4 -a 'fe80::2%en4' -p \"$PEER_PIN\"",
        ("connect", false) => "linekin connect -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [-d PATH]\nAuthenticate a trusted peer on both devices and exit.\nExample: linekin connect -i en4 -a 'fe80::2%en4' -p \"$PEER_PIN\"",
        ("start", true) => "linekin start -i IFACE [-a PEER_IPV6 -p PEER_PIN] [--local IPV6] [-d PATH]\n未指定地址和 PIN 时，在交互终端自动发现并选择对端。GUI 和 CLI 共用身份时请先退出 GUI。启动持续的可信会话。显示 READY 后输入 help 查看交互命令。Linux CLI 支持供网与接收，macOS 供网与接收使用桌面端，Windows 共享尚未实现。\n示例：linekin start -i en4",
        ("start", false) => "linekin start -i IFACE [-a PEER_IPV6 -p PEER_PIN] [--local IPV6] [-d PATH]\nWithout address and PIN, discover and select peers in an interactive terminal. Quit the GUI when using the same identity. Start a persistent trusted session. Enter help after READY for session commands. Linux CLI supports sharing and receiving, macOS uses the desktop app, and Windows sharing is not yet implemented.\nExample: linekin start -i en4",
        ("serve", true) => "linekin serve -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [--allow supplier|receiver] [-d PATH]\n运行 Linux 无人值守会话。--allow 指定允许自动批准的本机角色，省略时拒绝共享请求。macOS 和 Windows 不支持此服务。\n示例：linekin serve -i lk-ncm0 -a fe80::2 -p \"$PEER_PIN\" --allow supplier",
        ("serve", false) => "linekin serve -i IFACE -a PEER_IPV6 -p PEER_PIN [--local IPV6] [--allow supplier|receiver] [-d PATH]\nRun an unattended Linux session. --allow specifies the local role allowed for automatic approval. Without it, sharing requests are rejected. macOS and Windows do not support this service.\nExample: linekin serve -i lk-ncm0 -a fe80::2 -p \"$PEER_PIN\" --allow supplier",
        ("version", true) => "linekin version\n显示 CLI 版本。\n示例：linekin version",
        ("version", false) => "linekin version\nShow the CLI version.\nExample: linekin version",
        _ => unreachable!(),
    };
    let options = if zh {
        "\n\n参数：-i/--interface 接口，-a/--peer 对端地址，-p/--pin 对端 PIN，-t/--timeout 秒数，-d/--data-dir 身份目录。--local 指定本机 IPv6，默认自动选择。身份目录默认使用当前用户目录，也可设置 LINEKIN_DATA_DIR。"
    } else {
        "\n\nOptions: -i/--interface selects an interface, -a/--peer the peer address, -p/--pin the peer PIN, -t/--timeout seconds, and -d/--data-dir the identity directory. --local selects local IPv6 (automatic by default). The identity directory defaults to the current user's data directory, or LINEKIN_DATA_DIR."
    };
    format!("{text}{options}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_topics_and_aliases_match() {
        for (canonical, alias) in [
            ("links", vec!["interface", "list"]),
            ("info", vec!["device", "info"]),
            ("pin", vec!["identity", "pin"]),
            ("peers", vec!["trust", "list"]),
            ("forget", vec!["trust", "revoke"]),
            ("scan", vec!["discover"]),
            ("start", vec!["session", "start"]),
            ("serve", vec!["session", "serve"]),
        ] {
            assert_eq!(topic(&[canonical]), topic(&alias));
        }
        for name in [
            "main", "links", "info", "pin", "peers", "forget", "scan", "pair", "connect", "start",
            "serve", "version",
        ] {
            assert!(!render(name, Language::Chinese).is_empty());
            assert!(!render(name, Language::English).is_empty());
        }
    }

    #[test]
    fn language_options_and_session_help() {
        let args = ["scan", "--lang", "zh", "--help"].map(str::to_owned);
        let (lang, args) = parse_args(&args).unwrap();
        assert_eq!(lang, Language::Chinese);
        assert_eq!(args, ["scan", "--help"]);
        assert!(parse_args(&["--lang".into(), "fr".into()]).is_err());
        assert!(parse_args(&["--lang".into()]).is_err());
        for lang in [Language::Chinese, Language::English] {
            for name in ["status", "request", "approve", "cancel", "stop"] {
                assert!(session(lang).contains(name));
            }
        }
    }
}
