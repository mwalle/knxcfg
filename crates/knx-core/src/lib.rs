//! Canonical typed KNX project model.
//!
//! This crate is the single source of truth for a KNX project in memory.
//! Every file format (our YAML store, `.knxproj`, knxprod) is a
//! serialization boundary around these types — see `docs/plan.md` §5.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

pub const FORMAT_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Addresses
// ---------------------------------------------------------------------------

/// 16-bit Individual Address (physical address), `Area.Line.Device`
/// (e.g. `1.1.1`). Area and line are 0..=15, device is 0..=255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IndividualAddress {
    pub area: u8,
    pub line: u8,
    pub device: u8,
}

impl IndividualAddress {
    pub fn new(area: u8, line: u8, device: u8) -> Result<Self, AddressError> {
        if area > 15 || line > 15 {
            return Err(AddressError::Range("area and line must be 0..=15"));
        }
        Ok(Self { area, line, device })
    }

    /// The broadcast/programming-mode address `0.0.0`.
    pub fn is_zero(&self) -> bool {
        self.area == 0 && self.line == 0 && self.device == 0
    }

    /// Raw 16-bit individual address: `area(4) << 12 | line(4) << 8 | device(8)`.
    pub fn to_u16(self) -> u16 {
        ((self.area as u16) << 12) | ((self.line as u16) << 8) | self.device as u16
    }

    /// Why this address cannot be given to an ordinary device, if so:
    /// `x.y.0` belongs to the line/area coupler and `15.15.255` is the
    /// factory default of unprogrammed devices.
    pub fn reserved_reason(&self) -> Option<&'static str> {
        if self.device == 0 {
            Some("device address 0 is reserved for line and area couplers")
        } else if self.area == 15 && self.line == 15 && self.device == 255 {
            Some("15.15.255 is the factory default address of unprogrammed devices")
        } else {
            None
        }
    }
}

impl fmt::Display for IndividualAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.area, self.line, self.device)
    }
}

impl FromStr for IndividualAddress {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 3 {
            return Err(AddressError::Format(s.to_string()));
        }
        let area = parts[0]
            .parse::<u8>()
            .map_err(|_| AddressError::Format(s.to_string()))?;
        let line = parts[1]
            .parse::<u8>()
            .map_err(|_| AddressError::Format(s.to_string()))?;
        let device = parts[2]
            .parse::<u8>()
            .map_err(|_| AddressError::Format(s.to_string()))?;
        Self::new(area, line, device)
    }
}

impl Serialize for IndividualAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for IndividualAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// A line of the topology, `area.line` (e.g. `1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineAddress {
    pub area: u8,
    pub line: u8,
}

impl LineAddress {
    pub fn new(area: u8, line: u8) -> Result<Self, AddressError> {
        if area > 15 || line > 15 {
            return Err(AddressError::Range("area and line must be 0..=15"));
        }
        Ok(Self { area, line })
    }

    pub fn of(ia: IndividualAddress) -> Self {
        Self { area: ia.area, line: ia.line }
    }
}

impl fmt::Display for LineAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.area, self.line)
    }
}

impl FromStr for LineAddress {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || AddressError::Format(s.to_string());
        let (area, line) = s.split_once('.').ok_or_else(err)?;
        Self::new(area.parse().map_err(|_| err())?, line.parse().map_err(|_| err())?)
    }
}

impl Serialize for LineAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for LineAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// How the project refers to a device: by its individual address, or, for a
/// device that has none, by its id in `unassigned.yaml`. Stored as the plain
/// text: `1.1.5` or `DI-46`. An id starts with a letter, so the two never
/// look alike.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceKey {
    Ia(IndividualAddress),
    Id(String),
}

impl DeviceKey {
    pub fn ia(&self) -> Option<IndividualAddress> {
        match self {
            DeviceKey::Ia(ia) => Some(*ia),
            DeviceKey::Id(_) => None,
        }
    }
}

/// Whether `id` can name a device without an individual address: a letter
/// first, then letters, digits, `-`, `_` or `.`.
pub fn check_device_id(id: &str) -> Result<(), AddressError> {
    let mut chars = id.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_alphabetic());
    if !first_ok || !chars.all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(AddressError::Format(format!(
            "{id:?} (a device id starts with a letter and holds letters, digits, '-', '_' or '.')"
        )));
    }
    Ok(())
}

impl From<IndividualAddress> for DeviceKey {
    fn from(ia: IndividualAddress) -> Self {
        DeviceKey::Ia(ia)
    }
}

impl fmt::Display for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceKey::Ia(ia) => ia.fmt(f),
            DeviceKey::Id(id) => f.write_str(id),
        }
    }
}

impl FromStr for DeviceKey {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.starts_with(|c: char| c.is_ascii_digit()) {
            return s.parse().map(DeviceKey::Ia);
        }
        check_device_id(s)?;
        Ok(DeviceKey::Id(s.to_string()))
    }
}

impl Serialize for DeviceKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for DeviceKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// 16-bit Group Address (3-level style), `Main/Middle/Sub` (e.g. `1/2/3`).
/// Main is 0..=31, middle is 0..=7, sub is 0..=255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupAddress {
    pub main: u8,
    pub middle: u8,
    pub sub: u8,
}

impl GroupAddress {
    pub fn new(main: u8, middle: u8, sub: u8) -> Result<Self, AddressError> {
        if main > 31 {
            return Err(AddressError::Range("main group must be 0..=31"));
        }
        if middle > 7 {
            return Err(AddressError::Range("middle group must be 0..=7"));
        }
        Ok(Self { main, middle, sub })
    }

    /// Raw 16-bit group address as carried in the Group Address Table and
    /// cEMI `GroupAddress` field (3-level style: main is 5 bits, middle is
    /// 3 bits, sub is 8 bits).
    pub fn to_u16(self) -> u16 {
        ((self.main as u16) << 11) | ((self.middle as u16) << 8) | self.sub as u16
    }

    pub fn from_u16(raw: u16) -> Self {
        Self {
            main: (raw >> 11) as u8,
            middle: ((raw >> 8) & 0x07) as u8,
            sub: raw as u8,
        }
    }

    /// `0/0/0` is the broadcast address; it cannot be linked to an object.
    pub fn is_broadcast(&self) -> bool {
        self.to_u16() == 0
    }

    /// Two-level notation `main/sub` (sub = 11 bits).
    pub fn to_two_level(self) -> String {
        format!("{}/{}", self.main, self.to_u16() & 0x07FF)
    }
}

impl fmt::Display for GroupAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.main, self.middle, self.sub)
    }
}

/// Accepts the three notations ETS uses: three-level `main/middle/sub`,
/// two-level `main/sub` (sub 0..=2047) and free `raw` (0..=65535). The
/// address is always stored and printed three-level.
impl FromStr for GroupAddress {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || AddressError::Format(s.to_string());
        let parts: Vec<&str> = s.trim().split('/').collect();
        match parts.as_slice() {
            [main, middle, sub] => Self::new(
                main.parse().map_err(|_| bad())?,
                middle.parse().map_err(|_| bad())?,
                sub.parse().map_err(|_| bad())?,
            ),
            [main, sub] => {
                let main: u8 = main.parse().map_err(|_| bad())?;
                let sub: u16 = sub.parse().map_err(|_| bad())?;
                if main > 31 {
                    return Err(AddressError::Range("main group must be 0..=31"));
                }
                if sub > 2047 {
                    return Err(AddressError::Range("two-level sub group must be 0..=2047"));
                }
                Ok(Self::from_u16(((main as u16) << 11) | sub))
            }
            [raw] => Ok(Self::from_u16(raw.parse().map_err(|_| bad())?)),
            _ => Err(bad()),
        }
    }
}

impl Serialize for GroupAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for GroupAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Error while parsing or constructing an address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("address out of range: {0}")]
    Range(&'static str),
    #[error("invalid address format: {0}")]
    Format(String),
}

// ---------------------------------------------------------------------------
// Project model
// ---------------------------------------------------------------------------

/// The aggregate project, as loaded from / saved to a project directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub meta: ProjectMeta,
    #[serde(default)]
    pub topology: Vec<Area>,
    #[serde(default)]
    pub groups: Vec<GroupAddressEntry>,
    #[serde(default)]
    pub devices: Vec<DeviceInstance>,
    /// Named group address ranges (ETS: main and middle groups).
    #[serde(default)]
    pub group_ranges: Vec<GroupRange>,
    /// The building structure (ETS: buildings view).
    #[serde(default)]
    pub locations: Vec<Space>,
    /// Devices without an individual address (ETS: unassigned devices, or
    /// devices on a line that have no address yet).
    #[serde(default)]
    pub unassigned: Vec<UnassignedDevice>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            meta: ProjectMeta {
                format_version: FORMAT_VERSION,
                name: "Unnamed project".to_string(),
                group_address_style: None,
                comment: None,
            },
            topology: Vec::new(),
            groups: Vec::new(),
            devices: Vec::new(),
            group_ranges: Vec::new(),
            locations: Vec::new(),
            unassigned: Vec::new(),
        }
    }
}

impl Project {
    /// The group addresses a coupler at `coupler` has to pass, as ETS 5.7
    /// computes them (knx-sim step 4, `docs/sim-plan.md`): the addresses
    /// linked by a device behind the coupler and by a device elsewhere, and
    /// every address marked unfiltered. An address used only behind the
    /// coupler, or only outside, is blocked. A coupler at `x.0.0` (area
    /// coupler) serves the whole area, one at `x.y.0` (line coupler) line
    /// `x.y`.
    pub fn coupler_filter(&self, coupler: IndividualAddress) -> BTreeSet<GroupAddress> {
        let behind = |ia: IndividualAddress| {
            ia.area == coupler.area && (coupler.line == 0 || ia.line == coupler.line)
        };
        let links = |inside: bool| -> BTreeSet<GroupAddress> {
            self.devices
                .iter()
                .filter(|d| d.ia != coupler && behind(d.ia) == inside)
                .flat_map(|d| d.links.iter().map(|l| l.ga))
                .collect()
        };
        let mut pass: BTreeSet<GroupAddress> = links(true).intersection(&links(false)).copied().collect();
        pass.extend(self.groups.iter().filter(|g| g.unfiltered).map(|g| g.ga));
        pass
    }

    /// Normalize all collections into a canonical, deterministic order so
    /// that saving the same project always yields byte-identical files.
    pub fn sort(&mut self) {
        self.topology.sort_by_key(|a| a.number);
        for area in &mut self.topology {
            area.lines.sort_by_key(|l| l.number);
            for line in &mut area.lines {
                line.devices.sort_by_key(|d| d.ia);
            }
        }
        self.groups.sort_by_key(|g| g.ga);
        self.devices.sort_by_key(|d| d.ia);
        for dev in &mut self.devices {
            dev.parameters.sort_by(|a, b| a.id.cmp(&b.id));
            dev.links
                .sort_by(|a, b| (a.object_number, a.ga).cmp(&(b.object_number, b.ga)));
            // An object sends on its lowest address unless another one is
            // marked, so a mark on the lowest one says nothing.
            for i in 0..dev.links.len() {
                let first = i == 0 || dev.links[i - 1].object_number != dev.links[i].object_number;
                if first {
                    dev.links[i].send = false;
                }
            }
            dev.objects.retain(|o| !o.is_empty());
            dev.objects.sort_by_key(|o| o.object_number);
        }
        sort_ranges(&mut self.group_ranges);
        self.unassigned.sort_by(|a, b| a.id.cmp(&b.id));
    }

    /// The device reference of `ia` in the topology.
    pub fn device_ref(&self, ia: IndividualAddress) -> Option<&DeviceRef> {
        self.topology.iter().flat_map(|a| &a.lines).flat_map(|l| &l.devices).find(|d| d.ia == ia)
    }

    /// The device without an address that has id `id`.
    pub fn unassigned_device(&self, id: &str) -> Option<&UnassignedDevice> {
        self.unassigned.iter().find(|d| d.id == id)
    }

    /// Whether the project has the device `key` refers to.
    pub fn has_device(&self, key: &DeviceKey) -> bool {
        match key {
            DeviceKey::Ia(ia) => self.device_ref(*ia).is_some(),
            DeviceKey::Id(id) => self.unassigned_device(id).is_some(),
        }
    }

    /// Replace `from` by `to` in the device lists of the locations, or drop
    /// it there with `to` = `None`.
    pub fn rekey_locations(&mut self, from: &DeviceKey, to: Option<&DeviceKey>) {
        fn walk(spaces: &mut [Space], from: &DeviceKey, to: Option<&DeviceKey>) {
            for s in spaces {
                match to {
                    Some(to) => s.devices.iter_mut().filter(|d| *d == from).for_each(|d| *d = to.clone()),
                    None => s.devices.retain(|d| d != from),
                }
                walk(&mut s.spaces, from, to);
            }
        }
        walk(&mut self.locations, from, to);
    }
}

fn sort_ranges(ranges: &mut [GroupRange]) {
    ranges.sort_by_key(|r| (r.start, r.end));
    for r in ranges {
        sort_ranges(&mut r.ranges);
    }
}

/// Metadata stored in `knx.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub format_version: u32,
    pub name: String,
    /// How group addresses are shown (ETS: `GroupAddressStyle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_address_style: Option<GroupAddressStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GroupAddressStyle {
    ThreeLevel,
    TwoLevel,
    Free,
}

/// A topological area, stored in `topology.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub number: u8,
    pub name: String,
    #[serde(default)]
    pub lines: Vec<Line>,
}

/// A line inside an area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub number: u8,
    pub name: String,
    /// The line's medium; `None` is twisted pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium: Option<Medium>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub devices: Vec<DeviceRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Medium {
    Tp,
    Pl,
    Rf,
    Ip,
}

/// Reference to a device in the topology (identity + hardware only).
/// Parameters and group-object links live in `devices/<ia>.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRef {
    pub ia: IndividualAddress,
    pub name: String,
    /// knxprod Hardware2ProgramRefId (e.g. `M-0083_H-180-0_HP-00B4-32-3919`).
    pub hardware: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// Path to the knxprod file providing this device's product data.
    /// Recorded at `add` time so `edit`/`download` don't need it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knxprod: Option<String>,
    /// knxprod product (`ProductRefId`), when the hardware has several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// `<manufacturer>:<serial>` in hex, as `knxcfg prog-ia --serial` takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

/// A group address entry, stored in `groups.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupAddressEntry {
    pub ga: GroupAddress,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpt: Option<String>,
    /// Passed by every coupler ("Weiterleiten (nicht filtern)" in ETS,
    /// `GroupAddress/@Unfiltered` in a `.knxproj`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfiltered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// A named range of group addresses, stored in `ranges.yaml`. Ranges nest
/// (ETS: a main group holds middle groups).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupRange {
    pub start: GroupAddress,
    pub end: GroupAddress,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<GroupRange>,
}

/// A part of the building (building, floor, room, distribution board, …),
/// stored in `locations.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Space {
    /// ETS space type (`Building`, `Floor`, `Room`, `Corridor`,
    /// `DistributionBoard`, …).
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// ETS space usage (a `SpaceUsage` id of `knx_master.xml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The devices placed here: individual addresses, or ids of devices
    /// without one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<Space>,
}

/// A device without an individual address, stored in `unassigned.yaml`:
/// a power supply or choke ETS keeps on no line, or a device on a line that
/// has not got its address yet. Locations refer to it by `id`. Its
/// parameters and links are not kept; they need an address
/// (`devices/<ia>.yaml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnassignedDevice {
    /// Imported devices get ETS's id without the project prefix (`DI-46`),
    /// so importing again keeps it; any other id may replace it.
    pub id: String,
    /// The line the device is on, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<LineAddress>,
    pub name: String,
    /// knxprod Hardware2ProgramRefId; a device without an application has
    /// one that ends in `_HP`.
    pub hardware: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knxprod: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

/// What knxcfg knows is loaded in a device, stored in `state/<ia>.yaml`
/// (`docs/download-tracking.md`). The digests are of what a download
/// writes, so they show what the device would need now: compare them with
/// the ones of the project's current download (`knx_ops::state`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DeviceState {
    pub ia: IndividualAddress,
    /// Where this comes from: `download`, `partial-download`, `read-back`,
    /// `ets` (the import, from ETS's flags) or `prog-ia`.
    pub source: String,
    /// When, in UTC (`2026-12-25T14:02:11Z`).
    pub at: String,
    /// `knxcfg <version>`, or `ETS`.
    pub by: String,
    /// The project's git commit at the time, if it is a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The project had changes that were not committed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
    /// The device has its individual address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub address: bool,
    /// The device's serial number, `<manufacturer>:<serial>` in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// A download stopped part way: nothing is known about the device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    /// The application program loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// Digest of the complete download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Digest of the partial (parameters only) download, for applications
    /// that have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<String>,
    /// Digest of the tables: group addresses, associations, group objects,
    /// a coupler's filter table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<String>,
}

impl Default for IndividualAddress {
    fn default() -> Self {
        Self { area: 0, line: 0, device: 0 }
    }
}

/// Whether a knxprod Hardware2ProgramRefId names an application program;
/// hardware without one (power supplies, chokes) has a ref that stops at
/// `_HP`.
pub fn has_application(h2p: &str) -> bool {
    !h2p.is_empty() && !h2p.ends_with("_HP")
}

/// Device instance data (parameters + links), stored in `devices/<ia>.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInstance {
    pub ia: IndividualAddress,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<ParameterValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GroupObjectLink>,
    /// Flags and priority set per group object, where they differ from the
    /// product.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ObjectSettings>,
}

/// A single parameter, stored by symbolic id + value.
///
/// M0 note: `value` is an untyped YAML value. M1 ties it to the parameter
/// type declared in the knxprod (`docs/plan.md` §6, decision D8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParameterValue {
    pub id: String,
    pub value: serde_yaml::Value,
}

/// A link between a group object (identified by its number within the
/// application program) and a group address.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GroupObjectLink {
    pub object_number: u16,
    pub ga: GroupAddress,
    /// The object transmits on this address (at most one per object). When
    /// no link of an object is marked, it transmits on its lowest address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub send: bool,
}

/// The settings of one group object that override the product's. A field
/// that is `None` keeps the product's value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectSettings {
    pub object_number: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub communication: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transmit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_on_init: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    /// Texts and datapoint type set in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpt: Option<String>,
}

impl ObjectSettings {
    /// Whether nothing is overridden.
    pub fn is_empty(&self) -> bool {
        *self == ObjectSettings { object_number: self.object_number, ..Default::default() }
    }
}

/// Transmission priority of a group object, as ETS names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    High,
    Alert,
}

impl Priority {
    /// The name in knxprod and `.knxproj` files.
    pub fn ets_name(self) -> &'static str {
        match self {
            Priority::Low => "Low",
            Priority::High => "High",
            Priority::Alert => "Alert",
        }
    }
}

impl std::str::FromStr for Priority {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "low" => Ok(Priority::Low),
            "high" => Ok(Priority::High),
            "alert" => Ok(Priority::Alert),
            _ => Err(format!("priority is low, high or alert, not {s:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_keys() {
        assert_eq!("1.1.5".parse::<DeviceKey>().unwrap(), DeviceKey::Ia(IndividualAddress::new(1, 1, 5).unwrap()));
        assert_eq!("DI-46".parse::<DeviceKey>().unwrap(), DeviceKey::Id("DI-46".into()));
        assert_eq!("netzteil_hv.2".parse::<DeviceKey>().unwrap().to_string(), "netzteil_hv.2");
        for bad in ["1.1", "1.1.x", "", "-a", "a b", "1x"] {
            assert!(bad.parse::<DeviceKey>().is_err(), "{bad}");
        }
        assert_eq!("1.15".parse::<LineAddress>().unwrap(), LineAddress::new(1, 15).unwrap());
        assert!("1.16".parse::<LineAddress>().is_err());
    }

    #[test]
    fn rekey_locations() {
        let mut p = Project::default();
        let space = |devices: Vec<DeviceKey>, spaces| Space {
            kind: "Room".into(), name: "r".into(), number: None, usage: None, description: None, devices, spaces,
        };
        let id = DeviceKey::Id("DI-1".into());
        let ia = DeviceKey::Ia("1.1.1".parse().unwrap());
        p.locations = vec![space(vec![], vec![space(vec![id.clone()], vec![])])];
        p.rekey_locations(&id, Some(&ia));
        assert_eq!(p.locations[0].spaces[0].devices, vec![ia.clone()]);
        p.rekey_locations(&ia, None);
        assert!(p.locations[0].spaces[0].devices.is_empty());
    }

    #[test]
    fn ia_string_roundtrip() {
        let ia: IndividualAddress = "1.2.3".parse().unwrap();
        assert_eq!(ia.to_string(), "1.2.3");
        assert_eq!(ia.area, 1);
        assert_eq!(ia.line, 2);
        assert_eq!(ia.device, 3);
    }

    #[test]
    fn ga_string_roundtrip() {
        let ga: GroupAddress = "3/4/200".parse().unwrap();
        assert_eq!(ga.to_string(), "3/4/200");
    }

    #[test]
    fn ga_notations() {
        let three: GroupAddress = "1/2/3".parse().unwrap();
        assert_eq!("1/515".parse::<GroupAddress>().unwrap(), three);
        assert_eq!("2563".parse::<GroupAddress>().unwrap(), three);
        assert_eq!(three.to_two_level(), "1/515");
        assert!("1/2048".parse::<GroupAddress>().is_err());
        assert!("65536".parse::<GroupAddress>().is_err());
        assert!("0/0/0".parse::<GroupAddress>().unwrap().is_broadcast());
    }

    /// The ETS 5.7 rule (knx-sim step 4): passed are addresses used behind
    /// the coupler and elsewhere, and unfiltered ones.
    #[test]
    fn coupler_filter_follows_ets() {
        let ga = |s: &str| s.parse::<GroupAddress>().unwrap();
        let dev = |ia: &str, gas: &[&str]| DeviceInstance {
            ia: ia.parse().unwrap(),
            parameters: Vec::new(),
            links: gas.iter().map(|g| GroupObjectLink { object_number: 0, ga: ga(g), send: false }).collect(),
            objects: Vec::new(),
        };
        let mut p = Project::default();
        p.devices = vec![
            dev("1.1.1", &["0/0/10", "0/0/11", "0/0/12"]),
            dev("1.2.1", &["0/0/10", "0/0/13"]),
            dev("2.1.1", &["0/0/12"]),
        ];
        p.groups = ["0/0/10", "0/0/11", "0/0/12", "0/0/13"]
            .iter()
            .map(|g| GroupAddressEntry { ga: ga(g), name: String::new(), dpt: None, unfiltered: *g == "0/0/13", description: None, comment: None })
            .collect();
        let filter = |c: &str| p.coupler_filter(c.parse().unwrap()).into_iter().map(|g| g.to_string()).collect::<Vec<_>>();
        // Line coupler 1.1: 0/0/10 (also in 1.2), 0/0/12 (also in area 2),
        // 0/0/13 unfiltered; 0/0/11 stays in the line.
        assert_eq!(filter("1.1.0"), ["0/0/10", "0/0/12", "0/0/13"]);
        // Area coupler 1: only 0/0/12 leaves the area, plus 0/0/13.
        assert_eq!(filter("1.0.0"), ["0/0/12", "0/0/13"]);
    }

    #[test]
    fn reserved_individual_addresses() {
        assert!("1.1.0".parse::<IndividualAddress>().unwrap().reserved_reason().is_some());
        assert!("15.15.255".parse::<IndividualAddress>().unwrap().reserved_reason().is_some());
        assert!("1.1.1".parse::<IndividualAddress>().unwrap().reserved_reason().is_none());
    }

    #[test]
    fn ia_range_checked() {
        assert!("16.0.1".parse::<IndividualAddress>().is_err());
        assert!("1.16.1".parse::<IndividualAddress>().is_err());
    }

    #[test]
    fn ordering() {
        let mut v = vec![
            GroupAddress::new(2, 0, 0).unwrap(),
            GroupAddress::new(1, 7, 255).unwrap(),
            GroupAddress::new(1, 0, 0).unwrap(),
        ];
        v.sort();
        assert_eq!(v[0].to_string(), "1/0/0");
        assert_eq!(v[2].to_string(), "2/0/0");
    }

    #[test]
    fn group_address_raw_encoding() {
        // 0/0/10 → main=0 (5 bits), middle=0 (3 bits), sub=10 (8 bits).
        assert_eq!(GroupAddress::new(0, 0, 10).unwrap().to_u16(), 0x000A);
        // 1/2/3 → 1<<11 | 2<<8 | 3 = 0x0800 | 0x0200 | 0x03 = 0x0A03.
        assert_eq!(GroupAddress::new(1, 2, 3).unwrap().to_u16(), 0x0A03);
    }
}
