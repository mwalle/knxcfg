//! Reading a device's configuration over the bus (`knxcfg read`, M5): the
//! memory a download wrote, decoded by `knx_prod::device_image::decode_device`.
//!
//! - The application program must be loaded and be the project's
//!   (`PID_PROGRAM_VERSION` of the application object, `03_05_01 §4.2.6`).
//! - Absolute segments (System 7, couplers) are read at their knxprod
//!   address, relative segments (System B) at the address in
//!   `PID_TABLE_REFERENCE` of their load state machine.
//! - System B tables are read from the objects of types 1, 2 and 9: the
//!   count first, then the entries. A coupler's filter table is not read: the
//!   project's links decide it.

use anyhow::{bail, Context, Result};
use knx_prod::device_image::{DeviceImage, DeviceMemory};
use knx_prod::tables::TableFormat;
use knx_prod::Object;
use knx_transport::apdu::apci;
use knx_transport::mgmt::{self, Connection};
use knx_transport::Transport;

use crate::download::{hex, object_index, property_read, LOADED, PID_TABLE_REFERENCE};
use knx_core::{DeviceInstance, GroupAddress, GroupObjectLink, IndividualAddress, ObjectSettings, ParameterValue, Priority, Project};

/// `PID_PROGRAM_VERSION` (`03_05_01 §4.2.6`): manufacturer, application
/// number and version.
const PID_PROGRAM_VERSION: u8 = 13;
const OBJECT_ADDRESS_TABLE: u16 = 1;
const OBJECT_ASSOCIATION_TABLE: u16 = 2;
const OBJECT_APPLICATION: u16 = 3;
const OBJECT_GROUP_OBJECT_TABLE: u16 = 9;

/// Read what `template` (the image for the device's product) says is in
/// the device's memory. `app_id` is the application the project expects;
/// `written` are the addresses of the absolute segments the download plan
/// writes in full. Of the other absolute segments only those holding a
/// table are read; the rest are only allocated (RAM).
#[allow(clippy::too_many_arguments)]
pub fn read_memory(
    t: &mut dyn Transport,
    dst: u16,
    mask: u16,
    format: TableFormat,
    app_id: &[u8; 5],
    template: &DeviceImage,
    written: &[u32],
    log: &mut dyn FnMut(&str),
) -> Result<DeviceMemory> {
    let mut c = Connection::open(t, dst)?;
    let found = mgmt::device_descriptor_read(&mut c).context("reading the device descriptor")?;
    if found != mask {
        bail!("the device has mask {found:04X}h, the project's application needs {mask:04X}h");
    }

    if format != TableFormat::Coupler {
        let app = object_index(&mut c, &Object::Type(OBJECT_APPLICATION))?;
        let state = property_read(&mut c, app, apci::PID_LOAD_STATE_CONTROL)?;
        if state.first() != Some(&LOADED) {
            bail!("the application program is not loaded (load state {})", hex(&state));
        }
        let version = property_read(&mut c, app, PID_PROGRAM_VERSION)?;
        if version != app_id {
            bail!(
                "the device runs application {}, the project has {}",
                hex(&version),
                hex(app_id)
            );
        }
    }

    let mut memory = DeviceMemory::default();
    let tables = [&template.address_table, &template.association_table, &template.group_object_table];
    for seg in &template.segments {
        if seg.memory_type == "RAM" {
            continue;
        }
        let (address, full) = if !seg.address.is_empty() {
            let a = seg.address.trim().parse::<u16>().with_context(|| format!("segment {} address {:?}", seg.id, seg.address))?;
            (a, written.contains(&(a as u32)))
        } else if let Some(lsm) = seg.load_state_machine {
            (table_address(&mut c, lsm)?, true)
        } else {
            continue;
        };
        let has_table = tables.iter().any(|t| t.placement.as_ref().is_some_and(|p| p.segment_id == seg.id));
        if !full && !has_table {
            continue;
        }
        log(&format!("segment {} at {address:04X}h, {} octets{}", seg.id, seg.size, if full { "" } else { " (tables)" }));
        let mut read = seg.clone();
        read.data = mgmt::memory_read(&mut c, address, seg.size)?;
        if full {
            memory.segments.push(read);
        } else {
            memory.table_segments.push(read);
        }
    }

    if format == TableFormat::SystemB {
        // [count:2] then entries of 2 (addresses, objects) or 4 octets
        // (associations, [TSAP:2][ASAP:2] as knxcfg and ETS write them).
        for (kind, width, out) in [
            (OBJECT_ADDRESS_TABLE, 2, &mut memory.address_table),
            (OBJECT_ASSOCIATION_TABLE, 4, &mut memory.association_table),
            (OBJECT_GROUP_OBJECT_TABLE, 2, &mut memory.group_object_table),
        ] {
            let idx = object_index(&mut c, &Object::Type(kind))?;
            let address = table_address(&mut c, idx)?;
            let head = mgmt::memory_read(&mut c, address, 2)?;
            let count = u16::from_be_bytes([head[0], head[1]]) as usize;
            log(&format!("object {idx} (type {kind}) table at {address:04X}h, {count} entries"));
            let entries = mgmt::memory_read(&mut c, address.wrapping_add(2), count * width)?;
            out.extend_from_slice(&head);
            out.extend_from_slice(&entries);
        }
    }
    c.close()?;
    Ok(memory)
}

/// The memory address of an object's table or segment.
fn table_address(c: &mut Connection, obj: u8) -> Result<u16> {
    let v = property_read(c, obj, PID_TABLE_REFERENCE)?;
    let a = v.iter().fold(0u32, |a, b| a << 8 | *b as u32);
    u16::try_from(a).with_context(|| format!("object {obj}: table reference {a:#x} above 64 KiB"))
}

/// A device's configuration as read over the bus, next to the project's.
pub struct ReadBack {
    pub ia: IndividualAddress,
    pub warnings: Vec<String>,
    /// Parameters the device has no memory for; taken from the project.
    pub without_memory: Vec<String>,
    /// The device's configuration in the project.
    pub project: DeviceInstance,
    /// What was read, in the project's form (object texts and datapoint
    /// types are not in the device and come from the project).
    pub device: DeviceInstance,
}

impl ReadBack {
    pub fn matches(&self) -> bool {
        self.project == self.device
    }

    /// Lines only in the project's YAML with `-`, only in the device's with
    /// `+`.
    pub fn diff(&self) -> Vec<String> {
        let yaml = |d: &DeviceInstance| serde_yaml::to_string(d).unwrap_or_default();
        let (old, new) = (yaml(&self.project), yaml(&self.device));
        let old_lines: Vec<&str> = old.lines().collect();
        let new_lines: Vec<&str> = new.lines().collect();
        let mut out = Vec::new();
        for l in &old_lines {
            if !new_lines.contains(l) {
                out.push(format!("- {l}"));
            }
        }
        for l in &new_lines {
            if !old_lines.contains(l) {
                out.push(format!("+ {l}"));
            }
        }
        out
    }
}

/// Read device `ia`'s configuration and put it next to the project's.
/// `connect` opens the bus once the product data is ready; the connection
/// is closed when the memory is read. `log` gets a line per segment and
/// table read.
pub fn read_device(
    connect: &mut dyn FnMut() -> Result<Box<dyn Transport>>,
    dir: &std::path::Path,
    project: &Project,
    ia: IndividualAddress,
    knxprod_override: Option<&std::path::Path>,
    log: &mut dyn FnMut(&str),
) -> Result<ReadBack> {
    let device = crate::device::OpenDevice::open(dir, project, ia, knxprod_override)?;
    let ap = &device.ap;
    let format = device.knxprod.table_format(ap)?;
    let defaults = std::collections::HashMap::new();
    let ev = knx_prod::Evaluation::new(ap, &defaults);
    let template = if format == TableFormat::Coupler {
        knx_prod::build_coupler_image(&ev, &Default::default())?
    } else {
        knx_prod::device_image::build_device_image_eval(&ev, format, &[])?
    };
    let mask = device.mask()?;
    let app_id = knx_prod::device_image::application_id(ap)?;

    // The absolute segments the download writes in full.
    let master = if ap.load_procedure_style == "MergedProcedure" { Some(device.knxprod.master_data()?) } else { None };
    let plan = knx_prod::download_plan(&ev, &template, master.as_ref(), knx_prod::DownloadKind::Full)?;
    let written: Vec<u32> = plan
        .iter()
        .filter_map(|s| match s {
            knx_prod::DownloadStep::AbsSegment { address, data, .. } if !data.is_empty() => Some(*address),
            _ => None,
        })
        .collect();

    let mut t = connect()?;
    let memory = read_memory(&mut *t, ia.to_u16(), mask, format, &app_id, &template, &written, log)?;
    drop(t);
    let read = knx_prod::device_image::decode_device(ap, format, &memory, &device.values())?;

    let short = |k: &str| knx_prod::eval::short_key(ap, k);
    let parameters: Vec<ParameterValue> = read
        .parameters
        .iter()
        .map(|(k, v)| ParameterValue { id: short(k), value: serde_yaml::Value::String(v.clone()) })
        .collect();
    let links: Vec<GroupObjectLink> = read
        .links
        .iter()
        .map(|l| GroupObjectLink { object_number: l.asap, ga: GroupAddress::from_u16(l.ga), send: l.send })
        .collect();
    let objects: Vec<ObjectSettings> = read
        .overrides
        .iter()
        .map(|o| ObjectSettings {
            object_number: o.asap,
            communication: o.communicate,
            read: o.read,
            write: o.write,
            transmit: o.transmit,
            update: o.update,
            read_on_init: o.read_on_init,
            priority: o.priority.and_then(|bits| {
                [Priority::Low, Priority::High, Priority::Alert]
                    .into_iter()
                    .find(|p| knx_prod::tables::priority_bits(p.ets_name()) == Some(bits))
            }),
            ..Default::default()
        })
        .collect();
    let mut from_device = DeviceInstance { ia, parameters, links, objects };
    let mut wrapped = Project { devices: vec![from_device], ..Default::default() };
    wrapped.sort();
    from_device = wrapped.devices.remove(0);

    // The object texts and datapoint types are not in the device.
    let current = device.instance.clone();
    for o in &mut from_device.objects {
        if let Some(p) = current.objects.iter().find(|p| p.object_number == o.object_number) {
            (o.text, o.function_text, o.dpt) = (p.text.clone(), p.function_text.clone(), p.dpt.clone());
        }
    }
    for p in &current.objects {
        if (p.text.is_some() || p.function_text.is_some() || p.dpt.is_some())
            && !from_device.objects.iter().any(|o| o.object_number == p.object_number)
        {
            from_device.objects.push(ObjectSettings {
                object_number: p.object_number,
                text: p.text.clone(),
                function_text: p.function_text.clone(),
                dpt: p.dpt.clone(),
                ..Default::default()
            });
        }
    }
    let mut wrapped = Project { devices: vec![from_device, current], ..Default::default() };
    wrapped.sort();
    let current = wrapped.devices.pop().unwrap();
    let from_device = wrapped.devices.pop().unwrap();

    Ok(ReadBack {
        ia,
        warnings: read.warnings.clone(),
        without_memory: read.without_memory.iter().map(|k| short(k)).collect(),
        project: current,
        device: from_device,
    })
}
