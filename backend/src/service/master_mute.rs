//! Master mute target execution and ownership of stream fallback mutes.
use super::{Busy, Service};
use crate::files::{self, FileLock};
use crate::native::{self, AudioPatch, Graph, Handle, Identity, Node};
use crate::outputs;
use crate::protocol::{Failure, Request, Result};
use crate::routing::{self, Direction};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

const OWNERSHIP_LIMIT: usize = 512 * 1024;

pub(super) struct StreamMutes {
    path: PathBuf,
    cookie: u32,
    streams: BTreeMap<u32, String>,
}

impl StreamMutes {
    pub(super) async fn load_async(graph: Arc<Graph>) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::load(&graph))
            .await
            .map_err(|_| Failure::new("internal_error", "Stream mute reader stopped"))?
    }

    pub(super) fn load(graph: &Graph) -> Result<Self> {
        let cookie = graph.server_cookie.ok_or_else(|| {
            Failure::new("stale_graph", "PipeWire server identity is unavailable")
        })?;
        let path = files::runtime_directory()?.join("omarchy-audio-master-mutes.json");
        let streams = match files::read_json(&path, OWNERSHIP_LIMIT)? {
            Some(mut saved) if saved["cookie"] == cookie => {
                serde_json::from_value::<BTreeMap<u32, String>>(saved["streams"].take())
                    .map_err(|_| Failure::new("invalid_store", "Invalid stream mute ownership"))?
            }
            _ => BTreeMap::new(),
        };
        let mut ownership = Self {
            path,
            cookie,
            streams,
        };
        ownership.prune(graph)?;
        Ok(ownership)
    }

    fn prune(&mut self, graph: &Graph) -> Result<()> {
        // The core cookie survives a backend reconnect. Serial guards against
        // node ID reuse within that same core.
        let count = self.streams.len();
        self.streams.retain(|id, serial| {
            graph
                .nodes
                .get(id)
                .is_some_and(|node| node.serial == *serial)
        });
        if self.streams.len() != count {
            self.save()?;
        }
        Ok(())
    }

    async fn save_async(&self) -> Result<()> {
        let path = self.path.clone();
        let payload = json!({"version": 1, "cookie": self.cookie, "streams": self.streams});
        tokio::task::spawn_blocking(move || files::write_json(&path, &payload, OWNERSHIP_LIMIT))
            .await
            .map_err(|_| Failure::unknown("Stream mute ownership writer stopped"))?
    }

    async fn prune_async(&mut self, graph: &Graph) -> Result<()> {
        let count = self.streams.len();
        self.streams.retain(|id, serial| {
            graph
                .nodes
                .get(id)
                .is_some_and(|node| node.serial == *serial)
        });
        if self.streams.len() != count {
            self.save_async().await?;
        }
        Ok(())
    }

    async fn record_async(&mut self, identity: &Identity) -> Result<bool> {
        if self.streams.get(&identity.id) == Some(&identity.serial) {
            return Ok(false);
        }
        self.streams.insert(identity.id, identity.serial.clone());
        self.save_async().await?;
        Ok(true)
    }

    pub(super) async fn forget_async(&mut self, identity: &Identity) -> Result<()> {
        if self.streams.get(&identity.id) == Some(&identity.serial) {
            self.streams.remove(&identity.id);
            self.save_async().await?;
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        files::write_json(
            &self.path,
            &json!({"version": 1, "cookie": self.cookie, "streams": self.streams}),
            OWNERSHIP_LIMIT,
        )
    }

    fn owned_nodes<'a>(&'a self, graph: &'a Graph) -> impl Iterator<Item = &'a Node> + 'a {
        self.streams
            .iter()
            .filter_map(|(id, serial)| graph.nodes.get(id).filter(|node| node.serial == *serial))
    }
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum MasterScope {
    #[default]
    All,
    Inputs,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MasterMute {
    generation: String,
    muted: bool,
    #[serde(default)]
    scope: MasterScope,
}

impl MasterMute {
    fn current(&self, graph: &Graph) -> bool {
        graph.ready && graph.connected && graph.generation == self.generation
    }

    fn supported_size(graph: &Graph) -> bool {
        graph.nodes.len() <= 4096 && graph.links.len() <= 8192
    }

    fn include_outputs(&self) -> bool {
        self.scope == MasterScope::All
    }

    fn includes_stream(&self, node: &Node) -> bool {
        routing::stream_direction(node)
            .is_some_and(|direction| self.include_outputs() || direction == Direction::Recording)
    }

    fn changes(&self, graph: &Graph, ownership: &StreamMutes) -> Vec<(Identity, bool)> {
        let targets = outputs::master_targets(graph);
        let active = targets.nodes(self.include_outputs()).filter_map(|node| {
            let is_stream = routing::stream_direction(node).is_some();
            ((self.muted || !is_stream) && node.audio.muted == Some(!self.muted))
                .then(|| (routing::identity(graph, node), is_stream))
        });
        let mut changes: Vec<_> = active.collect();
        if !self.muted {
            changes.extend(
                ownership
                    .owned_nodes(graph)
                    .filter(|node| self.includes_stream(node) && node.audio.muted.is_some())
                    .map(|node| (routing::identity(graph, node), true)),
            );
        }
        changes
    }

    fn confirm(&self, graph: &Graph, ownership: &StreamMutes) -> Result<()> {
        if !self.current(graph) || !Self::supported_size(graph) {
            return Err(Failure::unknown(
                "Audio graph changed before the mute change was confirmed",
            ));
        }
        if !self.muted {
            if ownership
                .owned_nodes(graph)
                .any(|node| self.includes_stream(node) && node.audio.muted.is_some())
            {
                return Err(Failure::unknown("A stream could not be confirmed unmuted"));
            }
            let targets = outputs::master_targets(graph);
            if targets.nodes(self.include_outputs()).any(|node| {
                routing::stream_direction(node).is_none() && node.audio.muted == Some(true)
            }) {
                return Err(Failure::unknown("Audio could not be confirmed unmuted"));
            }
            return Ok(());
        }
        let targets = outputs::master_targets(graph);
        if targets.unsupported(self.include_outputs()) {
            return Err(Failure::new(
                "unsupported",
                "Active audio capture or playback could not be muted",
            ));
        }
        if targets.any_audible(self.include_outputs()) {
            return Err(Failure::new(
                "not_applied",
                "Audio could not be confirmed muted",
            ));
        }
        Ok(())
    }

    async fn apply(&self, native: &Handle, mut graph: Arc<Graph>) -> Result<()> {
        let mut ownership = StreamMutes::load_async(graph.clone()).await?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut attempted = BTreeSet::new();
        let mut mutated_any = false;
        let mut failed: Option<Failure> = None;
        // A second pass covers destinations that appeared during mute.
        for _ in 0..if self.muted { 2 } else { 1 } {
            if !self.current(&graph) || !Self::supported_size(&graph) {
                break;
            }
            for (identity, is_stream) in self.changes(&graph, &ownership) {
                if !attempted.insert((identity.id, identity.serial.clone())) {
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err(mute_timeout());
                }
                let current = native.snapshot();
                let node = match native::validate_identity(&current, &identity) {
                    Ok(node) => node,
                    Err(error) if error.code == "stale_node" => continue,
                    Err(_) => return self.confirm(&current, &ownership),
                };
                let restoring_stream = is_stream && !self.muted;
                if !restoring_stream && node.audio.muted == Some(self.muted) {
                    continue;
                }
                let new_owner = if is_stream && self.muted {
                    // Save before dispatch so an interrupted backend can still restore the stream.
                    ownership.record_async(&identity).await?
                } else {
                    false
                };
                let result = timeout_at(
                    deadline,
                    native.patch(
                        identity.clone(),
                        AudioPatch {
                            muted: Some(self.muted),
                            volumes: None,
                        },
                    ),
                )
                .await
                .map_err(|_| mute_timeout())?;
                let gone = result.is_err()
                    && native::validate_identity(&native.snapshot(), &identity)
                        .is_err_and(|error| error.code == "stale_node");
                let release = match &result {
                    Ok(()) => {
                        mutated_any = true;
                        !self.muted
                    }
                    Err(error) => {
                        if error.outcome == "unknown" {
                            mutated_any = true;
                        }
                        gone || (new_owner && error.outcome == "rejected")
                    }
                };
                if is_stream && release {
                    ownership.forget_async(&identity).await.map_err(|_| {
                        Failure::unknown("Stream mute ownership could not be saved")
                    })?;
                }
                if let Err(error) = result {
                    if !gone && (failed.is_none() || error.outcome == "unknown") {
                        failed = Some(error);
                    }
                }
            }
            graph = native.snapshot();
        }
        if self.current(&graph) {
            ownership
                .prune_async(&graph)
                .await
                .map_err(|_| Failure::unknown("Stream mute ownership could not be saved"))?;
        }
        match failed {
            Some(error) if mutated_any && error.outcome != "unknown" => {
                Err(Failure::unknown(error.message))
            }
            Some(error) => Err(error),
            None => self.confirm(&graph, &ownership),
        }
    }
}

fn mute_timeout() -> Failure {
    Failure::unknown("Audio change was not confirmed by PipeWire")
}

impl Service {
    pub(super) async fn master_mute_request(&self, request: &Request) -> Result<Value> {
        let params = request.params::<MasterMute>()?;
        let native = self
            .native
            .as_ref()
            .ok_or_else(|| Failure::new("disconnected", "Native audio is unavailable"))?;
        let _transaction = self.transaction().await?;
        let _external_lock = FileLock::mutation().await?;
        self.set_busy_for(true, "audio.mute_all");
        let _busy = Busy(self);
        let graph = native.snapshot();
        if !params.current(&graph) {
            return Err(Failure::new(
                "stale_graph",
                "Audio graph changed. Refresh before retrying",
            ));
        }
        if !MasterMute::supported_size(&graph) {
            return Err(Failure::new(
                "too_large",
                "Audio graph is too large to mute safely",
            ));
        }
        let result = params.apply(native, graph).await;
        self.publish_graph(&native.snapshot());
        result?;
        Ok(json!({"outcome": "applied"}))
    }
}
