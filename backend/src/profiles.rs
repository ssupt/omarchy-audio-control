//! Profile transitions preserve endpoint levels and the mute state of live streams.
//! The caller retains the service transaction and companion mutation lock.
use crate::native::profiles::{Guard, Selection};
use crate::native::{self, AudioPatch, Graph, Handle, Identity, Node};
use crate::protocol::{Failure, Result};
use crate::storage::{Kind, Storage};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Saved {
    identity: Identity,
    node: Node,
}
fn saved(graph: &Graph, node: &Node) -> Result<Saved> {
    if node.serial.is_empty() || node.audio.muted.is_none() {
        return Err(Failure::new("busy", "Audio endpoint state is updating"));
    }
    if node.audio.volumes.len() > 64
        || node
            .audio
            .volumes
            .iter()
            .any(|v| !v.is_finite() || !(0.0..=1.5).contains(v))
    {
        return Err(Failure::new(
            "unsupported",
            "Audio state cannot be safely restored",
        ));
    }
    Ok(Saved {
        identity: Identity {
            generation: graph.generation.clone(),
            id: node.id,
            serial: node.serial.clone(),
        },
        node: node.clone(),
    })
}
fn saved_stream(graph: &Graph, node: &Node) -> Result<Saved> {
    if node.serial.is_empty() || node.audio.muted.is_none() {
        return Err(Failure::new("busy", "Audio stream state is updating"));
    }
    Ok(Saved {
        identity: Identity {
            generation: graph.generation.clone(),
            id: node.id,
            serial: node.serial.clone(),
        },
        node: node.clone(),
    })
}
fn is_bluez_loopback(node: &Node) -> bool {
    matches!(
        node.properties.get("bluez5.loopback").map(String::as_str),
        Some("true" | "1")
    )
}
fn class(node: &Node) -> &str {
    node.properties
        .get("media.class")
        .map(String::as_str)
        .unwrap_or("")
}
fn live_endpoints(graph: &Graph, guard: &Guard) -> Result<Vec<Identity>> {
    guard.inspect(graph)?;
    Ok(graph
        .nodes
        .values()
        .filter(|n| {
            n.properties.get("device.id").and_then(|v| v.parse().ok()) == Some(guard.identity.id)
                && matches!(class(n), "Audio/Sink" | "Audio/Source")
                && !n.serial.is_empty()
        })
        .map(|n| Identity {
            generation: graph.generation.clone(),
            id: n.id,
            serial: n.serial.clone(),
        })
        .collect())
}
fn endpoints(graph: &Graph, guard: &Guard) -> Result<Vec<Saved>> {
    guard.inspect(graph)?;
    let nodes: Vec<_> = graph
        .nodes
        .values()
        .filter(|n| {
            let is_inactive_loopback = guard.profile.sources == 0
                && class(n) == "Audio/Source"
                && is_bluez_loopback(n)
                && n.state != "Running";
            !is_inactive_loopback
                && n.properties.get("device.id").and_then(|v| v.parse().ok())
                    == Some(guard.identity.id)
                && matches!(class(n), "Audio/Sink" | "Audio/Source")
        })
        .collect();
    if nodes.len() > 64
        || nodes
            .iter()
            .any(|n| n.name.is_empty() || nodes.iter().filter(|m| m.name == n.name).count() != 1)
    {
        return Err(Failure::new(
            "unsupported",
            "Audio endpoints are ambiguous or too numerous",
        ));
    }
    nodes.into_iter().map(|n| saved(graph, n)).collect()
}
fn streams(graph: &Graph, endpoints: &[Saved]) -> Result<Vec<Saved>> {
    let streams: Vec<_> = graph
        .nodes
        .values()
        .filter(|n| {
            class(n) == "Stream/Output/Audio"
                && n.properties.get("application.id").map(String::as_str)
                    != Some("ssupt.audio-control")
                && graph.links.values().any(|link| {
                    matches!(link.state.as_str(), "Active" | "Paused")
                        && link.output_node == n.id
                        && endpoints
                            .iter()
                            .any(|e| class(&e.node) == "Audio/Sink" && e.node.id == link.input_node)
                })
        })
        .collect();
    if streams.len() > 64 {
        return Err(Failure::new(
            "unsupported",
            "Too many streams for a profile transition",
        ));
    }
    streams
        .into_iter()
        .map(|n| saved_stream(graph, n))
        .collect()
}
fn counts_ready(nodes: &[Saved], guard: &Guard) -> bool {
    [
        ("Audio/Sink", guard.profile.sinks),
        ("Audio/Source", guard.profile.sources),
    ]
    .into_iter()
    .all(|(class_name, expected)| {
        let count = nodes
            .iter()
            .filter(|n| {
                class(&n.node) == class_name
                    && !(expected == 0
                        && class_name == "Audio/Source"
                        && is_bluez_loopback(&n.node))
            })
            .count();
        if expected == 0 {
            count == 0
        } else {
            count >= expected as usize
        }
    })
}
fn restore_patch(source: &Saved, new: &Saved) -> AudioPatch {
    let volumes = if source.node.audio.volumes.is_empty() || new.node.audio.volumes.is_empty() {
        None
    } else if source.node.audio.volumes.len() == new.node.audio.volumes.len() {
        Some(source.node.audio.volumes.clone())
    } else {
        let peak = source
            .node
            .audio
            .volumes
            .iter()
            .copied()
            .fold(0.0_f64, f64::max);
        Some(vec![peak; new.node.audio.volumes.len()])
    };
    AudioPatch {
        muted: source.node.audio.muted,
        volumes,
    }
}
fn restore_patches<'a>(old: &[Saved], new: &'a [Saved]) -> Vec<(&'a Saved, AudioPatch)> {
    let mut patches = vec![];
    for direction in ["Audio/Sink", "Audio/Source"] {
        let mut remaining: Vec<_> = old.iter().filter(|n| class(&n.node) == direction).collect();
        let endpoints: Vec<_> = new.iter().filter(|n| class(&n.node) == direction).collect();
        // Reserve every name match before pairing the remaining endpoints in graph order.
        let exact: Vec<_> = endpoints
            .iter()
            .map(|node| {
                remaining
                    .iter()
                    .position(|source| source.node.name == node.node.name)
                    .map(|index| remaining.remove(index))
            })
            .collect();
        let mut remaining = remaining.into_iter();
        patches.extend(endpoints.into_iter().zip(exact).map(|(node, source)| {
            let source = source.or_else(|| remaining.next()).unwrap_or(node);
            (node, restore_patch(source, node))
        }));
    }
    patches
}
struct Transition<'a> {
    native: &'a Handle,
    deadline: Instant,
}
impl<'a> Transition<'a> {
    fn new(native: &'a Handle) -> Self {
        Self {
            native,
            deadline: Instant::now() + Duration::from_secs(40),
        }
    }
    async fn patch(&self, node: &Saved, patch: AudioPatch, guard: Option<&Guard>) -> Result<()> {
        if Instant::now() >= self.deadline {
            return Err(Failure::unknown(
                "Audio profile restoration deadline reached",
            ));
        }
        self.native
            .patch_guarded(node.identity.clone(), patch, guard.cloned())
            .await
    }
    async fn mute(&self, nodes: &[Saved], guard: &Guard) -> Result<()> {
        for node in nodes {
            self.patch(
                node,
                AudioPatch {
                    muted: Some(true),
                    volumes: None,
                },
                Some(guard),
            )
            .await?;
        }
        let graph = self.native.snapshot();
        guard.inspect(&graph)?;
        for node in nodes {
            if native::validate_identity(&graph, &node.identity)?
                .audio
                .muted
                != Some(true)
            {
                return Err(Failure::unknown(
                    "Audio could not be muted before changing the profile",
                ));
            }
        }
        Ok(())
    }
    async fn restore_mutes(&self, nodes: &[Saved]) -> bool {
        let mut complete = true;
        for node in nodes {
            // A vanished object needs no cleanup. A replacement must not inherit its mute state.
            let graph = self.native.snapshot();
            match native::validate_identity(&graph, &node.identity) {
                Ok(live) if live.audio.muted == node.node.audio.muted => continue,
                Ok(_) => (),
                Err(error) if error.code == "stale_node" => continue,
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            if self
                .patch(
                    node,
                    AudioPatch {
                        muted: node.node.audio.muted,
                        volumes: None,
                    },
                    None,
                )
                .await
                .is_err()
            {
                complete = false;
            }
        }
        complete
    }
    async fn restore_mutes_for_profile(&self, old: &[Saved], guard: &Guard) -> bool {
        let graph = self.native.snapshot();
        let Ok(identities) = live_endpoints(&graph, guard) else {
            return self.restore_mutes(old).await;
        };
        let mut remaining: Vec<&Saved> = old.iter().collect();
        let mut complete = true;
        for identity in identities {
            let Some(live) = graph.nodes.get(&identity.id) else {
                continue;
            };
            let matched = remaining
                .iter()
                .position(|s| s.identity.id == identity.id && s.identity.serial == identity.serial)
                .or_else(|| {
                    remaining.iter().position(|s| {
                        class(&s.node) == class(live)
                            && !s.node.name.is_empty()
                            && s.node.name == live.name
                    })
                })
                .map(|index| remaining.remove(index));
            let Some(source) = matched else {
                continue;
            };
            if live.audio.muted == source.node.audio.muted {
                continue;
            }
            if Instant::now() >= self.deadline
                || self
                    .native
                    .patch_guarded(
                        identity,
                        AudioPatch {
                            muted: source.node.audio.muted,
                            volumes: None,
                        },
                        Some(guard.clone()),
                    )
                    .await
                    .is_err()
            {
                complete = false;
            }
        }
        complete
    }
    async fn settle(&self, guard: &Guard) -> Result<Vec<Saved>> {
        let mut state = self.native.subscribe();
        // Save the first state of each object, then keep it muted even while
        // another endpoint is still missing. Identity includes the graph
        // generation and serial so a reused PipeWire id is a new object.
        let mut observed: Vec<Saved> = Vec::new();
        let mut ready: Option<(Vec<(u32, String)>, Instant)> = None;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let graph = state.borrow_and_update().clone();
                match endpoints(&graph, guard) {
                    Ok(nodes) => {
                        let mut transient_patch_error = false;
                        for node in &nodes {
                            if !observed.iter().any(|prior| {
                                prior.identity.generation == node.identity.generation
                                    && prior.identity.id == node.identity.id
                                    && prior.identity.serial == node.identity.serial
                            }) {
                                observed.push(node.clone());
                            }
                            if node.node.audio.muted != Some(true) {
                                match self
                                    .patch(
                                        node,
                                        AudioPatch {
                                            muted: Some(true),
                                            volumes: None,
                                        },
                                        Some(guard),
                                    )
                                    .await
                                {
                                    Err(error)
                                        if matches!(error.code.as_str(), "stale_node" | "busy") =>
                                    {
                                        transient_patch_error = true;
                                    }
                                    result => result?,
                                }
                            }
                        }
                        if counts_ready(&nodes, guard) && !transient_patch_error {
                            let current = self.native.snapshot();
                            let live = match endpoints(&current, guard) {
                                Ok(live) => Some(live),
                                Err(error) if error.code == "busy" => None,
                                Err(error) => return Err(error),
                            };
                            if let Some(live) = live.filter(|live| {
                                live.iter().all(|node| node.node.audio.muted == Some(true))
                                    && counts_ready(live, guard)
                            }) {
                                let signature: Vec<_> = live
                                    .iter()
                                    .map(|node| (node.identity.id, node.identity.serial.clone()))
                                    .collect();
                                if ready.as_ref().is_some_and(|(previous, since)| {
                                    *previous == signature
                                        && since.elapsed() >= Duration::from_millis(100)
                                }) {
                                    return Ok(live
                                        .into_iter()
                                        .map(|node| {
                                            observed
                                                .iter()
                                                .find(|first| {
                                                    first.identity.generation
                                                        == node.identity.generation
                                                        && first.identity.id == node.identity.id
                                                        && first.identity.serial
                                                            == node.identity.serial
                                                })
                                                .cloned()
                                                .unwrap_or(node)
                                        })
                                        .collect());
                                }
                                if ready
                                    .as_ref()
                                    .is_none_or(|(previous, _)| *previous != signature)
                                {
                                    ready = Some((signature, Instant::now()));
                                }
                            } else {
                                ready = None;
                            }
                        } else {
                            ready = None;
                        }
                    }
                    Err(e) if e.code == "busy" => ready = None,
                    Err(e) => return Err(e),
                }
                tokio::select! {
                    changed = state.changed() => changed.map_err(|_| {
                        Failure::unknown("Audio disconnected while waiting for endpoints")
                    })?,
                    _ = tokio::time::sleep(Duration::from_millis(50)) => (),
                }
            }
        })
        .await
        .map_err(|_| Failure::unknown("Audio endpoints did not settle after the profile change"))?
    }
    async fn restore(&self, old: &[Saved], new: &[Saved], guard: &Guard) -> Result<()> {
        self.mute(new, guard).await?;
        let patches = restore_patches(old, new);
        for (node, patch) in &patches {
            if patch.volumes.is_some() {
                self.patch(
                    node,
                    AudioPatch {
                        muted: Some(true),
                        volumes: patch.volumes.clone(),
                    },
                    Some(guard),
                )
                .await?;
            }
        }
        // Every endpoint's level is restored before any endpoint is unmuted.
        for (node, patch) in &patches {
            self.patch(
                node,
                AudioPatch {
                    muted: patch.muted,
                    volumes: None,
                },
                Some(guard),
            )
            .await?;
        }
        let graph = self.native.snapshot();
        guard.inspect(&graph)?;
        for (node, patch) in patches {
            native::verify_patch(&graph, &node.identity, &patch)?;
        }
        Ok(())
    }
    async fn rollback(&self, selection: &Selection, old: &[Saved]) -> Result<()> {
        let mut state = self.native.subscribe();
        let current = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let graph = state.borrow_and_update().clone();
                let after = selection.after.inspect(&graph);
                if after.is_ok() {
                    return Ok(selection.after.clone());
                }
                let before = selection.before.inspect(&graph);
                if before.is_ok() {
                    return Ok(selection.before.clone());
                }
                if after.as_ref().is_err_and(|error| error.code == "busy")
                    || before.as_ref().is_err_and(|error| error.code == "busy")
                {
                    state.changed().await.map_err(|_| {
                        Failure::unknown("Audio disconnected during profile rollback")
                    })?;
                    continue;
                }
                return Err(Failure::unknown(
                    "Audio device or profile changed externally; rollback was skipped",
                ));
            }
        })
        .await
        .map_err(|_| Failure::unknown("Audio profile did not settle before rollback"))??;
        let graph = self.native.snapshot();
        // Mute every live endpoint on `current` best-effort (even ones whose
        // volumes exceeded 150% and failed `settle`), then switch back without
        // letting an un-mutable endpoint trap the device on the failed profile.
        let mut prepared = Vec::new();
        if let Ok(identities) = live_endpoints(&graph, &current) {
            for identity in identities {
                if Instant::now() >= self.deadline {
                    break;
                }
                if self
                    .native
                    .patch_guarded(
                        identity.clone(),
                        AudioPatch {
                            muted: Some(true),
                            volumes: None,
                        },
                        Some(current.clone()),
                    )
                    .await
                    .is_ok()
                {
                    prepared.push(identity);
                }
            }
        }
        // Reissue even if the cached profile is the original: a silent write may have landed.
        self.native
            .switch_profile_rollback(current, selection.before.clone(), prepared)
            .await?;
        let restored = self.settle(&selection.before).await?;
        self.restore(old, &restored, &selection.before).await
    }
}

pub async fn select(
    native: &Handle,
    storage: Option<&Storage>,
    identity: Identity,
    profile: &str,
) -> Result<Value> {
    let selection = Selection::new(&native.snapshot(), identity, profile)?;
    if selection.address.is_some() {
        let storage = storage
            .cloned()
            .ok_or_else(|| Failure::new("unavailable", "Audio preferences are unavailable"))?;
        tokio::task::spawn_blocking(move || storage.read(Kind::Preferences))
            .await
            .map_err(|_| Failure::new("internal_error", "Could not read audio preferences"))??;
    }
    if selection.before.profile.index != selection.after.profile.index {
        let graph = native.snapshot();
        let old = endpoints(&graph, &selection.before)?;
        let streams = streams(&graph, &old)?;
        let transition = Transition::new(native);
        let prepare = async {
            transition.mute(&old, &selection.before).await?;
            transition.mute(&streams, &selection.before).await
        }
        .await;
        if let Err(error) = prepare {
            let cleanup = Transition::new(native);
            let endpoints_ok = cleanup.restore_mutes(&old).await;
            let streams_ok = cleanup.restore_mutes(&streams).await;
            return Err(if endpoints_ok && streams_ok {
                Failure::new("not_applied", format!("Profile unchanged: {error}"))
            } else {
                Failure::unknown(
                    "Profile preparation failed and mute state could not be fully restored",
                )
            });
        }
        let prepared = old
            .iter()
            .chain(&streams)
            .map(|n| n.identity.clone())
            .collect();
        let switch = native
            .switch_profile(selection.before.clone(), selection.after.clone(), prepared)
            .await;
        let changed = switch.is_ok();
        let result = async {
            switch?;
            let new = transition.settle(&selection.after).await?;
            transition.restore(&old, &new, &selection.after).await
        }
        .await;
        if let Err(error) = result {
            let cleanup = Transition::new(native);
            let recovery = if changed || error.outcome == "unknown" {
                let rolled_back = cleanup.rollback(&selection, &old).await.is_ok();
                if !rolled_back && selection.before.inspect(&native.snapshot()).is_ok() {
                    let _ = cleanup
                        .restore_mutes_for_profile(&old, &selection.before)
                        .await;
                }
                rolled_back
            } else {
                cleanup.restore_mutes(&old).await
            };
            let streams_ok = cleanup.restore_mutes(&streams).await;
            return Err(if recovery && streams_ok {
                Failure::new(
                    "not_applied",
                    format!("{error}; the previous audio state was restored"),
                )
            } else {
                Failure::unknown(
                    "Profile change failed and the previous audio state could not be fully restored",
                )
            });
        }
        if !transition.restore_mutes(&streams).await {
            return Err(Failure::unknown(
                "Audio profile changed, but stream mute state could not be fully restored",
            ));
        }
    }
    selection
        .after
        .inspect(&native.snapshot())
        .map_err(|_| Failure::unknown("Audio profile changed during restoration"))?;
    if let Some(address) = selection.address {
        let storage = storage.unwrap().clone();
        let profile = selection.after.profile.name;
        let saved = tokio::task::spawn_blocking(move || {
            storage.update(Kind::Preferences, |store| {
                crate::storage::upsert_bluetooth_profile(store, &address, &profile)
            })
        })
        .await;
        if !matches!(saved, Ok(Ok(_))) {
            return Ok(
                json!({"outcome":"persistence_failed","message":"Audio profile changed, but its preference could not be saved"}),
            );
        }
    }
    Ok(json!({"outcome":"applied"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Audio;
    use std::collections::BTreeMap;
    fn node(name: &str, direction: &str, volumes: &[f64], muted: bool) -> Saved {
        saved(
            &Graph {
                generation: "test".into(),
                ..Graph::default()
            },
            &Node {
                id: 1,
                serial: "1".into(),
                name: name.into(),
                audio: Audio {
                    volumes: volumes.into(),
                    muted: Some(muted),
                    ..Audio::default()
                },
                properties: BTreeMap::from([("media.class".into(), direction.into())]),
                ..Node::default()
            },
        )
        .unwrap()
    }
    #[test]
    fn restore_matches_names_before_order_and_preserves_direction_and_channels() {
        let old = vec![
            node("speaker", "Audio/Sink", &[0.2, 0.3], false),
            node("other-speaker", "Audio/Sink", &[0.9], true),
            node("mic-a", "Audio/Source", &[0.4], false),
            node("mic-b", "Audio/Source", &[0.7], true),
        ];
        let new = vec![
            node("mic-b", "Audio/Source", &[1., 1.], false),
            node("mic-c", "Audio/Source", &[1.], true),
            node("headphones", "Audio/Sink", &[1.], false),
            node("speaker", "Audio/Sink", &[1.], true),
            node("mic-d", "Audio/Source", &[0.6], true),
        ];
        let patches: Vec<_> = restore_patches(&old, &new)
            .into_iter()
            .map(|(node, patch)| {
                (
                    node.node.name.as_str(),
                    patch.volumes.unwrap(),
                    patch.muted.unwrap(),
                )
            })
            .collect();
        assert_eq!(
            patches,
            vec![
                ("headphones", vec![0.9], true),
                ("speaker", vec![0.3], false),
                ("mic-b", vec![0.7, 0.7], true),
                ("mic-c", vec![0.4], false),
                ("mic-d", vec![0.6], true),
            ]
        );
    }
    #[test]
    fn rollback_live_endpoints_include_nodes_with_out_of_range_volumes() {
        let (mut graph, identity) = crate::native::profiles::tests::graph();
        graph.nodes.insert(
            42,
            Node {
                id: 42,
                serial: "420".into(),
                name: "bt_headset_sink".into(),
                audio: Audio {
                    volumes: vec![2.0],
                    muted: Some(false),
                    ..Audio::default()
                },
                properties: BTreeMap::from([
                    ("device.id".into(), "7".into()),
                    ("media.class".into(), "Audio/Sink".into()),
                ]),
                ..Node::default()
            },
        );
        let guard = Selection::new(&graph, identity, "headset").unwrap().before;
        assert_eq!(endpoints(&graph, &guard).unwrap_err().code, "unsupported");
        let live = live_endpoints(&graph, &guard).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, 42);
        assert_eq!(live[0].serial, "420");
        // Missing mute flag must also still be returned for best-effort rollback.
        graph.nodes.get_mut(&42).unwrap().audio.muted = None;
        assert_eq!(live_endpoints(&graph, &guard).unwrap().len(), 1);
    }
}
