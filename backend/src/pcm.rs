//! Validate PCM combinations against the ALSA hardware endpoint.
use crate::native::{Graph, Node};
use crate::protocol::{Failure, Result};
use crate::{routing, storage};
use libloading::Library;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr::{NonNull, null_mut};
use std::sync::OnceLock;

const RATES: &[u32] = &[
    8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 176400,
    192000, 352800, 384000, 705600, 768000,
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum Format {
    S16LE,
    #[serde(rename = "S24LE")]
    S24Packed,
    #[serde(rename = "S24_32LE")]
    S24Padded,
    S32LE,
}

impl Format {
    const ALL: [Self; 4] = [Self::S16LE, Self::S24Packed, Self::S24Padded, Self::S32LE];

    fn alsa(self) -> &'static CStr {
        match self {
            Self::S16LE => c"S16_LE",
            Self::S24Packed => c"S24_3LE",
            Self::S24Padded => c"S24_LE",
            Self::S32LE => c"S32_LE",
        }
    }

    pub(crate) fn pipewire(self) -> &'static str {
        match self {
            Self::S16LE => "S16LE",
            Self::S24Packed => "S24LE",
            Self::S24Padded => "S24_32LE",
            Self::S32LE => "S32LE",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mode {
    pub rate: u32,
    pub format: Format,
}

impl Mode {
    pub(crate) fn valid(self) -> bool {
        RATES.contains(&self.rate)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Endpoint {
    card: u32,
    device: u32,
    subdevice: Option<u32>,
    capture: bool,
    channels: Option<u32>,
}

pub(crate) fn valid_name(name: &str) -> bool {
    (name.starts_with("alsa_output.") || name.starts_with("alsa_input."))
        && name.len() <= 160
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-:".contains(&c))
}

pub(crate) fn endpoint(graph: &Graph, node: &Node) -> Option<Endpoint> {
    if !graph.ready
        || !graph.connected
        || node.serial.is_empty()
        || !valid_name(&node.name)
        || graph.nodes.values().filter(|n| n.name == node.name).count() != 1
    {
        return None;
    }
    let capture = match routing::endpoint_direction(node)? {
        routing::Direction::Playback => false,
        routing::Direction::Recording => true,
    };
    let props = &node.properties;
    if props.contains_key("api.alsa.split.position") {
        return None;
    }
    let owner = graph.devices.get(&props.get("device.id")?.parse().ok()?)?;
    if owner.properties.get("device.api")?.as_str() != "alsa" {
        return None;
    }
    let index = |primary, fallback| {
        props
            .get(primary)
            .or_else(|| props.get(fallback))?
            .parse::<u32>()
            .ok()
    };
    let channels = props
        .get("audio.channels")
        .and_then(|value| value.parse::<u32>().ok())
        .or_else(|| u32::try_from(node.audio.volumes.len()).ok())
        .filter(|value| (1..=64).contains(value));
    Some(Endpoint {
        card: index("api.alsa.pcm.card", "alsa.card")?,
        device: index("api.alsa.pcm.device", "alsa.device")?,
        subdevice: index("api.alsa.pcm.subdevice", "alsa.subdevice"),
        capture,
        channels,
    })
}

pub(crate) fn snapshot(graph: &Graph) -> Value {
    json!(
        graph
            .nodes
            .values()
            .filter_map(|node| {
                let endpoint = endpoint(graph, node)?;
                let label = storage::label(&json!(node.properties.get("node.description")), 160);
                Some(json!({
                    "name": node.name,
                    "label": if label.is_empty() { &node.name } else { &label },
                    "direction": if endpoint.capture { "input" } else { "output" },
                    "identity": routing::identity(graph, node),
                }))
            })
            .take(64)
            .collect::<Vec<_>>()
    )
}

struct Owned<T> {
    pointer: NonNull<T>,
    release: unsafe extern "C" fn(*mut T),
}

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: the corresponding ALSA allocator returned this live pointer.
        unsafe { (self.release)(self.pointer.as_ptr()) };
    }
}

struct Alsa {
    _library: Library,
    open: unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int,
    close: unsafe extern "C" fn(*mut c_void) -> c_int,
    allocate: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
    any: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    channels: unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint) -> c_int,
    lookup: unsafe extern "C" fn(*const c_char) -> c_int,
    format: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> c_int,
    exact_rate: unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int) -> c_int,
}

fn alsa() -> Result<&'static Alsa> {
    static ALSA: OnceLock<std::result::Result<Alsa, ()>> = OnceLock::new();
    let loaded = ALSA.get_or_init(|| unsafe {
        let library = Library::new("libasound.so.2").map_err(|_| ())?;
        macro_rules! function {
            ($name:literal, $signature:ty) => {
                *library
                    .get::<$signature>(concat!($name, "\0").as_bytes())
                    .map_err(|_| ())?
            };
        }
        Ok(Alsa {
            open: function!(
                "snd_pcm_open",
                unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int
            ),
            close: function!("snd_pcm_close", unsafe extern "C" fn(*mut c_void) -> c_int),
            allocate: function!(
                "snd_pcm_hw_params_malloc",
                unsafe extern "C" fn(*mut *mut c_void) -> c_int
            ),
            free: function!("snd_pcm_hw_params_free", unsafe extern "C" fn(*mut c_void)),
            any: function!(
                "snd_pcm_hw_params_any",
                unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int
            ),
            channels: function!(
                "snd_pcm_hw_params_set_channels",
                unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint) -> c_int
            ),
            lookup: function!(
                "snd_pcm_format_value",
                unsafe extern "C" fn(*const c_char) -> c_int
            ),
            format: function!(
                "snd_pcm_hw_params_set_format",
                unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> c_int
            ),
            exact_rate: function!(
                "snd_pcm_hw_params_test_rate",
                unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int) -> c_int
            ),
            _library: library,
        })
    });
    loaded
        .as_ref()
        .map_err(|()| Failure::new("unsupported", "ALSA hardware probing is unavailable"))
}

// Keep libasound optional for systems running PipeWire without ALSA devices,
// and cache the dlopen handle for process lifetime so ALSA global state is not leaked.
pub(crate) fn probe(endpoint: Endpoint) -> Result<Vec<Mode>> {
    let alsa = alsa()?;
    // SAFETY: this is the system libasound ABI, cached for the process lifetime,
    // and PCM/parameter handles are released in LIFO order before returning.
    unsafe {
        let mut name = format!("hw:{},{}", endpoint.card, endpoint.device);
        if let Some(subdevice) = endpoint.subdevice {
            name.push_str(&format!(",{subdevice}"));
        }
        let name = CString::new(name)
            .map_err(|_| Failure::new("invalid_params", "Invalid ALSA hardware name"))?;
        let mut pcm = null_mut();
        // ALSA stream values are playback=0 and capture=1. NONBLOCK=1.
        let status = (alsa.open)(&mut pcm, name.as_ptr(), i32::from(endpoint.capture), 1);
        if status < 0 {
            return Err(if status == -libc::EBUSY || status == -libc::EAGAIN {
                Failure::new("device_busy", "Pause audio on this device and try again")
            } else {
                Failure::new(
                    "unavailable",
                    "Could not open this ALSA device for a format check",
                )
            });
        }
        struct Pcm(NonNull<c_void>, unsafe extern "C" fn(*mut c_void) -> c_int);
        impl Drop for Pcm {
            fn drop(&mut self) {
                // SAFETY: the PCM is still open, and libasound remains loaded.
                unsafe { (self.1)(self.0.as_ptr()) };
            }
        }
        let pcm = NonNull::new(pcm).ok_or_else(|| {
            Failure::new(
                "unavailable",
                "Could not open this ALSA device for a format check",
            )
        })?;
        let pcm = Pcm(pcm, alsa.close);
        let mut params = null_mut();
        if (alsa.allocate)(&mut params) < 0 {
            return Err(Failure::new(
                "io_error",
                "Could not allocate ALSA format parameters",
            ));
        }
        let params = NonNull::new(params)
            .ok_or_else(|| Failure::new("io_error", "Could not allocate ALSA format parameters"))?;
        let params = Owned {
            pointer: params,
            release: alsa.free,
        };
        let mut modes = Vec::new();
        for sample in Format::ALL {
            let handle = pcm.0.as_ptr();
            let hw = params.pointer.as_ptr();
            if (alsa.any)(handle, hw) < 0
                || endpoint
                    .channels
                    .is_some_and(|count| (alsa.channels)(handle, hw, count) < 0)
                || (alsa.format)(handle, hw, (alsa.lookup)(sample.alsa().as_ptr())) < 0
            {
                continue;
            }
            modes.extend(
                RATES
                    .iter()
                    .filter(|&&rate| (alsa.exact_rate)(handle, hw, rate, 0) >= 0)
                    .map(|&rate| Mode {
                        rate,
                        format: sample,
                    }),
            );
        }
        modes.sort_by_key(|mode| mode.rate);
        Ok(modes)
    }
}
