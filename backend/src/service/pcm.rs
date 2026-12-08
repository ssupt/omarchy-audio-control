//! Persist and apply exact per-node PCM rules in WirePlumber.
use super::{Busy, Service};
use crate::files::{self, FileLock};
use crate::native::{self, Graph, Handle, Identity, Node};
use crate::pcm::{self, Mode};
use crate::protocol::{Failure, Request, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;

const MARKER: &str = "omarchy.audio-control.pcm-version";
const PENDING_RESETS: &str = "omarchy.audio-control.pcm-pending-resets";
const RULES_KEY: &str = "monitor.alsa.rules";
const FILE_LIMIT: usize = 32768;
type Rules = BTreeMap<String, Mode>;

#[derive(Clone, Default)]
struct Configuration {
    overrides: Rules,
    pending_resets: BTreeSet<String>,
}

fn render(config: &Configuration) -> Value {
    let rules: Vec<_> = config
        .overrides
        .iter()
        .map(|(name, mode)| {
            json!({
                "matches": [{"node.name":name}],
                "actions": {"update-props": {
                    "audio.rate": mode.rate,
                    "audio.format": mode.format.pipewire(),
                }},
            })
        })
        .collect();
    let mut rendered = json!({MARKER: 1, RULES_KEY: rules});
    if !config.pending_resets.is_empty() {
        rendered[PENDING_RESETS] = json!(config.pending_resets);
    }
    rendered
}

fn read(path: &Path) -> Result<Configuration> {
    let value = match files::read_json_file(path, FILE_LIMIT)? {
        files::JsonFile::Missing => return Ok(Configuration::default()),
        files::JsonFile::Empty => return Err(invalid_rules()),
        files::JsonFile::Value(value) => value,
    };
    let mut config = Configuration::default();
    let entries = value[RULES_KEY].as_array().ok_or_else(invalid_rules)?;
    if entries.len() > 64 {
        return Err(invalid_rules());
    }
    for entry in entries {
        let name = entry["matches"][0]["node.name"]
            .as_str()
            .filter(|name| pcm::valid_name(name))
            .ok_or_else(invalid_rules)?;
        let props = &entry["actions"]["update-props"];
        let mode: Mode = serde_json::from_value(json!({
            "rate": props["audio.rate"], "format": props["audio.format"],
        }))
        .map_err(|_| invalid_rules())?;
        if !mode.valid() || config.overrides.insert(name.into(), mode).is_some() {
            return Err(invalid_rules());
        }
    }
    if let Some(pending) = value.get(PENDING_RESETS) {
        config.pending_resets =
            serde_json::from_value(pending.clone()).map_err(|_| invalid_rules())?;
        if config.pending_resets.len() > 64
            || config
                .pending_resets
                .iter()
                .any(|name| !pcm::valid_name(name) || config.overrides.contains_key(name))
        {
            return Err(invalid_rules());
        }
    }
    if render(&config) != value {
        return Err(invalid_rules());
    }
    Ok(config)
}

fn invalid_rules() -> Failure {
    Failure::new(
        "invalid_store",
        "The PCM configuration contains rules this mixer does not manage",
    )
}

fn pcm_lock() -> Result<FileLock> {
    FileLock::acquire(&files::runtime_directory()?.join("omarchy-audio-pcm.lock"))
}

fn save_with_previous(
    path: &Path,
    name: String,
    mode: Option<Mode>,
) -> Result<Option<Configuration>> {
    let parent = path.parent().ok_or_else(|| {
        Failure::new(
            "configuration_error",
            "WirePlumber configuration path has no parent directory",
        )
    })?;
    if mode.is_none() && !parent.exists() {
        return Ok(None);
    }
    std::fs::create_dir_all(parent)?;
    let path = files::resolve_parent(path)?;
    let _lock = pcm_lock()?;
    let mut config = read(&path)?;
    let previous = config.clone();
    if let Some(mode) = mode {
        if config.overrides.get(&name) == Some(&mode) && !config.pending_resets.contains(&name) {
            return Ok(None);
        }
        config.pending_resets.remove(&name);
        config.overrides.insert(name, mode);
        if config.overrides.len() > 64 {
            return Err(Failure::new("too_large", "Too many saved PCM overrides"));
        }
    } else if config.overrides.remove(&name).is_some() {
        // Persist the reset with rule removal so interruption leaves it retryable.
        config.pending_resets.insert(name);
        if config.pending_resets.len() > 64 {
            return Err(Failure::new("too_large", "Too many pending PCM resets"));
        }
    } else if config.pending_resets.contains(&name) {
        return Ok(Some(previous));
    } else {
        return Ok(None);
    }
    files::write_json(&path, &render(&config), FILE_LIMIT)?;
    Ok(Some(previous))
}

#[cfg(test)]
fn save(path: &Path, name: String, mode: Option<Mode>) -> Result<bool> {
    save_with_previous(path, name, mode).map(|previous| previous.is_some())
}

fn restore_configuration(path: &Path, previous: &Configuration) -> Result<()> {
    let path = files::resolve_parent(path)?;
    let _lock = pcm_lock()?;
    files::write_json(&path, &render(previous), FILE_LIMIT)
}

fn finish_reset(path: &Path, name: &str) -> Result<()> {
    let path = files::resolve_parent(path)?;
    let _lock = pcm_lock()?;
    let mut config = read(&path)?;
    if config.overrides.contains_key(name) {
        return Err(Failure::new(
            "conflict",
            "The PCM override changed during reset",
        ));
    }
    if config.pending_resets.remove(name) {
        files::write_json(&path, &render(&config), FILE_LIMIT)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Read {
    #[serde(default)]
    include_pending: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    identity: Identity,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    name: String,
    identity: Option<Identity>,
    mode: Option<Mode>,
}

impl Service {
    fn pcm_path(&self) -> Result<PathBuf> {
        self.storage
            .as_ref()
            .and_then(|store| store.directory.parent())
            .map(|config| {
                config.join("wireplumber/wireplumber.conf.d/90-omarchy-audio-control-pcm.conf")
            })
            .ok_or_else(|| {
                Failure::new(
                    "configuration_error",
                    "WirePlumber configuration is unavailable",
                )
            })
    }

    pub(super) async fn pcm_request(&self, request: &Request) -> Result<Value> {
        let path = self.pcm_path()?;
        if request.method == "pcm.read" {
            let params: Read = request.params()?;
            let config = blocking(move || read(&path)).await?;
            return Ok(if params.include_pending {
                json!({"overrides": config.overrides, "pendingResets": config.pending_resets})
            } else {
                json!(config.overrides)
            });
        }
        let native = self
            .native
            .as_ref()
            .ok_or_else(|| Failure::new("disconnected", "Native audio is unavailable"))?;
        let _transaction = self.transaction().await?;
        let _external = FileLock::mutation().await?;
        if request.method == "pcm.probe" {
            let Probe { identity } = request.params()?;
            return Ok(json!(probe(native, &identity, None).await?));
        }
        let Set {
            name,
            identity,
            mode,
        } = request.params()?;
        if !pcm::valid_name(&name) || mode.is_some_and(|mode: Mode| !mode.valid()) {
            return Err(Failure::new(
                "invalid_params",
                "Invalid ALSA device or PCM setting",
            ));
        }
        if let Some(mode) = mode {
            let identity = identity
                .as_ref()
                .ok_or_else(|| Failure::new("invalid_target", "Select a live ALSA endpoint"))?;
            if !probe(native, identity, Some(&name)).await?.contains(&mode) {
                return Err(Failure::new(
                    "unsupported",
                    "The device does not support this PCM setting",
                ));
            }
        }
        let graph = native.snapshot();
        let previous = live_node(&graph, &name).map(|node| node.serial.clone());
        if mode.is_some() && identity.as_ref().map(|id: &Identity| &id.serial) != previous.as_ref()
        {
            return Err(Failure::new(
                "stale_node",
                "The ALSA device changed before saving",
            ));
        }
        self.set_busy_for(true, "pcm.set");
        let _busy = Busy(self);
        let previous_config = blocking({
            let path = path.clone();
            let name = name.clone();
            move || save_with_previous(&path, name, mode)
        })
        .await?;
        let Some(previous_config) = previous_config else {
            return Ok(json!({"outcome":"applied"}));
        };
        if let Err(error) = restart().await {
            if error.outcome == "unknown" {
                return Err(error);
            }
            if mode.is_some() {
                let rollback_path = path.clone();
                if blocking(move || restore_configuration(&rollback_path, &previous_config))
                    .await
                    .is_ok()
                {
                    return Err(Failure::new(
                        "not_applied",
                        "WirePlumber could not restart; the previous PCM setting was restored",
                    ));
                }
            }
            let message = if mode.is_none() {
                "PCM reset pending. WirePlumber could not restart."
            } else {
                "PCM setting saved. WirePlumber could not restart."
            };
            return Ok(json!({"outcome":"saved", "message":message}));
        }
        if let Some(previous) = previous {
            if !confirm(native, &name, &previous, mode).await {
                if mode.is_some() {
                    let rollback_path = path.clone();
                    let restored =
                        blocking(move || restore_configuration(&rollback_path, &previous_config))
                            .await
                            .is_ok()
                            && restart().await.is_ok();
                    return Err(if restored {
                        Failure::new(
                            "not_applied",
                            "The device did not confirm the PCM change; the previous setting was restored",
                        )
                    } else {
                        Failure::unknown(
                            "The device did not confirm the PCM change and rollback did not complete",
                        )
                    });
                }
                return Ok(json!({
                    "outcome": "saved",
                    "message": "PCM reset pending. WirePlumber restarted, but the device did not return."
                }));
            }
        }
        if mode.is_none() {
            blocking(move || finish_reset(&path, &name)).await?;
        }
        Ok(json!({"outcome":"applied"}))
    }
}

fn live_node<'a>(graph: &'a Graph, name: &str) -> Option<&'a Node> {
    let node = graph.nodes.values().find(|node| node.name == name)?;
    pcm::endpoint(graph, node).map(|_| node)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Failure::new("internal_error", "PCM operation stopped unexpectedly"))?
}

async fn probe(native: &Handle, identity: &Identity, name: Option<&str>) -> Result<Vec<Mode>> {
    let graph = native.snapshot();
    let node = native::validate_identity(&graph, identity)?;
    let endpoint = pcm::endpoint(&graph, node)
        .filter(|_| name.is_none_or(|name| name == node.name))
        .ok_or_else(|| Failure::new("invalid_target", "Select a live ALSA endpoint"))?;
    let modes = blocking(move || pcm::probe(endpoint)).await?;
    let graph = native.snapshot();
    let node = native::validate_identity(&graph, identity)?;
    if pcm::endpoint(&graph, node) != Some(endpoint) {
        return Err(Failure::new(
            "stale_node",
            "The ALSA device changed during the format check",
        ));
    }
    Ok(modes)
}

async fn restart() -> Result<()> {
    let status = timeout(
        Duration::from_secs(12),
        Command::new("systemctl")
            .args(["--user", "restart", "wireplumber.service"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .map_err(|_| Failure::unknown("WirePlumber restart timed out"))??;
    if !status.success() {
        return Err(Failure::new("not_applied", "Could not restart WirePlumber"));
    }
    Ok(())
}

async fn confirm(native: &Handle, name: &str, previous: &str, mode: Option<Mode>) -> bool {
    let mut state = native.subscribe();
    timeout(Duration::from_secs(8), async {
        loop {
            let graph = state.borrow_and_update().clone();
            if live_node(&graph, name).is_some_and(|node| confirms(node, previous, mode)) {
                return true;
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .unwrap_or(false)
}

fn confirms(node: &Node, previous: &str, mode: Option<Mode>) -> bool {
    node.serial != previous
        && mode.is_none_or(|mode| {
            node.properties
                .get("audio.rate")
                .and_then(|v| v.parse().ok())
                == Some(mode.rate)
                && node.properties.get("audio.format").map(String::as_str)
                    == Some(mode.format.pipewire())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::Format;

    #[test]
    fn exact_rules_round_trip_and_reset_one_endpoint() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("managed.conf");
        let mode = Mode {
            rate: 96000,
            format: Format::S24Packed,
        };
        assert!(read(&path).unwrap().overrides.is_empty());
        save(&path, "alsa_output.speakers".into(), Some(mode)).unwrap();
        save(&path, "alsa_input.mic".into(), Some(mode)).unwrap();
        let data = files::read_json(&path, FILE_LIMIT).unwrap().unwrap();
        assert_eq!(
            data[RULES_KEY][0]["matches"][0]["node.name"],
            "alsa_input.mic"
        );
        assert_eq!(
            data[RULES_KEY][0]["actions"]["update-props"]["audio.format"],
            "S24LE"
        );
        assert!(save(&path, "alsa_input.mic".into(), None).unwrap());
        assert_eq!(
            read(&path).unwrap().overrides,
            Rules::from([("alsa_output.speakers".into(), mode)])
        );
        assert!(save(&path, "alsa_output.speakers".into(), None).unwrap());
        assert!(read(&path).unwrap().overrides.is_empty());
    }

    #[test]
    fn reset_retries_until_confirmed_and_then_becomes_a_noop() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("managed.conf");
        let name = "alsa_output.speakers";
        let mode = Mode {
            rate: 48000,
            format: Format::S16LE,
        };
        assert!(!save(&path, name.into(), None).unwrap());
        assert!(!path.exists());
        assert!(save(&path, name.into(), Some(mode)).unwrap());
        assert!(save(&path, name.into(), None).unwrap());
        let config = read(&path).unwrap();
        assert!(!config.overrides.contains_key(name));
        assert!(config.pending_resets.contains(name));
        let before_retry = std::fs::read(&path).unwrap();
        assert!(save(&path, name.into(), None).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), before_retry);
        finish_reset(&path, name).unwrap();
        assert!(!save(&path, name.into(), None).unwrap());
        assert!(read(&path).unwrap().pending_resets.is_empty());
    }

    #[test]
    fn auto_confirmation_requires_recreation_and_accepts_identical_values() {
        let node = Node {
            serial: "102".into(),
            properties: [
                ("audio.rate".into(), "48000".into()),
                ("audio.format".into(), "S16LE".into()),
            ]
            .into(),
            ..Node::default()
        };
        let mode = Mode {
            rate: 48000,
            format: Format::S16LE,
        };
        assert!(!confirms(&node, "102", None));
        assert!(confirms(&node, "101", None));
        assert!(confirms(&node, "101", Some(mode)));
        assert!(!confirms(&node, "102", Some(mode)));
        assert!(!confirms(
            &node,
            "101",
            Some(Mode {
                rate: 96000,
                ..mode
            })
        ));
    }

    #[test]
    fn foreign_rules_are_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("existing.conf");
        let old = r#"{"monitor.alsa.rules":[{"matches":[{"node.name":"prefix"}],"actions":{}}]}"#;
        std::fs::write(&path, old).unwrap();
        assert!(save(&path, "alsa_output.speakers".into(), None).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), old);
    }

    #[test]
    fn identical_pcm_mode_is_noop_and_empty_file_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("managed.conf");
        let mode = Mode {
            rate: 96000,
            format: Format::S24Packed,
        };
        assert!(save(&path, "alsa_output.speakers".into(), Some(mode)).unwrap());
        assert!(!save(&path, "alsa_output.speakers".into(), Some(mode)).unwrap());
        std::fs::write(&path, "").unwrap();
        assert!(read(&path).is_err());
    }
}
