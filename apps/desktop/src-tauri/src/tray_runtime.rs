//! Runtime conditions for hiding the main window without losing the user's way back.

use std::fmt::Display;

pub(super) struct TraySession {
    #[cfg(target_os = "linux")]
    pub(super) checking_host: std::sync::atomic::AtomicBool,
}

impl TraySession {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            checking_host: false.into(),
        }
    }
}

pub(super) fn intercept_close(enabled: bool, tray: Option<&TraySession>) -> bool {
    enabled && tray.is_some()
}

pub(super) fn hide_if_recoverable<E: Display>(
    has_host: bool,
    hide: impl FnOnce() -> Result<(), E>,
) -> Result<(), String> {
    if !has_host {
        return Err(
            "未检测到可用的系统托盘，窗口将保持打开。要退出应用，请先关闭“关闭窗口时隐藏到后台”。"
                .into(),
        );
    }
    hide().map_err(|error| format!("隐藏窗口失败，当前会话将继续：{error}"))
}

#[cfg(target_os = "linux")]
pub(super) mod linux {
    use gio::{glib, prelude::*};
    use std::time::Duration;

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const TIMEOUT: Duration = Duration::from_millis(500);

    fn has_registered_host(reply: &glib::Variant) -> bool {
        reply
            .get::<(glib::Variant,)>()
            .and_then(|(value,)| value.get::<bool>())
            .unwrap_or(false)
    }

    pub(crate) async fn host_available() -> bool {
        // Bound bus acquisition as well as the method call. Dropping a GIO future cancels its I/O.
        let probe = async {
            let bus = gio::bus_get_future(gio::BusType::Session).await?;
            let reply = bus
                .call_future(
                    Some(WATCHER),
                    "/StatusNotifierWatcher",
                    "org.freedesktop.DBus.Properties",
                    "Get",
                    Some(&(WATCHER, "IsStatusNotifierHostRegistered").to_variant()),
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    TIMEOUT.as_millis() as i32,
                )
                .await?;
            Ok::<_, glib::Error>(has_registered_host(&reply))
        };
        bounded_host_check(TIMEOUT, probe).await
    }

    async fn bounded_host_check(
        timeout: Duration,
        probe: impl std::future::Future<Output = Result<bool, glib::Error>>,
    ) -> bool {
        matches!(
            glib::future_with_timeout(timeout, probe).await,
            Ok(Ok(true))
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn unresponsive_watcher_times_out_without_hiding() {
            let ctx = glib::MainContext::new();
            assert!(!ctx.block_on(bounded_host_check(
                Duration::from_millis(1),
                std::future::pending()
            )));
        }

        #[test]
        fn only_an_explicit_registered_host_is_usable() {
            for registered in [true, false] {
                assert_eq!(
                    has_registered_host(&(registered.to_variant(),).to_variant()),
                    registered
                );
            }
            assert!(!has_registered_host(&("true".to_variant(),).to_variant()));
            assert!(!has_registered_host(&true.to_variant()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_setup_or_disabled_preference_uses_normal_window_close() {
        let tray = TraySession::new();
        assert!(!intercept_close(true, None));
        assert!(!intercept_close(false, Some(&tray)));
        assert!(intercept_close(true, Some(&tray)));
    }

    #[test]
    fn missing_host_never_hides_window() {
        assert!(hide_if_recoverable(false, || -> Result<(), &str> { panic!("hidden") }).is_err());
    }

    #[test]
    fn hide_failure_is_reported_and_can_be_retried() {
        assert!(hide_if_recoverable(true, || Err("window busy"))
            .unwrap_err()
            .contains("window busy"));
        assert!(hide_if_recoverable(true, || Ok::<(), &str>(())).is_ok());
    }
}
