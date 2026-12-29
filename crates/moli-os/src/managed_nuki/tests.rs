//! From the token typed to the driver that runs, against a fake Nuki Web on
//! 127.0.0.1 that knows its good tokens and counts what it is asked.

use super::*;
use moli_core::{Action, DeviceId, Origin};
use moli_runtime::{HubOptions, MasterKey};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const ACCOUNT: &str = include_str!("../../../../integrations/nuki/fixtures/smartlock.json");
const FRONT: &str = "nuki:17179869185";

static NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Default)]
struct Web {
    /// The good tokens; any other is refused.
    good: Vec<&'static str>,
    /// An account without a lock.
    empty: bool,
    /// Down: it takes the call and closes.
    down: bool,
    asked: Vec<String>,
    /// Requests that are no reading.
    orders: usize,
}

async fn serve(listener: tokio::net::TcpListener, web: Arc<Mutex<Web>>) {
    while let Ok((mut tcp, _)) = listener.accept().await {
        let mut seen = Vec::new();
        let mut buf = [0u8; 2048];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            match tcp.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => seen.extend_from_slice(&buf[..n]),
            }
        }
        let head = String::from_utf8_lossy(&seen).into_owned();
        let token = head
            .lines()
            .find_map(|l| l.split_once("Bearer "))
            .map(|(_, token)| token.trim().to_owned())
            .unwrap_or_default();
        let (status, body) = {
            let mut web = web.lock().unwrap();
            if web.down {
                continue;
            }
            if !head.starts_with("GET /smartlock ") {
                web.orders += 1;
            }
            let good = web.good.iter().any(|good| *good == token);
            web.asked.push(token);
            match (good, web.empty) {
                (false, _) => (401, "{}"),
                (true, true) => (200, "[]"),
                (true, false) => (200, ACCOUNT),
            }
        };
        let _ = tcp
            .write_all(
                format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
    }
}

struct House {
    dir: PathBuf,
    web: Arc<Mutex<Web>>,
    port: u16,
    hub: Hub,
    cancel: CancellationToken,
    nuki: Manager,
}

impl Drop for House {
    fn drop(&mut self) {
        self.cancel.cancel();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn hub(dir: &Path, vault: bool) -> Hub {
    Hub::new(HubOptions {
        secrets: vault.then(|| (dir.join("secrets.enc"), MasterKey::new("ab".repeat(32)))),
        ..HubOptions::default()
    })
    .unwrap()
}

fn config(dir: &Path, drivers: &str) -> Config {
    let data = toml::Value::String(dir.to_string_lossy().into_owned());
    let file = dir.join("moli.toml");
    std::fs::write(&file, format!("[server]\ndata_dir = {data}\n{drivers}")).unwrap();
    Config::load(&file).unwrap()
}

impl House {
    async fn new() -> Self {
        Self::with("", true, None).await
    }

    async fn with(drivers: &str, vault: bool, file: Option<&str>) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "moli-nuki-added-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(file) = file {
            std::fs::write(dir.join(NUKI_FILE), file).unwrap();
        }
        let web = Arc::new(Mutex::new(Web {
            good: vec!["first", "second"],
            ..Web::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, web.clone()));
        let hub = hub(&dir, vault);
        let cancel = CancellationToken::new();
        let config = config(&dir, drivers);
        let nuki = Manager::start_at(hub.clone(), &config, cancel.clone(), Some(port));
        Self {
            dir,
            web,
            port,
            hub,
            cancel,
            nuki,
        }
    }

    /// Moli stops, then starts again on the same data.
    async fn restart(&mut self) {
        self.cancel.cancel();
        self.nuki.shutdown().await;
        self.hub = hub(&self.dir, true);
        self.cancel = CancellationToken::new();
        let config = config(&self.dir, "");
        self.nuki = Manager::start_at(
            self.hub.clone(),
            &config,
            self.cancel.clone(),
            Some(self.port),
        );
    }

    async fn add(&self, token: Option<&str>, latch: bool) -> Result<NukiStatus, &'static str> {
        let request = NukiInstall {
            token: token.map(str::to_owned),
            latch,
        };
        self.nuki
            .install(request, "owner".into())
            .await
            .map_err(|e| e.code)
    }

    async fn remove(&self) -> Result<NukiStatus, &'static str> {
        self.nuki.remove("owner".into()).await.map_err(|e| e.code)
    }

    /// The source, the latch, whether it runs.
    async fn told(&self) -> (&'static str, bool, bool) {
        let status = self.nuki.status().await;
        (status.source, status.latch, status.running)
    }

    /// What stops the driver at work now. A driver left behind would go on
    /// asking Nuki with the token it has in memory, unseen.
    async fn leash(&self) -> CancellationToken {
        let state = self.nuki.0.state.lock().await;
        state.running.as_ref().unwrap().cancel.clone()
    }

    fn token(&self) -> Option<String> {
        self.hub.secret(&InstanceId::from(INSTANCE), TOKEN)
    }

    fn file(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join(NUKI_FILE)).ok()
    }

    fn online(&self) -> Option<bool> {
        let id = DeviceId::from(FRONT);
        let devices = self.hub.snapshot().devices;
        devices.iter().find(|d| d.device.id == id)?.online
    }

    /// The orders the front door offers, once it is there.
    fn controls(&self) -> usize {
        let snapshot = self.hub.snapshot();
        let front = snapshot
            .devices
            .iter()
            .find(|d| d.device.id.as_str() == FRONT)
            .unwrap();
        let control = front
            .device
            .points
            .iter()
            .find(|p| &*p.key == "control")
            .unwrap();
        match &control.kind {
            moli_core::Kind::Enum { values } => values.len(),
            other => panic!("{other:?}"),
        }
    }

    async fn until(&self, what: &str, ok: impl Fn(&Self) -> bool) {
        for _ in 0..500 {
            if ok(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never: {what}");
    }

    /// What the journal keeps of the driver: added, or its « enabled »; and whether it went well.
    fn journal(&self) -> Vec<(Option<bool>, bool)> {
        let mut kept: Vec<_> = self
            .hub
            .journal(50)
            .into_iter()
            .filter_map(|entry| {
                assert_eq!(entry.origin, Origin::Ui);
                assert_eq!(entry.actor.as_deref(), Some("owner"));
                let ok = entry.outcome == Outcome::Ok;
                match &entry.action {
                    Action::DriverAdded { driver_kind, .. } => {
                        assert_eq!(driver_kind, "nuki");
                        Some((entry.id, None, ok))
                    }
                    Action::DriverConfigured { enabled, .. } => {
                        Some((entry.id, Some(*enabled), ok))
                    }
                    _ => None,
                }
            })
            .collect();
        kept.sort_by_key(|(id, ..)| *id);
        kept.into_iter().map(|(_, what, ok)| (what, ok)).collect()
    }
}

#[tokio::test]
async fn a_token_shows_its_locks_and_nothing_is_kept_of_the_try() {
    let house = House::new().await;
    assert_eq!(house.told().await, ("none", false, false));
    let probe = |token: &str| {
        house.nuki.probe(NukiProbe {
            token: token.into(),
        })
    };
    let found = probe("first").await.unwrap().locks;
    assert_eq!(found.len(), 2);
    assert_eq!(
        (found[0].name.as_deref(), found[0].online, found[0].state),
        (Some("Entrée"), true, Some("locked"))
    );
    assert_eq!(probe("wrong").await.unwrap_err().code, "token_refused");
    house.web.lock().unwrap().down = true;
    assert_eq!(probe("first").await.unwrap_err().code, "silent");

    assert_eq!((house.token(), house.file()), (None, None));
    assert_eq!(house.told().await, ("none", false, false));
    assert!(house.hub.snapshot().drivers.is_empty());
    assert_eq!(house.web.lock().unwrap().orders, 0);
}

#[tokio::test]
async fn the_locks_are_there_without_a_restart_and_after_one() {
    let mut house = House::new().await;
    let status = house.add(Some(" first\n"), false).await.unwrap();
    assert_eq!(
        (status.source, status.latch, status.running),
        ("dashboard", false, true)
    );
    house
        .until("the front door", |h| h.online() == Some(true))
        .await;
    assert_eq!(house.controls(), 1, "the door does not open from afar");
    assert_eq!(house.token().as_deref(), Some("first"));
    let file = house.file().unwrap();
    assert!(!file.contains("first"), "{file}");
    assert_eq!(house.journal(), [(None, true)]);

    house.restart().await;
    assert_eq!(house.told().await, ("dashboard", false, true));
    house
        .until("the front door again", |h| h.online() == Some(true))
        .await;
    assert_eq!(house.web.lock().unwrap().orders, 0, "nothing turned");
}

#[tokio::test]
async fn the_latch_and_the_token_change_without_a_restart() {
    let house = House::new().await;
    house.add(Some("first"), false).await.unwrap();
    house
        .until("the front door", |h| h.online() == Some(true))
        .await;

    // The latch alone: the token stays, and Nuki may be down.
    house.web.lock().unwrap().down = true;
    let before = house.leash().await;
    assert!(house.add(None, true).await.unwrap().latch);
    assert!(before.is_cancelled());
    assert_eq!(house.token().as_deref(), Some("first"));
    house.web.lock().unwrap().down = false;
    // One driver at a time, the new one.
    assert!(!house.leash().await.is_cancelled());
    assert_eq!(house.hub.snapshot().drivers.len(), 1);

    let status = house.add(Some("second"), true).await.unwrap();
    assert!(status.latch && status.running);
    house
        .until("the new token at work", |h| {
            h.online() == Some(true) && h.controls() == 3
        })
        .await;
    assert_eq!(house.token().as_deref(), Some("second"));

    // A bad one changes nothing of what runs.
    for (bad, why) in [("wrong", "token_refused"), ("a\nb", "invalid_token")] {
        assert_eq!(house.add(Some(bad), false).await.unwrap_err(), why);
    }
    assert_eq!(house.token().as_deref(), Some("second"));
    assert_eq!(house.told().await, ("dashboard", true, true));
    let journal = [(None, true), (Some(true), true), (Some(true), true)];
    assert_eq!(house.journal(), journal);
}

#[tokio::test]
async fn nothing_is_added_without_a_token_that_sees_a_lock() {
    let house = House::new().await;
    assert_eq!(house.add(None, false).await.unwrap_err(), "invalid_token");
    assert_eq!(
        house.add(Some("wrong"), false).await.unwrap_err(),
        "token_refused"
    );
    house.web.lock().unwrap().empty = true;
    assert_eq!(
        house.add(Some("first"), false).await.unwrap_err(),
        "no_lock"
    );
    assert_eq!(house.remove().await.unwrap_err(), "not_found");
    assert_eq!((house.token(), house.file()), (None, None));
    assert!(house.hub.snapshot().drivers.is_empty());
    assert!(house.journal().is_empty());
}

#[tokio::test]
async fn once_removed_nothing_is_left_to_open_the_door() {
    let mut house = House::new().await;
    house.add(Some("first"), true).await.unwrap();
    house
        .until("the front door", |h| h.online() == Some(true))
        .await;
    let before = house.leash().await;
    let status = house.remove().await.unwrap();
    assert_eq!((status.source, status.running), ("none", false));
    assert!(before.is_cancelled());
    assert_eq!((house.token(), house.file()), (None, None));
    assert!(house.hub.snapshot().drivers.is_empty());
    // Still shown, out of reach, until Moli starts again.
    assert_eq!(house.online(), Some(false));
    let asked = house.web.lock().unwrap().asked.len();
    assert_eq!(house.journal(), [(None, true), (Some(false), true)]);

    house.restart().await;
    assert_eq!(house.told().await, ("none", false, false));
    assert_eq!(house.online(), None);
    assert_eq!(house.web.lock().unwrap().asked.len(), asked);
    // And back.
    house.add(Some("second"), false).await.unwrap();
    house
        .until("the front door again", |h| h.online() == Some(true))
        .await;
}

#[tokio::test]
async fn the_hand_written_configuration_wins() {
    let written = "[[driver]]\nid = \"porte\"\nkind = \"nuki\"\n[driver.options]\nlatch = true\n";
    let ours = r#"{"version":1,"latch":false}"#;
    let house = House::with(written, true, Some(ours)).await;
    assert_eq!(house.told().await, ("configuration", true, false));
    assert!(house.hub.snapshot().drivers.is_empty(), "not started twice");
    let refusal = house
        .nuki
        .install(
            NukiInstall {
                token: Some("first".into()),
                latch: false,
            },
            "owner".into(),
        )
        .await
        .unwrap_err();
    assert_eq!(refusal.code, "configuration_locked");
    assert_eq!(refusal.existing_instance.as_deref(), Some("porte"));
    assert_eq!(house.remove().await.unwrap_err(), "configuration_locked");
    assert_eq!(house.token(), None);
    assert_eq!(house.file().as_deref(), Some(ours));
    assert!(house.web.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn a_file_moli_did_not_write_starts_nothing_and_can_be_done_again() {
    for file in [
        "",
        "{",
        r#"{"version":2,"latch":true}"#,
        r#"{"version":1,"latch":true,"token":"x"}"#,
    ] {
        let house = House::with("", true, Some(file)).await;
        assert_eq!(house.told().await, ("dashboard", false, false), "{file}");
        assert!(house.hub.snapshot().drivers.is_empty(), "{file}");
        house.add(Some("first"), false).await.unwrap();
        assert_eq!(house.told().await, ("dashboard", false, true), "{file}");
        house.remove().await.unwrap();
        assert_eq!(house.file(), None, "{file}");
    }
}

#[tokio::test]
async fn what_cannot_be_kept_is_not_added() {
    // No vault: a token has nowhere to go.
    let house = House::with("", false, None).await;
    assert_eq!(
        house.add(Some("first"), false).await.unwrap_err(),
        "no_vault"
    );

    // The file cannot be written: the token does not stay either.
    let house = House::new().await;
    let aside = house.dir.join(NUKI_FILE).with_extension("json.tmp");
    std::fs::create_dir(&aside).unwrap();
    assert_eq!(
        house.add(Some("first"), false).await.unwrap_err(),
        "persistence_failed"
    );
    assert_eq!((house.token(), house.file()), (None, None));
    assert!(house.hub.snapshot().drivers.is_empty());
    assert_eq!(house.journal(), [(None, false)]);

    // Nor a new token take the place of the one at work.
    std::fs::remove_dir(&aside).unwrap();
    house.add(Some("first"), false).await.unwrap();
    std::fs::create_dir(&aside).unwrap();
    assert_eq!(
        house.add(Some("second"), true).await.unwrap_err(),
        "persistence_failed"
    );
    assert_eq!(house.token().as_deref(), Some("first"));
    assert_eq!(house.told().await, ("dashboard", false, true));

    // Moli stops: nothing starts any more.
    house.cancel.cancel();
    assert_eq!(house.remove().await.unwrap_err(), "shutting_down");
}
