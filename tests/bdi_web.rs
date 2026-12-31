//! `bdi web` answers a browser with the forest a tracker holds, and each
//! bead's own page at the address its project and id compose.
//!
//! The cases run the binary, because what is under test is the process a
//! supervisor starts and the port it answers on.

#[cfg(target_os = "linux")]
mod browser;
mod terminal;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use terminal::descriptors::{
    a_new_report_answered, a_report_turned_away, limit_open_files, open_files, past_its_spare,
    Answered,
};
use terminal::shims::ShimmedTracker;
use terminal::web::{
    bdi_web, bdi_web_saying_into, bdi_web_told_no_address, fetched, get, get_from,
    until_it_has_read, Web,
};
use terminal::{
    a_home_naming_one_project, a_home_naming_one_project_settled, die_with, EACH_VIEW, THE_ARCHIVE,
    THE_DESCRIBED_SUBTREE, TWO_VIEWS,
};
#[cfg(target_os = "linux")]
use terminal::{the_socket_under, Producer};

/// Long enough for a read that is coming to have come, and short enough
/// that one that is not is a failure rather than a hang.
const GIVING_UP: Duration = Duration::from_secs(10);

/// The capture's root, and a bead beneath it, each with its title.
const THE_ROOT: (&str, &str) = (
    "dun-0tp",
    "Every outside program is optional: one seam per capability, and a setup that lacks one runs without it",
);
const A_BEAD_BENEATH: (&str, &str) = (
    "dun-0tp.7",
    "phrase.rs is one file every screen change edits",
);

/// `bdi web` over the described subtree given `args`, once it has read the
/// tracker.
fn a_web_over_the_tracker(named: &str, args: &[&str]) -> (Web, String) {
    a_web_over(
        &a_home_naming_one_project(named),
        THE_DESCRIBED_SUBTREE,
        args,
    )
}

/// `bdi web` in `home` given `args`, over a tracker holding `beads`, once
/// it has read the tracker.
fn a_web_over(home: &Path, beads: &str, args: &[&str]) -> (Web, String) {
    let (web, address, _) = serving(home, beads, args);
    (web, address)
}

/// `bdi web` in `home` given `args`, over a tracker holding `beads`, once
/// it has read the tracker, and the tracker, which the test may change.
fn serving(home: &Path, beads: &str, args: &[&str]) -> (Web, String, ShimmedTracker) {
    let tracker = ShimmedTracker::beside(home);
    tracker.holds(beads);
    let (web, address) = bdi_web(home, &tracker, args, Some(home), &[]);
    until_it_has_read(&address);
    (web, address, tracker)
}

/// The developer running this may have a `bdi web` of their own up, so which
/// port each takes is theirs to decide, and only where it starts is not.
#[test]
fn a_web_told_no_address_serves_this_machine_alone_and_a_second_serves_beside_it() {
    let home = a_home_naming_one_project("web-no-address");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);

    let (_first, first) = bdi_web_told_no_address(&home, &tracker);
    let (_second, second) = bdi_web_told_no_address(&home, &tracker);

    assert_ne!(first, second);
    for address in [&first, &second] {
        let taken: SocketAddr = address.parse().expect("an address and a port");
        assert_eq!(taken.ip(), Ipv4Addr::LOCALHOST);
        assert!(taken.port() >= 23239, "took {taken}");
        until_it_has_read(address);
        assert_eq!(get(address, "/").0, "HTTP/1.1 200 OK");
    }
}

/// A server with nowhere a producer or a watcher could be found, such as a
/// container, still keeps the page current by polling, so it stays up.
#[test]
fn a_web_with_no_socket_to_hear_on_stays_up_and_answering() {
    let home = a_home_naming_one_project("web-no-socket");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    let (mut web, address) = bdi_web(&home, &tracker, &[], None, &[]);
    until_it_has_read(&address);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        web.0.try_wait().expect("bdi web can be asked").is_none(),
        "bdi web stopped once it had read"
    );
    assert_eq!(get(&address, "/").0, "HTTP/1.1 200 OK");
}

/// A page drawn at one instant reads the same whatever time of year it is
/// drawn in, so the offset is the one in force at that instant.
#[test]
fn a_page_drawn_by_a_held_clock_gives_times_in_that_instants_own_offset() {
    let home = a_home_naming_one_project("web-held-clock");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    for (instant, local) in [
        ("2026-01-15T12:00:00Z", "07:00:00"),
        ("2026-07-15T12:00:00Z", "08:00:00"),
    ] {
        let exported = [
            ("BDI_CLOCK_STANDS_AT", instant),
            ("TZ", "EST5EDT,M3.2.0,M11.1.0"),
        ];
        let (_web, address) = bdi_web(&home, &tracker, &[], None, &exported);
        until_it_has_read(&address);
        let (_, page) = get(&address, "/");
        assert!(page.contains(local), "no {local} at {instant} in {page}");
    }
}

/// What a reader of a server's stderr relies on: a report that its socket
/// cannot take connections, waiting on a stderr nobody reads, leaves the
/// server saying the rest of what it has to say, and reading on after it.
/// Once the pipe is read, the report follows.
///
/// The pipe has room for the config's notice but not for the report, so the
/// report waits on the pipe while the notice is said. A check of the config
/// made while the server has no descriptor free cannot open the file and
/// says the same notice, so the pipe has room for that one too.
#[cfg(target_os = "linux")]
#[test]
fn a_report_waiting_on_stderr_leaves_the_web_reading_on() {
    let home = a_home_naming_one_project_settled("web-report-waiting", "poll = false\n");
    let runtime = a_runtime_directory_naming_a_long_socket(&home);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    let (unread, stderr) = a_pipe_with_room_for(ROOM_FOR_THE_NOTICES);
    let full = held_by(&unread);
    let (web, address) = bdi_web_saying_into(
        &home,
        &tracker,
        &[],
        Some(&runtime),
        &[],
        Stdio::from(stderr),
    );
    until_it_has_read(&address);
    assert_eq!(
        held_by(&unread),
        full,
        "bdi web said nothing on stderr before the report"
    );
    let pid = web.0.id();
    let room = open_files(pid).rlim_cur;
    let socket = the_socket_under(&runtime);
    let report = format!(
        "bdi web cannot take connections on {}, and keeps trying: {}\n",
        socket.display(),
        std::io::Error::from_raw_os_error(libc::EMFILE)
    );
    assert!(
        report.len() > ROOM_FOR_THE_NOTICES,
        "the report waits on the pipe"
    );
    limit_open_files(pid, past_its_spare(pid));
    let _taken_past_the_limit = a_report_turned_away(&socket);
    limit_open_files(pid, room);
    assert!(
        matches!(a_new_report_answered(&socket, GIVING_UP), Answered::With(_)),
        "the socket takes connections again"
    );

    std::thread::sleep(UNTIL_THE_CONFIG_IS_CHECKED);
    let before = held_by(&unread);
    let config = home.join(".config/beady-eye/config.toml");
    std::fs::write(&config, "[[projects]\n").expect("the config is ours to write");
    let giving_up = Instant::now() + GIVING_UP;
    while held_by(&unread) < before + THE_NOTICE.len() {
        assert!(
            Instant::now() < giving_up,
            "bdi web never said the config will not load while the report waited"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(held_by(&unread), before + THE_NOTICE.len());
    let called = tracker.calls().len();
    assert_eq!(Producer::connected_to(&socket).says("arkham"), "ok arkham");

    let giving_up = Instant::now() + GIVING_UP;
    while tracker.calls().len() == called {
        assert!(
            Instant::now() < giving_up,
            "bdi web read nothing after the report it was sent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let said = read_until_it_says(unread, &report);
    assert_eq!(
        said.trim_start_matches('x').replace(THE_NOTICE, ""),
        report,
        "bdi web said on stderr only the config's notice and the report"
    );
}

/// What `unread`'s pipe holds and is then sent, read until it holds `wanted`.
#[cfg(target_os = "linux")]
fn read_until_it_says(mut unread: std::io::PipeReader, wanted: &str) -> String {
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = vec![0; a_page()];
        while let Ok(read @ 1..) = unread.read(&mut chunk) {
            if sent.send(chunk[..read].to_vec()).is_err() {
                break;
            }
        }
    });
    let giving_up = Instant::now() + GIVING_UP;
    let mut said = Vec::new();
    while !String::from_utf8_lossy(&said).contains(wanted) {
        match received.recv_timeout(giving_up.saturating_duration_since(Instant::now())) {
            Ok(chunk) => said.extend(chunk),
            Err(_) => panic!(
                "bdi web never said {wanted:?} once its stderr was read, only {:?}",
                String::from_utf8_lossy(&said).trim_start_matches('x')
            ),
        }
    }
    String::from_utf8(said).expect("bdi web says text on stderr")
}

/// A runtime directory under `home` putting the socket at a path
/// [`A_LONG_SOCKET_PATH`] long, or as long as `home` makes it where that is
/// longer. The report names the socket, so it is then longer than the room
/// the pipe has, wherever `home` is.
#[cfg(target_os = "linux")]
fn a_runtime_directory_naming_a_long_socket(home: &Path) -> std::path::PathBuf {
    let socket = the_socket_under(home).as_os_str().len();
    let Some(padding @ 1..) = A_LONG_SOCKET_PATH.checked_sub(socket + 1) else {
        return home.to_path_buf();
    };
    let runtime = home.join("r".repeat(padding));
    std::fs::create_dir_all(&runtime).expect("the directory is ours to make");
    runtime
}

/// Long enough that a report naming a socket this long outgrows the room
/// the pipe has, and short enough to bind, since a socket's path holds at
/// most 107 bytes.
#[cfg(target_os = "linux")]
const A_LONG_SOCKET_PATH: usize = 100;

/// What `bdi web` says on finding the config will not load.
#[cfg(target_os = "linux")]
const THE_NOTICE: &str = "bdi web: the edited config has an error · still using the previous one\n";

/// Room in a pipe for the config's notice twice over.
#[cfg(target_os = "linux")]
const ROOM_FOR_THE_NOTICES: usize = 2 * THE_NOTICE.len();

/// Longer than the config is left between checks, so a check made once the
/// limit is given back has read the file whole. A notice said while the
/// file would not open is then not taken as already said of the broken one.
#[cfg(target_os = "linux")]
const UNTIL_THE_CONFIG_IS_CHECKED: Duration = Duration::from_secs(3);

/// A pipe holding as much as it can but `room` bytes, with the room left in
/// the page it filled last, so a write of up to `room` bytes goes in and a
/// longer one waits for its reader.
#[cfg(target_os = "linux")]
fn a_pipe_with_room_for(room: usize) -> (std::io::PipeReader, std::io::PipeWriter) {
    use std::os::fd::AsRawFd;
    let (reader, mut writer) = std::io::pipe().expect("a pipe");
    let size = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETPIPE_SZ) };
    assert!(size > 0, "{}", std::io::Error::last_os_error());
    let page = a_page();
    for _ in 1..size as usize / page {
        writer
            .write_all(&vec![b'x'; page])
            .expect("the pipe has room for a page");
    }
    writer
        .write_all(&vec![b'x'; page - room])
        .expect("the pipe has room for most of a page");
    assert_eq!(held_by(&reader), size as usize - room);
    (reader, writer)
}

/// What each of a pipe's pages holds, which is the host's page. A write of
/// a whole page starts a page of its own, and a shorter one goes into the
/// last page where it fits.
#[cfg(target_os = "linux")]
fn a_page() -> usize {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(page).expect("the host has a page size")
}

/// How many bytes `reader`'s pipe holds.
#[cfg(target_os = "linux")]
fn held_by(reader: &std::io::PipeReader) -> usize {
    use std::os::fd::AsRawFd;
    let mut held: libc::c_int = 0;
    let asked = unsafe { libc::ioctl(reader.as_raw_fd(), libc::FIONREAD, &mut held) };
    assert_eq!(asked, 0, "{}", std::io::Error::last_os_error());
    held as usize
}

/// A page elsewhere that points a name of its own at the listener sends that
/// name as the host, so only a name the listener was given is answered.
#[test]
fn only_a_request_sent_to_a_host_it_was_given_is_answered() {
    let (_web, address) =
        a_web_over_the_tracker("web-hosts", &["--allow-host", "beads.example.invalid"]);
    let (status, _) = get_from(&address, "dunwich.invalid", "/");
    assert_eq!(status, "HTTP/1.1 421 Misdirected Request");
    let (status, body) = get_from(&address, "beads.example.invalid:8080", "/");
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(body.contains(THE_ROOT.1), "{body}");
}

#[test]
fn the_forest_a_tracker_holds_is_answered_as_a_page() {
    let (_web, address) = a_web_over_the_tracker("web-forest", &[]);
    let (status, body) = get(&address, "/");
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(body.starts_with("<!doctype html>"), "{body}");
    assert!(
        body.contains(THE_ROOT.0) && body.contains(THE_ROOT.1),
        "{body}"
    );
    assert!(
        body.contains("href=\"/arkham/dun-0tp?at=arkham%3Adun-0tp#shown\""),
        "the root's row opens it: {body}"
    );
}

/// A second project, whose tracker cannot be read, which the page says
/// under its name wherever `bdi web` reads it.
const A_SECOND_PROJECT: &str = "[[projects]]\nname = \"kadath\"\npath = \"/nonexistent/kadath\"\n";

#[test]
fn a_page_draws_only_the_projects_named_with_project() {
    let home = a_home_naming_one_project_settled("web-projects", A_SECOND_PROJECT);
    let (_web, address) = a_web_over(&home, THE_DESCRIBED_SUBTREE, &[]);
    let (_, every) = get(&address, "/");
    assert!(every.contains("kadath"), "{every}");
    drop(_web);
    let (_web, address) = a_web_over(&home, THE_DESCRIBED_SUBTREE, &["--project", "arkham"]);
    let (status, named) = get(&address, "/");
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(named.contains(THE_ROOT.1), "{named}");
    assert!(!named.contains("kadath"), "{named}");
}

#[test]
fn under_ready_a_bare_address_opens_in_the_ready_list() {
    let (_web, address) = a_web_over_the_tracker("web-ready", &["--ready"]);
    let (status, body) = get(&address, "/");
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(body.contains("<a class=\"ready on\""), "{body}");
    let (_, trees) = get(&address, "/?ready=0");
    assert!(trees.contains("<a class=\"ready\""), "{trees}");
}

#[test]
fn a_bead_named_on_the_command_line_roots_a_bare_address_at_it() {
    let named = format!("arkham:{}", A_BEAD_BENEATH.0);
    let (_web, address) = a_web_over_the_tracker("web-root", &[&named]);
    let (status, body) = get(&address, "/");
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(body.contains("<p class=\"rooted\">"), "{body}");
    let (_, whole) = get(&address, "/?root=");
    assert!(!whole.contains("<p class=\"rooted\">"), "{whole}");
}

#[test]
fn a_beads_address_answers_with_that_bead_shown() {
    let (_web, address) = a_web_over_the_tracker("web-bead", &[]);
    let (status, body) = get(&address, &format!("/arkham/{}", A_BEAD_BENEATH.0));
    assert_eq!(status, "HTTP/1.1 200 OK");
    let aside = &body[body.find("<aside").expect("the bead view is drawn")..];
    assert!(aside.contains(A_BEAD_BENEATH.1), "{aside}");
    // The root rests shut, so the page opened it to reach the bead, and the
    // link keeps it open.
    assert!(
        aside.contains("href=\"/arkham/dun-0tp?open=b%3Aarkham%3Adun-0tp#shown\""),
        "the bead's parent opens it: {aside}"
    );

    let (status, _) = get(&address, "/arkham/dun-zzz");
    assert_eq!(status, "HTTP/1.1 404 Not Found");
}

/// A page held open is sent each change the server holds down the one
/// connection its script opens, and asks for nothing else.
#[test]
fn an_open_page_is_sent_each_change_down_the_one_connection_it_holds() {
    an_open_page_kept_current("web-live", "");
}

/// A reader offering gzip is sent the page and its changes gzipped, and a
/// change still reaches it without waiting on the one after.
#[test]
fn a_reader_offering_gzip_is_sent_the_page_and_its_changes_gzipped() {
    an_open_page_kept_current("web-live-gzipped", "Accept-Encoding: gzip, deflate, br\r\n");
}

/// A page fetched and then kept current by a reader sending the header
/// lines `offering`, which says gzip where it offers it, in a home `named`.
fn an_open_page_kept_current(named: &str, offering: &str) {
    const GZIPPED: &str = "Content-Encoding: gzip\r\n";
    const RETITLED: &str = "A title the tracker gave the root after the page was drawn";
    let gzipped = offering.contains("gzip");
    let home = a_home_naming_one_project_settled(named, "[tui]\nrefresh_seconds = 1\n");
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &[]);
    let (head, page) = fetched(&address, &address, "/", offering);
    assert_eq!(head.contains(GZIPPED), gzipped, "{head}");
    let page = if gzipped {
        let mut unzipped = String::new();
        flate2::read::GzDecoder::new(&page[..])
            .read_to_string(&mut unzipped)
            .expect("the page decodes");
        unzipped
    } else {
        String::from_utf8(page).expect("a page is text")
    };
    let version = page
        .split_once("data-version=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(version, _)| version.to_string())
        .unwrap_or_else(|| panic!("the page names its version: {page}"));

    let mut stream = TcpStream::connect(&address).expect("bdi web takes the connection");
    stream
        .set_read_timeout(Some(GIVING_UP))
        .expect("a read timeout");
    write!(
        stream,
        "GET /?since={version} HTTP/1.1\r\nHost: {address}\r\nAccept: text/event-stream\r\n{offering}\r\n"
    )
    .expect("the request is sent");
    let mut events = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert!(
            events.read_line(&mut head).expect("a head") > 0,
            "the head ends: {head}"
        );
    }
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains("Content-Type: text/event-stream\r\n"),
        "{head}"
    );
    assert_eq!(head.contains(GZIPPED), gzipped, "{head}");
    let mut events: Box<dyn BufRead> = if gzipped {
        Box::new(BufReader::new(flate2::bufread::GzDecoder::new(events)))
    } else {
        Box::new(events)
    };

    tracker.holds(&THE_DESCRIBED_SUBTREE.replace(THE_ROOT.1, RETITLED));
    let giving_up = Instant::now() + GIVING_UP;
    let mut held: Vec<String> = page.split('\n').map(str::to_string).collect();
    loop {
        assert!(Instant::now() < giving_up, "the change never arrived");
        let (kind, data) = next_event(&mut events);
        assert_eq!(
            kind, "patch",
            "a reader holding the page is sent patches to it"
        );
        held = patched(held, &data);
        let now = held.join("\n");
        if now.contains(RETITLED) {
            assert!(now.starts_with("<!doctype html>"), "{now}");
            assert!(!now.contains(THE_ROOT.1), "{now}");
            break;
        }
    }
}

/// The next event `events` sends: its kind, and its data a line at a time.
fn next_event(events: &mut impl BufRead) -> (String, Vec<String>) {
    let (mut kind, mut data) = (String::new(), Vec::new());
    loop {
        let mut line = String::new();
        assert!(
            events.read_line(&mut line).expect("an event") > 0,
            "the stream stays open"
        );
        let line = line.trim_end_matches('\n');
        if line.is_empty() {
            if !data.is_empty() {
                return (kind, data);
            }
            continue;
        }
        if let Some(said) = line.strip_prefix("event: ") {
            kind = said.to_string();
        } else if let Some(said) = line.strip_prefix("data:") {
            data.push(said.strip_prefix(' ').unwrap_or(said).to_string());
        }
    }
}

/// `page` with each hunk of `patch` applied in turn, as the page's script
/// applies them: a line saying where, how many lines go and how many come,
/// then the lines that come.
fn patched(mut page: Vec<String>, patch: &[String]) -> Vec<String> {
    let mut lines = patch.iter();
    while let Some(hunk) = lines.next() {
        let counts: Vec<usize> = hunk
            .split(' ')
            .map(|count| count.parse().expect("a count"))
            .collect();
        let [at, going, coming] = counts[..] else {
            panic!("a hunk names three counts: {hunk}");
        };
        let came: Vec<String> = lines.by_ref().take(coming).cloned().collect();
        page.splice(at..at + going, came);
    }
    page
}

/// A change to one bead, pushed to a page open on another, redraws that
/// bead's line alone. Every element of the page is the one it was, each other
/// bead's line and the open bead say what they said, and the window and the
/// bead view are scrolled where the reader left them. The project's heading
/// is left out, because it says when the project was read, and a change is
/// a new read.
#[cfg(target_os = "linux")]
#[test]
fn a_change_pushed_to_an_open_page_redraws_only_the_bead_it_changed() {
    const RETITLED: &str = "A title the tracker gave a sibling after the page was drawn";
    let home = a_home_naming_one_project_settled("web-redraw", "[tui]\nrefresh_seconds = 1\n");
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        240,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('aside')",
        GIVING_UP,
    );
    let scrolled = page.evaluate(
        r#"scrollTo(0, document.scrollingElement.scrollHeight);
        document.querySelector("aside").scrollTop = 40;
        window.before = [...document.body.querySelectorAll("*")];
        window.BEADS = ".line[id]:not(.heading), aside";
        window.CHANGED = ".line[id$='/arkham:dun-0tp.9']";
        window.unchanged = () => [...document.querySelectorAll(BEADS)]
            .filter((at) => !at.matches(CHANGED))
            .map((at) => at.cloneNode(true))
            .map((at) => (at.querySelector(".rails")?.remove(), at.outerHTML));
        window.lines = unchanged();
        window.field = document.querySelector("input[type=search]");
        field.value = "typed but not sent";
        window.focused = document.querySelector(CHANGED + " a[href]");
        focused.focus();
        [scrollY, document.querySelector("aside").scrollTop]"#,
    );
    let [window_at, bead_at] =
        [&scrolled[0], &scrolled[1]].map(|at| at.as_f64().expect("a scroll"));
    assert!(
        window_at > 0.0 && bead_at > 0.0,
        "the page scrolls: {scrolled}"
    );

    let mut beads: serde_json::Value =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
    let sibling = beads
        .as_array_mut()
        .and_then(|beads| beads.iter_mut().find(|bead| bead["id"] == "dun-0tp.9"))
        .expect("the fixture holds the sibling");
    sibling["title"] = RETITLED.into();
    // A higher priority moves its line above its siblings'.
    sibling["priority"] = 1.into();
    tracker.holds(&beads.to_string());
    page.until(
        &format!("document.querySelector(CHANGED).textContent.includes({RETITLED:?})"),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("before.filter((at) => !at.isConnected).map((at) => at.outerHTML)"),
        serde_json::json!([]),
        "every element is still the page's own"
    );
    assert_eq!(
        page.evaluate("unchanged()"),
        page.evaluate("lines"),
        "only the changed bead's line says something new, apart from the rails its move redrew"
    );
    assert_eq!(
        page.evaluate("document.activeElement === focused"),
        serde_json::json!(true),
        "the link the reader focused keeps the focus as its line moves"
    );
    assert_eq!(
        page.evaluate("field.isConnected && field.value"),
        serde_json::json!("typed but not sent"),
        "the find field keeps what the reader typed"
    );
    assert_eq!(
        page.evaluate("[scrollY, document.querySelector('aside').scrollTop]"),
        scrolled,
        "the window and the bead view stay where the reader scrolled them"
    );
}

/// Opening a page sends its content once: the browser fetches the page,
/// and its script is sent no page of its own while the server reads the
/// tracker again and again. A page hidden while a bead changes is sent the
/// page once more when it is shown again, and shows the change.
#[cfg(target_os = "linux")]
#[test]
fn opening_a_page_and_returning_to_it_after_a_change_each_send_it_once() {
    const RETITLED: &str = "A title the tracker gave the root while the page was hidden";
    let home = a_home_naming_one_project_settled("web-once", "[tui]\nrefresh_seconds = 1\n");
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &[]);
    let relay = Relay::to(&address);
    let (mut page, page_bytes) = opened_once(&home, &relay, "/");

    page.evaluate(
        r#"Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
        document.dispatchEvent(new Event("visibilitychange"))"#,
    );
    tracker.holds(&THE_DESCRIBED_SUBTREE.replace(THE_ROOT.1, RETITLED));
    let giving_up = Instant::now() + GIVING_UP;
    while !get(&address, "/").1.contains(RETITLED) {
        assert!(Instant::now() < giving_up, "bdi web never read the change");
        std::thread::sleep(Duration::from_millis(50));
    }
    page.evaluate(
        r#"Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
        document.dispatchEvent(new Event("visibilitychange"))"#,
    );
    page.until(
        &format!("document.body.textContent.includes({RETITLED:?})"),
        GIVING_UP,
    );
    std::thread::sleep(Duration::from_secs(3));
    let returned = relay.answered();
    let [_, _, (listened, stream_bytes)] = &returned[..] else {
        panic!("the shown page asked for its changes alone: {returned:?}");
    };
    assert!(listened.contains("since="), "{listened}");
    assert!(
        stream_bytes * 4 < page_bytes,
        "returning sent {stream_bytes} bytes for a page of {page_bytes}"
    );
}

/// A page from a run that takes writes is sent once too, though each of its
/// forms carries a token that a later run will not take.
#[cfg(target_os = "linux")]
#[test]
fn opening_a_page_that_takes_writes_sends_it_once() {
    let home = a_home_naming_one_project_settled(
        "web-once-writes",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let (_web, address, _tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    let relay = Relay::to(&address);
    let (mut page, _) = opened_once(&home, &relay, "/arkham/dun-0tp");
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('details[name=write]')].map((entry) => entry.id)"
        ),
        serde_json::json!([
            "write-priority",
            "write-comment",
            "write-close",
            "write-defer"
        ]),
        "the page is the bead's, with an entry for each write it offers an open bead"
    );
}

/// Each write's entry on a writable bead's page opens from the keyboard:
/// by the key the terminal makes the write with, as soon as the page opens,
/// or by Enter on its button, and either moves to its first control: the
/// field it is typed in, or a deferral's first day to pick. The key held
/// down types nothing into the field, and Escape held down shuts the entry
/// and goes no further. A
/// letter typed while the focus is in the forest, or nowhere, opens
/// nothing. Escape in the empty field shuts
/// the entry and goes back to its button, and in a field holding words it
/// does nothing, so no words are lost. Ctrl+Enter makes the write a text
/// area is typed for.
#[cfg(target_os = "linux")]
#[test]
fn a_writable_beads_page_makes_a_write_from_the_keyboard() {
    let home = a_home_naming_one_project_settled("web-write-by-key", WRITES_AS_CARTER);
    let tracker = a_tracker_taking_the_comment(&home);
    let (_web, address) = bdi_web(&home, &tracker, &["--writes"], Some(&home), &[]);
    until_it_has_read(&address);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment')",
        GIVING_UP,
    );
    let in_the_comment = "document.querySelector('#write-comment').open \
         && document.activeElement === document.querySelector('#write-comment textarea')";
    let on_its_button = "!document.querySelector('#write-comment').open \
         && document.activeElement === document.querySelector('#write-comment>summary')";

    page.press("m", false);
    page.until(in_the_comment, GIVING_UP);
    page.press("Escape", false);
    page.until(on_its_button, GIVING_UP);
    page.press("Enter", false);
    page.until(in_the_comment, GIVING_UP);

    page.type_text("the gate is shut");
    page.press("Escape", false);
    assert_eq!(
        page.evaluate(&format!(
            "[{in_the_comment}, document.activeElement.value, location.pathname]"
        )),
        serde_json::json!([true, "the gate is shut", format!("/arkham/{}", THE_ROOT.0)]),
        "Escape leaves words typed where they are"
    );
    page.press("Enter", true);
    let giving_up = Instant::now() + GIVING_UP;
    while !tracker
        .acted_calls()
        .contains(&format!("carter {COMMENTED}"))
    {
        assert!(
            Instant::now() < giving_up,
            "Ctrl+Enter never made the comment: {:?}",
            tracker.acted_calls()
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment') \
         && !document.querySelector('#write-comment textarea').value",
        GIVING_UP,
    );
    page.press("m", false);
    page.until(in_the_comment, GIVING_UP);
    page.hold("Escape");
    page.until(on_its_button, GIVING_UP);
    assert_eq!(
        page.evaluate("location.pathname"),
        serde_json::json!(format!("/arkham/{}", THE_ROOT.0)),
        "Escape held down shuts the entry and stays on the bead"
    );
    page.hold("m");
    page.until(in_the_comment, GIVING_UP);
    assert_eq!(
        page.evaluate("document.activeElement.value"),
        serde_json::json!(""),
        "the key held down to open the comment types nothing into it"
    );
    page.press("Escape", false);
    page.press("z", false);
    page.until(
        "document.querySelector('#write-defer').open \
         && document.activeElement === document.querySelector('#write-defer .pick')",
        GIVING_UP,
    );
    page.press("Escape", false);
    for (focus, said) in [
        (
            "document.querySelector('.forest a[href]').focus()",
            "in the forest",
        ),
        ("document.activeElement.blur()", "with the focus nowhere"),
    ] {
        page.evaluate(focus);
        page.press("m", false);
        assert_eq!(
            page.evaluate("document.querySelector('details[name=write][open]')"),
            serde_json::Value::Null,
            "a letter typed {said} opens no write"
        );
    }
}

/// Holding Enter on the button of a write made with no words opens its
/// entry and moves to the button that makes it, and writes nothing: a
/// repeated Enter is not a second press. Pressing Enter again makes it.
#[cfg(target_os = "linux")]
#[test]
fn holding_enter_on_a_writes_button_writes_nothing() {
    let home = a_home_naming_one_project_settled("web-write-held-enter", WRITES_AS_CARTER);
    let needing_a_human = with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    });
    let (_web, address, tracker) = serving(&home, &needing_a_human, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-dismiss')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-dismiss>summary').focus()");
    page.hold("Enter");
    page.until(
        "document.querySelector('#write-dismiss').open \
         && document.activeElement === document.querySelector('#write-dismiss button')",
        GIVING_UP,
    );
    let dismissed = || {
        tracker
            .acted_calls()
            .iter()
            .any(|call| call.contains("human dismiss"))
    };
    std::thread::sleep(Duration::from_secs(1));
    assert!(!dismissed(), "{:?}", tracker.acted_calls());

    page.press("Enter", false);
    let giving_up = Instant::now() + GIVING_UP;
    while !dismissed() {
        assert!(
            Instant::now() < giving_up,
            "Enter on the button never dismissed: {:?}",
            tracker.acted_calls()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A bead that needs a human opens on its response, with its entry open.
/// Once the reader shuts it, it stays shut as the page is kept current, and
/// the first Escape on a page left as it opened closes the bead, as it does
/// on any other bead's page.
#[cfg(target_os = "linux")]
#[test]
fn a_page_opening_on_its_response_leaves_it_to_the_reader() {
    let home = a_home_naming_one_project_settled(
        "web-opens-on-the-response",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let needing_a_human = with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    });
    let (_web, address, tracker) = serving(&home, &needing_a_human, &["--writes"]);
    let opened = format!("http://{address}/arkham/{}", THE_ROOT.0);
    let mut page = browser::Browser::open(&home, &opened, 1200, 800);
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-respond')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('details[name=write][open]')].map((entry) => entry.id)"
        ),
        serde_json::json!(["write-respond"]),
        "the page opens on the response alone"
    );

    page.evaluate("document.querySelector('#write-respond>summary').click()");
    page.until("!document.querySelector('#write-respond').open", GIVING_UP);
    tracker.holds(&with_the_root_changed(&needing_a_human, |root| {
        root["priority"] = 0.into();
    }));
    page.until(
        "document.querySelector('#write-priority>summary').textContent === 'P0'",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("document.querySelector('#write-respond').open"),
        serde_json::json!(false),
        "the redraw leaves the response shut"
    );

    page.reload(GIVING_UP);
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-respond')?.open",
        GIVING_UP,
    );
    page.evaluate("document.activeElement.blur()");
    page.press("Escape", false);
    page.until(
        &format!("location.pathname !== '/arkham/{}'", THE_ROOT.0),
        GIVING_UP,
    );
}

/// Escape never takes the reader away from words they typed into a write.
/// With a response typed and the focus moved on to its button, Escape shuts
/// the response's entry, though the page opened on it, and goes back to its
/// button. Another Escape leaves the bead's page where it is, words and all.
#[cfg(target_os = "linux")]
#[test]
fn escape_never_takes_the_reader_away_from_words_typed() {
    let home = a_home_naming_one_project_settled("web-escape-keeps-words", WRITES_AS_CARTER);
    let needing_a_human = with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    });
    let (_web, address, _tracker) = serving(&home, &needing_a_human, &["--writes"]);
    let opened = format!("/arkham/{}", THE_ROOT.0);
    let mut page = browser::Browser::open(&home, &format!("http://{address}{opened}"), 1200, 800);
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-respond')?.open",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-respond textarea').focus()");
    page.type_text("carbide");
    page.press("Tab", false);
    page.until(
        "document.activeElement === document.querySelector('#write-respond .foot button')",
        GIVING_UP,
    );
    page.press("Escape", false);
    page.until(
        "!document.querySelector('#write-respond').open \
         && document.activeElement === document.querySelector('#write-respond>summary')",
        GIVING_UP,
    );
    page.press("Escape", false);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        page.evaluate(
            "[location.pathname, document.querySelector('#write-respond textarea').value]"
        ),
        serde_json::json!([opened, "carbide"]),
        "the bead's page stays, with the words typed"
    );
}

/// A write bd refuses leaves the reader on the bead's page, at the bead's
/// own address, with the reason at the top of the bead's panel and the
/// words they typed in the write's open entry. A change arriving from
/// elsewhere leaves both, and shutting the entry lets the reason go.
#[cfg(target_os = "linux")]
#[test]
fn a_write_bd_refuses_keeps_the_reader_on_the_bead_with_why_and_their_words() {
    let home = a_home_naming_one_project_settled(
        "web-write-refused",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let named = home
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a home has a name")
        .to_string();
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    tracker.refuses_for(&named, COMMENTED, "Error: connection refused");
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment')",
        GIVING_UP,
    );
    page.press("m", false);
    page.until(
        "document.activeElement === document.querySelector('#write-comment textarea')",
        GIVING_UP,
    );
    page.type_text("the gate is shut");
    page.press("Enter", true);
    page.until(
        "document.readyState === 'complete' && !!document.getElementById('unwritten')",
        GIVING_UP,
    );
    let left_as_refused = "[location.pathname, \
          document.querySelector('.page>.head>#unwritten[role=alert]')?.textContent\
            .startsWith('bd did not make the write'), \
          document.querySelector('#write-comment').open, \
          document.querySelector('#write-comment textarea').value]";
    let refused = serde_json::json!([
        format!("/arkham/{}", THE_ROOT.0),
        true,
        true,
        "the gate is shut"
    ]);
    assert_eq!(page.evaluate(left_as_refused), refused);

    tracker.holds(&with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["priority"] = 0.into();
    }));
    page.until(
        "document.querySelector('#write-priority>summary').textContent === 'P0'",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(left_as_refused),
        refused,
        "a change from elsewhere takes the reason or the words"
    );

    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
    rows.retain(|row| row["id"] != THE_ROOT.0);
    tracker.holds(&serde_json::to_string(&rows).expect("rows serialise"));
    page.until("document.querySelector('aside>p.missing')", GIVING_UP);
    assert_eq!(
        page.evaluate(
            "[!!document.querySelector('aside>#unwritten[role=alert]'), \
              document.querySelector('#write-comment textarea')?.value]"
        ),
        serde_json::json!([true, "the gate is shut"]),
        "the bead going takes the reason or the words"
    );
    tracker.holds(THE_DESCRIBED_SUBTREE);
    page.until("!!document.querySelector('aside .page')", GIVING_UP);
    assert_eq!(
        page.evaluate(left_as_refused),
        refused,
        "the bead coming back leaves the reason or the words elsewhere"
    );

    page.evaluate("document.querySelector('#write-comment>summary').click()");
    page.until("!document.getElementById('unwritten')", GIVING_UP);
}

/// The entry of a write bd refused stays with the reason, though it holds
/// no words and the bead has changed so the page no longer offers that
/// write, so the reader can still shut it and let the reason go.
#[cfg(target_os = "linux")]
#[test]
fn a_refused_entry_stays_once_its_write_no_longer_applies() {
    let home = a_home_naming_one_project_settled(
        "web-refused-entry-stays",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let named = home
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a home has a name")
        .to_string();
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    tracker.refuses_for(&named, CLOSED, "Error: connection refused");
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-close')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-close>summary').click()");
    page.evaluate("document.querySelector('#write-close .foot button').click()");
    page.until(
        "document.readyState === 'complete' && !!document.getElementById('unwritten')",
        GIVING_UP,
    );

    tracker.holds(&with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["status"] = "closed".into();
    }));
    page.until("!!document.querySelector('#write-reopen')", GIVING_UP);
    assert_eq!(
        page.evaluate(
            "[!!document.getElementById('unwritten'), \
              document.querySelector('#write-close')?.open, \
              document.querySelector('#write-close .foot button')?.disabled]"
        ),
        serde_json::json!([true, true, true]),
        "the refused close goes, or can still be made"
    );

    page.evaluate("document.querySelector('#write-close>summary').click()");
    page.until("!document.getElementById('unwritten')", GIVING_UP);
}

/// A write's entry holding words stays as the page is kept current, though
/// the bead has changed so the page no longer offers that write, and it
/// makes no write until the bead takes it again. An entry holding no words
/// goes.
#[cfg(target_os = "linux")]
#[test]
fn a_redraw_keeps_an_entry_holding_words() {
    let home = a_home_naming_one_project_settled(
        "web-redraw-keeps-words",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let needing_a_human = with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    });
    let (_web, address, tracker) = serving(&home, &needing_a_human, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-respond')?.open",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-respond textarea').focus()");
    page.type_text("carbide");

    tracker.holds(&with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["priority"] = 0.into();
    }));
    page.until(
        "document.querySelector('#write-priority>summary').textContent === 'P0'",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-respond textarea')?.value, \
              !!document.querySelector('#write-dismiss'), \
              document.querySelector('#write-respond .foot button').disabled]"
        ),
        serde_json::json!(["carbide", false, true]),
        "the response keeps its words and makes no write, and the dismissal goes"
    );
    page.evaluate("document.querySelector('#write-respond textarea').focus()");
    page.press("Enter", true);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !tracker
            .acted_calls()
            .iter()
            .any(|call| call.contains("human respond")),
        "Ctrl+Enter sent a response the bead no longer takes: {:?}",
        tracker.acted_calls()
    );

    tracker.holds(&with_the_root_changed(&needing_a_human, |root| {
        root["priority"] = 2.into();
    }));
    page.until(
        "document.querySelector('#write-priority>summary').textContent === 'P2' \
         && !document.querySelector('#write-respond .foot button').disabled",
        GIVING_UP,
    );
}

/// A response a redraw brings, because the bead has come to need a human,
/// does not open over an entry the reader has open: the comment being typed
/// stays open with its words, and the response waits shut. The browser
/// shuts an open entry inserted beside another open one of the same name.
#[cfg(target_os = "linux")]
#[test]
fn a_response_a_redraw_brings_leaves_the_open_entry_open() {
    let home = a_home_naming_one_project_settled(
        "web-redraw-brings-a-response",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment')",
        GIVING_UP,
    );
    page.press("m", false);
    page.until(
        "document.activeElement === document.querySelector('#write-comment textarea')",
        GIVING_UP,
    );
    page.type_text("the gate is shut");

    tracker.holds(&with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    }));
    page.until("document.querySelector('#write-respond')", GIVING_UP);
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-comment').open, \
              document.querySelector('#write-comment textarea').value, \
              document.querySelector('#write-respond').open]"
        ),
        serde_json::json!([true, "the gate is shut", false]),
    );
}

/// Words typed into a write survive a redraw that finds the bead gone:
/// the entry stays beside the notice that says so, making no write. Once the
/// bead is back, the entry holding the words is the one its page shows,
/// open, and it writes again, though the bead now needs a human and its page
/// would otherwise open on the response. Through both, the cursor stays
/// where the reader left it, so what they type next goes on the end of the
/// words.
#[cfg(target_os = "linux")]
#[test]
fn words_typed_survive_the_bead_going_and_coming_back() {
    let home = a_home_naming_one_project_settled(
        "web-bead-goes-and-comes-back",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let (_web, address, tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment')",
        GIVING_UP,
    );
    page.press("m", false);
    page.until(
        "document.activeElement === document.querySelector('#write-comment textarea')",
        GIVING_UP,
    );
    page.type_text("the gate is shut");
    let the_comment = "[...document.querySelectorAll('#write-comment')].map((entry) => \
         [entry.querySelector('textarea').value, entry.querySelector('.foot button').disabled, \
          !!entry.closest('.writes'), entry.open, \
          document.activeElement === entry.querySelector('textarea') \
            && document.activeElement.selectionStart === document.activeElement.value.length])";

    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
    rows.retain(|row| row["id"] != A_BEAD_BENEATH.0);
    tracker.holds(&serde_json::to_string(&rows).expect("rows serialise"));
    page.until("document.querySelector('aside>p.missing')", GIVING_UP);
    assert_eq!(
        page.evaluate(the_comment),
        serde_json::json!([["the gate is shut", true, false, true, true]]),
        "the words stay beside the notice, and make no write"
    );

    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
    for row in &mut rows {
        if row["id"] == A_BEAD_BENEATH.0 {
            row["labels"] = serde_json::json!(["human"]);
        }
    }
    tracker.holds(&serde_json::to_string(&rows).expect("rows serialise"));
    page.until(
        "document.querySelector('aside .page #write-respond')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!(
            "[{the_comment}, document.querySelector('#write-respond').open]"
        )),
        serde_json::json!([[["the gate is shut", false, true, true, true]], false]),
        "the bead's page shows the entry holding the words, and it writes again"
    );
}

/// A response kept through the bead going stays kept while the bead is
/// back but needs no human, and is the one the page offers, with its words,
/// once the bead needs a human again.
#[cfg(target_os = "linux")]
#[test]
fn a_kept_response_returns_with_its_write() {
    let home = a_home_naming_one_project_settled(
        "web-kept-response-returns",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let labelled = |labels: serde_json::Value| {
        let mut rows: Vec<serde_json::Value> =
            serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
        for row in &mut rows {
            if row["id"] == A_BEAD_BENEATH.0 {
                row["labels"] = labels.clone();
            }
        }
        rows
    };
    let holding = |rows: &[serde_json::Value]| serde_json::to_string(rows).expect("rows serialise");
    let needing_a_human = labelled(serde_json::json!(["human"]));
    let (_web, address, tracker) = serving(&home, &holding(&needing_a_human), &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-respond')?.open",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-respond textarea').focus()");
    page.type_text("carbide");
    let the_response = "[...document.querySelectorAll('#write-respond')].map((entry) => \
         [entry.querySelector('textarea').value, entry.querySelector('.foot button').disabled, \
          !!entry.closest('.writes')])";

    let gone: Vec<serde_json::Value> = needing_a_human
        .iter()
        .filter(|row| row["id"] != A_BEAD_BENEATH.0)
        .cloned()
        .collect();
    tracker.holds(&holding(&gone));
    page.until("document.querySelector('aside>p.missing')", GIVING_UP);
    tracker.holds(&holding(&labelled(serde_json::json!([]))));
    page.until("document.querySelector('aside .page')", GIVING_UP);
    assert_eq!(
        page.evaluate(the_response),
        serde_json::json!([["carbide", true, false]]),
        "the response stays kept while the bead needs no human"
    );

    tracker.holds(&holding(&needing_a_human));
    page.until(
        "document.querySelector('.writes #write-respond')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(the_response),
        serde_json::json!([["carbide", false, true]]),
        "the kept response is the one the page offers"
    );
}

/// Ctrl+Enter or Escape pressed while an input method is still composing
/// what it types is the input method's: it makes no write, and leaves the
/// entry open.
#[cfg(target_os = "linux")]
#[test]
fn a_key_pressed_while_composing_is_the_input_methods() {
    let home = a_home_naming_one_project_settled("web-write-composing", WRITES_AS_CARTER);
    let tracker = a_tracker_taking_the_comment(&home);
    let (_web, address) = bdi_web(&home, &tracker, &["--writes"], Some(&home), &[]);
    until_it_has_read(&address);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-comment')",
        GIVING_UP,
    );
    page.evaluate(
        "const entry = document.querySelector('#write-comment'); entry.open = true; \
         const field = entry.querySelector('textarea'); field.value = 'the gate is shut'; \
         field.focus(); field.dispatchEvent(new KeyboardEvent('keydown', \
           { key: 'Enter', ctrlKey: true, isComposing: true, bubbles: true, cancelable: true }))",
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        (
            tracker
                .acted_calls()
                .contains(&format!("carter {COMMENTED}")),
            page.evaluate("document.querySelector('#write-comment textarea')?.value")
        ),
        (false, serde_json::json!("the gate is shut")),
    );

    page.evaluate(
        "const empty = document.querySelector('#write-comment textarea'); empty.value = ''; \
         empty.dispatchEvent(new KeyboardEvent('keydown', \
           { key: 'Escape', isComposing: true, bubbles: true, cancelable: true }))",
    );
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-comment').open, \
              document.activeElement === document.querySelector('#write-comment textarea')]"
        ),
        serde_json::json!([true, true]),
    );
}

/// Escape shuts the open entry the focus is in, though the menu of lists is
/// open too, and goes back to the entry's button.
#[cfg(target_os = "linux")]
#[test]
fn escape_shuts_the_entry_the_focus_is_in_first() {
    let home = a_home_naming_one_project_settled("web-escape-the-focused-entry", WRITES_AS_CARTER);
    let (_web, address, _tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-priority')",
        GIVING_UP,
    );
    page.press("p", false);
    page.until(
        "document.activeElement?.closest('#write-priority form')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('details.lists').open = true");
    page.press("Escape", false);
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-priority').open, \
              document.querySelector('details.lists').open, \
              document.activeElement === document.querySelector('#write-priority>summary')]"
        ),
        serde_json::json!([false, true, true]),
    );
}

/// The priority's choices and a deferral's days to pick fit the narrowest
/// phone, so opening them moves nothing off the screen and every day's name
/// fits its button.
#[cfg(target_os = "linux")]
#[test]
fn the_writes_fit_the_narrowest_phone() {
    let home = a_home_naming_one_project_settled("web-priority-on-a-phone", WRITES_AS_CARTER);
    let (_web, address, _tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        280,
        640,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-priority')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('#write-priority').open = true");
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-priority form').getBoundingClientRect().right <= innerWidth, \
              document.documentElement.scrollWidth <= innerWidth]"
        ),
        serde_json::json!([true, true]),
    );
    page.evaluate("document.querySelector('#write-defer').open = true");
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('#write-defer .pick')] \
               .map((pick) => pick.scrollWidth <= pick.clientWidth)"
        ),
        serde_json::json!([true, true, true]),
    );
}

/// A redraw that takes away the control the focus is on, as a bead that no
/// longer needs a human loses its dismissal, gives the focus to the bead's
/// panel, so its keys still answer. So does one that disables it, as it
/// disables the button of a response kept for its words.
#[cfg(target_os = "linux")]
#[test]
fn a_redraw_taking_the_focused_control_gives_the_focus_to_the_panel() {
    let home = a_home_naming_one_project_settled(
        "web-redraw-takes-the-focus",
        &format!("[tui]\nrefresh_seconds = 1\n{WRITES_AS_CARTER}"),
    );
    let needing_a_human = with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["labels"] = serde_json::json!(["human"]);
    });
    let (_web, address, tracker) = serving(&home, &needing_a_human, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && document.querySelector('#write-dismiss')",
        GIVING_UP,
    );
    let on_the_panel = "document.activeElement === document.querySelector('aside')";
    page.evaluate("document.querySelector('#write-dismiss>summary').focus()");
    tracker.holds(THE_DESCRIBED_SUBTREE);
    page.until("!document.querySelector('#write-dismiss')", GIVING_UP);
    assert_eq!(page.evaluate(on_the_panel), serde_json::json!(true));

    tracker.holds(&needing_a_human);
    page.until("document.querySelector('#write-dismiss')", GIVING_UP);
    page.evaluate("document.querySelector('#write-respond textarea').focus()");
    page.type_text("carbide");
    page.evaluate("document.querySelector('#write-respond .foot button').focus()");
    tracker.holds(THE_DESCRIBED_SUBTREE);
    page.until("!document.querySelector('#write-dismiss')", GIVING_UP);
    assert_eq!(
        page.evaluate(&format!(
            "[document.querySelector('#write-respond .foot button').disabled, {on_the_panel}]"
        )),
        serde_json::json!([true, true]),
    );
}

/// A bead's page opened before the first read has no panel to give the
/// focus to. Once the read draws the bead and its writes, the panel takes
/// the focus, so the keys its buttons name answer.
#[cfg(target_os = "linux")]
#[test]
fn a_bead_arriving_after_the_page_opens_takes_the_focus() {
    let home = a_home_naming_one_project_settled("web-bead-arrives-late", WRITES_AS_CARTER);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    tracker.hang();
    let (_web, address) = bdi_web(&home, &tracker, &["--writes"], Some(&home), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until("document.readyState === 'complete'", GIVING_UP);
    assert_eq!(
        page.evaluate("!!document.querySelector('aside')"),
        serde_json::json!(false),
        "the page opened before the read"
    );
    tracker.let_go();
    page.until("document.querySelector('#write-comment')", GIVING_UP);
    assert_eq!(
        page.evaluate("document.activeElement === document.querySelector('aside')"),
        serde_json::json!(true),
    );
}

/// The described subtree with `A_BEAD_BENEATH` described as `description`
/// and holding `surface` under the key `layout`.
fn surfaced(description: &str, surface: &serde_json::Value) -> String {
    let mut beads: serde_json::Value =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the fixture is JSON");
    let bead = beads
        .as_array_mut()
        .and_then(|beads| beads.iter_mut().find(|bead| bead["id"] == A_BEAD_BENEATH.0))
        .expect("the fixture holds the bead");
    bead["description"] = description.into();
    bead["metadata"] = serde_json::json!({"layout": surface.to_string()});
    beads.to_string()
}

/// While the bead's A2UI surface has a Modal open, the keys that open a
/// write act on nothing behind it, and once it is dismissed they act again.
#[cfg(target_os = "linux")]
#[test]
fn a_write_key_opens_nothing_behind_an_open_a2ui_modal() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-modal-keys",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let mut peeking = a_surface_saying("The lamp is lit");
    peeking["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "peek"]);
    for component in [
        serde_json::json!({"id": "peek", "component": "Modal",
                           "trigger": "peek_label", "content": "peek_said"}),
        serde_json::json!({"id": "peek_label", "component": "Text", "text": "Look closer"}),
        serde_json::json!({"id": "peek_said", "component": "Text", "text": "The wick is short"}),
    ] {
        peeking["createSurface"]["components"]
            .as_array_mut()
            .expect("a list")
            .push(component);
    }
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced("The lamp is dim.", &peeking),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && !!document.querySelector('#write-comment') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-trigger').click()");
    page.until(
        "!!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside').focus()");
    page.press("m", false);
    assert_eq!(
        page.evaluate("document.querySelector('#write-comment').open"),
        serde_json::json!(false),
        "a write opened behind the Modal"
    );

    page.press("Escape", false);
    page.until(
        "!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside').focus()");
    page.press("m", false);
    page.until("document.querySelector('#write-comment').open", GIVING_UP);
}

/// Where the focus is: in the browser's own controls rather than the page,
/// on the open Modal's close button, on another element inside the Modal,
/// named by its type where it is an input and its tag otherwise, or on the
/// page outside the Modal.
const FOCUS_IN_THE_MODAL: &str = r#"(() => {
  if (!document.hasFocus()) return "browser";
  const on = document.activeElement;
  if (!on.closest(".a2ui-modal-content")) return "outside";
  if (on.matches(".a2ui-modal-close")) return "close";
  return on.matches("input") ? on.type : on.localName;
})()"#;

/// Presses `key`, Tab or Shift+Tab, past an end of the open Modal of
/// `page`, and once more where that leaves the focus in the browser's own
/// controls, as a native modal dialog may. Answers where the focus is then,
/// as `FOCUS_IN_THE_MODAL` names it.
#[cfg(target_os = "linux")]
fn past_the_modals_end(page: &mut browser::Browser, key: &str) -> serde_json::Value {
    page.press(key, false);
    if page.evaluate(FOCUS_IN_THE_MODAL) == "browser" {
        page.press(key, false);
    }
    page.evaluate(FOCUS_IN_THE_MODAL)
}

/// The Button that opens the Modal of `a_modal_opened_from_the_keyboard`.
const THE_MODALS_BUTTON: &str = "document.querySelector('aside .a2ui-modal-trigger button')";

/// A bead's page, under a home named `named`, whose surface holds a Modal
/// over `inside`, a list of components the first of which is the Modal's
/// content. The Modal is opened by pressing Enter on the Button that is its
/// trigger, and has taken the focus. The web and its tracker come back with
/// the page, which needs them kept.
#[cfg(target_os = "linux")]
fn a_modal_opened_from_the_keyboard(
    named: &str,
    inside: &[serde_json::Value],
) -> (browser::Browser, Web, ShimmedTracker) {
    a_modal_opened_from_the_keyboard_on(named, inside, true)
}

/// `a_modal_opened_from_the_keyboard`, on a page that answers its bead when
/// `answering`, and otherwise on one that is read-only.
#[cfg(target_os = "linux")]
fn a_modal_opened_from_the_keyboard_on(
    named: &str,
    inside: &[serde_json::Value],
    answering: bool,
) -> (browser::Browser, Web, ShimmedTracker) {
    let (mut page, web, tracker) = a_page_holding_a_modal(named, "go", inside, answering);
    page.evaluate(&format!("{THE_MODALS_BUTTON}.focus()"));
    page.press("Enter", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);
    (page, web, tracker)
}

/// A bead's page, under a home named `named`, whose surface holds a Modal
/// over `inside`, a list of components the first of which is the Modal's
/// content. The Modal's trigger is `trigger`, which is `said` for the
/// surface's Text, `go` for its Button, or a component of `inside`, and the
/// Modal is not yet open. The page answers its bead when `answering`, and
/// is otherwise read-only. The web and its tracker come back with the page,
/// which needs them kept.
#[cfg(target_os = "linux")]
fn a_page_holding_a_modal(
    named: &str,
    trigger: &str,
    inside: &[serde_json::Value],
    answering: bool,
) -> (browser::Browser, Web, ShimmedTracker) {
    let home = a_home_naming_one_project_settled(
        named,
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let mut peeking = a_surface_saying("The lamp is lit");
    let beside: Vec<&str> = ["said", "go"]
        .into_iter()
        .filter(|beside| *beside != trigger)
        .chain(["peek"])
        .collect();
    peeking["createSurface"]["components"][0]["children"] = serde_json::json!(beside);
    let components = peeking["createSurface"]["components"]
        .as_array_mut()
        .expect("a list");
    components[2]["action"] = serde_json::json!(
        {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}
    );
    components.push(serde_json::json!({"id": "peek", "component": "Modal",
                                       "trigger": trigger, "content": inside[0]["id"]}));
    components.extend_from_slice(inside);
    let (web, address, tracker) = if answering {
        serving(
            &home,
            &surfaced_needing_a_human("The lamp is dim.", &peeking),
            &["--writes"],
        )
    } else {
        serving(&home, &surfaced("The lamp is dim.", &peeking), &[])
    };
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    (page, web, tracker)
}

/// A Modal a Button opens takes the focus as it opens, and hands it back to
/// the Button when it is dismissed. Tab and Shift+Tab past its last and
/// first controls come round to its first and last, by the browser's own
/// controls where the browser stops there, and never reach the page behind.
#[cfg(target_os = "linux")]
#[test]
fn an_open_a2ui_modal_holds_the_focus_and_returns_it_as_it_closes() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-focus",
        &[
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
    );

    page.press("Tab", false);
    assert_eq!(page.evaluate(FOCUS_IN_THE_MODAL), "text");
    assert_eq!(
        past_the_modals_end(&mut page, "Tab"),
        "close",
        "Tab past the Modal's last control"
    );
    assert_eq!(
        past_the_modals_end(&mut page, "Shift+Tab"),
        "text",
        "Shift+Tab past the Modal's first control"
    );

    page.press("Escape", false);
    page.until(
        "!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );
    page.until(
        &format!("document.activeElement === {THE_MODALS_BUTTON}"),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("document.documentElement.lastElementChild === document.body"),
        true,
        "the page ends where it did before the Modal opened"
    );
}

/// A Modal's close button keeps the size the renderer gives its ×, and the
/// click target that size makes, where the page sets every form control to
/// the type around it.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modals_close_button_keeps_its_own_size() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-close-size",
        &[
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
    );

    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.querySelector('aside .a2ui-modal-close')).fontSize"
        ),
        "24px",
        "the close button's ×"
    );
    assert_eq!(
        page.evaluate(
            "document.querySelector('aside .a2ui-modal-close').getBoundingClientRect().height >= 24"
        ),
        true,
        "the close button's click target"
    );
}

/// On a read-only page the surface's inputs are inert, so a Modal that ends
/// in one still wraps Shift+Tab from its first control to the last control
/// the keyboard reaches, by the browser's own controls where the browser
/// stops there.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modal_ending_in_an_inert_input_wraps_to_the_last_control_the_keyboard_reaches() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard_on(
        "web-a2ui-modal-inert",
        &[
            serde_json::json!({"id": "peek_pair", "component": "Column",
                               "children": ["peek_link", "peek_note"]}),
            serde_json::json!({"id": "peek_link", "component": "Button", "child": "peek_link_label",
                               "action": {"functionCall": {"@call": "openUrl",
                                          "args": {"url": "ftp://lamp.invalid/wick"}}}}),
            serde_json::json!({"id": "peek_link_label", "component": "Text", "text": "Wick"}),
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
        false,
    );

    assert_eq!(
        past_the_modals_end(&mut page, "Shift+Tab"),
        "button",
        "Shift+Tab past the Modal's first control"
    );
    assert_eq!(
        past_the_modals_end(&mut page, "Tab"),
        "close",
        "Tab past the Modal's last control the keyboard reaches"
    );
}

/// Tab comes back into a Modal that ends in a group of choices, which Tab
/// leaves from whichever of them is chosen and not from the last. Shift+Tab
/// past the Modal's first control enters the group at the chosen one too.
/// Each comes round by the browser's own controls where the browser stops
/// there.
#[cfg(target_os = "linux")]
#[test]
fn tab_comes_back_into_an_a2ui_modal_ending_in_a_group_of_choices() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-choices",
        &[
            serde_json::json!({"id": "peek_wick", "component": "ChoicePicker",
                               "options": [{"label": "Trim it", "value": "trim"},
                                           {"label": "Replace it", "value": "replace"}],
                               "value": ["trim"]}),
        ],
    );

    page.press("Tab", false);
    assert_eq!(
        page.evaluate("document.activeElement.value"),
        "trim",
        "Tab reaches the chosen one of the group"
    );
    assert_eq!(past_the_modals_end(&mut page, "Tab"), "close");
    assert_eq!(past_the_modals_end(&mut page, "Shift+Tab"), "radio");
    assert_eq!(
        page.evaluate("document.activeElement.value"),
        "trim",
        "Shift+Tab reaches the chosen one of the group"
    );
}

/// An audio clip of no length, as a URL that asks nothing of a network.
const A_SILENT_CLIP: &str =
    "data:audio/wav;base64,UklGRiQAAABXQVZFZm10IBAAAAABAAEARKwAAIhYAQACABAAZGF0YQAAAAA=";

/// Keeps on the page, for each element outside the open Modal that takes the
/// focus, whether it comes after the Modal on the page.
const NOTES_THE_FOCUS_OUTSIDE: &str = r#"window.tookTheFocusAfterTheModal = [];
addEventListener("focusin", (event) => {
  const modal = document.querySelector(".a2ui-modal-content");
  if (modal.contains(event.target)) return;
  const after = modal.compareDocumentPosition(event.target) & Node.DOCUMENT_POSITION_FOLLOWING;
  window.tookTheFocusAfterTheModal.push(!!after);
}, true);"#;

/// Tab from a group of choices that ends a Modal, none of them chosen,
/// leaves the group and comes straight round to the Modal's first control,
/// by the browser's own controls where the browser stops there. The focus
/// lands nowhere on the page outside the Modal on its way.
#[cfg(target_os = "linux")]
#[test]
fn tab_goes_straight_round_an_a2ui_modal_ending_in_choices_none_chosen() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-unchosen",
        &[
            serde_json::json!({"id": "peek_wick", "component": "ChoicePicker",
                               "options": [{"label": "Trim it", "value": "trim"},
                                           {"label": "Replace it", "value": "replace"}],
                               "value": []}),
        ],
    );
    page.evaluate(NOTES_THE_FOCUS_OUTSIDE);

    page.press("Tab", false);
    assert_eq!(
        page.evaluate("document.activeElement.value"),
        "trim",
        "Tab enters the group at its first"
    );
    assert_eq!(past_the_modals_end(&mut page, "Tab"), "close");
    assert_eq!(
        page.evaluate("window.tookTheFocusAfterTheModal.length"),
        0,
        "how often the focus landed outside the Modal"
    );
}

/// Presses Tab in the open Modal of `page`, whose last control is one of
/// `kind` that walks parts of its own, until the focus comes round to the
/// Modal's close button. Answers how often Tab stopped on that control.
/// Fails where the focus goes anywhere but that control, the browser's own
/// controls once, and the close button, or never comes round.
#[cfg(target_os = "linux")]
fn tabbing_round_a_modal_ending_in(page: &mut browser::Browser, kind: &str) -> usize {
    let (mut on_the_control, mut on_the_browser) = (0, 0);
    loop {
        page.press("Tab", false);
        match page.evaluate(FOCUS_IN_THE_MODAL).as_str() {
            Some(on) if on == kind && on_the_browser == 0 => on_the_control += 1,
            Some("browser") if on_the_browser == 0 => on_the_browser += 1,
            Some("close") => return on_the_control,
            on => panic!("Tab left the Modal's {kind} for {on:?}"),
        }
        assert!(
            on_the_control < 20,
            "Tab never came round to the Modal's first control"
        );
    }
}

/// Tab reaches an audio player in a Modal and walks the player's own
/// controls, which the browser draws inside it, before it comes round to the
/// Modal's first control, by the browser's own controls where the browser
/// stops there. The focus lands nowhere on the page outside the Modal on its
/// way.
#[cfg(target_os = "linux")]
#[test]
fn tab_walks_an_audio_player_in_an_a2ui_modal_and_stays_inside() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-audio",
        &[
            serde_json::json!({"id": "peek_bell", "component": "AudioPlayer",
                               "url": A_SILENT_CLIP}),
        ],
    );
    page.evaluate(NOTES_THE_FOCUS_OUTSIDE);

    let on_the_player = tabbing_round_a_modal_ending_in(&mut page, "audio");
    assert!(
        on_the_player > 1,
        "Tab stopped on the player {on_the_player} times, so not on its own controls"
    );
    assert_eq!(
        page.evaluate("window.tookTheFocusAfterTheModal.length"),
        0,
        "how often the focus landed outside the Modal"
    );
}

/// Tab walks the parts of a date field that ends a Modal, such as its month
/// and its day, which the browser draws inside the one field, before it
/// comes round to the Modal's first control, by the browser's own controls
/// where the browser stops there.
#[cfg(target_os = "linux")]
#[test]
fn tab_walks_the_parts_of_a_date_field_in_an_a2ui_modal_and_stays_inside() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-date",
        &[
            serde_json::json!({"id": "peek_lit", "component": "DateTimeInput",
                               "label": "Lit on", "value": "", "enableDate": true}),
        ],
    );

    let on_the_date = tabbing_round_a_modal_ending_in(&mut page, "date");
    assert!(
        on_the_date > 1,
        "Tab stopped on the date field {on_the_date} times, so not on its own parts"
    );
}

/// How many open Modals the focus is inside, one within another.
const MODALS_AROUND_THE_FOCUS: &str = r#"(() => {
  let around = 0;
  for (let on = document.activeElement; (on = on.parentElement?.closest(".a2ui-modal-content")); ) around++;
  return around;
})()"#;

/// The content of a Modal that holds another, whose trigger is a Button and
/// whose content is a TextField.
#[cfg(target_os = "linux")]
fn a_modal_inside_another() -> [serde_json::Value; 4] {
    [
        serde_json::json!({"id": "peek_closer", "component": "Modal",
                           "trigger": "closer", "content": "peek_note"}),
        serde_json::json!({"id": "closer", "component": "Button", "child": "closer_label",
                           "action": {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}}),
        serde_json::json!({"id": "closer_label", "component": "Text", "text": "Closer still"}),
        serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                           "value": {"@path": "/note"}}),
    ]
}

/// A Modal opened inside another holds the focus itself, so Tab comes round
/// it and never reaches the outer Modal. It hands the focus back to the
/// control inside the outer Modal that opened it.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modal_opened_inside_another_holds_the_focus_itself() {
    let (mut page, _web, _tracker) =
        a_modal_opened_from_the_keyboard("web-a2ui-modal-nested", &a_modal_inside_another());
    const THE_INNER_BUTTON: &str =
        "document.querySelector('aside .a2ui-modal-content .a2ui-modal-trigger button')";

    page.press("Tab", false);
    assert_eq!(
        page.evaluate(&format!("document.activeElement === {THE_INNER_BUTTON}")),
        true
    );
    page.press("Enter", false);
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 2"), GIVING_UP);
    page.press("Tab", false);
    assert_eq!(page.evaluate(FOCUS_IN_THE_MODAL), "text");
    assert_eq!(page.evaluate(MODALS_AROUND_THE_FOCUS), 2);
    assert_eq!(past_the_modals_end(&mut page, "Tab"), "close");
    assert_eq!(page.evaluate(MODALS_AROUND_THE_FOCUS), 2);

    page.press("Escape", false);
    page.until(
        &format!("document.activeElement === {THE_INNER_BUTTON}"),
        GIVING_UP,
    );
    assert_eq!(page.evaluate(MODALS_AROUND_THE_FOCUS), 1);
}

/// Escape held down in a Modal opened inside another dismisses only the
/// inner one, as Escape pressed once does.
#[cfg(target_os = "linux")]
#[test]
fn escape_held_down_dismisses_only_the_innermost_a2ui_modal() {
    let (mut page, _web, _tracker) =
        a_modal_opened_from_the_keyboard("web-a2ui-modal-held-escape", &a_modal_inside_another());
    page.press("Tab", false);
    page.press("Enter", false);
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 2"), GIVING_UP);

    page.hold("Escape");
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 1"), GIVING_UP);
    assert_eq!(
        page.evaluate("document.querySelectorAll('aside .a2ui-modal-content').length"),
        1,
        "the Modals still open"
    );
}

/// A Modal a click opened hands the focus back to the control that was
/// clicked, of the several its trigger holds, in a browser whose click on a
/// button leaves the focus where it was.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modal_returns_the_focus_to_the_control_a_click_opened_it_from() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-clicked",
        &[
            serde_json::json!({"id": "peek_closer", "component": "Modal",
                               "trigger": "peek_pair", "content": "peek_note"}),
            serde_json::json!({"id": "peek_pair", "component": "Row",
                               "children": ["nearer", "closer"]}),
            serde_json::json!({"id": "nearer", "component": "Button", "child": "nearer_label",
                               "action": {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}}),
            serde_json::json!({"id": "nearer_label", "component": "Text", "text": "Nearer"}),
            serde_json::json!({"id": "closer", "component": "Button", "child": "closer_label",
                               "action": {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}}),
            serde_json::json!({"id": "closer_label", "component": "Text", "text": "Closer still"}),
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
    );
    const THE_SECOND_BUTTON: &str =
        "document.querySelectorAll('aside .a2ui-modal-content .a2ui-modal-trigger button')[1]";

    page.evaluate(&format!("{THE_SECOND_BUTTON}.click()"));
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 2"), GIVING_UP);
    page.press("Escape", false);
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 1"), GIVING_UP);
    assert_eq!(
        page.evaluate(&format!("document.activeElement === {THE_SECOND_BUTTON}")),
        true,
        "the focus is on {}",
        page.evaluate("document.activeElement.textContent.trim()")
    );
}

/// A Modal opened by a click on words in its trigger, which take no focus,
/// hands the focus back to the control of the several its trigger holds
/// that had it, in a browser whose click on such words leaves the focus
/// where it was.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modal_returns_the_focus_to_the_control_that_had_it_as_words_in_its_trigger_opened_it() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-clicked-words",
        &[
            serde_json::json!({"id": "peek_closer", "component": "Modal",
                               "trigger": "peek_pair", "content": "peek_note"}),
            serde_json::json!({"id": "peek_pair", "component": "Row",
                               "children": ["peek_pair_label", "nearer", "closer"]}),
            serde_json::json!({"id": "peek_pair_label", "component": "Text", "text": "Look"}),
            serde_json::json!({"id": "nearer", "component": "Button", "child": "nearer_label",
                               "action": {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}}),
            serde_json::json!({"id": "nearer_label", "component": "Text", "text": "Nearer"}),
            serde_json::json!({"id": "closer", "component": "Button", "child": "closer_label",
                               "action": {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}}),
            serde_json::json!({"id": "closer_label", "component": "Text", "text": "Closer still"}),
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
    );
    const THE_SECOND_BUTTON: &str =
        "document.querySelectorAll('aside .a2ui-modal-content .a2ui-modal-trigger button')[1]";
    const THE_WORDS: &str =
        "[...document.querySelectorAll('aside .a2ui-modal-content .a2ui-modal-trigger *')]\
         .find((words) => words.childElementCount === 0 && words.textContent.trim() === 'Look')";

    page.evaluate(&format!("{THE_SECOND_BUTTON}.focus()"));
    page.evaluate(&format!("{THE_WORDS}.click()"));
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 2"), GIVING_UP);
    page.press("Escape", false);
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 1"), GIVING_UP);
    assert_eq!(
        page.evaluate(&format!("document.activeElement === {THE_SECOND_BUTTON}")),
        true,
        "the focus is on {}",
        page.evaluate("document.activeElement.textContent.trim()")
    );
}

/// A Modal opened by a click on words in its trigger, while nothing in the
/// trigger has the focus, hands the focus to the trigger's first control as
/// it closes. Where that is a group of choices, the focus goes to the
/// chosen one, where Tab enters the group.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_modal_returns_the_focus_to_the_chosen_one_of_choices_its_trigger_starts_with() {
    let (mut page, _web, _tracker) = a_modal_opened_from_the_keyboard(
        "web-a2ui-modal-trigger-choices",
        &[
            serde_json::json!({"id": "peek_closer", "component": "Modal",
                               "trigger": "peek_pair", "content": "peek_note"}),
            serde_json::json!({"id": "peek_pair", "component": "Row",
                               "children": ["peek_wick", "peek_pair_label"]}),
            serde_json::json!({"id": "peek_wick", "component": "ChoicePicker",
                               "options": [{"label": "Trim it", "value": "trim"},
                                           {"label": "Replace it", "value": "replace"}],
                               "value": ["replace"]}),
            serde_json::json!({"id": "peek_pair_label", "component": "Text", "text": "Look"}),
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
    );
    const THE_WORDS: &str =
        "[...document.querySelectorAll('aside .a2ui-modal-content .a2ui-modal-trigger *')]\
         .find((words) => words.childElementCount === 0 && words.textContent.trim() === 'Look')";

    page.evaluate("document.activeElement.blur()");
    page.evaluate(&format!("{THE_WORDS}.click()"));
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 2"), GIVING_UP);
    page.press("Escape", false);
    page.until(&format!("{MODALS_AROUND_THE_FOCUS} === 1"), GIVING_UP);
    assert_eq!(page.evaluate("document.activeElement.value"), "replace");
}

/// The Modal's trigger of `a_page_holding_a_modal`.
const THE_MODALS_TRIGGER: &str = "document.querySelector('aside .a2ui-modal-trigger')";

/// A Modal whose trigger is a Text, which holds no control, opens from the
/// keyboard alone on a page that answers its bead. Tab reaches the trigger,
/// Enter on it opens the Modal, and the focus returns to the trigger as the
/// Modal closes.
#[cfg(target_os = "linux")]
#[test]
fn the_keyboard_opens_an_a2ui_modal_whose_trigger_is_not_a_button() {
    let (mut page, _web, _tracker) = a_page_holding_a_modal(
        "web-a2ui-modal-text-trigger",
        "said",
        &[
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
        true,
    );
    let on_the_trigger = format!("document.activeElement === {THE_MODALS_TRIGGER}");

    let mut tabs = 0;
    while page.evaluate(&on_the_trigger) != true {
        page.press("Tab", false);
        tabs += 1;
        assert!(tabs < 100, "Tab never reached the Modal's trigger");
    }
    assert_eq!(
        page.evaluate(&format!(
            "[{THE_MODALS_TRIGGER}.role, {THE_MODALS_TRIGGER}.ariaLabel]"
        )),
        serde_json::json!(["button", "The lamp is lit"]),
        "the trigger says it is a button, named for what it shows"
    );
    page.press("Enter", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);

    page.press("Escape", false);
    page.until(&on_the_trigger, GIVING_UP);
    assert_eq!(
        page.evaluate("!!document.querySelector('aside .a2ui-modal-content')"),
        false,
        "the Modal is still open"
    );
}

/// Space opens such a Modal too, and as it is let go, as it presses a
/// button, so letting it go never lands on the Modal it opened. The press
/// is not also the page's to scroll by.
#[cfg(target_os = "linux")]
#[test]
fn space_opens_an_a2ui_modal_whose_trigger_is_not_a_button() {
    let (mut page, _web, _tracker) = a_page_holding_a_modal(
        "web-a2ui-modal-space",
        "said",
        &[
            serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                               "value": {"@path": "/note"}}),
        ],
        true,
    );
    page.evaluate(&format!(
        "window.clicks = 0; \
         addEventListener('click', () => {{ window.clicks++; }}, true); \
         addEventListener('keydown', (event) => {{ \
           window.asSpaceWentDown = {{ leftToThePage: !event.defaultPrevented, clicks: window.clicks }}; \
         }}); \
         {THE_MODALS_TRIGGER}.focus()"
    ));

    page.press(" ", false);

    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);
    assert_eq!(
        page.evaluate("window.asSpaceWentDown"),
        serde_json::json!({"leftToThePage": false, "clicks": 0})
    );
}

/// A Modal whose trigger holds only a field opens from the keyboard too.
/// The trigger is a stop of its own, as no key in the field opens the
/// Modal, and the field is the next stop.
#[cfg(target_os = "linux")]
#[test]
fn the_keyboard_opens_an_a2ui_modal_whose_trigger_holds_only_a_field() {
    let (mut page, _web, _tracker) = a_page_holding_a_modal(
        "web-a2ui-modal-field-trigger",
        "asked",
        &[
            serde_json::json!({"id": "peek_note", "component": "Text", "text": "Noted"}),
            serde_json::json!({"id": "asked", "component": "TextField", "label": "Wick",
                               "value": {"@path": "/wick"}}),
        ],
        true,
    );

    page.evaluate(&format!("{THE_MODALS_TRIGGER}.focus()"));
    assert_eq!(
        page.evaluate(&format!("document.activeElement === {THE_MODALS_TRIGGER}")),
        true,
        "the trigger takes the focus"
    );
    page.press("Tab", false);
    assert_eq!(
        page.evaluate(&format!(
            "{THE_MODALS_TRIGGER}.contains(document.activeElement) && document.activeElement.localName"
        )),
        "input",
        "the field is the next stop"
    );
    page.press("Shift+Tab", false);
    page.press("Enter", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);
}

/// A Modal whose trigger holds a Button that its check disables opens from
/// the keyboard too, by the trigger. Once the reader's words in the Modal
/// pass the check, the Button is a stop again, and the trigger gives up its
/// own stop.
#[cfg(target_os = "linux")]
#[test]
fn the_keyboard_opens_an_a2ui_modal_whose_trigger_holds_a_button_its_check_disables() {
    let (mut page, _web, _tracker) = a_page_holding_a_modal(
        "web-a2ui-modal-checked-trigger",
        "trim",
        &[
            serde_json::json!({"id": "peek_wick", "component": "TextField", "label": "Wick",
                               "value": {"@path": "/wick"}}),
            serde_json::json!({"id": "trim", "component": "Button", "child": "trim_label",
                               "@checks": [{"condition": {"@call": "required",
                                                          "args": {"value": {"@path": "/wick"}}},
                                            "message": "Say what the wick is"}],
                               "action": {"functionCall": {"@call": "openUrl",
                                                           "args": {"url": "ftp://lamp.invalid/trim"}}}}),
            serde_json::json!({"id": "trim_label", "component": "Text", "text": "Trim the wick"}),
        ],
        true,
    );
    let the_button = format!("{THE_MODALS_TRIGGER}.querySelector('button')");

    page.evaluate(&format!("{THE_MODALS_TRIGGER}.focus()"));
    assert_eq!(
        page.evaluate(&format!(
            "[document.activeElement === {THE_MODALS_TRIGGER}, {the_button}.disabled]"
        )),
        serde_json::json!([true, true]),
        "the trigger takes the focus while its Button is disabled"
    );
    page.press("Enter", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);
    page.press("Tab", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'text'"), GIVING_UP);
    page.type_text("cotton");
    page.press("Escape", false);
    page.until(
        "!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );

    page.until(
        &format!("!{the_button}.disabled && !{THE_MODALS_TRIGGER}.hasAttribute('tabindex')"),
        GIVING_UP,
    );
    page.evaluate(&format!("{the_button}.focus()"));
    page.press("Enter", false);
    page.until(&format!("{FOCUS_IN_THE_MODAL} === 'close'"), GIVING_UP);
}

/// A surface for `A_BEAD_BENEATH` asking how many wicks, with a Text
/// saying the number as `formatNumber` writes it, and a note.
fn a_surface_counting_wicks() -> serde_json::Value {
    serde_json::json!({"version": "1.0", "createSurface": {
        "surfaceId": A_BEAD_BENEATH.0,
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "Column", "children": ["wicks", "counted", "note"]},
            {"id": "wicks", "component": "TextField", "label": "Wicks", "variant": "number",
             "value": {"@path": "/wicks"}},
            {"id": "counted", "component": "Text",
             "text": {"@call": "formatNumber", "args": {"value": {"@path": "/wicks"}}}},
            {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}}
        ],
        "dataModel": {"wicks": 3, "note": ""}
    }})
}

/// What the reader has typed into the wick count's surface, which field has
/// the focus, and what the count's Text says.
const TYPED: &str = r#"(() => {
  const field = (label) => [...document.querySelectorAll("aside .a2ui a2ui-basic-textfield")]
    .find((it) => it.querySelector("label")?.textContent === label)?.querySelector("input");
  return {
    wicks: field("Wicks")?.value ?? null, note: field("Note")?.value ?? null,
    focused: [field("Wicks"), field("Note")].indexOf(document.activeElement),
    counted: document.querySelector("aside .a2ui a2ui-basic-text")?.textContent.trim() ?? null,
  };
})()"#;

/// A value a function cannot work out on the way to another, such as a
/// number field cleared before it is typed again, costs the reader neither
/// the surface nor what they typed. A part that fails for another reason
/// refuses the surface before the reader has typed anything, and once they
/// have, keeps the surface and shows the description whole over it.
#[cfg(target_os = "linux")]
#[test]
fn typing_in_an_a2ui_surface_never_costs_the_reader_the_surface() {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nHow many wicks?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        "web-a2ui-typing",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human(MARKED, &a_surface_counting_wicks()),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let drawn = "!!document.querySelector('aside .a2ui[data-drawn]')";
    page.until(drawn, GIVING_UP);
    let field = |label: &str| {
        format!(
            "[...document.querySelectorAll('aside .a2ui a2ui-basic-textfield')] \
             .find((it) => it.querySelector('label')?.textContent === '{label}').querySelector('input')"
        )
    };

    page.evaluate(&format!("{}.focus()", field("Note")));
    page.type_text("Trim them");
    page.evaluate(&format!(
        "const wicks = {}; wicks.focus(); wicks.value = ''; \
         wicks.dispatchEvent(new Event('input', {{ bubbles: true }}))",
        field("Wicks")
    ));
    assert_eq!(
        page.evaluate(TYPED),
        serde_json::json!({"wicks": "", "note": "Trim them", "focused": 0, "counted": ""})
    );
    page.type_text("5");
    page.until(&format!("{}.value === '5'", field("Wicks")), GIVING_UP);
    assert_eq!(page.evaluate(TYPED)["note"], serde_json::json!("Trim them"));
    assert_eq!(page.evaluate(TYPED)["focused"], serde_json::json!(0));
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": false, "above": true, "drawn": true, "refused": false, "faulted": false,
            "surface": "Wicks Note",
        })
    );

    // A part failing for a reason of its own once the reader has typed keeps
    // what they typed, and shows the description whole over the surface.
    page.evaluate(
        "document.querySelector('aside .a2ui a2ui-surface').surface \
           .dispatchError({ code: 'EXPRESSION_ERROR', message: 'no ink' })",
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-faulted]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": false, "faulted": true,
            "surface": "Wicks Note",
        })
    );
    assert_eq!(
        page.evaluate(TYPED),
        serde_json::json!({"wicks": "5", "note": "Trim them", "focused": 0, "counted": ""})
    );

    // Before the reader has typed anything, it refuses the surface.
    page.reload(GIVING_UP);
    page.until(drawn, GIVING_UP);
    page.evaluate(
        "document.querySelector('aside .a2ui a2ui-surface').surface \
           .dispatchError({ code: 'EXPRESSION_ERROR', message: 'no ink' })",
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": true, "faulted": false,
            "surface": null,
        })
    );
}

/// A change to the stored surface while the reader is filling it in keeps
/// what they typed wherever the new surface binds the same path, and says
/// on the page that the rest was dropped. The focus stays in the field the
/// reader was typing in where the new surface still holds it, and goes to
/// the bead's panel where it does not.
#[cfg(target_os = "linux")]
#[test]
fn a_surface_changing_under_the_reader_keeps_their_focus_and_their_words() {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nHow many wicks?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        "web-a2ui-changing",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human(MARKED, &a_surface_counting_wicks()),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    let field = |label: &str| {
        format!(
            "[...document.querySelectorAll('aside .a2ui a2ui-basic-textfield')] \
             .find((it) => it.querySelector('label')?.textContent === '{label}')?.querySelector('input')"
        )
    };
    page.evaluate(&format!("{}.focus()", field("Wicks")));
    page.evaluate(&format!("{}.select()", field("Wicks")));
    page.type_text("5");
    page.evaluate(&format!("{}.focus()", field("Note")));
    page.type_text("Trim them");
    page.until(
        &format!("{}.value === 'Trim them'", field("Note")),
        GIVING_UP,
    );

    // The new surface still asks for the note, under the same id, and no
    // longer asks how many wicks.
    let mut trimming = a_surface_counting_wicks();
    trimming["createSurface"]["components"] = serde_json::json!([
        {"id": "root", "component": "Column", "children": ["note", "even"]},
        {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}},
        {"id": "even", "component": "Text", "text": "Trim them to an even length"}
    ]);
    trimming["createSurface"]["dataModel"] = serde_json::json!({"note": ""});
    tracker.holds(&surfaced_needing_a_human(MARKED, &trimming));
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('even length') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    let left = format!(
        "({{ note: {note}?.value ?? null, typing: document.activeElement === {note}, \
            dropped: (() => {{ const it = document.querySelector('aside .dropped'); \
              return !!it && getComputedStyle(it).display !== 'none' && it.textContent.trim() !== ''; }})() }})",
        note = field("Note"),
    );
    assert_eq!(
        page.evaluate(&left),
        serde_json::json!({"note": "Trim them", "typing": true, "dropped": true}),
        "the change cost the reader their note or their place, or dropped the count without a word"
    );

    // A surface binding the same path under another id, and spelling it
    // relative to the root, still takes the words, and the panel takes the
    // focus the gone field held.
    let mut remarking = trimming.clone();
    remarking["createSurface"]["components"] = serde_json::json!([
        {"id": "root", "component": "Column", "children": ["remark"]},
        {"id": "remark", "component": "TextField", "label": "Remark", "value": {"@path": "note"}}
    ]);
    tracker.holds(&surfaced_needing_a_human(MARKED, &remarking));
    page.until(
        &format!(
            "!!{} && !!document.querySelector('aside .a2ui[data-drawn]')",
            field("Remark")
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!(
            "[{}.value, document.activeElement === document.querySelector('aside')]",
            field("Remark")
        )),
        serde_json::json!(["Trim them", true]),
        "the words or the focus went with the field that held them"
    );
}

/// A value typed in a List's row carries into a changed surface that draws
/// the same row, under the row's own data path. A surface that still
/// defines the List but no longer reaches it from its root draws no row, so
/// the page says the value was dropped.
#[cfg(target_os = "linux")]
#[test]
fn a_value_typed_in_a_list_row_carries_only_into_a_row_the_changed_surface_draws() {
    a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
        "web-a2ui-rows",
        &serde_json::json!({"@path": "length"}),
        &serde_json::json!([{"length": ""}, {"length": ""}]),
        "/wicks/1/length",
    );
}

/// A row's field bound to `.` writes the row itself, and carries under the
/// row's own path as a field of the row does.
#[cfg(target_os = "linux")]
#[test]
fn a_value_typed_in_a_list_row_bound_to_the_row_itself_carries_into_the_changed_surface() {
    a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
        "web-a2ui-row-itself",
        &serde_json::json!({"@path": "."}),
        &serde_json::json!(["", ""]),
        "/wicks/1",
    );
}

/// Serves a surface whose List draws a field bound by `bound` in each row of
/// `wicks`, types in the second row's field, and changes the surface twice:
/// once drawing the same rows, which keep the value, and once reaching no
/// row from its root, beside a stray field bound to `stray`, which says the
/// value was dropped.
#[cfg(target_os = "linux")]
fn a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
    project: &str,
    bound: &serde_json::Value,
    wicks: &serde_json::Value,
    stray: &str,
) {
    const MARKED: &str =
        "The lamp is dim.\n\n<!-- a2ui -->\nHow long are the wicks?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        project,
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let measuring = |said: &str, reached: serde_json::Value| {
        serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "Column", "children": reached},
                {"id": "said", "component": "Text", "text": said},
                {"id": "wicks", "component": "List", "children": {"componentId": "wick", "path": "/wicks"}},
                {"id": "wick", "component": "TextField", "label": "Length", "value": bound}
            ],
            "dataModel": {"wicks": wicks}
        }})
    };
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human(
            MARKED,
            &measuring("Measure each wick", serde_json::json!(["said", "wicks"])),
        ),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let drawn = "!!document.querySelector('aside .a2ui[data-drawn]')";
    page.until(drawn, GIVING_UP);
    let second_wick = "document.querySelectorAll('aside .a2ui a2ui-basic-textfield input')[1]";
    page.evaluate(&format!("{second_wick}.focus()"));
    page.type_text("Long");
    page.until(&format!("{second_wick}.value === 'Long'"), GIVING_UP);
    let dropped = "(() => { const it = document.querySelector('aside .dropped'); \
                   return !!it && getComputedStyle(it).display !== 'none'; })()";

    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &measuring(
            "Measure each wick again",
            serde_json::json!(["said", "wicks"]),
        ),
    ));
    page.until(
        &format!(
            "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('again') && {drawn}"
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!(
            "({{ length: {second_wick}?.value ?? null, typing: document.activeElement === {second_wick}, \
                dropped: {dropped} }})"
        )),
        serde_json::json!({"length": "Long", "typing": true, "dropped": false}),
        "the row the reader typed in lost their words or their place, or the page said it dropped them"
    );

    // The root reaches neither the List nor a field binding the row's path.
    let mut unreached = measuring("Say nothing of wicks", serde_json::json!(["said"]));
    unreached["createSurface"]["components"]
        .as_array_mut()
        .expect("the components are a list")
        .push(serde_json::json!(
            {"id": "stray", "component": "TextField", "label": "Stray", "value": {"@path": stray}}
        ));
    tracker.holds(&surfaced_needing_a_human(MARKED, &unreached));
    page.until(
        &format!(
            "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('nothing') && {drawn}"
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!("[{second_wick}?.value ?? null, {dropped}]")),
        serde_json::json!([null, true]),
        "a row no longer drawn took the reader's words without a word"
    );
}

/// The focus on one option of a ChoicePicker goes back to that option in a
/// changed surface that still draws the picker, wherever the option now
/// sits, so that the reader's next press chooses what they were on.
#[cfg(target_os = "linux")]
#[test]
fn the_option_a_reader_was_on_keeps_the_focus_when_the_surface_changes() {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nWhich oils?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        "web-a2ui-option",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let choosing = |said: &str, oils: &[&str]| {
        let options: Vec<_> = oils
            .iter()
            .map(|oil| serde_json::json!({"label": oil, "value": oil}))
            .collect();
        serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "Column", "children": ["said", "oils"]},
                {"id": "said", "component": "Text", "text": said},
                {"id": "oils", "component": "ChoicePicker", "variant": "multipleSelection",
                 "options": options, "value": {"@path": "/oils"}}
            ],
            "dataModel": {"oils": []}
        }})
    };
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human(
            MARKED,
            &choosing("Choose the oils", &["whale", "colza", "olive"]),
        ),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let drawn = "!!document.querySelector('aside .a2ui[data-drawn]')";
    page.until(drawn, GIVING_UP);
    page.evaluate("document.querySelector('aside .a2ui input[value=\"colza\"]').focus()");
    page.until("document.activeElement?.value === 'colza'", GIVING_UP);

    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &choosing("Choose the oils again", &["olive", "whale", "colza"]),
    ));
    page.until(
        &format!(
            "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('again') && {drawn}"
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(
            "[document.activeElement?.value ?? null, \
              !!document.querySelector('aside .a2ui')?.contains(document.activeElement)]"
        ),
        serde_json::json!(["colza", true]),
        "the focus left the option the reader was on"
    );
}

/// A value given under a path the changed surface no longer binds has no
/// place in it, even where the same field now binds another path, and the
/// page says so.
#[cfg(target_os = "linux")]
#[test]
fn a_value_carries_only_into_the_path_a_changed_surface_binds() {
    a_value_typed_in_a_field_meets_its_component_changed(
        "web-a2ui-binding",
        &[serde_json::json!(
            {"id": "wick", "component": "TextField", "label": "Length", "value": {"@path": "/new"}}
        )],
        &serde_json::json!({"value": "", "dropped": true, "focus": "field"}),
    );
}

/// A path names an entry of the data model however it is spelt, so a value
/// carries into a changed surface that spells the same entry differently.
#[cfg(target_os = "linux")]
#[test]
fn a_value_carries_into_the_same_entry_however_the_changed_surface_spells_its_path() {
    a_value_typed_in_a_field_meets_its_component_changed(
        "web-a2ui-spelling",
        &[serde_json::json!(
            {"id": "wick", "component": "TextField", "label": "Length", "value": {"@path": "/old/"}}
        )],
        &serde_json::json!({"value": "Long", "dropped": false, "focus": "field"}),
    );
}

/// A component drawn again as another kind of control gives the focus to
/// the bead's panel, not to its new control, so that the reader's next key
/// presses nothing they did not mean to.
#[cfg(target_os = "linux")]
#[test]
fn the_focus_goes_to_the_panel_where_its_component_becomes_another_kind_of_control() {
    a_value_typed_in_a_field_meets_its_component_changed(
        "web-a2ui-kind",
        &[
            serde_json::json!(
                {"id": "wick", "component": "Button", "child": "wick_label",
                 "action": {"event": {"name": "trim"}}}
            ),
            serde_json::json!({"id": "wick_label", "component": "Text", "text": "Trim it"}),
        ],
        &serde_json::json!({"value": null, "dropped": true, "focus": "panel"}),
    );
}

/// Serves a surface asking for a wick's length in a field bound to `/old`,
/// types in it, and changes the surface to draw `wick` in its place, then
/// checks what the page shows against `expected`: the field's value, whether
/// the page says something given was dropped, and whether the focus is on
/// the field, on the bead's panel or elsewhere.
#[cfg(target_os = "linux")]
fn a_value_typed_in_a_field_meets_its_component_changed(
    project: &str,
    wick: &[serde_json::Value],
    expected: &serde_json::Value,
) {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nHow long is the wick?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        project,
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let asking = |said: &str, wick: &[serde_json::Value]| {
        let mut components = vec![
            serde_json::json!({"id": "root", "component": "Column", "children": ["said", "wick"]}),
            serde_json::json!({"id": "said", "component": "Text", "text": said}),
        ];
        components.extend_from_slice(wick);
        serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": components
        }})
    };
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human(
            MARKED,
            &asking(
                "Measure the wick",
                &[serde_json::json!(
                    {"id": "wick", "component": "TextField", "label": "Length", "value": {"@path": "/old"}}
                )],
            ),
        ),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let drawn = "!!document.querySelector('aside .a2ui[data-drawn]')";
    page.until(drawn, GIVING_UP);
    let field = "document.querySelector('aside .a2ui a2ui-basic-textfield input')";
    page.evaluate(&format!("{field}.focus()"));
    page.type_text("Long");
    page.until(&format!("{field}.value === 'Long'"), GIVING_UP);

    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &asking("Measure the wick anew", wick),
    ));
    page.until(
        &format!(
            "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('anew') && {drawn}"
        ),
        GIVING_UP,
    );
    assert_eq!(
        &page.evaluate(&format!(
            "(() => {{ const dropped = document.querySelector('aside .dropped'); \
               const at = document.activeElement; \
               return {{ value: {field}?.value ?? null, \
                 dropped: !!dropped && getComputedStyle(dropped).display !== 'none', \
                 focus: at === {field} ? 'field' : at === document.querySelector('aside') ? 'panel' \
                   : at?.localName ?? null }}; }})()"
        )),
        expected,
        "the reader's words or their place did not follow the changed component as A2UI's renderer draws it"
    );
}

/// A changed surface that kept the reader's words but failed to draw a part
/// of itself still takes what they type, and that carries into the next
/// change as well.
#[cfg(target_os = "linux")]
#[test]
fn what_a_reader_types_in_a_surface_that_failed_in_part_carries_into_the_next_change() {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nHow long is the wick?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        "web-a2ui-faulted",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let asking = |said: &str| {
        serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "Column", "children": ["said", "wick", "note"]},
                {"id": "said", "component": "Text", "text": said},
                {"id": "wick", "component": "TextField", "label": "Length", "value": {"@path": "/wick"}},
                {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}}
            ]
        }})
    };
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human(MARKED, &asking("Measure the wick")),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let drawn = "!!document.querySelector('aside .a2ui[data-drawn]')";
    page.until(drawn, GIVING_UP);
    let field = |label: &str| {
        format!(
            "[...document.querySelectorAll('aside .a2ui a2ui-basic-textfield')] \
             .find((it) => it.querySelector('label')?.textContent === '{label}')?.querySelector('input')"
        )
    };
    page.evaluate(&format!("{}.focus()", field("Length")));
    page.type_text("Long");
    page.until(&format!("{}.value === 'Long'", field("Length")), GIVING_UP);

    page.evaluate(
        "const text = customElements.get('a2ui-basic-text').prototype; \
         window.ink = text.render; text.render = () => { throw new Error('no ink'); }",
    );
    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &asking("Measure the wick anew"),
    ));
    page.until(
        "!!document.querySelector('aside .a2ui[data-faulted]')",
        GIVING_UP,
    );
    page.evaluate(&format!("{}.focus()", field("Note")));
    page.type_text("Trim");
    page.until(&format!("{}.value === 'Trim'", field("Note")), GIVING_UP);

    page.evaluate("customElements.get('a2ui-basic-text').prototype.render = window.ink");
    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &asking("Measure the wick once more"),
    ));
    page.until(
        &format!(
            "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('once more') && {drawn}"
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!(
            "[{}?.value ?? null, {}?.value ?? null]",
            field("Length"),
            field("Note")
        )),
        serde_json::json!(["Long", "Trim"]),
        "what the reader typed in the surface that failed in part did not carry"
    );
}

/// How the element holding the focus is marked: its outline, and its
/// border's colour and its shadow.
#[cfg(target_os = "linux")]
const THE_FOCUS_MARK: &str = r#"(() => {
  const style = getComputedStyle(document.activeElement);
  return {
    outline: `${style.outlineWidth} ${style.outlineStyle} ${style.outlineColor}`,
    outlined: style.outlineStyle !== "none", border: style.borderTopColor, shadow: style.boxShadow,
  };
})()"#;

/// Press Tab until `focused` holds, as a reader moving through the page by
/// keyboard does, and say how what then holds the focus is marked.
#[cfg(target_os = "linux")]
fn tabbed_to(page: &mut browser::Browser, focused: &str) -> serde_json::Value {
    let mut passed = Vec::new();
    for _ in 0..60 {
        page.press("Tab", false);
        if page.evaluate(focused) == serde_json::json!(true) {
            return page.evaluate(THE_FOCUS_MARK);
        }
        passed.push(page.evaluate("document.activeElement.outerHTML.slice(0, 80)"));
    }
    panic!("Tab never reached {focused}, passing {passed:#?}");
}

/// A TextField, a Button, a chip and a tab in a surface each show, when Tab
/// brings the focus to them, the mark the page gives its own field or its
/// own link: the field its accent border and ring, the rest its outline.
#[cfg(target_os = "linux")]
#[test]
fn keyboard_focus_in_an_a2ui_surface_is_marked_as_the_page_marks_its_own() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-focus-mark",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let mut controls = a_surface_saying("Two crews tendered.");
    controls["createSurface"]["components"] = serde_json::json!([
        {"id": "root", "component": "Column", "children": ["note", "go", "crew", "tenders"]},
        {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}},
        {"id": "go", "component": "Button", "child": "go_label",
         "action": {"event": {"name": "resilver"}}},
        {"id": "go_label", "component": "Text", "text": "Re-silver it"},
        {"id": "crew", "component": "ChoicePicker", "label": "Which crew?",
         "variant": "mutuallyExclusive", "displayStyle": "chips",
         "options": [{"label": "Day crew", "value": "day"}, {"label": "Night crew", "value": "night"}],
         "value": {"@path": "/crew"}},
        {"id": "tenders", "component": "Tabs", "tabs": [
            {"title": "Saltmarsh Marine", "child": "saltmarsh"},
            {"title": "Gull Rock Dredging", "child": "gull_rock"}]},
        {"id": "saltmarsh", "component": "Text", "text": "One day on site."},
        {"id": "gull_rock", "component": "Text", "text": "Three days on site."}
    ]);
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human("The lamp is dim.", &controls),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && !!document.querySelector('#write-comment') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    let in_the_surface = |component: &str, matching: &str| {
        format!(
            "!!{}?.contains(document.activeElement) && document.activeElement.matches({})",
            drawing(component, 0),
            serde_json::to_string(matching).expect("a string")
        )
    };

    let the_pages_link = tabbed_to(&mut page, "document.activeElement.matches('aside>.close')");
    let marks = [
        (
            "TextField",
            tabbed_to(&mut page, &in_the_surface("note", "input,textarea")),
        ),
        (
            "Button",
            tabbed_to(&mut page, &in_the_surface("go", "button")),
        ),
        (
            "chip",
            tabbed_to(&mut page, &in_the_surface("crew", ".a2ui-chip")),
        ),
        (
            "tab",
            tabbed_to(&mut page, &in_the_surface("tenders", "[role=tab]")),
        ),
    ];
    page.evaluate("document.querySelector('#write-comment').open = true");
    page.evaluate("document.querySelector('#write-comment textarea').focus()");
    let the_pages_field = page.evaluate(THE_FOCUS_MARK);

    assert_eq!(
        the_pages_link["outlined"],
        serde_json::json!(true),
        "the page's own link is outlined"
    );
    for (control, mark) in marks {
        if control == "TextField" {
            assert_eq!(
                [&mark["border"], &mark["shadow"]],
                [&the_pages_field["border"], &the_pages_field["shadow"]],
                "a {control} is marked as the page's own field is"
            );
            assert_eq!(
                mark["outlined"], the_pages_field["outlined"],
                "a {control}'s outline"
            );
        } else {
            assert_eq!(
                mark["outline"], the_pages_link["outline"],
                "a {control} is marked as the page's own link is"
            );
        }
    }
}

/// In forced colours, which draw no shadow and one colour for every border,
/// a field in a surface that Tab brings the focus to is outlined, as the
/// page's own find field is.
#[cfg(target_os = "linux")]
#[test]
fn keyboard_focus_on_an_a2ui_field_is_outlined_in_forced_colours() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-forced-focus",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let mut booking = a_surface_saying("The dredger is free.");
    booking["createSurface"]["components"] = serde_json::json!([
        {"id": "root", "component": "Column", "children": ["start"]},
        {"id": "start", "component": "DateTimeInput", "label": "Start",
         "enableDate": true, "enableTime": true, "value": {"@path": "/start"}}
    ]);
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human("The lamp is dim.", &booking),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.force_colours();

    let start = tabbed_to(
        &mut page,
        &format!(
            "!!{}?.contains(document.activeElement) && document.activeElement.matches('input')",
            drawing("start", 0)
        ),
    );

    assert_eq!(start["outlined"], serde_json::json!(true), "{start}");
}

/// A TextField, a DateTimeInput, a CheckBox, a Slider and a ChoicePicker's
/// chip whose checks fail are each outlined in the error colour when Tab
/// brings the focus to them, as thick as the page's focus outline, and the
/// field keeps its error border.
#[cfg(target_os = "linux")]
#[test]
fn keyboard_focus_on_an_a2ui_input_failing_its_check_is_outlined_in_its_error_colour() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-focus-invalid",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let mut failing = a_surface_saying("The tug is late.");
    failing["createSurface"]["components"] = serde_json::json!([
        {"id": "root", "component": "Column", "children": ["vessel", "due", "towed", "depth", "crew"]},
        {"id": "vessel", "component": "TextField", "label": "Vessel", "value": {"@path": "/vessel"},
         "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/vessel"}}},
                      "message": "Name the vessel"}]},
        {"id": "due", "component": "DateTimeInput", "label": "Due", "enableDate": true,
         "value": {"@path": "/due"},
         "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/due"}}},
                      "message": "Say when she is due"}]},
        {"id": "towed", "component": "CheckBox", "label": "Towed in", "value": {"@path": "/towed"},
         "@checks": [{"condition": {"@path": "/towed"}, "message": "Say she is towed in"}]},
        {"id": "depth", "component": "Slider", "label": "Dredge to depth", "min": 1, "max": 4,
         "value": {"@path": "/depth"},
         "@checks": [{"condition": {"@path": "/deep_enough"}, "message": "Dredge deeper"}]},
        {"id": "crew", "component": "ChoicePicker", "label": "Which crew?",
         "variant": "mutuallyExclusive", "displayStyle": "chips",
         "options": [{"label": "Day crew", "value": "day"}, {"label": "Night crew", "value": "night"}],
         "value": {"@path": "/crew"},
         "@checks": [{"condition": {"@path": "/crewed"}, "message": "Choose a crew"}]}
    ]);
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human("The lamp is dim.", &failing),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' \
         && document.querySelectorAll('aside .a2ui [aria-invalid=true]').length === 5",
        GIVING_UP,
    );
    let focused_on = |component: &str| {
        format!(
            "!!{}?.contains(document.activeElement) && document.activeElement.matches('input,button')",
            drawing(component, 0)
        )
    };
    let error = page.evaluate(&format!(
        "getComputedStyle({}.querySelector('input')).borderTopColor",
        drawing("vessel", 0)
    ));
    let outlined_in_error =
        serde_json::json!(format!("2px solid {}", error.as_str().expect("a colour")));

    let marks = [
        ("TextField", tabbed_to(&mut page, &focused_on("vessel"))),
        ("DateTimeInput", tabbed_to(&mut page, &focused_on("due"))),
        ("CheckBox", tabbed_to(&mut page, &focused_on("towed"))),
        ("Slider", tabbed_to(&mut page, &focused_on("depth"))),
        ("chip", tabbed_to(&mut page, &focused_on("crew"))),
    ];

    assert_eq!(marks[0].1["border"], error, "the TextField's error border");
    for (control, mark) in marks {
        assert_eq!(mark["outline"], outlined_in_error, "a {control}: {mark}");
    }
}

/// A link written in a surface's Text opens as a link in a description
/// does: in a new tab, telling the site nothing of the page it came from.
#[cfg(target_os = "linux")]
#[test]
fn a_link_in_an_a2ui_text_opens_in_a_new_tab_without_a_referrer() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-text-link",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let linking = a_surface_saying("Check [the tide table](https://example.com/tides) first.");
    let (_web, address, _tracker) = serving(&home, &surfaced("The lamp is dim.", &linking), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.readyState === 'complete' && !!document.querySelector('aside .a2ui a[href]')",
        GIVING_UP,
    );

    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('aside .a2ui a[href]')]\
             .map((link) => [link.textContent, link.target, link.rel])"
        ),
        serde_json::json!([["the tide table", "_blank", "noopener noreferrer"]])
    );
}

/// A surface for `A_BEAD_BENEATH` of one Text saying `said` over a Button.
fn a_surface_saying(said: &str) -> serde_json::Value {
    serde_json::json!({"version": "1.0", "createSurface": {
        "surfaceId": A_BEAD_BENEATH.0,
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "Column", "children": ["said", "go"]},
            {"id": "said", "component": "Text", "text": said},
            {"id": "go", "component": "Button", "child": "go_label",
             "action": {"event": {"name": "resilver"}}},
            {"id": "go_label", "component": "Text", "text": "Re-silver it"}
        ]
    }})
}

/// What the page shows of the bead's description and surface: whether each
/// of its parts is displayed, and what the surface says.
const SHOWN: &str = r#"(() => {
  const shown = (at) => { const it = document.querySelector(at); return !!it && getComputedStyle(it).display !== "none"; };
  return {
    whole: shown("aside .whole"), above: shown("aside .above"), drawn: shown("aside .drawn"),
    refused: shown("aside .refused"), faulted: shown("aside .faulted"),
    surface: document.querySelector("aside .a2ui a2ui-surface")?.textContent.replace(/\s+/g, " ").trim() ?? null,
  };
})()"#;

/// A bead's A2UI surface is drawn on its page by A2UI's own renderer, under
/// the description less the part the surface replaces. A change to the
/// stored surface redraws it in the same element, and a malformed surface,
/// or one the renderer refuses or fails to draw, leaves the description whole
/// under a line saying so.
#[cfg(target_os = "linux")]
#[test]
fn a_beads_a2ui_surface_is_drawn_by_a2uis_renderer_and_redrawn_when_it_changes() {
    const MARKED: &str = "The lamp is dim.\n\n<!-- a2ui -->\nRe-silver it?\n<!-- /a2ui -->";
    let home = a_home_naming_one_project_settled(
        "web-a2ui",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let first = surfaced_needing_a_human(MARKED, &a_surface_saying("The reflector has tarnished"));
    let (_web, address, tracker) = serving(&home, &first, &["--writes"]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('tarnished')",
        GIVING_UP,
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": false, "above": true, "drawn": true, "refused": false, "faulted": false,
            "surface": "The reflector has tarnished Re-silver it",
        })
    );
    assert_eq!(
        page.evaluate("document.querySelector('aside .above').textContent.trim()"),
        serde_json::json!("The lamp is dim.")
    );

    page.evaluate("window.held = document.querySelector('aside .a2ui')");
    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &a_surface_saying("The lamp has been relit"),
    ));
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('relit')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("held === document.querySelector('aside .a2ui')"),
        serde_json::json!(true),
        "the surface is redrawn in the element that held it"
    );
    assert_eq!(
        page.evaluate(SHOWN)["surface"],
        "The lamp has been relit Re-silver it"
    );

    // A layout naming a child the surface does not hold is malformed, and
    // the page says so without asking the renderer to draw it.
    let mut dangling = a_surface_saying("The lamp is out");
    dangling["createSurface"]["components"][0]["children"] =
        serde_json::json!(["said", "go", "gone"]);
    tracker.holds(&surfaced_needing_a_human(MARKED, &dangling));
    page.until("!document.querySelector('aside .a2ui')", GIVING_UP);
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('aside .written>:is(.quiet,.prose)')]\
             .map((it) => it.textContent.trim())"
        ),
        serde_json::json!([
            "the A2UI surface is not drawn: it is not one whole A2UI v1.0 createSurface message",
            "The lamp is dim.Re-silver it?",
        ])
    );

    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &a_surface_saying("The lamp is lit"),
    ));
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('is lit')",
        GIVING_UP,
    );

    // Escape dismisses a Modal the surface has open, and leaves the bead's
    // page where it is.
    // Escape in a field inside the Modal dismisses it too.
    let mut peeking = a_surface_saying("The lamp is lit");
    peeking["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "peek"]);
    for component in [
        serde_json::json!({"id": "peek", "component": "Modal",
                           "trigger": "peek_label", "content": "peek_inside"}),
        serde_json::json!({"id": "peek_label", "component": "Text", "text": "Look closer"}),
        serde_json::json!({"id": "peek_inside", "component": "Column",
                           "children": ["peek_said", "peek_note"]}),
        serde_json::json!({"id": "peek_said", "component": "Text", "text": "The wick is short"}),
        serde_json::json!({"id": "peek_note", "component": "TextField", "label": "Note",
                           "value": {"@path": "/note"}}),
    ] {
        peeking["createSurface"]["components"]
            .as_array_mut()
            .expect("a list")
            .push(component);
    }
    tracker.holds(&surfaced_needing_a_human(MARKED, &peeking));
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('Look closer')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-trigger').click()");
    page.until(
        "!!document.querySelector('aside .a2ui-modal-close')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-close').focus()");
    page.press("Escape", false);
    page.until(
        "!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("!!document.querySelector('aside>a.close')"),
        serde_json::json!(true),
        "the bead's page is still open"
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-trigger').click()");
    page.until(
        "!!document.querySelector('aside .a2ui-modal-content input')",
        GIVING_UP,
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-content input').focus()");
    page.press("Escape", false);
    page.until(
        "!document.querySelector('aside .a2ui-modal-content')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("!!document.querySelector('aside>a.close')"),
        serde_json::json!(true),
        "the bead's page is still open"
    );

    // A part of the surface that fails to draw only once the reader opens
    // it, here the Modal's Text, refuses the surface then. The response then
    // needs words, because the surface's field no longer answers for it.
    let needs_words = "document.querySelector('#write-respond textarea').required";
    assert_eq!(page.evaluate(needs_words), serde_json::json!(false));
    page.evaluate(
        "customElements.get('a2ui-basic-text').prototype.render = () => { throw new Error('no ink'); }",
    );
    page.evaluate("document.querySelector('aside .a2ui-modal-trigger').click()");
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": true, "faulted": false, "surface": null,
        })
    );
    assert_eq!(page.evaluate(needs_words), serde_json::json!(true));
    page.reload(GIVING_UP);
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );

    // A part drawn already that fails to draw again once the reader has
    // typed, here a Text saying what the field holds, keeps the surface and
    // what was typed, and shows the description whole over it.
    let mut echoing = a_surface_saying("The lamp is lit");
    echoing["createSurface"]["components"][0]["children"] =
        serde_json::json!(["said", "echo_note", "echo"]);
    for component in [
        serde_json::json!({"id": "echo_note", "component": "TextField", "label": "Note",
                           "value": {"@path": "/note"}}),
        serde_json::json!({"id": "echo", "component": "Text", "text": {"@path": "/note"}}),
    ] {
        echoing["createSurface"]["components"]
            .as_array_mut()
            .expect("a list")
            .push(component);
    }
    echoing["createSurface"]["dataModel"] = serde_json::json!({"note": "Trim it"});
    tracker.holds(&surfaced_needing_a_human(MARKED, &echoing));
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('Trim it') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.evaluate(
        "customElements.get('a2ui-basic-text').prototype.render = () => { throw new Error('no ink'); }",
    );
    page.evaluate(
        "const field = document.querySelector('aside .a2ui input'); \
         field.value = 'Trim it twice'; \
         field.dispatchEvent(new Event('input', { bubbles: true }))",
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-faulted]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("document.querySelector('aside .a2ui input').value"),
        serde_json::json!("Trim it twice")
    );
    let mut shown = page.evaluate(SHOWN);
    shown["surface"] = serde_json::Value::Null;
    assert_eq!(
        shown,
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": false, "faulted": true,
            "surface": null,
        })
    );
    page.reload(GIVING_UP);
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]:not([data-faulted])')",
        GIVING_UP,
    );

    // A Button whose action the renderer cannot work out fails only the
    // press, here a link to an address a browser is not let open, and the
    // surface stays drawn.
    let mut linking = a_surface_saying("The lamp is lit");
    linking["createSurface"]["components"][2]["action"] = serde_json::json!(
        {"functionCall": {"@call": "openUrl", "args": {"url": "ftp://lamp.invalid/wick"}}}
    );
    tracker.holds(&surfaced_needing_a_human(MARKED, &linking));
    page.until(
        "document.querySelector('aside .a2ui').dataset.stored.includes('openUrl') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.evaluate(
        "window.reported = []; \
         document.querySelector('aside .a2ui a2ui-surface').surface.onError \
           .subscribe((error) => reported.push(error.code))",
    );
    page.evaluate("document.querySelector('aside .a2ui button').focus()");
    page.press("Enter", false);
    page.until(
        "reported.includes('EXPRESSION_ERROR') \
         || !!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": false, "above": true, "drawn": true, "refused": false, "faulted": false,
            "surface": "The lamp is lit Re-silver it",
        })
    );

    // A part a Button's press reveals that the renderer reports it could not
    // work out still refuses the surface, here a Text in a Modal the Button
    // opens. The Button's own link fails, so the press answers nothing.
    let mut opening = linking.clone();
    opening["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "peek"]);
    for component in [
        serde_json::json!({"id": "peek", "component": "Modal",
                           "trigger": "go", "content": "peek_said"}),
        serde_json::json!({"id": "peek_said", "component": "Text", "text": "The wick is short"}),
    ] {
        opening["createSurface"]["components"]
            .as_array_mut()
            .expect("a list")
            .push(component);
    }
    tracker.holds(&surfaced_needing_a_human(MARKED, &opening));
    page.until(
        "document.querySelector('aside .a2ui').dataset.stored.includes('peek_said') \
         && !!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.evaluate(
        "const shown = document.querySelector('aside .a2ui a2ui-surface'); \
         const text = customElements.get('a2ui-basic-text').prototype; \
         const render = text.render; \
         text.render = function () { \
           if (this.closest('.a2ui-modal-content')) \
             shown.surface.dispatchError({ code: 'EXPRESSION_ERROR', message: 'no words' }); \
           return render.call(this); \
         }",
    );
    page.evaluate("document.querySelector('aside .a2ui button').focus()");
    page.press("Enter", false);
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    page.reload(GIVING_UP);
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );

    // So does a part whose words the renderer cannot work out, here a
    // number asked for to more places than a browser formats.
    let mut counting = a_surface_saying("unused");
    counting["createSurface"]["components"][1]["text"] = serde_json::json!(
        {"@call": "formatNumber", "args": {"value": 3, "decimals": {"@path": "/places"}}}
    );
    counting["createSurface"]["dataModel"] = serde_json::json!({"places": 500});
    tracker.holds(&surfaced_needing_a_human(MARKED, &counting));
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": true, "faulted": false, "surface": null,
        })
    );

    // bdi reads only what the convention asks of a surface. A2UI's renderer
    // also holds a Text to its schema, which wants text, not a number.
    let mut numbered = a_surface_saying("unused");
    numbered["createSurface"]["components"][1]["text"] = 7.into();
    tracker.holds(&surfaced_needing_a_human(MARKED, &numbered));
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": true, "faulted": false, "surface": null,
        })
    );
    assert_eq!(
        page.evaluate("document.querySelector('aside .whole').textContent.trim()"),
        serde_json::json!("The lamp is dim.Re-silver it?")
    );

    // A surface the renderer takes and then fails to draw, down to a Text
    // inside it, is refused too.
    page.evaluate(
        "customElements.get('a2ui-basic-text').prototype.render = () => { throw new Error('no ink'); }",
    );
    tracker.holds(&surfaced_needing_a_human(
        MARKED,
        &a_surface_saying("The lamp is dark"),
    ));
    page.until(
        "document.querySelector('aside .a2ui').dataset.stored.includes('is dark') \
         && !document.querySelector('aside .a2ui a2ui-surface')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(SHOWN),
        serde_json::json!({
            "whole": true, "above": false, "drawn": false, "refused": true, "faulted": false, "surface": null,
        })
    );
}

/// Where A2UI's renderer refuses a bead's surface, the line over the
/// description quotes what the renderer said, cut short as a name a
/// surface wrote is cut, and keeps saying it when the page is redrawn
/// around it. A surface the renderer takes and then fails to draw is
/// refused in the words of the failure.
///
/// The page refuses every surface the bead window refuses before the
/// renderer sees it, so here the page hands the renderer an Icon name the
/// catalog does not list in place of the one the stored surface names.
#[cfg(target_os = "linux")]
#[test]
fn a_surface_a2uis_renderer_refuses_is_refused_in_the_renderers_words() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-refused",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let mut lamp = a_surface_saying("The lamp is lit");
    lamp["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "go", "lamp"]);
    lamp["createSurface"]["components"]
        .as_array_mut()
        .expect("a list")
        .push(serde_json::json!({"id": "lamp", "component": "Icon", "name": "home"}));
    let (_web, address, tracker) = serving(
        &home,
        &surfaced("The lamp is dim.", &a_surface_saying("The lamp is lit")),
        &[],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    page.evaluate(
        r#"(() => {
          const parse = JSON.parse;
          JSON.parse = (text, ...rest) =>
            parse(text.replace('"name":"home"', '"name":"lantern"'), ...rest);
        })()"#,
    );
    tracker.holds(&surfaced("The lamp is dim.", &lamp));
    page.until(
        "!!document.querySelector('aside .a2ui[data-refused]')",
        GIVING_UP,
    );
    let line = |page: &mut browser::Browser| {
        page.evaluate("document.querySelector('aside .refused').textContent")
            .as_str()
            .expect("the line")
            .to_string()
    };
    let refused = line(&mut page);
    let said = refused
        .strip_prefix("the A2UI surface is not drawn: A2UI's renderer refused it, saying “")
        .and_then(|rest| rest.strip_suffix('”'))
        .unwrap_or_else(|| panic!("the line quotes the renderer: {refused}"));
    assert!(
        said.contains("'Icon'") && said.contains("name"),
        "the line names the component and the property: {refused}"
    );
    assert_eq!(said.chars().count(), 64, "{refused}");
    assert!(said.ends_with('…'), "{refused}");
    assert_eq!(page.evaluate(SHOWN)["refused"], true);

    tracker.holds(&surfaced("The lamp is out.", &lamp));
    page.until(
        "document.querySelector('aside .prose').textContent.includes('is out')",
        GIVING_UP,
    );
    assert_eq!(
        line(&mut page),
        refused,
        "a redraw keeps the renderer's words"
    );

    tracker.holds(&surfaced(
        "The lamp is out.",
        &a_surface_saying("The lamp is lit"),
    ));
    page.until(
        "!!document.querySelector('aside .a2ui[data-drawn]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate("document.getElementById('a2ui-said').textContent"),
        "",
        "a surface drawn leaves the renderer's words behind"
    );

    page.evaluate(
        "customElements.get('a2ui-basic-text').prototype.render = () => { throw new Error('no ink'); }",
    );
    tracker.holds(&surfaced(
        "The lamp is out.",
        &a_surface_saying("The lamp is dark"),
    ));
    page.until(
        "document.querySelector('aside .a2ui').dataset.stored.includes('is dark') \
         && !document.querySelector('aside .a2ui a2ui-surface')",
        GIVING_UP,
    );
    assert_eq!(
        line(&mut page),
        "the A2UI surface is not drawn: A2UI's renderer refused it, saying “no ink”"
    );
}

/// Markdown drawing a paragraph, a code span, a heading, a code block, a
/// table and a quote of two paragraphs.
#[cfg(target_os = "linux")]
const KEEPERS_NOTES: &str = "The lamp needs **oil** and a `wick`.\n\n# Trimming\n\n\
    ```\ntrim --wick 3mm\n```\n\n| lamp | burns |\n|---|---|\n| brass | bright |\n\n\
    > Mind the flame.\n>\n> Keep it low.";

/// How the page draws each kind of block in the first piece of markdown
/// under each of `description` and `surface`, by the computed styles that
/// set its type and the rules, grounds and gaps around it.
#[cfg(target_os = "linux")]
const MARKDOWN_STYLED: &str = r#"((description, surface) => {
  const type = ["fontFamily", "fontSize", "fontWeight", "lineHeight", "color"];
  const block = [...type, "marginTop", "marginBottom"];
  const kinds = {
    paragraph: ["p", block],
    "code span": [":not(pre)>code", [...type, "backgroundColor", "paddingLeft", "borderTopWidth",
      "borderTopStyle", "borderTopColor", "borderTopLeftRadius"]],
    heading: [":is(h1,h2,h3,h4,h5,h6)", block],
    "code block": ["pre", [...block, "whiteSpace", "backgroundColor", "paddingTop", "paddingLeft",
      "borderTopWidth", "borderTopStyle", "borderTopColor", "borderTopLeftRadius"]],
    table: ["table", [...block, "borderCollapse"]],
    "table cell": ["td", ["paddingTop", "paddingRight", "paddingLeft", "textAlign",
      "borderBottomWidth", "borderBottomStyle", "borderBottomColor"]],
    quote: ["blockquote", [...block, "marginLeft", "paddingLeft",
      "borderLeftWidth", "borderLeftStyle", "borderLeftColor"]],
    "quoted paragraph": ["blockquote p", block],
  };
  const styled = (under) => Object.fromEntries(Object.entries(kinds).map(([kind, [at, properties]]) => {
    const it = document.querySelector(`${under} ${at}`);
    if (!it) return [kind, null];
    const style = getComputedStyle(it);
    return [kind, Object.fromEntries(properties.map((property) => [property, style[property]]))];
  }));
  return { description: styled(description), surface: styled(surface) };
})"#;

/// A bead's A2UI surface reads in the page's own type: a Text's markdown is
/// styled as the same markdown is in the bead's description, and the
/// surface's Button and input are set in the description's face and size.
#[cfg(target_os = "linux")]
#[test]
fn a_beads_a2ui_surface_reads_in_the_pages_own_type() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-type",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let mut noted = a_surface_saying(KEEPERS_NOTES);
    noted["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "go", "note"]);
    noted["createSurface"]["components"][2]["variant"] = serde_json::json!("primary");
    noted["createSurface"]["components"][3]["text"] = serde_json::json!("Re-silver the `wick`");
    noted["createSurface"]["components"]
        .as_array_mut()
        .expect("a list")
        .push(
            serde_json::json!({"id": "note", "component": "TextField", "label": "Note",
                                 "value": {"@path": "/note"}}),
        );
    let (_web, address, _tracker) = serving(&home, &surfaced(KEEPERS_NOTES, &noted), &[]);
    let opened = |width| {
        let mut page = browser::Browser::open(
            &home,
            &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
            width,
            900,
        );
        page.until(
            "!!document.querySelector('aside .a2ui[data-drawn]')",
            GIVING_UP,
        );
        page
    };

    let mut wide = opened(1400);
    assert_markdown_styled_alike(&mut wide);
    let faces = wide.evaluate(FACES);
    for control in ["button", "label", "input"] {
        assert_eq!(faces[control], faces["paragraph"], "the {control}'s face");
    }
    // The two browsers would share a profile.
    drop(wide);

    // A phone sets the description a size up, and a field at the size iOS
    // takes without zooming the page into it.
    let mut phone = opened(390);
    assert_markdown_styled_alike(&mut phone);
    let faces = phone.evaluate(FACES);
    for control in ["button", "label"] {
        assert_eq!(faces[control], faces["paragraph"], "the {control}'s face");
    }
    assert_eq!(
        faces["input"],
        serde_json::json!({"fontFamily": faces["paragraph"]["fontFamily"], "fontSize": "16px"}),
    );
}

/// Asserts a Text's markdown in the bead's A2UI surface is styled as the
/// same markdown is in the bead's description, and that a code span on the
/// surface's primary Button is drawn as the description draws one.
#[cfg(target_os = "linux")]
fn assert_markdown_styled_alike(page: &mut browser::Browser) {
    let styled = page.evaluate(&format!(
        "{MARKDOWN_STYLED}('aside .written > .prose', 'aside .a2ui .a2ui-text')"
    ));
    for (kind, block) in styled["description"].as_object().expect("the kinds") {
        assert!(block.is_object(), "the description draws no {kind}");
    }
    assert_eq!(styled["surface"], styled["description"]);

    let on_the_button = page.evaluate(&format!(
        "{MARKDOWN_STYLED}('aside .written > .prose', 'aside .a2ui button.a2ui-button-primary')"
    ));
    assert_eq!(
        on_the_button["surface"]["code span"], on_the_button["description"]["code span"],
        "a code span on a primary Button",
    );
}

/// The face and size of the description's first paragraph, and of the
/// surface's first Button, its label and its first input.
#[cfg(target_os = "linux")]
const FACES: &str = r#"(() => {
  const face = (at) => {
    const style = getComputedStyle(document.querySelector(at));
    return { fontFamily: style.fontFamily, fontSize: style.fontSize };
  };
  return {
    paragraph: face("aside .written > .prose p"),
    button: face("aside .a2ui button"),
    label: face("aside .a2ui button .a2ui-text > *"),
    input: face("aside .a2ui input"),
  };
})()"#;

/// What the surface's Slider says its value is, and each of its elements
/// that reaches past a side of the surface's container, by how far.
#[cfg(target_os = "linux")]
const SLIDER_PLACED: &str = r#"(() => {
  const container = document.querySelector("aside .a2ui").getBoundingClientRect();
  const slider = document.querySelector("aside .a2ui a2ui-slider");
  const outside = [slider, ...slider.querySelectorAll("*")].flatMap((it) => {
    const at = it.getBoundingClientRect();
    const past = { left: container.left - at.left, right: at.right - container.right };
    return Object.entries(past).filter(([, by]) => by > 0.5)
      .map(([side, by]) => `${it.tagName.toLowerCase()}.${it.className} ${side} by ${by}px`);
  });
  return { value: slider.querySelector(".a2ui-slider-value").textContent.trim(), outside };
})()"#;

/// A Slider on a bead's page stays inside the surface's container, its
/// value readable, on a wide page and on a phone.
#[cfg(target_os = "linux")]
#[test]
fn a_beads_a2ui_slider_stays_inside_the_surface() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-slider",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let mut trimmed = a_surface_saying("Trim the wick");
    trimmed["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "wick"]);
    trimmed["createSurface"]["components"]
        .as_array_mut()
        .expect("a list")
        .push(
            serde_json::json!({"id": "wick", "component": "Slider", "label": "Wick",
                                 "min": 0, "max": 100, "value": 40}),
        );
    let (_web, address, _tracker) = serving(&home, &surfaced("Trim the wick", &trimmed), &[]);

    for width in [1400, 390] {
        let mut page = browser::Browser::open(
            &home,
            &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
            width,
            900,
        );
        page.until(
            "!!document.querySelector('aside .a2ui[data-drawn] a2ui-slider input')",
            GIVING_UP,
        );
        assert_eq!(
            page.evaluate(SLIDER_PLACED),
            serde_json::json!({"value": "40", "outside": []}),
            "at {width}px wide"
        );
    }
}

/// Every shared fixture a viewer draws, the page draws with A2UI's
/// renderer, showing what each of its Texts says.
#[cfg(target_os = "linux")]
#[test]
fn every_fixture_a_viewer_draws_shows_its_texts_on_the_page() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let read = |name: &str| {
        std::fs::read_to_string(fixtures.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let mut drawn: Vec<(String, serde_json::Value, Vec<String>)> = Vec::new();
    for entry in std::fs::read_dir(&fixtures).expect("the fixtures are there") {
        let name = entry
            .expect("an entry")
            .file_name()
            .into_string()
            .expect("a name");
        let Some(fixture) = name.strip_suffix(".expect.json") else {
            continue;
        };
        let expect: serde_json::Value =
            serde_json::from_str(&read(&name)).expect("an expectation is JSON");
        if expect["draws"] != true {
            continue;
        }
        let mut surface: serde_json::Value =
            serde_json::from_str(&read(&format!("{fixture}.surface.json"))).expect("JSON");
        surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
        let texts = expect["texts"]
            .as_array()
            .map(|texts| {
                texts
                    .iter()
                    .map(|text| text["text"].as_str().expect("says its text").to_string())
                    .collect()
            })
            .unwrap_or_default();
        drawn.push((fixture.to_string(), surface, texts));
    }
    drawn.sort_by(|one, other| one.0.cmp(&other.0));
    assert!(!drawn.is_empty());

    let home = a_home_naming_one_project_settled(
        "web-a2ui-fixtures",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let (_web, address, tracker) = serving(&home, &surfaced("Described.", &drawn[0].1), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    for (fixture, surface, texts) in &drawn {
        tracker.holds(&surfaced("Described.", surface));
        let stored = serde_json::to_string(&surface.to_string()).expect("a string");
        page.until(
            &format!(
                "document.querySelector('aside .a2ui')?.dataset.stored === {stored} \
                 && !!document.querySelector('aside .a2ui a2ui-surface')"
            ),
            GIVING_UP,
        );
        // A Text is markdown, which the page shows as formatted text.
        let words = |text: &str| -> String {
            text.lines()
                .map(|line| {
                    line.trim_start()
                        .trim_start_matches("- ")
                        .trim_start_matches("# ")
                })
                .collect::<String>()
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '*')
                .collect()
        };
        for text in texts {
            let wanted = serde_json::to_string(&words(text)).expect("a string");
            page.until(
                &format!(
                    "document.querySelector('aside .a2ui a2ui-surface').textContent.replace(/\\s+/g, '').includes({wanted})"
                ),
                GIVING_UP,
            );
        }
        assert_eq!(
            page.evaluate("!!document.querySelector('aside .a2ui[data-refused]')"),
            serde_json::json!(false),
            "{fixture} is refused"
        );
    }
}

/// The example surface that section 1 of `docs/a2ui-surfaces.md` gives, which
/// has to change with it. The convention is not in the source this test is
/// built from, so the test cannot read it there.
const THE_CONVENTIONS_EXAMPLE: &str = r##"{
  "version": "1.0",
  "createSurface": {
    "surfaceId": "ark-7d2",
    "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
    "components": [
      {"id": "root", "component": "Column", "children": ["intro", "tenders", "pick", "award"]},
      {"id": "intro", "component": "Text", "text": "**Three tenders came back.** The cheapest leaves out the silt survey."},
      {"id": "tenders", "component": "List", "children": {"componentId": "row", "path": "/tenders"}},
      {"id": "row", "component": "Row", "children": ["name", "price"]},
      {"id": "name", "component": "Text", "text": {"@path": "name"}},
      {"id": "price", "component": "Text", "text": {"@call": "formatCurrency", "args": {"value": {"@path": "price"}, "currency": "GBP"}}},
      {"id": "pick", "component": "ChoicePicker", "label": "Which one?", "options": [{"label": "Gull Rock Dredging", "value": "gullrock"}], "value": {"@path": "/input/choice"}},
      {"id": "award", "component": "Button", "child": "award_label", "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/input/choice"}}}, "message": "Pick a tender first"}], "action": {"event": {"name": "award", "userMessage": "Award the tender I picked", "context": {"choice": {"@path": "/input/choice"}}}}},
      {"id": "award_label", "component": "Text", "text": "Award it"}
    ],
    "dataModel": {"tenders": [{"name": "Gull Rock Dredging", "price": 4200}]}
  }
}"##;

/// The convention's example surface draws on the page, though its Button's
/// check reads a choice the data model leaves out.
#[cfg(target_os = "linux")]
#[test]
fn the_conventions_example_surface_draws_on_the_page() {
    let mut surface: serde_json::Value =
        serde_json::from_str(THE_CONVENTIONS_EXAMPLE).expect("JSON");
    surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
    let home = a_home_naming_one_project_settled(
        "web-a2ui-convention-example",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let (_web, address, _tracker) = serving(&home, &surfaced("Described.", &surface), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );

    page.until(
        "!!document.querySelector('aside .a2ui:is([data-drawn],[data-refused])')",
        GIVING_UP,
    );

    assert_eq!(
        page.evaluate("!!document.querySelector('aside .a2ui[data-refused]')"),
        false,
        "the page says {}",
        page.evaluate("document.querySelector('aside .a2ui').textContent")
    );
    page.until(
        "document.querySelector('aside .a2ui a2ui-surface')?.textContent.includes('Gull Rock Dredging')",
        GIVING_UP,
    );
}

/// A check that reads a path the data model leaves out works out as the
/// bead window works it out. `required` on the unset path fails, and the
/// unset path read as a truth is false, without failing an `or` whose other
/// value holds. So a Button checked by either `or` takes a press, and one
/// checked by the `required` alone does not.
#[cfg(target_os = "linux")]
#[test]
fn a_check_on_an_unset_path_works_out_on_the_page_as_in_the_window() {
    let engine = serde_json::json!({"@call": "required", "args": {"value": {"@path": "/engine"}}});
    let surface = serde_json::json!({"version": "1.0", "createSurface": {
        "surfaceId": A_BEAD_BENEATH.0,
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "Column", "children": ["either", "towed", "neither", "only"]},
            {"id": "neither", "component": "Button", "child": "neither_label",
             "@checks": [{"condition": {"@call": "or", "args": {"values": [{"@path": "/engine"}, {"@path": "/moored"}]}},
                          "message": "Say she is under way or moored"}],
             "action": {"event": {"name": "neither"}}},
            {"id": "neither_label", "component": "Text", "text": "Neither"},
            {"id": "towed", "component": "Button", "child": "towed_label",
             "@checks": [{"condition": {"@call": "or", "args": {"values": [{"@path": "/engine"}, {"@path": "/towed"}]}},
                          "message": "Say she is under way or towed in"}],
             "action": {"event": {"name": "towed"}}},
            {"id": "towed_label", "component": "Text", "text": "Towed"},
            {"id": "either", "component": "Button", "child": "either_label",
             "@checks": [{"condition": {"@call": "or", "args": {"values": [{"@path": "/towed"}, engine]}},
                          "message": "Give the engine, or say she is towed in"}],
             "action": {"event": {"name": "either"}}},
            {"id": "either_label", "component": "Text", "text": "Either"},
            {"id": "only", "component": "Button", "child": "only_label",
             "@checks": [{"condition": engine, "message": "Give the engine"}],
             "action": {"event": {"name": "only"}}},
            {"id": "only_label", "component": "Text", "text": "Only"}
        ],
        "dataModel": {"towed": true, "moored": false}
    }});
    let home = a_home_naming_one_project_settled(
        "web-a2ui-unset-check",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human("Described.", &surface),
        &["--writes"],
    );
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );

    page.until(
        "!!document.querySelector('aside .a2ui:is([data-drawn],[data-refused])')",
        GIVING_UP,
    );

    assert_eq!(
        page.evaluate("!!document.querySelector('aside .a2ui[data-refused]')"),
        false,
        "the page says {}",
        page.evaluate("document.querySelector('aside .a2ui').textContent")
    );
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('aside .a2ui a2ui-basic-button button')]\
             .map((button) => [button.textContent.trim(), button.disabled])"
        ),
        serde_json::json!([
            ["Either", false],
            ["Towed", false],
            ["Neither", true],
            ["Only", true]
        ])
    );
}

/// For each Divider on the surface, its axis, its length along that axis
/// as drawn, and the length of the shorter Card beside it along the same
/// axis.
#[cfg(target_os = "linux")]
const RULES_BETWEEN: &str = r#"(() => [...document.querySelectorAll("aside .a2ui a2ui-divider")].map((divider) => {
  const vertical = !!divider.querySelector(".a2ui-divider-vertical");
  const along = vertical ? "height" : "width";
  const cards = [...divider.parentElement.querySelectorAll(":scope > a2ui-card")]
    .map((card) => card.getBoundingClientRect()[along]);
  return {
    axis: vertical ? "vertical" : "horizontal",
    length: divider.querySelector("hr").getBoundingClientRect()[along],
    shorter: Math.min(...cards),
  };
}))()"#;

/// A Divider between two Cards draws a rule at least as long as the shorter
/// Card, vertical in a Row and horizontal in a Column, where each centres
/// its children.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_divider_shows_between_children_a_row_or_column_centres() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-divider",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let mut divided = a_surface_saying("Two lamps");
    divided["createSurface"]["components"][0]["children"] =
        serde_json::json!(["said", "side_by_side", "stacked"]);
    let card = |id: &str, text: &str| {
        [
            serde_json::json!({"id": id, "component": "Card", "child": format!("{id}_said")}),
            serde_json::json!({"id": format!("{id}_said"), "component": "Text", "text": text}),
        ]
    };
    let components = divided["createSurface"]["components"]
        .as_array_mut()
        .expect("a list");
    components.extend([
        serde_json::json!({"id": "side_by_side", "component": "Row", "align": "center",
                           "children": ["brass", "upright", "tin"]}),
        serde_json::json!({"id": "upright", "component": "Divider", "axis": "vertical"}),
        serde_json::json!({"id": "stacked", "component": "Column", "align": "center",
                           "children": ["copper", "across", "pewter"]}),
        serde_json::json!({"id": "across", "component": "Divider", "axis": "horizontal"}),
    ]);
    components.extend(card("brass", "Brass"));
    components.extend(card("tin", "Tin\n\nDented, but it burns."));
    components.extend(card("copper", "Copper"));
    components.extend(card("pewter", "Pewter, polished on Sundays"));
    let (_web, address, _tracker) = serving(&home, &surfaced("Two lamps", &divided), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1400,
        900,
    );
    page.until(
        "document.querySelectorAll('aside .a2ui[data-drawn] a2ui-divider hr').length === 2",
        GIVING_UP,
    );

    let rules = page.evaluate(RULES_BETWEEN);
    for rule in rules.as_array().expect("the rules") {
        let length = |of: &str| rule[of].as_f64().expect("a length");
        assert!(
            length("length") >= length("shorter"),
            "the {} rule is shorter than the shorter Card beside it: {rule}",
            rule["axis"]
        );
    }
    assert_eq!(rules.as_array().map(Vec::len), Some(2), "{rules}");
}

/// A horizontal Divider with a weight in a Row that centres its children
/// draws its rule across the middle of the Row, as the Row aligns it.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_divider_across_a_row_keeps_to_the_rows_alignment() {
    let home = a_home_naming_one_project_settled(
        "web-a2ui-divider-across",
        "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let mut divided = a_surface_saying("Two lamps");
    divided["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "shelf"]);
    let components = divided["createSurface"]["components"]
        .as_array_mut()
        .expect("a list");
    components.extend([
        serde_json::json!({"id": "shelf", "component": "Row", "align": "center",
                           "children": ["brass", "level", "tin"]}),
        serde_json::json!({"id": "level", "component": "Divider", "axis": "horizontal",
                           "weight": 1}),
        serde_json::json!({"id": "brass", "component": "Card", "child": "brass_said"}),
        serde_json::json!({"id": "brass_said", "component": "Text",
                           "text": "Brass\n\nPolished.\n\nHung by the door.\n\nLit at dusk."}),
        serde_json::json!({"id": "tin", "component": "Card", "child": "tin_said"}),
        serde_json::json!({"id": "tin_said", "component": "Text", "text": "Tin"}),
    ]);
    let (_web, address, _tracker) = serving(&home, &surfaced("Two lamps", &divided), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1400,
        900,
    );
    page.until(
        "document.querySelectorAll('aside .a2ui[data-drawn] a2ui-divider hr').length === 1",
        GIVING_UP,
    );

    let off_centre = page.evaluate(
        r#"(() => {
  const middle = (box) => box.top + box.height / 2;
  const rule = document.querySelector("aside .a2ui a2ui-divider hr");
  const row = rule.closest("a2ui-divider").parentElement;
  return Math.abs(middle(rule.getBoundingClientRect()) - middle(row.getBoundingClientRect()));
})()"#,
    );
    assert!(
        off_centre.as_f64().expect("a distance") <= 2.0,
        "the rule sits {off_centre} px from the middle of its Row"
    );
}

/// `surfaced`, with the bead beneath labelled `human`, so a writable page
/// offers it a response.
fn surfaced_needing_a_human(description: &str, surface: &serde_json::Value) -> String {
    let mut beads: serde_json::Value =
        serde_json::from_str(&surfaced(description, surface)).expect("the beads are JSON");
    let bead = beads
        .as_array_mut()
        .and_then(|beads| beads.iter_mut().find(|bead| bead["id"] == A_BEAD_BENEATH.0))
        .expect("the beads hold the bead");
    bead["labels"] = serde_json::json!(["human"]);
    beads.to_string()
}

/// The `item`th element drawing the surface's component `component`, in
/// the order the page draws them.
fn drawing(component: &str, item: u64) -> String {
    format!(
        "[...document.querySelectorAll('aside .a2ui a2ui-surface *')]\
         .filter((drawn) => drawn.node?.componentId === {})[{item}]",
        serde_json::to_string(component).expect("a string")
    )
}

/// Click the middle of `element`, once the page has scrolled it into view.
fn click_on(page: &mut browser::Browser, element: &str) {
    let at = page.evaluate(&format!(
        "(() => {{ const at = {element}; at.scrollIntoView({{ block: 'center' }}); \
         const box = at.getBoundingClientRect(); \
         return [box.x + box.width / 2, box.y + box.height / 2]; }})()"
    ));
    page.click(
        at[0].as_f64().expect("a position"),
        at[1].as_f64().expect("a position"),
    );
}

/// The answers to bd's `human` commands the tracker was asked for, each
/// past the actor and the command's name, in the order they were asked. A
/// response runs over more than one line, so each runs to the next call.
fn answers_asked(tracker: &ShimmedTracker) -> Vec<String> {
    let acted = tracker.acted_calls().join("\n");
    acted
        .split("carter human ")
        .skip(1)
        .map(|call| {
            call.split_once(&format!(" -- {}", A_BEAD_BENEATH.0))
                .map(|(asked, reason)| {
                    let reason = reason.lines().next().unwrap_or_default();
                    format!("{asked}{reason}")
                })
                .unwrap_or_else(|| panic!("the call names the bead: {call}"))
        })
        .collect()
}

/// The next answer the tracker is asked for once `before` have been, which
/// `what` asks for.
fn the_answer_after(tracker: &ShimmedTracker, before: usize, what: &str) -> String {
    let giving_up = Instant::now() + GIVING_UP;
    while answers_asked(tracker).len() == before {
        assert!(Instant::now() < giving_up, "{what} asked bd for nothing");
        std::thread::sleep(Duration::from_millis(50));
    }
    answers_asked(tracker)
        .pop()
        .expect("an answer was asked for")
}

/// The last dismissal the tracker was asked for gives `reason` and no more,
/// every line of it. bdi may have read the tracker again since, and each such
/// read asks for `--json`, which no line of a reason does.
fn assert_dismissed_giving(tracker: &ShimmedTracker, reason: &str, what: &str) {
    let called = tracker.acted_calls().join("\n");
    let dismissing = format!("carter human dismiss -- {}", A_BEAD_BENEATH.0);
    let given = called
        .rsplit_once(&dismissing)
        .map(|(_, given)| given)
        .unwrap_or_else(|| panic!("{what} dismissed nothing: {called}"));
    let given: Vec<&str> = given
        .lines()
        .take_while(|line| !line.contains(" --json"))
        .collect();
    assert_eq!(given.join("\n").trim(), reason, "{what}");
}

/// `asked`, an answer the tracker was asked for, is the respond write with
/// the Button's answer `wanted`: every line before the last as text, and the
/// last line's action message by value, but for the time the browser's clock
/// gave it and the bead the surface was written for.
fn assert_a_buttons_answer(asked: &str, wanted: &str, what: &str) {
    let split = |answer: &str| -> (String, serde_json::Value) {
        let (said, action) = answer
            .rsplit_once("\na2ui-action: ")
            .unwrap_or_else(|| panic!("{what} ends with no action: {answer}"));
        let mut action: serde_json::Value =
            serde_json::from_str(action).expect("an action message is JSON");
        action["action"]["timestamp"].take();
        action["action"]["surfaceId"] = A_BEAD_BENEATH.0.into();
        (said.to_string(), action)
    };
    let asked = asked
        .strip_prefix("respond --response=")
        .unwrap_or_else(|| panic!("{what} asked for {asked}"));
    assert_eq!(split(asked), split(wanted), "{what}");
}

/// The condition that the page has drawn the surface `stored`, as its bead
/// stores it, and takes an answer to it.
fn drawn_and_live(stored: &serde_json::Value) -> String {
    format!(
        "document.readyState === 'complete' \
         && document.querySelector('aside .a2ui')?.dataset.stored === {} \
         && !!document.querySelector('aside .a2ui[data-drawn]') \
         && !document.querySelector('aside .a2ui[data-read-only]')",
        serde_json::to_string(&stored.to_string()).expect("a string")
    )
}

/// Every press and every Send a shared fixture says answers its bead, made
/// on a writable page for a bead that takes a response, asks bd for the
/// fixture's answer.
/// The page posts it through the bead's own form, so bd is asked as the
/// page's actor. The renderer stamps the press with the browser's clock, so
/// the action message is compared with the fixture's but for its timestamp.
#[cfg(target_os = "linux")]
#[test]
fn a_press_on_an_a2ui_surface_asks_bd_for_each_fixtures_answer() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let read = |name: &str| {
        std::fs::read_to_string(fixtures.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let mut pressed: Vec<(String, serde_json::Value, Vec<serde_json::Value>)> = Vec::new();
    for entry in std::fs::read_dir(&fixtures).expect("the fixtures are there") {
        let name = entry
            .expect("an entry")
            .file_name()
            .into_string()
            .expect("a name");
        let Some(fixture) = name.strip_suffix(".expect.json") else {
            continue;
        };
        let expect: serde_json::Value =
            serde_json::from_str(&read(&name)).expect("an expectation is JSON");
        let answering: Vec<serde_json::Value> = ["presses", "sends"]
            .into_iter()
            .flat_map(|acts| expect[acts].as_array().into_iter().flatten())
            .filter(|act| act.get("respond").is_some() || act.get("dismiss").is_some())
            .cloned()
            .collect();
        if answering.is_empty() {
            continue;
        }
        let mut surface: serde_json::Value =
            serde_json::from_str(&read(&format!("{fixture}.surface.json"))).expect("JSON");
        surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
        pressed.push((fixture.to_string(), surface, answering));
    }
    pressed.sort_by(|one, other| one.0.cmp(&other.0));
    assert!(pressed
        .iter()
        .any(|(_, _, presses)| presses.iter().any(|press| press.get("dismiss").is_some())));
    assert!(pressed
        .iter()
        .any(|(_, _, presses)| presses.iter().any(|press| press.get("press").is_none())));

    let home = a_home_naming_one_project_settled(
        "web-a2ui-presses",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human("Described.", &pressed[0].1),
        &["--writes"],
    );
    let opened = format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0);
    let mut page = browser::Browser::open(&home, &opened, 1200, 800);
    for (fixture, surface, presses) in &pressed {
        tracker.holds(&surfaced_needing_a_human("Described.", surface));
        let components = surface["createSurface"]["components"]
            .as_array()
            .expect("a surface lists its components");
        for press in presses {
            page.go_to(&opened, GIVING_UP);
            page.until(&drawn_and_live(surface), GIVING_UP);
            for set in press["set"].as_array().into_iter().flatten() {
                let component = &set["component"];
                let path = components
                    .iter()
                    .find(|drawn| &drawn["id"] == component)
                    .and_then(|drawn| drawn["value"]["@path"].as_str())
                    .unwrap_or_else(|| panic!("{fixture}: {component} is bound to a path"));
                page.evaluate(&format!(
                    "document.querySelector('aside .a2ui a2ui-surface').surface.dataModel.set({}, {})",
                    serde_json::json!(path),
                    set["value"]
                ));
            }
            if let Some(words) = press["words"].as_str() {
                page.evaluate(&format!(
                    "document.querySelector('#write-respond textarea').value = {}",
                    serde_json::json!(words)
                ));
            }
            let asked_before = answers_asked(&tracker).len();
            let Some(button) = press["press"].as_str() else {
                click_on(&mut page, SEND);
                let what = format!("{fixture}: a Send");
                assert_eq!(
                    Some(the_answer_after(&tracker, asked_before, &what).as_str()),
                    press["respond"]
                        .as_str()
                        .map(|answer| format!("respond --response={answer}"))
                        .as_deref(),
                    "{what}"
                );
                continue;
            };
            click_on(
                &mut page,
                &format!(
                    "{}.querySelector('button')",
                    drawing(button, press["item"].as_u64().unwrap_or_default())
                ),
            );
            let what = format!("{fixture}: a press on {button}");
            let asked = the_answer_after(&tracker, asked_before, &what);
            if let Some(respond) = press["respond"].as_str() {
                assert_a_buttons_answer(&asked, respond, &what);
            } else {
                let reason = press["dismiss"]["reason"].as_str().unwrap_or_default();
                // A reason runs over more than one line, and the last thing a
                // call names, so `answers_asked` gives its first.
                let first = reason.lines().next().unwrap_or_default();
                assert_eq!(
                    asked.trim_end(),
                    format!("dismiss {first}").trim_end(),
                    "{what}"
                );
                assert_dismissed_giving(&tracker, reason, &what);
            }
        }
    }
}

/// The response box's own button.
const SEND: &str = "document.querySelector('#write-respond button')";

/// A page on a bead that takes an answer, drawing the shared fixture
/// `named`, with the server of the page, the tracker it reads and the
/// surface as the bead stores it.
#[cfg(target_os = "linux")]
fn a_page_drawing(
    home: &str,
    named: &str,
) -> (Web, ShimmedTracker, browser::Browser, serde_json::Value) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let stored = std::fs::read_to_string(fixtures.join(format!("{named}.surface.json")))
        .unwrap_or_else(|e| panic!("{named}: {e}"));
    let mut surface: serde_json::Value = serde_json::from_str(&stored).expect("JSON");
    surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
    a_page_drawing_the(home, surface)
}

/// The same, drawing `surface`, which is written for the bead.
#[cfg(target_os = "linux")]
fn a_page_drawing_the(
    home: &str,
    surface: serde_json::Value,
) -> (Web, ShimmedTracker, browser::Browser, serde_json::Value) {
    let home = a_home_naming_one_project_settled(
        home,
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human("Described.", &surface),
        &["--writes"],
    );
    let opened = format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0);
    let mut page = browser::Browser::open(&home, &opened, 1200, 800);
    page.until(&drawn_and_live(&surface), GIVING_UP);
    (web, tracker, page, surface)
}

/// A reader fills in a surface whose Buttons only dismiss, types into the
/// response box and presses one, and the one dismissal carries every input
/// and their words. The words go though the reader has folded the box away.
#[cfg(target_os = "linux")]
#[test]
fn a_press_on_an_a2ui_button_that_dismisses_sends_every_input_and_the_response_typed() {
    let (_web, tracker, mut page, _) = a_page_drawing("web-a2ui-one-press", "dismiss");
    click_on(
        &mut page,
        &format!("{}.querySelector('input')", drawing("why", 0)),
    );
    page.type_text("Ours to keep clear");
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("Mind the moorings.");
    click_on(
        &mut page,
        "document.querySelector('#write-respond>summary')",
    );
    page.until("!document.querySelector('#write-respond').open", GIVING_UP);
    click_on(
        &mut page,
        &format!("{}.querySelector('button')", drawing("drop", 0)),
    );

    the_answer_after(&tracker, 0, "the press");
    assert_dismissed_giving(
        &tracker,
        "The layout as it stands:\n\
         - Why not? (/input/why): \"Ours to keep clear\"\n\
         The reader's words:\n\
         Mind the moorings.",
        "the press",
    );
    assert_eq!(answers_asked(&tracker).len(), 1);
}

/// The response box of a surface whose Buttons only dismiss sends what the
/// reader typed and every input as plain text, and chooses no Button.
#[cfg(target_os = "linux")]
#[test]
fn a_response_beside_an_a2ui_surface_that_only_dismisses_sends_every_input_in_plain_text() {
    let (_web, tracker, mut page, _) = a_page_drawing("web-a2ui-send", "dismiss");
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("Yes, before the regatta.");
    click_on(&mut page, SEND);
    assert_eq!(
        the_answer_after(&tracker, 0, "the Send"),
        "respond --response=Yes, before the regatta.\n\
         The layout as it stands:\n\
         - Why not? (/input/why): null"
    );
}

/// Whether the page shows its own response and, beside it, the dismissal.
const RESPONSE_AND_DISMISSAL: &str = "['respond', 'dismiss'].map((write) => \
     document.querySelector(`#write-${write}>summary`).checkVisibility())";

/// A surface with a Button that answers is the only way to answer its bead
/// from the page: the page shows no response of its own, and the response's
/// key opens none. The other writes stay. Where the surface is refused or a
/// part of it fails to draw, the response is there to answer with.
#[cfg(target_os = "linux")]
#[test]
fn a_page_drawing_an_a2ui_button_that_answers_shows_no_response_of_its_own() {
    let (_web, tracker, mut page, mut surface) =
        a_page_drawing("web-a2ui-answers-for-itself", "own-words");
    assert_eq!(
        page.evaluate(RESPONSE_AND_DISMISSAL),
        serde_json::json!([false, true])
    );
    assert_eq!(
        page.evaluate(&format!("{SEND}.checkVisibility()")),
        serde_json::json!(false)
    );
    page.evaluate("document.querySelector('aside').focus()");
    page.press("R", false);
    assert_eq!(
        page.evaluate("document.activeElement === document.querySelector('aside')"),
        serde_json::json!(true),
        "the response's key moves the focus nowhere"
    );

    // A part that fails to draw once the reader has typed leaves what may be
    // a surface that cannot answer.
    page.evaluate(
        "customElements.get('a2ui-basic-text').prototype.render = () => { throw new Error('no ink'); }",
    );
    page.evaluate(
        "document.querySelector('aside .a2ui a2ui-surface').surface.dataModel.set('/input/other', 'Aground'), \
         document.querySelectorAll('aside .a2ui a2ui-basic-text').forEach((text) => text.requestUpdate())",
    );
    page.until(
        "!!document.querySelector('aside .a2ui[data-faulted]')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(RESPONSE_AND_DISMISSAL),
        serde_json::json!([true, true])
    );

    surface["createSurface"]["components"] = serde_json::json!([]);
    tracker.holds(&surfaced_needing_a_human("Described.", &surface));
    page.reload(GIVING_UP);
    page.until(
        "document.readyState === 'complete' && !document.querySelector('aside .a2ui')",
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(RESPONSE_AND_DISMISSAL),
        serde_json::json!([true, true])
    );
}

/// A surface with a Button that answers, stored while the reader is typing
/// a response, takes the response off the page and gives the panel the
/// focus. A press on its Button sends none of the words, and they are in the
/// response again once the surface has no such Button.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_button_that_answers_takes_away_a_response_being_typed() {
    let (_web, tracker, mut page, asking) =
        a_page_drawing("web-a2ui-answers-meanwhile", "send-without-button");
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("Not before April.");

    let answering = a_surface_saying("The reflector has tarnished");
    tracker.holds(&surfaced_needing_a_human("Described.", &answering));
    page.until(&drawn_and_live(&answering), GIVING_UP);
    assert_eq!(
        page.evaluate(RESPONSE_AND_DISMISSAL),
        serde_json::json!([false, true])
    );
    assert_eq!(
        page.evaluate("document.activeElement === document.querySelector('aside')"),
        serde_json::json!(true)
    );

    tracker.holds(&surfaced_needing_a_human("Described.", &asking));
    page.until(&drawn_and_live(&asking), GIVING_UP);
    assert_eq!(
        page.evaluate(
            "[document.querySelector('#write-respond textarea').value, \
              document.querySelector('#write-respond textarea').checkVisibility()]"
        ),
        serde_json::json!(["Not before April.", true])
    );

    tracker.holds(&surfaced_needing_a_human("Described.", &answering));
    page.until(&drawn_and_live(&answering), GIVING_UP);
    click_on(
        &mut page,
        &format!("{}.querySelector('button')", drawing("go", 0)),
    );
    let asked = the_answer_after(&tracker, 0, "the press");
    assert!(
        asked.starts_with("respond --response=resilver\na2ui-action: "),
        "{asked}"
    );
}

/// Words typed into a response the page no longer shows do not keep Escape
/// from closing the bead.
#[cfg(target_os = "linux")]
#[test]
fn escape_closes_a_bead_whose_a2ui_surface_has_taken_the_response_away() {
    let (_web, tracker, mut page, _) =
        a_page_drawing("web-a2ui-answers-escape", "send-without-button");
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("Not before April.");
    let answering = a_surface_saying("The reflector has tarnished");
    tracker.holds(&surfaced_needing_a_human("Described.", &answering));
    page.until(&drawn_and_live(&answering), GIVING_UP);

    page.press("Escape", false);
    page.until(
        "document.readyState === 'complete' && !document.querySelector('aside>a.close')",
        GIVING_UP,
    );
}

/// A surface with no Button shows the response's Send as the page opens, and
/// it sends what the reader typed and every input as plain text.
#[cfg(target_os = "linux")]
#[test]
fn a_response_beside_an_a2ui_surface_with_no_button_is_there_from_the_start() {
    let (_web, tracker, mut page, _) =
        a_page_drawing("web-a2ui-send-no-button", "send-without-button");
    assert_eq!(
        page.evaluate(&format!("{SEND}.checkVisibility()")),
        serde_json::json!(true)
    );
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("On the evening tide.");
    click_on(&mut page, SEND);
    assert_eq!(
        the_answer_after(&tracker, 0, "the Send"),
        "respond --response=On the evening tide.\n\
         The layout as it stands:\n\
         - Which tide? (/input/tide): []\n\
         - Send a pilot (/input/pilot): false\n\
         - Send a tug (\"/input/tug\\nto the lock\"): null"
    );
}

/// An input in a tab that is not showing and one in a closed Modal each have
/// their line in the answer, where the surface lays them out: a Modal's
/// trigger, then its content, whichever its writer wrote first. A label is
/// given as the renderer resolves it, on one line.
#[cfg(target_os = "linux")]
#[test]
fn an_answer_gives_the_a2ui_inputs_the_reader_cannot_see() {
    let surface = serde_json::json!({
        "version": "1.0",
        "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "Column", "children": ["berths", "more", "boats"]},
                {"id": "berths", "component": "Tabs", "tabs": [
                    {"title": "North", "child": "north"}, {"title": "South", "child": "south"}]},
                {"id": "north", "component": "CheckBox", "label": "North", "value": {"@path": "/north"}},
                {"id": "south", "component": "CheckBox", "label": " South \n berth ", "value": {"@path": "/south"}},
                {"id": "more", "component": "Modal", "content": "inside", "trigger": "outside"},
                {"id": "inside", "component": "TextField", "label": "Inside", "value": {"@path": "/inside"}},
                {"id": "outside", "component": "TextField", "label": "  ", "value": {"@path": "/outside"}},
                {"id": "boats", "component": "List", "children": {"componentId": "boat", "path": "/boats"}},
                {"id": "boat", "component": "CheckBox",
                 "label": {"@call": "formatString", "args": {"value": "Moor ${name}"}},
                 "value": {"@path": "moored"}}
            ],
            "dataModel": {
                "north": true, "inside": "the sill",
                "boats": [{"name": "Cormorant", "moored": true}, {"name": "Kittiwake"}]
            }
        }
    });
    let (_web, tracker, mut page, _) = a_page_drawing_the("web-a2ui-unseen-inputs", surface);
    click_on(&mut page, SEND);
    assert_eq!(
        the_answer_after(&tracker, 0, "the Send"),
        "respond --response=The layout as it stands:\n\
         - North (/north): true\n\
         - South berth (/south): null\n\
         - /outside: null\n\
         - Inside (/inside): \"the sill\"\n\
         - Moor Cormorant (/boats/0/moored): true\n\
         - Moor Kittiwake (/boats/1/moored): null"
    );
}

/// A form posts every input where they come to a mebibyte of UTF-8 between
/// them, and one line in place of them all where they come to any more.
#[cfg(target_os = "linux")]
#[test]
fn a_form_posts_a2ui_inputs_up_to_a_mebibyte_or_one_line_in_their_place() {
    const ROWS: usize = 64;
    let surface = serde_json::json!({
        "version": "1.0",
        "createSurface": {
            "surfaceId": A_BEAD_BENEATH.0,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "List", "children": {"componentId": "entry", "path": "/entries"}},
                {"id": "entry", "component": "TextField", "label": "Tide", "value": {"@path": "/tide"}}
            ],
            "dataModel": {"entries": vec![0; ROWS], "tide": ""}
        }
    });
    let (_web, _tracker, mut page, _) = a_page_drawing_the("web-a2ui-inputs-too-long", surface);
    let mut posted_with = |tide: &str| -> String {
        let posted = page.evaluate(&format!(
            "document.querySelector('aside .a2ui a2ui-surface').surface.dataModel.set('/tide', {}), \
             new FormData(document.querySelector('#write-respond form')).get('layout')",
            serde_json::json!(tide)
        ));
        posted
            .as_str()
            .expect("the form posts the inputs")
            .to_string()
    };

    let around = "- Tide (/tide): \"\"".len();
    let fits = "é".repeat((1024 * 1024 / ROWS - around) / "é".len());
    let every_line = vec![format!("- Tide (/tide): \"{fits}\""); ROWS].join("\n");
    assert_eq!(every_line.len() - (ROWS - 1), 1024 * 1024);
    assert!(posted_with(&fits) == every_line, "every input is posted");
    assert_eq!(
        posted_with(&format!("{fits}.")),
        "(its values are too long to send)"
    );
}

/// The response box needs words only where the surface holds no input, and
/// goes on needing none once a change to the bead has redrawn the page.
#[cfg(target_os = "linux")]
#[test]
fn a_response_needs_no_words_where_the_a2ui_surface_holds_an_input() {
    let needs = "document.querySelector('#write-respond textarea').required";
    let (_web, tracker, mut page, mut surface) =
        a_page_drawing("web-a2ui-send-wordless", "send-without-button");
    assert_eq!(page.evaluate(needs), serde_json::json!(false));

    surface["createSurface"]["dataModel"]["input"]["pilot"] = true.into();
    tracker.holds(&surfaced_needing_a_human("Described again.", &surface));
    page.until(&drawn_and_live(&surface), GIVING_UP);
    page.until(&format!("!{needs}"), GIVING_UP);

    let (_web, _tracker, mut page, _) =
        a_page_drawing("web-a2ui-send-words-only", "send-words-alone");
    assert_eq!(page.evaluate(needs), serde_json::json!(true));
}

/// Where bd refuses the dismissal a press on a Button made, the reader's own
/// words are in the response box again, and nothing the reason was composed
/// of beside them.
#[cfg(target_os = "linux")]
#[test]
fn a_press_bd_refuses_leaves_the_readers_own_words_in_the_response() {
    // The tracker has no answer for a write, so it refuses each.
    let (_web, _tracker, mut page, _) = a_page_drawing("web-a2ui-dismiss-refused", "dismiss");
    click_on(
        &mut page,
        "document.querySelector('#write-respond textarea')",
    );
    page.type_text("Ask the harbour master.");
    click_on(
        &mut page,
        &format!("{}.querySelector('button')", drawing("drop", 0)),
    );
    page.until(REFUSED, GIVING_UP);
    assert_eq!(
        page.evaluate("document.querySelector('#write-respond textarea').value"),
        serde_json::json!("Ask the harbour master.")
    );
}

/// The condition that the page says bd refused a write.
const REFUSED: &str =
    "document.readyState === 'complete' && !!document.getElementById('unwritten')";

/// Where bd refuses the answer of a Button that answers, the page says so
/// over the surface, which is still the only way to answer, and one Escape
/// closes the bead.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_answer_bd_refuses_is_still_the_surfaces_to_give() {
    let (_web, _tracker, mut page, surface) = a_page_drawing("web-a2ui-respond-refused", "inputs");
    click_on(
        &mut page,
        &format!("{}.querySelector('button')", drawing("book", 0)),
    );
    page.until(REFUSED, GIVING_UP);
    page.until(&drawn_and_live(&surface), GIVING_UP);
    assert_eq!(
        page.evaluate(&format!(
            "[document.getElementById('unwritten').checkVisibility(), ...{RESPONSE_AND_DISMISSAL}]"
        )),
        serde_json::json!([true, false, true])
    );

    page.press("Escape", false);
    page.until(
        "document.readyState === 'complete' && !document.querySelector('aside>a.close')",
        GIVING_UP,
    );
}

/// A date and a time a reader types into the shared fixture `inputs`'s
/// DateTimeInput, key by key, reach bd with its first press of book, as
/// the fixture expects. The page reads dates in the day-month-year order
/// of the locale the browser is given.
#[cfg(target_os = "linux")]
#[test]
fn a_date_and_time_typed_into_an_a2ui_datetimeinput_reach_bd() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let read = |name: &str| -> serde_json::Value {
        serde_json::from_str(
            &std::fs::read_to_string(fixtures.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
        )
        .expect("a fixture is JSON")
    };
    let mut surface = read("inputs.surface.json");
    surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
    let expect = read("inputs.expect.json");
    let press = &expect["presses"][0];
    let components = surface["createSurface"]["components"]
        .as_array()
        .expect("a surface lists its components");
    let start = components
        .iter()
        .find(|drawn| drawn["component"] == "DateTimeInput")
        .expect("the fixture draws a DateTimeInput");

    let home = a_home_naming_one_project_settled(
        "web-a2ui-datetime-typed",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, tracker) = serving(
        &home,
        &surfaced_needing_a_human("Described.", &surface),
        &["--writes"],
    );
    let opened = format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0);
    let mut page = browser::Browser::open(&home, &opened, 1200, 800);
    page.until(
        "document.readyState === 'complete' \
         && !!document.querySelector('aside .a2ui[data-drawn]') \
         && !document.querySelector('aside .a2ui[data-read-only]')",
        GIVING_UP,
    );
    for set in press["set"].as_array().expect("the press sets values") {
        if set["component"] == start["id"] {
            continue;
        }
        let path = components
            .iter()
            .find(|drawn| drawn["id"] == set["component"])
            .and_then(|drawn| drawn["value"]["@path"].as_str())
            .expect("a component the press sets is bound to a path");
        page.evaluate(&format!(
            "document.querySelector('aside .a2ui a2ui-surface').surface.dataModel.set({}, {})",
            serde_json::json!(path),
            set["value"]
        ));
    }
    let start_id = start["id"].as_str().expect("an id");
    for (kind, keys) in [("date", "16032027"), ("time", "0545")] {
        page.evaluate(&format!(
            "{}.querySelector('input[type={kind}]').focus()",
            drawing(start_id, 0)
        ));
        for key in keys.chars() {
            page.press(&key.to_string(), false);
        }
    }
    let typed = page.evaluate(&format!(
        "[...{}.querySelectorAll('input')].map((input) => [input.value, input.validity.badInput])",
        drawing(start_id, 0)
    ));
    assert_eq!(
        typed,
        serde_json::json!([["2027-03-16", false], ["05:45", false]]),
        "the DateTimeInput holds what was typed"
    );
    click_on(
        &mut page,
        &format!("{}.querySelector('button')", drawing("book", 0)),
    );
    assert_a_buttons_answer(
        &the_answer_after(&tracker, 0, "a press on book"),
        press["respond"].as_str().expect("the press responds"),
        "a press on book",
    );
}

/// A Button that a failing check disables says the first failing check's
/// message with it, for each press the shared fixture `checks` names, and
/// says nothing once every check holds. A2UI's renderer draws no message
/// for a Button, so this holds only while the page's own Button element
/// stands in for the renderer's.
#[cfg(target_os = "linux")]
#[test]
fn a_button_a_failing_check_disables_says_its_first_message_on_the_page() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let read = |name: &str| {
        std::fs::read_to_string(fixtures.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let expect: serde_json::Value =
        serde_json::from_str(&read("checks.expect.json")).expect("an expectation is JSON");
    let presses = expect["presses"].as_array().expect("it names presses");
    assert!(presses.iter().any(|press| press.get("respond").is_some()));
    let mut surface: serde_json::Value =
        serde_json::from_str(&read("checks.surface.json")).expect("JSON");
    surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
    let stored = serde_json::to_string(&surface.to_string()).expect("a string");
    let components = surface["createSurface"]["components"]
        .as_array()
        .expect("a surface lists its components")
        .clone();

    let home = a_home_naming_one_project_settled(
        "web-a2ui-button-checks",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, _tracker) = serving(
        &home,
        &surfaced_needing_a_human("Described.", &surface),
        &["--writes"],
    );
    let opened = format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0);
    let mut page = browser::Browser::open(&home, &opened, 1200, 800);
    let file = drawing("file", 0);
    for press in presses {
        page.go_to(&opened, GIVING_UP);
        page.until(
            &format!(
                "document.readyState === 'complete' \
                 && document.querySelector('aside .a2ui')?.dataset.stored === {stored} \
                 && !!document.querySelector('aside .a2ui[data-drawn]') \
                 && !document.querySelector('aside .a2ui[data-read-only]')"
            ),
            GIVING_UP,
        );
        page.evaluate(&format!(
            "window.drawnButton = {file}.querySelector('button')"
        ));
        for set in press["set"].as_array().into_iter().flatten() {
            let component = &set["component"];
            let path = components
                .iter()
                .find(|drawn| &drawn["id"] == component)
                .and_then(|drawn| drawn["value"]["@path"].as_str())
                .unwrap_or_else(|| panic!("{component} is bound to a path"));
            page.evaluate(&format!(
                "document.querySelector('aside .a2ui a2ui-surface').surface.dataModel.set({}, {})",
                serde_json::json!(path),
                set["value"]
            ));
        }
        let wanted: Vec<&str> = press["disabled"]
            .as_array()
            .map(|disabled| vec![disabled[0].as_str().expect("a message")])
            .unwrap_or_default();
        page.until(
            &format!(
                "{file}.querySelector('button').disabled === {}",
                !wanted.is_empty()
            ),
            GIVING_UP,
        );
        assert_eq!(
            page.evaluate(&format!(
                "{file}.querySelector('button') === window.drawnButton"
            )),
            true,
            "the Button is redrawn in place as its message comes and goes, for {}",
            press["set"]
        );
        assert_eq!(
            page.evaluate(&format!(
                "[...{file}.querySelectorAll('.a2ui-error-message')]\
                 .filter((said) => said.checkVisibility()).map((said) => said.textContent)"
            )),
            serde_json::json!(wanted),
            "{}",
            press["set"]
        );
        if !wanted.is_empty() {
            assert_eq!(
                page.evaluate(&format!(
                    "(() => {{ const file = {file}; \
                     const button = file.querySelector('button').getBoundingClientRect(); \
                     const said = file.querySelector('.a2ui-error-message').getBoundingClientRect(); \
                     return said.top >= button.bottom && said.left < button.right; }})()"
                )),
                serde_json::json!(true),
                "the message sits under the Button"
            );
            assert_eq!(
                page.evaluate(&format!(
                    "(() => {{ const file = {file}; \
                     const button = getComputedStyle(file.querySelector('button')); \
                     const said = getComputedStyle(file.querySelector('.a2ui-error-message')); \
                     return {{ red: said.color === 'rgb(255, 0, 0)', \
                     smaller: parseFloat(said.fontSize) < parseFloat(button.fontSize) }}; }})()"
                )),
                serde_json::json!({"red": true, "smaller": true}),
                "the message is styled as an input's"
            );
        }
    }
}

/// On a read-only page, the message under a Button its checks disable stays
/// where assistive technology reads it, while the Button takes nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_failing_checks_message_on_a_read_only_page_is_not_inert() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let mut surface: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("checks.surface.json")).expect("the fixture"),
    )
    .expect("JSON");
    surface["createSurface"]["surfaceId"] = A_BEAD_BENEATH.0.into();
    let home = a_home_naming_one_project_settled(
        "web-a2ui-read-only-checks",
        &format!(
            "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
        ),
    );
    let (_web, address, _tracker) = serving(&home, &surfaced("Described.", &surface), &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
        1200,
        800,
    );
    let file = drawing("file", 0);
    page.until(
        &format!(
            "document.readyState === 'complete' \
             && !!document.querySelector('aside .a2ui[data-drawn][data-read-only]') \
             && !!{file}?.querySelector('button')?.closest('[inert]') \
             && !!{file}.querySelector('.a2ui-error-message')"
        ),
        GIVING_UP,
    );
    assert_eq!(
        page.evaluate(&format!(
            "[...{file}.querySelectorAll('.a2ui-error-message')]\
             .filter((said) => said.checkVisibility())\
             .map((said) => [said.textContent, !!said.closest('[inert]')])"
        )),
        serde_json::json!([["Name the vessel", false]]),
    );
}

/// Where a press cannot answer the bead, the surface's inputs and the
/// Buttons that answer are greyed and take nothing from the mouse or the
/// keyboard: on a page that takes no writes, and on a writable page for a
/// bead that takes no response. On a writable page for a bead that takes
/// one, they take both, and once a press has answered, the surface takes no
/// second press.
#[cfg(target_os = "linux")]
#[test]
fn an_a2ui_surface_takes_nothing_where_a_press_cannot_answer_its_bead() {
    let mut asking = a_surface_saying("The lamp is dim");
    asking["createSurface"]["components"][0]["children"] = serde_json::json!(["said", "why", "go"]);
    asking["createSurface"]["components"]
        .as_array_mut()
        .expect("a list")
        .push(serde_json::json!({"id": "why", "component": "TextField",
                                 "label": "Why", "value": {"@path": "/why"}}));
    let field = "document.querySelector('aside .a2ui a2ui-basic-textfield input')";
    let taken = format!(
        "(() => {{ const surface = document.querySelector('aside .a2ui a2ui-surface'); \
         return {{ readOnly: !!document.querySelector('aside .a2ui[data-read-only]'), \
         greyed: [...surface.querySelectorAll('a2ui-basic-button, a2ui-basic-textfield')] \
           .map((control) => getComputedStyle(control).opacity), \
         typed: {field}.value, focused: document.activeElement === {field}, \
         pressed: window.pressed, sent: window.sent }}; }})()"
    );
    for (named, beads, args, live) in [
        (
            "web-a2ui-read-only",
            surfaced_needing_a_human("Described.", &asking),
            &[][..],
            false,
        ),
        (
            "web-a2ui-no-response",
            surfaced("Described.", &asking),
            &["--writes"][..],
            false,
        ),
        (
            "web-a2ui-live",
            surfaced_needing_a_human("Described.", &asking),
            &["--writes"][..],
            true,
        ),
    ] {
        let home = a_home_naming_one_project_settled(
            named,
            &format!(
                "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
            ),
        );
        let (_web, address, tracker) = serving(&home, &beads, args);
        let mut page = browser::Browser::open(
            &home,
            &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
            1200,
            800,
        );
        page.until(
            "document.readyState === 'complete' && !!document.querySelector('aside .a2ui[data-drawn]')",
            GIVING_UP,
        );
        // Each press the renderer hands on and each answer the page posts is
        // counted, and the answer kept on the page, so the page stays to be
        // read.
        page.evaluate(
            "window.pressed = 0; window.sent = 0; \
             document.querySelector('aside .a2ui a2ui-surface').surface.onAction \
               .subscribe(() => { window.pressed += 1; }); \
             document.addEventListener('submit', (event) => { \
               event.preventDefault(); window.sent += 1; }, true)",
        );
        click_on(&mut page, field);
        page.type_text("the wick is short");
        let (opacity, typed) = if live {
            ("1", "the wick is short")
        } else {
            ("0.5", "")
        };
        assert_eq!(
            page.evaluate(&taken),
            serde_json::json!({
                "readOnly": !live, "greyed": [opacity, opacity],
                "typed": typed, "focused": live, "pressed": 0, "sent": 0,
            }),
            "{named}: typed into"
        );

        let go = format!("{}.querySelector('button')", drawing("go", 0));
        click_on(&mut page, &go);
        if live {
            page.until("window.sent === 1", GIVING_UP);
        }
        click_on(&mut page, &go);
        let answered = u64::from(live);
        assert_eq!(
            page.evaluate(&taken),
            serde_json::json!({
                "readOnly": true, "greyed": ["0.5", "0.5"],
                "typed": typed, "focused": false, "pressed": answered, "sent": answered,
            }),
            "{named}: pressed twice"
        );
        assert_eq!(answers_asked(&tracker), Vec::<String>::new(), "{named}");
    }
}

/// Where a press cannot answer the bead, a Button that opens a link stays
/// live, and a Modal still opens by keyboard and by mouse, even where its
/// trigger is a Button greyed for sending an answer, and one whose check
/// fails on a field the reader cannot fill, which the trigger says to a
/// screen reader. A Button that answers stays out of the keyboard's reach.
#[cfg(target_os = "linux")]
#[test]
fn a_read_only_a2ui_surface_still_opens_its_links_and_modals() {
    let mut asking = a_surface_saying("The lamp is dim");
    asking["createSurface"]["components"][0]["children"] =
        serde_json::json!(["said", "why", "go", "manual", "peek"]);
    asking["createSurface"]["dataModel"] = serde_json::json!({"why": ""});
    let components = asking["createSurface"]["components"]
        .as_array_mut()
        .expect("a list");
    components.extend([
        serde_json::json!({"id": "why", "component": "TextField", "label": "Why",
                           "value": {"@path": "/why"}}),
        serde_json::json!({"id": "manual", "component": "Button", "child": "manual_label",
                           "action": {"functionCall": {"@call": "openUrl",
                                      "args": {"url": "https://lamp.invalid/wick"}}}}),
        serde_json::json!({"id": "manual_label", "component": "Text", "text": "Read the manual"}),
        serde_json::json!({"id": "peek", "component": "Modal", "trigger": "look",
                           "content": "inside"}),
        serde_json::json!({"id": "look", "component": "Button", "child": "look_label",
                           "@checks": [{"condition": {"@call": "required",
                                                      "args": {"value": {"@path": "/why"}}},
                                        "message": "Say why first"}],
                           "action": {"event": {"name": "look"}}}),
        serde_json::json!({"id": "look_label", "component": "Text", "text": "Look inside"}),
        serde_json::json!({"id": "inside", "component": "Text", "text": "The wick is trimmed"}),
    ]);
    let button = |component: &str| format!("{}.querySelector('button')", drawing(component, 0));
    let reached = |component: &str| {
        format!(
            "(() => {{ const button = {}; button.focus(); \
             return [document.activeElement === button, \
                     getComputedStyle(button.closest('a2ui-basic-button')).opacity]; }})()",
            button(component)
        )
    };
    for (named, beads, args) in [
        (
            "web-a2ui-read-only-opens",
            surfaced_needing_a_human("Described.", &asking),
            &[][..],
        ),
        (
            "web-a2ui-no-response-opens",
            surfaced("Described.", &asking),
            &["--writes"][..],
        ),
    ] {
        let home = a_home_naming_one_project_settled(
            named,
            &format!(
                "[tui]\nrefresh_seconds = 1\n[a2ui]\nsurface_key = \"layout\"\n{WRITES_AS_CARTER}"
            ),
        );
        let (_web, address, tracker) = serving(&home, &beads, args);
        let mut page = browser::Browser::open(
            &home,
            &format!("http://{address}/arkham/{}", A_BEAD_BENEATH.0),
            1200,
            800,
        );
        page.until(
            "document.readyState === 'complete' \
             && !!document.querySelector('aside .a2ui[data-drawn][data-read-only]')",
            GIVING_UP,
        );
        // Each link opened and each answer the page posts is counted, and
        // the answer kept on the page, so the page stays to be read.
        page.evaluate(
            "window.opened = []; window.sent = 0; \
             window.open = (url) => { window.opened.push(url); return null; }; \
             document.addEventListener('submit', (event) => { \
               event.preventDefault(); window.sent += 1; }, true)",
        );

        assert_eq!(
            page.evaluate(&reached("go")),
            serde_json::json!([false, "0.5"]),
            "{named}: a Button that answers"
        );

        assert_eq!(
            page.evaluate(&reached("manual")),
            serde_json::json!([true, "1"]),
            "{named}: a Button that opens a link"
        );
        page.press("Enter", false);
        page.until("window.opened.length === 1", GIVING_UP);
        assert_eq!(
            page.evaluate("window.opened"),
            serde_json::json!(["https://lamp.invalid/wick"]),
            "{named}"
        );

        assert_eq!(
            page.evaluate(&reached("look")),
            serde_json::json!([false, "0.5"]),
            "{named}: a Modal's trigger that answers"
        );
        let trigger = "document.querySelector('aside .a2ui .a2ui-modal-trigger')";
        assert_eq!(
            page.evaluate(&format!(
                "(() => {{ {trigger}.focus(); return document.activeElement === {trigger}; }})()"
            )),
            serde_json::json!(true),
            "{named}: the Modal's trigger takes the focus"
        );
        assert_eq!(
            page.evaluate(&format!("[{trigger}.ariaLabel, {trigger}.ariaDescription]")),
            serde_json::json!(["Look inside", "Say why first"]),
            "{named}: the Modal's trigger is named for what it opens, \
             and described by why its Button will not press"
        );
        let opened = "document.querySelector('aside .a2ui-modal-content')\
                      ?.textContent.includes('The wick is trimmed')";
        page.press("Enter", false);
        page.until(opened, GIVING_UP);
        page.press("Escape", false);
        page.until(
            "!document.querySelector('aside .a2ui-modal-content')",
            GIVING_UP,
        );
        click_on(&mut page, &button("look"));
        page.until(opened, GIVING_UP);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            page.evaluate("window.sent"),
            serde_json::json!(0),
            "{named}"
        );
        assert_eq!(answers_asked(&tracker), Vec::<String>::new(), "{named}");
    }
}

/// A bead's page that takes no writes has no keys to answer, so its panel
/// leaves the focus where the browser puts it.
#[cfg(target_os = "linux")]
#[test]
fn a_page_taking_no_writes_leaves_the_focus_alone() {
    let home = a_home_naming_one_project_settled("web-read-only-focus", "");
    let (_web, address, _tracker) = serving(&home, THE_DESCRIBED_SUBTREE, &[]);
    let mut page = browser::Browser::open(
        &home,
        &format!("http://{address}/arkham/{}", THE_ROOT.0),
        1200,
        800,
    );
    page.until("document.readyState === 'complete'", GIVING_UP);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        page.evaluate("document.activeElement === document.body"),
        serde_json::json!(true),
    );
}

/// `capture`, with dun-0tp as `change` leaves it.
fn with_the_root_changed(capture: &str, change: impl Fn(&mut serde_json::Value)) -> String {
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(capture).expect("a capture of bd list --json");
    for row in &mut rows {
        if row["id"] == THE_ROOT.0 {
            change(row);
        }
    }
    serde_json::to_string(&rows).expect("rows serialise")
}

/// Open `path` through `relay`, and see that the browser fetched the page
/// and its script then asked only for the changes since it. Gives the
/// browser and the size of the page it fetched.
#[cfg(target_os = "linux")]
fn opened_once(home: &Path, relay: &Relay, path: &str) -> (browser::Browser, usize) {
    let url = format!("http://{}{path}", relay.address);
    let mut page = browser::Browser::open(home, &url, 1200, 600);
    page.until("document.readyState === 'complete'", GIVING_UP);
    relay.until_asked(2);
    // Each second's read draws the page twice, as the read goes out and
    // as it comes back.
    std::thread::sleep(Duration::from_secs(3));
    let opened = relay.answered();
    let [(fetched, page_bytes), (listened, stream_bytes)] = &opened[..] else {
        panic!("the page asked for itself and then for its changes alone: {opened:?}");
    };
    assert!(!fetched.contains("since="), "{fetched}");
    assert!(
        listened.contains("since="),
        "the script holds the page: {listened}"
    );
    assert!(
        stream_bytes * 4 < *page_bytes,
        "opening sent the page's {page_bytes} bytes, then {stream_bytes} more down its stream"
    );
    (page, *page_bytes)
}

/// A relay between a browser and `bdi web`, which keeps the first line of
/// each request a connection carries and counts the bytes `bdi web` sends
/// back down it.
#[cfg(target_os = "linux")]
struct Relay {
    address: String,
    connections: std::sync::Arc<std::sync::Mutex<Vec<(String, usize)>>>,
}

#[cfg(target_os = "linux")]
impl Relay {
    fn to(web: &str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
        let address = listener.local_addr().expect("an address").to_string();
        let connections: std::sync::Arc<std::sync::Mutex<Vec<(String, usize)>>> =
            std::sync::Arc::default();
        let kept = std::sync::Arc::clone(&connections);
        let web = web.to_string();
        std::thread::spawn(move || {
            for browser in listener.incoming() {
                let Ok(browser) = browser else { return };
                let to_web = TcpStream::connect(&web).expect("bdi web takes the connection");
                let at = {
                    let mut connections = kept.lock().expect("the count");
                    connections.push((String::new(), 0));
                    connections.len() - 1
                };
                let (asked, answered) =
                    (std::sync::Arc::clone(&kept), std::sync::Arc::clone(&kept));
                let (mut from_browser, mut to_browser) =
                    (browser.try_clone().expect("the browser's side"), browser);
                let (mut from_web, mut web_side) =
                    (to_web.try_clone().expect("bdi web's side"), to_web);
                std::thread::spawn(move || {
                    let mut said = [0; 1 << 16];
                    while let Ok(got @ 1..) = from_browser.read(&mut said) {
                        let first = &mut asked.lock().expect("the count")[at].0;
                        if first.is_empty() {
                            let line = String::from_utf8_lossy(&said[..got]);
                            *first = line.lines().next().unwrap_or_default().to_string();
                        }
                        if web_side.write_all(&said[..got]).is_err() {
                            break;
                        }
                    }
                    let _ = web_side.shutdown(std::net::Shutdown::Write);
                });
                std::thread::spawn(move || {
                    let mut said = [0; 1 << 16];
                    while let Ok(got @ 1..) = from_web.read(&mut said) {
                        answered.lock().expect("the count")[at].1 += got;
                        if to_browser.write_all(&said[..got]).is_err() {
                            break;
                        }
                    }
                    let _ = to_browser.shutdown(std::net::Shutdown::Write);
                });
            }
        });
        Self {
            address,
            connections,
        }
    }

    /// Each connection the browser made other than for its favicon: its
    /// request's first line and the bytes `bdi web` answered it with.
    fn answered(&self) -> Vec<(String, usize)> {
        self.connections
            .lock()
            .expect("the count")
            .iter()
            .filter(|(asked, _)| !asked.is_empty() && !asked.contains("favicon"))
            .cloned()
            .collect()
    }

    fn until_asked(&self, connections: usize) {
        let giving_up = Instant::now() + GIVING_UP;
        while self.answered().len() < connections {
            assert!(
                Instant::now() < giving_up,
                "asked only {:?}",
                self.answered()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Where the entry of `page`'s list menu that says `said` goes.
fn menu_entry(page: &str, said: &str) -> String {
    let menu = &page[page.find("<details class=\"lists\">").expect("a list menu")..];
    let menu = &menu[..menu.find("</details>").expect("the menu ends")];
    let end = menu
        .find(&format!(">{said}<span class=\"count\">"))
        .unwrap_or_else(|| panic!("the menu offers {said}: {menu}"));
    let href = &menu[menu[..end]
        .rfind("href=\"")
        .expect("the entry goes somewhere")
        + 6..end];
    href[..href.find('"').expect("the address ends")].replace("&amp;", "&")
}

/// Each view the config names is an entry of the page's menu, and picking
/// it lists the beads its conditions select and none of the others, as `v`
/// does in the terminal.
#[test]
fn each_view_picked_from_the_menu_lists_only_what_it_selects() {
    let home = a_home_naming_one_project_settled("web-views", TWO_VIEWS);
    let (_web, address) = a_web_over(&home, THE_ARCHIVE, &[]);
    let (_, trees) = get(&address, "/");

    for (view, heading, listed, left_out) in EACH_VIEW {
        let (status, page) = get(&address, &menu_entry(&trees, view));
        assert_eq!(status, "HTTP/1.1 200 OK");
        for said in [heading, listed] {
            assert!(page.contains(said), "{view} does not draw {said}: {page}");
        }
        for bead in left_out {
            assert!(
                !page.contains(bead),
                "{view} lists {bead}, which it does not select: {page}"
            );
        }
    }
}

/// A comment, as the shim records the call past the `-C` naming the tracker.
const COMMENTED: &str = "comments add -- dun-0tp the gate is shut";

/// A close with no reason, as the shim records the call.
const CLOSED: &str = "close -- dun-0tp";

/// The config's table naming the one actor a writable `bdi web` writes as.
const WRITES_AS_CARTER: &str = "[web]\nactor = \"carter\"\n";

/// A writable run tells bd of the server the config puts the project on, and
/// of none where the config puts it on none, for its reads and its writes
/// alike. A server the shell that started `bdi web` exports never reaches bd.
#[test]
fn only_the_config_says_which_server_a_writable_web_reaches() {
    let on_the_dolt_server =
        "on_dolt_server = true\n[dolt]\nhost = \"db.example.invalid\"\nport = 3306\n";
    for (named, settings, server) in [
        ("web-server-from-the-caller", "", "-:- - "),
        (
            "web-server-from-the-config",
            on_the_dolt_server,
            "db.example.invalid:3306 1 ",
        ),
    ] {
        let home =
            a_home_naming_one_project_settled(named, &format!("{settings}{WRITES_AS_CARTER}"));
        let tracker = a_tracker_taking_the_comment(&home);
        let (_web, address) = bdi_web(
            &home,
            &tracker,
            &["--writes"],
            None,
            &[
                ("BEADS_DOLT_SERVER_HOST", "caller.example.invalid"),
                ("BEADS_DOLT_SERVER_PORT", "3399"),
                ("BEADS_DOLT_SERVER_MODE", "1"),
            ],
        );
        until_it_has_read(&address);

        the_comment_posted_to(&address);

        let calls = tracker.calls_with_the_server();
        assert!(
            calls.contains(&format!("{server}{COMMENTED}")),
            "{named}: {calls:?}"
        );
        assert!(
            calls.iter().all(|call| call.starts_with(server)),
            "{named}: {calls:?}"
        );
    }
}

/// A database the shell that started `bdi web` exports never reaches bd, so
/// a comment lands where the project's own config says. Only the project's
/// tracker has an answer, so a redirected write is refused.
#[test]
fn a_database_the_caller_exports_does_not_redirect_a_write() {
    let home =
        a_home_naming_one_project_settled("web-write-ignores-exported-database", WRITES_AS_CARTER);
    let tracker = a_tracker_taking_the_comment(&home);
    let (_web, address) = bdi_web(
        &home,
        &tracker,
        &["--writes"],
        Some(&home),
        &[("BEADS_DOLT_SERVER_DATABASE", "kadath")],
    );
    until_it_has_read(&address);

    assert_eq!(the_comment_posted_to(&address), "HTTP/1.1 303 See Other");
    assert_eq!(tracker.calls_for("kadath"), Vec::<String>::new());
}

/// bd records a write under the actor it is told ahead of the one its
/// environment names, so the comment lands as the config's actor and not as
/// the one the shell that started `bdi web` exports.
#[test]
fn a_write_lands_under_the_actor_the_config_names() {
    let home =
        a_home_naming_one_project_settled("web-write-as-the-configured-actor", WRITES_AS_CARTER);
    let tracker = a_tracker_taking_the_comment(&home);
    let (_web, address) = bdi_web(
        &home,
        &tracker,
        &["--writes"],
        Some(&home),
        &[("BEADS_ACTOR", "pickman"), ("BD_ACTOR", "pickman")],
    );
    until_it_has_read(&address);

    assert_eq!(the_comment_posted_to(&address), "HTTP/1.1 303 See Other");
    let commented: Vec<_> = tracker
        .acted_calls()
        .into_iter()
        .filter(|call| call.ends_with(COMMENTED))
        .collect();
    assert_eq!(commented, [format!("carter {COMMENTED}")]);
}

/// The bead's page a comment sends the reader back to says the comment was
/// made, at the top of the bead's panel, in the words the terminal's foot
/// says it in.
#[test]
fn the_page_a_comment_lands_on_says_it_was_made() {
    let home = a_home_naming_one_project_settled("web-write-said", WRITES_AS_CARTER);
    let tracker = a_tracker_taking_the_comment(&home);
    let (_web, address) = bdi_web(&home, &tracker, &["--writes"], Some(&home), &[]);
    until_it_has_read(&address);

    let answer = answered_from_the_beads_page(&address, "comment", "text=the+gate+is+shut");
    let sent_to = answer
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .unwrap_or_else(|| panic!("the comment sends the reader on: {answer}"));
    let (landed_on, _) = sent_to.split_once('#').unwrap_or((sent_to, ""));
    let (status, page) = get(&address, landed_on);
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(
        page.contains(
            "<div class=\"head\" id=\"head\"><p class=\"landed\" role=\"status\">\
             arkham · dun-0tp · commented on</p>"
        ),
        "{page}"
    );
    assert_eq!(
        page.matches("class=\"landed\"").count(),
        1,
        "the words name a class the page gives something else: {page}"
    );
}

/// A write lands in the tracker, and the page then shows the bead as it
/// now stands, read again for the write though the project does not poll
/// and no producer speaks for it.
#[test]
fn after_a_write_the_beads_page_shows_it_as_it_now_stands() {
    let home = a_home_naming_one_project_settled(
        "web-write-then-shown",
        &format!("poll = false\n{WRITES_AS_CARTER}"),
    );
    let named = home
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a home has a name");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    let reprioritised = "update --priority=0 -- dun-0tp";
    tracker.answers_for(named, reprioritised, "");
    let (_web, address) = bdi_web(&home, &tracker, &["--writes"], Some(&home), &[]);
    until_it_has_read(&address);
    let shown_at = |priority: &str| {
        get(&address, "/arkham/dun-0tp")
            .1
            .contains(&format!(">{priority}</summary>"))
    };
    assert!(shown_at("P1"), "the bead is drawn as first read");

    tracker.holds(&with_the_root_changed(THE_DESCRIBED_SUBTREE, |root| {
        root["priority"] = 0.into();
    }));
    assert!(shown_at("P1"), "nothing reads the tracker again on its own");
    assert_eq!(
        posted_from_the_beads_page(&address, "priority", "text=0"),
        "HTTP/1.1 303 See Other"
    );

    assert!(tracker
        .calls()
        .iter()
        .any(|call| call.ends_with(reprioritised)));
    let giving_up = Instant::now() + GIVING_UP;
    while !shown_at("P0") {
        assert!(
            Instant::now() < giving_up,
            "the page never showed the write"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A writable `bdi web` with no actor would write as whoever runs it, so it
/// does not start, and names the key it wants.
#[test]
fn a_web_taking_writes_with_no_actor_configured_refuses_to_start() {
    let home = a_home_naming_one_project("web-writes-with-no-actor");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    let spawned_by = std::process::id();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
    command
        .args(["web", "--listen", "127.0.0.1:0", "--writes"])
        .current_dir(&home)
        .env("HOME", &home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("XDG_RUNTIME_DIR")
        .envs(tracker.environment())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe { command.pre_exec(move || die_with(spawned_by)) };
    let mut web = Web(command.spawn().expect("bdi web starts"));
    let giving_up = Instant::now() + GIVING_UP;
    let exited = loop {
        if let Some(exited) = web.0.try_wait().expect("bdi web can be waited on") {
            break exited;
        }
        assert!(Instant::now() < giving_up, "bdi web started");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut answered = String::new();
    let mut said = String::new();
    web.0
        .stdout
        .take()
        .expect("its stdout")
        .read_to_string(&mut answered)
        .expect("its stdout is text");
    web.0
        .stderr
        .take()
        .expect("its stderr")
        .read_to_string(&mut said)
        .expect("its stderr is text");

    assert!(!exited.success(), "bdi web exited {exited}");
    assert_eq!(answered, "");
    assert!(said.contains("[web] actor"), "{said}");
    assert_eq!(tracker.calls(), Vec::<String>::new());
}

/// A tracker holding the described subtree that takes the comment
/// `the_comment_posted_to` makes.
fn a_tracker_taking_the_comment(home: &Path) -> ShimmedTracker {
    let named = home
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a home has a name");
    let tracker = ShimmedTracker::beside(home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    tracker.answers_for(named, COMMENTED, "");
    tracker
}

/// The status line the `bdi web` at `address` answers with when the bead's
/// page posts `COMMENTED`, as a browser posts the bead's form.
fn the_comment_posted_to(address: &str) -> String {
    posted_from_the_beads_page(address, "comment", "text=the+gate+is+shut")
}

/// The status line the `bdi web` at `address` answers with when the form on
/// dun-0tp's page that makes `write` posts `fields`, as a browser posts it.
fn posted_from_the_beads_page(address: &str, write: &str, fields: &str) -> String {
    answered_from_the_beads_page(address, write, fields)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// What the `bdi web` at `address` answers when the form on dun-0tp's page
/// that makes `write` posts `fields`, as a browser posts it: from the page
/// bdi web drew it on, with the token that form carries.
fn answered_from_the_beads_page(address: &str, write: &str, fields: &str) -> String {
    let (_, page) = get(address, "/arkham/dun-0tp");
    let action = format!("action=\"/arkham/dun-0tp/{write}");
    let token = page
        .split_once(action.as_str())
        .and_then(|(_, form)| form.split_once("name=\"token\" value=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(token, _)| token)
        .unwrap_or_else(|| panic!("the bead's page carries a token in its {write} form"));
    let mut stream = TcpStream::connect(address).expect("bdi web takes the connection");
    stream
        .set_read_timeout(Some(GIVING_UP))
        .expect("a read timeout");
    let form = format!("token={token}&{fields}");
    write!(
        stream,
        "POST /arkham/dun-0tp/{write} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
        form.len()
    )
    .expect("the request is sent");
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .expect("bdi web answers and closes");
    answer
}
