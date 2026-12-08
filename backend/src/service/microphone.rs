//! Microphone session ownership, admission, cancellation and clip publication.
use super::{Busy, Service};
use crate::files::FileLock;
use crate::microphone::{self, Control};
use crate::native::Identity;
use crate::protocol::{Failure, Request, Result};
use crate::storage;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Session {
    owner: String,
    connection: Option<u64>,
    clip: Vec<u8>,
    cancel: Option<watch::Sender<Control>>,
    pending_owner: Option<String>,
    pending_connection: Option<u64>,
}

impl Session {
    fn clip_state(&self) -> &'static str {
        if self.clip.is_empty() {
            "idle"
        } else {
            "ready"
        }
    }

    fn clear_clip(&mut self) {
        self.clip.fill(0);
        self.clip = Vec::new();
    }
}

impl Service {
    fn publish_microphone(&self, owner: &str, phase: &str, error: &str) {
        self.update_state(|state| {
            state["microphone"] = json!({"owner": owner, "state": phase, "error": error});
        });
    }

    pub(super) async fn stop_microphone(&self, owner: Option<&str>, discard: bool) {
        let mut session = self.microphone.lock().await;
        if let Some(pending) = session.pending_owner.as_deref() {
            let matches_pending = owner.is_none_or(|o| o == pending);
            let matches_saved = owner.is_none_or(|o| o == session.owner);
            if matches_saved && discard {
                session.clear_clip();
                if owner.is_none() {
                    session.connection = None;
                }
            }
            if matches_pending {
                if let Some(cancel) = &session.cancel {
                    cancel.send_modify(|control| {
                        if discard {
                            *control = Control::Discard;
                        } else if *control == Control::Continue {
                            *control = Control::Stop;
                        }
                    });
                }
            }
            return;
        }
        if owner.is_some_and(|owner| session.owner != owner) {
            return;
        }
        if discard {
            session.clear_clip();
            session.connection = None;
        }
        if let Some(cancel) = &session.cancel {
            // Closing/discarding a session is final even if an older stop
            // request is handled later, before the recording task exits.
            cancel.send_modify(|control| {
                if discard {
                    *control = Control::Discard;
                } else if *control == Control::Continue {
                    *control = Control::Stop;
                }
            });
        } else if discard {
            let owner = session.owner.clone();
            drop(session);
            self.publish_microphone(&owner, "idle", "");
        }
    }

    pub(super) async fn stop_microphone_for_connection(&self, connection: u64) {
        let mut session = self.microphone.lock().await;
        if session.pending_connection == Some(connection) {
            if let Some(cancel) = &session.cancel {
                cancel.send_modify(|control| *control = Control::Discard);
            }
        }
        if session.connection != Some(connection) {
            return;
        }
        session.clear_clip();
        session.connection = None;
        if let Some(cancel) = &session.cancel {
            if session.pending_owner.is_none() {
                cancel.send_modify(|control| *control = Control::Discard);
            }
        } else {
            let owner = session.owner.clone();
            drop(session);
            self.publish_microphone(&owner, "idle", "");
        }
    }

    pub(super) async fn stop_microphone_if_idle(&self) {
        let mut session = self.microphone.lock().await;
        if *self.users.borrow() != 0 {
            return;
        }
        session.clear_clip();
        session.connection = None;
        if let Some(cancel) = &session.cancel {
            cancel.send_modify(|control| *control = Control::Discard);
        } else {
            let owner = session.owner.clone();
            drop(session);
            self.publish_microphone(&owner, "idle", "");
        }
    }

    pub(super) async fn start_microphone(
        self: &Arc<Self>,
        request: &Request,
        connection: Option<u64>,
    ) -> Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Start {
            owner: String,
            record: bool,
            identity: Option<Identity>,
        }
        let params = request.params::<Start>()?;
        if storage::require_identifier(&params.owner, 128).is_err() {
            return Err(Failure::new("invalid_params", "Invalid microphone owner"));
        }
        if self.draining.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Failure::new("disconnected", "Audio service is stopping"));
        }
        let native = self
            .native
            .clone()
            .ok_or_else(|| Failure::new("disconnected", "Native audio is unavailable"))?;
        let transaction = self
            .mutation
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::new("busy", "Another audio operation is active"))?;
        let receiver = {
            let mut session = self.microphone.lock().await;
            if session.cancel.is_some() || session.pending_owner.is_some() {
                return Err(Failure::new("busy", "A microphone test is active"));
            }
            if !params.record && (session.owner != params.owner || session.clip.is_empty()) {
                return Err(Failure::new("no_clip", "Record a microphone test first"));
            }
            let (cancel, receiver) = watch::channel(Control::Continue);
            session.cancel = Some(cancel);
            session.pending_owner = Some(params.owner.clone());
            session.pending_connection = connection;
            receiver
        };
        self.set_busy_for(true, "microphone");
        self.publish_microphone(&params.owner, "starting", "");
        let prepared = FileLock::mutation().await.and_then(|lock| {
            if self.draining.load(std::sync::atomic::Ordering::SeqCst) {
                Err(Failure::new("disconnected", "Audio service is stopping"))
            } else if *receiver.borrow() == Control::Continue {
                Ok(lock)
            } else {
                Err(Failure::new(
                    "cancelled",
                    "Microphone test was cancelled before starting",
                ))
            }
        });
        let lock = match prepared {
            Ok(lock) => lock,
            Err(error) => {
                let (owner, clip_state) = {
                    let mut session = self.microphone.lock().await;
                    session.cancel = None;
                    session.pending_owner = None;
                    session.pending_connection = None;
                    (session.owner.clone(), session.clip_state())
                };
                self.set_busy(false);
                self.publish_microphone(&owner, clip_state, "");
                return Err(error);
            }
        };
        let clip = {
            let mut session = self.microphone.lock().await;
            session.pending_owner = None;
            session.pending_connection = None;
            if *receiver.borrow() != Control::Continue {
                session.cancel = None;
                let (owner, clip_state) = (session.owner.clone(), session.clip_state());
                drop(session);
                drop(lock);
                self.set_busy(false);
                self.publish_microphone(&owner, clip_state, "");
                return Err(Failure::new(
                    "cancelled",
                    "Microphone test was cancelled before starting",
                ));
            }
            let clip = if params.record {
                session.clear_clip();
                Vec::new()
            } else if session.owner == params.owner {
                session.clip.clone()
            } else {
                Vec::new()
            };
            if !params.record && clip.is_empty() {
                session.cancel = None;
                let (owner, clip_state) = (session.owner.clone(), session.clip_state());
                drop(session);
                drop(lock);
                self.set_busy(false);
                self.publish_microphone(&owner, clip_state, "");
                return Err(Failure::new("no_clip", "Record a microphone test first"));
            }
            session.owner = params.owner.clone();
            session.connection = connection;
            clip
        };
        let phase = if params.record {
            "recording"
        } else {
            "playing"
        };
        self.publish_microphone(&params.owner, phase, "");
        let service = self.clone();
        tokio::spawn(async move {
            let _transaction = transaction;
            let _lock = lock;
            let _busy = Busy(&service);
            let result =
                microphone::run(params.record, &native, params.identity, clip, receiver).await;
            let mut session = service.microphone.lock().await;
            let discarded = session
                .cancel
                .as_ref()
                .is_some_and(|c| *c.borrow() == Control::Discard);
            session.cancel = None;
            let error = result
                .as_ref()
                .err()
                .map(|e| e.message.clone())
                .unwrap_or_default();
            if discarded || (params.record && result.is_err()) {
                session.clear_clip();
                if discarded {
                    session.connection = None;
                }
            } else if let Ok(clip) = result {
                session.clip = clip;
            }
            let clip_state = session.clip_state();
            drop(_lock);
            drop(_busy);
            drop(_transaction);
            // Publish terminal state after releasing mutation locks so callers
            // observing `ready`/`idle` can immediately start another operation,
            // while still holding `session` so a new microphone test cannot
            // publish ahead of this terminal state.
            service.publish_microphone(&params.owner, clip_state, &error);
            drop(session);
        });
        Ok(json!({"started":true}))
    }

    pub(super) async fn stop_microphone_request(&self, request: &Request) -> Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stop {
            owner: String,
            discard: bool,
        }
        let params = request.params::<Stop>()?;
        if storage::require_identifier(&params.owner, 128).is_err() {
            return Err(Failure::new("invalid_params", "Invalid microphone owner"));
        }
        self.stop_microphone(Some(&params.owner), params.discard)
            .await;
        Ok(json!({"stopping":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_late_stop_cannot_undo_discard() {
        let service = Service::new().unwrap();
        let (cancel, receiver) = watch::channel(Control::Continue);
        {
            let mut session = service.microphone.lock().await;
            session.owner = "closing-window".into();
            session.clip = vec![1, 2];
            session.cancel = Some(cancel);
        }
        service.stop_microphone(Some("closing-window"), true).await;
        service.stop_microphone(Some("closing-window"), false).await;
        assert_eq!(*receiver.borrow(), Control::Discard);
        assert!(service.microphone.lock().await.clip.is_empty());
    }

    #[tokio::test]
    async fn connection_close_discards_owned_session_and_clip() {
        let service = Service::new().unwrap();
        let (cancel, receiver) = watch::channel(Control::Continue);
        {
            let mut session = service.microphone.lock().await;
            session.owner = "advanced-window".into();
            session.connection = Some(7);
            session.clip = vec![9, 8, 7];
            session.cancel = Some(cancel);
        }
        // Unrelated connection must not affect session.
        service.connection_closed(99).await;
        assert_eq!(*receiver.borrow(), Control::Continue);
        assert_eq!(service.microphone.lock().await.clip.len(), 3);
        // Owning connection disconnect must discard clip and signal Discard.
        service.connection_closed(7).await;
        assert_eq!(*receiver.borrow(), Control::Discard);
        let session = service.microphone.lock().await;
        assert!(session.clip.is_empty());
        assert_eq!(session.clip.capacity(), 0);
        assert_eq!(session.connection, None);
    }
}
