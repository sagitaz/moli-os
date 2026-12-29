//! The options, and the driver entire, through the hub and its guard, against
//! a fake service on 127.0.0.1 that says yes before a lock moves, as the real
//! one does.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use moli_core::{DeviceId, DriverStatus, InstanceId, Origin, PointId, Value};
use moli_runtime::{ApprovalError, CommandError, Hub, HubOptions, MasterKey, spawn_driver};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Config, Found, NoLook, Nuki, Pace, Place, TOKEN};

const ACCOUNT: &str = include_str!("../../../integrations/nuki/fixtures/smartlock.json");
const FRONT: &str = "17179869185";
const BACK: &str = "2";
const EVERY: Duration = Duration::from_millis(100);

fn config(toml: &str) -> anyhow::Result<Nuki> {
    Nuki::new(toml::from_str::<Config>(toml)?)
}

#[test]
fn options_are_checked() {
    let nuki = config("").unwrap();
    assert_eq!(nuki.pace.every, Duration::from_secs(30));
    assert!(
        !nuki.latch,
        "a door opens from afar only if the house says so"
    );
    assert_eq!(
        (nuki.place.host.as_str(), nuki.place.port, nuki.place.tls),
        ("api.nuki.io", 443, true)
    );
    assert!(config("poll_seconds = 10\nlatch = true").unwrap().latch);
    for bad in [
        "poll_seconds = 9",
        "poll_seconds = 3601",
        "gache = true",
        "token = \"x\"",
    ] {
        assert!(config(bad).is_err(), "{bad}");
    }
}

/// The service's side of things.
struct Fake {
    account: Json,
    /// The orders it received: the path and the body.
    orders: Vec<(String, Json)>,
    /// Readings it answered.
    reads: u32,
    /// What the lock does of an order; without it, nothing moves.
    obeys: bool,
    /// Readings before a lock has moved.
    slow: u32,
    pending: Option<(usize, i64)>,
    /// Status given to readings, then to orders, instead of an answer.
    read_status: Option<u16>,
    order_status: Option<u16>,
    /// Takes the readings, or the orders, and says nothing.
    mute_reads: bool,
    mute_orders: bool,
    tokens: Vec<String>,
}

impl Fake {
    fn new() -> Self {
        Self {
            account: serde_json::from_str(ACCOUNT).unwrap(),
            orders: Vec::new(),
            reads: 0,
            obeys: true,
            slow: 0,
            pending: None,
            read_status: None,
            order_status: None,
            mute_reads: false,
            mute_orders: false,
            tokens: Vec::new(),
        }
    }

    /// The status and the body, or `None` to say nothing.
    fn answer(&mut self, method: &str, path: &str, body: &[u8]) -> Option<(u16, String)> {
        if method == "GET" && path == "/smartlock" {
            if self.mute_reads {
                return None;
            }
            if let Some(status) = self.read_status {
                return Some((status, "{}".into()));
            }
            self.reads += 1;
            if let Some((lock, state)) = self.pending {
                if self.slow == 0 {
                    self.account[lock]["state"]["state"] = json!(state);
                    self.pending = None;
                } else {
                    self.slow -= 1;
                }
            }
            return Some((200, self.account.to_string()));
        }
        let lock = path
            .strip_prefix("/smartlock/")
            .and_then(|rest| rest.strip_suffix("/action"));
        let (Some(lock), "POST") = (lock, method) else {
            return Some((404, "{}".into()));
        };
        let order: Json = serde_json::from_slice(body).unwrap();
        let action = order["action"].as_i64().unwrap();
        self.orders.push((path.to_owned(), order));
        if let Some(status) = self.order_status {
            return Some((status, "{}".into()));
        }
        if self.obeys {
            let index = self
                .account
                .as_array()
                .unwrap()
                .iter()
                .position(|entry| entry["smartlockId"].as_u64() == lock.parse().ok())
                .unwrap();
            let state = match action {
                1 => 3,
                2 => 1,
                3 | 5 => 5,
                4 => 6,
                _ => panic!("no such action: {action}"),
            };
            self.pending = Some((index, state));
        }
        (!self.mute_orders).then(|| (204, String::new()))
    }

    fn actions(&self) -> Vec<i64> {
        self.orders
            .iter()
            .map(|(_, order)| order["action"].as_i64().unwrap())
            .collect()
    }
}

async fn serve(listener: TcpListener, fake: Arc<Mutex<Fake>>) {
    loop {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let fake = fake.clone();
        tokio::spawn(async move {
            let mut seen = Vec::new();
            let (head, start) = loop {
                let mut buf = [0u8; 2048];
                let n = tcp.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                seen.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&seen).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = header(&text[..end], "content-length")
                        .and_then(|length| length.parse().ok())
                        .unwrap_or(0);
                    if seen.len() >= end + 4 + length {
                        break (text[..end].to_owned(), end + 4);
                    }
                }
            };
            let mut line = head.split_whitespace();
            let (method, path) = (line.next().unwrap(), line.next().unwrap());
            let answer = {
                let mut fake = fake.lock().unwrap();
                fake.tokens
                    .push(header(&head, "authorization").unwrap_or_default());
                fake.answer(method, path, &seen[start..])
            };
            let Some((status, body)) = answer else {
                tokio::time::sleep(Duration::from_secs(60)).await;
                return;
            };
            let length = body.len();
            let _ = tcp
                .write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                    )
                    .as_bytes(),
                )
                .await;
        });
    }
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

struct House {
    hub: Hub,
    fake: Arc<Mutex<Fake>>,
    cancel: CancellationToken,
    secrets: PathBuf,
}

impl Drop for House {
    fn drop(&mut self) {
        self.cancel.cancel();
        let _ = std::fs::remove_file(&self.secrets);
    }
}

fn point(lock: &str, key: &str) -> PointId {
    PointId::new(&DeviceId::new(&InstanceId::from("nuki"), lock), key)
}

impl House {
    async fn start(prepare: impl FnOnce(&mut Fake)) -> Self {
        Self::start_with(Some("jeton"), false, EVERY, prepare).await
    }

    async fn start_with(
        token: Option<&str>,
        latch: bool,
        every: Duration,
        prepare: impl FnOnce(&mut Fake),
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut fake = Fake::new();
        prepare(&mut fake);
        let fake = Arc::new(Mutex::new(fake));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, fake.clone()));

        let secrets = std::env::temp_dir().join(format!(
            "nuki-{}-{}.enc",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst),
        ));
        let _ = std::fs::remove_file(&secrets);
        let hub = Hub::new(HubOptions {
            secrets: Some((secrets.clone(), MasterKey::new("c".repeat(64)))),
            command_timeout: Duration::from_secs(2),
            ..HubOptions::default()
        })
        .unwrap();
        let instance = InstanceId::from("nuki");
        if let Some(token) = token {
            hub.store_secret(&instance, TOKEN, token).await.unwrap();
        }
        let nuki = Nuki {
            latch,
            pace: Pace {
                every,
                step: Duration::from_millis(20),
                settling: Duration::from_millis(400),
                pause: Duration::from_millis(300),
                refused: Duration::from_millis(300),
            },
            place: Place {
                host: "127.0.0.1".into(),
                port,
                tls: false,
            },
        };
        let cancel = CancellationToken::new();
        spawn_driver(&hub, instance, Arc::new(nuki), cancel.clone());
        Self {
            hub,
            fake,
            cancel,
            secrets,
        }
    }

    /// Started, and its front door is known.
    async fn ready(prepare: impl FnOnce(&mut Fake)) -> Self {
        let house = Self::start(prepare).await;
        house
            .until("online", |h| h.online(FRONT) == Some(true))
            .await;
        house
    }

    fn online(&self, lock: &str) -> Option<bool> {
        let id = DeviceId::new(&InstanceId::from("nuki"), lock);
        let devices = self.hub.snapshot().devices;
        devices.iter().find(|d| d.device.id == id)?.online
    }

    fn value(&self, lock: &str, key: &str) -> Option<Value> {
        self.hub.state(&point(lock, key)).map(|state| state.value)
    }

    fn driver(&self) -> (DriverStatus, Option<String>) {
        let driver = self.hub.snapshot().drivers.remove(0);
        (driver.status, driver.warning)
    }

    /// An order from a person whose code was given.
    async fn set(&self, key: &str, value: impl Into<Value>) -> Result<(), CommandError> {
        self.set_as(Origin::Ui, key, value).await
    }

    async fn set_as(
        &self,
        origin: Origin,
        key: &str,
        value: impl Into<Value>,
    ) -> Result<(), CommandError> {
        self.hub
            .command(&point(FRONT, key), value.into(), origin, None)
            .await
            .map(drop)
    }

    fn actions(&self) -> Vec<i64> {
        self.fake.lock().unwrap().actions()
    }

    async fn until(&self, what: &str, ok: impl Fn(&Self) -> bool) {
        for _ in 0..400 {
            if ok(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never: {what}");
    }

    /// Long enough for several readings.
    async fn wait(&self) {
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

#[tokio::test]
async fn an_account_becomes_its_locks() {
    let house = House::ready(|_| {}).await;
    assert_eq!(house.value(FRONT, "locked"), Some(Value::Bool(true)));
    assert_eq!(
        house.value(FRONT, "lock_state"),
        Some(Value::from("locked"))
    );
    assert_eq!(house.value(FRONT, "contact"), Some(Value::Bool(true)));
    assert_eq!(house.value(FRONT, "battery_low"), Some(Value::Bool(false)));
    assert_eq!(
        house.value(FRONT, "battery").and_then(|v| v.as_f64()),
        Some(82.0)
    );
    // The other is out of the service's reach, and says what it can.
    assert_eq!(house.online(BACK), Some(false));
    assert_eq!(house.value(BACK, "contact"), None);
    let devices = house.hub.snapshot().devices;
    assert_eq!(devices.len(), 2, "the Opener is no lock");
    assert_eq!(house.driver(), (DriverStatus::Running, None));
    let fake = house.fake.lock().unwrap();
    assert!(fake.tokens.iter().all(|token| token == "Bearer jeton"));
    assert!(fake.orders.is_empty(), "reading moves nothing");
}

#[tokio::test]
async fn an_order_goes_once_and_the_lock_says_when_it_is_done() {
    let house = House::ready(|fake| fake.slow = 3).await;
    house.set("locked", false).await.unwrap();
    // Accepted is not done.
    assert_eq!(house.value(FRONT, "locked"), Some(Value::Bool(true)));
    house
        .until("unlocked", |h| {
            h.value(FRONT, "locked") == Some(Value::Bool(false))
        })
        .await;
    house.set("locked", true).await.unwrap();
    house
        .until("locked", |h| {
            h.value(FRONT, "locked") == Some(Value::Bool(true))
        })
        .await;
    house.wait().await;
    let fake = house.fake.lock().unwrap();
    assert_eq!(
        fake.orders,
        [
            (format!("/smartlock/{FRONT}/action"), json!({ "action": 1 })),
            (format!("/smartlock/{FRONT}/action"), json!({ "action": 2 })),
        ]
    );
    drop(fake);
    assert_eq!(house.driver().1, None);
}

#[tokio::test]
async fn whatever_lets_somebody_in_waits_for_a_person() {
    let house = House::start_with(Some("jeton"), true, EVERY, |_| {}).await;
    house
        .until("online", |h| h.online(FRONT) == Some(true))
        .await;
    let opens = [
        ("locked", Value::Bool(false)),
        ("control", Value::from("unlock_then_lock")),
        ("control", Value::from("open_door")),
        ("control", Value::from("open_door_then_lock")),
    ];
    for origin in [
        Origin::Api,
        Origin::Mcp,
        Origin::Cli,
        Origin::Assistant,
        Origin::Household,
    ] {
        for (key, value) in &opens {
            let held = house.set_as(origin, key, value.clone()).await;
            let Err(CommandError::NeedsApproval { id, .. }) = held else {
                panic!("{origin:?} {key} {value:?}: {held:?}");
            };
            // Not even the owner's own agent decides: each is an opening to
            // the guard, whose only clue is the word.
            let decided = house
                .hub
                .resolve_approval_as_admin(id, true, "agent".into(), false)
                .await;
            assert_eq!(
                decided,
                Err(ApprovalError::OpeningNeedsPerson),
                "{key} {value:?}"
            );
        }
    }
    assert!(house.actions().is_empty(), "nothing left");
    // Locking is nobody's risk, and a person with the code just does it.
    house.set_as(Origin::Api, "locked", true).await.unwrap();
    for (key, value) in opens {
        house.set(key, value).await.unwrap();
    }
    assert_eq!(house.actions(), [2, 1, 4, 3, 5]);
}

#[tokio::test]
async fn the_latch_is_not_offered_unless_the_house_says_so() {
    let house = House::ready(|_| {}).await;
    for word in ["open_door", "open_door_then_lock", "unlatch"] {
        let refused = house.set("control", word).await;
        assert!(
            matches!(refused, Err(CommandError::Invalid(_))),
            "{word}: {refused:?}"
        );
    }
    assert!(house.actions().is_empty());
    house.set("control", "unlock_then_lock").await.unwrap();
    assert_eq!(house.actions(), [4]);
}

#[tokio::test]
async fn a_door_believed_locked_and_that_is_not_is_told() {
    let house = House::ready(|fake| {
        fake.account[0]["state"]["state"] = json!(3);
        fake.obeys = false;
    })
    .await;
    house.set("locked", true).await.unwrap();
    house
        .until("told", |h| {
            h.driver()
                .1
                .is_some_and(|warning| warning.contains("Entrée"))
        })
        .await;
    assert_eq!(house.value(FRONT, "locked"), Some(Value::Bool(false)));
    assert_eq!(house.actions(), [2], "told, never sent again");
    // Somebody turns the key: nothing left to say.
    house.fake.lock().unwrap().account[0]["state"]["state"] = json!(1);
    house.until("quiet", |h| h.driver().1.is_none()).await;
}

#[tokio::test]
async fn an_order_refused_is_told_so_and_an_order_lost_is_unknown() {
    let house = House::ready(|_| {}).await;
    for status in [400, 401, 402, 403, 409, 423, 429] {
        house.fake.lock().unwrap().order_status = Some(status);
        let outcome = house.set("locked", true).await;
        assert!(
            matches!(outcome, Err(CommandError::DriverRefused(_))),
            "{status}: {outcome:?}"
        );
    }
    for status in [500, 502, 503] {
        house.fake.lock().unwrap().order_status = Some(status);
        let outcome = house.set("locked", true).await;
        assert_eq!(outcome, Err(CommandError::OutcomeUnknown), "{status}");
    }
    {
        let mut fake = house.fake.lock().unwrap();
        fake.order_status = None;
        fake.mute_orders = true;
        fake.orders.clear();
    }
    // It arrived, its answer did not: the lock turned all the same.
    assert_eq!(
        house.set("locked", false).await,
        Err(CommandError::OutcomeUnknown)
    );
    house
        .until("unlocked", |h| {
            h.value(FRONT, "locked") == Some(Value::Bool(false))
        })
        .await;
    house.wait().await;
    assert_eq!(house.actions(), [1], "never sent twice");
    // A refused order says nothing of the token: the locks are still read.
    assert_eq!(house.driver().0, DriverStatus::Running);
    assert_eq!(house.online(FRONT), Some(true));
}

#[tokio::test]
async fn a_slow_service_makes_nobody_wait_at_the_door() {
    let house = House::ready(|_| {}).await;
    house.fake.lock().unwrap().mute_reads = true;
    // A reading is under way, and stays without an answer.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let asked = std::time::Instant::now();
    house.set("locked", false).await.unwrap();
    assert!(asked.elapsed() < Duration::from_millis(400));
    assert_eq!(house.actions(), [1]);
    // Nor for the old reading before looking at the lock again.
    house.fake.lock().unwrap().mute_reads = false;
    house
        .until("unlocked", |h| {
            h.value(FRONT, "locked") == Some(Value::Bool(false))
        })
        .await;
}

#[tokio::test]
async fn after_an_order_the_lock_is_read_closely() {
    let rarely = Duration::from_secs(600);
    let house = House::start_with(Some("jeton"), false, rarely, |fake| fake.slow = 5).await;
    house
        .until("online", |h| h.online(FRONT) == Some(true))
        .await;
    house.set("locked", false).await.unwrap();
    house
        .until("unlocked", |h| {
            h.value(FRONT, "locked") == Some(Value::Bool(false))
        })
        .await;
    // Then it is left alone again.
    house.wait().await;
    let reads = house.fake.lock().unwrap().reads;
    house.wait().await;
    assert_eq!(house.fake.lock().unwrap().reads, reads);
}

#[tokio::test]
async fn an_order_left_too_long_behind_another_never_leaves() {
    let house = House::ready(|fake| fake.mute_orders = true).await;
    let (first, second) = tokio::join!(house.set("locked", true), house.set("locked", false));
    assert_eq!(first, Err(CommandError::OutcomeUnknown));
    assert!(
        matches!(second, Err(CommandError::DriverRefused(_))),
        "{second:?}"
    );
    assert_eq!(house.actions(), [2]);
}

#[test]
fn the_token_is_never_shown() {
    let bearer = super::bearer(" jeton\n").unwrap();
    assert_eq!(bearer, "Bearer jeton");
    assert!(!format!("{bearer:?}").contains("jeton"));
    for none in ["", " \n", "deux\nlignes"] {
        assert!(super::bearer(none).is_none(), "{none:?}");
    }
}

#[tokio::test]
async fn a_service_that_fails_is_shown_then_comes_back() {
    let house = House::ready(|_| {}).await;
    for status in [500, 429] {
        house.fake.lock().unwrap().read_status = Some(status);
        house
            .until("offline", |h| h.online(FRONT) == Some(false))
            .await;
        assert_eq!(house.driver().0, DriverStatus::Running);
        house.until("told", |h| h.driver().1.is_some()).await;
        house.fake.lock().unwrap().read_status = None;
        house
            .until("back", |h| {
                h.online(FRONT) == Some(true) && h.driver().1.is_none()
            })
            .await;
    }
}

#[tokio::test]
async fn a_refused_token_waits_for_a_person_and_is_tried_again() {
    let house = House::start(|fake| fake.read_status = Some(401)).await;
    house
        .until("waiting", |h| {
            matches!(h.driver().0, DriverStatus::Waiting { .. })
        })
        .await;
    // It was the service's own trouble.
    house.fake.lock().unwrap().read_status = None;
    house
        .until("running", |h| h.driver().0 == DriverStatus::Running)
        .await;
    assert_eq!(house.online(FRONT), Some(true));
    // Once known to work, one refusal is not enough.
    let before = house.fake.lock().unwrap().tokens.len();
    house.fake.lock().unwrap().read_status = Some(403);
    house
        .until("waiting", |h| {
            matches!(h.driver().0, DriverStatus::Waiting { .. })
        })
        .await;
    assert!(house.fake.lock().unwrap().tokens.len() >= before + 3);
    assert_eq!(house.online(FRONT), Some(false));
}

#[tokio::test]
async fn without_a_token_nothing_is_asked() {
    for token in [None, Some("  "), Some("deux\nlignes")] {
        let house = House::start_with(token, false, EVERY, |_| {}).await;
        house
            .until("waiting", |h| {
                matches!(h.driver().0, DriverStatus::Waiting { .. })
            })
            .await;
        house.wait().await;
        assert!(house.fake.lock().unwrap().tokens.is_empty(), "{token:?}");
    }
}

#[tokio::test]
async fn a_lock_that_left_the_account_and_an_empty_one() {
    let house = House::ready(|_| {}).await;
    let account = house.fake.lock().unwrap().account.take();
    house.fake.lock().unwrap().account = json!([account[1]]);
    house
        .until("gone", |h| h.online(FRONT) == Some(false))
        .await;
    house.fake.lock().unwrap().account = json!([]);
    house.until("told", |h| h.driver().1.is_some()).await;
    house.fake.lock().unwrap().account = account;
    house
        .until("back", |h| {
            h.online(FRONT) == Some(true) && h.driver().1.is_none()
        })
        .await;
}

#[tokio::test]
async fn a_reading_left_out_empties_its_point_and_keeps_it() {
    let house = House::ready(|_| {}).await;
    house.fake.lock().unwrap().account[0]["state"] = json!({ "state": 254 });
    house
        .until("blocked", |h| {
            h.value(FRONT, "lock_state") == Some(Value::from("motor_blocked"))
        })
        .await;
    // Blocked half-way: neither locked nor unlocked, for all anybody knows.
    assert_eq!(house.value(FRONT, "locked"), Some(Value::Null));
    for key in ["contact", "battery", "battery_low", "charging"] {
        assert_eq!(house.value(FRONT, key), Some(Value::Null), "{key}");
    }
}

#[tokio::test]
async fn a_token_is_tried_by_one_reading_and_shows_the_locks_a_person_knows() {
    let fake = Arc::new(Mutex::new(Fake::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(serve(listener, fake.clone()));
    let nuki = config("").unwrap().on_loopback(port);

    let found = nuki.look("  jeton\n").await.unwrap();
    assert_eq!(
        found[0],
        Found {
            name: Some("Entrée".into()),
            model: "Smart Lock (3/4)",
            online: true,
            state: Some("locked"),
        }
    );
    assert_eq!((found.len(), found[1].online), (2, false));
    {
        let fake = fake.lock().unwrap();
        assert_eq!(fake.tokens, ["Bearer jeton"]);
        assert_eq!((fake.reads, fake.orders.len()), (1, 0), "nothing moved");
    }

    // What cannot be a token never leaves.
    for bad in ["", " \n ", "je\nton"] {
        assert_eq!(nuki.look(bad).await, Err(NoLook::NoToken), "{bad:?}");
    }
    assert_eq!(fake.lock().unwrap().tokens.len(), 1);

    for (status, why) in [
        (401, NoLook::Refused),
        (403, NoLook::Refused),
        (429, NoLook::TooMany),
        (500, NoLook::Unreadable),
    ] {
        fake.lock().unwrap().read_status = Some(status);
        assert_eq!(nuki.look("jeton").await, Err(why), "{status}");
    }
    // Nobody at the door.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let nuki = config("").unwrap().on_loopback(port);
    assert_eq!(nuki.look("jeton").await, Err(NoLook::Silent));
}
