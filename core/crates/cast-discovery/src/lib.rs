//! Browses `_googlecast._tcp.local.` and reports devices as they appear and disappear.

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::{runtime::Handle, sync::mpsc, task::AbortHandle};

/// Service type browsed.
pub const SERVICE_TYPE: &str = "_googlecast._tcp.local.";

/// A Cast receiver on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Stable device id from the `id` TXT record.
    pub id: String,
    /// Full mDNS instance name, matched against `DiscoveryEvent::Lost`.
    pub instance: String,
    /// Friendly name from `fn`.
    pub name: String,
    /// Model from `md`.
    pub model: String,
    /// IPv4 address to connect to.
    pub host: Ipv4Addr,
    /// TLS port, normally 8009.
    pub port: u16,
}

/// Change in the set of visible devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    /// Device resolved or updated.
    Found(Device),
    /// Device went away; carries the full mDNS instance name.
    Lost(String),
}

/// Discovery failures.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// The mDNS daemon could not start, usually because local network access is denied.
    #[error("mDNS daemon failed: {0}")]
    Daemon(String),
}

/// Most devices kept at once; further ones are ignored until some disappear.
pub const MAX_DEVICES: usize = 64;
/// Most TXT properties a service may carry before it is considered hostile.
const MAX_TXT_PROPERTIES: usize = 32;
/// Sustained events per second passed on; bursts up to twice this.
const EVENTS_PER_SECOND: f64 = 20.0;

/// Admission control for discovered devices: a cap on how many are tracked, one entry per device
/// id, and a token bucket on event rate, so spoofed mDNS answers cannot flood the UI.
#[derive(Debug)]
pub struct Roster {
    by_instance: std::collections::HashMap<String, String>,
    tokens: f64,
    last: std::time::Instant,
}

impl Default for Roster {
    fn default() -> Self {
        Self {
            by_instance: std::collections::HashMap::new(),
            tokens: EVENTS_PER_SECOND * 2.0,
            last: std::time::Instant::now(),
        }
    }
}

impl Roster {
    fn allow_rate(&mut self, now: std::time::Instant) -> bool {
        let gained = now.saturating_duration_since(self.last).as_secs_f64() * EVENTS_PER_SECOND;
        self.last = now;
        self.tokens = (self.tokens + gained).min(EVENTS_PER_SECOND * 2.0);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Decides whether an event should reach the caller, tracking the roster as a side effect.
    pub fn admit(&mut self, event: DiscoveryEvent) -> Option<DiscoveryEvent> {
        self.admit_at(event, std::time::Instant::now())
    }

    fn admit_at(
        &mut self,
        event: DiscoveryEvent,
        now: std::time::Instant,
    ) -> Option<DiscoveryEvent> {
        match event {
            DiscoveryEvent::Found(device) => {
                let known = self.by_instance.contains_key(&device.instance);
                if !known {
                    let id_taken = self
                        .by_instance
                        .iter()
                        .any(|(instance, id)| *id == device.id && *instance != device.instance);
                    if id_taken || self.by_instance.len() >= MAX_DEVICES {
                        return None;
                    }
                } else if self.by_instance.get(&device.instance) != Some(&device.id) {
                    return None;
                }
                if !self.allow_rate(now) {
                    return None;
                }
                self.by_instance
                    .insert(device.instance.clone(), device.id.clone());
                Some(DiscoveryEvent::Found(device))
            }
            DiscoveryEvent::Lost(instance) => self
                .by_instance
                .remove(&instance)
                .map(|_| DiscoveryEvent::Lost(instance)),
        }
    }
}

struct Running {
    daemon: ServiceDaemon,
    pump: AbortHandle,
}

/// A running browse. Dropping it stops the daemon.
pub struct Discovery {
    running: Mutex<Option<Running>>,
    roster: Arc<Mutex<Roster>>,
    events: mpsc::Sender<DiscoveryEvent>,
    runtime: Handle,
}

fn begin(
    events: &mpsc::Sender<DiscoveryEvent>,
    runtime: &Handle,
    roster: &Arc<Mutex<Roster>>,
) -> Result<Running, DiscoveryError> {
    let daemon = ServiceDaemon::new().map_err(|e| DiscoveryError::Daemon(e.to_string()))?;
    let browse = daemon
        .browse(SERVICE_TYPE)
        .map_err(|e| DiscoveryError::Daemon(e.to_string()))?;
    let events = events.clone();
    let roster = roster.clone();
    let pump = runtime
        .spawn(async move {
            while let Ok(event) = browse.recv_async().await {
                let out = match event {
                    ServiceEvent::ServiceResolved(info) => {
                        device_from_service(&info).map(DiscoveryEvent::Found)
                    }
                    ServiceEvent::ServiceRemoved(_, name) => Some(DiscoveryEvent::Lost(name)),
                    _ => None,
                };
                let admitted = out.and_then(|event| {
                    roster
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .admit(event)
                });
                if let Some(out) = admitted
                    && events.send(out).await.is_err()
                {
                    break;
                }
            }
        })
        .abort_handle();
    Ok(Running { daemon, pump })
}

impl Discovery {
    /// Starts browsing. Events arrive on the returned bounded channel. Must be called inside a
    /// tokio runtime.
    pub fn start() -> Result<(Self, mpsc::Receiver<DiscoveryEvent>), DiscoveryError> {
        let (events, rx) = mpsc::channel(64);
        let runtime = Handle::try_current().map_err(|e| DiscoveryError::Daemon(e.to_string()))?;
        let roster = Arc::new(Mutex::new(Roster::default()));
        let running = begin(&events, &runtime, &roster)?;
        Ok((
            Self {
                running: Mutex::new(Some(running)),
                roster,
                events,
                runtime,
            },
            rx,
        ))
    }

    /// Starts a fresh browse on new sockets, for example after the Mac wakes or the network
    /// changes. A new daemon rebinds to the current interfaces and queries from scratch, which an
    /// extra query on the old sockets would not do. Devices known to the caller stay in its list
    /// and are refreshed when they answer again.
    pub fn refresh(&self) {
        let mut guard = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match begin(&self.events, &self.runtime, &self.roster) {
            Ok(fresh) => {
                if let Some(old) = guard.replace(fresh) {
                    stop(&old);
                }
            }
            Err(e) => tracing::debug!("re-browse failed, keeping the old daemon: {e}"),
        }
    }
}

fn stop(running: &Running) {
    running.pump.abort();
    let _ = running.daemon.shutdown();
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let running = self
            .running
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(running) = running {
            stop(&running);
        }
    }
}

/// Whether `ip` is somewhere a Cast device can plausibly be: a private, link-local, loopback or
/// carrier-grade NAT (VPN overlay) address. A spoofed mDNS record pointing at a public address is
/// dropped before the app connects or serves anything to it.
pub fn is_lan_address(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private()
        || ip.is_link_local()
        || ip.is_loopback()
        || (a == 100 && (64..128).contains(&b))
}

fn clean(value: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Maps a resolved mDNS service to a [`Device`], skipping entries without a LAN IPv4 address, an
/// id or a port. Text fields come from the network and are length limited and stripped of control
/// characters.
pub fn device_from_service(info: &ServiceInfo) -> Option<Device> {
    let host = info.get_addresses().iter().find_map(|a| match a {
        IpAddr::V4(v4) if is_lan_address(*v4) => Some(*v4),
        _ => None,
    })?;
    if info.get_port() == 0 || info.get_properties().iter().count() > MAX_TXT_PROPERTIES {
        return None;
    }
    let txt = |key: &str| info.get_property_val_str(key);
    let name = txt("fn").and_then(|v| clean(v, 128)).or_else(|| {
        info.get_fullname()
            .split('.')
            .next()
            .and_then(|v| clean(v, 128))
    })?;
    Some(Device {
        id: txt("id").and_then(|v| clean(v, 64))?,
        instance: info.get_fullname().chars().take(256).collect(),
        name,
        model: txt("md")
            .and_then(|v| clean(v, 64))
            .unwrap_or_else(|| "Google Cast".into()),
        host,
        port: info.get_port(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(txt: &[(&str, &str)], ip: &str) -> ServiceInfo {
        ServiceInfo::new(SERVICE_TYPE, "Chromecast-abc", "host.local.", ip, 8009, txt).unwrap()
    }

    #[test]
    fn keeps_the_instance_name_for_lost_events() {
        let device = device_from_service(&service(&[("id", "x")], "192.168.1.20")).unwrap();
        assert_eq!(device.instance, "Chromecast-abc._googlecast._tcp.local.");
    }

    #[test]
    fn maps_txt_records() {
        let info = service(
            &[
                ("id", "abc123"),
                ("fn", "Living Room TV"),
                ("md", "Chromecast Ultra"),
            ],
            "192.168.1.20",
        );
        let device = device_from_service(&info).unwrap();
        assert_eq!(device.id, "abc123");
        assert_eq!(device.name, "Living Room TV");
        assert_eq!(device.model, "Chromecast Ultra");
        assert_eq!(
            (device.host, device.port),
            (Ipv4Addr::new(192, 168, 1, 20), 8009)
        );
    }

    #[test]
    fn skips_services_without_an_id() {
        assert!(device_from_service(&service(&[("fn", "TV")], "192.168.1.20")).is_none());
    }

    #[test]
    fn falls_back_to_the_instance_name() {
        let device = device_from_service(&service(&[("id", "x")], "192.168.1.20")).unwrap();
        assert_eq!(device.name, "Chromecast-abc");
        assert_eq!(device.model, "Google Cast");
    }

    #[test]
    fn ignores_ipv6_only_services() {
        assert!(device_from_service(&service(&[("id", "x")], "fe80::1")).is_none());
    }

    #[test]
    fn public_addresses_are_dropped() {
        assert!(device_from_service(&service(&[("id", "x")], "8.8.8.8")).is_none());
        assert!(device_from_service(&service(&[("id", "x")], "100.100.1.1")).is_some());
        assert!(!is_lan_address(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_lan_address(Ipv4Addr::UNSPECIFIED));
        assert!(!is_lan_address(Ipv4Addr::new(224, 0, 0, 251)));
    }

    #[test]
    fn hostile_text_is_cleaned_and_bounded() {
        let long = "n".repeat(500);
        let info = service(
            &[("id", "id\u{7}1"), ("fn", &long), ("md", "\u{1b}[31mEvil")],
            "192.168.1.20",
        );
        let device = device_from_service(&info).unwrap();
        assert_eq!(device.id, "id1");
        assert_eq!(device.name.chars().count(), 128);
        assert_eq!(device.model, "[31mEvil");
        assert!(device_from_service(&service(&[("id", "\u{7}")], "192.168.1.20")).is_none());
    }

    #[test]
    fn zero_ports_are_dropped() {
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            "x",
            "h.local.",
            "192.168.1.2",
            0,
            &[("id", "x")][..],
        )
        .unwrap();
        assert!(device_from_service(&info).is_none());
    }

    #[tokio::test]
    async fn refresh_keeps_the_event_channel_open() {
        let Ok((discovery, mut rx)) = Discovery::start() else {
            return;
        };
        discovery.refresh();
        discovery.refresh();
        assert!(
            rx.try_recv().is_err(),
            "no spurious events, channel still open"
        );
        drop(discovery);
    }

    fn found(instance: &str, id: &str) -> DiscoveryEvent {
        DiscoveryEvent::Found(Device {
            id: id.into(),
            instance: instance.into(),
            name: "n".into(),
            model: "m".into(),
            host: Ipv4Addr::new(192, 168, 1, 2),
            port: 8009,
        })
    }

    #[test]
    fn roster_caps_the_device_count() {
        let mut roster = Roster::default();
        let start = std::time::Instant::now();
        let mut admitted = 0;
        for i in 0..1500 {
            let at = start + std::time::Duration::from_secs(i);
            admitted += usize::from(
                roster
                    .admit_at(found(&format!("i{i}"), &format!("id{i}")), at)
                    .is_some(),
            );
        }
        assert_eq!(admitted, MAX_DEVICES);
    }

    #[test]
    fn roster_keeps_one_entry_per_device_id() {
        let mut roster = Roster::default();
        assert!(roster.admit(found("a", "same")).is_some());
        assert!(
            roster.admit(found("b", "same")).is_none(),
            "second instance claiming the id"
        );
        assert!(
            roster.admit(found("a", "same")).is_some(),
            "the owner may update"
        );
        assert!(
            roster.admit(found("a", "other")).is_none(),
            "an instance cannot change id"
        );
        assert!(
            roster.admit(DiscoveryEvent::Lost("b".into())).is_none(),
            "never announced"
        );
        assert!(roster.admit(DiscoveryEvent::Lost("a".into())).is_some());
        assert!(
            roster.admit(found("b", "same")).is_some(),
            "the id is free again"
        );
    }

    #[test]
    fn roster_limits_the_event_rate_and_recovers() {
        let mut roster = Roster::default();
        let start = std::time::Instant::now();
        let burst = (0..200)
            .filter(|_| roster.admit_at(found("a", "x"), start).is_some())
            .count();
        assert!((38..=41).contains(&burst), "burst was {burst}");
        let later = start + std::time::Duration::from_secs(2);
        assert!(roster.admit_at(found("a", "x"), later).is_some());
    }

    #[test]
    fn services_with_many_txt_records_are_dropped() {
        let pairs: Vec<(String, String)> = (0..40).map(|i| (format!("k{i}"), "v".into())).collect();
        let mut txt: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        txt.push(("id", "x"));
        assert!(device_from_service(&service(&txt, "192.168.1.20")).is_none());
    }
}
