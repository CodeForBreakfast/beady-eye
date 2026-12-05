//! Fetching the picture an A2UI Image names, for the bead window to draw.
//!
//! `bdi` fetches it the way a browser fetches an image for the page: from
//! the URL the surface gives, whatever address it names, over HTTP or HTTPS,
//! through the proxy the environment names, following at most ten redirects
//! and sending no cookies or credentials. What comes back is drawn only where it is a PNG no
//! larger than `MOST_BYTES`, and a fetch that fails, takes longer than
//! `PATIENCE` or brings back anything else leaves the window drawing the
//! link.

use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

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
/// `proxy` where there is one.
fn agent(proxy: Option<Proxy>, patience: Duration) -> Agent {
    Agent::config_builder()
        .timeout_global(Some(patience))
        .max_redirects(MOST_REDIRECTS)
        .proxy(proxy)
        .build()
        .into()
}

/// The PNG at `url`, where it is an HTTP or HTTPS URL, `agent` fetches it,
/// and what comes back is a PNG of no more than `most` bytes.
fn fetched(agent: &Agent, url: &str, most: u64) -> Option<Png> {
    let web = ["http://", "https://"].into_iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|written| written.eq_ignore_ascii_case(scheme))
    });
    if !web {
        return None;
    }
    let mut response = agent.get(url).call().ok()?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(most)
        .read_to_vec()
        .ok()?;
    png(bytes)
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
    use std::time::Instant;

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
