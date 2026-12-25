//! ETS `.knxproj` import and export.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::device::OpenDevice;
use crate::products;
use crate::project::Store;

/// What an import brought in.
pub struct Imported {
    pub name: String,
    pub devices: usize,
    /// Devices kept without parameters: without an address, or hardware
    /// without an application program.
    pub bare_devices: usize,
    pub groups: usize,
    pub links: usize,
    /// Group objects and module arguments compared with what ETS shows.
    pub compared_objects: usize,
    pub compared_arguments: usize,
    /// Devices whose visibility or arguments differ from ETS.
    pub differing: usize,
    /// Devices without a download image (see the warnings).
    pub unbuilt: usize,
    /// Devices whose state ETS's flags gave (`state/`).
    pub loaded_from_ets: usize,
    pub warnings: Vec<String>,
}

fn is_empty(p: &knx_core::Project) -> bool {
    p.topology.is_empty() && p.groups.is_empty() && p.devices.is_empty() && p.unassigned.is_empty()
}

/// The catalog name of `product` (or else of `h2p`) in a knxprod.
fn catalog_name(kp: &knx_prod::KnxProd, h2p: &str, product: &str) -> String {
    let by_product = kp.products.iter().find(|p| !product.is_empty() && p.product_ref_id.as_deref() == Some(product));
    by_product
        .or_else(|| kp.products.iter().find(|p| p.hardware2program_ref_id.as_deref() == Some(h2p)))
        .map(|p| p.name.clone())
        .unwrap_or_default()
}

/// Import an ETS project into `store`, replacing its contents (only with
/// `force` when it is not empty). Product data the store does not have is
/// unpacked from the file into `vendor/`; `unpacked` gets each file
/// written.
///
/// With `ets_flags`, `state/` becomes what ETS says it loaded into the
/// devices; without, the states of devices that are still there, with the
/// same serial number if the project has one, are kept.
pub fn import(
    store: &Store,
    file: &Path,
    force: bool,
    ets_flags: bool,
    unpacked: &mut dyn FnMut(&Path),
) -> Result<Imported> {
    let dir = &store.dir;
    let not_empty = || anyhow::anyhow!("{} is not empty; use --force to replace its contents with the import", dir.display());
    if !force && !is_empty(&store.read()?.project) {
        return Err(not_empty());
    }

    let proj = knx_proj::ProjectFile::open(file)?;

    // Unpack what the product store does not have before converting, so the
    // recorded paths and later commands find the same files. Only the missing
    // applications are unpacked, and an earlier import's file is never
    // replaced: devices may have recorded it.
    let vendor = products::vendor_dir(dir);
    let mut missing: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    for h2p in proj.hardware_refs() {
        if products::find(&h2p, Some(dir))?.is_none() {
            let manufacturer = h2p.split('_').next().unwrap_or_default().to_string();
            missing.entry(manufacturer).or_default().insert(h2p);
        }
    }
    // Hardware without an application needs only the catalog and hardware
    // of its manufacturer.
    for h2p in proj.bare_hardware_refs() {
        if products::find_hardware(&h2p, Some(dir))?.is_none() {
            let manufacturer = h2p.split('_').next().unwrap_or_default().to_string();
            missing.entry(manufacturer).or_default();
        }
    }
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    for (manufacturer, h2ps) in &missing {
        std::fs::create_dir_all(&vendor)?;
        let dest = (1..)
            .map(|n| match n {
                1 => vendor.join(format!("{stem}-{manufacturer}.knxprod")),
                n => vendor.join(format!("{stem}-{manufacturer}-{n}.knxprod")),
            })
            .find(|p| !p.exists())
            .expect("a free file name");
        proj.extract_product(manufacturer, h2ps, &dest).with_context(|| {
            format!("no knxprod in the store provides {}", h2ps.iter().cloned().collect::<Vec<_>>().join(", "))
        })?;
        unpacked(&dest);
    }

    let imported = proj.convert(
        |h2p| {
        let path = products::resolve(h2p, Some(dir), None, None)?;
        let kp = products::open(&path)?;
        let name = kp
            .products
            .iter()
            .find(|p| p.hardware2program_ref_id.as_deref() == Some(h2p))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let application = kp.application_program(h2p).with_context(|| format!("resolving {h2p}"))?;
        let table_format = kp.table_format(&application).map_err(|e| format!("{e:#}"));
        Ok(knx_proj::ResolvedProduct {
            application,
            table_format,
            name,
            knxprod: Some(products::record_path(dir, &path)),
        })
        },
        |h2p, product| {
            let Some(path) = products::find_hardware(h2p, Some(dir))? else {
                return Ok(knx_proj::ResolvedHardware::default());
            };
            let kp = products::open(&path)?;
            Ok(knx_proj::ResolvedHardware {
                name: catalog_name(&kp, h2p, product),
                knxprod: Some(products::record_path(dir, &path)),
            })
        },
    )?;

    store.modify(|project| {
        if !force && !is_empty(project) {
            return Err(not_empty());
        }
        *project = imported.project.clone();
        Ok(())
    })?;

    let p = &imported.project;
    let mut loaded_from_ets = 0;
    if ets_flags {
        let mut states = Vec::new();
        for e in &imported.loaded {
            let Ok(prepared) = crate::download::prepare(dir, p, e.ia, None, false) else { continue };
            if let Some(s) = crate::state::from_ets(e, &crate::state::fingerprint(&prepared)) {
                states.push(s);
            }
        }
        loaded_from_ets = states.len();
        knx_store::state::replace_all(dir, &states)?;
    } else {
        let old = knx_store::state::read_all(dir)?;
        knx_store::state::retain(dir, |ia| {
            let Some(d) = p.device_ref(ia) else { return false };
            let recorded = old.get(&ia).and_then(|s| s.serial_number.as_deref());
            match (recorded, d.serial_number.as_deref()) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            }
        })?;
    }

    Ok(Imported {
        name: p.meta.name.clone(),
        devices: p.devices.len(),
        bare_devices: p.unassigned.len()
            + p.topology.iter().flat_map(|a| &a.lines).flat_map(|l| &l.devices).count()
            - p.devices.len(),
        groups: p.groups.len(),
        links: p.devices.iter().map(|d| d.links.len()).sum(),
        compared_objects: imported.checks.iter().map(|c| c.compared_objects).sum(),
        compared_arguments: imported.checks.iter().map(|c| c.compared_arguments).sum(),
        differing: imported
            .checks
            .iter()
            .filter(|c| !c.visibility_mismatches.is_empty() || !c.argument_mismatches.is_empty())
            .count(),
        unbuilt: imported.checks.iter().filter(|c| c.image_error.is_some()).count(),
        loaded_from_ets,
        warnings: imported.warnings.clone(),
    })
}

/// The default key for signing exports:
/// `$XDG_CONFIG_HOME/knxcfg/ets-signing-key.pem` (or under `~/.config`).
pub fn default_signing_key() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|c| c.join("knxcfg/ets-signing-key.pem"))
}

/// Export the project to an ETS `.knxproj` file. Returns the project name
/// and the warnings.
pub fn export(
    store: &Store,
    file: &Path,
    signer: Option<&dyn knx_proj::export::DirectorySigner>,
) -> Result<(String, Vec<String>)> {
    let snapshot = store.read()?;
    let project = &snapshot.project;
    let mut opened = Vec::new();
    let mut hardware = Vec::new();
    let mut bare = |key: knx_core::DeviceKey, h2p: &str, product: Option<&str>, recorded: Option<&str>| -> Result<()> {
        let path = products::resolve_hardware(h2p, Some(&store.dir), recorded.map(Path::new))
            .with_context(|| format!("device {key}"))?;
        let kp = products::open(&path)?;
        let product_ref = match product {
            Some(p) => p.to_string(),
            None => kp
                .products
                .iter()
                .find(|p| p.hardware2program_ref_id.as_deref() == Some(h2p))
                .and_then(|p| p.product_ref_id.clone())
                .unwrap_or_default(),
        };
        hardware.push(knx_proj::export::ExportHardware {
            key,
            product_name: catalog_name(&kp, h2p, &product_ref),
            product: product_ref,
            knxprod: path,
        });
        Ok(())
    };
    for d in project.topology.iter().flat_map(|a| &a.lines).flat_map(|l| &l.devices) {
        if knx_core::has_application(&d.hardware) {
            opened.push(OpenDevice::open(&store.dir, project, d.ia, None)?);
        } else {
            bare(d.ia.into(), &d.hardware, d.product.as_deref(), d.knxprod.as_deref())?;
        }
    }
    for u in &project.unassigned {
        bare(knx_core::DeviceKey::Id(u.id.clone()), &u.hardware, u.product.as_deref(), u.knxprod.as_deref())?;
    }
    let devices: Vec<knx_proj::export::ExportDevice> = opened
        .iter()
        .map(|o| {
            let catalog = o
                .knxprod
                .products
                .iter()
                .find(|p| p.hardware2program_ref_id.as_deref() == Some(o.device_ref.hardware.as_str()));
            knx_proj::export::ExportDevice {
                ia: o.device_ref.ia,
                ap: &o.ap,
                knxprod: o.knxprod.path().to_path_buf(),
                product: o
                    .device_ref
                    .product
                    .clone()
                    .or_else(|| catalog.and_then(|p| p.product_ref_id.clone()))
                    .unwrap_or_default(),
                product_name: catalog.map(|p| p.name.clone()).unwrap_or_default(),
            }
        })
        .collect();
    let warnings = knx_proj::export::export(project, &devices, &hardware, signer, file)?;
    Ok((project.meta.name.clone(), warnings))
}
