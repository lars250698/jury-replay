//! A minimal HTTP/1.1 client for SOAP calls to cameras on the local network:
//! plain HTTP POST, one request per connection, HTTP Digest when asked.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(6);
/// Answers bigger than this aren't ONVIF answers.
const MAX_RESPONSE: usize = 4 << 20;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    headers: String,
    pub body: String,
}

impl Response {
    /// A header's value (case-insensitive name).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// `http://host[:port]/path` → (host, port, path).
pub fn split_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        // An IPv6 address without a port has colons too: [fe80::1].
        Some((h, p)) if !h.ends_with(':') && p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h, p.parse().ok()?),
        _ => (hostport, 80),
    };
    (!host.is_empty()).then(|| (host.to_owned(), port, path))
}

/// POSTs `body`; `extra` are more header lines ("Name: value\r\n" each).
pub fn post(url: &str, content_type: &str, body: &str, extra: &str) -> std::io::Result<Response> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_owned());
    let (host, port, path) = split_url(url).ok_or_else(|| bad("not an http:// address"))?;
    let addr = (host.trim_matches(['[', ']']), port).to_socket_addrs()?.next().ok_or_else(|| bad("no address"))?;
    let mut s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    let host_header = if port == 80 { host.clone() } else { format!("{host}:{port}") };
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    );
    s.write_all(request.as_bytes())?;
    let raw = read_answer(&mut s)?;
    parse(&raw).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "not an HTTP answer"))
}

/// Reads until the answer is complete. Some cameras keep the connection
/// open despite `Connection: close`, so this stops at the end of the body
/// instead of waiting for the camera to hang up.
fn read_answer(s: &mut impl Read) -> std::io::Result<Vec<u8>> {
    use std::io::ErrorKind;
    let mut raw = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match s.read(&mut buf) {
            Ok(0) => return Ok(raw),
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if complete(&raw) == Some(true) || raw.len() >= MAX_RESPONSE {
                    return Ok(raw);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            // Timed out: an answer without a length ends when the camera
            // stops sending; take what came if that's such an answer.
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) && complete(&raw) == Some(false) => {
                return Ok(raw);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether `raw` holds a whole answer: `None` while the header or a body
/// of known length is still incomplete, `Some(true)` when it is complete,
/// `Some(false)` when the header is complete but says no length (the body
/// ends when the connection does).
fn complete(raw: &[u8]) -> Option<bool> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    };
    if header("Transfer-Encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        return dechunk(body).map(|_| true);
    }
    match header("Content-Length").and_then(|v| v.parse::<usize>().ok()) {
        Some(len) => (body.len() >= len).then_some(true),
        None => Some(false),
    }
}

fn parse(raw: &[u8]) -> Option<Response> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut body = raw[split + 4..].to_vec();
    let (status_line, headers) = head.split_once("\r\n").unwrap_or((&head, ""));
    let status = status_line.split_whitespace().nth(1)?.parse().ok()?;
    let r = Response { status, headers: headers.replace("\r\n", "\n"), body: String::new() };
    if r.header("Transfer-Encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        body = dechunk(&body)?;
    } else if let Some(len) = r.header("Content-Length").and_then(|v| v.parse::<usize>().ok()) {
        body.truncate(len);
    }
    Some(Response { body: String::from_utf8_lossy(&body).into_owned(), ..r })
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = b.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&b[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        b = &b[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(..size)?);
        b = b.get(size + 2..)?;
    }
}

/// The `Authorization` header answering an HTTP Digest challenge
/// (`WWW-Authenticate: Digest realm=…, nonce=…`), MD5 with qop=auth.
pub fn digest_authorization(challenge: &str, method: &str, uri: &str, user: &str, password: &str, cnonce: &str) -> Option<String> {
    let rest = challenge.trim().strip_prefix("Digest")?.trim();
    let param = |name: &str| -> Option<String> {
        rest.split(',').find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().trim_matches('"').to_owned())
        })
    };
    let (realm, nonce) = (param("realm")?, param("nonce")?);
    let md5 = |s: String| format!("{:x}", md5::compute(s));
    let ha1 = md5(format!("{user}:{realm}:{password}"));
    let ha2 = md5(format!("{method}:{uri}"));
    let qop_auth = param("qop").is_some_and(|q| q.split(',').any(|q| q.trim() == "auth"));
    let nc = "00000001";
    let response = if qop_auth { md5(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}")) } else { md5(format!("{ha1}:{nonce}:{ha2}")) };
    let mut h = format!(r#"Digest username="{user}", realm="{realm}", nonce="{nonce}", uri="{uri}", response="{response}""#);
    if qop_auth {
        h += &format!(r#", qop=auth, nc={nc}, cnonce="{cnonce}""#);
    }
    if let Some(opaque) = param("opaque") {
        h += &format!(r#", opaque="{opaque}""#);
    }
    if let Some(alg) = param("algorithm") {
        h += &format!(", algorithm={alg}");
    }
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(split_url("http://10.0.0.7/onvif/device_service"), Some(("10.0.0.7".into(), 80, "/onvif/device_service".into())));
        assert_eq!(split_url("http://cam:8080/onvif/x"), Some(("cam".into(), 8080, "/onvif/x".into())));
        assert_eq!(split_url("http://cam"), Some(("cam".into(), 80, "/".into())));
        assert_eq!(split_url("http://[fe80::1]:8000/x"), Some(("[fe80::1]".into(), 8000, "/x".into())));
        assert_eq!(split_url("https://cam/x"), None);
    }

    #[test]
    fn answers_plain_and_chunked() {
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\nContent-Length: 5\r\n\r\nhello extra").unwrap();
        assert_eq!((r.status, r.body.as_str(), r.header("content-type")), (200, "hello", Some("x")));
        let r = parse(b"HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n6;x=y\r\npedia \r\n0\r\n\r\n").unwrap();
        assert_eq!((r.status, r.body.as_str()), (401, "Wikipedia "));
    }

    #[test]
    fn knows_when_an_answer_is_complete() {
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nContent-Len"), None);
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel"), None);
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"), Some(true));
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n"), None);
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n0\r\n\r\n"), Some(true));
        assert_eq!(complete(b"HTTP/1.0 200 OK\r\n\r\nuntil close"), Some(false));
    }

    /// A camera that answers and then keeps the connection open.
    #[test]
    fn an_answer_is_taken_without_waiting_for_the_camera_to_hang_up() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = c.read(&mut buf);
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<ok/>\n").unwrap();
            std::thread::sleep(Duration::from_secs(8)); // doesn't hang up
        });
        let t0 = std::time::Instant::now();
        let r = post(&format!("http://127.0.0.1:{port}/onvif"), "text/xml", "<x/>", "").unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "<ok/>\n"));
        assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
        drop(server); // not joined: it is still sleeping
    }

    #[test]
    fn digest_matches_rfc_2617_example() {
        // The example in RFC 2617, section 3.5.
        let h = digest_authorization(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
            "GET",
            "/dir/index.html",
            "Mufasa",
            "Circle Of Life",
            "0a4f113b",
        )
        .unwrap();
        assert!(h.contains(r#"response="6629fae49393a05397450978507c4ef1""#), "{h}");
        assert!(h.contains(r#"opaque="5ccc069c403ebaf9f0171e9517f40e41""#));
    }
}
