//! Enumerate related device parameters as one batch and publish at a core barrier.
use super::{Device, Graph, Proxies, audio, catalog, copy_props};
use pipewire::{self as pw, spa};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

const PARAMS: [u32; 4] = [
    spa::sys::SPA_PARAM_EnumProfile,
    spa::sys::SPA_PARAM_Profile,
    spa::sys::SPA_PARAM_EnumRoute,
    spa::sys::SPA_PARAM_Route,
];

pub(super) struct OwnedDevice {
    _listener: pw::device::DeviceListener,
    pub device: pw::device::Device,
    flags: BTreeMap<u32, u32>,
    dirty: BTreeSet<u32>,
    inflight: BTreeSet<u32>,
    routes: BTreeMap<u32, audio::Route>,
    catalog: catalog::Catalog,
}
impl OwnedDevice {
    pub fn new(device: pw::device::Device, listener: pw::device::DeviceListener) -> Self {
        Self {
            _listener: listener,
            device,
            flags: BTreeMap::new(),
            dirty: BTreeSet::new(),
            inflight: BTreeSet::new(),
            routes: BTreeMap::new(),
            catalog: catalog::Catalog::default(),
        }
    }
    pub fn info(&mut self, snapshot: &mut Device, info: &pw::device::DeviceInfoRef) {
        let change_mask =
            pw::device::DeviceChangeMask::from_bits_truncate(info.as_raw().change_mask);
        if change_mask.contains(pw::device::DeviceChangeMask::PROPS) {
            if info.props().is_some() {
                snapshot.properties = copy_props(info.props());
            }
        } else if snapshot.properties.is_empty() {
            snapshot.properties = copy_props(info.props());
        }
        if change_mask.contains(pw::device::DeviceChangeMask::PARAMS) {
            snapshot.profile_writable = info.params().iter().any(|p| {
                p.id() == spa::param::ParamType::Profile
                    && p.flags().bits() & spa::sys::SPA_PARAM_INFO_WRITE != 0
            });
            snapshot.route_writable = info.params().iter().any(|p| {
                p.id() == spa::param::ParamType::Route
                    && p.flags().bits() & spa::sys::SPA_PARAM_INFO_WRITE != 0
            });
            let mut any_flag_changed = false;
            let mut seen = BTreeSet::new();
            for p in info.params().iter().take(64) {
                let id = p.id().as_raw();
                let flags = p.flags().bits();
                seen.insert(id);
                if self.flags.get(&id).copied() != Some(flags) {
                    any_flag_changed = true;
                    self.flags.insert(id, flags);
                    if PARAMS.contains(&id) {
                        self.dirty.insert(id);
                        if id != spa::sys::SPA_PARAM_Route {
                            snapshot.catalog_ready = false;
                        }
                    }
                }
            }
            let removed: Vec<u32> = self
                .flags
                .keys()
                .copied()
                .filter(|id| !seen.contains(id))
                .collect();
            for id in removed {
                any_flag_changed = true;
                self.flags.remove(&id);
                if PARAMS.contains(&id) {
                    self.dirty.insert(id);
                    if id != spa::sys::SPA_PARAM_Route {
                        snapshot.catalog_ready = false;
                    }
                }
            }
            if !any_flag_changed {
                // Two rapid PipeWire updates can toggle SPA_PARAM_INFO_SERIAL
                // twice before info() runs, or a device can emit PARAMS without
                // toggling SERIAL. Re-enumerate readable tracked params only
                // when PARAMS fired with no flag delta on any parameter.
                for id in PARAMS {
                    if self
                        .flags
                        .get(&id)
                        .is_some_and(|f| f & spa::sys::SPA_PARAM_INFO_READ != 0)
                    {
                        self.dirty.insert(id);
                        if id != spa::sys::SPA_PARAM_Route {
                            snapshot.catalog_ready = false;
                        }
                    }
                }
            }
        }
        if self.dirty.is_empty() && self.inflight.is_empty() {
            snapshot.catalog_ready = true;
        }
    }
    pub fn param(&mut self, param: u32, index: u32, pod: Option<&spa::pod::Pod>) {
        if !self.inflight.contains(&param) {
            return;
        }
        if let Some(object) = pod.and_then(catalog::object) {
            self.catalog.read(param, index, &object);
            if param == spa::sys::SPA_PARAM_Route {
                let Some(route) = audio::read_route(object) else {
                    return;
                };
                if self.routes.len() < 256 || self.routes.contains_key(&index) {
                    self.routes.insert(index, route);
                }
            }
        }
    }

    pub fn commit(&mut self, snapshot: &mut Device) {
        snapshot.param_request = None;
        if !self.dirty.is_empty() {
            // A profile/port change may invalidate every part of this batch.
            self.dirty.append(&mut self.inflight);
            return;
        }
        let mut changed = false;
        for param in std::mem::take(&mut self.inflight) {
            if snapshot.catalog.differs(&self.catalog, param) {
                Arc::make_mut(&mut snapshot.catalog).take(&mut self.catalog, param);
                changed = true;
            } else {
                self.catalog.clear(param);
            }
            if param == spa::sys::SPA_PARAM_Profile {
                snapshot.profile_revision = snapshot.profile_revision.wrapping_add(1);
            }
            if param == spa::sys::SPA_PARAM_Route {
                snapshot.routes = std::mem::take(&mut self.routes);
                snapshot.route_revision = snapshot.route_revision.wrapping_add(1);
            }
        }
        if changed {
            snapshot.revision += 1;
        }
        snapshot.catalog_ready = true;
    }
}

pub(super) fn refresh(
    id: u32,
    proxies: &Rc<RefCell<Proxies>>,
    graph: &Rc<RefCell<Graph>>,
    core: &pw::core::CoreRc,
    syncs: &Rc<RefCell<BTreeMap<i32, u32>>>,
) -> bool {
    let mut proxies = proxies.borrow_mut();
    let mut graph = graph.borrow_mut();
    let (Some(device), Some(snapshot)) = (proxies.devices.get_mut(&id), graph.devices.get_mut(&id))
    else {
        return true;
    };
    if device.dirty.is_empty() || snapshot.param_request.is_some() {
        return true;
    }
    device.inflight = std::mem::take(&mut device.dirty);
    for &param in &device.inflight {
        device.catalog.clear(param);
        if param == spa::sys::SPA_PARAM_Route {
            device.routes.clear();
        }
        if device
            .flags
            .get(&param)
            .is_some_and(|f| f & spa::sys::SPA_PARAM_INFO_READ != 0)
        {
            device
                .device
                .enum_params(0, Some(spa::param::ParamType::from_raw(param)), 0, 256);
        }
    }
    match core.sync(0) {
        Ok(done) => {
            snapshot.param_request = Some(done.raw());
            syncs.borrow_mut().insert(done.raw(), id);
            true
        }
        Err(_) => {
            device.dirty.append(&mut device.inflight);
            false
        }
    }
}
