//! What the Nuki Web API says of a lock, and what an order becomes on the wire.
//! Pure: no network, no clock.

use moli_core::Value;
use serde::Deserialize;
use serde_json::Value as Json;

/// The values of `lock_state`, in the order of the API's codes.
pub(crate) const LOCK_STATES: &[(i64, &str)] = &[
    (0, "uncalibrated"),
    (1, "locked"),
    (2, "unlocking"),
    (3, "unlocked"),
    (4, "locking"),
    (5, "unlatched"),
    (6, "unlocked_lock_n_go"),
    (7, "unlatching"),
    (224, "wrong_entry_code"),
    (225, "wrong_fingerprint"),
    (253, "starting"),
    (254, "motor_blocked"),
];

/// An order, with its code in the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
    Unlock = 1,
    Lock = 2,
    /// Pulls the latch: the door opens.
    Unlatch = 3,
    LockNGo = 4,
    LockNGoUnlatch = 5,
}

/// The words of `control`. Each says « unlock » or « open »: that is how the
/// guard knows an order that lets somebody in, and « lock 'n' go » or
/// « unlatch » would tell it nothing.
const UNLOCK_THEN_LOCK: &str = "unlock_then_lock";
const OPEN_DOOR: &str = "open_door";
const OPEN_THEN_LOCK: &str = "open_door_then_lock";

/// What `control` offers. The orders that pull the latch only when the house
/// says this door may be opened from afar.
pub(crate) fn controls(latch: bool) -> &'static [&'static str] {
    if latch {
        &[UNLOCK_THEN_LOCK, OPEN_DOOR, OPEN_THEN_LOCK]
    } else {
        &[UNLOCK_THEN_LOCK]
    }
}

/// The order a value written on `key` asks for, `None` when it asks for none.
pub(crate) fn order(key: &str, value: &Value, latch: bool) -> Option<Order> {
    match (key, value) {
        ("locked", Value::Bool(true)) => Some(Order::Lock),
        ("locked", Value::Bool(false)) => Some(Order::Unlock),
        ("control", Value::Text(word)) => match word.as_ref() {
            UNLOCK_THEN_LOCK => Some(Order::LockNGo),
            OPEN_DOOR if latch => Some(Order::Unlatch),
            OPEN_THEN_LOCK if latch => Some(Order::LockNGoUnlatch),
            _ => None,
        },
        _ => None,
    }
}

/// A lock, as the service last heard from it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Lock {
    pub id: u64,
    pub name: Option<String>,
    pub model: &'static str,
    /// The service reaches it now. If not, the rest is what it last said.
    pub online: bool,
    state: Option<i64>,
    door: Option<i64>,
    /// Remaining charge, only for the locks that tell it.
    pub battery: Option<f64>,
    pub battery_low: Option<bool>,
    pub charging: Option<bool>,
}

impl Lock {
    /// Whether it is locked. Only « locked » is: a bolt on its way, either way,
    /// holds nothing yet. Blocked, not calibrated or just started, nobody knows.
    pub fn locked(&self) -> Option<bool> {
        match self.state? {
            1 => Some(true),
            2..=7 => Some(false),
            _ => None,
        }
    }

    pub fn lock_state(&self) -> Option<&'static str> {
        let state = self.state?;
        LOCK_STATES
            .iter()
            .find(|(code, _)| *code == state)
            .map(|(_, word)| *word)
    }

    /// Whether a door sensor is paired and on (0: none, 1: off, 240: removed).
    pub fn has_door_sensor(&self) -> bool {
        self.door.is_some_and(|code| !matches!(code, 0 | 1 | 240))
    }

    /// The door itself: `true` is closed, as every `contact` of the house.
    pub fn door_closed(&self) -> Option<bool> {
        match self.door? {
            2 => Some(true),
            3 => Some(false),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLock {
    smartlock_id: u64,
    #[serde(rename = "type")]
    kind: i64,
    name: Option<String>,
    server_state: Option<i64>,
    state: Option<RawState>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawState {
    state: Option<i64>,
    door_state: Option<i64>,
    battery_critical: Option<bool>,
    battery_charging: Option<bool>,
    battery_charge: Option<f64>,
}

/// The locks of an account. An Opener and an old Box are no locks: left out.
/// A device this version cannot read hides itself, never the others.
///
/// `None` when the answer is no list at all.
pub(crate) fn locks(answer: &[u8]) -> Option<Vec<Lock>> {
    let Json::Array(entries) = serde_json::from_slice(answer).ok()? else {
        return None;
    };
    let mut locks: Vec<Lock> = Vec::new();
    for entry in entries {
        let Ok(raw) = serde_json::from_value::<RawLock>(entry) else {
            tracing::warn!("Nuki: a device of the account cannot be read");
            continue;
        };
        let model = match raw.kind {
            0 => "Smart Lock (1/2)",
            3 => "Smart Door",
            4 => "Smart Lock (3/4)",
            5 => "Smart Lock (5, Go, Pro, Ultra)",
            _ => continue,
        };
        if locks.iter().any(|known| known.id == raw.smartlock_id) {
            continue;
        }
        let state = raw.state.unwrap_or_default();
        locks.push(Lock {
            id: raw.smartlock_id,
            name: raw
                .name
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty()),
            model,
            // 1 to 3: the account lost its right on the lock; 4: offline.
            online: raw.server_state.is_none_or(|code| code == 0),
            state: state.state,
            door: state.door_state,
            battery: state
                .battery_charge
                .filter(|charge| (0.0..=100.0).contains(charge)),
            battery_low: state.battery_critical,
            charging: state.battery_charging,
        });
    }
    Some(locks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ACCOUNT: &[u8] = include_bytes!("../../../integrations/nuki/fixtures/smartlock.json");

    fn one(state: &Json) -> Lock {
        let list = json!([{ "smartlockId": 1, "type": 4, "state": state }]);
        locks(list.to_string().as_bytes()).unwrap().remove(0)
    }

    #[test]
    fn an_account_gives_its_locks_and_leaves_the_opener_out() {
        let locks = locks(ACCOUNT).unwrap();
        assert_eq!(locks.len(), 2);
        let front = &locks[0];
        assert_eq!(
            (front.id, front.name.as_deref()),
            (17_179_869_185, Some("Entrée"))
        );
        assert!(front.online);
        assert_eq!(front.locked(), Some(true));
        assert_eq!(front.lock_state(), Some("locked"));
        assert!(front.has_door_sensor());
        assert_eq!(front.door_closed(), Some(true));
        assert_eq!(front.battery, Some(82.0));
        assert_eq!(front.battery_low, Some(false));
        assert_eq!(front.charging, Some(false));
        // An older one, out of reach: no door sensor, no charge.
        let back = &locks[1];
        assert!(!back.online);
        assert!(!back.has_door_sensor());
        assert_eq!((back.battery, back.charging), (None, None));
        assert_eq!(back.battery_low, Some(true));
    }

    #[test]
    fn only_locked_is_locked() {
        for (code, locked, word) in [
            (0, None, Some("uncalibrated")),
            (1, Some(true), Some("locked")),
            (2, Some(false), Some("unlocking")),
            (3, Some(false), Some("unlocked")),
            (4, Some(false), Some("locking")),
            (5, Some(false), Some("unlatched")),
            (6, Some(false), Some("unlocked_lock_n_go")),
            (7, Some(false), Some("unlatching")),
            (224, None, Some("wrong_entry_code")),
            (253, None, Some("starting")),
            (254, None, Some("motor_blocked")),
            (255, None, None),
            (99, None, None),
            (-1, None, None),
        ] {
            let lock = one(&json!({ "state": code }));
            assert_eq!(lock.locked(), locked, "{code}");
            assert_eq!(lock.lock_state(), word, "{code}");
        }
        assert_eq!(one(&json!({})).locked(), None);
        assert_eq!(one(&json!(null)).locked(), None);
    }

    #[test]
    fn a_door_is_told_only_by_a_paired_sensor() {
        for (code, sensor, closed) in [
            (0, false, None),
            (1, false, None),
            (2, true, Some(true)),
            (3, true, Some(false)),
            (4, true, None),
            (5, true, None),
            (240, false, None),
            (255, true, None),
        ] {
            let lock = one(&json!({ "state": 1, "doorState": code }));
            assert_eq!(lock.has_door_sensor(), sensor, "{code}");
            assert_eq!(lock.door_closed(), closed, "{code}");
        }
    }

    #[test]
    fn an_absurd_charge_is_no_charge() {
        for charge in [json!(-1), json!(101), json!(null)] {
            assert_eq!(one(&json!({ "batteryCharge": charge })).battery, None);
        }
    }

    #[test]
    fn a_device_that_cannot_be_read_never_hides_the_others() {
        let list = json!([
            { "type": 4, "name": "sans identifiant" },
            { "smartlockId": "17", "type": 4 },
            { "smartlockId": 7, "type": 5, "name": "  " },
            { "smartlockId": 7, "type": 5, "name": "deux fois" },
            { "smartlockId": 8, "type": 2, "name": "Opener" },
            { "smartlockId": 9, "type": 1, "name": "Box" },
            { "smartlockId": 10, "type": 42 },
        ]);
        let locks = locks(list.to_string().as_bytes()).unwrap();
        assert_eq!(locks.len(), 1);
        assert_eq!((locks[0].id, locks[0].name.as_deref()), (7, None));
    }

    #[test]
    fn what_is_no_list_is_no_answer() {
        for answer in ["", "<html>", "{}", r#"{"detailMessage":"no"}"#, "null"] {
            assert!(locks(answer.as_bytes()).is_none(), "{answer}");
        }
        assert_eq!(locks(b"[]").unwrap(), []);
    }

    #[test]
    fn an_order_is_one_action_and_the_latch_is_a_choice() {
        let text = |word: &str| Value::from(word);
        for (key, value, without, with) in [
            (
                "locked",
                Value::Bool(true),
                Some(Order::Lock),
                Some(Order::Lock),
            ),
            (
                "locked",
                Value::Bool(false),
                Some(Order::Unlock),
                Some(Order::Unlock),
            ),
            (
                "control",
                text("unlock_then_lock"),
                Some(Order::LockNGo),
                Some(Order::LockNGo),
            ),
            ("control", text("open_door"), None, Some(Order::Unlatch)),
            (
                "control",
                text("open_door_then_lock"),
                None,
                Some(Order::LockNGoUnlatch),
            ),
            ("control", text("unlatch"), None, None),
            ("control", Value::Bool(true), None, None),
            ("locked", text("unlock"), None, None),
            ("lock_state", text("unlocked"), None, None),
        ] {
            assert_eq!(order(key, &value, false), without, "{key} {value:?}");
            assert_eq!(order(key, &value, true), with, "{key} {value:?}");
        }
        assert_eq!(
            [
                Order::Unlock,
                Order::Lock,
                Order::Unlatch,
                Order::LockNGo,
                Order::LockNGoUnlatch
            ]
            .map(|order| order as u8),
            [1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn everything_offered_is_an_order_and_says_that_it_opens() {
        for latch in [false, true] {
            for word in controls(latch) {
                assert!(
                    order("control", &Value::from(*word), latch).is_some(),
                    "{word}"
                );
                assert!(word.contains("open") || word.contains("unlock"), "{word}");
            }
        }
    }
}
