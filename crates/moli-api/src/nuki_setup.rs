//! The Nuki locks of an account, added from the dashboard: an owner gives a
//! token of Nuki Web, sees the locks it opens onto, and adds them. The
//! executable owns what is stored and the driver's lifetime. The token goes
//! to the vault and never comes back out.
//!
//! A token turns a lock: beyond the house's code, only an owner gives, changes
//! or removes one.

use std::fmt::Debug;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use moli_core::Origin;
use moli_runtime::{BoxFuture, Hub};
use serde::{Deserialize, Serialize};

pub use crate::airzone_setup::SetupError;
use crate::{
    caller::Caller, people::People, people::PersonRef, people_api::is_owner, rest::origin,
    session::Sessions,
};

/// Longest token taken. Nuki's are far shorter.
pub const MAX_TOKEN: usize = 512;

/// « What does this token see? »
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NukiProbe {
    pub token: String,
}

impl Debug for NukiProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NukiProbe").field("token", &"…").finish()
    }
}

/// « Add them », or « change this »: without a token, the one Moli holds stays.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NukiInstall {
    #[serde(default)]
    pub token: Option<String>,
    /// Offer the orders that pull the latch, which open the door.
    pub latch: bool,
}

impl Debug for NukiInstall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NukiInstall")
            .field("token", &self.token.as_ref().map(|_| "…"))
            .field("latch", &self.latch)
            .finish()
    }
}

/// How the house holds its Nuki locks. `source`: `none`, `dashboard` (added
/// here) or `configuration` (written in `moli.toml`: changed there only).
#[derive(Clone, Debug, Serialize)]
pub struct NukiStatus {
    pub source: &'static str,
    pub latch: bool,
    pub running: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct NukiLock {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub model: &'static str,
    pub online: bool,
    /// A word of the driver's `lock_state`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NukiFound {
    pub locks: Vec<NukiLock>,
}

pub trait NukiSetup: Send + Sync + Debug {
    fn status(&self) -> BoxFuture<'_, NukiStatus>;
    fn probe(&self, request: NukiProbe) -> BoxFuture<'_, Result<NukiFound, SetupError>>;
    fn install(
        &self,
        request: NukiInstall,
        actor: String,
    ) -> BoxFuture<'_, Result<NukiStatus, SetupError>>;
    fn remove(&self, actor: String) -> BoxFuture<'_, Result<NukiStatus, SetupError>>;
}

/// `None`: this Moli was built without the Nuki brick.
#[derive(Clone)]
pub(crate) struct Setup(pub Option<Arc<dyn NukiSetup>>);

/// A token as Nuki Web gives it: one word, nothing a header cannot carry.
fn token_is_valid(token: &str) -> bool {
    let token = token.trim();
    !token.is_empty() && token.len() <= MAX_TOKEN && token.bytes().all(|b| b.is_ascii_graphic())
}

/// A person at the dashboard, with the code, who owns this house.
#[allow(clippy::result_large_err)]
fn gate(
    hub: &Hub,
    headers: &HeaderMap,
    humans: &Sessions,
    persons: &People,
    caller: &Caller,
) -> Result<(), Response> {
    if origin(hub, headers, humans, caller) != Origin::Ui {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    if !is_owner(caller, humans, persons, headers) {
        // Another code would change nothing: said apart from « who are you? ».
        return Err((
            StatusCode::FORBIDDEN,
            Json(SetupError::new("owner_required")),
        )
            .into_response());
    }
    Ok(())
}

/// `GET /api/integrations/nuki`: the household's card, before any code. No
/// secret, no lock: whether there is something to add or to change.
pub(crate) async fn status(Extension(Setup(setup)): Extension<Setup>, caller: Caller) -> Response {
    if caller.person.as_ref().is_some_and(PersonRef::is_guest) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match setup {
        Some(setup) => Json(setup.status().await).into_response(),
        None => SetupError::new("unavailable").into_response(),
    }
}

/// `POST /api/integrations/nuki/probe`: the locks a token sees. Nothing is kept.
pub(crate) async fn probe(
    State(hub): State<Hub>,
    Extension(humans): Extension<Arc<Sessions>>,
    Extension(persons): Extension<Arc<People>>,
    Extension(Setup(setup)): Extension<Setup>,
    caller: Caller,
    headers: HeaderMap,
    Json(request): Json<NukiProbe>,
) -> Response {
    if let Err(no) = gate(&hub, &headers, &humans, &persons, &caller) {
        return no;
    }
    if !token_is_valid(&request.token) {
        return SetupError::new("invalid_token").into_response();
    }
    let Some(setup) = setup else {
        return SetupError::new("unavailable").into_response();
    };
    match setup.probe(request).await {
        Ok(found) => Json(found).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /api/integrations/nuki`: adds the locks, or changes what was given.
pub(crate) async fn install(
    State(hub): State<Hub>,
    Extension(humans): Extension<Arc<Sessions>>,
    Extension(persons): Extension<Arc<People>>,
    Extension(Setup(setup)): Extension<Setup>,
    caller: Caller,
    headers: HeaderMap,
    Json(request): Json<NukiInstall>,
) -> Response {
    if let Err(no) = gate(&hub, &headers, &humans, &persons, &caller) {
        return no;
    }
    if request.token.as_deref().is_some_and(|t| !token_is_valid(t)) {
        return SetupError::new("invalid_token").into_response();
    }
    let Some(setup) = setup else {
        return SetupError::new("unavailable").into_response();
    };
    match setup.install(request, caller.describe()).await {
        Ok(status) => Json(status).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `DELETE /api/integrations/nuki`: the driver stops, the token is erased.
pub(crate) async fn remove(
    State(hub): State<Hub>,
    Extension(humans): Extension<Arc<Sessions>>,
    Extension(persons): Extension<Arc<People>>,
    Extension(Setup(setup)): Extension<Setup>,
    caller: Caller,
    headers: HeaderMap,
) -> Response {
    if let Err(no) = gate(&hub, &headers, &humans, &persons, &caller) {
        return no;
    }
    let Some(setup) = setup else {
        return SetupError::new("unavailable").into_response();
    };
    match setup.remove(caller.describe()).await {
        Ok(status) => Json(status).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_one_plain_word() {
        assert!(token_is_valid(" 0123abcdef \n"));
        assert!(token_is_valid(&"a".repeat(MAX_TOKEN)));
        for bad in ["", "  ", "two words", "tab\there", "é", "a\r\nHost: x"] {
            assert!(!token_is_valid(bad), "{bad:?}");
        }
        assert!(!token_is_valid(&"a".repeat(MAX_TOKEN + 1)));
    }

    #[test]
    fn a_token_shows_in_no_trace() {
        let probe = NukiProbe {
            token: "s3cret".into(),
        };
        let install = NukiInstall {
            token: Some("s3cret".into()),
            latch: true,
        };
        for trace in [format!("{probe:?}"), format!("{install:?}")] {
            assert!(!trace.contains("s3cret"), "{trace}");
        }
    }
}
