//! Snapshot publication and persisted-store observation.
use super::{Busy, Service};
use crate::native;
use crate::protocol::{
    self, Failure, MAX_FRAME_BYTES, MAX_SNAPSHOT_BYTES, Request, Response, Result,
};
use crate::storage::{self, Kind};
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

fn catalog_fingerprint(graph: &native::Graph) -> u64 {
    let mut hasher = DefaultHasher::new();
    graph.generation.hash(&mut hasher);
    graph.ready.hash(&mut hasher);
    graph.nodes.len().hash(&mut hasher);
    for node in graph.nodes.values() {
        node.id.hash(&mut hasher);
        node.serial.hash(&mut hasher);
        node.properties.hash(&mut hasher);
        (!node.state.is_empty()).hash(&mut hasher);
    }
    graph.devices.len().hash(&mut hasher);
    for device in graph.devices.values() {
        device.id.hash(&mut hasher);
        device.revision.hash(&mut hasher);
        device.catalog_ready.hash(&mut hasher);
        device.properties.hash(&mut hasher);
    }
    graph.metadata.len().hash(&mut hasher);
    for (name, entries) in &graph.metadata {
        name.hash(&mut hasher);
        entries.len().hash(&mut hasher);
        for (key, value) in entries {
            key.hash(&mut hasher);
            value.subject.hash(&mut hasher);
            value.key.hash(&mut hasher);
            value.value.hash(&mut hasher);
            value.type_.hash(&mut hasher);
        }
    }
    hasher.finish()
}

pub(super) fn enforce_snapshot_budget(state: &mut Value) {
    if protocol::encode(state).is_ok_and(|encoded| encoded.len() <= MAX_SNAPSHOT_BYTES) {
        return;
    }
    if let Some(report) = state.get_mut("diagnostics").and_then(Value::as_object_mut) {
        report.insert("snapshot".into(), Value::Null);
        report.insert(
            "error".into(),
            json!("Diagnostics snapshot omitted because total state exceeded the transfer limit"),
        );
    }
}

impl Service {
    pub(super) fn update_state(&self, change: impl FnOnce(&mut Value)) {
        self.state.send_modify(|state| {
            let value = Arc::make_mut(state);
            // Assign under the same lock as publication so concurrent graph/file
            // updates cannot publish a decreasing revision.
            let revision = value["revision"]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            change(value);
            value["revision"] = json!(revision.to_string());
        });
    }

    pub(super) fn publish_graph(&self, graph: &native::Graph) {
        let fingerprint = catalog_fingerprint(graph);
        let catalog_changed = {
            let mut catalog = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
            if graph.sequence != 0 && graph.sequence <= catalog.last_sequence {
                return;
            }
            if graph.sequence != 0 {
                catalog.last_sequence = graph.sequence;
            }
            let changed = !catalog.initialized || catalog.fingerprint != fingerprint;
            if changed {
                catalog.fingerprint = fingerprint;
                catalog.initialized = true;
            }
            changed
        };
        let links = json!(graph.links.values().collect::<Vec<_>>());
        let links_changed = self.state.borrow()["links"] != links;
        let routes_and_outputs = if catalog_changed || links_changed {
            Some((
                crate::routing::snapshot(graph),
                crate::outputs::snapshot(graph),
            ))
        } else {
            None
        };
        let catalog_fields = if catalog_changed {
            let (profiles, ports) = native::catalog::snapshot(graph);
            Some((
                profiles,
                ports,
                native::catalog::input_loopbacks(graph),
                native::catalog::recording_route_loopbacks(graph),
                crate::pcm::snapshot(graph),
            ))
        } else {
            None
        };
        let master = crate::outputs::master_snapshot(graph);
        let nodes = json!(graph.nodes.values().collect::<Vec<_>>());
        let devices = json!(graph.devices.values().collect::<Vec<_>>());
        let metadata = json!(graph.metadata);
        let policies = super::policy::snapshot(graph);

        self.update_state(|state| {
            if let Some((routes, outputs)) = routes_and_outputs {
                state["routes"] = routes;
                state["outputs"] = outputs;
            } else if state["links"] != links {
                state["routes"] = crate::routing::snapshot(graph);
                state["outputs"] = crate::outputs::snapshot(graph);
            }
            if let Some((profiles, ports, input_loopbacks, recording_loopbacks, pcm_devices)) =
                catalog_fields
            {
                let revision = state["catalogRevision"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
                    + 1;
                state["catalogRevision"] = json!(revision.to_string());
                state["profiles"] = profiles;
                state["ports"] = ports;
                state["inputLoopbacks"] = input_loopbacks;
                state["recordingRouteLoopbacks"] = recording_loopbacks;
                state["pcmDevices"] = pcm_devices;
            }
            state["connected"] = json!(graph.connected);
            state["graphReady"] = json!(graph.ready);
            state["catalogReady"] = json!(native::catalog::ready(graph));
            state["generation"] = json!(graph.generation);
            state["error"] = json!(graph.error);
            state["master"] = master;
            state["nodes"] = nodes;
            state["devices"] = devices;
            state["links"] = links;
            state["metadata"] = metadata;
            state["policies"] = policies;
        });
    }

    pub(super) async fn reload_stores(&self) -> Result<()> {
        let Some(storage) = self.storage.clone() else {
            return Ok(());
        };
        let _store_sync = self.store_sync.lock().await;
        let stores =
            tokio::task::spawn_blocking(move || Kind::ALL.map(|kind| (kind, storage.read(kind))))
                .await
                .map_err(|_| Failure::new("internal_error", "Store reader stopped"))?;
        self.state.send_if_modified(|state| {
            let mut changed = !state["stores"].is_object() || !state["storeErrors"].is_object();
            if !changed {
                for (kind, result) in &stores {
                    let key = kind.key();
                    match result {
                        Ok(value) => {
                            if state["stores"].get(key) != Some(value)
                                || state["storeErrors"].get(key).is_some()
                            {
                                changed = true;
                                break;
                            }
                        }
                        Err(error) => {
                            let error_json = json!(error);
                            if state["stores"].get(key).is_none()
                                || state["storeErrors"].get(key) != Some(&error_json)
                            {
                                changed = true;
                                break;
                            }
                        }
                    }
                }
            }
            if !changed {
                return false;
            }
            let value = Arc::make_mut(state);
            let revision = value["revision"]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            if !value["stores"].is_object() {
                value["stores"] = json!({});
            }
            if !value["storeErrors"].is_object() {
                value["storeErrors"] = json!({});
            }
            for (kind, result) in stores {
                match result {
                    Ok(doc) => {
                        value["stores"][kind.key()] = doc;
                        if let Some(errors) = value["storeErrors"].as_object_mut() {
                            errors.shift_remove(kind.key());
                        }
                    }
                    Err(error) => {
                        if value["stores"].get(kind.key()).is_none() {
                            value["stores"][kind.key()] = storage::normalize(kind, &json!({}));
                        }
                        value["storeErrors"][kind.key()] = json!(error);
                    }
                }
            }
            enforce_snapshot_budget(value);
            value["revision"] = json!(revision.to_string());
            true
        });
        Ok(())
    }

    fn set_store_watch_error(&self, next: Value) {
        self.state.send_if_modified(|state| {
            if state.get("storeWatchError") == Some(&next) {
                return false;
            }
            let value = Arc::make_mut(state);
            let revision = value["revision"]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            value["storeWatchError"] = next;
            value["revision"] = json!(revision.to_string());
            true
        });
    }

    pub(super) fn watch_stores(self: &Arc<Self>) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let weak = Arc::downgrade(self);
        let mut shutdown = self.shutdown.subscribe();
        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    return;
                }
                let storage_for_watch = storage.clone();
                let watcher = tokio::task::spawn_blocking(move || {
                    let paths = Kind::ALL
                        .into_iter()
                        .map(|kind| storage_for_watch.path(kind))
                        .collect::<Result<Vec<_>>>()?;
                    crate::file_watch::Watcher::new(&paths).map_err(Into::into)
                })
                .await
                .unwrap_or_else(|_| Err(Failure::new("internal_error", "Store watcher stopped")));
                if let Some(service) = weak.upgrade() {
                    // Watches precede the read so replacement during startup is observed.
                    let _ = service.reload_stores().await;
                    match &watcher {
                        Err(error) => service.set_store_watch_error(json!(error)),
                        Ok(_) => service.set_store_watch_error(Value::Null),
                    }
                } else {
                    return;
                }
                if let Ok(watcher) = watcher {
                    loop {
                        let event = tokio::select! {
                            _ = shutdown.changed() => return,
                            result = watcher.changed() => result,
                        };
                        if event.is_err() {
                            break;
                        }
                        tokio::select! {
                            _ = shutdown.changed() => return,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(40)) => {}
                        }
                        let Some(service) = weak.upgrade() else {
                            return;
                        };
                        let _ = service.reload_stores().await;
                    }
                }
                if weak.strong_count() == 0 || *shutdown.borrow() {
                    return;
                }
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                }
            }
        });
    }

    pub(super) async fn store_request(&self, request: &Request) -> Result<Value> {
        let storage = self
            .storage
            .clone()
            .ok_or_else(|| Failure::new("unavailable", "Stores are unavailable"))?;
        if request.method == "store.read" {
            let command = request.clone();
            let result = tokio::task::spawn_blocking(move || storage.handle(&command))
                .await
                .map_err(|_| Failure::unknown("Store operation stopped unexpectedly"))?;
            let value =
                result?.ok_or_else(|| Failure::new("method_not_found", "Unknown store method"))?;
            let response = Response::new(Some(&request.id), Ok(value.clone()));
            if protocol::encode(&response)?.len() + 1 > MAX_FRAME_BYTES {
                return Err(Failure::new(
                    "response_too_large",
                    "Audio store is too large for one reply; use state.subscribe",
                ));
            }
            return Ok(value);
        }
        let forgetting = request.method == "devices.forget";
        let _transaction = self.transaction().await?;
        let _external = if forgetting {
            Some(crate::files::FileLock::mutation().await?)
        } else {
            None
        };
        self.set_busy(true);
        let _busy = Busy(self);
        let command = request.clone();
        let write_storage = storage.clone();
        let result = tokio::task::spawn_blocking(move || write_storage.handle(&command))
            .await
            .map_err(|_| Failure::unknown("Store operation stopped unexpectedly"))?;
        self.reload_stores().await?;
        if forgetting && result.is_ok() {
            if let Some(native) = &self.native {
                let native = native.clone();
                // The saved group is gone even when its old combine module is
                // still briefly in use; reconciliation removes it once safe.
                if let Ok(reconciled) = tokio::task::spawn_blocking(move || {
                    crate::groups::apply(&native, &storage, crate::groups::Change::Reconcile)
                })
                .await
                {
                    self.apply_reconcile_state(reconciled);
                }
            }
        }
        let _value =
            result?.ok_or_else(|| Failure::new("method_not_found", "Unknown store method"))?;
        // Stores can exceed a single response frame. Subscribers receive the
        // updated document through bounded snapshot chunks before completion.
        Ok(json!({"outcome": "applied"}))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Service;
    use crate::native::Graph;

    #[test]
    fn publish_graph_ignores_older_sequence_snapshots() {
        let service = Service::new().unwrap();
        let newer = Graph {
            sequence: 5,
            connected: true,
            ready: true,
            generation: "gen-1".into(),
            ..Graph::default()
        };
        let older = Graph {
            sequence: 4,
            connected: false,
            ready: false,
            generation: "gen-0".into(),
            ..Graph::default()
        };
        service.publish_graph(&newer);
        service.publish_graph(&older);
        let state = service.state.borrow().clone();
        assert_eq!(state["connected"], true);
        assert_eq!(state["generation"], "gen-1");
    }
}
