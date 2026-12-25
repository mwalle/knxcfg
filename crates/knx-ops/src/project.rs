//! Changes to a project: devices, group addresses, links, group object
//! settings and parameters. Each runs as one [`Store::modify`]: validated
//! against the project as it is on disk, written only when it succeeds.

use anyhow::{anyhow, bail, Context, Result};
use knx_core::{
    Area, DeviceInstance, DeviceKey, DeviceRef, GroupAddress, GroupAddressEntry, GroupObjectLink, IndividualAddress,
    Line, ObjectSettings, ParameterValue, Priority, Project,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::device::{self, dpt_main, instance_mut, number_ranges, parse_ga, parse_ia, OpenDevice};
use crate::products;

/// A project directory, and the file revisions a change must still find
/// (empty for the CLI, which always changes what is on disk now).
#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
    expect: knx_store::Revs,
}

impl Store {
    pub fn new(dir: &Path) -> Self {
        Store { dir: dir.to_path_buf(), expect: Default::default() }
    }

    /// Refuse changes when one of these files no longer has its revision.
    pub fn expecting(mut self, revs: knx_store::Revs) -> Self {
        self.expect = revs;
        self
    }

    pub fn read(&self) -> Result<knx_store::Snapshot> {
        knx_store::read(&self.dir)
    }

    pub fn modify<T>(&self, change: impl FnOnce(&mut Project) -> Result<T>) -> Result<T> {
        knx_store::modify_checked(&self.dir, &self.expect, change).map(|(v, _)| v)
    }
}

/// What a change has to say besides succeeding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Warnings(pub Vec<String>);

impl Warnings {
    fn push(&mut self, w: impl Into<String>) {
        self.0.push(w.into());
    }
}

// --- devices ---------------------------------------------------------------

/// Add a device to the topology. Returns its address and the product name.
pub fn add_device(
    store: &Store,
    knxprod_path: &Path,
    h2p: &str,
    ia: &str,
    name: Option<&str>,
) -> Result<(IndividualAddress, String)> {
    let ia: IndividualAddress = ia.parse().with_context(|| format!("invalid individual address {ia}"))?;
    device::check_device_address(ia)?;
    let kp = products::open(knxprod_path)?;
    let product = kp
        .products
        .iter()
        .find(|p| p.hardware2program_ref_id.as_deref() == Some(h2p))
        .ok_or_else(|| anyhow!("{h2p} not found in {}", knxprod_path.display()))?;
    let recorded = products::record_path(&store.dir, knxprod_path);

    store.modify(|project| {
        let line = line_mut(project, ia);
        if line.devices.iter().any(|d| d.ia == ia) {
            bail!("device {ia} already exists");
        }
        line.devices.push(DeviceRef {
            ia,
            name: name.map(str::to_string).unwrap_or_else(|| product.name.clone()),
            hardware: h2p.to_string(),
            application: None,
            knxprod: Some(recorded),
            product: None,
            description: None,
            comment: None,
            serial_number: None,
        });
        if !project.devices.iter().any(|d| d.ia == ia) {
            project.devices.push(DeviceInstance { ia, parameters: vec![], links: vec![], objects: vec![] });
        }
        Ok(())
    })?;
    Ok((ia, product.name.clone()))
}

/// The line of `ia`, made (with its area) if the project has none.
fn line_mut(project: &mut Project, ia: IndividualAddress) -> &mut Line {
    let area = match project.topology.iter_mut().position(|a| a.number == ia.area) {
        Some(i) => &mut project.topology[i],
        None => {
            project.topology.push(Area { number: ia.area, name: format!("Area {}", ia.area), lines: vec![] });
            project.topology.last_mut().unwrap()
        }
    };
    match area.lines.iter().position(|l| l.number == ia.line) {
        Some(i) => &mut area.lines[i],
        None => {
            area.lines.push(Line {
                number: ia.line,
                name: format!("Line {}", ia.line),
                medium: None,
                description: None,
                devices: vec![],
            });
            area.lines.last_mut().unwrap()
        }
    }
}

/// The device `key` (an individual address, or the id of a device without
/// one) gets the individual address `new`. It keeps everything else: its
/// line in the topology follows the address, its parameters and links move
/// to `devices/<new>.yaml`, and the locations refer to it by `new`. A device
/// without an address leaves `unassigned.yaml`; with an application program
/// it starts with the product's defaults. This changes the project only;
/// `knxcfg prog-ia` loads the address into the device.
pub fn assign_address(store: &Store, key: &str, new: &str) -> Result<IndividualAddress> {
    let key = parse_key(key)?;
    let new = parse_ia(new)?;
    device::check_device_address(new)?;
    store.modify(|project| {
        if key == DeviceKey::Ia(new) {
            return Ok(new);
        }
        if project.device_ref(new).is_some() {
            bail!("device {new} already exists");
        }
        let mut d = match &key {
            DeviceKey::Ia(old) => {
                let line = line_mut(project, *old);
                let i = line.devices.iter().position(|d| d.ia == *old).ok_or_else(|| anyhow!("device {old} not found"))?;
                let d = line.devices.remove(i);
                if let Some(instance) = project.devices.iter_mut().find(|d| d.ia == *old) {
                    instance.ia = new;
                }
                d
            }
            DeviceKey::Id(id) => {
                let i = project
                    .unassigned
                    .iter()
                    .position(|u| &u.id == id)
                    .ok_or_else(|| anyhow!("no device without an address has the id {id}"))?;
                let u = project.unassigned.remove(i);
                if knx_core::has_application(&u.hardware) && !project.devices.iter().any(|d| d.ia == new) {
                    project.devices.push(DeviceInstance { ia: new, parameters: vec![], links: vec![], objects: vec![] });
                }
                DeviceRef {
                    ia: new,
                    name: u.name,
                    hardware: u.hardware,
                    application: None,
                    knxprod: u.knxprod,
                    product: u.product,
                    description: u.description,
                    comment: u.comment,
                    serial_number: u.serial_number,
                }
            }
        };
        d.ia = new;
        line_mut(project, new).devices.push(d);
        project.rekey_locations(&key, Some(&DeviceKey::Ia(new)));
        Ok(new)
    })?;
    // The device keeps what is loaded; its tables do not hold its own
    // address. Only the address is due (`prog-ia`).
    if let DeviceKey::Ia(old) = key {
        if old != new {
            knx_store::state::rename(&store.dir, old, new, |s| s.address = false)?;
        }
    }
    Ok(new)
}

fn parse_key(s: &str) -> Result<DeviceKey> {
    s.parse().with_context(|| format!("invalid device {s} (an individual address like 1.1.5, or an id like DI-46)"))
}

/// Remove the device `key` (an individual address or the id of a device
/// without one): from the topology or `unassigned.yaml`, with its
/// `devices/<ia>.yaml`, and from the locations.
pub fn remove_device(store: &Store, key: &str) -> Result<DeviceKey> {
    let key = parse_key(key)?;
    store.modify(|project| {
        let removed = match &key {
            DeviceKey::Ia(ia) => {
                let mut removed = false;
                for area in &mut project.topology {
                    for line in &mut area.lines {
                        let before = line.devices.len();
                        line.devices.retain(|d| d.ia != *ia);
                        removed |= line.devices.len() != before;
                    }
                }
                project.devices.retain(|d| d.ia != *ia);
                removed
            }
            DeviceKey::Id(id) => {
                let before = project.unassigned.len();
                project.unassigned.retain(|u| &u.id != id);
                project.unassigned.len() != before
            }
        };
        if !removed {
            bail!("device {key} not found");
        }
        project.rekey_locations(&key, None);
        Ok(key.clone())
    })?;
    if let DeviceKey::Ia(ia) = key {
        knx_store::state::remove(&store.dir, ia)?;
    }
    Ok(key)
}

/// The editable texts of a device; `None` leaves a field as it is, an
/// empty string clears an optional one.
#[derive(Debug, Clone, Default)]
pub struct DeviceChange {
    pub name: Option<String>,
    pub description: Option<String>,
    pub comment: Option<String>,
}

pub fn update_device(store: &Store, ia: &str, change: &DeviceChange) -> Result<IndividualAddress> {
    let ia = parse_ia(ia)?;
    store.modify(|project| {
        let d = project
            .topology
            .iter_mut()
            .flat_map(|a| a.lines.iter_mut())
            .flat_map(|l| l.devices.iter_mut())
            .find(|d| d.ia == ia)
            .ok_or_else(|| anyhow!("device {ia} not found"))?;
        if let Some(name) = &change.name {
            if name.trim().is_empty() {
                bail!("a device needs a name");
            }
            d.name = name.clone();
        }
        if let Some(v) = &change.description {
            d.description = non_empty(v);
        }
        if let Some(v) = &change.comment {
            d.comment = non_empty(v);
        }
        Ok(ia)
    })
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

// --- group addresses -------------------------------------------------------

pub fn add_group(store: &Store, ga: &str, name: Option<&str>, dpt: Option<&str>) -> Result<GroupAddress> {
    let ga = parse_ga(ga)?;
    if ga.is_broadcast() {
        bail!("0/0/0 is the broadcast address and cannot be used as a group address");
    }
    let dpt = dpt.map(device::normalize_dpt).transpose()?;
    store.modify(|project| {
        if project.groups.iter().any(|g| g.ga == ga) {
            bail!("group address {ga} already exists");
        }
        let name = name.map(str::to_string).unwrap_or_else(|| ga.to_string());
        project.groups.push(GroupAddressEntry { ga, name, dpt, unfiltered: false, description: None, comment: None });
        Ok(ga)
    })
}

/// The editable fields of a group address; `None` leaves a field as it is.
/// An empty DPT, description or comment clears it.
#[derive(Debug, Clone, Default)]
pub struct GroupChange {
    pub name: Option<String>,
    pub dpt: Option<String>,
    pub unfiltered: Option<bool>,
    pub description: Option<String>,
    pub comment: Option<String>,
}

pub fn update_group(store: &Store, ga: &str, change: &GroupChange) -> Result<GroupAddress> {
    let ga = parse_ga(ga)?;
    let dpt = match change.dpt.as_deref() {
        None => None,
        Some("") => Some(None),
        Some(d) => Some(Some(device::normalize_dpt(d)?)),
    };
    store.modify(|project| {
        let g = project.groups.iter_mut().find(|g| g.ga == ga).ok_or_else(|| anyhow!("group address {ga} not found"))?;
        if let Some(name) = &change.name {
            if name.trim().is_empty() {
                bail!("a group address needs a name");
            }
            g.name = name.clone();
        }
        if let Some(dpt) = dpt {
            g.dpt = dpt;
        }
        if let Some(u) = change.unfiltered {
            g.unfiltered = u;
        }
        if let Some(v) = &change.description {
            g.description = non_empty(v);
        }
        if let Some(v) = &change.comment {
            g.comment = non_empty(v);
        }
        Ok(ga)
    })
}

/// Remove a group address. With `force` its links go too; returns them
/// (`1.1.5 #3`).
pub fn remove_group(store: &Store, ga: &str, force: bool) -> Result<(GroupAddress, Vec<String>)> {
    let ga = parse_ga(ga)?;
    store.modify(|project| {
        let before = project.groups.len();
        project.groups.retain(|g| g.ga != ga);
        if project.groups.len() == before {
            bail!("group address {ga} not found");
        }
        let users: Vec<String> = project
            .devices
            .iter()
            .flat_map(|d| d.links.iter().filter(|l| l.ga == ga).map(move |l| format!("{} #{}", d.ia, l.object_number)))
            .collect();
        if !users.is_empty() {
            if !force {
                bail!("{ga} is linked to {}; unlink first or pass --force to remove the links too", users.join(", "));
            }
            for d in &mut project.devices {
                d.links.retain(|l| l.ga != ga);
            }
        }
        Ok((ga, users))
    })
}

// --- links -----------------------------------------------------------------

pub fn link(
    store: &Store,
    ia: &str,
    object: u16,
    ga: &str,
    send: bool,
    knxprod_override: Option<&Path>,
) -> Result<(IndividualAddress, GroupAddress, Warnings)> {
    let ia = parse_ia(ia)?;
    let ga = parse_ga(ga)?;
    if ga.is_broadcast() {
        bail!("0/0/0 is the broadcast address and cannot be linked");
    }
    store.modify(|project| {
        let mut warnings = Warnings::default();
        let entry = project
            .groups
            .iter()
            .find(|g| g.ga == ga)
            .ok_or_else(|| anyhow!("group address {ga} does not exist; add it with `knxcfg group-add {ga}`"))?
            .clone();
        let device = OpenDevice::open(&store.dir, project, ia, knxprod_override)?;
        let objects = knx_prod::tables::group_objects(&device.ap);
        if !objects.iter().any(|(n, _)| *n == object) {
            bail!(
                "{} has no group object #{object} (objects: {})",
                device.ap.name,
                number_ranges(objects.iter().map(|(n, _)| *n))
            );
        }
        let active = knx_prod::tables::active_group_objects(&device.ap, &device.values());
        match active.iter().find(|(n, _)| *n == object) {
            None => warnings.push(format!(
                "group object #{object} is not active with the current parameters; \
                 the link is kept but not downloaded"
            )),
            Some((_, obj)) => {
                if let Some(ga_dpt) = &entry.dpt {
                    if let Ok(master) = device.knxprod.master_data() {
                        if master.datapoint(ga_dpt).is_none() {
                            warnings.push(format!("{ga} has {ga_dpt}, which knx_master.xml does not define"));
                        }
                    }
                    let wanted: Vec<Option<u32>> = obj.datapoint_type.split_whitespace().map(dpt_main).collect();
                    if !wanted.is_empty() && !wanted.contains(&dpt_main(ga_dpt)) {
                        warnings.push(format!("{ga} has {ga_dpt}, object #{object} expects {}", obj.datapoint_type));
                    }
                }
            }
        }

        let dev = instance_mut(project, ia)?;
        if send {
            for l in dev.links.iter_mut().filter(|l| l.object_number == object) {
                l.send = false;
            }
        }
        match dev.links.iter_mut().find(|l| l.object_number == object && l.ga == ga) {
            Some(l) if send => l.send = true,
            Some(_) => bail!("link {ia} #{object} -> {ga} already exists"),
            None => dev.links.push(GroupObjectLink { object_number: object, ga, send }),
        }
        Ok((ia, ga, warnings))
    })
}

pub fn unlink(store: &Store, ia: &str, object: u16, ga: &str) -> Result<(IndividualAddress, GroupAddress)> {
    let ia = parse_ia(ia)?;
    let ga = parse_ga(ga)?;
    store.modify(|project| {
        let dev = instance_mut(project, ia)?;
        let before = dev.links.len();
        dev.links.retain(|l| !(l.object_number == object && l.ga == ga));
        if dev.links.len() == before {
            bail!("link {ia} #{object} -> {ga} not found");
        }
        Ok((ia, ga))
    })
}

// --- group object settings -------------------------------------------------

/// Set a flag (`communication`, `read`, `write`, `transmit`, `update`,
/// `read-on-init`: `on`/`off`/`default`) or the `priority`
/// (`low`/`high`/`alert`/`default`) of a group object. Returns whether the
/// object still differs from the product (otherwise nothing is stored).
pub fn set_object(
    store: &Store,
    ia: &str,
    object: u16,
    setting: &str,
    value: &str,
    knxprod_override: Option<&Path>,
) -> Result<(IndividualAddress, bool, Warnings)> {
    let ia = parse_ia(ia)?;
    store.modify(|project| {
        let mut warnings = Warnings::default();
        let device = OpenDevice::open(&store.dir, project, ia, knxprod_override)?;
        let active = knx_prod::tables::active_group_objects(&device.ap, &device.values());
        let product = match active.into_iter().find(|(n, _)| *n == object) {
            Some((_, obj)) => obj,
            None => {
                let all = knx_prod::tables::group_objects(&device.ap);
                let Some((_, obj)) = all.iter().find(|(n, _)| *n == object) else {
                    bail!(
                        "{} has no group object #{object} (objects: {})",
                        device.ap.name,
                        number_ranges(all.iter().map(|(n, _)| *n))
                    );
                };
                warnings.push(format!("group object #{object} is not active with the current parameters"));
                obj.clone()
            }
        };

        let dev = instance_mut(project, ia)?;
        let mut settings = dev
            .objects
            .iter()
            .find(|o| o.object_number == object)
            .cloned()
            .unwrap_or(ObjectSettings { object_number: object, ..Default::default() });
        let flag = |v: &str, product: bool| -> Result<Option<bool>> {
            let on = match v {
                "default" => return Ok(None),
                "on" | "1" | "true" | "enabled" => true,
                "off" | "0" | "false" | "disabled" => false,
                _ => bail!("a flag is on, off or default, not {v:?}"),
            };
            Ok((on != product).then_some(on))
        };
        let f = product.flags;
        match setting {
            "communication" => settings.communication = flag(value, f.communicate)?,
            "read" => settings.read = flag(value, f.read)?,
            "write" => settings.write = flag(value, f.write)?,
            "transmit" => settings.transmit = flag(value, f.transmit)?,
            "update" => settings.update = flag(value, f.update)?,
            "read-on-init" => settings.read_on_init = flag(value, f.read_on_init)?,
            "priority" => {
                settings.priority = match value {
                    "default" => None,
                    v => {
                        let p: Priority = v.parse().map_err(|e: String| anyhow!(e))?;
                        // A product without a priority sends with Low (ETS).
                        let product = product.priority.or(knx_prod::tables::priority_bits("Low"));
                        let bits = knx_prod::tables::priority_bits(p.ets_name());
                        (bits != product).then_some(p)
                    }
                }
            }
            _ => bail!(
                "unknown setting {setting:?}: communication, read, write, transmit, update, \
                 read-on-init or priority"
            ),
        }
        dev.objects.retain(|o| o.object_number != object);
        let stored = !settings.is_empty();
        if stored {
            dev.objects.push(settings);
        }
        Ok((ia, stored, warnings))
    })
}

/// Set the texts and datapoint type the project keeps for a group object;
/// `None` leaves a field as it is, an empty string clears it.
pub fn set_object_texts(
    store: &Store,
    ia: &str,
    object: u16,
    text: Option<&str>,
    function_text: Option<&str>,
    dpt: Option<&str>,
) -> Result<IndividualAddress> {
    let ia = parse_ia(ia)?;
    let dpt = match dpt {
        None => None,
        Some("") => Some(None),
        Some(d) => Some(Some(device::normalize_dpt(d)?)),
    };
    store.modify(|project| {
        let dev = instance_mut(project, ia)?;
        let mut settings = dev
            .objects
            .iter()
            .find(|o| o.object_number == object)
            .cloned()
            .unwrap_or(ObjectSettings { object_number: object, ..Default::default() });
        if let Some(t) = text {
            settings.text = non_empty(t);
        }
        if let Some(t) = function_text {
            settings.function_text = non_empty(t);
        }
        if let Some(d) = dpt {
            settings.dpt = d;
        }
        dev.objects.retain(|o| o.object_number != object);
        if !settings.is_empty() {
            dev.objects.push(settings);
        }
        Ok(ia)
    })
}

// --- parameters ------------------------------------------------------------

/// The result of setting one parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterSet {
    pub param: String,
    pub value: String,
    /// The value is the default, so nothing is stored for it.
    pub is_default: bool,
}

/// Set parameters (`P-3` or `module-instance/param` → value), validated
/// against the knxprod, in order, each seeing the ones before it. Either
/// all are stored or none.
pub fn set_parameters(
    store: &Store,
    ia: &str,
    changes: &[(String, String)],
    knxprod_override: Option<&Path>,
) -> Result<(IndividualAddress, Vec<ParameterSet>, Warnings)> {
    let ia = parse_ia(ia)?;
    store.modify(|project| {
        let mut warnings = Warnings::default();
        let device = OpenDevice::open(&store.dir, project, ia, knxprod_override)?;
        let ap = &device.ap;
        let mut values = device.values();
        let mut results = Vec::new();
        let dev = instance_mut(project, ia)?;
        for (param, value) in changes {
            let key = knx_prod::eval::full_key(ap, param);
            knx_form::validate(ap, &key, value).with_context(|| format!("{param} = {value:?}"))?;
            if !knx_form::is_editable(ap, &key) {
                bail!("{param} is not user-editable (Access=None/ReadOnly in the knxprod)");
            }
            values.insert(key.clone(), value.to_string());
            let ev = knx_prod::Evaluation::new(ap, &values);
            if ev.is_forced(&key) {
                bail!("{param} is set by the application (Assign/calculation); it cannot be changed");
            }
            if !ev.is_param_active(&key) {
                warnings.push(format!("{param} is not visible with the current parameters"));
            }
            let is_default = ev.default_of(&key) == Some(value.as_str());
            dev.parameters.retain(|p| knx_prod::eval::full_key(ap, &p.id) != key);
            if !is_default {
                dev.parameters.push(ParameterValue {
                    id: knx_prod::eval::short_key(ap, &key),
                    value: serde_yaml::Value::String(value.to_string()),
                });
            }
            results.push(ParameterSet { param: param.clone(), value: value.clone(), is_default });
        }
        Ok((ia, results, warnings))
    })
}

/// Replace all parameter values of a device (the TUI editor's result,
/// keyed by full parameter key). Only values that differ from what the
/// application would use without them are stored. Use a store from
/// [`store_for_device`] so a change made while the editor ran is not
/// overwritten.
pub fn replace_parameters(
    store: &Store,
    ia: IndividualAddress,
    values: HashMap<String, String>,
    knxprod_override: Option<&Path>,
) -> Result<()> {
    store.modify(|project| {
        let device = OpenDevice::open(&store.dir, project, ia, knxprod_override)?;
        let ap = &device.ap;
        let ev = knx_prod::Evaluation::new(ap, &values);
        let mut params: Vec<ParameterValue> = values
            .iter()
            .filter(|(id, value)| {
                !ev.unknown_keys.contains(*id) && !ev.is_forced(id) && ev.default_of(id) != Some(value.as_str())
            })
            .map(|(id, value)| ParameterValue {
                id: knx_prod::eval::short_key(ap, id),
                value: serde_yaml::Value::String(value.clone()),
            })
            .collect();
        params.sort_by(|a, b| a.id.cmp(&b.id));
        instance_mut(project, ia)?.parameters = params;
        Ok(())
    })
}

/// Store what was read from a device as its configuration.
pub fn replace_device(store: &Store, from_device: DeviceInstance) -> Result<()> {
    store.modify(|project| {
        let ia = from_device.ia;
        *instance_mut(project, ia)? = from_device;
        Ok(())
    })
}

/// A store that must still find the device file of `ia` at the revision
/// `snapshot` read: for changes after a long step (an editor session, a
/// read-back over the bus) that started from that snapshot.
pub fn store_for_device(dir: &Path, snapshot: &knx_store::Snapshot, ia: IndividualAddress) -> Store {
    let file = knx_store::device_file(ia);
    let rev = snapshot.revs.get(&file).cloned().unwrap_or_default();
    Store::new(dir).expecting(knx_store::Revs::from([(file, rev)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use knx_core::{Space, UnassignedDevice};

    #[test]
    fn assign_and_remove_keep_the_locations_right() {
        let dir = std::env::temp_dir().join(format!("knx-ops-assign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Project::default();
        p.unassigned.push(UnassignedDevice {
            id: "DI-46".into(),
            line: None,
            name: "Power supply".into(),
            hardware: "M-0162_H-KNX.2D40E.2D1280-1_HP".into(),
            knxprod: None,
            product: None,
            description: None,
            comment: None,
            serial_number: Some("0162:00000001".into()),
        });
        p.locations.push(Space {
            kind: "DistributionBoard".into(),
            name: "Hauptverteiler".into(),
            number: None,
            usage: None,
            description: None,
            devices: vec!["DI-46".parse().unwrap()],
            spaces: vec![],
        });
        knx_store::init(&dir, &p).unwrap();
        let store = Store::new(&dir);

        assert!(assign_address(&store, "DI-47", "1.1.5").is_err());
        let ia = assign_address(&store, "DI-46", "1.1.5").unwrap();
        let p = store.read().unwrap().project;
        assert!(p.unassigned.is_empty());
        let d = p.device_ref(ia).unwrap();
        assert_eq!((d.name.as_str(), d.serial_number.as_deref()), ("Power supply", Some("0162:00000001")));
        // No application: nothing to configure, so no devices/<ia>.yaml.
        assert!(p.devices.is_empty());
        assert_eq!(p.locations[0].devices, vec![DeviceKey::Ia(ia)]);
        assert!(!dir.join("unassigned.yaml").exists());

        // A new address keeps the device and its place.
        let ia = assign_address(&store, "1.1.5", "1.2.7").unwrap();
        let p = store.read().unwrap().project;
        assert!(p.device_ref("1.1.5".parse().unwrap()).is_none());
        assert_eq!(p.device_ref(ia).unwrap().serial_number.as_deref(), Some("0162:00000001"));
        assert_eq!(p.locations[0].devices, vec![DeviceKey::Ia(ia)]);

        remove_device(&store, "1.2.7").unwrap();
        assert!(store.read().unwrap().project.locations[0].devices.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
