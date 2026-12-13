//! The elevated worker owns one ICS/DHCP transaction. Closing its loopback
//! socket (including on application exit) tells it to restore the adapter.
use crate::sharing_session::{LocalMode, NetworkOps};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub(crate) struct WindowsNetwork {
    guid: String,
    token: String,
    listener: Option<TcpListener>,
    worker: Option<Child>,
    connection: Option<BufReader<TcpStream>>,
    authorized: bool,
    retry_restore: bool,
}

impl WindowsNetwork {
    pub(crate) fn begin(name: &str) -> Result<Self, String> {
        let mut nonce = [0; 24];
        getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
        let guid = crate::windows_net::adapters()?
            .into_iter()
            .find(|a| a.name == name)
            .ok_or("USB adapter disappeared")?
            .guid;
        if guid.len() != 36 || !guid.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()) {
            return Err("Invalid USB adapter GUID".into());
        }
        Ok(Self {
            guid,
            token: STANDARD.encode(nonce),
            listener: None,
            worker: None,
            connection: None,
            authorized: false,
            retry_restore: false,
        })
    }

    fn status(&mut self) -> Result<Option<i32>, String> {
        self.worker
            .as_mut()
            .map(|c| c.try_wait())
            .transpose()
            .map(|s| s.flatten().map(|s| s.code().unwrap_or(-1)))
            .map_err(|e| e.to_string())
    }
}

fn spawn_elevated(script: &str) -> Result<Child, String> {
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let shell =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    Command::new(shell)
            .creation_flags(0x0800_0000)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop';try {$p=Start-Process -FilePath (Join-Path $PSHOME powershell.exe) -Verb RunAs -WindowStyle Hidden -PassThru -ArgumentList @('-NoProfile','-NonInteractive','-EncodedCommand',$env:LINEKIN_REQUEST);$null=$p.Handle;$p.WaitForExit();exit $p.ExitCode} catch {exit 1223}"])
            .env("LINEKIN_REQUEST", encoded).spawn().map_err(|e| e.to_string())
}

impl NetworkOps for WindowsNetwork {
    fn apply(&mut self, mode: LocalMode) -> Result<(), String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let role = if mode == LocalMode::Share {
            "Share"
        } else {
            "Receive"
        };
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let script = format!(
            "$expectedGuid='{}'\n$role='{role}'\n$token='{}'\n$port={port}\n{}",
            self.guid,
            self.token,
            include_str!("windows_sharing.ps1")
        );
        self.worker = Some(spawn_elevated(&script)?);
        self.listener = Some(listener);
        Ok(())
    }

    fn platform_is_pending(&self) -> bool {
        true
    }

    fn poll_platform(&mut self, _: Instant) -> Result<bool, String> {
        if self.connection.is_none() {
            if let Some(code) = self.status()? {
                return Err(format!(
                    "Windows network authorization failed (exit {code})"
                ));
            }
            let stream = match self
                .listener
                .as_ref()
                .ok_or("missing sharing listener")?
                .accept()
            {
                Ok((s, _)) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.to_string()),
            };
            stream.set_nonblocking(false).map_err(|e| e.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_millis(500)))
                .map_err(|e| e.to_string())?;
            let mut conn = BufReader::new(stream);
            let mut proof = vec![0; self.token.len()];
            if conn.read_exact(&mut proof).is_err() || proof != self.token.as_bytes() {
                return Ok(false);
            }
            conn.get_mut().write_all(b"G").map_err(|e| e.to_string())?;
            self.authorized = true;
            self.connection = Some(conn);
            self.listener.take();
        }
        let conn = self.connection.as_mut().unwrap();
        conn.get_mut()
            .set_nonblocking(true)
            .map_err(|e| e.to_string())?;
        let mut first = [0];
        match conn.get_ref().peek(&mut first) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e.to_string()),
            Ok(0) => return Err("Windows sharing worker disconnected".into()),
            Ok(_) => {}
        }
        conn.get_mut()
            .set_nonblocking(false)
            .map_err(|e| e.to_string())?;
        let mut line = String::new();
        conn.read_line(&mut line).map_err(|e| e.to_string())?;
        if line.trim() == "READY" {
            Ok(true)
        } else {
            Err(line.trim().to_owned())
        }
    }

    fn rollback(&mut self) -> Result<(), String> {
        self.listener.take();
        self.connection.take();
        if !self.authorized {
            return Ok(());
        }
        if self.retry_restore {
            let script = format!(
                "$recoverToken='{}'\n{}",
                self.token,
                include_str!("windows_sharing.ps1")
            );
            self.worker = Some(spawn_elevated(&script)?);
            self.retry_restore = false;
        }
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match self.status()? {
                Some(0) => return Ok(()),
                Some(_) => {
                    self.retry_restore = true;
                    return Err(crate::sharing_session::ROLLBACK_VERIFICATION_TIMED_OUT.into());
                }
                None if Instant::now() >= until => {
                    return Err("Windows is restoring the network".into())
                }
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}
