use crate::{Backend, Link, Role};
use std::{io, path::Path, sync::Arc};

/// Attaching an existing link never grants ownership of its OS device.
pub enum Start<'a> {
    Existing(&'a Link),
    Bulk {
        helper: &'a Path,
        role: Role,
        id: &'a str,
        port: &'a str,
    },
}
pub trait Session: Send {
    fn status(&mut self) -> io::Result<Option<Link>>;
    fn stop(&mut self) -> io::Result<()>;
}
pub trait UsbBackend: Send + Sync + 'static {
    fn kind(&self) -> Backend;
    fn probe(&self) -> io::Result<Vec<Link>>;
    fn start(self: Arc<Self>, request: Start<'_>) -> io::Result<Box<dyn Session>> {
        let Start::Existing(link) = request else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        attach(self, link)
    }
}

pub(crate) fn attach<B: UsbBackend + ?Sized>(
    backend: Arc<B>,
    link: &Link,
) -> io::Result<Box<dyn Session>> {
    if backend.kind() != link.backend {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut lease = Lease {
        backend,
        selected: Some(link.clone()),
    };
    lease.status()?.ok_or(io::ErrorKind::NotFound)?;
    Ok(Box::new(lease))
}
struct Lease<B: ?Sized> {
    backend: Arc<B>,
    selected: Option<Link>,
}
impl<B: UsbBackend + ?Sized> Session for Lease<B> {
    fn status(&mut self) -> io::Result<Option<Link>> {
        let Some(link) = &self.selected else {
            return Ok(None);
        };
        let found = self
            .backend
            .probe()?
            .into_iter()
            .find(|l| link.same_device(l));
        if found.is_none() {
            self.selected = None;
        }
        Ok(found)
    }
    fn stop(&mut self) -> io::Result<()> {
        self.selected = None;
        Ok(())
    }
}
