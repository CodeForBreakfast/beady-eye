//! Fetching the picture an A2UI Image names, for the bead window to draw.
//!
//! `bdi` fetches it the way a browser fetches an image for the page: from
//! the URL the surface gives, whatever address it names, over HTTP or HTTPS,
//! through the proxy the environment names, following at most ten redirects
//! and sending no cookies. As a browser does for an image, it refuses a URL
//! that names a user or password, whether the surface gives it or a redirect
//! does. What comes back is drawn only where it is a PNG no larger than
//! `MOST_BYTES`, and a fetch that fails, takes longer than `PATIENCE` or
//! brings back anything else leaves the window drawing the link.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ureq::http::header::LOCATION;
use ureq::http::uri::Scheme;
use ureq::http::Uri;
use ureq::tls::TlsConfig;
use ureq::{Agent, Proxy};

/// The most a picture may be, in bytes, before the window gives up on it.
const MOST_BYTES: u64 = 8 * 1024 * 1024;

/// The most pixels a picture may be across and down. A small PNG can say
/// it is enormous, and the terminal would decode all of it.
const MOST_PIXELS: u32 = 4096;

/// How long a fetch may take, from asking to the last byte.
const PATIENCE: Duration = Duration::from_secs(10);

/// The most redirects a fetch follows before it gives up.
const MOST_REDIRECTS: u32 = 10;

/// What every PNG begins with.
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// A picture fetched for an Image: the PNG as it came, and its size in
/// pixels as its header gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Png {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What came of fetching the picture at `url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub url: String,
    pub png: Option<Png>,
}

/// Where the window asks for a picture, which answers once it has fetched
/// it or given up.
pub trait Fetches {
    fn fetch(&self, url: &str);
}

/// Fetches each picture on a thread of its own, sending what came of it to
/// `answers`.
pub struct Fetcher<A> {
    answers: Sender<A>,
}

impl<A> Fetcher<A> {
    pub fn new(answers: Sender<A>) -> Self {
        Fetcher { answers }
    }
}

impl<A: From<Fetched> + Send + 'static> Fetches for Fetcher<A> {
    fn fetch(&self, url: &str) {
        let answers = self.answers.clone();
        let url = url.to_string();
        thread::spawn(move || {
            let png = fetched(&agent(Proxy::try_from_env(), PATIENCE), &url, MOST_BYTES);
            let _ = answers.send(Fetched { url, png }.into());
        });
    }
}

/// What fetches a picture: one that gives up after `patience`, through
/// `proxy` where there is one, and speaks TLS on ring. It follows no
/// redirect itself, so that `fetched` can refuse a hop before it is made.
fn agent(proxy: Option<Proxy>, patience: Duration) -> Agent {
    Agent::config_builder()
        .tls_config(on_ring())
        .timeout_global(Some(patience))
        .max_redirects(0)
        .proxy(proxy)
        .build()
        .into()
}

/// TLS on ring, which keeps the build free of C. A picture gains nothing
/// from the post-quantum key exchange that rustls deprecates ring for
/// lacking, so bdi stays on ring until a reason such as a security fix
/// means moving to aws-lc-rs.
#[expect(
    deprecated,
    reason = "bdi stays on ring until a reason such as a security fix means moving"
)]
fn on_ring() -> TlsConfig {
    TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

/// The PNG at `url`, where `agent` fetches it through at most
/// `MOST_REDIRECTS` redirects within its patience, every hop is
/// `fetchable`, and what comes back is a PNG of no more than `most` bytes.
fn fetched(agent: &Agent, url: &str, most: u64) -> Option<Png> {
    let deadline = Instant::now() + agent.config().timeouts().global?;
    let mut at: Uri = url.parse().ok()?;
    for _ in 0..=MOST_REDIRECTS {
        if !fetchable(&at) {
            return None;
        }
        let left = deadline.checked_duration_since(Instant::now())?;
        let mut response = agent
            .get(at.clone())
            .config()
            .timeout_global(Some(left))
            .build()
            .call()
            .ok()?;
        if !response.status().is_redirection() {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(most)
                .read_to_vec()
                .ok()?;
            return png(bytes);
        }
        let location = response.headers().get(LOCATION)?.to_str().ok()?;
        at = redirected(&at, location)?;
    }
    None
}

/// Whether `at` is an HTTP or HTTPS URL that names no user or password.
fn fetchable(at: &Uri) -> bool {
    let web = at.scheme() == Some(&Scheme::HTTP) || at.scheme() == Some(&Scheme::HTTPS);
    let credentials = at
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'));
    web && !credentials
}

/// Where a redirect from `from` to `location` leads, as RFC 3986 resolves a
/// reference against the URL it came from. A fragment is dropped, since no
/// request carries one.
fn redirected(from: &Uri, location: &str) -> Option<Uri> {
    let location = location.split('#').next().unwrap_or_default();
    let scheme = from.scheme_str()?;
    if names_a_scheme(location) {
        return location.parse().ok();
    }
    if location.starts_with("//") {
        return format!("{scheme}:{location}").parse().ok();
    }
    let server = from.authority()?;
    let (path, query) = match location.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (location, None),
    };
    let (path, query) = if path.is_empty() {
        (from.path().to_string(), query.or(from.query()))
    } else if path.starts_with('/') {
        (without_dot_segments(path), query)
    } else {
        let base = from.path();
        let directory = &base[..=base.rfind('/')?];
        (without_dot_segments(&format!("{directory}{path}")), query)
    };
    let query = query.map(|query| format!("?{query}")).unwrap_or_default();
    format!("{scheme}://{server}{path}{query}").parse().ok()
}

/// `path`, a path from the root, with its `.` and `..` segments taken out
/// as RFC 3986 takes them out.
fn without_dot_segments(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    let mut kept: Vec<&str> = Vec::new();
    for (at, segment) in segments.iter().enumerate() {
        match *segment {
            "." | ".." => {
                if *segment == ".." {
                    kept.pop();
                }
                if at + 1 == segments.len() {
                    kept.push("");
                }
            }
            segment => kept.push(segment),
        }
    }
    format!("/{}", kept.join("/"))
}

/// Whether `reference` begins with a scheme, as RFC 3986 reads one: a
/// letter, then letters, digits, `+`, `-` or `.`, up to a colon.
fn names_a_scheme(reference: &str) -> bool {
    reference.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// `bytes` as a PNG, with the size its header gives, where they are one of
/// some size and no more than `MOST_PIXELS` across or down.
fn png(bytes: Vec<u8>) -> Option<Png> {
    if bytes.get(..8)? != SIGNATURE || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    let drawable = |pixels: u32| (1..=MOST_PIXELS).contains(&pixels);
    (drawable(width) && drawable(height)).then_some(Png {
        bytes,
        width,
        height,
    })
}

#[cfg(test)]
pub(crate) mod testing {
    /// A PNG's first bytes, `width` by `height` pixels, which is all of it
    /// a fetch reads.
    pub(crate) fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = super::SIGNATURE.to_vec();
        bytes.extend(13u32.to_be_bytes());
        bytes.extend(b"IHDR");
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::testing::png_of;
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// A server on this machine that answers one request with `status` and
    /// `body`, and the URL it answers at.
    fn serving(status: &str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let at = listener.local_addr().expect("the port it listens on");
        let status = status.to_string();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the fetch connects");
            let mut asked = [0; 4096];
            let _ = stream.read(&mut asked);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        format!("http://{at}/north-berth.png")
    }

    /// What fetching `url` comes to, past any proxy the environment names.
    fn fetched_here(url: &str) -> Option<Png> {
        fetched(&agent(None, PATIENCE), url, MOST_BYTES)
    }

    #[test]
    fn a_fetch_over_https_opens_with_a_tls_handshake() {
        const HANDSHAKE_RECORD: u8 = 0x16;
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let at = listener.local_addr().expect("the port it listens on");
        let (opened, opening) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the fetch connects");
            let mut first = [0; 1];
            let _ = opened.send(stream.read_exact(&mut first).map(|()| first[0]).ok());
        });
        assert_eq!(fetched_here(&format!("https://{at}/north-berth.png")), None);
        assert_eq!(opening.recv_timeout(PATIENCE), Ok(Some(HANDSHAKE_RECORD)));
    }

    #[test]
    fn a_png_is_fetched_with_its_size() {
        let bytes = png_of(640, 480);
        let url = serving("200 OK", bytes.clone());
        assert_eq!(
            fetched_here(&url),
            Some(Png {
                bytes,
                width: 640,
                height: 480
            })
        );
    }

    #[test]
    fn what_is_not_a_png_is_not_drawn() {
        for body in [
            b"<html>Moorings</html>".to_vec(),
            png_of(0, 480),
            png_of(640, MOST_PIXELS + 1),
            Vec::new(),
        ] {
            let url = serving("200 OK", body.clone());
            assert_eq!(fetched_here(&url), None, "{body:?}");
        }
    }

    /// A server on this machine that sends each request on to itself
    /// `hops` times, then answers with `png`, and the URL it answers at.
    fn redirecting(hops: usize, png: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let url = format!(
            "http://{}/north-berth.png",
            listener.local_addr().expect("its port")
        );
        let to = url.clone();
        thread::spawn(move || {
            for hop in 0..=hops {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut asked = [0; 4096];
                let _ = stream.read(&mut asked);
                let head = if hop < hops {
                    format!("HTTP/1.1 302 Found\r\nLocation: {to}?hop={hop}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    )
                };
                let _ = stream.write_all(head.as_bytes());
                if hop == hops {
                    let _ = stream.write_all(&png);
                }
            }
        });
        url
    }

    /// A picture is followed through redirects, as a browser follows them
    /// for an image, but only so many.
    #[test]
    fn a_picture_is_followed_through_so_many_redirects() {
        let png = png_of(640, 480);
        let url = redirecting(MOST_REDIRECTS as usize, png.clone());
        assert_eq!(fetched_here(&url).map(|png| png.bytes), Some(png.clone()));
        let url = redirecting(MOST_REDIRECTS as usize + 1, png);
        assert_eq!(fetched_here(&url), None);
    }

    /// A server on this machine that redirects its first request to where
    /// `location` says, given the URL it answers at, and answers any later
    /// one with `png`. Also the URL it answers at.
    fn redirecting_to(location: impl Fn(&str) -> String, png: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let url = format!(
            "http://{}/charts/north-berth.png",
            listener.local_addr().expect("its port")
        );
        let to = location(&url);
        thread::spawn(move || {
            for hop in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut asked = [0; 4096];
                let _ = stream.read(&mut asked);
                let head = if hop == 0 {
                    format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    )
                };
                let _ = stream.write_all(head.as_bytes());
                if hop == 1 {
                    let _ = stream.write_all(&png);
                }
            }
        });
        url
    }

    /// A redirect to a path, or to a name beside the picture, leads to the
    /// same server.
    #[test]
    fn a_redirect_to_a_path_is_followed_on_the_same_server() {
        let png = png_of(640, 480);
        for location in [
            |_: &str| "/moorings/north-berth.png".to_string(),
            |_: &str| "north-berth.png?hop=1".to_string(),
        ] {
            let url = redirecting_to(location, png.clone());
            assert_eq!(
                fetched_here(&url).map(|png| png.bytes),
                Some(png.clone()),
                "{}",
                location("")
            );
        }
    }

    /// A redirect's target is resolved against the URL it came from as RFC
    /// 3986 resolves a reference.
    #[test]
    fn a_redirect_leads_where_its_location_resolves() {
        let from: Uri = "http://charts.example.org/charts/north-berth.png?v=1"
            .parse()
            .expect("a URL");
        for (location, leads) in [
            (
                "https://moorings.example.org/n.png",
                "https://moorings.example.org/n.png",
            ),
            (
                "//moorings.example.org/n.png",
                "http://moorings.example.org/n.png",
            ),
            (
                "/moorings/n.png",
                "http://charts.example.org/moorings/n.png",
            ),
            (
                "south-berth.png",
                "http://charts.example.org/charts/south-berth.png",
            ),
            (
                "./south-berth.png?hop=1",
                "http://charts.example.org/charts/south-berth.png?hop=1",
            ),
            (
                "../moorings/n.png",
                "http://charts.example.org/moorings/n.png",
            ),
            ("../../../n.png", "http://charts.example.org/n.png"),
            ("..", "http://charts.example.org/"),
            (
                "?version=2",
                "http://charts.example.org/charts/north-berth.png?version=2",
            ),
            (
                "#harbour",
                "http://charts.example.org/charts/north-berth.png?v=1",
            ),
            ("", "http://charts.example.org/charts/north-berth.png?v=1"),
        ] {
            assert_eq!(
                redirected(&from, location).map(|uri| uri.to_string()),
                Some(leads.to_string()),
                "{location}"
            );
        }
    }

    /// The fetch's patience runs across every hop, not afresh at each.
    #[test]
    fn a_fetch_through_slow_redirects_is_given_up_on_at_its_patience() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let url = format!(
            "http://{}/north-berth.png",
            listener.local_addr().expect("its port")
        );
        let to = url.clone();
        let png = png_of(640, 480);
        thread::spawn(move || {
            for hop in 0..=4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut asked = [0; 4096];
                let _ = stream.read(&mut asked);
                thread::sleep(Duration::from_millis(150));
                let head = if hop < 4 {
                    format!("HTTP/1.1 302 Found\r\nLocation: {to}?hop={hop}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    )
                };
                let _ = stream.write_all(head.as_bytes());
                if hop == 4 {
                    let _ = stream.write_all(&png);
                }
            }
        });
        let patience = Duration::from_millis(400);
        assert_eq!(fetched(&agent(None, patience), &url, MOST_BYTES), None);
    }

    /// A browser refuses an image whose URL names a user or password, so
    /// `bdi` sends no request for one.
    #[test]
    fn a_url_naming_a_user_or_password_is_not_fetched() {
        for userinfo in ["harbour:master", "harbour"] {
            let url = serving("200 OK", png_of(640, 480)).replacen(
                "http://",
                &format!("http://{userinfo}@"),
                1,
            );
            assert_eq!(fetched_here(&url), None, "{url}");
        }
    }

    /// Nor does it follow a redirect to such a URL.
    #[test]
    fn a_redirect_to_a_url_naming_a_user_or_password_is_not_followed() {
        let url = redirecting_to(
            |url| url.replacen("http://", "http://harbour:master@", 1),
            png_of(640, 480),
        );
        assert_eq!(fetched_here(&url), None);
    }

    #[test]
    fn a_redirect_to_anything_but_the_web_is_not_followed() {
        let url = redirecting_to(|_| "file:///etc/passwd".to_string(), png_of(640, 480));
        assert_eq!(fetched_here(&url), None);
    }

    #[test]
    fn a_png_the_server_refuses_is_not_drawn() {
        let url = serving("404 Not Found", png_of(640, 480));
        assert_eq!(fetched_here(&url), None);
    }

    #[test]
    fn a_png_larger_than_the_most_a_picture_may_be_is_not_drawn() {
        let mut bytes = png_of(640, 480);
        bytes.resize(4096, 0);
        let url = serving("200 OK", bytes);
        assert_eq!(fetched(&agent(None, PATIENCE), &url, 4095), None);
    }

    #[test]
    fn only_a_web_address_is_fetched() {
        for url in [
            "file:///etc/passwd",
            "ftp://charts.example.org/n.png",
            "n.png",
        ] {
            assert_eq!(fetched_here(url), None, "{url}");
        }
    }

    /// A server that takes the request and never answers is given up on
    /// once the fetch has run out of patience.
    #[test]
    fn a_server_that_never_answers_is_given_up_on() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port to listen on");
        let url = format!(
            "http://{}/north-berth.png",
            listener.local_addr().expect("its port")
        );
        let patience = Duration::from_millis(200);
        let started = Instant::now();
        assert_eq!(fetched(&agent(None, patience), &url, MOST_BYTES), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(listener);
    }

    /// The fetcher answers on the channel it was given, naming the URL.
    #[test]
    fn the_fetcher_answers_with_what_came_of_the_fetch() {
        let (answers, answered) = std::sync::mpsc::channel::<Fetched>();
        Fetcher::new(answers).fetch("file:///etc/passwd");
        assert_eq!(
            answered.recv_timeout(Duration::from_secs(5)),
            Ok(Fetched {
                url: "file:///etc/passwd".to_string(),
                png: None
            })
        );
    }
}
