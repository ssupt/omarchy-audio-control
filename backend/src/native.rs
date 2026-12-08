//! All libpipewire proxies and callbacks live on one dedicated thread. Only
//! owned snapshots and typed commands cross into the asynchronous control service.
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use crate::protocol::{Failure, Result};
use pipewire as pw;
use pw::spa;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, oneshot, watch};

mod audio;
pub mod catalog;
mod default_output;
mod device;
use device::{OwnedDevice, refresh};
pub mod metadata;
mod ports;
pub(crate) mod profiles;
use audio::{patch_pod, read_audio, route_for};

type Properties = BTreeMap<String, String>;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Audio {
    pub muted: Option<bool>,
    /// Perceptual/cubic volumes, matching the UI. SPA stores their cubes.
    pub volumes: Vec<f64>,
    pub channels: Vec<u32>,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: u32,
    pub serial: String,
    pub name: String,
    pub properties: Properties,
    pub state: String,
    pub audio: Audio,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    #[serde(skip)]
    routes: BTreeMap<u32, audio::Route>,
    #[serde(skip)]
    param_request: Option<i32>,
    #[serde(skip)]
    catalog: Arc<catalog::Catalog>,
    #[serde(skip)]
    route_writable: bool,
    #[serde(skip)]
    route_revision: u64,
    #[serde(skip)]
    profile_writable: bool,
    #[serde(skip)]
    profile_revision: u64,
    pub catalog_ready: bool,
    pub id: u32,
    pub revision: u64,
    pub properties: Properties,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub id: u32,
    pub output_node: u32,
    pub input_node: u32,
    pub state: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MetadataValue {
    pub subject: u32,
    pub key: String,
    pub value: String,
    pub type_: String,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    #[serde(skip)]
    pub sequence: u64,
    #[serde(skip)]
    pub server_cookie: Option<u32>,
    pub version: String,
    pub generation: String,
    pub revision: u64,
    pub connected: bool,
    pub ready: bool,
    pub nodes: BTreeMap<u32, Node>,
    pub devices: BTreeMap<u32, Device>,
    pub links: BTreeMap<u32, Link>,
    pub metadata: BTreeMap<String, BTreeMap<String, MetadataValue>>,
    #[serde(skip)]
    pub metadata_ids: BTreeMap<String, u32>,
    pub error: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub generation: String,
    pub id: u32,
    pub serial: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioPatch {
    pub muted: Option<bool>,
    pub volumes: Option<Vec<f64>>,
}

struct Command {
    identity: Identity,
    patch: AudioPatch,
    guard: Option<profiles::Guard>,
    completion: Completion,
}
struct Completion {
    reply: oneshot::Sender<Result<()>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
enum Message {
    Patch(Command),
    Metadata(metadata::Command),
    Port(ports::Command),
    Profile(profiles::Command),
    Stop,
}
type SenderSlot = Arc<Mutex<Option<pw::channel::Sender<Message>>>>;

struct Inner {
    sender: SenderSlot,
    stopping: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    permits: Arc<Semaphore>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(sender) = self
            .sender
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = sender.send(Message::Stop);
        }
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
    }
}
#[derive(Clone)]
pub struct Handle {
    inner: Arc<Inner>,
    state: watch::Receiver<Arc<Graph>>,
}
impl Handle {
    pub fn start() -> std::io::Result<Self> {
        let (tx, state) = watch::channel(Arc::new(Graph::default()));
        let sender = Arc::new(Mutex::new(None));
        let stopping = Arc::new(AtomicBool::new(false));
        let inner = Arc::new(Inner {
            sender: sender.clone(),
            stopping: stopping.clone(),
            thread: Mutex::new(None),
            permits: Arc::new(Semaphore::new(32)),
        });
        let thread = std::thread::Builder::new()
            .name("audio-pipewire".into())
            .spawn(move || {
                pw::init();
                while !stopping.load(Ordering::Relaxed) {
                    let result = session(tx.clone(), sender.clone(), stopping.clone());
                    *sender.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    let mut disconnected = Graph {
                        sequence: next_graph_sequence(),
                        ..Graph::default()
                    };
                    if let Err(error) = result {
                        disconnected.error = error.to_string();
                    }
                    tx.send_replace(Arc::new(disconnected));
                    for _ in 0..10 {
                        if stopping.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            })?;
        *inner.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
        Ok(Self { inner, state })
    }
    pub fn subscribe(&self) -> watch::Receiver<Arc<Graph>> {
        self.state.clone()
    }
    pub fn snapshot(&self) -> Arc<Graph> {
        self.state.borrow().clone()
    }
    pub async fn patch(&self, identity: Identity, patch: AudioPatch) -> Result<()> {
        self.patch_guarded(identity, patch, None).await
    }
    pub(crate) async fn patch_guarded(
        &self,
        identity: Identity,
        patch: AudioPatch,
        guard: Option<profiles::Guard>,
    ) -> Result<()> {
        if let Some(guard) = &guard {
            let graph = self.snapshot();
            guard.inspect(&graph)?;
            if verify_patch(&graph, &identity, &patch).is_ok() {
                return Ok(());
            }
        }
        let permit = self
            .inner
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::new("busy", "Native command queue is full"))?;
        validate_identity(&self.snapshot(), &identity)?;
        validate_patch(&patch)?;
        let (reply, receive) = oneshot::channel();
        let sender = self
            .inner
            .sender
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Failure::new("disconnected", "PipeWire is unavailable"))?;
        let mut state = self.subscribe();
        let expected_identity = identity.clone();
        let expected_patch = patch.clone();
        sender
            .send(Message::Patch(Command {
                identity,
                patch,
                guard: guard.clone(),
                completion: Completion {
                    reply,
                    _permit: permit,
                },
            }))
            .map_err(|_| Failure::new("disconnected", "PipeWire is unavailable"))?;
        drop(sender);
        tokio::time::timeout(Duration::from_secs(3), async {
            receive
                .await
                .map_err(|_| Failure::unknown("PipeWire disconnected during the command"))??;
            loop {
                let graph = state.borrow_and_update().clone();
                validate_identity(&graph, &expected_identity)
                    .map_err(|_| Failure::unknown("Audio node changed during the operation"))?;
                if let Some(guard) = &guard {
                    match guard.inspect(&graph) {
                        Ok(_) => (),
                        Err(error) if error.code == "busy" => {
                            state.changed().await.map_err(|_| {
                                Failure::unknown("Audio disconnected during restoration")
                            })?;
                            continue;
                        }
                        Err(_) => {
                            return Err(Failure::unknown(
                                "Audio profile changed during restoration",
                            ));
                        }
                    }
                }
                if verify_patch(&graph, &expected_identity, &expected_patch).is_ok() {
                    return Ok(());
                }
                state
                    .changed()
                    .await
                    .map_err(|_| Failure::unknown("PipeWire disconnected during the command"))?;
            }
        })
        .await
        .map_err(|_| Failure::unknown("Audio change was not confirmed by PipeWire"))?
    }
}

pub fn validate_identity<'a>(graph: &'a Graph, identity: &Identity) -> Result<&'a Node> {
    if !graph.ready || !graph.connected || graph.generation != identity.generation {
        return Err(Failure::new(
            "stale_graph",
            "Audio graph changed; refresh before retrying",
        ));
    }
    graph
        .nodes
        .get(&identity.id)
        .filter(|node| !identity.serial.is_empty() && node.serial == identity.serial)
        .ok_or_else(|| Failure::new("stale_node", "Audio device or stream has been replaced"))
}
fn validate_patch(patch: &AudioPatch) -> Result<()> {
    if patch.muted.is_none() && patch.volumes.is_none() {
        return Err(Failure::new("invalid_params", "Empty audio change"));
    }
    if let Some(volumes) = &patch.volumes {
        if volumes.is_empty()
            || volumes.len() > 64
            || volumes
                .iter()
                .any(|v| !v.is_finite() || !(0.0..=1.5).contains(v))
        {
            return Err(Failure::new("invalid_params", "Invalid channel volumes"));
        }
    }
    Ok(())
}

fn copy_props(props: Option<&spa::utils::dict::DictRef>) -> Properties {
    props
        .into_iter()
        .flat_map(|p| p.iter())
        .take(512)
        .filter(|(key, value)| key.len() <= 128 && value.len() <= 2048)
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}
fn next_graph_sequence() -> u64 {
    static GRAPH_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    GRAPH_SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1
}

fn publish(graph: &Rc<RefCell<Graph>>, tx: &watch::Sender<Arc<Graph>>) {
    let mut graph = graph.borrow_mut();
    graph.revision = graph.revision.wrapping_add(1);
    graph.sequence = next_graph_sequence();
    let mut snapshot = graph.clone();
    for node in snapshot.nodes.values_mut() {
        if let Some((_, route)) = route_for(&graph, node) {
            if route.audio.muted.is_some() {
                node.audio.muted = route.audio.muted;
            }
            if !route.audio.volumes.is_empty() {
                node.audio.volumes = route.audio.volumes.clone();
            }
            if !route.audio.channels.is_empty() {
                node.audio.channels = route.audio.channels.clone();
            }
        }
    }
    tx.send_replace(Arc::new(snapshot));
}
fn update_node(node: &mut Node, props: Properties) {
    node.properties = props;
    node.name = node
        .properties
        .get("node.name")
        .cloned()
        .unwrap_or_default();
    node.serial = node
        .properties
        .get("object.serial")
        .cloned()
        .unwrap_or_default();
}

struct OwnedNode {
    _listener: pw::node::NodeListener,
    node: pw::node::Node,
}
struct OwnedMetadata {
    _listener: pw::metadata::MetadataListener,
    metadata: pw::metadata::Metadata,
    name: String,
}
struct OwnedLink {
    _listener: pw::link::LinkListener,
    _link: pw::link::Link,
}
#[derive(Default)]
struct Proxies {
    nodes: BTreeMap<u32, OwnedNode>,
    metadata: BTreeMap<u32, OwnedMetadata>,
    devices: BTreeMap<u32, OwnedDevice>,
    links: BTreeMap<u32, OwnedLink>,
}

fn session(
    tx: watch::Sender<Arc<Graph>>,
    sender: SenderSlot,
    stopping: Arc<AtomicBool>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(Some(pw::properties::properties! {
        "application.name" => "Advanced Audio Control",
        "application.id" => "ssupt.audio-control",
        "media.category" => "Manager"
    }))?;
    let registry = core.get_registry_rc()?;
    let graph = Rc::new(RefCell::new(Graph {
        generation: std::fs::read_to_string("/proc/sys/kernel/random/uuid")?
            .trim()
            .into(),
        connected: true,
        ..Graph::default()
    }));
    let proxies = Rc::new(RefCell::new(Proxies::default()));
    let pending = Rc::new(RefCell::new(BTreeMap::<i32, Completion>::new()));
    let device_syncs = Rc::new(RefCell::new(BTreeMap::<i32, u32>::new()));
    let initial = Rc::new(Cell::new(core.sync(0)?.raw()));
    let sync_round = Rc::new(Cell::new(0));
    let _core_listener = {
        let info_graph = graph.clone();
        let graph = graph.clone();
        let tx = tx.clone();
        let pending = pending.clone();
        let initial = initial.clone();
        let proxies = Rc::downgrade(&proxies);
        let device_syncs = device_syncs.clone();
        let core = core.downgrade();
        let loop_done = main_loop.downgrade();
        let loop_ = main_loop.downgrade();
        core.upgrade()
            .unwrap()
            .add_listener_local()
            .info(move |info| {
                let mut graph = info_graph.borrow_mut();
                graph.version = info.version().to_owned();
                graph.server_cookie = Some(info.cookie());
            })
            .done(move |id, seq| {
                if id != pw::core::PW_ID_CORE {
                    return;
                }
                if seq.raw() == initial.get() {
                    if sync_round.get() == 0 {
                        sync_round.set(1);
                        if let Some(core) = core.upgrade() {
                            match core.sync(0) {
                                Ok(seq) => initial.set(seq.raw()),
                                Err(_) => {
                                    if let Some(loop_) = loop_done.upgrade() {
                                        loop_.quit();
                                    }
                                    return;
                                }
                            }
                        }
                    } else {
                        sync_round.set(2);
                        let ready = graph
                            .borrow()
                            .devices
                            .values()
                            .all(|d| d.param_request.is_none());
                        graph.borrow_mut().ready = ready;
                        publish(&graph, &tx);
                    }
                }
                let refreshed = device_syncs.borrow_mut().remove(&seq.raw());
                if let (Some(id), Some(proxies)) = (refreshed, proxies.upgrade()) {
                    if let Some(device) = proxies.borrow_mut().devices.get_mut(&id) {
                        if let Some(snapshot) = graph.borrow_mut().devices.get_mut(&id) {
                            if snapshot.param_request != Some(seq.raw()) {
                                return;
                            }
                            device.commit(snapshot);
                        }
                    }
                    if let Some(core) = core.upgrade() {
                        if !refresh(id, &proxies, &graph, &core, &device_syncs) {
                            if let Some(loop_) = loop_done.upgrade() {
                                loop_.quit();
                            }
                            return;
                        }
                    }
                    if sync_round.get() == 2
                        && graph
                            .borrow()
                            .devices
                            .values()
                            .all(|d| d.param_request.is_none())
                    {
                        graph.borrow_mut().ready = true;
                    }
                    publish(&graph, &tx);
                }
                if let Some(completion) = pending.borrow_mut().remove(&seq.raw()) {
                    // Callers also wait for the observed properties after this barrier.
                    let _ = completion.reply.send(Ok(()));
                }
            })
            .error(move |id, _, res, _| {
                // Removed nodes can reject in-flight subscriptions with ENOENT
                // on the core. Fatal core transport/protocol errors end this session.
                if id == pw::core::PW_ID_CORE
                    && matches!(
                        -res,
                        libc::EPIPE
                            | libc::ECONNRESET
                            | libc::ECONNABORTED
                            | libc::ENOTCONN
                            | libc::ESHUTDOWN
                            | libc::EIO
                            | libc::EPROTO
                    )
                {
                    if let Some(loop_) = loop_.upgrade() {
                        loop_.quit();
                    }
                }
            })
            .register()
    };
    let _registry_listener = {
        let registry = registry.downgrade();
        let graph_added = graph.clone();
        let proxies_added = proxies.clone();
        let tx_added = tx.clone();
        let graph_removed = graph.clone();
        let proxies_removed = proxies.clone();
        let tx_removed = tx.clone();
        let core = core.downgrade();
        let loop_global = main_loop.downgrade();
        let device_syncs = device_syncs.clone();
        registry
            .upgrade()
            .unwrap()
            .add_listener_local()
            .global(move |global| {
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                let id = global.id;
                if graph_added.borrow().nodes.len()
                    + graph_added.borrow().devices.len()
                    + graph_added.borrow().links.len()
                    + graph_added.borrow().metadata.len()
                    >= 8192
                {
                    return;
                }
                let props = copy_props(global.props);
                match global.type_ {
                    pw::types::ObjectType::Node => {
                        let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
                            return;
                        };
                        let mut snapshot = Node {
                            id,
                            ..Node::default()
                        };
                        update_node(&mut snapshot, props);
                        graph_added.borrow_mut().nodes.insert(id, snapshot);
                        let g = graph_added.clone();
                        let t = tx_added.clone();
                        let gp = graph_added.clone();
                        let tp = tx_added.clone();
                        let listener = node
                            .add_listener_local()
                            .info(move |info| {
                                if let Some(node) = g.borrow_mut().nodes.get_mut(&id) {
                                    let change_mask = pw::node::NodeChangeMask::from_bits_truncate(
                                        info.as_raw().change_mask,
                                    );
                                    if change_mask.contains(pw::node::NodeChangeMask::PROPS) {
                                        if info.props().is_some() {
                                            update_node(node, copy_props(info.props()));
                                        }
                                    } else if node.properties.is_empty() {
                                        update_node(node, copy_props(info.props()));
                                    }
                                    node.state = format!("{:?}", info.state());
                                }
                                publish(&g, &t);
                            })
                            .param(move |_, param, _, _, pod| {
                                if param == spa::param::ParamType::Props {
                                    if let Some(pod) = pod {
                                        if let Some(node) = gp.borrow_mut().nodes.get_mut(&id) {
                                            read_audio(&mut node.audio, pod);
                                        }
                                        publish(&gp, &tp);
                                    }
                                }
                            })
                            .register();
                        node.subscribe_params(&[spa::param::ParamType::Props]);
                        proxies_added.borrow_mut().nodes.insert(
                            id,
                            OwnedNode {
                                _listener: listener,
                                node,
                            },
                        );
                    }
                    pw::types::ObjectType::Metadata => {
                        let name = props.get("metadata.name").cloned().unwrap_or_default();
                        if name.is_empty() || name.len() > 128 {
                            return;
                        }
                        let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global)
                        else {
                            return;
                        };
                        let g = graph_added.clone();
                        let t = tx_added.clone();
                        let n = name.clone();
                        graph_added
                            .borrow_mut()
                            .metadata_ids
                            .insert(name.clone(), id);
                        graph_added
                            .borrow_mut()
                            .metadata
                            .insert(name.clone(), BTreeMap::new());
                        let listener = metadata
                            .add_listener_local()
                            .property(move |subject, key, type_, value| {
                                {
                                    let mut graph = g.borrow_mut();
                                    if graph.metadata_ids.get(&n) != Some(&id) {
                                        return 0;
                                    }
                                    let store = graph.metadata.entry(n.clone()).or_default();
                                    match (key, value) {
                                        (Some(key), Some(value))
                                            if key.len() <= 256
                                                && value.len() <= 16384
                                                && store.len() < 8192 =>
                                        {
                                            store.insert(
                                                format!("{subject}:{key}"),
                                                MetadataValue {
                                                    subject,
                                                    key: key.into(),
                                                    value: value.into(),
                                                    type_: type_.unwrap_or("").into(),
                                                },
                                            );
                                        }
                                        (Some(key), None) => {
                                            store.remove(&format!("{subject}:{key}"));
                                        }
                                        (None, _) => {
                                            store.retain(|_, value| value.subject != subject)
                                        }
                                        _ => (),
                                    }
                                }
                                publish(&g, &t);
                                0
                            })
                            .register();
                        proxies_added.borrow_mut().metadata.insert(
                            id,
                            OwnedMetadata {
                                _listener: listener,
                                metadata,
                                name,
                            },
                        );
                    }
                    pw::types::ObjectType::Device => {
                        let Ok(device) = registry.bind::<pw::device::Device, _>(global) else {
                            return;
                        };
                        graph_added.borrow_mut().devices.insert(
                            id,
                            Device {
                                id,
                                revision: 0,
                                properties: props,
                                ..Device::default()
                            },
                        );
                        let g = graph_added.clone();
                        let t = tx_added.clone();
                        let p = Rc::downgrade(&proxies_added);
                        let Some(c) = core.upgrade().map(|c| c.downgrade()) else {
                            return;
                        };
                        let Some(loop_dev) = loop_global.upgrade().map(|l| l.downgrade()) else {
                            return;
                        };
                        let completions = device_syncs.clone();
                        let listener = device
                            .add_listener_local()
                            .info(move |info| {
                                let Some(proxies) = p.upgrade() else {
                                    return;
                                };
                                if let (Some(device), Some(snapshot)) = (
                                    proxies.borrow_mut().devices.get_mut(&id),
                                    g.borrow_mut().devices.get_mut(&id),
                                ) {
                                    device.info(snapshot, info);
                                }
                                if let Some(core) = c.upgrade() {
                                    if !refresh(id, &proxies, &g, &core, &completions) {
                                        if let Some(loop_) = loop_dev.upgrade() {
                                            loop_.quit();
                                        }
                                        return;
                                    }
                                }
                                publish(&g, &t);
                            })
                            .param({
                                let p = Rc::downgrade(&proxies_added);
                                move |_, param, index, _, pod| {
                                    let Some(proxies) = p.upgrade() else {
                                        return;
                                    };
                                    if let Some(device) = proxies.borrow_mut().devices.get_mut(&id)
                                    {
                                        device.param(param.as_raw(), index, pod);
                                    }
                                }
                            })
                            .register();
                        proxies_added
                            .borrow_mut()
                            .devices
                            .insert(id, OwnedDevice::new(device, listener));
                    }
                    pw::types::ObjectType::Link => {
                        let Ok(link) = registry.bind::<pw::link::Link, _>(global) else {
                            return;
                        };
                        let g = graph_added.clone();
                        let t = tx_added.clone();
                        let listener = link
                            .add_listener_local()
                            .info(move |info| {
                                g.borrow_mut().links.insert(
                                    id,
                                    Link {
                                        id,
                                        output_node: info.output_node_id(),
                                        input_node: info.input_node_id(),
                                        state: format!("{:?}", info.state()),
                                    },
                                );
                                publish(&g, &t);
                            })
                            .register();
                        proxies_added.borrow_mut().links.insert(
                            id,
                            OwnedLink {
                                _listener: listener,
                                _link: link,
                            },
                        );
                    }
                    _ => return,
                }
                publish(&graph_added, &tx_added);
            })
            .global_remove(move |id| {
                let mut proxies = proxies_removed.borrow_mut();
                let mut removed = proxies.nodes.remove(&id).is_some()
                    | proxies.devices.remove(&id).is_some()
                    | proxies.links.remove(&id).is_some();
                {
                    let mut graph = graph_removed.borrow_mut();
                    removed |= graph.nodes.remove(&id).is_some()
                        | graph.devices.remove(&id).is_some()
                        | graph.links.remove(&id).is_some();
                    if let Some(metadata) = proxies.metadata.remove(&id) {
                        removed = true;
                        if graph.metadata_ids.get(&metadata.name) == Some(&id) {
                            graph.metadata.remove(&metadata.name);
                            graph.metadata_ids.remove(&metadata.name);
                        }
                    }
                }
                if removed {
                    publish(&graph_removed, &tx_removed);
                }
            })
            .register()
    };
    let (command_tx, command_rx) = pw::channel::channel();
    let _commands = {
        let proxies = proxies.clone();
        let graph = graph.clone();
        let core = core.downgrade();
        let loop_weak = main_loop.downgrade();
        let pending = pending.clone();
        command_rx.attach(main_loop.loop_(), move |message| match message {
            Message::Stop => {
                if let Some(loop_) = loop_weak.upgrade() {
                    loop_.quit();
                }
            }
            Message::Metadata(command) => {
                let result = (|| {
                    command.batch.apply(&graph.borrow(), &proxies.borrow())?;
                    let core = core
                        .upgrade()
                        .ok_or_else(|| Failure::unknown("Audio server disconnected"))?;
                    core.sync(0).map_err(|_| {
                        if let Some(loop_) = loop_weak.upgrade() {
                            loop_.quit();
                        }
                        Failure::unknown("Audio server disconnected")
                    })
                })();
                match result {
                    Ok(seq) => {
                        pending.borrow_mut().insert(seq.raw(), command.completion);
                    }
                    Err(error) => {
                        let _ = command.completion.reply.send(Err(error));
                    }
                }
            }
            Message::Port(command) => {
                let result = (|| {
                    command.change.apply(&graph.borrow(), &proxies.borrow())?;
                    let core = core
                        .upgrade()
                        .ok_or_else(|| Failure::unknown("Audio server disconnected"))?;
                    core.sync(0).map_err(|_| {
                        if let Some(loop_) = loop_weak.upgrade() {
                            loop_.quit();
                        }
                        Failure::unknown("Audio server disconnected")
                    })
                })();
                match result {
                    Ok(seq) => {
                        pending.borrow_mut().insert(seq.raw(), command.completion);
                    }
                    Err(error) => {
                        let _ = command.completion.reply.send(Err(error));
                    }
                }
            }
            Message::Profile(command) => {
                let result = (|| {
                    let _ = command.change.apply(&graph.borrow(), &proxies.borrow())?;
                    let core = core
                        .upgrade()
                        .ok_or_else(|| Failure::unknown("Audio server disconnected"))?;
                    core.sync(0).map_err(|_| {
                        if let Some(loop_) = loop_weak.upgrade() {
                            loop_.quit();
                        }
                        Failure::unknown("Audio server disconnected")
                    })
                })();
                match result {
                    Ok(seq) => {
                        pending.borrow_mut().insert(seq.raw(), command.completion);
                    }
                    Err(error) => {
                        let _ = command.completion.reply.send(Err(error));
                    }
                }
            }
            Message::Patch(command) => {
                let result = (|| {
                    {
                        validate_identity(&graph.borrow(), &command.identity)?;
                        validate_patch(&command.patch)?;
                        let graph = graph.borrow();
                        let node = validate_identity(&graph, &command.identity)?;
                        if let Some(guard) = &command.guard {
                            guard.inspect(&graph)?;
                        }
                        if node
                            .properties
                            .get("device.id")
                            .and_then(|id| id.parse::<u32>().ok())
                            .and_then(|id| graph.devices.get(&id))
                            .is_some_and(|device| device.param_request.is_some())
                        {
                            return Err(Failure::new("busy", "Audio route is updating"));
                        }
                        let route = route_for(&graph, node);
                        let data = patch_pod(&command.patch, route.map(|(_, route)| route))?;
                        let pod = spa::pod::Pod::from_bytes(&data).ok_or_else(|| {
                            Failure::new("encoding_error", "Invalid audio properties")
                        })?;
                        let proxies = proxies.borrow();
                        if let Some((device_id, _)) = route {
                            let device = proxies.devices.get(&device_id).ok_or_else(|| {
                                Failure::new("stale_node", "Audio device disappeared")
                            })?;
                            device
                                .device
                                .set_param(spa::param::ParamType::Route, 0, pod);
                        } else {
                            let node =
                                proxies.nodes.get(&command.identity.id).ok_or_else(|| {
                                    Failure::new("stale_node", "Audio node disappeared")
                                })?;
                            node.node.set_param(spa::param::ParamType::Props, 0, pod);
                        }
                    }
                    let core = core
                        .upgrade()
                        .ok_or_else(|| Failure::unknown("Audio server disconnected"))?;
                    core.sync(0).map_err(|_| {
                        if let Some(loop_) = loop_weak.upgrade() {
                            loop_.quit();
                        }
                        Failure::unknown("Audio server disconnected")
                    })
                })();
                match result {
                    Ok(seq) => {
                        pending.borrow_mut().insert(seq.raw(), command.completion);
                    }
                    Err(error) => {
                        let _ = command.completion.reply.send(Err(error));
                    }
                }
            }
        })
    };
    let _default_output_probe =
        default_output::watch(main_loop.loop_(), &registry, graph.clone(), tx.clone());
    *sender.lock().unwrap_or_else(|e| e.into_inner()) = Some(command_tx);
    publish(&graph, &tx);
    if !stopping.load(Ordering::Relaxed) {
        main_loop.run();
    }
    *sender.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

pub(crate) fn verify_patch(graph: &Graph, identity: &Identity, patch: &AudioPatch) -> Result<()> {
    let node = validate_identity(graph, identity)
        .map_err(|_| Failure::unknown("Audio node changed during the operation"))?;
    if patch.muted.is_some() && node.audio.muted != patch.muted {
        return Err(Failure::unknown("Audio mute change was not confirmed"));
    }
    if let Some(volumes) = &patch.volumes {
        if volumes.len() != node.audio.volumes.len()
            || volumes
                .iter()
                .zip(&node.audio.volumes)
                .any(|(a, b)| (a - b).abs() > 0.015)
        {
            return Err(Failure::unknown("Audio volume change was not confirmed"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_serials_and_generations_cannot_target_successor_nodes() {
        let mut graph = Graph {
            connected: true,
            ready: true,
            generation: "session".into(),
            ..Graph::default()
        };
        graph.nodes.insert(
            42,
            Node {
                id: 42,
                serial: "9007199254740993".into(),
                ..Node::default()
            },
        );
        let mut identity = Identity {
            id: 42,
            serial: "9007199254740993".into(),
            generation: "session".into(),
        };
        assert!(validate_identity(&graph, &identity).is_ok());
        identity.serial = "9007199254740992".into();
        assert!(validate_identity(&graph, &identity).is_err());
        identity.serial = "9007199254740993".into();
        identity.generation = "previous".into();
        assert!(validate_identity(&graph, &identity).is_err());
    }
    #[test]
    fn native_volume_encoding_preserves_perceptual_levels() {
        let patch = AudioPatch {
            muted: Some(true),
            volumes: Some(vec![0.2, 1.5]),
        };
        let bytes = patch_pod(&patch, None).unwrap();
        let mut audio = Audio::default();
        read_audio(&mut audio, spa::pod::Pod::from_bytes(&bytes).unwrap());
        assert_eq!(audio.muted, Some(true));
        assert!((audio.volumes[0] - 0.2).abs() < 0.0001);
        assert!((audio.volumes[1] - 1.5).abs() < 0.0001);
        assert!(
            validate_patch(&AudioPatch {
                volumes: Some(vec![f64::NAN]),
                muted: None
            })
            .is_err()
        );
    }
}
