//! A project device together with its product data, and the small parsers
//! the operations share.

use anyhow::{anyhow, bail, Context, Result};
use knx_core::{DeviceInstance, DeviceRef, IndividualAddress, Project};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::products;

/// A project device with its resolved product data.
pub struct OpenDevice {
    pub device_ref: DeviceRef,
    pub instance: DeviceInstance,
    pub knxprod: Arc<knx_prod::KnxProd>,
    pub ap: Arc<knx_prod::ApplicationProgram>,
}

impl OpenDevice {
    /// Open device `ia` of `project`. `knxprod_override` is `--knxprod`.
    pub fn open(dir: &Path, project: &Project, ia: IndividualAddress, knxprod_override: Option<&Path>) -> Result<Self> {
        let device_ref = project
            .topology
            .iter()
            .flat_map(|a| a.lines.iter())
            .flat_map(|l| l.devices.iter())
            .find(|d| d.ia == ia)
            .ok_or_else(|| anyhow!("device {ia} not found in topology"))?
            .clone();
        if !knx_core::has_application(&device_ref.hardware) {
            bail!(
                "device {ia} ({}) has no application program: there is nothing to configure or download",
                device_ref.name
            );
        }
        let instance = project
            .devices
            .iter()
            .find(|d| d.ia == ia)
            .cloned()
            .unwrap_or(DeviceInstance { ia, parameters: vec![], links: vec![], objects: vec![] });
        let path = products::resolve(
            &device_ref.hardware,
            Some(dir),
            device_ref.knxprod.as_deref().map(Path::new),
            knxprod_override,
        )?;
        let knxprod = products::open(&path)?;
        let ap = products::application(&path, &device_ref.hardware)?;
        Ok(OpenDevice { device_ref, instance, knxprod, ap })
    }

    /// The device's stored parameter values, keyed by full parameter key.
    pub fn values(&self) -> HashMap<String, String> {
        self.instance
            .parameters
            .iter()
            .map(|p| (knx_prod::eval::full_key(&self.ap, &p.id), yaml_to_string(&p.value)))
            .collect()
    }

    pub fn overrides(&self) -> Vec<knx_prod::tables::ObjectOverride> {
        knx_proj::object_overrides(&self.instance.objects)
    }

    pub fn links(&self) -> Vec<knx_prod::tables::Link> {
        self.instance
            .links
            .iter()
            .map(|l| knx_prod::tables::Link { asap: l.object_number, ga: l.ga.to_u16(), send: l.send })
            .collect()
    }

    /// The mask version the application needs (`MV-07B0` → `0x07B0`).
    pub fn mask(&self) -> Result<u16> {
        mask_version(&self.ap)
    }

    /// The product's catalog name, if the knxprod lists the hardware.
    pub fn product_name(&self) -> Option<String> {
        self.knxprod
            .products
            .iter()
            .find(|p| p.hardware2program_ref_id.as_deref() == Some(self.device_ref.hardware.as_str()))
            .map(|p| p.name.clone())
    }
}

pub fn mask_version(ap: &knx_prod::ApplicationProgram) -> Result<u16> {
    ap.mask_version
        .strip_prefix("MV-")
        .and_then(|m| u16::from_str_radix(m, 16).ok())
        .with_context(|| format!("bad mask version {:?}", ap.mask_version))
}

pub fn yaml_to_string(v: &serde_yaml::Value) -> String {
    match v {
        serde_yaml::Value::String(s) => s.clone(),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::Bool(b) => {
            if *b {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        _ => String::new(),
    }
}

pub fn parse_ia(s: &str) -> Result<IndividualAddress> {
    s.parse().with_context(|| format!("invalid IA {s}"))
}

pub fn parse_ga(s: &str) -> Result<knx_core::GroupAddress> {
    s.parse().with_context(|| format!("invalid GA {s}"))
}

/// Normalize a DPT as a person writes it: `DPT-9`, `DPST-9-1`, `9`,
/// `9.001` → `DPT-9` / `DPST-9-1`.
pub fn normalize_dpt(s: &str) -> Result<String> {
    let s = s.trim();
    let bad = || anyhow!("invalid DPT {s:?} (expected e.g. DPST-1-1, DPT-9 or 9.001)");
    let (main, sub) = if let Some(r) = s.strip_prefix("DPST-") {
        let (m, x) = r.split_once('-').ok_or_else(bad)?;
        (m, Some(x))
    } else if let Some(r) = s.strip_prefix("DPT-") {
        (r, None)
    } else if let Some((m, x)) = s.split_once('.') {
        (m, Some(x))
    } else {
        (s, None)
    };
    let main: u32 = main.parse().map_err(|_| bad())?;
    match sub {
        None => Ok(format!("DPT-{main}")),
        Some(x) => Ok(format!("DPST-{main}-{}", x.parse::<u32>().map_err(|_| bad())?)),
    }
}

pub fn dpt_main(s: &str) -> Option<u32> {
    normalize_dpt(s).ok()?.split('-').nth(1).and_then(|m| m.parse().ok())
}

/// `0-5, 7, 9-12`
pub fn number_ranges(numbers: impl Iterator<Item = u16>) -> String {
    let mut v: Vec<u16> = numbers.collect();
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        while i + 1 < v.len() && v[i + 1] == v[i] + 1 {
            i += 1;
        }
        out.push(if v[i] == start { start.to_string() } else { format!("{start}-{}", v[i]) });
        i += 1;
    }
    out.join(", ")
}

/// The device entry of `project` for `ia`, for changing it.
pub fn instance_mut(project: &mut Project, ia: IndividualAddress) -> Result<&mut DeviceInstance> {
    project.devices.iter_mut().find(|d| d.ia == ia).ok_or_else(|| anyhow!("device {ia} not found"))
}

/// Refuse a reserved device address.
pub fn check_device_address(ia: IndividualAddress) -> Result<()> {
    if let Some(reason) = ia.reserved_reason() {
        bail!("{ia} cannot be used for a device: {reason}");
    }
    Ok(())
}
