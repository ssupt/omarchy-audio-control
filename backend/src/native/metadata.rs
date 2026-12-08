//! Checked metadata writes on the existing PipeWire thread.
use super::{
    Completion, Graph, Handle, Identity, Message, MetadataValue, Proxies, validate_identity,
};
use crate::protocol::{Failure, Result};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Clone)]
pub struct Change {
    pub store: &'static str,
    pub id: u32,
    pub subject: u32,
    pub key: String,
    pub before: Option<MetadataValue>,
    pub after: Option<MetadataValue>,
}

#[derive(Clone)]
pub struct Batch {
    pub generation: String,
    pub changes: Vec<Change>,
    pub nodes: Vec<Identity>,
    /// Admission-only destination identities that must exist on forward apply,
    /// but may vanish before rollback (ID reuse with a different serial is still rejected).
    pub target_nodes: Vec<Identity>,
    /// Compare at admission only; the operation may change these values.
    pub checks: Vec<Change>,
}

pub(super) struct Command {
    pub batch: Batch,
    pub completion: Completion,
}

pub fn value<'a>(graph: &'a Graph, store: &str, key: &str) -> Option<&'a MetadataValue> {
    subject_value(graph, store, 0, key)
}

pub fn subject_value<'a>(
    graph: &'a Graph,
    store: &str,
    subject: u32,
    key: &str,
) -> Option<&'a MetadataValue> {
    graph.metadata.get(store)?.get(&format!("{subject}:{key}"))
}

impl Batch {
    fn validate_inner(&self, graph: &Graph, allow_vanished_targets: bool) -> Result<()> {
        if !graph.ready
            || !graph.connected
            || graph.generation != self.generation
            || self
                .changes
                .iter()
                .chain(&self.checks)
                .any(|c| graph.metadata_ids.get(c.store) != Some(&c.id))
        {
            return Err(Failure::new(
                "stale_graph",
                "Audio settings changed; refresh before retrying",
            ));
        }
        for identity in &self.nodes {
            // A stream can close while its operation is queued. Never write
            // metadata for a vanished subject or an ID reused by another node.
            if graph.nodes.contains_key(&identity.id)
                || !self
                    .changes
                    .iter()
                    .any(|c| c.subject == identity.id && c.subject != 0)
            {
                validate_identity(graph, identity)?;
            }
        }
        for identity in &self.target_nodes {
            if !allow_vanished_targets || graph.nodes.contains_key(&identity.id) {
                validate_identity(graph, identity)?;
            }
        }
        Ok(())
    }

    fn validate(&self, graph: &Graph) -> Result<()> {
        self.validate_inner(graph, false)
    }

    fn active(change: &Change, graph: &Graph) -> bool {
        change.subject == 0 || graph.nodes.contains_key(&change.subject)
    }

    pub(super) fn apply(&self, graph: &Graph, proxies: &Proxies) -> Result<()> {
        self.validate(graph)?;
        // Check every precondition before starting the batch. A companion's
        // newer value must not be overwritten by an operation waiting in the queue.
        for change in self
            .changes
            .iter()
            .chain(&self.checks)
            .filter(|c| Self::active(c, graph))
        {
            if subject_value(graph, change.store, change.subject, &change.key)
                != change.before.as_ref()
            {
                return Err(Failure::new(
                    "conflict",
                    "Audio setting changed before the operation started",
                ));
            }
            if !proxies.metadata.contains_key(&change.id) {
                return Err(Failure::new("stale_graph", "Audio settings disappeared"));
            }
        }
        for change in self.changes.iter().filter(|c| Self::active(c, graph)) {
            if change.before == change.after {
                continue;
            }
            proxies.metadata[&change.id].metadata.set_property(
                change.subject,
                &change.key,
                change.after.as_ref().map(|v| v.type_.as_str()),
                change.after.as_ref().map(|v| v.value.as_str()),
            );
        }
        Ok(())
    }

    pub fn confirmed(&self, graph: &Graph) -> bool {
        self.validate(graph).is_ok()
            && self
                .changes
                .iter()
                .filter(|c| Self::active(c, graph))
                .all(|c| subject_value(graph, c.store, c.subject, &c.key) == c.after.as_ref())
    }

    pub fn rollback(&self, graph: &Graph) -> Result<Self> {
        self.validate_inner(graph, true)?;
        let mut rollback = self.clone();
        for check in &mut rollback.checks {
            check.before = subject_value(graph, check.store, check.subject, &check.key).cloned();
            check.after = check.before.clone();
        }
        rollback.changes.retain(|c| Self::active(c, graph));
        rollback.nodes.retain(|n| graph.nodes.contains_key(&n.id));
        rollback.target_nodes.clear();
        for change in &mut rollback.changes {
            let current = subject_value(graph, change.store, change.subject, &change.key).cloned();
            if current != change.before && current != change.after {
                return Err(Failure::unknown(
                    "Another client changed the audio setting; rollback was skipped",
                ));
            }
            change.after = change.before.take();
            change.before = current;
        }
        Ok(rollback)
    }
}

impl Handle {
    pub async fn metadata(&self, batch: Batch) -> Result<()> {
        batch.validate(&self.snapshot())?;
        let permit = self
            .inner
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::new("busy", "Native command queue is full"))?;
        let sender = self
            .inner
            .sender
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Failure::new("disconnected", "PipeWire is unavailable"))?;
        let (reply, receive) = oneshot::channel();
        let mut state = self.subscribe();
        sender
            .send(Message::Metadata(Command {
                batch: batch.clone(),
                completion: Completion {
                    reply,
                    _permit: permit,
                },
            }))
            .map_err(|_| Failure::new("disconnected", "PipeWire is unavailable"))?;
        drop(sender);
        tokio::time::timeout(Duration::from_secs(3), async {
            receive.await.map_err(|_| {
                Failure::unknown("PipeWire disconnected during the setting change")
            })??;
            loop {
                let graph = state.borrow_and_update().clone();
                batch.validate(&graph).map_err(|_| {
                    Failure::unknown("Audio settings disappeared during the change")
                })?;
                if batch.confirmed(&graph) {
                    return Ok(());
                }
                state.changed().await.map_err(|_| {
                    Failure::unknown("PipeWire disconnected during the setting change")
                })?;
            }
        })
        .await
        .map_err(|_| Failure::unknown("Audio setting change was not confirmed"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_metadata_and_concurrent_writes_are_not_rolled_back() {
        let before = MetadataValue {
            subject: 0,
            key: "test".into(),
            value: "false".into(),
            type_: "Spa:String:JSON".into(),
        };
        let after = MetadataValue {
            value: "true".into(),
            ..before.clone()
        };
        let mut graph = Graph {
            connected: true,
            ready: true,
            generation: "session".into(),
            ..Graph::default()
        };
        graph.metadata_ids.insert("sm-settings".into(), 10);
        graph
            .metadata
            .entry("sm-settings".into())
            .or_default()
            .insert("0:test".into(), after.clone());
        let batch = Batch {
            generation: "session".into(),
            nodes: vec![],
            target_nodes: vec![],
            checks: vec![],
            changes: vec![Change {
                store: "sm-settings",
                id: 10,
                subject: 0,
                key: "test".into(),
                before: Some(before.clone()),
                after: Some(after),
            }],
        };
        assert!(batch.confirmed(&graph));
        assert_eq!(
            batch.rollback(&graph).unwrap().changes[0].after,
            Some(before)
        );
        graph
            .metadata
            .get_mut("sm-settings")
            .unwrap()
            .get_mut("0:test")
            .unwrap()
            .value = "external".into();
        assert!(batch.rollback(&graph).is_err());
        assert_eq!(
            batch.apply(&graph, &Proxies::default()).unwrap_err().code,
            "conflict"
        );
        graph.metadata_ids.insert("sm-settings".into(), 11);
        assert_eq!(batch.validate(&graph).unwrap_err().code, "stale_graph");
        assert!(!batch.confirmed(&graph));
    }
    #[test]
    fn node_identity_guards_reject_reuse_and_skip_vanished_stream_subjects() {
        let mut graph = Graph {
            connected: true,
            ready: true,
            generation: "test".into(),
            ..Graph::default()
        };
        graph.metadata_ids.insert("default".into(), 10);
        graph.nodes.insert(
            20,
            super::super::Node {
                id: 20,
                serial: "100".into(),
                ..Default::default()
            },
        );
        let batch = Batch {
            generation: "test".into(),
            nodes: vec![Identity {
                generation: "test".into(),
                id: 20,
                serial: "100".into(),
            }],
            target_nodes: vec![],
            checks: vec![],
            changes: vec![Change {
                store: "default",
                id: 10,
                subject: 20,
                key: "target.object".into(),
                before: None,
                after: None,
            }],
        };
        assert!(batch.confirmed(&graph));
        graph.nodes.get_mut(&20).unwrap().serial = "101".into();
        assert_eq!(
            batch.apply(&graph, &Proxies::default()).unwrap_err().code,
            "stale_node"
        );
        assert!(batch.rollback(&graph).is_err());
        graph.nodes.remove(&20);
        assert!(batch.apply(&graph, &Proxies::default()).is_ok());
        assert!(batch.rollback(&graph).unwrap().changes.is_empty());
    }
    #[test]
    fn admission_checks_reject_a_new_default_without_writing_metadata() {
        let mut graph = Graph {
            connected: true,
            ready: true,
            generation: "test".into(),
            ..Graph::default()
        };
        graph.metadata_ids.insert("default".into(), 10);
        let value = MetadataValue {
            subject: 0,
            key: "default.audio.sink".into(),
            value: "old".into(),
            type_: "Spa:String:JSON".into(),
        };
        let batch = Batch {
            generation: "test".into(),
            nodes: vec![],
            target_nodes: vec![],
            changes: vec![],
            checks: vec![Change {
                store: "default",
                id: 10,
                subject: 0,
                key: value.key.clone(),
                before: Some(value.clone()),
                after: None,
            }],
        };
        graph.metadata.entry("default".into()).or_default().insert(
            "0:default.audio.sink".into(),
            MetadataValue {
                value: "external".into(),
                ..value
            },
        );
        assert_eq!(
            batch.apply(&graph, &Proxies::default()).unwrap_err().code,
            "conflict"
        );
    }

    #[test]
    fn rollback_allows_vanished_target_node_but_rejects_target_id_reuse() {
        let mut graph = Graph {
            connected: true,
            ready: true,
            generation: "test".into(),
            ..Graph::default()
        };
        graph.metadata_ids.insert("default".into(), 10);
        graph.nodes.insert(
            30,
            super::super::Node {
                id: 30,
                serial: "300".into(),
                ..Default::default()
            },
        );
        let before = MetadataValue {
            subject: 0,
            key: "default.configured.audio.sink".into(),
            value: r#"{"name":"old"}"#.into(),
            type_: "Spa:String:JSON".into(),
        };
        let after = MetadataValue {
            value: r#"{"name":"new"}"#.into(),
            ..before.clone()
        };
        graph
            .metadata
            .entry("default".into())
            .or_default()
            .insert("0:default.configured.audio.sink".into(), after.clone());
        let batch = Batch {
            generation: "test".into(),
            nodes: vec![],
            target_nodes: vec![Identity {
                generation: "test".into(),
                id: 30,
                serial: "300".into(),
            }],
            checks: vec![],
            changes: vec![Change {
                store: "default",
                id: 10,
                subject: 0,
                key: "default.configured.audio.sink".into(),
                before: Some(before.clone()),
                after: Some(after),
            }],
        };
        // Target ID reused by a different node must fail rollback.
        graph.nodes.get_mut(&30).unwrap().serial = "301".into();
        assert_eq!(batch.rollback(&graph).err().unwrap().code, "stale_node");
        // Vanished target device must still allow rollback to restore prior metadata.
        graph.nodes.remove(&30);
        assert_eq!(
            batch.apply(&graph, &Proxies::default()).unwrap_err().code,
            "stale_node"
        );
        let rollback = batch.rollback(&graph).unwrap();
        assert!(rollback.target_nodes.is_empty());
        assert_eq!(rollback.changes[0].after, Some(before));
    }
}
