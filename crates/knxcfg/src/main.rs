//! `knxcfg` — a git-friendly KNX configuration tool (ETS replacement).

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use knx_core::IndividualAddress;
use knx_ops::project::{self, Store};
use knx_ops::{device, download, exchange, products as product_store, readback, state};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

mod bus;
mod ets_sign;
mod rpc;
mod tui;

#[derive(Parser)]
#[command(name = "knxcfg", version, about = "Git-friendly KNX configuration tool")]
struct Cli {
    /// Run as if started in <DIR> (like `git -C <DIR>`)
    #[arg(short = 'C', long = "project", global = true)]
    project: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve the project over JSON lines on stdin/stdout (docs/rpc.md)
    Rpc {
        /// Default bus interface for jobs (KNXnet/IP address or /dev/hidrawN)
        #[arg(long)]
        interface: Option<PathBuf>,
    },
    /// Create a new empty project directory
    Init { dir: PathBuf },
    /// Print the contents of the project (current dir or above)
    List,
    /// Copy knxprod files into the project's vendor/ store (or the global store)
    ImportProduct {
        /// One or more .knxprod files
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Copy into the global store instead of <project>/vendor/
        #[arg(long)]
        global: bool,
    },
    /// Print a knxprod as text for `git diff` (diff.knxprod.textconv):
    /// products, their applications and the archive's files with CRC-32
    KnxprodText { file: PathBuf },
    /// List products (whole product store, or a single knxprod file)
    Catalog {
        /// Optional knxprod file; omit to list the whole product store
        file: Option<PathBuf>,
    },
    /// Dump the parameters and group objects of an application program
    Probe {
        /// Hardware2ProgramRefId (e.g. M-0083_H-180-0_HP-00B4-32-3919)
        h2p: String,
        /// knxprod file override (auto-resolved from the product store)
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Print the dynamic parameter form (visibility resolved, defaults)
    Form {
        /// Hardware2ProgramRefId
        h2p: String,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Build the device memory image from the knxprod defaults (M5)
    Memory {
        /// Hardware2ProgramRefId
        h2p: String,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Build the group address / association / group object tables (M5)
    Tables {
        /// Hardware2ProgramRefId
        h2p: String,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Add a device from the product store to the topology
    Add {
        /// Hardware2ProgramRefId (from `knxcfg catalog`)
        h2p: String,
        /// Individual address, e.g. 1.1.1
        ia: String,
        #[arg(long)]
        name: Option<String>,
        /// knxprod file override (auto-resolved from the product store)
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Remove a device from the project
    Rm {
        /// Individual address, e.g. 1.1.5, or the id of a device without
        /// one, e.g. DI-46 (see `knxcfg list`)
        device: String,
    },
    /// Assign a device an individual address in the project: a device
    /// without one, or a new one, keeping its configuration; `prog-ia` then
    /// loads the address into the device
    Assign {
        /// Individual address, e.g. 1.1.5, or the id of a device without
        /// one, e.g. DI-46 (see `knxcfg list`)
        device: String,
        /// New individual address, e.g. 1.1.7
        ia: String,
    },
    /// Add a group address
    GroupAdd {
        /// Group address, e.g. 1/2/3
        ga: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        dpt: Option<String>,
    },
    /// Remove a group address
    GroupRm {
        ga: String,
        /// Also remove the links that use it
        #[arg(long)]
        force: bool,
    },
    /// Link a device group object to a group address
    Link {
        ia: String,
        /// Group object number
        object: u16,
        /// Group address (3-level 1/2/3, 2-level 1/515 or raw 2563)
        ga: String,
        /// Make this the address the object transmits on
        #[arg(long)]
        send: bool,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Remove a link
    Unlink {
        ia: String,
        object: u16,
        ga: String,
    },
    /// Set a group object's flag or priority (ETS: the object's properties)
    ObjectSet {
        ia: String,
        /// Group object number
        object: u16,
        /// communication, read, write, transmit, update, read-on-init or priority
        setting: String,
        /// on/off for flags, low/high/alert for the priority, or `default`
        /// for the product's value
        value: String,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Set a device parameter value (validated against the knxprod)
    DeviceSet {
        ia: String,
        /// Parameter id (`P-3`) or `module-instance/param` (`MD-2_M-2/MD-2_P-26`)
        param: String,
        value: String,
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Interactively edit a device's parameters (TUI)
    Edit {
        ia: String,
        /// knxprod file (defaults to the one recorded at `add` time)
        #[arg(long)]
        knxprod: Option<PathBuf>,
    },
    /// Export the project to an ETS .knxproj file (M3)
    Export {
        file: PathBuf,
        /// Key for the project signature ETS checks (RSA, PKCS#8 PEM); default
        /// ~/.config/knxcfg/ets-signing-key.pem if it exists
        #[arg(long, conflicts_with = "signing_dll")]
        signing_key: Option<PathBuf>,
        /// Sign with ETS's own Knx.Ets.XmlSigning.dll instead of a key (needs
        /// .NET Framework on Windows; Mono cannot run the ETS 5.6/5.7 assembly)
        #[arg(long)]
        signing_dll: Option<PathBuf>,
    },
    /// Import an ETS .knxproj file into this project (M2). Product data the
    /// store does not have yet is unpacked from the file into vendor/
    Import {
        file: PathBuf,
        /// Replace the contents of a project that is not empty
        #[arg(long)]
        force: bool,
        /// Do not take what is loaded in the devices (state/) from ETS's
        /// download flags; keep the states of devices that are still there
        #[arg(long)]
        no_ets_flags: bool,
    },
    /// Build the download for a device and, with --send, load it
    Download {
        /// Individual address, e.g. 1.1.1
        #[arg(required_unless_present = "changed")]
        ia: Option<String>,
        /// The devices `knxcfg status` lists instead of one: partial where
        /// only parameters changed, full otherwise
        #[arg(long, conflicts_with_all = ["ia", "frames", "partial", "knxprod"])]
        changed: bool,
        /// Load even into a device whose serial number is not the one the
        /// project has (another device at the address)
        #[arg(long)]
        force: bool,
        /// knxprod file (defaults to the one recorded at `add` time)
        #[arg(long)]
        knxprod: Option<PathBuf>,
        /// Also print the encoded cEMI management frames (M4/M5)
        #[arg(long)]
        frames: bool,
        /// Parameters only (partial download; MergedProcedure applications)
        #[arg(long)]
        partial: bool,
        /// Send the download to the device (otherwise a dry run)
        #[arg(long)]
        send: bool,
        /// Interface: /dev/hidrawN or a KNXnet/IP server address (default: the only KNX USB interface)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// What the devices need: compare what is loaded (state/) with what the
    /// project would load. Exit status 1 when anything is due
    Status,
    /// List the hidraw devices; KNX USB interfaces are marked
    Interfaces,
    /// Read a device's descriptor (mask version) over the bus
    DeviceInfo {
        /// Individual address, e.g. 1.1.1
        ia: String,
        /// Interface: /dev/hidrawN or a KNXnet/IP server address (default: the only KNX USB interface)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// Assign an individual address over the bus: to the device in
    /// programming mode, or with --serial to the device with that serial number
    ProgIa {
        /// New individual address, e.g. 1.1.5
        ia: String,
        /// KNX serial number of the device, e.g. 0083:12345678
        #[arg(long)]
        serial: Option<String>,
        /// Seconds to wait for a device in programming mode
        #[arg(long, default_value_t = 60)]
        wait: u64,
        /// Interface: /dev/hidrawN or a KNXnet/IP server address (default: the only KNX USB interface)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// Read a device's configuration over the bus and compare it with the
    /// project (parameters, links, object settings)
    Read {
        ia: String,
        /// Store what was read in the project
        #[arg(long)]
        save: bool,
        #[arg(long)]
        knxprod: Option<PathBuf>,
        /// Interface: /dev/hidrawN or a KNXnet/IP server address (default: the only KNX USB interface)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// Read device memory over the bus
    MemRead {
        /// Individual address, e.g. 1.1.1
        ia: String,
        /// Start address: 0x4000, 4000h or decimal
        address: String,
        /// Number of octets
        count: usize,
        /// Interface: /dev/hidrawN or a KNXnet/IP server address (default: the only KNX USB interface)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// Read a group object's value and config over the bus with Group Object
    /// Diagnostics (PID_GO_DIAGNOSTICS); no group address needed
    GoRead {
        /// Individual address, e.g. 1.1.1
        ia: String,
        /// Group object number as the device counts it (System B from 1)
        object: u16,
        /// USB interface (defaults to the only KNX one)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
    /// Read a group object's value from device RAM (System 7 only), at the
    /// address the device's knxprod gives for it
    GoMemRead {
        /// Individual address of a device in the project, e.g. 1.1.1
        ia: String,
        /// Group object number (ASAP, from 0)
        object: u16,
        /// knxprod file (defaults to the one recorded at `add` time)
        #[arg(long)]
        knxprod: Option<PathBuf>,
        /// Read the object even if it is not active with the device's
        /// parameters (e.g. objects only shown in a mode ETS never offers)
        #[arg(long)]
        force: bool,
        /// USB interface (defaults to the only KNX one)
        #[arg(short, long)]
        interface: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let Cli { project, command } = Cli::parse();
    match command {
        Cmd::Init { dir } => cmd_init(&dir),
        Cmd::Rpc { interface } => rpc::run(resolve_project(project.as_deref())?, interface),
        Cmd::List => cmd_list(&resolve_project(project.as_deref())?),
        Cmd::ImportProduct { files, global } => {
            let dest = if global {
                product_store::global_store_dir()
            } else {
                let dir = resolve_project(project.as_deref())?;
                product_store::vendor_dir(&dir)
            };
            product_store::import_files(&files, &dest, &mut |r| match r {
                product_store::Imported::Copied(p) => println!("Imported {}", p.display()),
                product_store::Imported::AlreadyProvided(f, by) => println!(
                    "Skipped {}: its applications are already provided by {}",
                    f.display(),
                    by.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
                ),
            })
        }
        Cmd::KnxprodText { file } => cmd_knxprod_text(&file),
        Cmd::Catalog { file } => {
            let project_dir = discover_project(project.as_deref());
            cmd_catalog(file.as_deref(), project_dir.as_deref())
        }
        Cmd::Probe { h2p, knxprod } => {
            let file = product_store::resolve(
                &h2p,
                discover_project(project.as_deref()).as_deref(),
                None,
                knxprod.as_deref(),
            )?;
            cmd_probe(&file, &h2p)
        }
        Cmd::Form { h2p, knxprod } => {
            let file = product_store::resolve(
                &h2p,
                discover_project(project.as_deref()).as_deref(),
                None,
                knxprod.as_deref(),
            )?;
            cmd_form(&file, &h2p)
        }
        Cmd::Memory { h2p, knxprod } => {
            let file = product_store::resolve(
                &h2p,
                discover_project(project.as_deref()).as_deref(),
                None,
                knxprod.as_deref(),
            )?;
            cmd_memory(&file, &h2p)
        }
        Cmd::Tables { h2p, knxprod } => {
            let file = product_store::resolve(
                &h2p,
                discover_project(project.as_deref()).as_deref(),
                None,
                knxprod.as_deref(),
            )?;
            cmd_tables(&file, &h2p)
        }
        Cmd::Add { h2p, ia, name, knxprod } => {
            let dir = resolve_project(project.as_deref())?;
            let file = product_store::resolve(&h2p, Some(&dir), None, knxprod.as_deref())?;
            cmd_add(&dir, &file, &h2p, &ia, name.as_deref())
        }
        Cmd::Rm { device } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_rm(&dir, &device)
        }
        Cmd::Assign { device, ia } => {
            let dir = resolve_project(project.as_deref())?;
            let store = Store::new(&dir);
            let ia = project::assign_address(&store, &device, &ia)?;
            let project = store.read()?.project;
            match project.device_ref(ia) {
                Some(d) if knx_core::has_application(&d.hardware) => {
                    println!("{device} is {ia} now; `knxcfg prog-ia {ia}` loads the address into the device")
                }
                _ => println!("{device} is {ia} now"),
            }
            Ok(())
        }
        Cmd::GroupAdd { ga, name, dpt } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_group_add(&dir, &ga, name.as_deref(), dpt.as_deref())
        }
        Cmd::GroupRm { ga, force } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_group_rm(&dir, &ga, force)
        }
        Cmd::Link { ia, object, ga, send, knxprod } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_link(&dir, &ia, object, &ga, send, knxprod.as_deref())
        }
        Cmd::Unlink { ia, object, ga } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_unlink(&dir, &ia, object, &ga)
        }
        Cmd::ObjectSet { ia, object, setting, value, knxprod } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_object_set(&dir, &ia, object, &setting, &value, knxprod.as_deref())
        }
        Cmd::DeviceSet { ia, param, value, knxprod } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_device_set(&dir, &ia, &param, &value, knxprod.as_deref())
        }
        Cmd::Edit { ia, knxprod } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_edit(&dir, &ia, knxprod.as_deref())
        }
        Cmd::Export { file, signing_key, signing_dll } => cmd_export(
            &resolve_project(project.as_deref())?,
            &file,
            signing_key.as_deref(),
            signing_dll.as_deref(),
        ),
        Cmd::Import { file, force, no_ets_flags } => {
            cmd_import(&resolve_project(project.as_deref())?, &file, force, !no_ets_flags)
        }
        Cmd::Download { ia, changed, force, knxprod, frames, partial, send, interface } => {
            let dir = resolve_project(project.as_deref())?;
            let send = send.then_some(interface.as_deref());
            match ia {
                Some(ia) if !changed => cmd_download(&dir, &ia, knxprod.as_deref(), frames, partial, send, force),
                _ => cmd_download_changed(&dir, send, force),
            }
        }
        Cmd::Status => cmd_status(&resolve_project(project.as_deref())?),
        Cmd::Read { ia, save, knxprod, interface } => {
            let dir = resolve_project(project.as_deref())?;
            cmd_read(&dir, &ia, knxprod.as_deref(), interface.as_deref(), save)
        }
        Cmd::Interfaces => bus::cmd_interfaces(),
        Cmd::DeviceInfo { ia, interface } => bus::cmd_device_info(interface.as_deref(), &ia),
        Cmd::ProgIa { ia, serial, wait, interface } => bus::cmd_prog_ia(
            resolve_project(project.as_deref()).ok().as_deref(),
            interface.as_deref(),
            &ia,
            serial.as_deref(),
            std::time::Duration::from_secs(wait),
        ),
        Cmd::MemRead { ia, address, count, interface } => {
            bus::cmd_mem_read(interface.as_deref(), &ia, &address, count)
        }
        Cmd::GoRead { ia, object, interface } => bus::cmd_go_read(interface.as_deref(), &ia, object),
        Cmd::GoMemRead { ia, object, knxprod, force, interface } => cmd_go_mem_read(
            &resolve_project(project.as_deref())?,
            &ia,
            object,
            knxprod.as_deref(),
            force,
            interface.as_deref(),
        ),
    }
}

/// Locate the project root: `--project` if given, otherwise walk up from the
/// current directory looking for `knx.yaml` (like git finds `.git`).
fn resolve_project(flag: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = flag {
        return Ok(p.to_path_buf());
    }
    let start = std::env::current_dir().context("getting current directory")?;
    for dir in start.ancestors() {
        if dir.join("knx.yaml").is_file() {
            return Ok(dir.to_path_buf());
        }
    }
    bail!(
        "not in a knxcfg project (no knx.yaml found in {} or any parent)",
        start.display()
    )
}

/// Like [`resolve_project`], but returns `None` instead of failing when there
/// is no project. Used by inspection commands, which also search the global
/// product store and therefore do not require a project.
fn discover_project(flag: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = flag {
        return Some(p.to_path_buf());
    }
    let start = std::env::current_dir().ok()?;
    start
        .ancestors()
        .find(|d| d.join("knx.yaml").is_file())
        .map(PathBuf::from)
}

fn cmd_init(dir: &PathBuf) -> Result<()> {
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        bail!("{} is not empty", dir.display());
    }
    knx_store::init(dir, &knx_core::Project::default())?;
    println!("Created empty project in {}", dir.display());
    println!("To see knxprod changes in `git diff`: git config diff.knxprod.textconv 'knxcfg knxprod-text'");
    Ok(())
}

fn cmd_knxprod_text(file: &Path) -> Result<()> {
    let kp = knx_prod::KnxProd::open(file).with_context(|| format!("reading {}", file.display()))?;
    let mut out = String::new();
    use std::fmt::Write as _;
    writeln!(out, "Manufacturer: {}", kp.manufacturer_id)?;
    writeln!(out, "Products:")?;
    for p in &kp.products {
        writeln!(out, "  {}  {}", p.number, p.name)?;
        if let Some(h2p) = &p.hardware2program_ref_id {
            let app = kp.application_id(h2p).unwrap_or("(application not included)");
            writeln!(out, "    {h2p} -> {app}")?;
        }
    }
    writeln!(out, "Files:")?;
    for e in kp.entries()? {
        writeln!(out, "  {:08x} {:>9}  {}", e.crc32, e.size, e.name)?;
    }
    print!("{out}");
    Ok(())
}

fn cmd_import(dir: &Path, file: &Path, force: bool, ets_flags: bool) -> Result<()> {
    let imported = exchange::import(&Store::new(dir), file, force, ets_flags, &mut |p| {
        println!("Unpacked product data to {}", p.display())
    })?;
    println!(
        "Imported \"{}\": {} device(s), {} group address(es), {} link(s)",
        imported.name, imported.devices, imported.groups, imported.links
    );
    if imported.bare_devices > 0 {
        println!(
            "Kept {} device(s) without parameters: no address or no application program",
            imported.bare_devices
        );
    }
    println!(
        "Compared with ETS: {} group object(s), {} module argument(s); {} device(s) differ",
        imported.compared_objects, imported.compared_arguments, imported.differing
    );
    if imported.unbuilt > 0 {
        println!("{} device(s) have no download image, see the warnings", imported.unbuilt);
    }
    if ets_flags {
        println!(
            "Download state from ETS's flags: {} device(s) in {}/ (--no-ets-flags keeps knxcfg's own)",
            imported.loaded_from_ets,
            knx_store::state::STATE_DIR
        );
    }
    print_warnings(&imported.warnings);
    println!(
        "Not imported: values of parameters on refs that are not active, and data ETS \
         keeps for itself (checksums, loaded images, security, timestamps)"
    );
    Ok(())
}

fn cmd_list(dir: &Path) -> Result<()> {
    let project = knx_store::read(dir)
        .with_context(|| format!("loading project from {}", dir.display()))?
        .project;
    println!("Project: {} (format v{})", project.meta.name, project.meta.format_version);

    println!("\nTopology:");
    if project.topology.is_empty() {
        println!("  (empty)");
    }
    for area in &project.topology {
        println!("  Area {}  {}", area.number, area.name);
        for line in &area.lines {
            println!("    Line {}  {}", line.number, line.name);
            for dev in &line.devices {
                println!("      {} {}  [{}]", dev.ia, dev.name, dev.hardware);
            }
        }
    }

    if !project.unassigned.is_empty() {
        println!("\nDevices without an address:");
        for u in &project.unassigned {
            let line = u.line.map(|l| format!("  (line {l})")).unwrap_or_default();
            println!("  {} {}  [{}]{line}", u.id, u.name, u.hardware);
        }
    }

    println!("\nGroup addresses:");
    if project.groups.is_empty() {
        println!("  (empty)");
    }
    for g in &project.groups {
        match &g.dpt {
            Some(dpt) => println!("  {}  {}  ({})", g.ga, g.name, dpt),
            None => println!("  {}  {}", g.ga, g.name),
        }
    }

    println!("\nDevice instances:");
    if project.devices.is_empty() {
        println!("  (none)");
    }
    for dev in &project.devices {
        println!(
            "  {}  {} parameter(s), {} link(s)",
            dev.ia,
            dev.parameters.len(),
            dev.links.len()
        );
        for l in &dev.links {
            println!(
                "    #{:<4} -> {}{}",
                l.object_number,
                l.ga,
                if l.send { "  (sending)" } else { "" }
            );
        }
    }
    Ok(())
}

fn cmd_catalog(file: Option<&Path>, project_dir: Option<&Path>) -> Result<()> {
    if let Some(f) = file {
        let knxprod = knx_prod::KnxProd::open(f)
            .with_context(|| format!("reading {}", f.display()))?;
        print_knxprod(f, &knxprod);
        return Ok(());
    }

    let mut dirs: Vec<(&str, PathBuf)> = Vec::new();
    if let Some(p) = project_dir {
        dirs.push(("vendor", product_store::vendor_dir(p)));
    }
    dirs.push(("store", product_store::global_store_dir()));

    let mut any = false;
    for (label, dir) in dirs {
        for f in product_store::knxprod_files(&dir)? {
            any = true;
            println!("[{label}] {}", f.display());
            let knxprod = knx_prod::KnxProd::open(&f)
                .with_context(|| format!("reading {}", f.display()))?;
            print_knxprod(&f, &knxprod);
            println!();
        }
    }
    if !any {
        println!(
            "no knxprod files found; import one with `knxcfg import-product <file>`\nstore: {}",
            product_store::global_store_dir().display()
        );
    }
    Ok(())
}

fn print_knxprod(_file: &Path, knxprod: &knx_prod::KnxProd) {
    println!("Manufacturer: {}", knxprod.manufacturer_id);
    println!("{} product(s):", knxprod.products.len());
    for p in &knxprod.products {
        println!(
            "  {}  {}  [{}]",
            p.number,
            p.name,
            p.hardware2program_ref_id.as_deref().unwrap_or("?")
        );
    }
}

fn cmd_probe(file: &PathBuf, h2p: &str) -> Result<()> {
    use std::collections::HashMap;

    let knxprod = knx_prod::KnxProd::open(file)
        .with_context(|| format!("reading {}", file.display()))?;
    let ap = knxprod
        .application_program(h2p)
        .with_context(|| format!("resolving {h2p}"))?;

    println!("Application program: {} ({})", ap.name, ap.id);
    println!(
        "  number={}  version={}  mask={}  type={}  load={}",
        ap.application_number,
        ap.application_version,
        ap.mask_version,
        ap.program_type,
        ap.load_procedure_style
    );

    let static_ = ap.static_.clone().unwrap_or_default();

    let mut types: HashMap<String, knx_prod::ParameterType> = HashMap::new();
    if let Some(pt) = &static_.parameter_types {
        for t in &pt.items {
            types.insert(t.id.clone(), t.clone());
        }
    }

    let parameters = static_.parameters.clone().unwrap_or_default();
    let device_objects = all_com_objects(&static_);

    println!(
        "\nParameter types: {}   Parameters: {}   Unions: {}   Group objects: {}",
        types.len(),
        parameters.parameters().count(),
        parameters.unions().count(),
        device_objects.len()
    );

    println!("\n--- Parameters ---");
    for p in parameters.parameters() {
        let (kind, size) = match types.get(p.parameter_type.as_str()) {
            Some(t) => (t.kind(), t.size_in_bit()),
            None => ("?", None),
        };
        let size = size.map(|s| format!("{s}b")).unwrap_or_default();
        println!(
            "  {:<48} {:<7} {:<4} default={:<8} {}",
            p.id, kind, size, p.value, p.text
        );
    }

    println!("\n--- Unions ---");
    for u in parameters.unions() {
        println!(
            "  union ({} bit, {} alternatives)",
            u.size_in_bit,
            u.parameters.len()
        );
        for p in &u.parameters {
            println!("      {:<46} default={}", p.id, p.value);
        }
    }

    println!("\n--- Group objects ---");
    for o in &device_objects {
        println!(
            "  #{:<4} {:<32} {:<10} DPT={:<12} flags=R{}W{}C{}T{}U{}  {}",
            o.number,
            o.name,
            o.object_size,
            o.datapoint_type,
            mark(&o.read_flag),
            mark(&o.write_flag),
            mark(&o.communication_flag),
            mark(&o.transmit_flag),
            mark(&o.update_flag),
            o.function_text
        );
    }

    if let Some(mods) = &ap.module_defs {
        println!("\n--- Module definitions ({}) ---", mods.items.len());
        for m in &mods.items {
            let s = m.static_.clone().unwrap_or_default();
            let params = s.parameters.clone().unwrap_or_default();
            let mcom = all_com_objects(&s);
            println!(
                "  {}  ({} params, {} group objects)",
                m.name,
                params.parameters().count(),
                mcom.len()
            );
            for o in &mcom {
                println!(
                    "      #{:<4} {:<30} {:<10} DPT={:<12} {}",
                    o.number, o.name, o.object_size, o.datapoint_type, o.function_text
                );
            }
        }
    }
    Ok(())
}

fn mark(flag: &str) -> char {
    if flag == "Enabled" { '+' } else { '-' }
}

fn cmd_form(file: &PathBuf, h2p: &str) -> Result<()> {
    use std::collections::HashMap;

    let knxprod = knx_prod::KnxProd::open(file)
        .with_context(|| format!("reading {}", file.display()))?;
    let ap = knxprod
        .application_program(h2p)
        .with_context(|| format!("resolving {h2p}"))?;

    let values: HashMap<String, String> = HashMap::new();
    let lang = if ap.default_language.is_empty() { "en-US" } else { &ap.default_language };
    let sections = knx_form::evaluate(&ap, &values, lang);
    println!("{} ({} page(s))", ap.name, sections.len());
    for page in &sections {
        println!("\n# {}", page.title);
        for section in &page.sections {
            match &section.title {
                Some(t) => println!("  [{}]", t),
                None => {}
            }
            for field in &section.fields {
            let kind = match &field.kind {
                knx_form::FieldKind::Checkbox { off, on } => {
                    format!("bool [{}|{}]", off.label, on.label)
                }
                knx_form::FieldKind::Enum { options } => {
                    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
                    format!("enum [{}]", labels.join("|"))
                }
                knx_form::FieldKind::Number { min, max, unit } => {
                    let range = match (min, max) {
                        (Some(lo), Some(hi)) => format!("{lo}..{hi}"),
                        (Some(lo), None) => format!("{lo}.."),
                        (None, Some(hi)) => format!("..{hi}"),
                        (None, None) => String::new(),
                    };
                    match unit {
                        Some(u) => format!("num {range} {u}"),
                        None => format!("num {range}"),
                    }
                }
                knx_form::FieldKind::Text => "text".to_string(),
            };
            let value = match &field.kind {
                knx_form::FieldKind::Checkbox { off, on } => {
                    if field.value == on.value {
                        on.label.clone()
                    } else if field.value == off.value {
                        off.label.clone()
                    } else {
                        field.value.clone()
                    }
                }
                _ => field.value.clone(),
            };
            println!("    {:<60} {:<24} = {}", field.label, kind, value);
            }
        }
    }
    Ok(())
}

fn cmd_memory(file: &PathBuf, h2p: &str) -> Result<()> {
    use std::collections::HashMap;

    let knxprod = knx_prod::KnxProd::open(file)
        .with_context(|| format!("reading {}", file.display()))?;
    let ap = knxprod
        .application_program(h2p)
        .with_context(|| format!("resolving {h2p}"))?;

    let ev = knx_prod::Evaluation::new(&ap, &HashMap::new());
    print_warnings(&ev.warnings);
    let image = knx_prod::build_parameter_image_eval(&ev)?;

    println!("Memory image: {} ({} segment(s))", ap.name, image.segments.len());
    for seg in &image.segments {
        println!(
            "  {:<44} {}  {:>5} bytes  {}",
            seg.id,
            segment_address(seg),
            seg.size,
            segment_memory(seg)
        );
    }

    println!("\nParameter placements ({}):", image.placements.len());
    for p in &image.placements {
        println!(
            "  {:<40} {:<40} byte {:<4} bit {:<2} {} bit = {}",
            knx_prod::eval::short_key(&ap, &p.param_id),
            p.segment_id,
            p.offset,
            p.bit_offset,
            p.bit_len,
            p.value
        );
    }

    // The template is the manufacturer's factory image; ETS overwrites every
    // parameter position, so differences are informational.
    let mismatches = knx_prod::check_template(&ap)?;
    if mismatches.is_empty() {
        println!("\nThe default parameters encode to exactly the shipped segment template.");
    } else {
        println!(
            "\n{} default placement(s) differ from the shipped segment template \
             (informational: the template is the factory image, ETS overwrites it):",
            mismatches.len()
        );
        for m in &mismatches {
            println!("  - {m}");
        }
    }

    // Hex dump of the segments that carry parameters.
    let dumped: std::collections::HashSet<&str> =
        image.placements.iter().map(|p| p.segment_id.as_str()).collect();
    for seg in &image.segments {
        if dumped.contains(seg.id.as_str()) {
            println!("\n--- {} ({}) ---", seg.id, segment_memory(seg));
            hex_dump(&seg.data);
        }
    }
    Ok(())
}

fn all_com_objects(s: &knx_prod::Static) -> Vec<knx_prod::ComObject> {
    let mut out = Vec::new();
    if let Some(t) = &s.com_object_table {
        out.extend(t.items.iter().cloned());
    }
    if let Some(c) = &s.com_objects {
        out.extend(c.items.iter().cloned());
    }
    out
}

/// Dump the group address / association / group object tables (M5) for the
/// knxprod defaults and no links: the address and association tables are
/// empty, and every active object has its communication flag cleared (an
/// unlinked object cannot communicate).
fn cmd_tables(file: &PathBuf, h2p: &str) -> Result<()> {
    use std::collections::HashMap;

    let knxprod = knx_prod::KnxProd::open(file)
        .with_context(|| format!("reading {}", file.display()))?;
    let ap = knxprod
        .application_program(h2p)
        .with_context(|| format!("resolving {h2p}"))?;

    let image = knx_prod::build_device_image(&ap, knxprod.table_format(&ap)?, &HashMap::new(), &[])?;
    print_warnings(&image.warnings);
    println!(
        "{}: {} active group object(s), {:?} tables",
        ap.name,
        image.active_group_objects.len(),
        image.format
    );
    for (name, t) in [
        ("Group Address Table", &image.address_table),
        ("Association Table", &image.association_table),
        ("Group Object Table", &image.group_object_table),
    ] {
        match &t.placement {
            Some(p) => println!(
                "\n{name} ({} bytes at {}+{}):",
                t.bytes.len(),
                p.segment_id,
                p.offset
            ),
            None => println!("\n{name} ({} bytes, loaded through its table object):", t.bytes.len()),
        }
        hex_dump(&t.bytes);
    }

    println!("\nActive group objects:");
    print_group_objects(&image.active_group_objects);
    Ok(())
}

/// Build the full device download image and print the plan (M5 dry run).
///
/// The actual bus transfer (`A_Memory_Write` + load-control sequence over the
/// USB cEMI tunnel) is M4 transport work; until then this builds and displays
/// everything the download will send.
fn cmd_download(
    dir: &Path,
    ia_str: &str,
    knxprod_override: Option<&Path>,
    show_frames: bool,
    partial: bool,
    send: Option<Option<&Path>>,
    force: bool,
) -> Result<()> {
    let ia: IndividualAddress = ia_str.parse().with_context(|| format!("invalid IA {ia_str}"))?;
    let project = knx_store::read(dir)?.project;
    let prepared = download::prepare(dir, &project, ia, knxprod_override, partial)?;
    let image = &prepared.image;

    println!("Download image for {ia} ({})", prepared.device.device_ref.name);
    print_warnings(&image.warnings);
    println!("{} segment(s):", image.segments.len());
    for seg in &image.segments {
        println!(
            "  {:<44} {}  {:>5} bytes  {}",
            seg.id,
            segment_address(seg),
            seg.size,
            segment_memory(seg)
        );
    }

    println!("\nActive group objects: {}", image.active_group_objects.len());
    print_group_objects(&image.active_group_objects);

    if let Some(filter) = &image.filter_table {
        let gas = knx_prod::tables::read_filter_table(&filter.bytes);
        println!("\nFilter table ({} bytes, {} group addresses passed):", filter.bytes.len(), gas.len());
        for chunk in gas.chunks(8) {
            let list: Vec<String> =
                chunk.iter().map(|&ga| knx_core::GroupAddress::from_u16(ga).to_string()).collect();
            println!("  {}", list.join("  "));
        }
    }
    if image.format != knx_prod::tables::TableFormat::Coupler {
        println!("\nTables ({:?}):", image.format);
        for (name, t) in [
            ("Group Address Table", &image.address_table),
            ("Association Table", &image.association_table),
            ("Group Object Table", &image.group_object_table),
        ] {
            let at = t
                .placement
                .as_ref()
                .map(|p| format!(" at {}+{}", p.segment_id, p.offset))
                .unwrap_or_default();
            println!("\n{name} ({} bytes{at}):", t.bytes.len());
            hex_dump(&t.bytes);
        }
    }

    println!("\nDownload plan ({} step(s), {:?}):", prepared.plan.len(), prepared.kind);
    for step in &prepared.plan {
        println!("  {}", download::describe_step(step));
    }
    for line in &prepared.inconsistencies {
        println!("  {line}");
    }
    let diffs = prepared.inconsistencies.len();
    println!(
        "\nEncoder/decoder consistency: {}",
        if diffs == 0 { "OK".to_string() } else { format!("{diffs} difference(s)") }
    );

    if show_frames {
        let frames = download::plan_to_frames(&prepared.plan, ia.to_u16())?;
        println!("\nEncoded cEMI frames ({}):", frames.len());
        for (i, f) in frames.iter().enumerate() {
            let hex: Vec<String> = f.encode().iter().map(|b| format!("{b:02x}")).collect();
            println!("  [{i:03}] {}", hex.join(" "));
        }
    }

    let Some(interface) = send else {
        println!("\n(dry run: not sent; --send loads it into the device)");
        return Ok(());
    };
    if diffs != 0 {
        bail!("not sent: the image does not decode to the configuration");
    }
    prepared.device.mask()?;
    let check = download::SerialCheck { expected: state::expected_serial(dir, &project, ia)?, force };
    println!("\nSending to {ia}:");
    let mut t = knx_ops::bus::open(interface)?;
    download::send_and_record(dir, &mut *t, &prepared, &check, &mut |n, text| println!("{n:3} {text}"), &AtomicBool::new(false))?;
    println!("{ia}: download complete, recorded in {}", knx_store::state::state_file(ia));
    Ok(())
}

/// One line of `status`: what the device needs, and when it was loaded.
fn status_line(d: &state::DeviceStatus) -> Option<String> {
    let when = |s: &knx_core::DeviceState| {
        let commit = s.commit.as_ref().map(|c| format!(" ({c}{})", if s.dirty { ", dirty" } else { "" })).unwrap_or_default();
        format!("{} {}{commit}, {}", s.source, s.at, s.by)
    };
    let what = match &d.status {
        Err(e) => format!("no download can be built: {e}"),
        Ok(s) if s.up_to_date() => return None,
        Ok(s) => {
            let mut parts = Vec::new();
            match s.download {
                state::Needed::Nothing => {}
                state::Needed::Partial => parts.push(format!("partial download ({})", s.reasons.join(", "))),
                state::Needed::Full => parts.push(format!("full download ({})", s.reasons.join(", "))),
            }
            if !s.address && d.state.is_some() {
                parts.push("address (prog-ia)".to_string());
            }
            parts.join(", ")
        }
    };
    let last = d.state.as_ref().map(|s| format!("  [{}]", when(s))).unwrap_or_default();
    Some(format!("{:<9} {what}{last}", d.ia.to_string()))
}

fn cmd_status(dir: &Path) -> Result<()> {
    let project = knx_store::read(dir)?.project;
    let devices = state::project_status(dir, &project)?;
    let due: Vec<String> = devices.iter().filter_map(status_line).collect();
    for line in &due {
        println!("{line}");
    }
    println!("{} of {} device(s) up to date", devices.len() - due.len(), devices.len());
    if !due.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn cmd_download_changed(dir: &Path, send: Option<Option<&Path>>, force: bool) -> Result<()> {
    let project = knx_store::read(dir)?.project;
    let due: Vec<_> = state::project_status(dir, &project)?
        .into_iter()
        .filter_map(|d| match &d.status {
            Ok(s) if s.download != state::Needed::Nothing => Some((d.ia, s.download, s.reasons.join(", "))),
            Ok(_) => None,
            Err(e) => {
                eprintln!("warning: {}: no download can be built: {e}", d.ia);
                None
            }
        })
        .collect();
    if due.is_empty() {
        println!("Nothing to download");
        return Ok(());
    }
    let Some(interface) = send else {
        for (ia, kind, reasons) in &due {
            println!("{:<9} {} ({reasons})", ia.to_string(), if *kind == state::Needed::Partial { "partial" } else { "full" });
        }
        println!("\n(dry run: not sent; --send loads them)");
        return Ok(());
    };
    let mut t = knx_ops::bus::open(interface)?;
    let mut failed = Vec::new();
    for (ia, kind, reasons) in &due {
        let partial = *kind == state::Needed::Partial;
        println!("\n{ia}: {} download ({reasons})", if partial { "partial" } else { "full" });
        let result = (|| -> Result<()> {
            let prepared = download::prepare(dir, &project, *ia, None, partial)?;
            let check = download::SerialCheck { expected: state::expected_serial(dir, &project, *ia)?, force };
            download::send_and_record(dir, &mut *t, &prepared, &check, &mut |n, text| println!("{n:3} {text}"), &AtomicBool::new(false))
        })();
        match result {
            Ok(()) => println!("{ia}: download complete"),
            Err(e) => {
                eprintln!("error: {ia}: {e:#}");
                failed.push(ia.to_string());
            }
        }
    }
    if !failed.is_empty() {
        bail!("not loaded: {}", failed.join(", "));
    }
    Ok(())
}

fn cmd_read(dir: &Path, ia_str: &str, knxprod_override: Option<&Path>, interface: Option<&Path>, save: bool) -> Result<()> {
    let ia: IndividualAddress = ia_str.parse().with_context(|| format!("invalid IA {ia_str}"))?;
    let snapshot = knx_store::read(dir)?;
    let read = readback::read_device(
        &mut || knx_ops::bus::open(interface),
        dir,
        &snapshot.project,
        ia,
        knxprod_override,
        &mut |l| println!("  {l}"),
    )?;
    print_warnings(&read.warnings);
    if !read.without_memory.is_empty() {
        println!("Not in the device, taken from the project: {}", read.without_memory.join(", "));
    }
    let record = || -> Result<()> {
        state::record_read_back_now(dir, ia)?;
        println!("Recorded in {}", knx_store::state::state_file(ia));
        Ok(())
    };
    if read.matches() {
        println!("{ia}: the device matches the project");
        return record();
    }
    println!("{ia}: the device differs from the project");
    for line in read.diff() {
        println!("  {line}");
    }
    if save {
        project::replace_device(&project::store_for_device(dir, &snapshot, ia), read.device)?;
        println!("Saved what was read to devices/{ia}.yaml");
        return record();
    }
    Ok(())
}

fn cmd_add(dir: &Path, knxprod_path: &Path, h2p: &str, ia_str: &str, name: Option<&str>) -> Result<()> {
    let (ia, product) = project::add_device(&Store::new(dir), knxprod_path, h2p, ia_str, name)?;
    println!("Added {ia} ({product})");
    Ok(())
}

fn cmd_rm(dir: &Path, device: &str) -> Result<()> {
    let key = project::remove_device(&Store::new(dir), device)?;
    println!("Removed {key}");
    Ok(())
}

fn cmd_group_add(dir: &Path, ga_str: &str, name: Option<&str>, dpt: Option<&str>) -> Result<()> {
    let ga = project::add_group(&Store::new(dir), ga_str, name, dpt)?;
    println!("Added group address {ga}");
    Ok(())
}

fn cmd_group_rm(dir: &Path, ga_str: &str, force: bool) -> Result<()> {
    let (ga, users) = project::remove_group(&Store::new(dir), ga_str, force)?;
    if !users.is_empty() {
        println!("Removed {} link(s): {}", users.len(), users.join(", "));
    }
    println!("Removed group address {ga}");
    Ok(())
}

fn cmd_link(
    dir: &Path,
    ia_str: &str,
    object: u16,
    ga_str: &str,
    send: bool,
    knxprod_override: Option<&Path>,
) -> Result<()> {
    let (ia, ga, warnings) = project::link(&Store::new(dir), ia_str, object, ga_str, send, knxprod_override)?;
    print_warnings(&warnings.0);
    println!(
        "Linked {ia} object #{object} -> {ga}{}",
        if send { " (sending)" } else { "" }
    );
    Ok(())
}

fn cmd_unlink(dir: &Path, ia_str: &str, object: u16, ga_str: &str) -> Result<()> {
    let (ia, ga) = project::unlink(&Store::new(dir), ia_str, object, ga_str)?;
    println!("Unlinked {ia} object #{object} -> {ga}");
    Ok(())
}

fn cmd_object_set(
    dir: &Path,
    ia_str: &str,
    object: u16,
    setting: &str,
    value: &str,
    knxprod_override: Option<&Path>,
) -> Result<()> {
    let (ia, stored, warnings) =
        project::set_object(&Store::new(dir), ia_str, object, setting, value, knxprod_override)?;
    print_warnings(&warnings.0);
    println!(
        "Set {ia} object #{object} {setting} = {value}{}",
        if stored { "" } else { " (the product's settings)" }
    );
    Ok(())
}

fn cmd_device_set(
    dir: &Path,
    ia_str: &str,
    param: &str,
    value: &str,
    knxprod_override: Option<&Path>,
) -> Result<()> {
    let changes = [(param.to_string(), value.to_string())];
    let (ia, results, warnings) = project::set_parameters(&Store::new(dir), ia_str, &changes, knxprod_override)?;
    print_warnings(&warnings.0);
    let is_default = results.first().is_some_and(|r| r.is_default);
    println!(
        "Set {ia} {param} = {value}{}",
        if is_default { " (default, not stored)" } else { "" }
    );
    Ok(())
}

fn cmd_edit(dir: &Path, ia_str: &str, knxprod_override: Option<&Path>) -> Result<()> {
    let ia: IndividualAddress = ia_str.parse().with_context(|| format!("invalid IA {ia_str}"))?;
    // The editor runs without the lock; the change is refused if the
    // device's file changed meanwhile.
    let snapshot = knx_store::read(dir)?;
    let device = device::OpenDevice::open(dir, &snapshot.project, ia, knxprod_override)?;

    let header = format!("{ia} · {}", device.device_ref.name);
    let saved = tui::edit_device(&device.ap, &device.values(), &header)?;
    let Some(new_values) = saved else {
        println!("No changes saved");
        return Ok(());
    };
    project::replace_parameters(&project::store_for_device(dir, &snapshot, ia), ia, new_values, knxprod_override)?;
    println!("Saved {ia}");
    Ok(())
}

fn cmd_export(dir: &Path, file: &Path, signing_key: Option<&Path>, signing_dll: Option<&Path>) -> Result<()> {
    let signer: Option<Box<dyn knx_proj::export::DirectorySigner>> = match (signing_key, signing_dll) {
        (_, Some(dll)) => Some(Box::new(ets_sign::DllSigner::new(dll)?)),
        (Some(key), None) => Some(Box::new(knx_proj::export::KeySigner(knx_proj::export::read_signing_key(key)?))),
        (None, None) => match exchange::default_signing_key().filter(|p| p.is_file()) {
            Some(key) => Some(Box::new(knx_proj::export::KeySigner(knx_proj::export::read_signing_key(&key)?))),
            None => None,
        },
    };
    let (name, warnings) = exchange::export(&Store::new(dir), file, signer.as_deref())?;
    print_warnings(&warnings);
    println!(
        "Exported \"{}\" to {}{}",
        name,
        file.display(),
        if signer.is_some() { "" } else { " (unsigned)" }
    );
    Ok(())
}

/// `knxcfg go-mem-read <ia> <object>`: the data pointer, value type and
/// RAM-flags address come from the device's GoT as knxcfg would download
/// it (System 7 data pointers are fixed by the knxprod template), nothing is
/// read from the device but the value and its flags.
fn cmd_go_mem_read(
    dir: &Path,
    ia_str: &str,
    object: u16,
    knxprod_override: Option<&Path>,
    force: bool,
    interface: Option<&Path>,
) -> Result<()> {
    use knx_prod::tables::TableFormat;
    let ia: IndividualAddress = ia_str.parse().with_context(|| format!("invalid IA {ia_str}"))?;
    let project = knx_store::read(dir)?.project;
    let device = device::OpenDevice::open(dir, &project, ia, knxprod_override)?;
    let ap = &device.ap;
    let format = device.knxprod.table_format(ap)?;
    if format != TableFormat::System7 {
        bail!(
            "{ia} uses mask {} ({format:?}): only System 7 devices keep group object values at \
             addresses the knxprod gives; use `knxcfg go-read`",
            ap.mask_version
        );
    }
    let ev = knx_prod::Evaluation::new(ap, &device.values());
    let image = knx_prod::device_image::build_device_image_eval(&ev, format, &device.links())?;
    let entry = knx_prod::tables::got7_entry(&image.group_object_table.bytes, object)?;
    let (text, function_text, datapoint_type) =
        match image.active_group_objects.iter().find(|(a, _)| *a == object) {
            Some((_, obj)) => (obj.text.clone(), obj.function_text.clone(), obj.datapoint_type.clone()),
            None if force => {
                // the base definition, without the overrides of the
                // dynamic section that would apply if it were active
                let co = ap
                    .static_
                    .iter()
                    .flat_map(|s| {
                        s.com_object_table
                            .iter()
                            .flat_map(|t| t.items.iter())
                            .chain(s.com_objects.iter().flat_map(|c| c.items.iter()))
                    })
                    .find(|c| c.number.trim().parse::<u16>().ok() == Some(object))
                    .ok_or_else(|| anyhow::anyhow!("{} has no group object {object}", ap.id))?;
                eprintln!("note: group object {object} is not active with the parameters of {ia}");
                (co.text.clone(), co.function_text.clone(), co.datapoint_type.clone())
            }
            None => bail!(
                "group object {object} is not active with the parameters of {ia} (--force reads it anyway)"
            ),
        };
    let label = [text.as_str(), function_text.as_str()]
        .iter()
        .filter(|t| !t.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let info = knx_ops::bus::ObjectInfo { label, datapoint_type, application: ap.id.clone() };
    let mut t = knx_ops::bus::open(interface)?;
    let r = knx_ops::bus::go_mem_read(&mut *t, ia, &entry, &info)?;
    let label = if info.label.is_empty() { String::new() } else { format!(" ({})", info.label) };
    println!("{ia} group object {object}{label}: {}", r.value);
    println!("  status: {}", r.status);
    println!("  memory: {}", r.memory);
    println!("  addresses from {}: valid if the device runs this application", info.application);
    Ok(())
}

fn print_warnings(warnings: &[String]) {
    for w in warnings {
        eprintln!("warning: {w}");
    }
}

fn segment_address(seg: &knx_prod::SegmentImage) -> String {
    match (seg.address.parse::<u32>(), seg.load_state_machine) {
        (Ok(a), _) => format!("0x{a:04x}"),
        (_, Some(lsm)) => format!("LSM {lsm}"),
        _ => "-".to_string(),
    }
}

fn segment_memory(seg: &knx_prod::SegmentImage) -> &str {
    if seg.memory_type.is_empty() {
        "-"
    } else {
        &seg.memory_type
    }
}

fn hex_dump(data: &[u8]) {
    for (i, chunk) in data.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        println!("  {:04x}  {}", i * 16, hex.join(" "));
    }
}

fn print_group_objects(objects: &[(u16, knx_prod::tables::GroupObject)]) {
    for (asap, obj) in objects {
        let f = obj.flags;
        let flag = |on: bool, c: char| if on { c } else { '-' };
        println!(
            "  #{:<4} {}{}{}{}{}{} {:<9} {:<14} {} {}",
            asap,
            flag(f.communicate, 'C'),
            flag(f.read, 'R'),
            flag(f.write, 'W'),
            flag(f.transmit, 'T'),
            flag(f.update, 'U'),
            flag(f.read_on_init, 'I'),
            obj.object_size,
            obj.datapoint_type,
            obj.text,
            obj.function_text
        );
    }
}
