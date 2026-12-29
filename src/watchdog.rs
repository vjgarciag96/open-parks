//! Tells the site's owner when the status stops refreshing, and again once it
//! refreshes, since the page and the bot keep serving the last status fetched.

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::core::clock::Clock;
use crate::park::schedule;
use crate::sigma::Latest;

/// Whoever looks after the site.
pub trait Owner: Send + 'static {
    /// Whether the message was sent, so an unsent one is sent again.
    fn tell(&self, message: &str) -> impl Future<Output = bool> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    /// No status fetched since `since`.
    Stale {
        since: Timestamp,
        ever_fetched: bool,
    },
    Refreshing,
}

impl Alert {
    pub fn message(&self) -> String {
        match self {
            Alert::Stale {
                since,
                ever_fetched: true,
            } => format!(
                "⚠️ retiroabierto.es hasn't refreshed Retiro's status since {}, Madrid time. \
                 The site and the bot still show that status. \
                 The server's logs say why fetching from SIGMA fails.",
                in_madrid(*since)
            ),
            Alert::Stale {
                since,
                ever_fetched: false,
            } => format!(
                "⚠️ retiroabierto.es hasn't fetched Retiro's status since it started at {}, \
                 Madrid time. The server's logs say why fetching from SIGMA fails.",
                in_madrid(*since)
            ),
            Alert::Refreshing => "✅ retiroabierto.es is refreshing Retiro's status again.".into(),
        }
    }
}

fn in_madrid(timestamp: Timestamp) -> String {
    timestamp
        .to_zoned(schedule::madrid())
        .strftime("%-d %b at %H:%M")
        .to_string()
}

/// Which alert is due, given the one last sent.
#[derive(Debug)]
pub struct Watchdog {
    stale_after: SignedDuration,
    started_at: Timestamp,
    stale_sent: bool,
}

impl Watchdog {
    pub fn new(stale_after: SignedDuration, started_at: Timestamp) -> Self {
        Self {
            stale_after,
            started_at,
            stale_sent: false,
        }
    }

    pub fn due(&self, latest: &Latest, now: Timestamp) -> Option<Alert> {
        let (since, ever_fetched) = match latest {
            Ok(fetched) => (fetched.fetched_at, true),
            Err(_) => (self.started_at, false),
        };
        let stale = now.duration_since(since) > self.stale_after;
        match (stale, self.stale_sent) {
            (true, false) => Some(Alert::Stale {
                since,
                ever_fetched,
            }),
            (false, true) => Some(Alert::Refreshing),
            _ => None,
        }
    }

    pub fn sent(&mut self, alert: Alert) {
        self.stale_sent = matches!(alert, Alert::Stale { .. });
    }
}

/// Checks every `check_every` until the status's sender is dropped.
pub fn start(
    latest: watch::Receiver<Latest>,
    owner: impl Owner,
    clock: impl Clock,
    check_every: Duration,
    stale_after: SignedDuration,
) -> JoinHandle<()> {
    let mut watchdog = Watchdog::new(stale_after, clock.now());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(check_every).await;
            if latest.has_changed().is_err() {
                return;
            }
            let due = watchdog.due(&latest.borrow(), clock.now());
            if let Some(alert) = due
                && owner.tell(&alert.message()).await
            {
                watchdog.sent(alert);
            }
        }
    })
}
