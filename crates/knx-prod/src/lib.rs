//! knxprod (manufacturer product database) reader.
//!
//! A knxprod file is a ZIP archive with the layout
//! (namespace `http://knx.org/xml/project/20`):
//!
//! ```text
//! knx_master.xml                 # MasterData: datapoint types, languages, …
//! M-XXXX/Catalog.xml             # catalog sections + catalog items
//! M-XXXX/Hardware.xml            # hardware definitions
//! M-XXXX/M-XXXX_A-XXXX-XX-XXXX.xml  # one file per application program
//! ```
//!
//! See `docs/knxprod-format.md` for the observed structure.

mod app;
mod calc;
mod catalog;
pub mod device_image;
mod dynamic;
pub mod eval;
pub mod hardware;
mod master;
pub mod memory;
pub mod tables;

use anyhow::{anyhow, Context, Result};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub use app::{
    Allocator, Allocators, AppOptions, ApplicationProgram, Argument, Arguments,
    CalculationParameters, Code, ComObject, ComObjectRef, ComObjectRefs, ComObjects,
    ComObjectTable, Enumeration, Language, Languages, LdCtrlAbsSegment, LdCtrlCompareProp,
    LdCtrlDelay, LdCtrlLoad, LdCtrlLoadCompleted, LdCtrlLoadImageProp, LdCtrlMapError, LdCtrlMerge,
    LdCtrlRelSegment, LdCtrlTaskSegment, LdCtrlUnload, LdCtrlWriteProp, LdCtrlWriteRelMem,
    LoadChoose, LoadProcedure, LoadProcedures, LoadStep, LoadWhen, Memory, ModuleDef, ModuleDefs, ParamNode, Parameter,
    ParameterCalculation, ParameterCalculations, ParameterRef, ParameterRefs, ParameterType,
    ParameterTypes, Parameters, PropertyLocation, Segment, Static, Table, Translation,
    TranslationElement, TranslationUnit, TypeColor, TypeFloat, TypeNumber, TypeRestriction,
    TypeText, TypeTime, Union,
};
pub use device_image::{
    build_coupler_image, build_device_image, download_plan, read_back_device,
    DeviceConfiguration, DeviceImage, DownloadKind, DownloadStep, Object, TableImage,
    TablePlacement,
};
pub use eval::Evaluation;
pub use master::{DatapointSubtype, DatapointType, MasterData, MaskProcedure, MaskVersion};
pub use memory::{
    build_parameter_image, build_parameter_image_eval, check_template, validate_value,
    MemoryImage, Placement, SegmentImage,
};
pub use dynamic::{
    Arg, Assign, Channel, ChannelIndependentBlock, Choose, ComObjectRefRef, Dynamic,
    ModuleInstance, NumericArg, ParameterBlock, ParameterRefRef, ParameterSeparator, TextArg,
    UiNode, When,
};

/// A single catalog item (a concrete product you can put in a project).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Product {
    pub id: String,
    pub name: String,
    pub number: String,
    pub visible_description: Option<String>,
    pub product_ref_id: Option<String>,
    pub hardware2program_ref_id: Option<String>,
}

/// A parsed knxprod catalog.
#[derive(Debug, Clone)]
pub struct KnxProd {
    pub manufacturer_id: String,
    pub products: Vec<Product>,
    /// `Hardware2Program` id → application program id, for the applications
    /// the archive holds (ETS trims a project's product data, so its
    /// `Catalog.xml` and `Hardware.xml` can name applications it left out).
    applications: BTreeMap<String, String>,
    path: PathBuf,
}

/// A file in a knxprod archive, as the ZIP directory describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub crc32: u32,
}

impl KnxProd {
    /// The file this was read from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open a knxprod file and parse its catalog.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file =
            std::fs::File::open(&path).with_context(|| format!("opening {}", path.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("reading knxprod ZIP")?;

        let catalog_name = find_entry(&archive, "Catalog.xml")
            .ok_or_else(|| anyhow!("no Catalog.xml found in knxprod"))?;
        let catalog_xml = read_entry(&mut archive, &catalog_name)?;

        let (manufacturer_id, products) = catalog::parse_catalog(&catalog_xml)?;
        let hardware_name = format!("{manufacturer_id}/Hardware.xml");
        let mut applications = match archive.index_for_name(&hardware_name) {
            Some(_) => hardware::applications(&read_entry_str(&mut archive, &hardware_name)?)?,
            None => BTreeMap::new(),
        };
        applications.retain(|_, app| archive.index_for_name(&format!("{manufacturer_id}/{app}.xml")).is_some());
        Ok(Self {
            manufacturer_id,
            products,
            applications,
            path,
        })
    }

    /// The id of the application program `h2p` resolves to, if the archive
    /// holds it.
    pub fn application_id(&self, h2p: &str) -> Option<&str> {
        self.applications.get(h2p).map(String::as_str)
    }

    /// Whether the catalog lists `h2p` and the archive holds its application
    /// program.
    pub fn provides(&self, h2p: &str) -> bool {
        self.application_id(h2p).is_some()
            && self.products.iter().any(|p| p.hardware2program_ref_id.as_deref() == Some(h2p))
    }

    /// Whether the catalog lists `h2p`, with or without its application
    /// program. Hardware without an application (power supplies, chokes) has
    /// only this.
    pub fn lists(&self, h2p: &str) -> bool {
        self.products.iter().any(|p| p.hardware2program_ref_id.as_deref() == Some(h2p))
    }

    /// The `Hardware2ProgramRefId`s the knxprod provides (see [`Self::provides`]).
    pub fn provided(&self) -> std::collections::BTreeSet<&str> {
        self.products
            .iter()
            .filter_map(|p| p.hardware2program_ref_id.as_deref())
            .filter(|h2p| self.applications.contains_key(*h2p))
            .collect()
    }

    /// The files in the archive, sorted by name, without directories.
    pub fn entries(&self) -> Result<Vec<Entry>> {
        let file =
            std::fs::File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("reading knxprod ZIP")?;
        let mut out = Vec::new();
        for i in 0..archive.len() {
            let e = archive.by_index_raw(i)?;
            if !e.is_dir() {
                out.push(Entry { name: e.name().to_string(), size: e.size(), crc32: e.crc32() });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Resolve a `Hardware2ProgramRefId` (from the catalog) to the full
    /// parsed application program.
    pub fn application_program(&self, h2p_ref: &str) -> Result<ApplicationProgram> {
        let file =
            std::fs::File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("reading knxprod ZIP")?;

        let hardware_name = format!("{}/Hardware.xml", self.manufacturer_id);
        let hardware_xml = read_entry_str(&mut archive, &hardware_name)?;
        let app_ref = hardware::resolve_application_program(&hardware_xml, h2p_ref)?;

        let app_name = format!("{}/{app_ref}.xml", self.manufacturer_id);
        let app_xml = read_entry_str(&mut archive, &app_name)?;
        app::parse_application_program(&app_xml)
    }

    /// The format of an application's tables (see [`tables::TableFormat::of`]).
    pub fn table_format(&self, ap: &ApplicationProgram) -> Result<tables::TableFormat> {
        tables::TableFormat::of_application(ap, &self.master_data()?)
    }

    /// Parse the archive's `knx_master.xml` (mask versions with their load
    /// procedures, datapoint types).
    pub fn master_data(&self) -> Result<MasterData> {
        let file =
            std::fs::File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("reading knxprod ZIP")?;
        let name = find_entry(&archive, "knx_master.xml")
            .ok_or_else(|| anyhow!("no knx_master.xml found in knxprod"))?;
        let xml = read_entry_str(&mut archive, &name)?;
        master::parse_master(&xml)
    }
}

fn find_entry(archive: &zip::ZipArchive<std::fs::File>, suffix: &str) -> Option<String> {
    archive
        .file_names()
        .find(|name| name.ends_with(suffix))
        .map(str::to_owned)
}

fn read_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("reading ZIP entry {name}"))?;
    let mut buf = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_entry_str(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<String> {
    String::from_utf8(read_entry(archive, name)?)
        .with_context(|| format!("entry {name} is not UTF-8"))
}
