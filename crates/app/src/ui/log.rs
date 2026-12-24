//! Reading a session's log for a screen, off the UI thread.

use crate::state::State;
use gpui_kit::*;
use saihai_core::model::{Entry, Live, Session, Snapshot};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// The conversation with a channel's main agent.
    Channel(String),
    /// The work of one task's agent.
    Task(String),
}

/// Follows a log. Call [`Log::refresh`] from the owner's `render`; it asks for
/// the entries only when there are new ones, and notifies its observers.
pub struct Log {
    pub source: Source,
    pub entries: Arc<Vec<Entry>>,
    /// False until the first read has finished.
    pub loaded: bool,
    seen: Option<(usize, u64)>,
    reading: Option<Task<()>>,
}

impl Log {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            entries: Arc::default(),
            loaded: false,
            seen: None,
            reading: None,
        }
    }

    /// The session that is being written to now.
    pub fn session(&self, now: &Snapshot) -> Option<Session> {
        match &self.source {
            Source::Channel(id) => now.main_session(id).cloned(),
            Source::Task(id) => {
                let session = now.task(id)?.session_id.clone()?;
                now.sessions.iter().find(|s| s.id == session).cloned()
            }
        }
    }

    /// What its agent is doing at the moment.
    pub fn live(&self, now: &Snapshot) -> Live {
        self.session(now)
            .and_then(|s| now.live.get(&s.id).cloned())
            .unwrap_or_default()
    }

    /// Changes whenever there is something new to read.
    fn version(&self, now: &Snapshot) -> (usize, u64) {
        let mut count = 0;
        let mut revisions = 0;
        for session in &now.sessions {
            let ours = match &self.source {
                Source::Channel(id) => &session.channel_id == id && session.task_id.is_none(),
                Source::Task(id) => session.task_id.as_ref() == Some(id),
            };
            if ours {
                count += 1;
                revisions += now.live.get(&session.id).map_or(0, |live| live.revision);
            }
        }
        (count, revisions)
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let version = self.version(&state.now);
        if self.reading.is_some() || self.seen == Some(version) {
            return;
        }
        self.seen = Some(version);
        let (engine, source) = (state.engine.clone(), self.source.clone());
        let read = cx.background_spawn(async move {
            match &source {
                Source::Channel(id) => engine.conversation(id),
                Source::Task(id) => engine.task_log(id),
            }
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let entries = read.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = None;
                this.loaded = true;
                match entries {
                    Ok(entries) => this.entries = Arc::new(entries),
                    Err(error) => tracing::warn!(%error, "could not read a log"),
                }
                cx.notify();
            });
        }));
    }
}
