//! Nuki smart locks through the Nuki Web API: locked or not, the door, the
//! battery; lock, unlock, lock 'n' go and, where the house allows it, the latch.
//!
//! The service answers an order before the lock carries it out. An order is
//! therefore never shown as done: the lock is read again, closely, until it has
//! had time to move, and what it says is what is shown. An order leaves once.
//! When nobody can tell whether it arrived, that is what the house is told.
//!
//! The secret is an API token of the Nuki Web account (`token`).

mod model;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::time::Duration;

use anyhow::ensure;
use http::header::{ACCEPT, AUTHORIZATION, HeaderValue, USER_AGENT};
use http::{Method, StatusCode};
use moli_core::{Access, Device, DeviceId, Kind, PointSpec, Semantic, Unit, Value};
use moli_runtime::{BoxFuture, CommandRequest, Driver, DriverCtx};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::time::Instant;

use model::{Lock, Order};

const API_HOST: &str = "api.nuki.io";
/// The secret this driver reads, in the vault.
pub const TOKEN: &str = "token";
const MAX_RESPONSE: usize = 1 << 20;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// An order answered after the hub gave up would look failed and still run.
const MARGIN: Duration = Duration::from_millis(500);
/// With less than this left, an order would leave without a chance of an
/// answer: better a clear no than « it may have turned ».
const TOO_LATE: Duration = Duration::from_millis(500);
/// Failed readings in a row before the locks are shown as unreachable, or
/// refused ones before the token is said to be bad.
const PATIENCE: u32 = 3;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Seconds between two readings.
    #[serde(default = "default_poll")]
    pub poll_seconds: u64,
    /// Offer the orders that pull the latch, which open the door.
    #[serde(default)]
    pub latch: bool,
}

fn default_poll() -> u64 {
    30
}

/// The waits, apart from the house's own choice. Shorter in the tests.
#[derive(Clone, Copy, Debug)]
struct Pace {
    every: Duration,
    /// Between two readings while a lock may be moving.
    step: Duration,
    /// How long a lock may take to wake up and turn after an order.
    settling: Duration,
    /// After « too many requests »: the service counts by the second, the
    /// minute and the hour.
    pause: Duration,
    /// Between two tries of a refused token. It is kept being tried: a
    /// refusal can be the service's own trouble.
    refused: Duration,
}

/// Where the service is. Its real address outside the tests.
#[derive(Clone, Debug)]
struct Place {
    host: String,
    port: u16,
    tls: bool,
}

#[derive(Debug)]
pub struct Nuki {
    latch: bool,
    pace: Pace,
    place: Place,
}

impl Nuki {
    /// # Errors
    /// A poll period out of bounds: the service allows 1000 requests an hour.
    pub fn new(config: Config) -> anyhow::Result<Self> {
        ensure!(
            (10..=3600).contains(&config.poll_seconds),
            moli_i18n::tr!("pilotes.nuki.poll_seconds")
        );
        Ok(Self {
            latch: config.latch,
            pace: Pace {
                every: Duration::from_secs(config.poll_seconds),
                step: Duration::from_secs(2),
                settling: Duration::from_secs(30),
                pause: Duration::from_secs(60),
                refused: Duration::from_secs(600),
            },
            place: Place {
                host: API_HOST.to_owned(),
                port: 443,
                tls: true,
            },
        })
    }

    /// The same driver before a fake service on this very machine: for the
    /// tests of what starts it. It cannot reach anywhere else.
    #[doc(hidden)]
    #[must_use]
    pub fn on_loopback(mut self, port: u16) -> Self {
        self.place = Place {
            host: "127.0.0.1".to_owned(),
            port,
            tls: false,
        };
        self
    }

    /// The locks `token` gives sight of: one reading, nothing moves.
    ///
    /// Whether the token may also turn them cannot be asked without turning
    /// one: only the first order tells.
    ///
    /// # Errors
    /// What went wrong, without a word of the request.
    pub async fn look(&self, token: &str) -> Result<Vec<Found>, NoLook> {
        let api = Api {
            place: self.place.clone(),
            bearer: bearer(token).ok_or(NoLook::NoToken)?,
        };
        let locks = api.locks().await.map_err(|failure| {
            tracing::warn!(?failure, "Nuki: a token tried from the dashboard");
            match failure {
                Failure::Refused => NoLook::Refused,
                Failure::TooMany => NoLook::TooMany,
                Failure::Silent => NoLook::Silent,
                Failure::Status(_) | Failure::Unreadable => NoLook::Unreadable,
            }
        })?;
        Ok(locks
            .into_iter()
            .map(|lock| Found {
                state: lock.lock_state(),
                model: lock.model,
                online: lock.online,
                name: lock.name,
            })
            .collect())
    }
}

/// A lock of an account, as a person recognizes it before adding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: Option<String>,
    pub model: &'static str,
    /// The service reaches it now. If not, `state` is what it last said.
    pub online: bool,
    /// One of the words of `lock_state`, when it says one.
    pub state: Option<&'static str>,
}

/// Why a token shows no lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoLook {
    /// It cannot be a token at all.
    NoToken,
    /// Nuki does not take it, or it may not see the locks.
    Refused,
    TooMany,
    Silent,
    Unreadable,
}

impl Driver for Nuki {
    fn kind(&self) -> &'static str {
        "nuki"
    }

    fn run<'a>(&'a self, ctx: &'a mut DriverCtx) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(run(self, ctx))
    }
}

/// What a request can end in, beyond an answer.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// 401 or 403: the token, or its right to do this.
    Refused,
    /// 429.
    TooMany,
    Status(StatusCode),
    /// No answer, or one that is none: a request may have arrived all the same.
    Silent,
    Unreadable,
}

impl Failure {
    fn words(&self) -> String {
        match self {
            Self::Refused => moli_i18n::tr!("pilotes.nuki.jeton_refuse"),
            Self::TooMany => moli_i18n::tr!("pilotes.nuki.trop_de_demandes"),
            Self::Status(status) => {
                moli_i18n::tr!("pilotes.nuki.statut", status = status.as_u16())
            }
            Self::Silent => moli_i18n::tr!("pilotes.nuki.reseau"),
            Self::Unreadable => moli_i18n::tr!("pilotes.nuki.reponse_illisible"),
        }
    }
}

#[derive(Clone)]
struct Api {
    place: Place,
    bearer: HeaderValue,
}

impl Api {
    async fn exchange(
        &self,
        method: Method,
        path: &str,
        body: Option<&Json>,
        limit: Duration,
    ) -> Result<Vec<u8>, Failure> {
        let request = http::Request::builder()
            .method(method)
            .uri(path)
            .header(USER_AGENT, "moli-os")
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, self.bearer.clone());
        let request = match body {
            Some(body) => moli_net::json_body(request, body),
            None => moli_net::empty(request),
        }
        .map_err(|_| Failure::Unreadable)?;
        let Place { host, port, tls } = &self.place;
        // The underlying error is dropped on purpose: no request detail in a status.
        let (status, body) = moli_net::web(host, *port, *tls, request, limit, MAX_RESPONSE)
            .await
            .map_err(|_| Failure::Silent)?;
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Failure::Refused),
            StatusCode::TOO_MANY_REQUESTS => Err(Failure::TooMany),
            status if status.is_success() => Ok(body.to_vec()),
            status => Err(Failure::Status(status)),
        }
    }

    async fn locks(self) -> Result<Vec<Lock>, Failure> {
        let answer = self
            .exchange(Method::GET, "/smartlock", None, READ_TIMEOUT)
            .await?;
        model::locks(&answer).ok_or(Failure::Unreadable)
    }

    async fn act(&self, lock: u64, order: Order, limit: Duration) -> Result<(), Failure> {
        let path = format!("/smartlock/{lock}/action");
        let body = json!({ "action": order as u8 });
        self.exchange(Method::POST, &path, Some(&body), limit)
            .await
            .map(drop)
    }
}

fn spec(key: &str, label: String, kind: Kind, semantic: Semantic) -> PointSpec {
    PointSpec {
        key: key.into(),
        label: label.into(),
        kind,
        access: Access {
            read: true,
            write: false,
        },
        unit: None,
        semantic,
    }
}

fn words<'a>(values: impl IntoIterator<Item = &'a str>) -> Kind {
    Kind::Enum {
        values: values.into_iter().map(Into::into).collect(),
    }
}

/// What a lock has told of itself at least once in this run. A reading left out
/// of one answer must not take its point away.
#[derive(Clone, Copy, Debug, Default)]
struct Extras {
    door: bool,
    battery: bool,
    charging: bool,
}

impl Extras {
    fn with(self, lock: &Lock) -> Self {
        Self {
            door: self.door || lock.has_door_sensor(),
            battery: self.battery || lock.battery.is_some(),
            charging: self.charging || lock.charging.is_some(),
        }
    }
}

fn describe(ctx: &DriverCtx, id: &DeviceId, lock: &Lock, extras: Extras, latch: bool) -> Device {
    let mut points = vec![
        PointSpec {
            access: Access {
                read: true,
                write: true,
            },
            ..spec(
                "locked",
                moli_i18n::tr!("pilotes.nuki.verrouillee"),
                Kind::Binary,
                Semantic::Lock,
            )
        },
        spec(
            "lock_state",
            moli_i18n::tr!("pilotes.nuki.etat"),
            words(model::LOCK_STATES.iter().map(|(_, word)| *word)),
            Semantic::Other,
        ),
        // Each of these lets somebody in: an agent always asks a person.
        PointSpec {
            access: Access {
                read: false,
                write: true,
            },
            ..spec(
                "control",
                moli_i18n::tr!("pilotes.nuki.commande"),
                words(model::controls(latch).iter().copied()),
                Semantic::Control,
            )
        },
        spec(
            "battery_low",
            moli_i18n::tr!("pilotes.nuki.pile_faible"),
            Kind::Binary,
            Semantic::BatteryLow,
        ),
    ];
    if extras.door {
        points.push(spec(
            "contact",
            moli_i18n::tr!("pilotes.nuki.porte"),
            Kind::Binary,
            Semantic::Contact,
        ));
    }
    if extras.battery {
        points.push(PointSpec {
            unit: Some(Unit::Percent),
            ..spec(
                "battery",
                moli_i18n::tr!("pilotes.nuki.pile"),
                Kind::Numeric {
                    min: Some(0.0),
                    max: Some(100.0),
                    step: None,
                },
                Semantic::Battery,
            )
        });
    }
    if extras.charging {
        points.push(spec(
            "charging",
            moli_i18n::tr!("pilotes.nuki.en_charge"),
            Kind::Binary,
            Semantic::Other,
        ));
    }
    Device {
        id: id.clone(),
        instance: ctx.instance().clone(),
        native_name: lock.name.as_deref().unwrap_or("Nuki").into(),
        manufacturer: Some("Nuki".into()),
        model: Some(lock.model.into()),
        description: None,
        native_room: None,
        members: Vec::new(),
        points,
    }
}

fn reading<T: Into<Value>>(value: Option<T>) -> Value {
    value.map_or(Value::Null, Into::into)
}

/// An order to lock, until the lock says it is.
#[derive(Clone, Copy, Debug)]
struct Closing {
    until: Instant,
    /// The time went by and it still is not: the house was told.
    failed: bool,
}

/// What this run remembers of a lock.
#[derive(Debug)]
struct Seen {
    device: Device,
    extras: Extras,
    closing: Option<Closing>,
}

#[derive(Debug)]
struct House {
    latch: bool,
    pace: Pace,
    seen: HashMap<u64, Seen>,
    /// Failed readings in a row, and among them the refused ones.
    misses: u32,
    refusals: u32,
    /// The service gave its locks at least once in this run.
    met: bool,
    /// Until when the locks are read closely, after an order.
    settling: Option<Instant>,
}

impl House {
    /// What a reading says, and how long until the next one.
    fn heard(&mut self, ctx: &DriverCtx, answer: Result<Vec<Lock>, Failure>) -> Duration {
        let failure = match answer {
            Ok(locks) => {
                self.misses = 0;
                self.refusals = 0;
                self.met = true;
                self.publish(ctx, &locks);
                ctx.ready();
                self.tell(ctx, locks.is_empty());
                let now = Instant::now();
                self.settling = self.settling.filter(|until| now < *until);
                return if self.settling.is_some() {
                    self.pace.step
                } else {
                    self.pace.every
                };
            }
            Err(failure) => failure,
        };
        tracing::warn!(instance = %ctx.instance(), ?failure, "Nuki");
        self.misses += 1;
        self.refusals = if failure == Failure::Refused {
            self.refusals + 1
        } else {
            0
        };
        if self.refusals >= PATIENCE || (self.refusals > 0 && !self.met) {
            self.offline(ctx);
            ctx.wait_for(failure.words());
            return self.pace.refused.max(self.pace.every);
        }
        if self.misses >= PATIENCE {
            self.offline(ctx);
            ctx.warn(failure.words());
        }
        match failure {
            Failure::TooMany => self.pace.pause.max(self.pace.every),
            _ => self.pace.every,
        }
    }

    fn offline(&self, ctx: &DriverCtx) {
        for seen in self.seen.values() {
            ctx.set_availability(&seen.device.id, false);
        }
    }

    /// The one thing worth a person's eye: a door believed locked comes first.
    fn tell(&self, ctx: &DriverCtx, empty: bool) {
        let open: Vec<&str> = self
            .seen
            .values()
            .filter(|seen| seen.closing.is_some_and(|closing| closing.failed))
            .map(|seen| &*seen.device.native_name)
            .collect();
        if !open.is_empty() {
            ctx.warn(moli_i18n::tr!(
                "pilotes.nuki.pas_verrouillee",
                name = open.join(", ")
            ));
        } else if empty {
            ctx.warn(moli_i18n::tr!("pilotes.nuki.aucune_serrure"));
        } else {
            ctx.clear_warning();
        }
    }

    fn publish(&mut self, ctx: &DriverCtx, locks: &[Lock]) {
        let now = Instant::now();
        for lock in locks {
            let known = self.seen.remove(&lock.id);
            let extras = known
                .as_ref()
                .map(|seen| seen.extras)
                .unwrap_or_default()
                .with(lock);
            let id = ctx.device_id(&lock.id.to_string());
            let device = describe(ctx, &id, lock, extras, self.latch);
            if known.as_ref().is_none_or(|seen| seen.device != device) {
                ctx.upsert_device(device.clone());
            }
            let closing = known
                .and_then(|seen| seen.closing)
                .filter(|_| lock.locked() != Some(true))
                .map(|closing| Closing {
                    failed: closing.failed || now >= closing.until,
                    ..closing
                });
            ctx.set_state(&id, "locked", reading(lock.locked()));
            ctx.set_state(&id, "lock_state", reading(lock.lock_state()));
            ctx.set_state(&id, "battery_low", reading(lock.battery_low));
            if extras.door {
                ctx.set_state(&id, "contact", reading(lock.door_closed()));
            }
            if extras.battery {
                ctx.set_state(&id, "battery", reading(lock.battery));
            }
            if extras.charging {
                ctx.set_state(&id, "charging", reading(lock.charging));
            }
            ctx.set_availability(&id, lock.online);
            self.seen.insert(
                lock.id,
                Seen {
                    device,
                    extras,
                    closing,
                },
            );
        }
        for (native, seen) in &self.seen {
            if !locks.iter().any(|lock| lock.id == *native) {
                ctx.set_availability(&seen.device.id, false);
            }
        }
    }

    /// One order, from the hub to the service, at most once.
    async fn command(&mut self, api: &Api, command: CommandRequest) {
        let Some((native, seen)) = self
            .seen
            .iter_mut()
            .find(|(_, seen)| seen.device.id == command.device.id)
        else {
            command.reply_refused(moli_i18n::tr!("pilotes.nuki.serrure_inconnue"));
            return;
        };
        let Some(order) = model::order(&command.key, &command.value, self.latch) else {
            command.reply_refused(moli_i18n::tr!("pilotes.nuki.ordre_inconnu"));
            return;
        };
        let left = command
            .deadline
            .saturating_duration_since(std::time::Instant::now())
            .saturating_sub(MARGIN);
        if command.abandoned() || left < TOO_LATE {
            command.reply_refused(moli_i18n::tr!("pilotes.nuki.trop_tard"));
            return;
        }
        let outcome = api.act(*native, order, left).await;
        match outcome {
            // Said no: nothing moved, and the previous order still stands.
            Err(Failure::Refused) => {
                command.reply_refused(moli_i18n::tr!("pilotes.nuki.ordre_refuse"));
                return;
            }
            Err(failure @ Failure::TooMany) => {
                command.reply_refused(failure.words());
                return;
            }
            Err(Failure::Status(status)) if status.is_client_error() => {
                command.reply_refused(Failure::Status(status).words());
                return;
            }
            // Nobody knows whether it arrived: the lock itself will say.
            Err(failure) => {
                tracing::warn!(?failure, "Nuki: an order without a clear answer");
                command.reply_outcome_unknown();
            }
            Ok(()) => command.reply(Ok(())),
        }
        let until = Instant::now() + self.pace.settling;
        self.settling = Some(until);
        seen.closing = (order == Order::Lock).then_some(Closing {
            until,
            failed: false,
        });
    }
}

/// The token as it travels, hidden from every trace. `None` when it cannot be one.
fn bearer(token: &str) -> Option<HeaderValue> {
    let token = token.trim();
    let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    bearer.set_sensitive(true);
    (!token.is_empty()).then_some(bearer)
}

async fn run(driver: &Nuki, ctx: &mut DriverCtx) -> anyhow::Result<()> {
    // Restored readings are stale until this run hears from the service.
    for id in ctx.known_devices() {
        ctx.set_availability(&id, false);
    }
    let token = ctx.secret(TOKEN);
    let Some(bearer) = token.as_deref().and_then(bearer) else {
        ctx.wait_for(if token.is_some() {
            moli_i18n::tr!("pilotes.nuki.jeton_invalide")
        } else {
            moli_i18n::tr!("pilotes.nuki.jeton_manquant")
        });
        ctx.cancelled().await;
        return Ok(());
    };
    let api = Api {
        place: driver.place.clone(),
        bearer,
    };
    let mut house = House {
        latch: driver.latch,
        pace: driver.pace,
        seen: HashMap::new(),
        misses: 0,
        refusals: 0,
        met: false,
        settling: None,
    };
    // A reading goes on beside the orders: a slow service must not make
    // somebody wait in front of a door.
    let mut asked: Option<BoxFuture<'static, Result<Vec<Lock>, Failure>>> = None;
    let mut next = Instant::now();
    loop {
        tokio::select! {
            order = ctx.next_command() => {
                let Some(order) = order else { return Ok(()) };
                // What was asked before the order would tell of before it.
                asked = None;
                house.command(&api, order).await;
                next = Instant::now() + house.pace.step;
            }
            () = tokio::time::sleep_until(next), if asked.is_none() => {
                asked = Some(Box::pin(api.clone().locks()));
            }
            answer = async {
                match asked.as_mut() {
                    Some(reading) => reading.await,
                    None => std::future::pending().await,
                }
            } => {
                asked = None;
                next = Instant::now() + house.heard(ctx, answer);
            }
        }
    }
}
