use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use open_parks::sigma::{self, FetchError, Fetched, Latest};
use open_parks::telegram::{self, BotToken, ChatId, Owner};
use open_parks::watchdog::{self, Alert, Watchdog};
use tokio::sync::watch;

use crate::support::fake_telegram::{FakeTelegram, Sent, TOKEN};
use crate::support::fixtures::fixture;
use crate::support::timeouts::GENEROUS_TIMEOUT;

const STALE_AFTER: SignedDuration = SignedDuration::from_hours(1);
const OFTEN: Duration = Duration::from_millis(10);
const OWNER: i64 = 42;

fn at(time: &str) -> Timestamp {
    time.parse().unwrap()
}

fn fetched_at(time: &str) -> Latest {
    Ok(Fetched {
        status: sigma::decode(&fixture("code_1_open.json")).unwrap(),
        fetched_at: at(time),
    })
}

fn failed() -> Latest {
    Err(FetchError::HttpStatus(StatusCode::FORBIDDEN))
}

fn watchdog() -> Watchdog {
    Watchdog::new(STALE_AFTER, at("2026-12-22T08:00:00Z"))
}

#[test]
fn nothing_is_due_while_the_status_is_fresh() {
    let due = watchdog().due(
        &fetched_at("2026-12-22T12:17:00Z"),
        at("2026-12-22T13:17:00Z"),
    );

    assert_eq!(due, None);
}

#[test]
fn a_status_older_than_the_limit_is_stale_since_it_was_fetched() {
    let due = watchdog().due(
        &fetched_at("2026-12-22T12:17:00Z"),
        at("2026-12-22T13:17:01Z"),
    );

    assert_eq!(
        due,
        Some(Alert::Stale {
            since: at("2026-12-22T12:17:00Z"),
            ever_fetched: true,
        })
    );
}

#[test]
fn with_no_status_fetched_it_is_stale_since_the_start() {
    let due = watchdog().due(&failed(), at("2026-12-22T09:00:01Z"));

    assert_eq!(
        due,
        Some(Alert::Stale {
            since: at("2026-12-22T08:00:00Z"),
            ever_fetched: false,
        })
    );
}

#[test]
fn staleness_is_told_once() {
    let mut watchdog = watchdog();
    let latest = fetched_at("2026-12-22T12:17:00Z");
    let alert = watchdog.due(&latest, at("2026-12-22T14:00:00Z")).unwrap();
    watchdog.sent(alert);

    assert_eq!(watchdog.due(&latest, at("2026-12-29T23:00:00Z")), None);
}

#[test]
fn staleness_not_sent_is_due_again() {
    let watchdog = watchdog();
    let latest = fetched_at("2026-12-22T12:17:00Z");
    watchdog.due(&latest, at("2026-12-22T14:00:00Z")).unwrap();

    assert!(watchdog.due(&latest, at("2026-12-22T14:01:00Z")).is_some());
}

#[test]
fn a_fresh_status_after_staleness_is_told_once() {
    let mut watchdog = watchdog();
    let stale = watchdog
        .due(
            &fetched_at("2026-12-22T12:17:00Z"),
            at("2026-12-22T14:00:00Z"),
        )
        .unwrap();
    watchdog.sent(stale);
    let fresh = fetched_at("2026-12-30T00:23:00Z");

    let refreshing = watchdog.due(&fresh, at("2026-12-30T00:24:00Z"));
    watchdog.sent(refreshing.unwrap());

    assert_eq!(refreshing, Some(Alert::Refreshing));
    assert_eq!(watchdog.due(&fresh, at("2026-12-30T00:25:00Z")), None);
}

#[test]
fn the_stale_message_says_since_when_in_madrid_time() {
    let alert = Alert::Stale {
        since: at("2026-12-22T12:17:00Z"),
        ever_fetched: true,
    };

    assert!(
        alert
            .message()
            .contains("since 22 Dec at 13:17, Madrid time"),
        "got {:?}",
        alert.message()
    );
}

fn owner(telegram: &FakeTelegram) -> Owner {
    let client = telegram::Client::new(
        telegram.url.clone(),
        BotToken::new(TOKEN.to_owned()),
        GENEROUS_TIMEOUT,
    )
    .unwrap();
    Owner::new(client, ChatId(OWNER))
}

async fn wait_for_sent(telegram: &FakeTelegram, count: usize) -> Vec<Sent> {
    tokio::time::timeout(GENEROUS_TIMEOUT, async {
        loop {
            let sent = telegram.sent();
            if sent.len() >= count {
                return sent;
            }
            tokio::time::sleep(OFTEN).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("fewer than {count} messages sent: {:?}", telegram.sent()))
}

#[tokio::test]
async fn the_owner_is_told_on_telegram_when_the_status_goes_stale_and_refreshes() {
    let telegram = FakeTelegram::start().await;
    let now = Arc::new(Mutex::new(at("2026-12-22T12:17:00Z")));
    let (sender, latest) = watch::channel(fetched_at("2026-12-22T12:17:00Z"));
    let clock = {
        let now = Arc::clone(&now);
        move || *now.lock().unwrap()
    };
    let _watchdog = watchdog::start(latest, owner(&telegram), clock, OFTEN, STALE_AFTER);

    *now.lock().unwrap() = at("2026-12-22T14:00:00Z");
    let stale = wait_for_sent(&telegram, 1).await;
    sender.send(fetched_at("2026-12-22T14:00:30Z")).unwrap();
    let sent = wait_for_sent(&telegram, 2).await;

    assert_eq!(stale[0].chat_id, OWNER);
    assert!(
        stale[0].text.contains("since 22 Dec at 13:17"),
        "got {stale:?}"
    );
    assert_eq!(
        sent[1],
        Sent {
            chat_id: OWNER,
            text: Alert::Refreshing.message(),
        }
    );
}

#[tokio::test]
async fn a_failed_send_is_retried() {
    let telegram = FakeTelegram::start().await;
    telegram.fail_next_send(OWNER, StatusCode::INTERNAL_SERVER_ERROR, "oops", None);
    let (_sender, latest) = watch::channel(fetched_at("2026-12-22T12:17:00Z"));
    let clock = || at("2026-12-22T14:00:00Z");

    let _watchdog = watchdog::start(latest, owner(&telegram), clock, OFTEN, STALE_AFTER);

    let sent = wait_for_sent(&telegram, 1).await;
    assert!(sent[0].text.contains("hasn't refreshed"), "got {sent:?}");
}
