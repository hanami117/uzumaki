//! AirPlay speakers on the local network, from mDNS (browse only: no connection to any device).
//! A speaker usually shows up twice: `_airplay._tcp` (`<Name>._airplay._tcp.local.`, AirPlay 2) and
//! `_raop._tcp` (`<MAC>@<Name>._raop._tcp.local.`, AirPlay 1). They are merged by name.
//!
//! Two ways in: [`discover`] browses once for a fixed time (the command line tool, reconnecting by
//! name), and [`Browser`] keeps browsing and reports every change, for the picker while it is open.
//! [`outputs`] turns the raw devices into the picker's rows: audio devices only, this computer
//! hidden, a set of devices that plays as one speaker shown once (a stereo pair of HomePods, the
//! HomePods of an Apple TV's home theater). [`Settle`] keeps a possible set member out of the list
//! until its set is known, so the picker never shows two HomePods that then merge into one row.
//!
//! A set plays on every one of its HomePods, each fed the whole stereo stream (each plays its own
//! side): no member passes the audio on to the others for a sender like ours, and an Apple TV never
//! passes it on to the HomePods it uses as speakers (measured by Music Assistant, whose AirPlay
//! provider plays sets this way). So a set's row carries its other HomePods ([`Device::with`]),
//! and the session runs one helper for each.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const AIRPLAY: &str = "_airplay._tcp.local.";
const RAOP: &str = "_raop._tcp.local.";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    /// The mDNS instance name (`Bedroom`, or `AABBCCDDEEFF@Bedroom` for RAOP).
    pub instance: String,
    pub port: u16,
    pub txt: Vec<(String, String)>,
}

impl Service {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.txt.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// The name the user sees in Apple's picker.
    pub name: String,
    pub ip: IpAddr,
    /// The mDNS host name (`Bedroom.local.`).
    pub hostname: String,
    pub airplay: Option<Service>,
    pub raop: Option<Service>,
    /// The other speakers of its set, for a picker row that is a set (see [`outputs`]): they play
    /// along with it, each fed the same audio. Empty for a single speaker and for raw devices.
    pub with: Vec<Device>,
}

impl Device {
    pub fn model(&self) -> &str {
        self.airplay.as_ref().and_then(|s| s.get("model")).or_else(|| self.raop.as_ref().and_then(|s| s.get("am"))).unwrap_or("?")
    }
}

/// The speaker's name from an mDNS full name: the instance before the service type, without the
/// RAOP `<MAC>@` prefix.
pub fn device_name(fullname: &str, ty: &str) -> String {
    let instance = fullname.strip_suffix(ty).unwrap_or(fullname).trim_end_matches('.');
    match instance.split_once('@') {
        Some((mac, name)) if !mac.is_empty() && mac.chars().all(|c| c.is_ascii_hexdigit()) => name.to_string(),
        _ => instance.to_string(),
    }
}

/// The device called `target` (case-insensitive, exact name).
pub fn pick<'a>(devices: &'a [Device], target: &str) -> Option<&'a Device> {
    devices.iter().find(|d| d.name.eq_ignore_ascii_case(target.trim()))
}

/// Browses for up to `timeout`. With `target`, stops early once that device has both services
/// (or 1.5 s after its first one, for a speaker that only has one).
pub fn discover(timeout: Duration, target: Option<&str>) -> Result<Vec<Device>, String> {
    let mdns = mdns_sd::ServiceDaemon::new().map_err(|e| format!("mDNS: {e}"))?;
    let rx_airplay = mdns.browse(AIRPLAY).map_err(|e| format!("mDNS browse: {e}"))?;
    let rx_raop = mdns.browse(RAOP).map_err(|e| format!("mDNS browse: {e}"))?;
    let mut found: BTreeMap<String, Device> = BTreeMap::new();
    let start = Instant::now();
    let mut target_seen: Option<Instant> = None;
    while start.elapsed() < timeout {
        let mut got = false;
        for (rx, ty) in [(&rx_airplay, AIRPLAY), (&rx_raop, RAOP)] {
            while let Ok(event) = rx.try_recv() {
                got = true;
                absorb(&mut found, event, ty);
            }
        }
        if let Some(t) = target
            && let Some(d) = found.get(&t.trim().to_lowercase())
        {
            let seen = *target_seen.get_or_insert_with(Instant::now);
            // A member of a set waits for the rest of its set too: they all play.
            let whole = d.set().is_none_or(|_| set_known(d, &found));
            if (d.airplay.is_some() && d.raop.is_some() && whole) || seen.elapsed() > Duration::from_millis(1500) {
                break;
            }
        }
        if !got {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = mdns.shutdown();
    Ok(found.into_values().collect())
}

/// Applies one mDNS event to the devices found so far (keyed by lowercased name). Returns whether
/// anything changed.
fn absorb(found: &mut BTreeMap<String, Device>, event: mdns_sd::ServiceEvent, ty: &str) -> bool {
    match event {
        mdns_sd::ServiceEvent::ServiceResolved(info) => {
            let name = device_name(info.get_fullname(), ty);
            let Some(ip) = best_ip(info.get_addresses().iter().copied()) else { return false };
            let service = Service {
                instance: info.get_fullname().strip_suffix(ty).unwrap_or(info.get_fullname()).trim_end_matches('.').to_string(),
                port: info.get_port(),
                txt: info.get_properties().iter().map(|p| (p.key().to_string(), p.val_str().to_string())).collect(),
            };
            let d = found.entry(name.to_lowercase()).or_insert_with(|| Device {
                name: name.clone(),
                ip,
                hostname: info.get_hostname().to_string(),
                airplay: None,
                raop: None,
                with: Vec::new(),
            });
            let before = d.clone();
            if ty == AIRPLAY {
                d.airplay = Some(service);
                d.ip = ip; // the AirPlay 2 record's address wins
                d.hostname = info.get_hostname().to_string();
            } else {
                d.raop = Some(service);
            }
            *d != before || before.airplay.is_none() && before.raop.is_none()
        }
        mdns_sd::ServiceEvent::ServiceRemoved(_, fullname) => {
            let key = device_name(&fullname, ty).to_lowercase();
            let Some(d) = found.get_mut(&key) else { return false };
            if ty == AIRPLAY {
                d.airplay = None;
            } else {
                d.raop = None;
            }
            if d.airplay.is_none() && d.raop.is_none() {
                found.remove(&key);
            }
            true
        }
        _ => false,
    }
}

/// Browses until dropped (or [`Browser::stop`]) and hands every change of the device list to
/// `on_change`, on its own thread. Nothing runs on the network once it has stopped.
pub struct Browser {
    stop: Arc<AtomicBool>,
}

impl Browser {
    pub fn start(on_change: impl Fn(Vec<Device>) + Send + 'static) -> Result<Self, String> {
        let mdns = mdns_sd::ServiceDaemon::new().map_err(|e| format!("mDNS: {e}"))?;
        let rx_airplay = mdns.browse(AIRPLAY).map_err(|e| format!("mDNS browse: {e}"))?;
        let rx_raop = mdns.browse(RAOP).map_err(|e| format!("mDNS browse: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        std::thread::Builder::new()
            .name("airplay-browse".into())
            .spawn(move || {
                let mut found: BTreeMap<String, Device> = BTreeMap::new();
                // A speaker's two records land a few milliseconds apart: report once they settle.
                let mut dirty: Option<Instant> = None;
                let mut settle = Settle::default();
                let mut recheck: Option<Instant> = None;
                let mut shown: Option<Vec<Device>> = None;
                while !quit.load(Ordering::SeqCst) {
                    let mut got = false;
                    for (rx, ty) in [(&rx_airplay, AIRPLAY), (&rx_raop, RAOP)] {
                        while let Ok(event) = rx.try_recv() {
                            got = true;
                            if absorb(&mut found, event, ty) {
                                dirty.get_or_insert_with(Instant::now);
                            }
                        }
                    }
                    let now = Instant::now();
                    if dirty.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(120)) || recheck.is_some_and(|t| now >= t) {
                        dirty = None;
                        let (visible, next) = settle.visible(&found, now);
                        recheck = next;
                        if shown.as_ref() != Some(&visible) {
                            on_change(visible.clone());
                            shown = Some(visible);
                        }
                    }
                    if !got {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                let _ = mdns.shutdown();
            })
            .map_err(|e| e.to_string())?;
        Ok(Browser { stop })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How long a possible set member waits for its set to be known before it shows alone.
pub const MEMBER_SETTLE: Duration = Duration::from_millis(400);

/// Which devices the picker may show yet. mDNS records come in pieces: a HomePod's `_raop` record
/// (no set information) or one member's `_airplay` record can land before the rest, and showing
/// them would show "Living Room" and "Living Room (2)" that a moment later merge into one row.
/// So a HomePod waits until its `_airplay` TXT is known and, when it is in a set, until the set is
/// (see [`set_known`]): every member of a home theater, or both HomePods of a stereo pair or the
/// pair's leader (`igl=1`; the leader's row is the pair's, and the other member is folded into it
/// when it comes). The Apple TV of a home theater waits for its set too. After [`MEMBER_SETTLE`]
/// from its first record a device shows anyway (a set whose other half is off, a speaker with one
/// record). Other devices show at once. Nothing is asked of the network: this only delays what is
/// reported.
#[derive(Default)]
pub struct Settle {
    first_seen: HashMap<String, Instant>,
}

impl Settle {
    /// The devices to show now (keys as in `found`), and when to look again for one still held.
    pub fn visible(&mut self, found: &BTreeMap<String, Device>, now: Instant) -> (Vec<Device>, Option<Instant>) {
        self.first_seen.retain(|k, _| found.contains_key(k));
        let resolved = |d: &Device| d.airplay.is_some();
        let mut out = Vec::new();
        let mut next: Option<Instant> = None;
        for (key, d) in found {
            let first = *self.first_seen.entry(key.clone()).or_insert(now);
            let ready = if d.set().is_some() {
                set_known(d, found)
            } else if matches!(d.kind(), Kind::HomePod | Kind::HomePodMini) {
                resolved(d)
            } else {
                true
            };
            let due = first + MEMBER_SETTLE;
            if ready || now >= due {
                out.push(d.clone());
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        (out, next)
    }
}

/// Whether the set of `d` is known well enough to show its row: every member of a home theater
/// has its `_airplay` record (they carry the set's size), or for a stereo pair both HomePods do or
/// its leader does. A device in no set: whether its record is there.
fn set_known(d: &Device, found: &BTreeMap<String, Device>) -> bool {
    if d.airplay.is_none() {
        return false;
    }
    let Some(set) = d.set() else { return true };
    let mates: Vec<&Device> = found.values().filter(|o| o.airplay.is_some() && o.set().as_ref() == Some(&set)).collect();
    mates.len() >= set.size || (set.pair() && mates.iter().any(|o| o.leads()))
}

/// A set of devices that plays as one speaker, from the keys that stay the same whoever plays to
/// them (`gid`, `pgid` and `igl` change with every session).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Set {
    /// `ht:<psgid>` for the home theater of an Apple TV, `ts:<tsid>` for a stereo pair.
    pub id: String,
    /// Its members, the Apple TV of a home theater included.
    pub size: usize,
}

impl Set {
    fn pair(&self) -> bool {
        self.id.starts_with("ts:")
    }
}

/// What a device is, for its icon in the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    HomePod,
    HomePodMini,
    AppleTv,
    Tv,
    Speaker,
    Computer,
}

impl Kind {
    pub fn of(model: &str, features: Option<u64>) -> Self {
        let m = model.trim();
        if m.starts_with("AudioAccessory5") {
            Kind::HomePodMini
        } else if m.starts_with("AudioAccessory") {
            Kind::HomePod
        } else if m.starts_with("AppleTV") {
            Kind::AppleTv
        } else if m.starts_with("Mac") || m.starts_with("iMac") {
            Kind::Computer
        } else if features.is_some_and(|f| f & 1 != 0) {
            Kind::Tv // bit 0: video
        } else {
            Kind::Speaker
        }
    }

    /// A short word for lists (`uzu airplay list`).
    pub fn label(self) -> &'static str {
        match self {
            Kind::HomePod | Kind::HomePodMini => "HomePod",
            Kind::AppleTv => "Apple TV",
            Kind::Tv => "TV",
            Kind::Speaker => "Speaker",
            Kind::Computer => "Computer",
        }
    }
}

/// One row of the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// Stable for a device (its `deviceid`, else its lowercased name).
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Two HomePods set up as a stereo pair, shown once.
    pub pair: bool,
    /// The device says it wants a password (`pw=true`).
    pub password: bool,
}

impl Device {
    /// The AirPlay feature bits (`features` on `_airplay`, `ft` on `_raop`): "0xLOW,0xHIGH".
    pub fn features(&self) -> Option<u64> {
        let raw = self.airplay.as_ref().and_then(|s| s.get("features").or(s.get("ft"))).or_else(|| self.raop.as_ref().and_then(|s| s.get("ft")))?;
        let mut parts = raw.split(',').map(|p| u64::from_str_radix(p.trim().trim_start_matches("0x").trim_start_matches("0X"), 16));
        let low = parts.next()?.ok()?;
        let high = parts.next().and_then(Result::ok).unwrap_or(0);
        Some(low | (high << 32))
    }

    /// The status flags (`flags` on `_airplay`, `sf` on `_raop`).
    fn status_flags(&self) -> Option<u64> {
        let raw = self.txt("flags").or_else(|| self.raop.as_ref().and_then(|s| s.get("sf")))?;
        u64::from_str_radix(raw.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
    }

    /// Another sender plays to it now (status flag bit 17, "receiver session is active"). Seen
    /// live: a HomePod mini playing from an iPhone advertised `flags=0x1b8c04` (idle: `0x98404`).
    pub fn busy(&self) -> bool {
        self.status_flags().is_some_and(|f| f & 0x2_0000 != 0)
    }

    fn txt(&self, key: &str) -> Option<&str> {
        self.airplay.as_ref().and_then(|s| s.get(key)).or_else(|| self.raop.as_ref().and_then(|s| s.get(key)))
    }

    pub fn id(&self) -> String {
        match self.txt("deviceid").filter(|v| !v.is_empty()) {
            Some(id) => id.to_lowercase(),
            None => match self.raop.as_ref().and_then(|r| r.instance.split_once('@')) {
                Some((mac, _)) if !mac.is_empty() => mac.to_lowercase(),
                _ => self.name.to_lowercase(),
            },
        }
    }

    pub fn wants_password(&self) -> bool {
        self.txt("pw").is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
    }

    pub fn kind(&self) -> Kind {
        Kind::of(self.model(), self.features())
    }

    /// It leads its group (`igl=1`): for a stereo pair, the member whose row is the pair's.
    fn leads(&self) -> bool {
        self.txt("igl") == Some("1")
    }

    /// The id two HomePods of a stereo pair share (`tsid`), if this is one of them.
    fn pair_id(&self) -> Option<&str> {
        matches!(self.kind(), Kind::HomePod | Kind::HomePodMini).then(|| self.txt("tsid")).flatten().filter(|v| !v.is_empty())
    }

    /// The set it plays in, if any: the home theater of an Apple TV (`psgtp=1`, the set's id
    /// `psgid`, its size `psgsz`, the Apple TV `pgmid=0` and its HomePods 1, 2), else a stereo pair
    /// (`tsid`). A HomePod in both (a stereo pair as an Apple TV's speakers) is in the home theater.
    /// Seen live: an Apple TV with a stereo pair, `psgsz=3` on all three, the HomePods `tsid` too.
    pub fn set(&self) -> Option<Set> {
        if self.txt("psgtp") == Some("1")
            && let Some(id) = self.txt("psgid").filter(|v| !v.is_empty())
        {
            let size = self.txt("psgsz").and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(2);
            return Some(Set { id: format!("ht:{}", id.to_uppercase()), size });
        }
        self.pair_id().map(|p| Set { id: format!("ts:{}", p.to_uppercase()), size: 2 })
    }

    /// Its place in a home theater (`pgmid`: 0 for the Apple TV, 1 and up for its HomePods).
    fn place(&self) -> Option<u32> {
        self.txt("pgmid").and_then(|v| v.parse().ok())
    }

    /// It plays the audio of its set: a HomePod of it. The Apple TV of a home theater does not (it
    /// never passes a stream on to its HomePods): it is left out, as Music Assistant's "Play on
    /// HomePods only" does; that also takes no pairing.
    fn speaks(&self) -> bool {
        matches!(self.kind(), Kind::HomePod | Kind::HomePodMini) || (self.place().is_some_and(|p| p > 0) && self.kind() != Kind::AppleTv)
    }

    /// The name it goes by: its own, or for a set's row the name of one of the set's speakers.
    pub fn answers_to(&self, name: &str) -> bool {
        let name = name.trim();
        self.name.eq_ignore_ascii_case(name) || self.with.iter().any(|d| d.name.eq_ignore_ascii_case(name))
    }
}

/// "Living Room (3)" → "Living Room": the suffix the system adds to a second device of one name.
fn plain_name(name: &str) -> &str {
    match name.rsplit_once(" (") {
        Some((base, n)) if n.ends_with(')') && n[..n.len() - 1].chars().all(|c| c.is_ascii_digit()) && !base.is_empty() => base,
        _ => name,
    }
}

/// The picker's rows from the devices seen: those that take audio, without this computer (`own`
/// are its addresses), sorted by name. A set (see [`Device::set`]) is one row: its first speaker
/// (the HomePod with the lowest `pgmid` of a home theater, the leader `igl=1` of a stereo pair,
/// else the plainest name) under the plain room name, with its other speakers in [`Device::with`].
/// The Apple TV of a home theater has no row of its own while a HomePod of its set is seen.
pub fn outputs(devices: &[Device], own: &[IpAddr]) -> Vec<(Output, Device)> {
    let mut rows: Vec<(Output, Device)> = Vec::new();
    let mut sets: BTreeMap<String, Vec<&Device>> = BTreeMap::new();
    for d in devices {
        if own.contains(&d.ip) {
            continue;
        }
        // Bit 9: audio. A device with no feature bits at all is kept (old AirPort Express).
        if d.features().is_some_and(|f| f & (1 << 9) == 0) {
            continue;
        }
        match d.set() {
            Some(set) => sets.entry(set.id).or_default().push(d),
            None => rows.push((single(d), Device { with: Vec::new(), ..d.clone() })),
        }
    }
    for members in sets.into_values() {
        let mut speakers: Vec<&Device> = members.iter().copied().filter(|d| d.speaks()).collect();
        if speakers.is_empty() {
            // Only the Apple TV of a home theater is seen: it is all there is to pick.
            rows.extend(members.into_iter().map(|d| (single(d), Device { with: Vec::new(), ..d.clone() })));
            continue;
        }
        // The first: the lowest place (a home theater), the leader (a stereo pair), the plainest name.
        speakers.sort_by(|a, b| {
            (a.place().unwrap_or(u32::MAX), !a.leads(), a.name.len(), a.id()).cmp(&(b.place().unwrap_or(u32::MAX), !b.leads(), b.name.len(), b.id()))
        });
        let first = speakers[0];
        // A stereo pair's leader seen before the other member already is the pair's row (the same
        // id, name and icon once the other one comes).
        let pair = speakers.len() > 1 || first.pair_id().is_some();
        let out = Output { name: plain_name(&first.name).to_string(), pair, ..single(first) };
        let with = speakers[1..].iter().map(|d| Device { with: Vec::new(), ..(*d).clone() }).collect();
        rows.push((out, Device { with, ..first.clone() }));
    }
    rows.sort_by(|a, b| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()).then(a.0.id.cmp(&b.0.id)));
    rows
}

/// The row of a device in no set.
fn single(d: &Device) -> Output {
    Output { id: d.id(), name: d.name.clone(), kind: d.kind(), pair: false, password: d.wants_password() }
}

/// This computer's addresses, to leave it out of the picker (a Mac is an AirPlay receiver too).
pub fn own_addresses() -> Vec<IpAddr> {
    if_addrs::get_if_addrs().map(|v| v.into_iter().map(|i| i.ip()).collect()).unwrap_or_default()
}

/// IPv4 first (AirPlay devices answer on both, IPv4 is what Music Assistant uses), then IPv6
/// that isn't link-local (a link-local address needs a scope id the helper can't take).
pub fn best_ip(addrs: impl Iterator<Item = IpAddr>) -> Option<IpAddr> {
    let mut v6 = None;
    for a in addrs {
        match a {
            IpAddr::V4(v4) if !v4.is_link_local() => return Some(a),
            IpAddr::V6(v6a) if (v6a.segments()[0] & 0xffc0) != 0xfe80 => v6 = Some(a),
            _ => {}
        }
    }
    v6
}

/// cliairplay's `--txt`: the `_airplay._tcp` TXT as one space-separated `key=value` string, the
/// way Music Assistant passes it (pairs with whitespace are skipped: the binary splits on spaces).
/// Some receivers advertise their feature bits only on `_raop` (`ft=`): add them then.
pub fn txt_arg(device: &Device) -> String {
    let mut pairs: Vec<String> = Vec::new();
    if let Some(ap) = &device.airplay {
        for (k, v) in &ap.txt {
            if k.is_empty() || k.chars().any(char::is_whitespace) || v.chars().any(char::is_whitespace) {
                continue;
            }
            pairs.push(format!("{k}={v}"));
        }
        if ap.get("features").or(ap.get("ft")).is_none()
            && let Some(ft) = device.raop.as_ref().and_then(|r| r.get("ft"))
        {
            pairs.push(format!("ft={ft}"));
        }
    }
    pairs.join(" ")
}

/// One line per device for logs and `uzumaki-airplay list`.
pub fn describe(d: &Device) -> String {
    let services = match (&d.airplay, &d.raop) {
        (Some(a), Some(r)) => format!("_airplay:{} _raop:{}", a.port, r.port),
        (Some(a), None) => format!("_airplay:{} (AirPlay 2 only)", a.port),
        (None, Some(r)) => format!("_raop:{} (AirPlay 1 only)", r.port),
        (None, None) => "no services".into(),
    };
    let pw = d.airplay.as_ref().and_then(|s| s.get("pw")).or(d.raop.as_ref().and_then(|s| s.get("pw"))).unwrap_or("false");
    format!("{:<24} {:<20} {:<16} {services} pw={pw}", format!("\"{}\"", d.name), d.model(), d.ip.to_string())
}

#[cfg(test)]
fn service(instance: &str, port: u16, txt: &[(&str, &str)]) -> Service {
    Service { instance: instance.into(), port, txt: txt.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
}

/// A test HomePod mini (made-up addresses).
#[cfg(test)]
pub(crate) fn homepod() -> Device {
    Device {
        name: "Bedroom".into(),
        ip: "192.168.1.50".parse().unwrap(),
        hostname: "Bedroom.local.".into(),
        airplay: Some(service("Bedroom", 7000, &[
            ("acl", "0"),
            ("features", "0x4A7FDFD5,0x3C155FDE"),
            ("model", "AudioAccessory5,1"),
            ("gpn", "Home Theater"),
            ("osvers", "27.2"),
        ])),
        raop: Some(service("AABBCCDDEEFF@Bedroom", 7000, &[("am", "AudioAccessory5,1"), ("cn", "0,1,2,3"), ("et", "0,3,5"), ("ft", "0x4A7FDFD5,0x3C155FDE")])),
        with: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_instance_without_the_raop_mac() {
        assert_eq!(device_name("Bedroom._airplay._tcp.local.", AIRPLAY), "Bedroom");
        assert_eq!(device_name("A1B2C3D4E5F6@Bedroom._raop._tcp.local.", RAOP), "Bedroom");
        assert_eq!(device_name("Living Room (2)._airplay._tcp.local.", AIRPLAY), "Living Room (2)");
        // An @ that isn't after a MAC stays part of the name.
        assert_eq!(device_name("Me@Home._airplay._tcp.local.", AIRPLAY), "Me@Home");
    }

    #[test]
    fn picks_by_name_ignoring_case() {
        let devices = vec![homepod()];
        assert_eq!(pick(&devices, "bedroom").map(|d| d.ip.to_string()), Some("192.168.1.50".into()));
        assert!(pick(&devices, "Bed").is_none());
    }

    #[test]
    fn txt_skips_pairs_with_spaces_and_borrows_raop_features() {
        let d = homepod();
        assert_eq!(txt_arg(&d), "acl=0 features=0x4A7FDFD5,0x3C155FDE model=AudioAccessory5,1 osvers=27.2");
        let mut bare = homepod();
        bare.airplay.as_mut().unwrap().txt.retain(|(k, _)| k != "features");
        assert!(txt_arg(&bare).ends_with(" ft=0x4A7FDFD5,0x3C155FDE"));
    }

    fn dev(name: &str, ip: &str, txt: &[(&str, &str)]) -> Device {
        Device { name: name.into(), ip: ip.parse().unwrap(), hostname: format!("{name}.local."), airplay: Some(service(name, 7000, txt)), raop: None, with: Vec::new() }
    }

    #[test]
    fn kinds_come_from_the_model_and_the_video_bit() {
        assert_eq!(Kind::of("AudioAccessory5,1", None), Kind::HomePodMini);
        assert_eq!(Kind::of("AudioAccessory6,1", None), Kind::HomePod);
        assert_eq!(Kind::of("AppleTV14,1", Some(1)), Kind::AppleTv);
        assert_eq!(Kind::of("TCL 55C745", Some(0x201)), Kind::Tv);
        assert_eq!(Kind::of("Sonos One", Some(0x200)), Kind::Speaker);
        assert_eq!(Kind::of("Mac17,8", Some(0x201)), Kind::Computer);
        assert_eq!(homepod().features(), Some(0x3C155FDE_4A7FDFD5));
    }

    #[test]
    fn rows_hide_this_computer_and_non_audio_and_show_a_pair_once() {
        let audio = ("features", "0x200,0x0");
        let devices = vec![
            dev("Living Room (3)", "192.168.1.11", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "PAIR"), ("deviceid", "AA:AA")]),
            dev("Living Room", "192.168.1.10", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "PAIR"), ("deviceid", "BB:BB")]),
            dev("Bedroom", "192.168.1.50", &[audio, ("model", "AudioAccessory5,1"), ("deviceid", "CC:CC")]),
            dev("Studio", "192.168.1.2", &[audio, ("model", "Mac17,8")]),
            dev("Screen", "192.168.1.60", &[("features", "0x1,0x0"), ("model", "Projector")]),
            dev("Kitchen", "192.168.1.70", &[audio, ("pw", "true")]),
        ];
        let rows = outputs(&devices, &["192.168.1.2".parse().unwrap()]);
        let names: Vec<_> = rows.iter().map(|(o, _)| (o.name.as_str(), o.pair, o.kind)).collect();
        assert_eq!(names, vec![("Bedroom", false, Kind::HomePodMini), ("Kitchen", false, Kind::Speaker), ("Living Room", true, Kind::HomePod)]);
        // The pair's row is the member with the plain name.
        assert_eq!(rows[2].0.id, "bb:bb");
        assert_eq!(rows[2].1.ip.to_string(), "192.168.1.10");
        assert!(rows[1].0.password);
    }

    /// The home theater seen live (made-up ids): an Apple TV whose speakers are a stereo pair of
    /// HomePods. All three advertise; the set's keys (`psgid`, `psgtp`, `psgsz`, `pgmid`) stay the
    /// same whoever plays, the HomePods also carry the pair's `tsid`.
    fn home_theater() -> Vec<Device> {
        let set = [("psgid", "11111111-AAAA-5555-9999-000000000001"), ("psgtp", "1"), ("psgsz", "3"), ("gpn", "Home Theater")];
        let homepod = |name: &str, ip: &str, id: &str, place: &str, flags: &str| {
            let mut txt = vec![("features", "0x4A7FCA00,0x3C354BD0"), ("model", "AudioAccessory6,1"), ("deviceid", id), ("igl", "0"), ("pgmid", place), ("flags", flags)];
            txt.extend(set);
            txt.extend([("tsid", "22222222-BBBB-5555-9999-000000000002"), ("tsm", "2")]);
            dev(name, ip, &txt)
        };
        let mut tv = vec![("features", "0x4A7FDFD5,0x3C175FDE"), ("model", "AppleTV14,1"), ("deviceid", "CC:CC"), ("igl", "1"), ("pgmid", "0")];
        tv.extend(set);
        vec![
            homepod("Living Room (3)", "192.168.1.12", "BB:BB", "2", "0xb8c04"),
            dev("Living Room (2)", "192.168.1.20", &tv),
            homepod("Living Room", "192.168.1.11", "AA:AA", "1", "0xbac04"),
        ]
    }

    #[test]
    fn a_home_theater_is_one_row_that_plays_on_both_homepods_and_not_on_the_apple_tv() {
        let devices = home_theater();
        let set = devices[0].set().unwrap();
        assert_eq!((set.id.as_str(), set.size), ("ht:11111111-AAAA-5555-9999-000000000001", 3), "the home theater, not the pair");
        assert_eq!(devices[1].set(), Some(set), "the Apple TV is in it too");
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let seen: Vec<Device> = order.iter().map(|&i| devices[i].clone()).collect();
            let rows = outputs(&seen, &[]);
            assert_eq!(rows.len(), 1, "one row for the set, the Apple TV folded in: {rows:?}");
            let (out, d) = &rows[0];
            assert_eq!((out.name.as_str(), out.id.as_str(), out.kind, out.pair), ("Living Room", "aa:aa", Kind::HomePod, true));
            assert_eq!(d.ip.to_string(), "192.168.1.11", "the first HomePod (pgmid=1) carries the row");
            let with: Vec<(&str, String)> = d.with.iter().map(|m| (m.name.as_str(), m.ip.to_string())).collect();
            assert_eq!(with, vec![("Living Room (3)", "192.168.1.12".to_string())], "the other HomePod plays along");
            assert!(d.answers_to("living room (3)") && d.answers_to("Living Room") && !d.answers_to("Living Room (2)"));
        }
        // Only the Apple TV seen (its HomePods off): it is all there is to pick.
        let rows = outputs(&devices[1..2], &[]);
        assert_eq!(rows.iter().map(|(o, d)| (o.name.as_str(), o.kind, d.with.len())).collect::<Vec<_>>(), vec![("Living Room (2)", Kind::AppleTv, 0)]);
        // One HomePod of the set seen: it plays alone, under the same row.
        let rows = outputs(&[devices[2].clone(), devices[1].clone()], &[]);
        assert_eq!((rows.len(), rows[0].0.id.as_str(), rows[0].1.with.len()), (1, "aa:aa", 0));
    }

    #[test]
    fn a_stereo_pair_row_carries_the_other_homepod() {
        let audio = ("features", "0x200,0x0");
        let devices = vec![
            dev("Den", "192.168.1.10", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "P"), ("deviceid", "AA")]),
            dev("Den (2)", "192.168.1.11", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "P"), ("deviceid", "BB"), ("igl", "1")]),
            dev("Bedroom", "192.168.1.50", &[audio, ("model", "AudioAccessory5,1"), ("deviceid", "CC")]),
        ];
        let rows = outputs(&devices, &[]);
        let shape: Vec<(&str, &str, Vec<&str>)> = rows.iter().map(|(o, d)| (o.name.as_str(), d.name.as_str(), d.with.iter().map(|m| m.name.as_str()).collect())).collect();
        assert_eq!(shape, vec![("Bedroom", "Bedroom", vec![]), ("Den", "Den (2)", vec!["Den"])], "the leader carries the pair, the other HomePod plays along");
        // A row's speakers are never sets of their own (no nesting).
        assert!(rows[1].1.with.iter().all(|m| m.with.is_empty()));
    }

    #[test]
    fn a_home_theater_waits_for_all_its_members_before_it_shows() {
        let devices = home_theater();
        let mut found = BTreeMap::new();
        for d in &devices[1..] {
            found.insert(d.name.to_lowercase(), d.clone()); // the Apple TV and the first HomePod
        }
        let mut settle = Settle::default();
        let t0 = Instant::now();
        let (now, next) = settle.visible(&found, t0);
        assert!(now.is_empty(), "two of three: held (the Apple TV too), else the row would change: {now:?}");
        assert_eq!(next, Some(t0 + MEMBER_SETTLE));
        found.insert(devices[0].name.to_lowercase(), devices[0].clone());
        let (now, _) = settle.visible(&found, t0 + Duration::from_millis(50));
        let rows = outputs(&now, &[]);
        assert_eq!((rows.len(), rows[0].1.with.len()), (1, 1), "all three: the set's row with both HomePods");
        // The third never comes: the set shows with what there is.
        found.remove(&devices[0].name.to_lowercase());
        let mut settle = Settle::default();
        assert!(settle.visible(&found, t0).0.is_empty());
        let rows = outputs(&settle.visible(&found, t0 + MEMBER_SETTLE).0, &[]);
        assert_eq!(rows.iter().map(|(o, _)| o.name.as_str()).collect::<Vec<_>>(), ["Living Room"]);
    }

    #[test]
    fn a_pair_row_is_its_leader() {
        let audio = ("features", "0x200,0x0");
        let devices = vec![
            dev("Den", "192.168.1.10", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "P"), ("deviceid", "AA")]),
            dev("Den (2)", "192.168.1.11", &[audio, ("model", "AudioAccessory6,1"), ("tsid", "P"), ("deviceid", "BB"), ("igl", "1")]),
        ];
        let rows = outputs(&devices, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0.name.as_str(), rows[0].0.id.as_str(), rows[0].0.pair), ("Den", "bb", true));
    }

    /// One mDNS record, as the daemon hands it over.
    fn record(ty: &str, instance: &str, ip: &str, txt: &[(&str, &str)]) -> mdns_sd::ServiceEvent {
        let host = format!("{}.local.", instance.rsplit('@').next().unwrap().replace(' ', "-"));
        mdns_sd::ServiceEvent::ServiceResolved(mdns_sd::ServiceInfo::new(ty, instance, &host, ip, 7000, txt).unwrap())
    }

    /// Feeds the records in order, `gap` apart, as the browser does (absorb, then `Settle`), and
    /// returns the picker's row names after each record and at the settle checks in between.
    fn picker_over(records: Vec<mdns_sd::ServiceEvent>, types: &[&str], gap: Duration) -> Vec<Vec<(String, bool)>> {
        let mut found = BTreeMap::new();
        let mut settle = Settle::default();
        let t0 = Instant::now();
        let mut lists = Vec::new();
        let mut now = t0;
        let look = |found: &BTreeMap<String, Device>, settle: &mut Settle, now: Instant, lists: &mut Vec<Vec<(String, bool)>>| {
            let (visible, _) = settle.visible(found, now);
            let rows: Vec<(String, bool)> = outputs(&visible, &[]).into_iter().map(|(o, _)| (o.name, o.pair)).collect();
            if lists.last() != Some(&rows) {
                lists.push(rows);
            }
        };
        for (event, ty) in records.into_iter().zip(types) {
            absorb(&mut found, event, ty);
            look(&found, &mut settle, now, &mut lists);
            now += gap;
            look(&found, &mut settle, now, &mut lists);
        }
        look(&found, &mut settle, t0 + Duration::from_secs(5), &mut lists);
        lists
    }

    const PAIR_A: &[(&str, &str)] = &[("features", "0x4A7FCA00,0x3C356BD0"), ("model", "AudioAccessory6,1"), ("deviceid", "AA:AA"), ("tsid", "TS-1")];
    const PAIR_B: &[(&str, &str)] = &[("features", "0x4A7FCA00,0x3C356BD0"), ("model", "AudioAccessory6,1"), ("deviceid", "BB:BB"), ("tsid", "TS-1"), ("igl", "1")];
    const RAOP_TXT: &[(&str, &str)] = &[("am", "AudioAccessory6,1"), ("ft", "0x4A7FCA00,0x3C356BD0")];

    #[test]
    fn a_stereo_pair_whose_records_come_in_pieces_shows_once_and_never_as_two() {
        // The members' RAOP records first (no pair information), then each one's AirPlay TXT, 60 ms apart.
        let records = vec![
            record(RAOP, "AAAAAAAAAAAA@Living Room", "192.168.1.10", RAOP_TXT),
            record(RAOP, "BBBBBBBBBBBB@Living Room (2)", "192.168.1.11", RAOP_TXT),
            record(AIRPLAY, "Living Room", "192.168.1.10", PAIR_A),
            record(AIRPLAY, "Living Room (2)", "192.168.1.11", PAIR_B),
        ];
        let lists = picker_over(records, &[RAOP, RAOP, AIRPLAY, AIRPLAY], Duration::from_millis(60));
        let pair = vec![("Living Room".to_string(), true)];
        assert_eq!(lists, vec![vec![], pair.clone()], "nothing, then the pair: never the members");
        // The leader's AirPlay record before the other member's: the pair's row at once, unchanged after.
        let records = vec![
            record(AIRPLAY, "Living Room (2)", "192.168.1.11", PAIR_B),
            record(RAOP, "AAAAAAAAAAAA@Living Room", "192.168.1.10", RAOP_TXT),
            record(AIRPLAY, "Living Room", "192.168.1.10", PAIR_A),
        ];
        assert_eq!(picker_over(records, &[AIRPLAY, RAOP, AIRPLAY], Duration::from_millis(60)), vec![pair.clone()]);
        // The non-leader alone waits for the leader.
        let records = vec![record(AIRPLAY, "Living Room", "192.168.1.10", PAIR_A), record(AIRPLAY, "Living Room (2)", "192.168.1.11", PAIR_B)];
        assert_eq!(picker_over(records, &[AIRPLAY, AIRPLAY], Duration::from_millis(100)), vec![vec![], pair]);
    }

    #[test]
    fn other_speakers_show_at_once_and_a_lone_member_after_the_settle() {
        let sonos = record(AIRPLAY, "Kitchen", "192.168.1.20", &[("features", "0x200,0x0"), ("model", "Sonos One")]);
        let half = record(AIRPLAY, "Den", "192.168.1.30", &[("features", "0x200,0x0"), ("model", "AudioAccessory6,1"), ("tsid", "TS-2")]);
        let solo = record(AIRPLAY, "Bedroom", "192.168.1.38", &[("features", "0x200,0x0"), ("model", "AudioAccessory5,1"), ("igl", "1"), ("gcgl", "1")]);
        let mut found = BTreeMap::new();
        for (e, ty) in [(sonos, AIRPLAY), (half, AIRPLAY), (solo, AIRPLAY)] {
            absorb(&mut found, e, ty);
        }
        let mut settle = Settle::default();
        let t0 = Instant::now();
        let (now, next) = settle.visible(&found, t0);
        let names: Vec<&str> = now.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Bedroom", "Kitchen"], "a single HomePod (no tsid) and other speakers: at once");
        assert_eq!(next, Some(t0 + MEMBER_SETTLE), "look again for the held member");
        let (later, next) = settle.visible(&found, t0 + MEMBER_SETTLE);
        assert_eq!(later.len(), 3, "the other half never came: the member shows alone");
        assert_eq!(next, None);
        // A RAOP-only HomePod (no AirPlay 2 record) shows after the settle too.
        let mut found = BTreeMap::new();
        absorb(&mut found, record(RAOP, "CCCCCCCCCCCC@Office", "192.168.1.40", RAOP_TXT), RAOP);
        let mut settle = Settle::default();
        assert!(settle.visible(&found, t0).0.is_empty());
        assert_eq!(settle.visible(&found, t0 + MEMBER_SETTLE).0.len(), 1);
    }

    #[test]
    fn removed_services_drop_the_device() {
        let mut found = BTreeMap::new();
        found.insert("bedroom".to_string(), homepod());
        assert!(absorb(&mut found, mdns_sd::ServiceEvent::ServiceRemoved(RAOP.into(), "AABBCCDDEEFF@Bedroom._raop._tcp.local.".into()), RAOP));
        assert!(found["bedroom"].raop.is_none());
        assert!(absorb(&mut found, mdns_sd::ServiceEvent::ServiceRemoved(AIRPLAY.into(), "Bedroom._airplay._tcp.local.".into()), AIRPLAY));
        assert!(found.is_empty());
    }

    #[test]
    fn prefers_a_routable_ipv4() {
        let a: Vec<IpAddr> = vec!["fe80::1".parse().unwrap(), "2001:db8::5".parse().unwrap(), "192.168.1.9".parse().unwrap()];
        assert_eq!(best_ip(a.into_iter()), Some("192.168.1.9".parse().unwrap()));
        let b: Vec<IpAddr> = vec!["fe80::1".parse().unwrap(), "2001:db8::5".parse().unwrap()];
        assert_eq!(best_ip(b.into_iter()), Some("2001:db8::5".parse().unwrap()));
    }

    #[test]
    fn a_speaker_playing_for_someone_else_says_so_in_its_flags() {
        let with = |k: &str, v: &str| {
            let mut d = homepod();
            d.airplay.as_mut().unwrap().txt.push((k.into(), v.into()));
            d
        };
        assert!(!homepod().busy(), "no flags: not known to be busy");
        assert!(with("flags", "0x1b8c04").busy(), "the HomePod mini while an iPhone played to it");
        assert!(!with("flags", "0x98404").busy(), "the same speaker idle");
        assert!(!with("flags", "nonsense").busy());
        let mut raop_only = homepod();
        raop_only.airplay = None;
        raop_only.raop.as_mut().unwrap().txt.push(("sf".into(), "0x20004".into()));
        assert!(raop_only.busy());
    }
}
