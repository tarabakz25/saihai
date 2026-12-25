//! What an agent says about the limits of its account. The numbers come from
//! the adapter; nobody here looks at a login or asks a provider.

use crate::model::{Limit, LimitState, Quota, now};
use agent_client_protocol::Agent;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthStatusRequest, AuthStatusResponse, QuotaMeter, QuotaMeterStatus,
    QuotaPool, QuotaStatusRequest,
};
use anyhow::{Context as _, Result, anyhow};
use std::time::Duration;

/// The adapters give up on their own reading before this.
const LIMIT: Duration = Duration::from_secs(20);

/// From here a limit is worth a warning, if the agent has no word of its own.
const NEARLY: f64 = 90.;

/// The pools that hold the limits of the plan itself.
const PLAN: [&str; 2] = ["plan", "codex"];

/// What an agent offered to say when it was started.
#[derive(Clone, Copy)]
pub(super) struct Reports {
    quota: bool,
    account: bool,
}

impl Reports {
    pub fn of(abilities: &AgentCapabilities) -> Self {
        Self {
            quota: abilities.quota.is_some(),
            account: abilities.auth.status.is_some(),
        }
    }
}

pub(super) async fn ask(cx: &ConnectionTo<Agent>, reports: Reports) -> Result<Quota> {
    if !reports.quota {
        return Ok(Quota {
            read_at: now(),
            ..Quota::default()
        });
    }
    let pools = async {
        let answer = cx.send_request(QuotaStatusRequest::new()).block_task();
        tokio::time::timeout(LIMIT, answer)
            .await
            .context("the agent did not answer in time")?
            .map_err(|e| anyhow!("{e}"))
    };
    let account = async {
        if !reports.account {
            return None;
        }
        let answer = cx.send_request(AuthStatusRequest::new()).block_task();
        // The limits are worth showing without a name.
        name(tokio::time::timeout(LIMIT, answer).await.ok()?.ok()?)
    };
    let (pools, account) = tokio::join!(pools, account);
    Ok(Quota {
        account,
        limits: Some(limits(pools?.pools)),
        read_at: now(),
    })
}

/// Only the name of the account is taken, not whose it is.
fn name(status: AuthStatusResponse) -> Option<String> {
    let mut accounts = status.accounts.into_iter();
    let used = accounts.find(|account| account.active != Some(false))?;
    Some(used.label).filter(|label| !label.trim().is_empty())
}

pub(super) fn limits(pools: Vec<QuotaPool>) -> Vec<Limit> {
    let mut limits = Vec::new();
    for pool in pools {
        let of_plan = PLAN.contains(&&*pool.pool_id.0);
        let meters: Vec<_> = pool.meters.iter().filter(|m| !is_balance(m)).collect();
        for meter in &meters {
            let own = meter.label.clone();
            let own = own.unwrap_or_else(|| meter.meter_id.to_string());
            let name = match &pool.label {
                // "Opus weekly" says more than its "Weekly limit".
                Some(pool) if !of_plan && meters.len() == 1 => pool.clone(),
                Some(pool) if !of_plan => format!("{pool} · {own}"),
                _ => own,
            };
            let used_percent = used(meter);
            limits.push(Limit {
                name,
                used_percent,
                resets_at: meter.resets_at.as_deref().and_then(moment),
                state: state(meter.status.as_ref(), used_percent),
            });
        }
    }
    limits
}

/// Credits that are left are no limit, and having none is no trouble.
fn is_balance(meter: &QuotaMeter) -> bool {
    meter.remaining.is_some() && meter.used_percent.is_none() && meter.limit.is_none()
}

fn used(meter: &QuotaMeter) -> Option<f64> {
    let share = || match (meter.used, meter.limit) {
        (Some(used), Some(limit)) if limit > 0. => Some(used / limit * 100.),
        _ => None,
    };
    let percent = meter.used_percent.or_else(share)?;
    (percent.is_finite() && percent >= 0.).then_some(percent)
}

fn moment(time: &str) -> Option<i64> {
    let time = chrono::DateTime::parse_from_rfc3339(time).ok()?;
    Some(time.timestamp_millis())
}

fn state(said: Option<&QuotaMeterStatus>, used: Option<f64>) -> LimitState {
    match (said, used) {
        (Some(QuotaMeterStatus::Ok), _) => LimitState::Fine,
        (Some(QuotaMeterStatus::Warning), _) => LimitState::Warning,
        (Some(QuotaMeterStatus::Exceeded), _) => LimitState::Exceeded,
        (_, Some(used)) if used >= 100. => LimitState::Exceeded,
        (_, Some(used)) if used >= NEARLY => LimitState::Warning,
        _ => LimitState::Fine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(pools: Value) -> Vec<Limit> {
        limits(serde_json::from_value(pools).unwrap())
    }

    #[test]
    fn reads_what_claude_says() {
        let found = read(json!([
            { "poolId": "plan", "label": "Plan usage", "state": "available", "meters": [
                { "meterId": "five_hour", "label": "5-hour limit", "usedPercent": 16.5,
                  "window": "PT5H", "resetsAt": "1970-01-01T00:01:00.000Z", "status": "ok" },
                { "meterId": "seven_day", "label": "Weekly limit", "status": "warning" },
            ] },
            { "poolId": "seven_day_fable", "label": "Fable weekly", "state": "exhausted", "meters": [
                { "meterId": "seven_day", "label": "Weekly limit", "usedPercent": 100, "resetsAt": "soon" },
            ] },
            { "poolId": "extra_usage", "label": "Extra usage", "state": "unavailable", "meters": [] },
        ]));
        let limit = |name: &str, used_percent, resets_at, state| Limit {
            name: name.into(),
            used_percent,
            resets_at,
            state,
        };
        assert_eq!(
            found,
            [
                limit("5-hour limit", Some(16.5), Some(60_000), LimitState::Fine),
                // Nothing is made up for what was not said.
                limit("Weekly limit", None, None, LimitState::Warning),
                limit("Fable weekly", Some(100.), None, LimitState::Exceeded),
            ]
        );
    }

    #[test]
    fn reads_what_codex_says() {
        let found = read(json!([
            { "poolId": "codex", "meters": [
                { "meterId": "primary", "usedPercent": 92, "label": "5h limit" },
                { "meterId": "secondary", "usedPercent": 3 },
            ] },
            { "poolId": "spark", "label": "Spark", "meters": [
                { "meterId": "primary", "usedPercent": 0, "label": "5h limit" },
                { "meterId": "secondary", "usedPercent": 1, "label": "Weekly limit" },
            ] },
            { "poolId": "credits", "label": "Credits", "state": "exhausted", "meters": [
                { "meterId": "balance", "unit": "credits", "remaining": 0, "status": "exceeded" },
                { "meterId": "spend_cap", "label": "Monthly spend limit", "used": 5, "limit": 20 },
            ] },
        ]));
        let found: Vec<_> = found
            .iter()
            .map(|limit| (limit.name.as_str(), limit.used_percent, limit.state))
            .collect();
        assert_eq!(
            found,
            [
                ("5h limit", Some(92.), LimitState::Warning),
                ("secondary", Some(3.), LimitState::Fine),
                ("Spark · 5h limit", Some(0.), LimitState::Fine),
                ("Spark · Weekly limit", Some(1.), LimitState::Fine),
                // Having bought no credits is not a limit that was reached.
                ("Credits", Some(25.), LimitState::Fine),
            ]
        );
    }

    #[test]
    fn an_account_is_named_and_no_more() {
        let status = |value| serde_json::from_value(value).unwrap();
        let known = json!({ "state": "authenticated", "accounts": [
            { "label": "Old", "active": false },
            { "label": "Claude Max", "active": true, "email": "someone@example.com" },
        ] });
        assert_eq!(name(status(known)).as_deref(), Some("Claude Max"));
        assert_eq!(name(status(json!({ "state": "unknown" }))), None);
    }
}
