//! Which agents are at their subscription's usage limit, and until when: the daemon's memory of what the sessions
//! reported (a hook's rate-limit stop, a chat's limit line), used by the roster's pick to skip a limited seat.
//!
//! In memory only, never persisted: a limit is short-lived, a restart loses little, and a file would risk a stale
//! "limited" long past the reset. An entry whose reset time is unknown holds for an hour, the agents' shortest window.

use std::collections::BTreeMap;

/// An unknown reset holds this long (the shortest usage window of the subscriptions).
const UNKNOWN_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Default)]
pub struct AgentLimits {
    until: BTreeMap<String, u64>,
}

impl AgentLimits {
    /// `agent` hit its usage limit until `reset_at` (ms since the epoch), or for an hour when that is unknown.
    pub fn set(&mut self, agent: &str, reset_at: Option<u64>, now: u64) {
        if agent.is_empty() || agent.len() > 64 {
            return;
        }
        let until = reset_at.unwrap_or(now + UNKNOWN_MS);
        // A later report never shortens what an earlier one said: the reset is the safer reading.
        let entry = self.until.entry(agent.to_string()).or_insert(until);
        *entry = (*entry).max(until);
    }

    /// Until when `agent` is limited at `now`; nothing once the time has passed (and the entry is forgotten on write).
    pub fn limited_until(&self, agent: &str, now: u64) -> Option<u64> {
        self.until.get(agent).copied().filter(|until| *until > now)
    }

    /// Drops what has passed.
    pub fn prune(&mut self, now: u64) {
        self.until.retain(|_, until| *until > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_holds_until_its_reset_and_an_unknown_one_an_hour() {
        let mut limits = AgentLimits::default();
        limits.set("claude", Some(10_000), 0);
        assert_eq!(limits.limited_until("claude", 9_999), Some(10_000));
        assert_eq!(limits.limited_until("claude", 10_000), None);
        limits.set("codex", None, 0);
        assert_eq!(limits.limited_until("codex", UNKNOWN_MS - 1), Some(UNKNOWN_MS));
        assert_eq!(limits.limited_until("codex", UNKNOWN_MS), None);
        // A later report never shortens the reset.
        limits.set("claude", Some(5_000), 0);
        assert_eq!(limits.limited_until("claude", 0), Some(10_000));
        limits.prune(11_000);
        assert!(limits.until.get("claude").is_none());
        assert_eq!(limits.until.get("codex"), Some(&UNKNOWN_MS));
    }
}
