//! GNOME launches the desktop entry again when the last window is hidden.
//! Bind before Tauri starts so even concurrent launches queue their activation.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::MetadataExt,
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
};

pub fn acquire() -> io::Result<Option<UnixListener>> {
    let directory = linekin_core::data_directory(None).map_err(io::Error::other)?;
    let mut key = DefaultHasher::new();
    std::fs::metadata("/proc/self")?.uid().hash(&mut key);
    std::path::absolute(directory)?.hash(&mut key);
    // Abstract sockets disappear automatically on exit, including after a crash.
    let name = format!("app.linekin.desktop.{:016x}", key.finish());
    bind_or_activate(&SocketAddr::from_abstract_name(name.as_bytes())?)
}

fn bind_or_activate(addr: &SocketAddr) -> io::Result<Option<UnixListener>> {
    match UnixListener::bind_addr(addr) {
        Ok(listener) => Ok(Some(listener)),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            // No command line or user data is sent. A connection means "show".
            UnixStream::connect_addr(addr)?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

pub fn listen(listener: UnixListener, app: tauri::AppHandle) -> io::Result<()> {
    std::thread::Builder::new()
        .name("linekin-activate".into())
        .spawn(move || {
            for connection in listener.incoming() {
                match connection {
                    Ok(stream) => drop(stream),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        eprintln!("Linekin activation failed: {e}");
                        break;
                    }
                }
                let handle = app.clone();
                if app
                    .run_on_main_thread(move || super::show_main_window(&handle))
                    .is_err()
                {
                    break;
                }
            }
        })?;
    Ok(())
}

// With no event timestamp GNOME may just mark a restored window as urgent.
pub fn present_x11(window: &tauri::WebviewWindow) {
    use gtk::prelude::*;
    let Ok(gtk_window) = window.gtk_window() else {
        return;
    };
    let Some(surface) = gtk_window.window() else {
        return;
    };
    if let Some(x11) = surface.downcast_ref::<gdkx11::X11Window>() {
        // Allow the window manager to map the hidden window before presenting.
        let x11 = x11.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            if gtk_window.is_mapped() && !gtk_window.is_active() {
                gtk_window.present_with_time(gdkx11::x11_get_server_time(&x11));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_notifies_first_instance_and_exit_releases_address() {
        let name = format!("linekin.test.{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = bind_or_activate(&addr).unwrap().unwrap();
        listener.set_nonblocking(true).unwrap();
        for _ in 0..2 {
            assert!(bind_or_activate(&addr).unwrap().is_none());
            listener.accept().unwrap();
        }
        drop(listener);
        assert!(bind_or_activate(&addr).unwrap().is_some());
    }
}
