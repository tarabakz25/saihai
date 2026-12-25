//! What GitHub wants the person to see, and the faces of the people there.

use super::Engine;
use crate::github::Github;
use crate::model::*;
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The setting that holds the inbox between two starts of the app.
const KEY: &str = "github_inbox";

/// A picture is fetched again after this long.
const FACE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long one that could not be fetched is left alone.
const FACE_PAUSE: Duration = Duration::from_secs(10 * 60);
/// Pictures fetched at the same time.
const FACES_AT_ONCE: usize = 6;

/// The file that holds a person's picture. A login is not trusted to be a
/// good name for one.
fn face_file(home: &Path, login: &str) -> PathBuf {
    let name: String = login
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c if c.is_ascii_alphanumeric() || c == '-' => c,
            _ => '_',
        })
        .collect();
    home.join("avatars").join(name)
}

fn is_old(file: &Path) -> bool {
    let written = file.metadata().and_then(|meta| meta.modified());
    written.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > FACE_AGE))
}

impl Engine {
    pub(super) fn load_inbox(&self) {
        let stored = self.setting(KEY);
        if let Some(inbox) = stored.and_then(|json| serde_json::from_str(&json).ok()) {
            *self.inbox.lock() = Arc::new(inbox);
        }
    }

    pub(super) async fn sync_inbox(&self, github: &Github) {
        let (notifications, requests) =
            tokio::join!(github.notifications(), github.review_requests());
        self.change_inbox(|inbox| {
            inbox.error = None;
            match notifications {
                Ok(notifications) => {
                    inbox.notifications = notifications;
                    inbox.read = true;
                    // An answer from just before they were marked.
                    let marked = self.marked.lock();
                    for entry in &mut inbox.notifications {
                        if marked
                            .get(&entry.id)
                            .is_some_and(|at| *at >= entry.updated_at)
                        {
                            entry.unread = false;
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "could not read the notifications");
                    inbox.error = Some(format!("{error:#}"));
                }
            }
            match requests {
                Ok(requests) => inbox.review_requests = requests,
                Err(error) => {
                    tracing::warn!(%error, "could not read the review requests");
                    inbox.error.get_or_insert(format!("{error:#}"));
                }
            }
        });
    }

    fn change_inbox(&self, change: impl FnOnce(&mut GithubInbox)) {
        let next = {
            let mut inbox = self.inbox.lock();
            let mut next = (**inbox).clone();
            change(&mut next);
            if next == **inbox {
                return;
            }
            *inbox = Arc::new(next);
            inbox.clone()
        };
        match serde_json::to_string(&*next) {
            Ok(json) => self.set_setting(KEY, &json),
            Err(error) => tracing::error!(%error, "could not save the notifications"),
        }
        self.changed.notify_one();
    }

    /// Marks a notification read, here at once and then on GitHub.
    pub async fn mark_notification_read(&self, id: &str) -> Result<()> {
        let known = self.inbox.lock().clone();
        let entry = known.notifications.iter().find(|n| n.id == id);
        let Some(entry) = entry.filter(|n| n.unread) else {
            return Ok(());
        };
        let github = self.github()?;
        let set = |unread: bool| {
            self.change_inbox(|inbox| {
                let same = |n: &&mut Notification| n.id == id && n.updated_at == entry.updated_at;
                if let Some(entry) = inbox.notifications.iter_mut().find(same) {
                    entry.unread = unread;
                }
            });
        };
        self.marked.lock().insert(id.into(), entry.updated_at);
        set(false);
        let result = github.mark_notification_read(id).await;
        if result.is_err() {
            self.marked.lock().remove(id);
            set(true);
        }
        result
    }

    // ---- Faces ----

    /// A person's picture on GitHub. Fetched in the background the first
    /// time; the state is published again once it is there.
    pub fn face(&self, login: &str) -> Option<PathBuf> {
        if login.is_empty() {
            return None;
        }
        let mut faces = self.faces.lock();
        let due = |face: &Face| face.asked.is_some_and(|at| at.elapsed() > FACE_PAUSE);
        match faces.get(login) {
            Some(face) if face.file.is_some() || !due(face) => return face.file.clone(),
            _ => {}
        }
        let file = face_file(&self.home, login);
        let here = file.is_file();
        let wanted = !here || is_old(&file);
        let face = Face {
            file: here.then_some(file),
            asked: wanted.then(Instant::now),
        };
        faces.insert(login.into(), face.clone());
        if wanted {
            self.faces_wanted.lock().push(login.into());
            self.draw.notify_one();
        }
        face.file
    }

    /// Fetches the pictures that [`Engine::face`] did not have.
    pub(super) async fn draw_faces(self: Arc<Self>) {
        loop {
            self.draw.notified().await;
            // Asked for before the app was connected.
            while self.github().is_err() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            loop {
                let some: Vec<String> = {
                    let mut wanted = self.faces_wanted.lock();
                    let count = wanted.len().min(FACES_AT_ONCE);
                    wanted.drain(..count).collect()
                };
                if some.is_empty() {
                    break;
                }
                let mut work = tokio::task::JoinSet::new();
                for login in some {
                    let engine = self.clone();
                    work.spawn(async move {
                        if let Err(error) = engine.draw_face(&login).await {
                            tracing::debug!(%error, login, "could not fetch a picture");
                        }
                    });
                }
                while work.join_next().await.is_some() {}
                self.changed.notify_one();
            }
        }
    }

    async fn draw_face(&self, login: &str) -> Result<()> {
        let picture = self.github()?.face(login).await?;
        let file = face_file(&self.home, login);
        if let Some(folder) = file.parent() {
            tokio::fs::create_dir_all(folder).await?;
        }
        // Never read while it is half written.
        let partial = file.with_extension("partial");
        tokio::fs::write(&partial, picture).await?;
        tokio::fs::rename(&partial, &file).await?;
        self.faces.lock().insert(
            login.into(),
            Face {
                file: Some(file),
                asked: None,
            },
        );
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(super) struct Face {
    file: Option<PathBuf>,
    /// When it was last put on the list of those to fetch.
    asked: Option<Instant>,
}

/// By login.
pub(super) type Faces = HashMap<String, Face>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_stays_in_its_folder() {
        let home = Path::new("/home");
        let file = |login| face_file(home, login);
        assert_eq!(file("Some-One"), Path::new("/home/avatars/some-one"));
        assert_eq!(file("bot[bot]"), Path::new("/home/avatars/bot_bot_"));
        assert_eq!(file("../../x"), Path::new("/home/avatars/______x"));
    }
}
