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
    pub groups: usize,
    pub links: usize,
    /// Group objects and module arguments compared with what ETS shows.
    pub compared_objects: usize,
    pub compared_arguments: usize,
    /// Devices whose visibility or arguments differ from ETS.
    pub differing: usize,
    /// Devices without a download image (see the warnings).
    pub unbuilt: usize,
    pub warnings: Vec<String>,
}

fn is_empty(p: &knx_core::Project) -> bool {
    p.topology.is_empty() && p.groups.is_empty() && p.devices.is_empty()
}

/// Import an ETS project into `store`, replacing its contents (only with
/// `force` when it is not empty). Product data the store does not have is
/// unpacked from the file into `vendor/`; `unpacked` gets each file
/// written.
pub fn import(store: &Store, file: &Path, force: bool, unpacked: &mut dyn FnMut(&Path)) -> Result<Imported> {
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

    let imported = proj.convert(|h2p| {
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
    })?;

    store.modify(|project| {
        if !force && !is_empty(project) {
            return Err(not_empty());
        }
        *project = imported.project.clone();
        Ok(())
    })?;

    let p = &imported.project;
    Ok(Imported {
        name: p.meta.name.clone(),
        devices: p.devices.len(),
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
    for d in project.topology.iter().flat_map(|a| &a.lines).flat_map(|l| &l.devices) {
        opened.push(OpenDevice::open(&store.dir, project, d.ia, None)?);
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
    let warnings = knx_proj::export::export(project, &devices, signer, file)?;
    Ok((project.meta.name.clone(), warnings))
}
