//! Refresh a stale output default without reconnecting the PipeWire graph.
use super::{Graph, MetadataValue, publish};
use crate::{outputs, routing};
use pipewire as pw;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

const KEY: &str = "default.audio.sink";

fn update(graph: &mut Graph, id: u32, type_: &str, value: &str) -> bool {
    if graph.metadata_ids.get("default") != Some(&id)
        || !outputs::default_output_needs_refresh(graph)
        || value.len() > 16384
        || type_.len() > 256
    {
        return false;
    }
    let Ok(data) = serde_json::from_str::<Value>(value) else {
        return false;
    };
    if !data["name"]
        .as_str()
        .is_some_and(|name| outputs::live_output(graph, name))
    {
        return false;
    }
    graph.metadata.entry("default".into()).or_default().insert(
        format!("0:{KEY}"),
        MetadataValue {
            subject: 0,
            key: KEY.into(),
            value: value.into(),
            type_: type_.into(),
        },
    );
    true
}

pub(super) fn watch<'a>(
    event_loop: &'a pw::loop_::Loop,
    registry: &pw::registry::RegistryRc,
    graph: Rc<RefCell<Graph>>,
    tx: watch::Sender<Arc<Graph>>,
) -> pw::loop_::TimerSource<'a> {
    let registry = registry.downgrade();
    let probe = RefCell::new(None);
    let timer = event_loop.add_timer(move |_| {
        probe.borrow_mut().take();
        let id = {
            let graph = graph.borrow();
            if !outputs::default_output_needs_refresh(&graph) {
                return;
            }
            graph.metadata_ids.get("default").copied()
        };
        let (Some(registry), Some(id)) = (registry.upgrade(), id) else {
            return;
        };
        // A new metadata proxy receives a replay of the current values.
        // Leave the main listener in place for routes and transactions.
        let object = pw::registry::GlobalObject::<&pw::spa::utils::dict::DictRef> {
            id,
            permissions: pw::permissions::PermissionFlags::empty(),
            type_: pw::types::ObjectType::Metadata,
            version: 0,
            props: None,
        };
        let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(&object) else {
            return;
        };
        let graph = graph.clone();
        let tx = tx.clone();
        let listener = metadata
            .add_listener_local()
            .property(move |subject, key, type_, value| {
                if subject == 0 && key == Some(routing::Direction::Playback.default_key()) {
                    if let Some(value) = value {
                        let updated =
                            update(&mut graph.borrow_mut(), id, type_.unwrap_or(""), value);
                        if updated {
                            publish(&graph, &tx);
                        }
                    }
                }
                0
            })
            .register();
        probe.replace(Some((listener, metadata)));
    });
    let interval = Some(Duration::from_secs(2));
    timer.update_timer(interval, interval);
    timer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Node;
    use serde_json::json;

    #[test]
    fn replay_recovers_a_stale_default_and_preserves_a_valid_live_default() {
        let mut graph = Graph {
            ready: true,
            connected: true,
            ..Graph::default()
        };
        for (id, name) in [(1, "auto_null"), (2, "earbuds"), (3, "speakers")] {
            graph.nodes.insert(
                id,
                Node {
                    id,
                    name: name.into(),
                    serial: id.to_string(),
                    state: "Running".into(),
                    properties: [("media.class".into(), "Audio/Sink".into())].into(),
                    ..Node::default()
                },
            );
        }
        graph.metadata_ids.insert("default".into(), 10);
        graph.metadata.entry("default".into()).or_default().insert(
            format!("0:{KEY}"),
            MetadataValue {
                subject: 0,
                key: KEY.into(),
                value: json!({"name":"auto_null"}).to_string(),
                type_: "Spa:String:JSON".into(),
            },
        );
        assert!(outputs::default_output_needs_refresh(&graph));
        assert!(outputs::snapshot(&graph)["volume"].is_null());
        assert!(!update(
            &mut graph,
            11,
            "Spa:String:JSON",
            r#"{"name":"earbuds"}"#
        ));
        assert!(!update(
            &mut graph,
            10,
            "Spa:String:JSON",
            r#"{"name":"gone"}"#
        ));
        assert!(update(
            &mut graph,
            10,
            "Spa:String:JSON",
            r#"{"name":"earbuds"}"#
        ));
        assert_eq!(outputs::snapshot(&graph)["volume"]["target"]["id"], 2);
        assert!(!update(
            &mut graph,
            10,
            "Spa:String:JSON",
            r#"{"name":"speakers"}"#
        ));
        assert_eq!(outputs::snapshot(&graph)["volume"]["target"]["id"], 2);
    }
}
