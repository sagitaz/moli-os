//! The Nuki locks added from the dashboard (`data/nuki-added.json`).
//!
//! The hand-written configuration stays untouched, and wins: a house whose
//! `moli.toml` already has Nuki changes it there. This sidecar says only that
//! the locks were added and whether the door may be opened from afar. The
//! token is in the vault, never here. A Moli without Nuki ignores the file.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use moli_api::nuki_setup::{
    NukiFound, NukiInstall, NukiLock, NukiProbe, NukiSetup, NukiStatus, SetupError,
};
use moli_core::{InstanceId, Outcome};
use moli_nuki::{NoLook, Nuki, TOKEN};
use moli_runtime::{BoxFuture, Hub, spawn_driver};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::backup::NUKI_FILE;
use crate::config::Config;

const KIND: &str = "nuki";
/// The one instance added from here: a Nuki account holds all its locks.
const INSTANCE: &str = "nuki";
const VERSION: u8 = 1;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Store {
    version: u8,
    latch: bool,
}

/// What the file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listed {
    Nothing,
    Added {
        latch: bool,
    },
    /// Something, not what Moli wrote: nothing starts, and a person adds the
    /// locks again or removes them.
    Unreadable,
}

fn read_store(path: &Path) -> Listed {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Listed::Nothing,
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the Nuki locks added from the dashboard: not started");
            return Listed::Unreadable;
        }
    };
    match serde_json::from_slice::<Store>(&bytes) {
        Ok(store) if store.version == VERSION => Listed::Added { latch: store.latch },
        _ => {
            tracing::warn!(
                "the Nuki locks added from the dashboard: not a file Moli wrote; not started"
            );
            Listed::Unreadable
        }
    }
}

/// So that what was just done to a file is still done after a power cut.
fn settle(path: &Path) {
    if let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
}

/// Written aside, flushed, then put in place: a crash leaves the old file
/// or the new one, never half of one.
fn write_store(path: &Path, latch: bool) -> std::io::Result<()> {
    let store = Store {
        version: VERSION,
        latch,
    };
    let bytes = serde_json::to_vec_pretty(&store).map_err(std::io::Error::other)?;
    let aside = path.with_extension("json.tmp");
    {
        let mut file = std::fs::File::create(&aside)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&aside, path)?;
    settle(path);
    Ok(())
}

fn erase_store(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => settle(path),
    }
    Ok(())
}

#[derive(Debug)]
struct Running {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

#[derive(Debug)]
struct State {
    listed: Listed,
    running: Option<Running>,
}

#[derive(Debug)]
struct Inner {
    hub: Hub,
    path: PathBuf,
    cancel: CancellationToken,
    /// Nuki in the hand-written configuration: its instance and its latch.
    configured: Option<(String, bool)>,
    state: tokio::sync::Mutex<State>,
    /// One token tried at a time.
    probing: tokio::sync::Mutex<()>,
    /// Tests only: the port of their fake service.
    port: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct Manager(Arc<Inner>);

impl Manager {
    /// What the file lists, started.
    pub fn start(hub: Hub, config: &Config, cancel: CancellationToken) -> Self {
        Self::start_at(hub, config, cancel, None)
    }

    fn start_at(hub: Hub, config: &Config, cancel: CancellationToken, port: Option<u16>) -> Self {
        let path = config.server.data_dir.join(NUKI_FILE);
        // A disabled one too: it is there that it is switched on again. And
        // another kind under this name would share its secrets.
        let configured = config
            .drivers
            .iter()
            .find(|d| d.kind == KIND || d.id == INSTANCE)
            .map(|d| {
                let latch = d.options.get("latch").and_then(toml::Value::as_bool);
                (d.id.clone(), latch == Some(true))
            });
        let listed = read_store(&path);
        if configured.is_some() && listed != Listed::Nothing {
            tracing::warn!(
                "Nuki is in the configuration: the one added from the dashboard is left aside"
            );
        }
        let manager = Self(Arc::new(Inner {
            hub,
            path,
            cancel,
            state: tokio::sync::Mutex::new(State {
                listed,
                running: None,
            }),
            configured,
            probing: tokio::sync::Mutex::new(()),
            port,
        }));
        manager.start_added();
        manager
    }

    fn driver(&self, latch: bool) -> anyhow::Result<Nuki> {
        let options = toml::Table::from_iter([("latch".to_owned(), latch.into())]);
        let nuki = Nuki::new(options.try_into()?)?;
        Ok(match self.0.port {
            Some(port) => nuki.on_loopback(port),
            None => nuki,
        })
    }

    fn spawn(&self, driver: Nuki) -> Running {
        let cancel = self.0.cancel.child_token();
        let task = spawn_driver(
            &self.0.hub,
            InstanceId::from(INSTANCE),
            Arc::new(driver),
            cancel.clone(),
        );
        Running { cancel, task }
    }

    /// Starts what the file lists (at boot: nobody holds the state yet).
    fn start_added(&self) {
        let Ok(mut state) = self.0.state.try_lock() else {
            return;
        };
        let (None, Listed::Added { latch }) = (&self.0.configured, state.listed) else {
            return;
        };
        match self.driver(latch) {
            Ok(driver) => state.running = Some(self.spawn(driver)),
            Err(e) => {
                tracing::warn!(error = %e, "cannot start the Nuki locks added from the dashboard");
            }
        }
    }

    /// Waits for the driver it started (after the cancellation).
    pub async fn shutdown(&self) {
        let running = self.0.state.lock().await.running.take();
        if let Some(running) = running {
            let _ = running.task.await;
        }
    }

    /// Stops the driver and waits for its end: an old one must not speak over
    /// the next. Its locks are then out of reach.
    async fn halt(&self, state: &mut State) {
        if let Some(running) = state.running.take() {
            running.cancel.cancel();
            let _ = running.task.await;
            self.0.hub.unregister_driver(&InstanceId::from(INSTANCE));
        }
    }

    fn told(&self, state: &State) -> NukiStatus {
        if let Some((instance, latch)) = &self.0.configured {
            let drivers = self.0.hub.snapshot().drivers;
            return NukiStatus {
                source: "configuration",
                latch: *latch,
                running: drivers.iter().any(|d| d.instance.as_str() == instance),
            };
        }
        NukiStatus {
            source: match state.listed {
                Listed::Nothing => "none",
                Listed::Added { .. } | Listed::Unreadable => "dashboard",
            },
            latch: state.listed == Listed::Added { latch: true },
            running: state.running.is_some(),
        }
    }

    /// What `token` sees, by `driver`'s own way of asking.
    async fn look(&self, driver: &Nuki, token: &str) -> Result<NukiFound, SetupError> {
        let locks = driver.look(token).await.map_err(|why| {
            SetupError::new(match why {
                NoLook::NoToken => "invalid_token",
                NoLook::Refused => "token_refused",
                NoLook::TooMany => "busy",
                NoLook::Silent => "silent",
                NoLook::Unreadable => "probe_failed",
            })
        })?;
        Ok(NukiFound {
            locks: locks
                .into_iter()
                .map(|lock| NukiLock {
                    name: lock.name,
                    model: lock.model,
                    online: lock.online,
                    state: lock.state,
                })
                .collect(),
        })
    }

    /// Whether anything may be changed from here.
    fn open(&self) -> Result<(), SetupError> {
        if self.0.cancel.is_cancelled() {
            return Err(SetupError::new("shutting_down"));
        }
        if let Some((instance, _)) = &self.0.configured {
            return Err(SetupError::conflict("configuration_locked", instance));
        }
        if !self.0.hub.has_secret_store() {
            return Err(SetupError::new("no_vault"));
        }
        Ok(())
    }

    async fn probe_now(&self, request: NukiProbe) -> Result<NukiFound, SetupError> {
        self.open()?;
        let Ok(_one) = self.0.probing.try_lock() else {
            return Err(SetupError::new("busy"));
        };
        let driver = self
            .driver(false)
            .map_err(|_| SetupError::new("probe_failed"))?;
        self.look(&driver, &request.token).await
    }

    async fn install_now(
        &self,
        request: NukiInstall,
        actor: String,
    ) -> Result<NukiStatus, SetupError> {
        self.open()?;
        let Ok(mut state) = self.0.state.try_lock() else {
            return Err(SetupError::new("busy"));
        };
        let id = InstanceId::from(INSTANCE);
        let held = self.0.hub.secret(&id, TOKEN);
        let already = matches!(state.listed, Listed::Added { .. });
        let given = request.token.as_deref().map(str::trim);
        let driver = self
            .driver(request.latch)
            .map_err(|_| SetupError::new("probe_failed"))?;
        // Asked again before anything is kept. Only a change that brings no
        // token goes without Nuki: the latch can be taken back at any time.
        if given.is_some() || !already {
            let token = given
                .or(held.as_deref())
                .ok_or_else(|| SetupError::new("invalid_token"))?;
            if self.look(&driver, token).await?.locks.is_empty() {
                return Err(SetupError::new("no_lock"));
            }
        } else if held.is_none() {
            return Err(SetupError::new("invalid_token"));
        }
        // The token first: the driver reads it as it starts.
        if let Some(token) = given
            && self.0.hub.store_secret(&id, TOKEN, token).await.is_err()
        {
            return Err(SetupError::new("persistence_failed"));
        }
        if let Err(e) = write_store(&self.0.path, request.latch) {
            tracing::warn!(error = %e, "cannot write the Nuki locks added from the dashboard");
            // Back to the token of before, or to none.
            if given.is_some() {
                let _ = match held {
                    Some(held) => self.0.hub.store_secret(&id, TOKEN, &held).await,
                    None => self.0.hub.take_secret(&id, TOKEN).await.map(drop),
                };
            }
            self.journal(already, actor, Outcome::Err("not stored".into()));
            return Err(SetupError::new("persistence_failed"));
        }
        self.halt(&mut state).await;
        state.listed = Listed::Added {
            latch: request.latch,
        };
        state.running = Some(self.spawn(driver));
        self.journal(already, actor, Outcome::Ok);
        tracing::info!(
            latch = request.latch,
            already,
            "Nuki set from the dashboard"
        );
        Ok(self.told(&state))
    }

    fn journal(&self, already: bool, actor: String, outcome: Outcome) {
        let id = InstanceId::from(INSTANCE);
        if already {
            self.0
                .hub
                .record_driver_configured(id, KIND, true, false, Some(actor), outcome);
        } else {
            self.0
                .hub
                .record_driver_added(id, KIND, false, Some(actor), outcome);
        }
    }

    async fn remove_now(&self, actor: String) -> Result<NukiStatus, SetupError> {
        self.open()?;
        let Ok(mut state) = self.0.state.try_lock() else {
            return Err(SetupError::new("busy"));
        };
        if state.listed == Listed::Nothing {
            return Err(SetupError::new("not_found"));
        }
        // Stopped first: that does not depend on a disk. The two erasures are
        // both tried, and what failed is said: it would start again.
        self.halt(&mut state).await;
        let id = InstanceId::from(INSTANCE);
        let forgotten = self.0.hub.take_secret(&id, TOKEN).await;
        let erased = erase_store(&self.0.path);
        for e in [forgotten.as_ref().err(), erased.as_ref().err()]
            .into_iter()
            .flatten()
        {
            tracing::warn!(error = %e, "cannot erase the Nuki locks added from the dashboard");
        }
        let done = forgotten.is_ok() && erased.is_ok();
        self.0.hub.record_driver_configured(
            id,
            KIND,
            false,
            false,
            Some(actor),
            if done {
                Outcome::Ok
            } else {
                Outcome::Err("not erased".into())
            },
        );
        if !done {
            return Err(SetupError::new("revocation_not_persisted"));
        }
        state.listed = Listed::Nothing;
        Ok(self.told(&state))
    }
}

impl NukiSetup for Manager {
    fn status(&self) -> BoxFuture<'_, NukiStatus> {
        Box::pin(async { self.told(&*self.0.state.lock().await) })
    }

    fn probe(&self, request: NukiProbe) -> BoxFuture<'_, Result<NukiFound, SetupError>> {
        Box::pin(self.probe_now(request))
    }

    // Their own tasks: a person who closes the page leaves nothing half done.
    fn install(
        &self,
        request: NukiInstall,
        actor: String,
    ) -> BoxFuture<'_, Result<NukiStatus, SetupError>> {
        let this = self.clone();
        Box::pin(async move {
            tokio::spawn(async move { this.install_now(request, actor).await })
                .await
                .unwrap_or_else(|_| Err(SetupError::new("persistence_failed")))
        })
    }

    fn remove(&self, actor: String) -> BoxFuture<'_, Result<NukiStatus, SetupError>> {
        let this = self.clone();
        Box::pin(async move {
            tokio::spawn(async move { this.remove_now(actor).await })
                .await
                .unwrap_or_else(|_| Err(SetupError::new("persistence_failed")))
        })
    }
}

#[cfg(test)]
mod tests;
