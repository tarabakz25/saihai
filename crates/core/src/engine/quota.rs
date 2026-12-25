//! How much of an account's limits is used. Agents that run anyway are asked;
//! none is started for it.

use super::Engine;
use crate::agent::AgentHandle;
use crate::model::*;
use anyhow::{Result, anyhow};
use std::sync::{Arc, Weak};
use tokio::sync::oneshot;

/// A running agent that can be asked.
pub(super) type Asked = (AgentKind, Weak<dyn AgentHandle>);

fn quota_key(kind: AgentKind) -> String {
    format!("quota:{}", kind.as_str())
}

impl Engine {
    pub(super) fn load_quota(&self) {
        for kind in AgentKind::ALL {
            let stored = self.setting(&quota_key(*kind));
            if let Some(quota) = stored.and_then(|json| serde_json::from_str(&json).ok()) {
                self.quota.lock().insert(*kind, quota);
            }
        }
    }

    pub(super) fn note_running(&self, session: &Session, handle: &Arc<dyn AgentHandle>) {
        let mut handles = self.handles.lock();
        handles.retain(|_, (_, handle)| handle.strong_count() > 0);
        handles.insert(session.id.clone(), (session.agent, Arc::downgrade(handle)));
    }

    /// Reads the limits anew from an agent that runs. Returns `false` when
    /// there is none to ask, and what was known stays.
    pub async fn refresh_quota(&self, kind: AgentKind) -> Result<bool> {
        let asked: Vec<_> = {
            let handles = self.handles.lock();
            let running = handles.values().filter(|(agent, _)| *agent == kind);
            running.map(|(_, handle)| handle.clone()).collect()
        };
        let mut failed = None;
        for handle in asked {
            let (sender, answer) = oneshot::channel();
            match handle.upgrade() {
                Some(handle) => handle.ask_quota(sender),
                None => continue,
            }
            match answer.await {
                Ok(Ok(quota)) => {
                    self.keep_quota(kind, quota);
                    return Ok(true);
                }
                Ok(Err(error)) => failed = Some(error),
                // It ended in the meantime.
                Err(_) => {}
            }
        }
        failed.map_or(Ok(false), |error| {
            Err(anyhow!("{} did not say: {error:#}", kind.label()))
        })
    }

    /// Takes in what an agent said by itself.
    pub(super) fn keep_limits(&self, kind: AgentKind, limits: Vec<Limit>) {
        let account = self.quota.lock().get(&kind).and_then(|q| q.account.clone());
        let quota = Quota {
            account,
            limits: Some(limits),
            read_at: now(),
        };
        self.keep_quota(kind, quota);
    }

    fn keep_quota(&self, kind: AgentKind, quota: Quota) {
        let json = serde_json::to_string(&quota).unwrap_or_default();
        self.quota.lock().insert(kind, quota);
        self.set_setting(&quota_key(kind), &json);
        self.changed.notify_one();
    }
}
