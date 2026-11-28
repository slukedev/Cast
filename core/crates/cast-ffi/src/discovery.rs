//! Engine object: discovery and stream creation.

use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
};

use cast_discovery::{Discovery, DiscoveryEvent};
use tokio::task::JoinHandle;

use crate::{
    error::CastError,
    model::{CastDevice, DeviceListener},
    runtime,
};

#[derive(Default)]
struct Running {
    discovery: Option<Discovery>,
    task: Option<JoinHandle<()>>,
}

/// Entry point for the app.
#[derive(uniffi::Object, Default)]
pub struct CastEngine {
    running: Mutex<Running>,
}

#[uniffi::export]
impl CastEngine {
    /// Creates an engine.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Starts browsing, replacing any previous browse. Callbacks arrive on a core thread.
    pub fn start_discovery(&self, listener: Arc<dyn DeviceListener>) -> Result<(), CastError> {
        self.stop_discovery();
        let rt = runtime::handle()?;
        let _guard = rt.enter();
        let (discovery, mut rx) = Discovery::start().map_err(|e| CastError::Discovery {
            message: e.to_string(),
        })?;
        let task = rt.spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    DiscoveryEvent::Found(d) => {
                        let listener = listener.clone();
                        runtime::deliver(move || {
                            listener.device_found(
                                CastDevice {
                                    id: d.id,
                                    name: d.name,
                                    model: d.model,
                                    host: d.host.to_string(),
                                    port: d.port,
                                },
                                d.instance,
                            );
                        });
                    }
                    DiscoveryEvent::Lost(instance) => {
                        let listener = listener.clone();
                        runtime::deliver(move || listener.device_lost(instance));
                    }
                }
            }
        });
        let mut running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *running = Running {
            discovery: Some(discovery),
            task: Some(task),
        };
        Ok(())
    }

    /// Re-queries the network, for example after wake or a network change.
    pub fn refresh_discovery(&self) {
        let running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(d) = &running.discovery {
            d.refresh();
        }
    }

    /// Stops browsing.
    pub fn stop_discovery(&self) {
        let mut running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(task) = running.task.take() {
            task.abort();
        }
        running.discovery = None;
    }
}

/// Parses a device address.
pub(crate) fn parse_host(device: &CastDevice) -> Result<Ipv4Addr, CastError> {
    let bad = || CastError::BadAddress {
        address: device.host.chars().take(64).collect(),
    };
    let host: Ipv4Addr = device.host.parse().map_err(|_| bad())?;
    if !host_ok(host, cfg!(test)) || device.port == 0 {
        return Err(bad());
    }
    Ok(host)
}

/// Hosts a session may be aimed at: LAN addresses only, the same rule discovery applies. Loopback
/// is accepted only in unit tests that talk to a local fake.
fn host_ok(host: Ipv4Addr, allow_loopback: bool) -> bool {
    cast_discovery::is_lan_address(host) && (allow_loopback || !host.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(host: &str, port: u16) -> CastDevice {
        CastDevice {
            id: "i".into(),
            name: "n".into(),
            model: "m".into(),
            host: host.into(),
            port,
        }
    }

    #[test]
    fn only_lan_hosts_are_accepted() {
        assert!(parse_host(&device("192.168.1.9", 8009)).is_ok());
        assert!(parse_host(&device("10.0.0.2", 8009)).is_ok());
        for bad in [
            "8.8.8.8",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "1.2.3.4",
            "nonsense",
            "",
        ] {
            assert!(parse_host(&device(bad, 8009)).is_err(), "{bad}");
        }
        assert!(parse_host(&device("192.168.1.9", 0)).is_err());
    }

    #[test]
    fn loopback_is_not_a_production_target() {
        assert!(!host_ok(Ipv4Addr::LOCALHOST, false));
        assert!(host_ok(Ipv4Addr::LOCALHOST, true));
        assert!(host_ok(Ipv4Addr::new(192, 168, 1, 9), false));
    }
}
