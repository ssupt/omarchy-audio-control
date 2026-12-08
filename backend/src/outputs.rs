//! Output visibility and DSP volume targets from the existing native graph.
use crate::{
    native::{self, Graph, Node},
    routing, storage,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TUNING: &str = "omarchy_speaker_tuning";

fn sink(node: &Node) -> bool {
    routing::class(node) == "Audio/Sink"
        && node.name != "auto_null"
        && !node
            .properties
            .get("wireplumber.is-fallback")
            .is_some_and(|value| matches!(value.as_str(), "true" | "1"))
        && !node.state.is_empty()
        && !node.name.is_empty()
        && !node.serial.is_empty()
        && storage::identifier(&json!(node.name), 160) == node.name
}

pub(crate) fn live_output(graph: &Graph, name: &str) -> bool {
    let mut matches = graph.nodes.values().filter(|node| node.name == name);
    matches.next().is_some_and(sink) && matches.next().is_none()
}

pub(crate) fn default_output_needs_refresh(graph: &Graph) -> bool {
    graph.ready
        && routing::default_name(graph, routing::Direction::Playback)
            .is_some_and(|name| !live_output(graph, &name))
        && graph.nodes.values().any(sink)
}

fn renderers<'a>(graph: &'a Graph, output: &Node) -> Vec<&'a Node> {
    graph
        .nodes
        .values()
        .filter(|n| {
            if routing::class(n) != "Stream/Output/Audio" || n.state.is_empty() {
                return false;
            }
            let paired = n
                .name
                .strip_prefix(&output.name)
                .is_some_and(|suffix| suffix.starts_with(['_', '-', '.']))
                || output
                    .properties
                    .get("node.link-group")
                    .is_some_and(|group| {
                        !group.is_empty() && n.properties.get("node.link-group") == Some(group)
                    });
            let same_client = match (
                output.properties.get("client.id"),
                n.properties.get("client.id"),
            ) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            same_client
                && (paired
                    || (output.name == "easyeffects_sink"
                        && n.properties
                            .get("application.name")
                            .is_some_and(|v| v == "EasyEffects")))
        })
        .collect()
}

struct View<'a> {
    graph: &'a Graph,
    sinks: BTreeMap<&'a str, &'a Node>,
    forward: BTreeMap<u32, BTreeSet<u32>>,
}
impl<'a> View<'a> {
    fn build(graph: &'a Graph) -> (Self, BTreeMap<&'a str, usize>) {
        let mut names = BTreeMap::<&str, usize>::new();
        for node in graph.nodes.values() {
            *names.entry(&node.name).or_default() += 1;
        }
        let sinks: BTreeMap<_, _> = graph
            .nodes
            .values()
            .filter(|n| sink(n) && names[n.name.as_str()] == 1)
            .take(512)
            .map(|n| (n.name.as_str(), n))
            .collect();
        let mut forward = BTreeMap::<u32, BTreeSet<u32>>::new();
        // Level meters tap playback alongside its destinations.
        for link in graph.links.values().filter(|l| {
            matches!(l.state.as_str(), "Active" | "Paused")
                && !graph.nodes.get(&l.input_node).is_some_and(routing::monitor)
        }) {
            forward
                .entry(link.output_node)
                .or_default()
                .insert(link.input_node);
        }
        (
            Self {
                graph,
                sinks,
                forward,
            },
            names,
        )
    }
    fn target(&self, value: &str) -> Option<&'a Node> {
        let mut matches = self
            .sinks
            .values()
            .copied()
            .filter(|n| n.name == value || n.serial == value);
        let node = matches.next()?;
        matches.next().is_none().then_some(node)
    }
    fn volume(&self, output: &'a Node) -> &'a Node {
        // A combined output owns its gain. Never replace it with one member.
        if output.name.starts_with("alsa_output.")
            || storage::group_sink(&output.name)
            || output.properties.contains_key("device.id")
            || output
                .properties
                .get("node.virtual")
                .is_some_and(|v| matches!(v.as_str(), "false" | "0"))
        {
            return output;
        }
        let mut targets = BTreeSet::new();
        for renderer in renderers(self.graph, output) {
            for id in self.forward.get(&renderer.id).into_iter().flatten() {
                if self
                    .graph
                    .nodes
                    .get(id)
                    .is_some_and(|n| self.sinks.contains_key(n.name.as_str()))
                {
                    targets.insert(*id);
                }
            }
        }
        // EasyEffects also links native filter nodes directly (no Pulse stream).
        if output.name == "easyeffects_sink"
            && !self.walk_effects(output.id, &mut BTreeSet::new(), &mut targets, &mut 128)
        {
            return output;
        }
        if targets.len() != 1 {
            return output;
        }
        self.graph
            .nodes
            .get(targets.first().unwrap())
            .unwrap_or(output)
    }

    fn mute_target(&self, sink: &'a Node) -> &'a Node {
        let volume = self.volume(sink);
        if volume.audio.muted.is_some() && !volume.serial.is_empty() {
            volume
        } else {
            sink
        }
    }

    fn playback_mute_targets(
        &self,
        stream: &'a Node,
        outputs: &mut BTreeMap<u32, &'a Node>,
        sink_targets: &mut BTreeMap<u32, &'a Node>,
    ) -> bool {
        let mut pending = vec![stream.id];
        let mut visited = BTreeSet::new();
        let mut found_sink = false;
        let mut unresolved = false;
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(sink) = self.graph.nodes.get(&id).filter(|node| {
                routing::endpoint_direction(node) == Some(routing::Direction::Playback)
            }) {
                found_sink = true;
                let target = *sink_targets
                    .entry(id)
                    .or_insert_with(|| self.mute_target(sink));
                if target.audio.muted.is_some() && !target.serial.is_empty() {
                    outputs.insert(target.id, target);
                } else {
                    unresolved = true;
                }
            } else if let Some(next) = self.forward.get(&id) {
                pending.extend(next);
            } else if id != stream.id {
                unresolved = true;
            }
        }
        if found_sink && !unresolved {
            return false;
        }
        if stream.audio.muted.is_some() && !stream.serial.is_empty() {
            outputs.insert(stream.id, stream);
            return false;
        }
        // A linked stream with no controllable path may still be audible.
        self.forward.contains_key(&stream.id) && stream.audio.muted != Some(true)
    }

    fn walk_effects(
        &self,
        id: u32,
        visited: &mut BTreeSet<u32>,
        targets: &mut BTreeSet<u32>,
        budget: &mut usize,
    ) -> bool {
        if *budget == 0 || !visited.insert(id) {
            return false;
        }
        *budget -= 1;
        for next in self.forward.get(&id).into_iter().flatten() {
            let Some(node) = self.graph.nodes.get(next) else {
                return false;
            };
            if self.sinks.contains_key(node.name.as_str()) {
                targets.insert(*next);
            } else if node
                .properties
                .get("application.id")
                .is_some_and(|v| v == "com.github.wwmm.easyeffects")
                && !self.walk_effects(*next, visited, targets, budget)
            {
                return false;
            }
        }
        visited.remove(&id);
        true
    }
}

pub struct MasterTargets<'a> {
    pub outputs: BTreeMap<u32, &'a Node>,
    pub inputs: BTreeMap<u32, &'a Node>,
    pub unmutable_outputs: bool,
    pub unmutable_inputs: bool,
    pub default_output_unmutable: bool,
    pub default_input_unmutable: bool,
    pub recording_active: bool,
    pub recording_muted: bool,
}

impl<'a> MasterTargets<'a> {
    pub fn nodes(&self, include_outputs: bool) -> impl Iterator<Item = &'a Node> + '_ {
        self.outputs
            .values()
            .filter(move |_| include_outputs)
            .chain(self.inputs.values())
            .copied()
    }

    pub fn unsupported(&self, include_outputs: bool) -> bool {
        self.unmutable_inputs
            || (include_outputs && self.unmutable_outputs)
            || (self.nodes(include_outputs).next().is_none()
                && (self.default_input_unmutable
                    || (include_outputs && self.default_output_unmutable)))
    }

    pub fn any_audible(&self, include_outputs: bool) -> bool {
        (self.recording_active && !self.recording_muted)
            || (include_outputs && self.unmutable_outputs)
            || self
                .nodes(include_outputs)
                .any(|node| node.audio.muted == Some(false))
    }
}

fn captures_sink_monitor(node: &Node) -> bool {
    node.properties
        .get("stream.capture.sink")
        .is_some_and(|v| matches!(v.as_str(), "true" | "1"))
}

fn is_monitor_or_sink(node: &Node) -> bool {
    node.name.ends_with(".monitor")
        || node
            .properties
            .get("device.class")
            .is_some_and(|v| v.eq_ignore_ascii_case("monitor"))
        || routing::class(node) == "Audio/Sink"
}

pub fn master_targets(graph: &Graph) -> MasterTargets<'_> {
    let mut outputs = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    let mut unmutable_outputs = false;
    let mut unmutable_inputs = false;
    let mut default_output_unmutable = false;
    let mut default_input_unmutable = false;
    if !graph.ready || !graph.connected || graph.nodes.len() > 4096 || graph.links.len() > 8192 {
        return MasterTargets {
            outputs,
            inputs,
            unmutable_outputs,
            unmutable_inputs,
            default_output_unmutable,
            default_input_unmutable,
            recording_active: false,
            recording_muted: false,
        };
    }
    let (view, names) = View::build(graph);
    if let Some(name) = routing::default_name(graph, routing::Direction::Playback) {
        if let Some(default_sink) = view.sinks.get(name.as_str()).copied() {
            let volume = view.mute_target(default_sink);
            if !volume.serial.is_empty() {
                if volume.audio.muted.is_some() {
                    outputs.insert(volume.id, volume);
                } else {
                    default_output_unmutable = true;
                }
            }
        } else if names.get(name.as_str()).copied().unwrap_or(0) > 1
            && graph.nodes.values().any(|n| n.name == name && sink(n))
        {
            default_output_unmutable = true;
        }
    }
    let mut default_source = None;
    if let Some(name) = routing::default_name(graph, routing::Direction::Recording) {
        if names.get(name.as_str()).copied() == Some(1) {
            if let Some(source) = graph.nodes.values().find(|n| {
                n.name == name
                    && routing::endpoint_available(graph, n, routing::Direction::Recording)
                    && !n.serial.is_empty()
            }) {
                default_source = Some(source);
                if source.audio.muted.is_some() {
                    inputs.insert(source.id, source);
                } else {
                    default_input_unmutable = true;
                }
            }
        } else if names.get(name.as_str()).copied().unwrap_or(0) > 1
            && graph.nodes.values().any(|n| {
                n.name == name
                    && routing::endpoint_available(graph, n, routing::Direction::Recording)
            })
        {
            default_input_unmutable = true;
        }
    }
    let mut sink_targets = BTreeMap::new();
    for stream in graph.nodes.values() {
        if routing::stream_direction(stream) != Some(routing::Direction::Playback) {
            continue;
        }
        unmutable_outputs |= view.playback_mute_targets(stream, &mut outputs, &mut sink_targets);
    }
    let mut recording_active = false;
    let mut all_recording_silenced = true;
    for stream in graph.nodes.values() {
        if routing::stream_direction(stream) != Some(routing::Direction::Recording) {
            continue;
        }
        let mut sources = Vec::new();
        let mut captures_monitor = captures_sink_monitor(stream);
        let mut unresolved = false;
        for link in graph.links.values().filter(|l| {
            l.input_node == stream.id && matches!(l.state.as_str(), "Active" | "Paused")
        }) {
            match graph.nodes.get(&link.output_node) {
                Some(target) if is_monitor_or_sink(target) => captures_monitor = true,
                Some(target)
                    if routing::endpoint_available(
                        graph,
                        target,
                        routing::Direction::Recording,
                    ) && !target.serial.is_empty() =>
                {
                    sources.push(target);
                }
                _ => unresolved = true,
            }
        }
        if captures_monitor && sources.is_empty() && !unresolved {
            continue;
        }
        recording_active = true;
        for source in &sources {
            if source.audio.muted.is_some() {
                inputs.insert(source.id, *source);
            }
        }
        let needs_stream =
            unresolved || sources.is_empty() || sources.iter().any(|s| s.audio.muted.is_none());
        if needs_stream {
            if !stream.serial.is_empty() && stream.audio.muted.is_some() {
                inputs.insert(stream.id, stream);
            } else if stream.audio.muted != Some(true) {
                unmutable_inputs = true;
            }
        }
        let stream_silenced = stream.audio.muted == Some(true)
            || (!needs_stream && sources.iter().all(|s| s.audio.muted == Some(true)));
        if !stream_silenced {
            all_recording_silenced = false;
        }
    }
    let recording_muted = if recording_active {
        all_recording_silenced
    } else {
        default_source.is_some_and(|n| n.audio.muted == Some(true))
    };
    MasterTargets {
        outputs,
        inputs,
        unmutable_outputs,
        unmutable_inputs,
        default_output_unmutable,
        default_input_unmutable,
        recording_active,
        recording_muted,
    }
}

pub fn master_snapshot(graph: &Graph) -> Value {
    let targets = master_targets(graph);
    json!({
        "hasOutput": !targets.outputs.is_empty() || targets.unmutable_outputs,
        "hasInput": !targets.inputs.is_empty() || targets.recording_active,
        "anyAudible": targets.any_audible(true),
        "recordingActive": targets.recording_active,
        "recordingMuted": targets.recording_muted,
    })
}

pub fn snapshot(graph: &Graph) -> Value {
    if !graph.ready || !graph.connected || graph.nodes.len() > 4096 || graph.links.len() > 8192 {
        return json!({"availability":{}, "volume":null});
    }
    let (view, names) = View::build(graph);
    let mut availability: BTreeMap<&str, bool> = graph
        .nodes
        .values()
        .filter(|n| sink(n))
        .take(512)
        .map(|n| {
            (
                n.name.as_str(),
                names[n.name.as_str()] == 1 && native::catalog::output_available(graph, n),
            )
        })
        .collect();
    if let Some(tuning) = view.sinks.get(TUNING) {
        // The pinned target remains meaningful while the tuning is idle/unlinked.
        let renderers = renderers(graph, tuning);
        let declared = if renderers.len() == 1 {
            renderers[0]
                .properties
                .get("target.object")
                .and_then(|v| view.target(v))
        } else {
            None
        };
        let fronted = declared.unwrap_or_else(|| view.volume(tuning));
        if fronted.id != tuning.id {
            availability.insert(&fronted.name, false);
        }
    }
    let selected = routing::default_name(graph, routing::Direction::Playback)
        .and_then(|name| view.sinks.get(name.as_str()).copied());
    let volume = selected.map(|source| {
        json!({"source":routing::identity(graph, source),
        "target":routing::identity(graph, view.volume(source))})
    });
    json!({"availability":availability, "volume":volume})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{Link, MetadataValue};

    fn add(graph: &mut Graph, id: u32, name: &str, class: &str) {
        graph.nodes.insert(
            id,
            Node {
                id,
                serial: (id + 100).to_string(),
                name: name.into(),
                state: "Running".into(),
                properties: BTreeMap::from([
                    ("media.class".into(), class.into()),
                    ("client.id".into(), "1".into()),
                ]),
                ..Node::default()
            },
        );
    }
    fn select(graph: &mut Graph, name: &str) {
        graph.metadata.entry("default".into()).or_default().insert(
            "0:default.audio.sink".into(),
            MetadataValue {
                subject: 0,
                key: "default.audio.sink".into(),
                type_: "Spa:String:JSON".into(),
                value: json!({"name":name}).to_string(),
            },
        );
    }
    fn link(graph: &mut Graph, from: u32, to: u32) {
        let id = graph.links.len() as u32;
        graph.links.insert(
            id,
            Link {
                id,
                output_node: from,
                input_node: to,
                state: "Paused".into(),
            },
        );
    }
    fn graph() -> Graph {
        let mut graph = Graph {
            ready: true,
            connected: true,
            generation: "test".into(),
            ..Graph::default()
        };
        add(&mut graph, 1, "alsa_output.speakers", "Audio/Sink");
        add(&mut graph, 2, "headphones", "Audio/Sink");
        add(&mut graph, 3, TUNING, "Audio/Sink");
        add(
            &mut graph,
            4,
            "omarchy_speaker_tuning_output",
            "Stream/Output/Audio",
        );
        graph
            .nodes
            .get_mut(&4)
            .unwrap()
            .properties
            .insert("target.object".into(), "alsa_output.speakers".into());
        select(&mut graph, TUNING);
        graph
    }
    #[test]
    fn idle_tuning_hides_its_pinned_output_but_volume_follows_live_links_and_default() {
        let mut g = graph();
        assert_eq!(snapshot(&g)["availability"]["alsa_output.speakers"], false);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 3);
        link(&mut g, 4, 1);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 1);
        select(&mut g, "headphones");
        assert_eq!(snapshot(&g)["volume"]["source"]["id"], 2);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 2);
        g.nodes.remove(&3);
        assert_eq!(snapshot(&g)["availability"]["alsa_output.speakers"], true);
    }
    #[test]
    fn groups_ambiguous_targets_and_foreign_renderers_keep_their_own_gain() {
        let mut g = graph();
        link(&mut g, 4, 1);
        link(&mut g, 4, 2);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 3);
        g.links.remove(&1);
        g.nodes
            .get_mut(&4)
            .unwrap()
            .properties
            .insert("client.id".into(), "2".into());
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 3);
        let name = "omarchy_audio_group_0123456789abcdef";
        add(&mut g, 5, name, "Audio/Sink");
        add(&mut g, 6, &format!("{name}_output"), "Stream/Output/Audio");
        link(&mut g, 6, 1);
        select(&mut g, name);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 5);
    }
    #[test]
    fn replacement_duplicate_names_and_disconnect_invalidate_old_targets() {
        let mut g = graph();
        link(&mut g, 4, 1);
        g.nodes.get_mut(&1).unwrap().serial = "new-serial".into();
        assert_eq!(snapshot(&g)["volume"]["target"]["serial"], "new-serial");
        add(&mut g, 5, "alsa_output.speakers", "Audio/Sink");
        assert_eq!(snapshot(&g)["availability"]["alsa_output.speakers"], false);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 3);
        g.connected = false;
        assert_eq!(snapshot(&g), json!({"availability":{},"volume":null}));
    }
    #[test]
    fn easyeffects_native_filter_links_are_bounded_and_reject_cycles() {
        let mut g = graph();
        add(&mut g, 5, "easyeffects_sink", "Audio/Sink");
        select(&mut g, "easyeffects_sink");
        for id in 6..10 {
            add(&mut g, id, &format!("ee_{id}"), "Audio/Filter");
            g.nodes.get_mut(&id).unwrap().properties.insert(
                "application.id".into(),
                "com.github.wwmm.easyeffects".into(),
            );
            link(&mut g, id - 1, id);
        }
        link(&mut g, 9, 1);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 1);
        link(&mut g, 9, 6);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 5);
        g.links.clear();
        // A graph with many reconverging paths must not grow exponential work.
        for from in 5..9 {
            for to in from + 1..10 {
                link(&mut g, from, to);
            }
        }
        link(&mut g, 9, 1);
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 1);
        g.links.values_mut().for_each(|l| l.state = "Error".into());
        assert_eq!(snapshot(&g)["volume"]["target"]["id"], 5);
    }
    #[test]
    fn master_targets_cover_pinned_playback_and_recording_destinations() {
        let mut g = graph();
        select(&mut g, "alsa_output.speakers");
        add(&mut g, 10, "mic_default", "Audio/Source");
        add(&mut g, 11, "mic_pinned", "Audio/Source");
        add(&mut g, 12, "recorder", "Stream/Input/Audio");
        add(&mut g, 13, "player", "Stream/Output/Audio");
        g.metadata.entry("default".into()).or_default().insert(
            "0:default.audio.source".into(),
            MetadataValue {
                subject: 0,
                key: "default.audio.source".into(),
                type_: "Spa:String:JSON".into(),
                value: json!({"name":"mic_default"}).to_string(),
            },
        );
        // Mute default output and default mic; leave pinned mic and pinned output live.
        g.nodes.get_mut(&1).unwrap().audio.muted = Some(true);
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(true);
        g.nodes.get_mut(&2).unwrap().audio.muted = Some(false);
        g.nodes.get_mut(&11).unwrap().audio.muted = Some(false);
        link(&mut g, 11, 12);
        link(&mut g, 13, 2);

        let targets = master_targets(&g);
        assert!(targets.outputs.contains_key(&1));
        assert!(targets.outputs.contains_key(&2));
        assert!(targets.inputs.contains_key(&10));
        assert!(targets.inputs.contains_key(&11));
        assert!(targets.recording_active);
        assert!(!targets.recording_muted);
        assert_eq!(master_snapshot(&g)["anyAudible"], true);
        assert_eq!(master_snapshot(&g)["recordingMuted"], false);

        g.nodes.get_mut(&11).unwrap().audio.muted = Some(true);
        assert_eq!(master_snapshot(&g)["recordingMuted"], true);
        assert_eq!(master_snapshot(&g)["anyAudible"], true);

        g.nodes.get_mut(&2).unwrap().audio.muted = Some(true);
        assert_eq!(master_snapshot(&g)["anyAudible"], false);
    }

    #[test]
    fn master_mute_follows_filtered_playback_to_a_nondefault_sink() {
        let mut g = graph();
        select(&mut g, "alsa_output.speakers");
        add(&mut g, 10, "player", "Stream/Output/Audio");
        add(&mut g, 11, "filter", "Audio/Filter");
        g.nodes.get_mut(&1).unwrap().audio.muted = Some(true);
        g.nodes.get_mut(&2).unwrap().audio.muted = Some(false);
        link(&mut g, 10, 11);
        link(&mut g, 11, 2);
        for link in g.links.values_mut() {
            link.state = "Active".into();
        }

        let targets = master_targets(&g);
        assert!(targets.outputs.contains_key(&2));
        assert!(!targets.unsupported(true));
        assert_eq!(master_snapshot(&g)["anyAudible"], true);

        g.nodes.get_mut(&2).unwrap().audio.muted = Some(true);
        assert_eq!(master_snapshot(&g)["anyAudible"], false);

        g.nodes.get_mut(&2).unwrap().audio.muted = None;
        assert!(master_targets(&g).unsupported(true));
        assert_eq!(master_snapshot(&g)["anyAudible"], true);
    }

    #[test]
    fn master_mute_ignores_peak_taps_on_muted_playback_paths() {
        let mut g = graph();
        select(&mut g, "alsa_output.speakers");
        add(&mut g, 10, "player", "Stream/Output/Audio");
        add(&mut g, 11, "peak-meter", "Stream/Input/Audio");
        g.nodes.get_mut(&1).unwrap().audio.muted = Some(true);
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(false);
        g.nodes
            .get_mut(&11)
            .unwrap()
            .properties
            .insert("stream.monitor".into(), "true".into());
        link(&mut g, 10, 1);
        link(&mut g, 10, 11);

        assert!(!master_targets(&g).outputs.contains_key(&10));
        assert_eq!(master_snapshot(&g)["anyAudible"], false);

        add(&mut g, 12, "filter", "Audio/Filter");
        link(&mut g, 10, 12);
        link(&mut g, 12, 11);
        assert!(master_targets(&g).outputs.contains_key(&10));
        assert_eq!(master_snapshot(&g)["anyAudible"], true);
    }

    #[test]
    fn master_mute_requires_control_for_unresolved_playback_branches() {
        let mut g = graph();
        select(&mut g, "alsa_output.speakers");
        add(&mut g, 10, "player", "Stream/Output/Audio");
        add(&mut g, 11, "filter", "Audio/Filter");
        g.nodes.get_mut(&1).unwrap().audio.muted = Some(true);
        link(&mut g, 10, 1);
        link(&mut g, 10, 11);

        assert!(master_targets(&g).unsupported(true));
        assert!(!master_targets(&g).unsupported(false));
        assert_eq!(master_snapshot(&g)["anyAudible"], true);

        g.nodes.get_mut(&10).unwrap().audio.muted = Some(false);
        let targets = master_targets(&g);
        assert!(targets.outputs.contains_key(&10));
        assert!(!targets.unsupported(true));
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(true);
        assert_eq!(master_snapshot(&g)["anyAudible"], false);
    }

    #[test]
    fn master_targets_skip_sink_monitor_capture_and_fall_back_on_unmutable_sources() {
        let mut g = graph();
        select(&mut g, "alsa_output.speakers");
        add(&mut g, 10, "mic_default", "Audio/Source");
        add(&mut g, 11, "alsa_output.speakers.monitor", "Audio/Source");
        add(&mut g, 12, "desktop_capture", "Stream/Input/Audio");
        g.nodes.get_mut(&1).unwrap().audio.muted = Some(true);
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(false);
        g.nodes.get_mut(&12).unwrap().audio.muted = Some(false);
        // Desktop capture linked to a .monitor source without stream.capture.sink=true.
        link(&mut g, 11, 12);

        let targets = master_targets(&g);
        assert!(!targets.recording_active);
        assert!(!targets.inputs.contains_key(&12));

        // Individually muted recording stream on a muteable source must NOT enter inputs.
        add(&mut g, 13, "voice_chat", "Stream/Input/Audio");
        g.nodes.get_mut(&13).unwrap().audio.muted = Some(true);
        link(&mut g, 10, 13);
        let targets = master_targets(&g);
        assert!(targets.recording_active);
        assert!(targets.recording_muted);
        assert!(targets.inputs.contains_key(&10));
        assert!(!targets.inputs.contains_key(&13));

        // Unknown mute state on an idle default sink must not pin anyAudible to true.
        g.nodes.get_mut(&1).unwrap().audio.muted = None;
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(true);
        assert_eq!(master_snapshot(&g)["anyAudible"], false);

        // Source without a mute flag falls back to its linked recording streams when muteable.
        add(&mut g, 14, "voice_live", "Stream/Input/Audio");
        g.nodes.get_mut(&14).unwrap().audio.muted = Some(false);
        g.nodes.get_mut(&10).unwrap().audio.muted = None;
        link(&mut g, 10, 14);
        let targets = master_targets(&g);
        assert!(!targets.inputs.contains_key(&10));
        assert!(targets.inputs.contains_key(&13));
        assert!(targets.inputs.contains_key(&14));
        assert!(!targets.unmutable_inputs);
        assert!(targets.recording_active);
        assert!(!targets.recording_muted);
        assert_eq!(master_snapshot(&g)["anyAudible"], true);
        assert_eq!(master_snapshot(&g)["recordingMuted"], false);

        // When neither source nor recording stream exposes mute, capture is marked unmutable.
        g.nodes.get_mut(&14).unwrap().audio.muted = None;
        let targets = master_targets(&g);
        assert!(targets.unmutable_inputs);
        assert!(targets.recording_active);
        assert!(!targets.recording_muted);
        assert_eq!(master_snapshot(&g)["anyAudible"], true);
        assert_eq!(master_snapshot(&g)["recordingMuted"], false);
    }

    #[test]
    fn master_mute_requires_recorder_fallback_for_unresolved_input_branches() {
        let mut g = graph();
        add(&mut g, 10, "microphone", "Audio/Source");
        add(&mut g, 11, "recorder", "Stream/Input/Audio");
        add(&mut g, 12, "filter", "Audio/Filter");
        add(&mut g, 13, "speakers.monitor", "Audio/Source");
        g.nodes.get_mut(&10).unwrap().audio.muted = Some(true);
        link(&mut g, 10, 11);
        link(&mut g, 13, 11);
        let targets = master_targets(&g);
        assert!(targets.recording_muted);
        assert!(!targets.inputs.contains_key(&11));

        for unresolved in [12, 14] {
            link(&mut g, unresolved, 11);
            g.nodes.get_mut(&11).unwrap().audio.muted = None;
            let targets = master_targets(&g);
            assert!(targets.unsupported(false));
            assert!(targets.any_audible(false));
            assert!(!targets.recording_muted);

            g.nodes.get_mut(&11).unwrap().audio.muted = Some(false);
            let targets = master_targets(&g);
            assert!(targets.inputs.contains_key(&10));
            assert!(targets.inputs.contains_key(&11));
            assert!(!targets.unsupported(false));
            assert!(!targets.recording_muted);

            g.nodes.get_mut(&11).unwrap().audio.muted = Some(true);
            assert!(master_targets(&g).recording_muted);
            g.links.retain(|_, l| l.output_node != unresolved);
        }

        g.links.clear();
        link(&mut g, 13, 11);
        g.nodes
            .get_mut(&11)
            .unwrap()
            .properties
            .insert("stream.capture.sink".into(), "true".into());
        assert!(!master_targets(&g).recording_active);

        link(&mut g, 14, 11);
        g.nodes.get_mut(&11).unwrap().audio.muted = Some(false);
        let targets = master_targets(&g);
        assert!(targets.recording_active);
        assert!(targets.inputs.contains_key(&11));
        assert!(!targets.recording_muted);
    }
}
