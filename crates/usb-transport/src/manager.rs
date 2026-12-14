use crate::{backends, Backend, Link, Session, Start, UsbBackend};
use std::{collections::BTreeMap, io, sync::Arc};

/// Probe in backend priority order. Never start a helper as a side effect of listing.
#[derive(Clone)]
pub struct Manager {
    drivers: BTreeMap<Backend, Arc<dyn UsbBackend>>,
}
impl Default for Manager {
    fn default() -> Self {
        let mut manager = Self::empty();
        manager.register(backends::native::Native);
        #[cfg(target_os = "linux")]
        {
            manager.register(backends::apple_ncm::AppleNcm);
            manager.register(backends::ncm_gadget::NcmGadget);
            manager.register(backends::usb_bulk::UsbBulk);
        }
        manager
    }
}
impl Manager {
    pub fn empty() -> Self {
        Self {
            drivers: BTreeMap::new(),
        }
    }
    pub fn register(&mut self, backend: impl UsbBackend) {
        self.drivers.insert(backend.kind(), Arc::new(backend));
    }
    pub fn probe(&self) -> io::Result<Vec<Link>> {
        let mut links = Vec::new();
        for (kind, driver) in &self.drivers {
            for link in driver.probe()? {
                if link.backend != *kind || link.ifindex == 0 || link.interface.is_empty() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if !links.iter().any(|l: &Link| l.interface == link.interface) {
                    links.push(link);
                }
            }
        }
        links.sort_by(|a, b| (a.backend, &a.interface).cmp(&(b.backend, &b.interface)));
        Ok(links)
    }
    pub fn resolve(&self, name: &str) -> io::Result<Option<Link>> {
        Ok(self.probe()?.into_iter().find(|l| l.interface == name))
    }
    pub fn start(&self, request: Start<'_>) -> io::Result<Box<dyn Session>> {
        let kind = match &request {
            Start::Existing(l) => l.backend,
            Start::Bulk { .. } => Backend::UsbBulk,
        };
        self.drivers
            .get(&kind)
            .ok_or(io::ErrorKind::Unsupported)?
            .clone()
            .start(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Role;
    use std::sync::atomic::{AtomicU32, Ordering};
    struct Mock(Backend, Arc<AtomicU32>);
    impl UsbBackend for Mock {
        fn kind(&self) -> Backend {
            self.0
        }
        fn probe(&self) -> io::Result<Vec<Link>> {
            Ok(vec![Link {
                interface: "test0".into(),
                ifindex: self.1.load(Ordering::SeqCst),
                physical_port: "1-1".into(),
                backend: self.0,
                role: Role::Host,
                native: None,
            }])
        }
    }
    #[test]
    fn priority_and_external_ownership() {
        let generation = Arc::new(AtomicU32::new(7));
        let mut m = Manager::empty();
        for kind in [Backend::UsbBulk, Backend::NcmGadget, Backend::Native] {
            m.register(Mock(kind, generation.clone()));
        }
        let links = m.probe().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].backend, Backend::Native);
        let mut session = m.start(Start::Existing(&links[0])).unwrap();
        session.stop().unwrap();
        session.stop().unwrap();
        assert!(session.status().unwrap().is_none());
        assert_eq!(m.probe().unwrap(), links);
        let mut session = m.start(Start::Existing(&links[0])).unwrap();
        generation.store(8, Ordering::SeqCst);
        assert!(session.status().unwrap().is_none());
        assert!(m.start(Start::Existing(&links[0])).is_err());
        generation.store(7, Ordering::SeqCst);
        assert!(session.status().unwrap().is_none());
    }
}
