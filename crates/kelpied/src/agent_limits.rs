//! Which agents are at their subscription's usage limit, and until when: the daemon's memory of what the sessions
//! reported (a hook's rate-limit stop, a chat's limit line), used by the roster's pick to skip a limited seat.
//!
//! In memory only, never persisted: a limit is short-lived, a restart loses little, and a file would risk a stale
//! "limited" long past the reset. An entry whose reset time is unknown holds for an hour, the agents' shortest window.

use std::collections::BTreeMap;

/// Environment variables that select or label an agent's account on a session.
pub const ACCOUNT_ENV_KEYS: &[&str] = &["CLAUDE_CONFIG_DIR", "CODEX_HOME", "OMP_PROFILE", "KELPIE_ACCOUNT"];

/// Canonical account key for `(agent, env)` ("default" when the session uses the agent's default home/slot).
pub fn account_key(agent: &str, env: &BTreeMap<String, String>) -> String {
    let norm_path = |s: &str| {
        let p = s.trim().replace('\\', "/");
        let p = p.trim_end_matches('/');
        if cfg!(windows) { p.to_lowercase() } else { p.to_string() }
    };
    let explicit_tag = env.get("KELPIE_ACCOUNT").map(|s| s.trim()).filter(|s| !s.is_empty());
    match agent {
        "claude" => env
            .get("CLAUDE_CONFIG_DIR")
            .map(|s| norm_path(s))
            .filter(|s| !s.is_empty())
            .or_else(|| explicit_tag.map(str::to_string))
            .unwrap_or_else(|| "default".into()),
        "codex" => env
            .get("CODEX_HOME")
            .map(|s| norm_path(s))
            .filter(|s| !s.is_empty())
            .or_else(|| explicit_tag.map(str::to_string))
            .unwrap_or_else(|| "default".into()),
        "omp" => env
            .get("OMP_PROFILE")
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| explicit_tag.map(str::to_string))
            .unwrap_or_else(|| "default".into()),
        "agy" | "devin" => explicit_tag.unwrap_or("default").to_string(),
        _ => "default".into(),
    }
}

/// An unknown reset holds this long (the shortest usage window of the subscriptions).
const UNKNOWN_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Default)]
pub struct AgentLimits {
    until: BTreeMap<(String, String), u64>,
}

impl AgentLimits {
    /// Default-account convenience wrapper for [`Self::set_account`].
    #[allow(dead_code)]
    pub fn set(&mut self, agent: &str, reset_at: Option<u64>, now: u64) {
        self.set_account(agent, "default", reset_at, now);
    }

    /// `(agent, account)` hit its usage limit until `reset_at` (ms since the epoch), or for an hour when unknown.
    pub fn set_account(&mut self, agent: &str, account: &str, reset_at: Option<u64>, now: u64) {
        if agent.is_empty() || agent.len() > 64 || account.len() > 512 {
            return;
        }
        let acct = if account.is_empty() { "default" } else { account };
        let until = reset_at.unwrap_or(now + UNKNOWN_MS);
        // A later report never shortens what an earlier one said: the reset is the safer reading.
        let entry = self.until.entry((agent.to_string(), acct.to_string())).or_insert(until);
        *entry = (*entry).max(until);
    }

    /// Default-account convenience wrapper for [`Self::limited_account_until`].
    #[allow(dead_code)]
    pub fn limited_until(&self, agent: &str, now: u64) -> Option<u64> {
        self.limited_account_until(agent, "default", now)
    }

    /// Until when `(agent, account)` is limited at `now`; nothing once the time has passed.
    pub fn limited_account_until(&self, agent: &str, account: &str, now: u64) -> Option<u64> {
        let acct = if account.is_empty() { "default" } else { account };
        self.until.get(&(agent.to_string(), acct.to_string())).copied().filter(|until| *until > now)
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
        // A passed reset answers nothing even while the entry lingers.
        assert_eq!(limits.limited_until("claude", 11_000), None);
        assert_eq!(limits.until.get(&("codex".into(), "default".into())), Some(&UNKNOWN_MS));
    }

    #[test]
    fn limiting_one_account_leaves_other_accounts_of_the_same_agent_available() {
        let mut limits = AgentLimits::default();
        let env_a: BTreeMap<String, String> = [("CLAUDE_CONFIG_DIR".into(), "/data/accounts/claude/acc-a".into())].into();
        let env_b: BTreeMap<String, String> = [("CLAUDE_CONFIG_DIR".into(), "/data/accounts/claude/acc-b".into())].into();
        limits.set_account("claude", &account_key("claude", &env_a), Some(50_000), 1_000);
        assert_eq!(limits.limited_account_until("claude", &account_key("claude", &env_a), 2_000), Some(50_000));
        assert_eq!(limits.limited_account_until("claude", &account_key("claude", &env_b), 2_000), None);
        assert_eq!(limits.limited_account_until("claude", "default", 2_000), None);
    }
}
