use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;

#[test]
fn password_digest_matches_the_onvif_guide() {
    // The worked example in the ONVIF Application Programmer's Guide.
    let nonce = B64.decode("LKqI6G/AikKCQrN0zqZFlg==").unwrap();
    assert_eq!(password_digest(&nonce, "2010-09-16T07:50:45Z", "userpassword"), "tuOSpGlFlIXsozq4HFNeeGeFLEI=");
}

#[test]
fn dates() {
    assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(format_utc(1_714_564_800), "2024-05-01T12:00:00Z");
    assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(days_from_civil(2024, 5, 1) * 86400 + 12 * 3600, 1_714_564_800);
    assert_eq!(days_from_civil(1970, 1, 1), 0);
}

#[test]
fn logins_go_into_the_address() {
    assert_eq!(with_login("rtsp://10.0.0.7:554/s1", "admin", "p@ss:1"), "rtsp://admin:p%40ss%3A1@10.0.0.7:554/s1");
    assert_eq!(with_login("rtsp://u:p@10.0.0.7/s1", "admin", "x"), "rtsp://u:p@10.0.0.7/s1");
    assert_eq!(with_login("rtsp://10.0.0.7/s1", "", ""), "rtsp://10.0.0.7/s1");
}

const PROBE_MATCH: &str = r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:a1b2</wsa:Address></wsa:EndpointReference><d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/name/PTZ%20Front onvif://www.onvif.org/hardware/IPC-HX5 onvif://www.onvif.org/location/</d:Scopes><d:XAddrs>http://169.254.3.4/onvif/device_service http://192.168.1.20/onvif/device_service</d:XAddrs></d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;

#[test]
fn probe_answers_name_the_camera() {
    let from: SocketAddr = "192.168.1.20:3702".parse().unwrap();
    let cams = parse_probe_matches(PROBE_MATCH, from);
    assert_eq!(
        cams,
        vec![Camera {
            id: "urn:uuid:a1b2".into(),
            name: "PTZ Front (IPC-HX5)".into(),
            address: "http://192.168.1.20/onvif/device_service".into(),
            host: "192.168.1.20".into(),
        }]
    );
    let only_hw = PROBE_MATCH.replace("onvif://www.onvif.org/name/PTZ%20Front ", "");
    assert_eq!(parse_probe_matches(&only_hw, from)[0].name, "IPC-HX5");
}

#[test]
fn probing_collects_answers() {
    // A pretend camera answering probes sent straight to it.
    let cam = UdpSocket::bind("127.0.0.1:0").unwrap();
    let cam_addr = cam.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        // Two probes arrive (two device types); answer both, as cameras do.
        for _ in 0..2 {
            if let Ok((n, from)) = cam.recv_from(&mut buf) {
                assert!(String::from_utf8_lossy(&buf[..n]).contains("discovery/Probe"));
                let _ = cam.send_to(PROBE_MATCH.as_bytes(), from);
            }
        }
    });
    let me = UdpSocket::bind("127.0.0.1:0").unwrap();
    let found = probe(&[me], &[cam_addr], Duration::from_millis(400));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].name, "PTZ Front (IPC-HX5)");
}

#[test]
fn best_profile_prefers_1080p_h264() {
    let p = |token: &str, enc: &str, w: u32, h: u32| {
        format!(
            r#"<trt:Profiles token="{token}"><tt:VideoEncoderConfiguration><tt:Encoding>{enc}</tt:Encoding><tt:Resolution><tt:Width>{w}</tt:Width><tt:Height>{h}</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles>"#
        )
    };
    let all = [p("sub", "H264", 640, 360), p("main", "H264", 1920, 1080), p("4k", "H265", 3840, 2160), p("mj", "JPEG", 1920, 1080)].concat();
    assert_eq!(best_profile(&all).as_deref(), Some("main"));
    let only_big = [p("4k", "H265", 3840, 2160), p("mj", "JPEG", 640, 480)].concat();
    assert_eq!(best_profile(&only_big).as_deref(), Some("4k"));
    assert_eq!(best_profile("<trt:GetProfilesResponse/>"), None);
}

// ---- A pretend ONVIF camera over HTTP ----

struct FakeCamera {
    password: &'static str,
    /// Ask for HTTP Digest before answering (some cameras do).
    digest: bool,
    /// Its clock is this many seconds ahead of ours.
    clock_ahead: i64,
}

/// Starts the camera; returns its device address and the actions it saw.
fn start(cam: FakeCamera) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { break };
            let mut req = Vec::new();
            let mut buf = [0u8; 8192];
            // Read headers, then the body by Content-Length.
            loop {
                let n = c.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).into_owned();
                if let Some(h) = text.find("\r\n\r\n") {
                    let len: usize = text.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                    if req.len() >= h + 4 + len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&req).into_owned();
            let action = ["GetSystemDateAndTime", "GetCapabilities", "GetProfiles", "GetStreamUri"]
                .into_iter()
                .find(|a| req.contains(&format!("<{a}")))
                .unwrap_or("?");
            log.lock().unwrap().push(action.to_owned());
            let reply = |status: &str, extra: &str, body: &str| {
                format!("HTTP/1.1 {status}\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len())
            };
            let ok = |inner: &str| reply("200 OK", "", &envelope("", inner));
            let answer = if action == "GetSystemDateAndTime" {
                let t = format_utc(unix_now() + cam.clock_ahead);
                let (date, time) = t.trim_end_matches('Z').split_once('T').unwrap();
                let d: Vec<&str> = date.split('-').collect();
                let h: Vec<&str> = time.split(':').collect();
                ok(&format!(
                    "<tds:GetSystemDateAndTimeResponse><tds:SystemDateAndTime><tt:UTCDateTime><tt:Time><tt:Hour>{}</tt:Hour><tt:Minute>{}</tt:Minute><tt:Second>{}</tt:Second></tt:Time><tt:Date><tt:Year>{}</tt:Year><tt:Month>{}</tt:Month><tt:Day>{}</tt:Day></tt:Date></tt:UTCDateTime></tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse>",
                    h[0], h[1], h[2], d[0], d[1], d[2]
                ))
            } else if cam.digest && !req.contains("Authorization: Digest") {
                reply("401 Unauthorized", "WWW-Authenticate: Digest realm=\"cam\", qop=\"auth\", nonce=\"abc\"\r\n", "")
            } else if !login_ok(&req, cam.password, cam.clock_ahead) {
                reply("400 Bad Request", "", &envelope("", "<s:Fault><s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value>ter:NotAuthorized</s:Value></s:Subcode></s:Code><s:Reason><s:Text>Sender not Authorized</s:Text></s:Reason></s:Fault>"))
            } else {
                match action {
                    "GetCapabilities" => ok(&format!("<tds:GetCapabilitiesResponse><tds:Capabilities><tt:Media><tt:XAddr>http://127.0.0.1:{port}/onvif/media</tt:XAddr></tt:Media></tds:Capabilities></tds:GetCapabilitiesResponse>")),
                    "GetProfiles" => ok(r#"<trt:GetProfilesResponse><trt:Profiles token="Profile_1"><tt:VideoEncoderConfiguration><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>1920</tt:Width><tt:Height>1080</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles><trt:Profiles token="Profile_2"><tt:VideoEncoderConfiguration><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles></trt:GetProfilesResponse>"#),
                    "GetStreamUri" if req.contains("<ProfileToken>Profile_1</ProfileToken>") => ok("<trt:GetStreamUriResponse><trt:MediaUri><tt:Uri>rtsp://127.0.0.1:554/Streaming/Channels/101?transportmode=unicast&amp;profile=Profile_1</tt:Uri></trt:MediaUri></trt:GetStreamUriResponse>"),
                    _ => reply("500 Internal Server Error", "", ""),
                }
            };
            let _ = c.write_all(answer.as_bytes());
        }
    });
    (format!("http://127.0.0.1:{port}/onvif/device_service"), seen)
}

/// Checks the WS-Security login like a camera: right digest, and a time
/// stamp within a minute of the camera's clock.
fn login_ok(req: &str, password: &str, clock_ahead: i64) -> bool {
    let (Some(nonce), Some(created), Some(digest)) = (xml::text(req, "Nonce"), xml::text(req, "Created"), xml::text(req, "Password")) else {
        return false;
    };
    let Ok(nonce) = B64.decode(nonce) else { return false };
    let date: Vec<i64> = created.trim_end_matches('Z').split(['-', 'T', ':']).filter_map(|v| v.parse().ok()).collect();
    let t = days_from_civil(date[0], date[1], date[2]) * 86400 + date[3] * 3600 + date[4] * 60 + date[5];
    password_digest(&nonce, &created, password) == digest && (t - (unix_now() + clock_ahead)).abs() < 60
}

#[test]
fn asks_a_camera_for_its_stream() {
    let (addr, seen) = start(FakeCamera { password: "secret", digest: false, clock_ahead: 0 });
    let uri = stream_address(&addr, "admin", "secret").unwrap();
    assert_eq!(uri, "rtsp://admin:secret@127.0.0.1:554/Streaming/Channels/101?transportmode=unicast&profile=Profile_1");
    assert_eq!(*seen.lock().unwrap(), ["GetSystemDateAndTime", "GetCapabilities", "GetProfiles", "GetStreamUri"]);
}

#[test]
fn a_camera_with_a_wrong_clock_still_lets_us_in() {
    let (addr, _) = start(FakeCamera { password: "secret", digest: false, clock_ahead: 3 * 3600 });
    assert!(stream_address(&addr, "admin", "secret").is_ok());
}

#[test]
fn http_digest_when_the_camera_asks() {
    let (addr, _) = start(FakeCamera { password: "secret", digest: true, clock_ahead: 0 });
    assert!(stream_address(&addr, "admin", "secret").is_ok());
}

#[test]
fn a_wrong_password_says_so() {
    let (addr, _) = start(FakeCamera { password: "secret", digest: false, clock_ahead: 0 });
    assert_eq!(stream_address(&addr, "admin", "nope"), Err(Error::WrongPassword));
}

#[test]
fn nobody_there() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(stream_address(&format!("http://127.0.0.1:{port}/onvif/device_service"), "a", "b"), Err(Error::NotReachable));
}

/// Without a network there is nothing to wait for.
#[test]
fn discovery_without_a_network_returns_at_once() {
    let t0 = std::time::Instant::now();
    assert!(probe(&[], &[], std::time::Duration::from_secs(2)).is_empty());
    assert!(t0.elapsed() < std::time::Duration::from_millis(100));
}
