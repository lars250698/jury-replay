//! IP cameras on the local network, the ONVIF way:
//!
//! - [`discover`] asks every network this computer is on who is a camera
//!   (WS-Discovery: a multicast "probe" on UDP port 3702) and collects the
//!   answers: each camera's name and its ONVIF address.
//! - [`stream_address`] then logs in to one camera with its user name and
//!   password and asks for its main video stream's RTSP address, which is
//!   what Jury Replay records (see the `stream` crate).
//!
//! Only plain HTTP inside the local network, as ONVIF cameras offer it.

mod http;
mod xml;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

/// A camera that answered the discovery probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Camera {
    /// Stable ID (the camera's endpoint reference, usually a UUID).
    pub id: String,
    /// What the camera calls itself, e.g. "AXIS M1065-L" or "PTZ Front".
    pub name: String,
    /// The ONVIF device service, e.g. `http://192.168.1.20/onvif/device_service`.
    pub address: String,
    /// The camera's IP address, for showing.
    pub host: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotReachable,
    WrongPassword,
    NoVideo,
    Unexpected(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotReachable => f.write_str("camera not reachable"),
            Error::WrongPassword => f.write_str("wrong user name or password"),
            Error::NoVideo => f.write_str("camera offers no video stream"),
            Error::Unexpected(why) => write!(f, "camera answered unexpectedly ({why})"),
        }
    }
}

impl std::error::Error for Error {}

const DISCOVERY_PORT: u16 = 3702;
const DISCOVERY_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);

/// Asks every IPv4 network this computer is on for ONVIF cameras and
/// collects answers for `wait`. Cameras are listed once each, by name.
pub fn discover(wait: Duration) -> Vec<Camera> {
    let targets = [SocketAddr::V4(SocketAddrV4::new(DISCOVERY_GROUP, DISCOVERY_PORT))];
    let mut sockets = Vec::new();
    for ip in local_ipv4() {
        if let Ok(s) = multicast_socket(ip) {
            sockets.push(s);
        }
    }
    probe(&sockets, &targets, wait)
}

/// This computer's IPv4 addresses on its networks (not loopback).
pub fn local_ipv4() -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() => Some(a),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A UDP socket that sends multicast out of the network `ip` belongs to.
fn multicast_socket(ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_multicast_if_v4(&ip)?;
    s.set_multicast_ttl_v4(2)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(ip, 0)).into())?;
    Ok(s.into())
}

/// Sends the probes from each socket to each target and gathers answers.
fn probe(sockets: &[UdpSocket], targets: &[SocketAddr], wait: Duration) -> Vec<Camera> {
    // Some cameras only answer one of the two types.
    // No network: nothing to wait for (and the loop below would spin).
    if sockets.is_empty() {
        return Vec::new();
    }
    let probes = [probe_message("dn:NetworkVideoTransmitter"), probe_message("tds:Device")];
    for s in sockets {
        let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
        for t in targets {
            for p in &probes {
                let _ = s.send_to(p.as_bytes(), t);
            }
        }
    }
    let mut found: Vec<Camera> = Vec::new();
    let until = Instant::now() + wait;
    let mut buf = vec![0u8; 65536];
    while Instant::now() < until {
        for s in sockets {
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                let answer = String::from_utf8_lossy(&buf[..n]);
                for cam in parse_probe_matches(&answer, from) {
                    if !found.iter().any(|f| f.id == cam.id) {
                        found.push(cam);
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.host.cmp(&b.host)));
    found
}

fn probe_message(types: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl" xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><e:Header><w:MessageID>uuid:{}</w:MessageID><w:To e:mustUnderstand="true">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To><w:Action e:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action></e:Header><e:Body><d:Probe><d:Types>{types}</d:Types></d:Probe></e:Body></e:Envelope>"#,
        uuid()
    )
}

/// The cameras in a discovery answer from `from`.
fn parse_probe_matches(answer: &str, from: SocketAddr) -> Vec<Camera> {
    let mut out = Vec::new();
    for m in xml::elements(answer, "ProbeMatch") {
        let xaddrs = xml::text(m.inner, "XAddrs").unwrap_or_default();
        let candidates: Vec<&str> = xaddrs.split_whitespace().filter(|a| a.starts_with("http://")).collect();
        // Prefer the address on the IP the answer came from (cameras with
        // several networks list them all), then any IPv4 one.
        let from_ip = from.ip().to_string();
        let Some(address) = candidates
            .iter()
            .find(|a| http::split_url(a).is_some_and(|(h, ..)| h == from_ip))
            .or_else(|| candidates.iter().find(|a| http::split_url(a).is_some_and(|(h, ..)| h.parse::<Ipv4Addr>().is_ok())))
            .or(candidates.first())
        else {
            continue;
        };
        let host = http::split_url(address).map(|(h, ..)| h).unwrap_or_else(|| from_ip.clone());
        let id = xml::text(m.inner, "Address").filter(|s| !s.is_empty()).unwrap_or_else(|| address.to_string());
        let scopes = xml::text(m.inner, "Scopes").unwrap_or_default();
        let scope = |key: &str| {
            scopes
                .split_whitespace()
                .find_map(|s| s.strip_prefix(&format!("onvif://www.onvif.org/{key}/")))
                .map(|v| percent_decode(v).replace('_', " ").trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let name = match (scope("name"), scope("hardware")) {
            (Some(n), Some(h)) if !n.eq_ignore_ascii_case(&h) && !n.contains(&h) => format!("{n} ({h})"),
            (Some(n), _) => n,
            (None, Some(h)) => h,
            (None, None) => format!("IP camera {host}"),
        };
        out.push(Camera { id, name, address: address.to_string(), host });
    }
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

fn random_bytes() -> [u8; 16] {
    let mut out = [0u8; 16];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_usize(i);
        h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    out
}

fn uuid() -> String {
    let b = random_bytes();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-4{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

// ---- Logging in and asking for the stream ----

const DEVICE_NS: &str = "http://www.onvif.org/ver10/device/wsdl";
const MEDIA_NS: &str = "http://www.onvif.org/ver10/media/wsdl";

/// Logs in to the camera at its ONVIF `address` and returns the RTSP address
/// of its best video stream for recording (1080p or the largest below it,
/// H.264 or HEVC), with the user name and password put in.
pub fn stream_address(address: &str, user: &str, password: &str) -> Result<String, Error> {
    let mut cam = Session { address: address.to_owned(), user: user.to_owned(), password: password.to_owned(), clock_offset: 0 };
    // Logins carry a time stamp the camera checks against its own clock;
    // use the camera's time, which is often off at a venue.
    cam.clock_offset = cam.camera_time().map(|t| t - unix_now()).unwrap_or(0);

    let caps = cam.call(DEVICE_NS, "GetCapabilities", &format!(r#"<GetCapabilities xmlns="{DEVICE_NS}"><Category>Media</Category></GetCapabilities>"#))?;
    let media = xml::elements(&caps, "Media")
        .first()
        .and_then(|m| xml::text(m.inner, "XAddr"))
        .filter(|a| a.starts_with("http://"))
        .unwrap_or_else(|| address.to_owned());

    let profiles = cam.call_at(&media, MEDIA_NS, "GetProfiles", &format!(r#"<GetProfiles xmlns="{MEDIA_NS}"/>"#))?;
    let token = best_profile(&profiles).ok_or(Error::NoVideo)?;

    let body = format!(
        r#"<GetStreamUri xmlns="{MEDIA_NS}"><StreamSetup><Stream xmlns="http://www.onvif.org/ver10/schema">RTP-Unicast</Stream><Transport xmlns="http://www.onvif.org/ver10/schema"><Protocol>RTSP</Protocol></Transport></StreamSetup><ProfileToken>{}</ProfileToken></GetStreamUri>"#,
        xml::escape(&token)
    );
    let answer = cam.call_at(&media, MEDIA_NS, "GetStreamUri", &body)?;
    let uri = xml::text(&answer, "Uri").filter(|u| u.starts_with("rtsp")).ok_or(Error::NoVideo)?;
    Ok(with_login(&uri, user, password))
}

/// The token of the profile to record: an H.264/HEVC stream at 1080p or the
/// largest below it; else the smallest bigger one; else any video profile.
fn best_profile(answer: &str) -> Option<String> {
    let mut options: Vec<(String, u32, u32, bool)> = Vec::new();
    for p in xml::elements(answer, "Profiles") {
        let Some(token) = p.attr("token") else { continue };
        let Some(enc) = xml::elements(p.inner, "VideoEncoderConfiguration").first().copied() else { continue };
        let codec = xml::text(enc.inner, "Encoding").unwrap_or_default().to_ascii_uppercase();
        let (w, h) = xml::elements(enc.inner, "Resolution").first().map_or((0, 0), |r| {
            (xml::text(r.inner, "Width").and_then(|v| v.parse().ok()).unwrap_or(0), xml::text(r.inner, "Height").and_then(|v| v.parse().ok()).unwrap_or(0))
        });
        options.push((token, w, h, matches!(codec.as_str(), "H264" | "H265" | "HEVC")));
    }
    let fits = |o: &&(String, u32, u32, bool)| o.1 <= 1920 && o.2 <= 1080;
    let area = |o: &&(String, u32, u32, bool)| o.1 * o.2;
    let good = |o: &&(String, u32, u32, bool)| o.3;
    options
        .iter()
        .filter(good)
        .filter(fits)
        .max_by_key(area)
        .or_else(|| options.iter().filter(good).min_by_key(area))
        .or_else(|| options.first())
        .map(|o| o.0.clone())
}

/// `rtsp://host/x` → `rtsp://user:password@host/x` (unless it has a login).
fn with_login(uri: &str, user: &str, password: &str) -> String {
    let Some((scheme, rest)) = uri.split_once("://") else { return uri.to_owned() };
    let host_end = rest.find(['/', '?']).unwrap_or(rest.len());
    if user.is_empty() || rest[..host_end].contains('@') {
        return uri.to_owned();
    }
    format!("{scheme}://{}:{}@{rest}", percent_encode(user), percent_encode(password))
}

struct Session {
    address: String,
    user: String,
    password: String,
    /// Camera clock minus ours, in seconds.
    clock_offset: i64,
}

impl Session {
    /// The camera's UTC time (asked without logging in), as Unix seconds.
    fn camera_time(&self) -> Option<i64> {
        let body = format!(r#"<GetSystemDateAndTime xmlns="{DEVICE_NS}"/>"#);
        let r = http::post(&self.address, &content_type(DEVICE_NS, "GetSystemDateAndTime"), &envelope("", &body), "").ok()?;
        let utc = xml::elements(&r.body, "UTCDateTime").first().copied()?;
        let n = |name: &str| xml::text(utc.inner, name).and_then(|v| v.parse::<i64>().ok());
        Some(days_from_civil(n("Year")?, n("Month")?, n("Day")?) * 86400 + n("Hour")? * 3600 + n("Minute")? * 60 + n("Second")?)
    }

    fn call(&self, ns: &str, action: &str, body: &str) -> Result<String, Error> {
        let address = self.address.clone();
        self.call_at(&address, ns, action, body)
    }

    /// Calls `action` at `url`, logged in (WS-Security, and HTTP Digest if
    /// the camera asks for it). Returns the SOAP answer.
    fn call_at(&self, url: &str, ns: &str, action: &str, body: &str) -> Result<String, Error> {
        let ct = content_type(ns, action);
        let doc = envelope(&self.security_header(), body);
        let mut r = http::post(url, &ct, &doc, "").map_err(|_| Error::NotReachable)?;
        if r.status == 401
            && let Some(challenge) = r.header("WWW-Authenticate").map(str::to_owned)
        {
            let path = http::split_url(url).map(|(_, _, p)| p).unwrap_or_else(|| "/".into());
            let cnonce: String = random_bytes()[..8].iter().map(|b| format!("{b:02x}")).collect();
            if let Some(auth) = http::digest_authorization(&challenge, "POST", &path, &self.user, &self.password, &cnonce) {
                // A fresh WS-Security header too (its nonce may be used once).
                let doc = envelope(&self.security_header(), body);
                r = http::post(url, &ct, &doc, &format!("Authorization: {auth}\r\n")).map_err(|_| Error::NotReachable)?;
            }
        }
        let fault = xml::text(&r.body, "Fault").is_some();
        let not_authorized = r.status == 401
            || r.status == 403
            || (fault && (r.body.contains("NotAuthorized") || r.body.contains("FailedAuthentication") || r.body.contains("Sender not Authorized")));
        if not_authorized {
            return Err(Error::WrongPassword);
        }
        if fault || r.status != 200 {
            let reason = xml::text(&r.body, "Text").filter(|t| !t.is_empty()).unwrap_or_else(|| format!("{action}: HTTP {}", r.status));
            return Err(Error::Unexpected(reason));
        }
        Ok(r.body)
    }

    fn security_header(&self) -> String {
        if self.user.is_empty() {
            return String::new();
        }
        let nonce = random_bytes();
        let created = format_utc(unix_now() + self.clock_offset);
        let digest = password_digest(&nonce, &created, &self.password);
        format!(
            r#"<Security s:mustUnderstand="1" xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd"><UsernameToken><Username>{}</Username><Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{digest}</Password><Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{}</Nonce><Created xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">{created}</Created></UsernameToken></Security>"#,
            xml::escape(&self.user),
            B64.encode(nonce)
        )
    }
}

/// WS-Security's password digest: Base64(SHA-1(nonce + created + password)).
fn password_digest(nonce: &[u8], created: &str, password: &str) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(nonce);
    h.update(created.as_bytes());
    h.update(password.as_bytes());
    B64.encode(h.digest().bytes())
}

fn envelope(header: &str, body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"#
    )
}

fn content_type(ns: &str, action: &str) -> String {
    format!(r#"application/soap+xml; charset=utf-8; action="{ns}/{action}""#)
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Days since 1970-01-01 of a calendar date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Unix seconds as `2024-05-01T12:00:00Z`.
fn format_utc(t: i64) -> String {
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

#[cfg(test)]
mod tests;
