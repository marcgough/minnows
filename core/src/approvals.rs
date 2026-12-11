//! Who decides: every action the remote side asks for passes through here.
//!
//! Tier 0 runs without asking. Tier 1 asks once, and the user may let that
//! kind of action run for the rest of the session. Tier 2 asks every time.
//! Only one question is on screen at a time; the rest wait their turn. A
//! question nobody answers is a no.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::oneshot;

/// How long a question stays on screen before it counts as a no.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(120);
/// A session approval lapses when it has not been used for this long.
const SESSION_IDLE: Duration = Duration::from_secs(30 * 60);
/// After a no, the very same request is refused without asking for this long,
/// so the remote side cannot keep asking until someone gives in.
const NO_MEANS_NO: Duration = Duration::from_secs(120);
/// After a no, anything else of the same kind is refused without asking for
/// this long, so a slightly changed request cannot be pushed straight back in.
const COOL_OFF: Duration = Duration::from_secs(30);
/// At most this many questions wait behind the one on screen.
const MAX_WAITING: usize = 5;

/// What the approval window shows. It is the real thing, never a summary.
#[derive(Clone, Serialize)]
pub struct Ask {
    /// Who is asking: the name of the key that connected.
    pub who: String,
    /// One line, e.g. "Run a command" or "Change a file".
    pub what: String,
    /// The shared folder (project) it belongs to.
    pub project: String,
    /// The exact command with every argument, or the exact file path.
    pub exact: String,
    /// The folder it runs in or writes to, as a real path on this PC.
    pub folder: String,
    /// Anything else worth knowing, e.g. "Replaces a file of 2,140 bytes".
    pub note: String,
    pub tier: u8,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    Once,
    Session,
    Deny,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    /// Tier 0: no question.
    Free,
    /// Tier 1, already approved for this session.
    Session,
    ApprovedOnce,
    ApprovedForSession,
    Denied,
    TimedOut,
    /// Refused without asking, because the same request was just turned down.
    AlreadyRefused,
    /// Refused without asking, because a request of this kind was just turned down.
    CoolingOff,
    /// Refused without asking, because too many questions are waiting.
    Busy,
}

impl Outcome {
    pub fn allowed(self) -> bool {
        matches!(
            self,
            Self::Free | Self::Session | Self::ApprovedOnce | Self::ApprovedForSession
        )
    }

    /// How the audit log words it.
    pub fn words(self) -> &'static str {
        match self {
            Self::Free => "no approval needed",
            Self::Session => "approved earlier for this session",
            Self::ApprovedOnce => "approved once",
            Self::ApprovedForSession => "approved for this session",
            Self::Denied => "denied",
            Self::TimedOut => "not answered in time, so denied",
            Self::AlreadyRefused => "refused without asking: the same request was just turned down",
            Self::CoolingOff => {
                "refused without asking: a request like it was just turned down; wait 30 seconds"
            }
            Self::Busy => "refused without asking: too many questions are already waiting",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Pending {
    pub id: u64,
    #[serde(flatten)]
    pub ask: Ask,
    /// Whether "for this session" may be offered.
    pub session_offered: bool,
    pub seconds_left: u64,
    /// How many more are waiting behind this one.
    pub waiting: usize,
}

struct Current {
    id: u64,
    ask: Ask,
    session_offered: bool,
    deadline: Instant,
    reply: Option<oneshot::Sender<Answer>>,
}

#[derive(Default)]
struct Inner {
    current: Option<Current>,
    next_id: u64,
    waiting: usize,
    /// Kind of action -> when its session approval was last used.
    session: HashMap<String, Instant>,
    /// Exact request -> when it was turned down.
    refused: HashMap<String, Instant>,
    /// Kind of action -> when one of that kind was last turned down.
    cooling: HashMap<String, Instant>,
    every_time: bool,
}

pub struct Approvals {
    turn: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
    /// Called with `true` when a question appears and `false` when none is left.
    show: Box<dyn Fn(bool) + Send + Sync>,
}

impl Approvals {
    pub fn new(show: impl Fn(bool) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            turn: tokio::sync::Mutex::new(()),
            inner: Mutex::default(),
            show: Box::new(show),
        })
    }

    /// Decide whether an action may go ahead, asking the user if its tier
    /// needs it. `kind` names the class a session approval covers; `ask.exact`
    /// identifies this one request.
    pub async fn check(&self, kind: &str, ask: Ask) -> Outcome {
        let tier = ask.tier;
        if tier == 0 {
            return Outcome::Free;
        }
        let refusal_key = format!("{kind}\n{}", ask.exact);
        {
            let mut inner = self.inner.lock().unwrap();
            let now = Instant::now();
            inner
                .refused
                .retain(|_, at| now.duration_since(*at) < NO_MEANS_NO);
            inner
                .cooling
                .retain(|_, at| now.duration_since(*at) < COOL_OFF);
            inner
                .session
                .retain(|_, at| now.duration_since(*at) < SESSION_IDLE);
            if inner.refused.contains_key(&refusal_key) {
                return Outcome::AlreadyRefused;
            }
            if inner.cooling.contains_key(kind) {
                return Outcome::CoolingOff;
            }
            if tier == 1 && !inner.every_time {
                if let Some(used) = inner.session.get_mut(kind) {
                    *used = now;
                    return Outcome::Session;
                }
            }
            let queued = inner.waiting + usize::from(inner.current.is_some());
            if queued > MAX_WAITING {
                return Outcome::Busy;
            }
            inner.waiting += 1;
        }

        // One question at a time. Waiting in line has a limit too.
        let Ok(_turn) = tokio::time::timeout(ANSWER_WITHIN, self.turn.lock()).await else {
            self.inner.lock().unwrap().waiting -= 1;
            return Outcome::TimedOut;
        };
        let (reply, answer) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            inner.waiting -= 1;
            // It may have been approved for the session, or a request of its
            // kind turned down, while this one waited.
            let early = if inner.cooling.contains_key(kind) {
                Some(Outcome::CoolingOff)
            } else if tier == 1 && !inner.every_time && inner.session.contains_key(kind) {
                Some(Outcome::Session)
            } else {
                None
            };
            if let Some(outcome) = early {
                let last = inner.waiting == 0;
                drop(inner);
                if last {
                    (self.show)(false);
                }
                return outcome;
            }
            inner.next_id += 1;
            inner.current = Some(Current {
                id: inner.next_id,
                session_offered: tier == 1 && !inner.every_time,
                ask,
                deadline: Instant::now() + ANSWER_WITHIN,
                reply: Some(reply),
            });
        }
        (self.show)(true);

        let answer = tokio::time::timeout(ANSWER_WITHIN, answer).await;
        let outcome = {
            let mut inner = self.inner.lock().unwrap();
            let session_offered = inner
                .current
                .take()
                .map(|c| c.session_offered)
                .unwrap_or(false);
            match answer {
                Ok(Ok(Answer::Session)) if session_offered => {
                    inner.session.insert(kind.to_string(), Instant::now());
                    Outcome::ApprovedForSession
                }
                Ok(Ok(Answer::Once | Answer::Session)) => Outcome::ApprovedOnce,
                Ok(Ok(Answer::Deny)) | Ok(Err(_)) => Outcome::Denied,
                Err(_) => Outcome::TimedOut,
            }
        };
        if !outcome.allowed() {
            let mut inner = self.inner.lock().unwrap();
            inner.refused.insert(refusal_key, Instant::now());
            inner.cooling.insert(kind.to_string(), Instant::now());
        }
        if self.inner.lock().unwrap().waiting == 0 {
            (self.show)(false);
        }
        outcome
    }

    /// The question on screen now, if any.
    pub fn pending(&self) -> Option<Pending> {
        let inner = self.inner.lock().unwrap();
        inner.current.as_ref().map(|c| Pending {
            id: c.id,
            ask: c.ask.clone(),
            session_offered: c.session_offered,
            seconds_left: c
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs(),
            waiting: inner.waiting,
        })
    }

    /// The user's answer to question `id`. An answer to any other is ignored.
    pub fn answer(&self, id: u64, answer: Answer) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(current) = inner.current.as_mut().filter(|c| c.id == id) {
            if let Some(reply) = current.reply.take() {
                let _ = reply.send(answer);
            }
        }
    }

    /// Say no to whatever is on screen (the approval window was closed).
    pub fn deny_current(&self) {
        if let Some(id) = self.pending().map(|p| p.id) {
            self.answer(id, Answer::Deny);
        }
    }

    /// Ask every time: session approvals are forgotten and no longer offered.
    pub fn set_every_time(&self, every_time: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.every_time = every_time;
        if every_time {
            inner.session.clear();
        }
    }

    /// The kinds of action approved for this session.
    pub fn session_kinds(&self) -> Vec<String> {
        let mut kinds: Vec<String> = self.inner.lock().unwrap().session.keys().cloned().collect();
        kinds.sort();
        kinds
    }

    pub fn forget_session(&self) {
        self.inner.lock().unwrap().session.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(tier: u8, exact: &str) -> Ask {
        Ask {
            who: "test".into(),
            what: "Run a command".into(),
            project: "P".into(),
            exact: exact.into(),
            folder: "C:\\p".into(),
            note: String::new(),
            tier,
        }
    }

    /// Answer each question as it appears.
    fn answering(
        approvals: &Arc<Approvals>,
        answers: Vec<Answer>,
    ) -> tokio::task::JoinHandle<Vec<bool>> {
        let approvals = approvals.clone();
        tokio::spawn(async move {
            let mut offered = Vec::new();
            for answer in answers {
                let pending = loop {
                    if let Some(p) = approvals.pending() {
                        break p;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                };
                offered.push(pending.session_offered);
                approvals.answer(pending.id, answer);
                while approvals.pending().map(|p| p.id) == Some(pending.id) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            offered
        })
    }

    #[tokio::test]
    async fn a_no_cools_off_its_kind_and_the_queue_is_capped() {
        let approvals = Approvals::new(|_| {});
        let user = answering(&approvals, vec![Answer::Deny]);
        assert_eq!(
            approvals.check("push", ask(2, "git push")).await,
            Outcome::Denied
        );
        user.await.unwrap();
        // A slightly different request of the same kind is not asked at once.
        assert_eq!(
            approvals.check("push", ask(2, "git push --force")).await,
            Outcome::CoolingOff
        );
        // Another kind is still asked.
        let user = answering(&approvals, vec![Answer::Once]);
        assert_eq!(
            approvals.check("test", ask(2, "npm test")).await,
            Outcome::ApprovedOnce
        );
        user.await.unwrap();

        // Nobody answers: one question on screen and five waiting, then the
        // next is refused without asking.
        let mut waiting = Vec::new();
        for n in 0..6 {
            let approvals = approvals.clone();
            waiting.push(tokio::spawn(async move {
                approvals.check(&format!("k{n}"), ask(2, "x")).await
            }));
        }
        while approvals.pending().map(|p| p.waiting) != Some(5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(approvals.check("extra", ask(2, "x")).await, Outcome::Busy);
        for task in waiting {
            task.abort();
        }
    }

    #[tokio::test]
    async fn tiers_ask_as_often_as_they_should() {
        let approvals = Approvals::new(|_| {});
        assert_eq!(approvals.check("a", ask(0, "x")).await, Outcome::Free);
        assert!(approvals.pending().is_none());

        // Tier 1: one question, then that kind runs for the session.
        let user = answering(&approvals, vec![Answer::Session]);
        assert_eq!(
            approvals.check("build", ask(1, "build 1")).await,
            Outcome::ApprovedForSession
        );
        assert_eq!(user.await.unwrap(), vec![true]);
        assert_eq!(
            approvals.check("build", ask(1, "build 2")).await,
            Outcome::Session
        );

        // Tier 2: a question every time, and "for this session" is not offered
        // (and is treated as once if sent anyway).
        let user = answering(&approvals, vec![Answer::Session, Answer::Once]);
        assert_eq!(
            approvals.check("deploy", ask(2, "deploy")).await,
            Outcome::ApprovedOnce
        );
        assert_eq!(
            approvals.check("deploy", ask(2, "deploy")).await,
            Outcome::ApprovedOnce
        );
        assert_eq!(user.await.unwrap(), vec![false, false]);

        // A no is remembered: the same request is not asked again straight away.
        let user = answering(&approvals, vec![Answer::Deny]);
        assert_eq!(
            approvals.check("deploy", ask(2, "deploy prod")).await,
            Outcome::Denied
        );
        user.await.unwrap();
        assert_eq!(
            approvals.check("deploy", ask(2, "deploy prod")).await,
            Outcome::AlreadyRefused
        );

        // Ask every time: the session approval is gone.
        approvals.set_every_time(true);
        let user = answering(&approvals, vec![Answer::Once]);
        assert_eq!(
            approvals.check("build", ask(1, "build 3")).await,
            Outcome::ApprovedOnce
        );
        assert_eq!(user.await.unwrap(), vec![false]);
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_means_no() {
        let approvals = Approvals::new(|_| {});
        assert_eq!(
            approvals.check("deploy", ask(2, "deploy")).await,
            Outcome::TimedOut
        );
        assert!(approvals.pending().is_none());
    }
}
