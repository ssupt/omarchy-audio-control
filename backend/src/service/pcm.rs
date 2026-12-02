//! Persist and apply exact per-node PCM rules in WirePlumber.
use super::{Busy, NoParams, Service};
use crate::files::{self, FileLock};
use crate::native::{self, Graph, Handle, Identity, Node};
use crate::pcm::{self, Mode};
use crate::protocol::{Failure, Request, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;

const MARKER: &str = "omarchy.audio-control.pcm-version";
const RULES_KEY: &str = "monitor.alsa.rules";
const FILE_LIMIT: usize = 32768;
type Rules = BTreeMap<String, Mode>;

fn render(rules: &Rules) -> Value {
    let rules: Vec<_> = rules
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
    json!({MARKER: 1, RULES_KEY: rules})
}

fn read(path: &Path) -> Result<Rules> {
    let Some(value) = files::read_json(path, FILE_LIMIT)? else {
        if path.exists() {
            return Err(invalid_rules());
        }
        return Ok(Rules::new());
    };
    let mut rules = Rules::new();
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
        if !mode.valid() || rules.insert(name.into(), mode).is_some() {
            return Err(invalid_rules());
        }
    }
    if render(&rules) != value {
        return Err(invalid_rules());
    }
    Ok(rules)
}

fn invalid_rules() -> Failure {
    Failure::new(
        "invalid_store",
        "The PCM configuration contains rules this mixer does not manage",
    )
}

fn save(path: &Path, name: String, mode: Option<Mode>) -> Result<Option<Mode>> {
    if mode.is_none() && !path.parent().unwrap().exists() {
        return Ok(None);
    }
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    let path = files::resolve_parent(path)?;
    let _lock = FileLock::acquire(&files::suffixed(&path, ".lock"))?;
    let mut rules = read(&path)?;
    let before = rules.remove(&name);
    if let Some(mode) = mode {
        rules.insert(name, mode);
        if rules.len() > 64 {
            return Err(Failure::new("too_large", "Too many saved PCM overrides"));
        }
    } else if before.is_none() {
        return Ok(None);
    }
    files::write_json(&path, &render(&rules), FILE_LIMIT)?;
    Ok(before)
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
            request.params::<NoParams>()?;
            return Ok(json!(blocking(move || read(&path)).await?));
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
        let configured_before = blocking({
            let name = name.clone();
            move || save(&path, name, mode)
        })
        .await?;
        if mode.is_none() && configured_before.is_none() {
            return Ok(json!({"outcome":"applied"}));
        }
        if restart().await.is_err() {
            return Ok(
                json!({"outcome":"saved", "message":"PCM setting saved. WirePlumber could not restart"}),
            );
        }
        if previous.is_none() || confirm(native, &name, previous, mode, configured_before).await {
            return Ok(json!({"outcome":"applied"}));
        }
        Ok(
            json!({"outcome":"saved", "message":"PCM setting saved. The device did not confirm the change"}),
        )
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

async fn confirm(
    native: &Handle,
    name: &str,
    previous: Option<String>,
    mode: Option<Mode>,
    before: Option<Mode>,
) -> bool {
    let mut state = native.subscribe();
    timeout(Duration::from_secs(8), async {
        loop {
            let graph = state.borrow_and_update().clone();
            if let Some(node) =
                live_node(&graph, name).filter(|node| Some(&node.serial) != previous.as_ref())
            {
                let rate = node
                    .properties
                    .get("audio.rate")
                    .and_then(|v| v.parse().ok());
                let format = node.properties.get("audio.format").map(String::as_str);
                let matches =
                    |mode: Mode| rate == Some(mode.rate) && format == Some(mode.format.pipewire());
                if mode.map_or_else(|| before.is_none_or(|before| !matches(before)), matches) {
                    return true;
                }
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .unwrap_or(false)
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
        assert!(read(&path).unwrap().is_empty());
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
        assert_eq!(
            save(&path, "alsa_input.mic".into(), None).unwrap(),
            Some(mode)
        );
        assert_eq!(
            read(&path).unwrap(),
            Rules::from([("alsa_output.speakers".into(), mode)])
        );
        assert_eq!(
            save(&path, "alsa_output.speakers".into(), None).unwrap(),
            Some(mode)
        );
        assert!(read(&path).unwrap().is_empty());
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
}
