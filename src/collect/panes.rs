//! The agent provider's panes, asked for on a thread of their own.
//!
//! Nothing here is herdr's. The threads, the patience and the one question at
//! a time are what shelling out to any provider costs, so they are written
//! once, over the seam, and an adapter inherits them.

use std::io::BufRead;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crate::collect::agents::Agents;
use crate::collect::run::{FailureKind, LeftRunning, RunFailure};
use crate::model::types::PaneKey;

/// How long the tail waits on the provider before saying the pane could not
/// be read.
///
/// A liveness backstop rather than a latency budget: a provider is a process
/// on this machine and a healthy one answers in milliseconds. What this
/// bounds is what the band under the forest says, and nothing else — no
/// thread that reads keys or draws waits on it, so `q` and `^C` are answered
/// while a read is still outstanding.
const PATIENCE: Duration = Duration::from_secs(2);

/// Reading a pane, and focusing it — everything the tail asks of the provider.
///
/// Asking is the whole of it: neither of these waits for what it asked, and
/// the answer arrives later as an [`Answer`]. That is what keeps the provider
/// off the thread that reads keys, and it is a seam as well as a thread, so
/// the loop can be driven over a provider that answers whatever a test needs
/// it to, including nothing.
pub trait Panes {
    fn read(&self, pane: &PaneKey, lines: u16);

    /// Bring a pane to the front. The only write `bdi` makes to an agent provider.
    fn focus(&self, pane: &PaneKey);

    /// Be told when `pane` draws, starting with once for how it stands, until
    /// the next `watch` or `unwatch`. However much it draws before the next
    /// `read`, that is told once.
    fn watch(&self, pane: &PaneKey);

    fn unwatch(&self);

    /// No pane is wanted until the next `read`, so the provider lets go of
    /// whatever it kept open to read one with.
    fn done_reading(&self);
}

/// What the provider said, and which pane it said it about.
///
/// The pane is carried back because the selection moves while the provider is
/// answering: an answer about a pane the reader has already left is dropped,
/// and nothing but the pane's own name in the answer can say that it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Read {
        pane: PaneKey,
        read: Result<Vec<String>, RunFailure>,
    },
    Focused {
        pane: PaneKey,
        focused: Result<(), RunFailure>,
    },
    /// A pane being watched has drawn.
    Drew { pane: PaneKey },
    /// A pane that was to be watched is not, or is no longer: the provider
    /// cannot say when it draws, or has stopped saying.
    Unwatched { pane: PaneKey },
}

/// What the tail asks the provider for.
enum Job {
    Read {
        pane: PaneKey,
        lines: u16,
    },
    Focus {
        pane: PaneKey,
    },
    /// Asked in turn with the reads, so a read asked for before it cannot
    /// leave open what it has let go of. Nothing comes back.
    DoneReading,
}

/// What came back. The two arms are kept apart so a reply that outstayed its
/// welcome cannot be read as the answer to the next question.
enum Done {
    Read(Result<Vec<String>, RunFailure>),
    Focus(Result<(), RunFailure>),
}

/// The provider, asked aside: on threads of its own, so nothing the reader is
/// sitting in front of waits on it.
///
/// Two threads, and each has one job. One asks the provider and blocks in it
/// for as long as the provider takes. The other is the one that waits
/// `PATIENCE` for that answer and gives up on it: asking is a send, and what
/// comes back arrives wherever `answers` goes.
///
/// One question at a time, on both. A question that outstays `PATIENCE` is
/// not abandoned — its answer is thrown away when it finally arrives — and
/// none is asked while one is still out, so a provider that has stopped
/// answering costs one waiting thread rather than one per poll.
///
/// A pane being watched is heard on a thread of its own, since what it draws
/// arrives whenever it draws it.
pub struct Aside {
    wanted: Sender<Job>,
    begin_watching: Box<dyn Fn(PaneKey, Watch) + Send>,
    watch: Watch,
}

/// The one watch standing, shared with the thread that hears it.
#[derive(Clone, Default)]
struct Watch(Arc<Mutex<Standing>>);

#[derive(Default)]
struct Standing {
    /// Which watch stands. A thread hearing any other has been superseded.
    turn: u64,
    held: Option<LeftRunning>,
    /// Whether the tail has been told of a draw it has not yet read.
    told: bool,
}

impl Watch {
    fn standing(&self) -> MutexGuard<'_, Standing> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// End whatever watch stands, and hand back the turn of the next.
    fn next_turn(&self) -> u64 {
        let mut standing = self.standing();
        standing.held = None;
        standing.told = false;
        standing.turn += 1;
        standing.turn
    }

    /// Hold `running` for as long as `turn` stands, or stop it where that
    /// watch has already ended. Hands back what it prints.
    fn holds(&self, turn: u64, mut running: LeftRunning) -> Option<Box<dyn BufRead + Send>> {
        let mut standing = self.standing();
        if standing.turn != turn {
            return None;
        }
        let prints = running.prints.take();
        standing.held = Some(running);
        prints
    }

    /// The pane of `turn` drew. Whether the tail is to be told, or nothing
    /// where that watch has ended.
    fn drew(&self, turn: u64) -> Option<bool> {
        let mut standing = self.standing();
        (standing.turn == turn).then(|| !std::mem::replace(&mut standing.told, true))
    }

    /// The pane is about to be read, so what it draws from here on is news.
    fn reading(&self) {
        self.standing().told = false;
    }

    /// Let go of what the watch of `turn` held, which has ended by itself.
    /// Whether that watch still stood.
    fn ended(&self, turn: u64) -> bool {
        let mut standing = self.standing();
        let stood = standing.turn == turn;
        if stood {
            standing.held = None;
        }
        stood
    }
}

/// Watch `pane`, and say when it has drawn until `turn` is over.
fn hear<A: From<Answer>>(
    provider: &dyn Agents,
    pane: &PaneKey,
    (watch, turn): (&Watch, u64),
    to: &Sender<A>,
) {
    let mut prints = provider
        .watch(pane)
        .and_then(|running| watch.holds(turn, running));
    while let Some(prints) = &mut prints {
        if !matches!(prints.skip_until(b'\n'), Ok(read) if read > 0) {
            break;
        }
        let Some(news) = watch.drew(turn) else {
            return;
        };
        if news
            && to
                .send(A::from(Answer::Drew { pane: pane.clone() }))
                .is_err()
        {
            return;
        }
    }
    if watch.ended(turn) {
        let _ = to.send(A::from(Answer::Unwatched { pane: pane.clone() }));
    }
}

impl Aside {
    /// Start the provider's threads, with every answer sent on to `answers`.
    pub fn new<P, A>(provider: P, answers: Sender<A>) -> Self
    where
        P: Agents + 'static,
        A: From<Answer> + Send + 'static,
    {
        Self::waiting(provider, answers, PATIENCE)
    }

    fn waiting<P, A>(provider: P, answers: Sender<A>, patience: Duration) -> Self
    where
        P: Agents + 'static,
        A: From<Answer> + Send + 'static,
    {
        let (wanted, wants) = mpsc::channel();
        let (asking, asked) = mpsc::channel();
        let (answered, done) = mpsc::channel();

        let unanswered = no_answer(provider.name());
        let provider = Arc::new(provider);
        let watched = Arc::clone(&provider);
        let drawing = answers.clone();
        thread::spawn(move || {
            work(&*provider, &asked, &answered);
            provider.done_reading();
        });
        thread::spawn(move || {
            ask(
                &wants,
                &mut Patience {
                    asking,
                    done,
                    patience,
                    outstanding: 0,
                    has_read: false,
                    unanswered,
                },
                &answers,
            );
        });

        let begin_watching = Box::new(move |pane: PaneKey, watch: Watch| {
            let turn = watch.next_turn();
            let (provider, to) = (Arc::clone(&watched), drawing.clone());
            thread::spawn(move || hear(&*provider, &pane, (&watch, turn), &to));
        });

        Self {
            wanted,
            begin_watching,
            watch: Watch::default(),
        }
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        self.watch.next_turn();
    }
}

/// How long the provider gets, what is still owed from the last time it was
/// asked, and what `bdi` says when it never answers.
struct Patience {
    asking: Sender<Job>,
    done: Receiver<Done>,
    patience: Duration,
    outstanding: usize,
    /// Whether the provider has been asked to read since it last let go.
    has_read: bool,
    unanswered: RunFailure,
}

impl Patience {
    /// Ask the provider one thing and wait `PATIENCE` for it.
    fn waited(&mut self, job: Job) -> Option<Done> {
        while self.outstanding > 0 && self.done.try_recv().is_ok() {
            self.outstanding -= 1;
        }
        let reads = matches!(job, Job::Read { .. });
        if self.outstanding > 0 || self.asking.send(job).is_err() {
            return None;
        }
        self.has_read |= reads;

        self.outstanding = 1;
        let answer = self.done.recv_timeout(self.patience).ok();
        self.outstanding = usize::from(answer.is_none());
        answer
    }

    /// The same, as the answer the tail is owed either way, where it is owed
    /// one. A question the provider did not answer in time is answered here
    /// instead, because the band under the forest is drawn whatever the
    /// provider does.
    fn answer(&mut self, job: Job) -> Option<Answer> {
        Some(match job {
            Job::DoneReading => {
                if std::mem::take(&mut self.has_read) {
                    let _ = self.asking.send(job);
                }
                return None;
            }
            Job::Read { pane, lines } => {
                let read = match self.waited(Job::Read {
                    pane: pane.clone(),
                    lines,
                }) {
                    Some(Done::Read(read)) => read,
                    _ => Err(self.unanswered.clone()),
                };
                Answer::Read { pane, read }
            }
            Job::Focus { pane } => {
                let focused = match self.waited(Job::Focus { pane: pane.clone() }) {
                    Some(Done::Focus(focused)) => focused,
                    _ => Err(self.unanswered.clone()),
                };
                Answer::Focused { pane, focused }
            }
        })
    }
}

/// Put the tail's questions to the provider, one at a time, until it stops
/// asking or there is nobody left to tell.
fn ask<A: From<Answer>>(wants: &Receiver<Job>, patience: &mut Patience, to: &Sender<A>) {
    while let Ok(job) = wants.recv() {
        let Some(answer) = patience.answer(job) else {
            continue;
        };
        if to.send(A::from(answer)).is_err() {
            return;
        }
    }
}

/// What `bdi` says happened when the provider said nothing at all.
///
/// `detail` never reaches the screen — the phrases do — so this says what a
/// reader of the code needs and not what a reader of the screen does.
fn no_answer(provider: &str) -> RunFailure {
    RunFailure {
        kind: FailureKind::Unavailable,
        program: provider.to_string(),
        detail: format!("{provider} did not answer in time"),
        unreadable: None,
        ran: None,
    }
}

/// Put the questions to the provider until the tail stops asking.
fn work(provider: &dyn Agents, asked: &Receiver<Job>, to: &Sender<Done>) {
    while let Ok(job) = asked.recv() {
        let done = match job {
            Job::Read { pane, lines } => Done::Read(provider.read(&pane, lines)),
            Job::Focus { pane } => Done::Focus(provider.focus(&pane)),
            Job::DoneReading => {
                provider.done_reading();
                continue;
            }
        };
        if to.send(done).is_err() {
            return;
        }
    }
}

impl Panes for Aside {
    fn read(&self, pane: &PaneKey, lines: u16) {
        self.watch.reading();
        let _ = self.wanted.send(Job::Read {
            pane: pane.clone(),
            lines,
        });
    }

    fn focus(&self, pane: &PaneKey) {
        let _ = self.wanted.send(Job::Focus { pane: pane.clone() });
    }

    fn watch(&self, pane: &PaneKey) {
        (self.begin_watching)(pane.clone(), self.watch.clone());
    }

    fn unwatch(&self) {
        self.watch.next_turn();
    }

    fn done_reading(&self) {
        let _ = self.wanted.send(Job::DoneReading);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::agents::testing::Asked;
    use crate::model::types::testing::key;
    use crate::model::types::Pane;
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// Long enough that waiting past it means the answer is never coming.
    /// Never asserted against — what it does is turn a test that would hang
    /// into one that fails and says what it was owed.
    const LONG_ENOUGH: Duration = Duration::from_secs(30);

    /// What a provider that never answers calls itself.
    const WEDGED: &str = "a wedged provider";

    /// How long a test that wants the tail to give up lets it wait. Wide
    /// enough that a busy machine does not make a quick provider late, and
    /// short enough that a test waiting it out is over at once.
    const SHORT_PATIENCE: Duration = Duration::from_millis(100);

    /// A provider asked aside, and the answers it sends back.
    fn asking<P: Agents + 'static>(provider: P) -> (Aside, Receiver<Answer>) {
        let (answered, answers) = mpsc::channel();
        (Aside::new(provider, answered), answers)
    }

    /// The same, for a tail that gives up on the provider after `patience`.
    fn asking_for<P: Agents + 'static>(
        provider: P,
        patience: Duration,
    ) -> (Aside, Receiver<Answer>) {
        let (answered, answers) = mpsc::channel();
        (Aside::waiting(provider, answered, patience), answers)
    }

    /// The next answer, or a failure saying none came.
    fn answer(answers: &Receiver<Answer>) -> Answer {
        answers
            .recv_timeout(LONG_ENOUGH)
            .expect("the provider answers every question it is asked, in time or not")
    }

    /// The lines an answer about a read carries.
    fn read(answer: Answer) -> Result<Vec<String>, RunFailure> {
        match answer {
            Answer::Read { read, .. } => read,
            other => panic!("a read was asked for and this came back: {other:?}"),
        }
    }

    /// A provider that answers every read with the same lines, and remembers
    /// what it was asked.
    struct Echo {
        said: Vec<String>,
        asked: Arc<Mutex<Vec<Asked>>>,
        late: AtomicBool,
    }

    impl Echo {
        fn saying(said: &[&str]) -> (Self, Arc<Mutex<Vec<Asked>>>) {
            let asked = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    said: said.iter().map(|line| (*line).to_string()).collect(),
                    asked: Arc::clone(&asked),
                    late: AtomicBool::new(false),
                },
                asked,
            )
        }

        /// The same, except that the first answer arrives long after the tail
        /// gave up waiting for it.
        fn saying_late(said: &[&str]) -> (Self, Arc<Mutex<Vec<Asked>>>) {
            let (echo, asked) = Self::saying(said);
            (
                Self {
                    late: AtomicBool::new(true),
                    ..echo
                },
                asked,
            )
        }

        fn note(&self, question: Asked) {
            self.asked
                .lock()
                .expect("no test panics holding this")
                .push(question);
            if self.late.swap(false, Ordering::SeqCst) {
                thread::sleep(SHORT_PATIENCE * 2);
            }
        }
    }

    impl Agents for Echo {
        fn name(&self) -> &'static str {
            "an echoing provider"
        }

        fn sessions(&self) -> Result<Vec<String>, RunFailure> {
            panic!("the tail asks a provider to read and to focus, never for its sessions")
        }

        fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
            panic!("the tail asks a provider to read and to focus, never to list")
        }

        fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
            self.note(Asked::Read {
                pane: pane.clone(),
                lines,
            });
            Ok(self.said.clone())
        }

        fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
            self.note(Asked::Focus { pane: pane.clone() });
            Ok(())
        }
    }

    /// A provider that takes every question and answers none of them.
    struct Wedged;

    impl Agents for Wedged {
        fn name(&self) -> &'static str {
            WEDGED
        }

        fn sessions(&self) -> Result<Vec<String>, RunFailure> {
            panic!("the tail asks a provider to read and to focus, never for its sessions")
        }

        fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
            panic!("the tail asks a provider to read and to focus, never to list")
        }

        fn read(&self, _pane: &PaneKey, _lines: u16) -> Result<Vec<String>, RunFailure> {
            thread::sleep(Duration::from_secs(60));
            Ok(Vec::new())
        }

        fn focus(&self, _pane: &PaneKey) -> Result<(), RunFailure> {
            thread::sleep(Duration::from_secs(60));
            Ok(())
        }
    }

    /// A provider whose panes draw what the test writes, and which says when
    /// each of its watches is stopped.
    struct Drawing {
        /// Each watch in turn: what it is drawn from, or nothing where the
        /// provider cannot watch the pane.
        watches: Mutex<Vec<Option<UnixStream>>>,
        stopped: Sender<()>,
    }

    struct SaysItStopped(Sender<()>);

    impl Drop for SaysItStopped {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    impl Agents for Drawing {
        fn name(&self) -> &'static str {
            "a provider whose panes draw"
        }

        fn sessions(&self) -> Result<Vec<String>, RunFailure> {
            panic!("nothing here asks for the sessions")
        }

        fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
            panic!("nothing here asks for the panes")
        }

        fn read(&self, _pane: &PaneKey, _lines: u16) -> Result<Vec<String>, RunFailure> {
            Ok(Vec::new())
        }

        fn focus(&self, _pane: &PaneKey) -> Result<(), RunFailure> {
            panic!("nothing here focuses a pane")
        }

        fn watch(&self, _pane: &PaneKey) -> Option<LeftRunning> {
            let drawn = self.watches.lock().unwrap().remove(0)?;
            Some(LeftRunning::printing(
                BufReader::new(drawn),
                SaysItStopped(self.stopped.clone()),
            ))
        }
    }

    /// A tail over `watches` panes that draw, what draws on each, its
    /// answers, and word of each watch stopped.
    fn drawing(watches: usize) -> (Aside, Vec<UnixStream>, Receiver<Answer>, Receiver<()>) {
        let (draws, drawn): (Vec<_>, Vec<_>) = (0..watches)
            .map(|_| UnixStream::pair().expect("a pair of sockets"))
            .map(|(draws, drawn)| (draws, Some(drawn)))
            .unzip();
        let (stopped, stops) = mpsc::channel();
        let (panes, answers) = asking(Drawing {
            watches: Mutex::new(drawn),
            stopped,
        });
        (panes, draws, answers, stops)
    }

    fn drew(pane: &str) -> Answer {
        Answer::Drew { pane: key(pane) }
    }

    #[test]
    fn a_pane_being_watched_is_said_to_have_drawn_since_each_read() {
        let (panes, mut draws, answers, _stops) = drawing(1);

        panes.watch(&key("w:p1"));
        draws[0].write_all(b"a frame\n").unwrap();
        assert_eq!(answer(&answers), drew("w:p1"));

        panes.read(&key("w:p1"), 6);
        assert_eq!(read(answer(&answers)), Ok(Vec::new()));
        draws[0].write_all(b"another\n").unwrap();
        assert_eq!(answer(&answers), drew("w:p1"));
    }

    /// A tail that is slow to read is not left a queue of draws to get
    /// through before the next key.
    #[test]
    fn a_pane_that_draws_on_and_on_is_said_to_have_drawn_once_until_it_is_read() {
        let (panes, mut draws, answers, _stops) = drawing(1);

        panes.watch(&key("w:p1"));
        draws[0]
            .write_all(b"a frame\nanother\nand another\n")
            .unwrap();
        drop(draws);

        assert_eq!(answer(&answers), drew("w:p1"));
        assert_eq!(answer(&answers), Answer::Unwatched { pane: key("w:p1") });
    }

    /// What was watching is let go of as well, or it would be left unreaped
    /// for as long as the band stays on its pane.
    #[test]
    fn a_watch_that_ends_by_itself_is_said_to_have_and_is_let_go() {
        let (panes, draws, answers, stops) = drawing(1);

        panes.watch(&key("w:p1"));
        drop(draws);

        assert_eq!(answer(&answers), Answer::Unwatched { pane: key("w:p1") });
        assert_eq!(stops.try_recv(), Ok(()));
    }

    #[test]
    fn a_pane_the_provider_cannot_watch_is_said_to_be_unwatched() {
        let (panes, _asked) = Echo::saying(&[]);
        let (panes, answers) = asking(panes);

        panes.watch(&key("w:p1"));

        assert_eq!(answer(&answers), Answer::Unwatched { pane: key("w:p1") });
    }

    /// One watch at a time: beginning another stops the last, and so does
    /// ending it and the tail going. A watch stopped says nothing of ending.
    #[test]
    fn a_watch_is_stopped_by_the_next_by_ending_it_and_by_the_tail_going() {
        let (panes, mut draws, answers, stops) = drawing(3);
        let mut watched = |at: usize, pane: &str| {
            panes.watch(&key(pane));
            draws[at].write_all(b"a frame\n").unwrap();
            assert_eq!(answer(&answers), drew(pane));
        };

        watched(0, "w:p1");
        watched(1, "w:p2");
        stops.recv_timeout(LONG_ENOUGH).expect("the first stopped");

        panes.unwatch();
        stops.recv_timeout(LONG_ENOUGH).expect("the second stopped");

        watched(2, "w:p3");
        drop(panes);
        stops.recv_timeout(LONG_ENOUGH).expect("the third stopped");
        assert_eq!(answers.try_iter().collect::<Vec<_>>(), []);
    }

    /// A provider that says what it is asked as it is asked it, and takes a
    /// while over every read.
    struct Keeping(Sender<&'static str>);

    impl Agents for Keeping {
        fn name(&self) -> &'static str {
            "a provider that keeps something open to read with"
        }

        fn sessions(&self) -> Result<Vec<String>, RunFailure> {
            panic!("nothing here asks for the sessions")
        }

        fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
            panic!("nothing here asks for the panes")
        }

        fn read(&self, _pane: &PaneKey, _lines: u16) -> Result<Vec<String>, RunFailure> {
            thread::sleep(SHORT_PATIENCE * 2);
            let _ = self.0.send("read");
            Ok(Vec::new())
        }

        fn focus(&self, _pane: &PaneKey) -> Result<(), RunFailure> {
            panic!("nothing here focuses a pane")
        }

        fn done_reading(&self) {
            let _ = self.0.send("done reading");
        }
    }

    /// The provider lets go after the read that was out, even one the tail
    /// has given up on, since that read may yet open something.
    #[test]
    fn a_provider_nobody_reads_through_lets_go_once_the_read_that_was_out_is_done() {
        let (said, says) = mpsc::channel();
        let (panes, answers) = asking_for(Keeping(said), SHORT_PATIENCE);

        panes.read(&key("w:p1"), 6);
        panes.done_reading();

        assert!(read(answer(&answers)).is_err(), "the read outstayed it");
        assert_eq!(says.recv_timeout(LONG_ENOUGH), Ok("read"));
        assert_eq!(says.recv_timeout(LONG_ENOUGH), Ok("done reading"));
    }

    /// Moving through the forest is done with reading at every row, and a
    /// provider that has stopped answering is not left all of them to do.
    #[test]
    fn a_provider_is_told_once_that_nobody_reads_until_it_is_read_again() {
        let (said, says) = mpsc::channel();
        let (panes, answers) = asking(Keeping(said));

        for _ in 0..2 {
            panes.read(&key("w:p1"), 6);
            assert_eq!(read(answer(&answers)), Ok(Vec::new()));
            panes.done_reading();
            panes.done_reading();
        }
        drop(panes);

        assert_eq!(
            says.iter().collect::<Vec<_>>(),
            [
                "read",
                "done reading",
                "read",
                "done reading",
                "done reading"
            ],
            "the last is the tail going"
        );
    }

    /// The collection holds the same provider, so the tail going does not
    /// drop it.
    #[test]
    fn a_provider_lets_go_when_the_tail_goes() {
        let (said, says) = mpsc::channel();
        let provider = Arc::new(Keeping(said));
        let (panes, _answers) = asking(Arc::clone(&provider));

        drop(panes);

        assert_eq!(says.recv_timeout(LONG_ENOUGH), Ok("done reading"));
    }

    /// What the provider was asked, in order.
    fn questions(asked: &Arc<Mutex<Vec<Asked>>>) -> Vec<Asked> {
        asked.lock().expect("the worker is done with it").clone()
    }

    fn a_read_of(pane: &str, lines: u16) -> Asked {
        Asked::Read {
            pane: key(pane),
            lines,
        }
    }

    #[test]
    fn a_read_asks_the_provider_for_what_is_on_the_pane_now() {
        let (echo, asked) = Echo::saying(&["one line", "and another"]);
        let (panes, answers) = asking(echo);

        panes.read(&key("w:p1"), 6);

        assert_eq!(
            answer(&answers),
            Answer::Read {
                pane: key("w:p1"),
                read: Ok(vec!["one line".to_string(), "and another".to_string()]),
            }
        );
        assert_eq!(questions(&asked), [a_read_of("w:p1", 6)]);
    }

    #[test]
    fn a_focus_is_the_one_thing_bdi_writes() {
        let (echo, asked) = Echo::saying(&[]);
        let (panes, answers) = asking(echo);

        panes.focus(&key("w:p1"));

        assert_eq!(
            answer(&answers),
            Answer::Focused {
                pane: key("w:p1"),
                focused: Ok(()),
            }
        );
        assert_eq!(questions(&asked), [Asked::Focus { pane: key("w:p1") }]);
    }

    /// A provider that never answers must not leave the tail waiting on it for
    /// ever: the band under the forest says what it is waiting for while a
    /// read is out, and it must go on to say the pane could not be read.
    #[test]
    fn a_provider_that_never_answers_is_waited_on_only_so_long() {
        let (panes, answers) = asking_for(Wedged, SHORT_PATIENCE);
        let started = std::time::Instant::now();

        panes.read(&key("w:p1"), 6);
        assert_eq!(
            read(answer(&answers)).map_err(|f| f.kind),
            Err(FailureKind::Unavailable)
        );
        assert!(
            started.elapsed() < SHORT_PATIENCE * 3,
            "the read waited {:?}",
            started.elapsed()
        );

        let again = std::time::Instant::now();
        panes.read(&key("w:p1"), 6);
        assert!(read(answer(&answers)).is_err());
        assert!(
            again.elapsed() < SHORT_PATIENCE,
            "a question is not asked while one is still out, so the second read did not wait again"
        );
    }

    /// The provider a question outstayed is the one named in what the tail is
    /// told instead, so the failure a reader of the code finds says which of
    /// them went quiet rather than naming whichever one was written down.
    #[test]
    fn an_unanswered_question_is_answered_against_the_provider_that_owed_it() {
        let (panes, answers) = asking_for(Wedged, SHORT_PATIENCE);

        panes.read(&key("w:p1"), 6);

        let failure = read(answer(&answers)).expect_err("a wedged provider answers nothing");
        assert_eq!(failure.program, WEDGED);
        assert!(
            failure.detail.contains(WEDGED),
            "the failure does not say who owed the answer: {failure:?}"
        );
    }

    /// An answer that came too late must cost the tail that one reading and
    /// no more. The late reply is thrown away before the next question is
    /// asked, so the pane is read again once the provider has caught up; were
    /// it left standing, every later ask would short-circuit and the pane
    /// would stop updating for the rest of the session with nothing to say it
    /// had.
    #[test]
    fn the_tail_reads_again_after_a_read_that_timed_out() {
        let (echo, asked) = Echo::saying_late(&["back from the dead"]);
        let (panes, answers) = asking_for(echo, SHORT_PATIENCE);

        panes.read(&key("w:p1"), 6);
        assert_eq!(
            read(answer(&answers)).map_err(|f| f.kind),
            Err(FailureKind::Unavailable),
            "the first answer outstays the patience"
        );

        // Nothing is asked while a question is still out, so the tail asks
        // again on each refresh tick until the late answer has landed and
        // been drained. A tail that never recovers never leaves this loop.
        let gave_up_at = std::time::Instant::now() + LONG_ENOUGH;
        let read = loop {
            panes.read(&key("w:p1"), 6);
            match read(answer(&answers)) {
                Ok(read) => break read,
                Err(failure) => assert!(
                    std::time::Instant::now() < gave_up_at,
                    "the tail never read the pane again: {failure:?}"
                ),
            }
            thread::sleep(Duration::from_millis(20));
        };

        assert_eq!(read, ["back from the dead"]);
        assert_eq!(
            questions(&asked),
            [a_read_of("w:p1", 6), a_read_of("w:p1", 6)],
            "the second reading came from the provider, not from the answer to the first"
        );
    }

    /// Every answer says which pane it is about, so the tail can drop one
    /// about a pane the reader has already moved off.
    #[test]
    fn an_answer_names_the_pane_it_is_about() {
        let (echo, _) = Echo::saying(&[]);
        let (panes, answers) = asking(echo);

        panes.read(&key("w:p1"), 6);
        panes.focus(&key("w:p2"));

        assert!(matches!(answer(&answers), Answer::Read { pane, .. } if pane == key("w:p1")));
        assert!(matches!(answer(&answers), Answer::Focused { pane, .. } if pane == key("w:p2")));
    }
}
