# Status — next-start prompt

`knxcfg` — a git-friendly KNX configuration tool to replace ETS.
Repo: `/home/mw/repo/knx/knxcfg`. Rust. Build with **`cargo build --offline`**
(Debian crates only; see `.cargo/config.toml`).

## Goal
Configure GAs/IAs and download parameters to devices. Project files must be
git-friendly. Import/export ETS `.knxproj`. Clean-room reverse engineering
only where the KNX spec doesn't cover it.

## Decisions (locked)
D1 Rust · D2 YAML dir layout (deterministic) · D3 CLI + TUI (ratatui) ·
D4 USB cEMI tunnel transport · D5 ETS5 oracle · D6 knxprod ETS5 namespace ·
D7 keep Buildings/Functions round-trip · D8 DPTs from knxprod · D9 3-level
addressing · D10 full download · D11 Debian-packaged crates only (offline) ·
D12 implicit project dir (walk up like git, `-C/--project` override) ·
D13 record knxprod path per device at `add` time ·
D14 product store: project `vendor/` (default) + global
`~/.local/share/knxcfg/knxprod`, auto-resolved by h2p
(`import-product` copies into vendor/, `--global` into the global store).

## Spec / references
- `refs/spec` (untracked, copyrighted). Cite as **`<doc> §X.Y Title`**, e.g.
  `09_03 §3.4.1.2 KNX HID report header`. Index: `docs/spec-index.md`.
- Key docs: `09_03 §3 KNX USB Interface` · `03_06_03 §4.1 cEMI: message format
  and services` · `03_05_02 Management Procedures` · `03_05_03 Configuration
  Procedures (S-Mode)` · `03_05_01 Resources` · `03_04_01 AIL` · `03_07_02 DPT`.
- knxprod samples: `refs/knxprod/` (MDT binary inputs, MDT actuators, KLIC-MITT).
- `.knxproj` samples: `refs/knxproj/` (MDT projects from the Selfbus tests, and
  `Haus.knxprojarchive`, the real installation: private, keep its contents out
  of tracked files).
- Observed facts: `docs/knxprod-format.md`, `docs/knxproj-format.md`, `docs/plan.md`.

## Workspace (crates/)
- `knx-core` — typed model: `IndividualAddress` (reserved `x.y.0` /
  `15.15.255` rejected for devices), `GroupAddress` (3-level storage; parses
  3-level, 2-level `main/sub` and free `raw`), `Project`,
  `Area/Line/DeviceRef`, `GroupAddressEntry`, `DeviceInstance { parameters,
  links }`, `GroupObjectLink { object_number, ga, send }`, `Project::sort()`.
- `knx-store` — YAML persistence, deterministic ordering; `save` removes the
  files of devices that are no longer in the project.
  Files: `knx.yaml`, `topology.yaml`, `groups.yaml`, `devices/<ia>.yaml`, and
  `ranges.yaml`/`locations.yaml`/`unassigned.yaml` when the project has group
  ranges, spaces or devices without an address (`DeviceKey`: a location lists
  `1.1.5` or `DI-46`; see `docs/knxproj-format.md`).
  `state/<ia>.yaml` (`knx_store::state`): what is loaded in each device,
  outside the snapshot revisions (`docs/download-tracking.md`).
- `knx-prod` — knxprod parser and download builder:
  - `eval` — **the** parameter evaluator used by form, memory and tables:
    all matching `when`s, comparison tests, `ParameterRef/@Value` defaults,
    `Assign`, `ParameterCalculation` (small JS subset, `calc.rs`), active
    union members, active `ComObjectRef`s and module instances. Keys:
    `P-3` / `MD-2_M-2/MD-2_P-26` in projects (app-id prefix stripped,
    `short_key`/`full_key`).
  - `memory` — parameter image; strict value encoding (enumerations, ranges,
    field widths, DPT 9 / IEEE floats, time, color, IPv4, binary values),
    little-endian option, active alternatives win shared memory.
  - `tables` — System 7 (mask 0701/0705, memory mapped, ETS5-confirmed) and
    System B (mask 07B0, property based, spec-derived) GrAT/GrOAT/GoT;
    sending GA first; `MaxEntries` and field-width checks. The format is chosen
    by the `Flavour` of the mask's table resources, so 0700, 2705, 5705, 17B0,
    27B0 and 57B0 are accepted too, with a warning as they were never tried.
  - `device_image` — full image + `download_plan` for `ProductProcedure`
    and `MergedProcedure` (mask procedure from `knx_master.xml`, `AppliesTo`,
    `choose` in load procedures, `RelSegment`/`WriteRelMem`/`WriteProp`/
    `LoadImageProp`/`Delay`/`MapError`); unknown load controls are errors.
  - `master` — `knx_master.xml`: mask procedures, datapoint types.
- `knx-form` — form engine on top of `eval`: `evaluate(ap, values, lang)`,
  `validate(ap, id, value)`, `is_editable`. `FieldKind::Checkbox` only for
  `UIHint="CheckBox"`; `ParameterRef` `Text`/`SuffixText` overrides; fields
  set by `Assign` are read-only.
- `knx-transport` — `CemiFrame`, `cemi::l_data_req` (TPCI and APCI share
  the first TPDU octet), `apdu::*` (`A_Memory_Read/Write`,
  `A_PropertyValue_Read/Write` with 12-bit start index, `A_Restart`, …),
  `Transport` trait, `knxip` (KNXnet/IP frames, shared with knx-sim), `ip`
  (KNXnet/IP tunnelling client: connect, TUNNELLING_REQUEST/ACK with one
  repetition, sequence rules, heartbeat, disconnect), and (M4):
  - `usb` — KNX USB HID framing (`09_03 §3.4`: report ID 01h, sequence
    number/packet type, 8-octet transfer header in the start packet, up to
    5 reports, reassembly with the spec's error handling), Device Feature
    services (`09_03 §3.5.3`), `UsbTransport<D: HidDevice>`: on open it reads
    the supported EMI types, requires cEMI and sets it as active EMI type,
    tracks the bus connection status (Get + Info frames), then sets
    `PID_COMM_MODE` = Data Link Layer with a local `M_PropWrite.req`
    (`03_06_03 §4.2.2.4.2`: the mode is undefined until the client sets it).
    `KNXCFG_TRACE=1` dumps every HID report to stderr.
  - `hidraw` (Linux) — `/dev/hidrawN` via `libc::poll`; enumeration from
    sysfs; KNX interfaces are recognised by their report descriptor
    (report ID 1, 63-octet input + output, vendor usage page), nothing is
    sent to other HID devices.
  - `cemi::LData` — parsed `L_Data.ind/.con` (Confirm flag, TPCI, seq, APDU).
  - `mgmt` — `Connection`: `L_Data.con` per request (negative = error),
    connection-oriented TL client (`03_03_04 §5`, Style 1: T_ACK/T_NAK, 3 s
    ack timeout, 3 repetitions, re-ACK of repeated PDUs, T_NAK on a wrong
    sequence number, remote T_Disconnect), `device_descriptor_read`,
    `memory_read` (12-octet chunks); broadcasts (`T_Data_Broadcast`) and
    the network management procedures `NM_IndividualAddress_Read`,
    `NM_IndividualAddress_Write` (`03_05_02 §2.3`: occupancy check, wait for
    exactly one device in programming mode, write, verify with DD0,
    `A_Restart`), `NM_IndividualAddress_SerialNumber_Read/Write` (§2.4/§2.5).
- `knx-sim` — KNXnet/IP tunnelling server with simulated devices
  (`docs/sim-plan.md`): `knxip` (frames, HPAI incl. route back, DIBs),
  `server` (search, connections, tunnelling, device management, heartbeat,
  repetitions), `bus` (`L_Data.con`, routing, frame log), `device` (TL
  connection, DD0, memory, properties, descriptions, load state machines),
  `profile` (devices from a knxprod, System 7 masks), dumps, `--replay`.
  ETS 5.7.4 downloads into a simulated BE-02001.02; a replay of a real
  device's download matches it frame for frame.
- `knx-proj` — `.knxproj` import and export (M2/M3, format in `docs/knxproj-format.md`):
  `ProjectFile::open/convert/extract_product`. Parameters are keyed like
  everywhere else, links use the ASAP; a parameter with different values on
  several refs gets the value of the active ref. Every device is compared with
  ETS's `IsActive` flags and its download image is built during the import.
  `export` (M3) writes a signed `.knxproj` from the model and the devices'
  knxprods (`merge` joins one manufacturer's `Catalog.xml`/`Hardware.xml`).
- `knxcfg` — CLI (`main.rs`, `product_store.rs`, `download.rs` plan → cEMI
  frames) + TUI (`tui.rs`; typed values are validated before they are taken).

## Commands (dir implicit except `init`; `-C <dir>` to override)
```
knxcfg init <dir>
knxcfg list
knxcfg import-product <file...> [--global]    # copy knxprod into vendor/ (default) or global store; skips one that adds no application
knxcfg catalog [<file>]                        # list store products (or one file)
knxcfg knxprod-text <file>                     # a knxprod as text, for git's diff.knxprod.textconv
knxcfg group-add <ga> [--name N] [--dpt D]     group-rm <ga> [--force]
knxcfg add <h2p> <ia> [--name N] [--knxprod F] rm <ia|id>
knxcfg assign <ia|id> <new-ia>                 # (new) address in the project, configuration kept; prog-ia loads it
knxcfg link <ia> <object> <ga> [--send]        unlink <ia> <object> <ga>
knxcfg device-set <ia> <param> <value>         # validated; P-3 or MD-2_M-2/MD-2_P-26
knxcfg object-set <ia> <object> <setting> <value>  # flag on/off/default, priority low/high/alert/default
knxcfg edit <ia> [--knxprod <file>]            # TUI: Tab=pages, Enter=edit, s=save, q=quit
knxcfg probe <h2p> | form <h2p> | memory <h2p> | tables <h2p>   [--knxprod <file>]
knxcfg import <file.knxproj> [--force] [--no-ets-flags]  # into this project; unpacks missing product data to vendor/; state/ from ETS's flags
knxcfg export <file.knxproj> [--signing-key K | --signing-dll D]  # for ETS; key K (or ~/.config/knxcfg/ets-signing-key.pem) or ETS's Knx.Ets.XmlSigning.dll (Windows)
knxcfg download <ia> [--knxprod F] [--partial] [--frames]   # dry run: image, tables, plan
knxcfg download <ia> --send [--force] [-i ...] # load it (checks every answer and the serial number), record it in state/
knxcfg download --changed [--send] [--force]   # the devices status lists, partial where it can
knxcfg status                                  # what each device needs (state/ vs. the project); exit 1 if any
knxcfg interfaces                              # hidraw devices, KNX USB interfaces marked
knxcfg device-info <ia> [-i /dev/hidrawN|IP]   # mask version (DD0) over the bus
knxcfg read <ia> [--save] [-i ...]             # read the configuration back from the device, compare/store
knxcfg mem-read <ia> <addr> <count> [-i ...]   # hex dump; addr 0x4000 / 4000h / decimal
knxcfg prog-ia <ia> [--serial SN] [--wait S] [-i ...]  # assign IA: programming mode, or by serial (0083:12345678)
knxcfg go-read <ia> <object> [-i ...]          # GO value/status/config via PID_GO_DIAGNOSTICS (optional in devices)
knxcfg go-mem-read <ia> <object> [--force] [-i ...]  # System 7: GO value + RAM flags at the knxprod's data pointer; --force also inactive objects
```
Bus commands use `--interface` (a `/dev/hidrawN` path or a KNXnet/IP server
address, `192.168.77.1[:3671]`) or the only KNX `hidraw` device. `/dev/hidraw*`
is root-only by default; a udev rule (`SUBSYSTEM=="hidraw",
ATTRS{idVendor}=="<vid>", TAG+="uaccess"`) gives the logged-in user access.
knxprod files are resolved by h2p: `--knxprod` override → the path recorded at
`add` time (D13; relative to the project when the file is inside it) →
project `vendor/` → global store (`$XDG_DATA_HOME/knxcfg/knxprod`, default
`~/.local/share/knxcfg/knxprod`). A file provides an h2p when its catalog lists
it and the archive holds its application program. Several files in one store
may provide an h2p with the same application (the first by name is used); only
different applications for one h2p are ambiguous. `init` writes a
`.gitattributes` with `*.knxprod -text -merge diff=knxprod`; with
`git config diff.knxprod.textconv 'knxcfg knxprod-text'` in the clone,
`git diff` and `git log -p` show a knxprod's products, applications and files
(CRC-32, size). `add` auto-creates Area/Line from the IA.
`link` checks that the object exists, the GA is in `groups.yaml` and is not
`0/0/0`, and warns on a DPT mismatch or an inactive object.

## Milestones
Done: M0 skeleton · M1 knxprod parser · M1.5 form engine · M1.6 project
editing + TUI · M2 `.knxproj` import · M3 `.knxproj` export.
**M5** (download builder): the parameter image, tables and plan are built
for all five sample products (System 7 and System B). The System 7 tables are
checked against the ETS5 oracle (`crates/knx-prod/tests/oracle.rs`). For the
BE-02001.02 the complete download (plan, tables, parameter image) gives the
same device state as ETS's in knx-sim (`docs/sim-plan.md`, step 3): only
active parameters and those set by an `Assign` or a calculation are written,
the rest keeps the template; the System 7 tables are written in their used
part only. For the AKU-02UP.03 (System B) the complete and the partial
download also give ETS's device state (group object table over all object
numbers, no LSM 5 steps without a second application program, the partial
download's segment address check). The plan is encoded as cEMI frames
(`download --frames`) except `LdCtrlWriteRelMem`, which needs the device's
`PID_TABLE_REFERENCE` at run time.
**Couplers** (masks 0912h/091Ah, property based configuration): the image is the
parameter memory plus a filter table (`03_05_01 §5.2.1`, one bit per group address
at 0200h) that passes, as ETS 5.7 does, every group address linked by a device
behind the coupler and by a device elsewhere, plus the addresses marked
unfiltered (`x.0.0`: the whole area, `x.y.0`: line `x.y`; `Project::coupler_filter`).
The plan
follows the mask's current procedure: load state machine of the router object,
`LdCtrlWriteMem` (`A_Memory_Write`), `LdCtrlClearLCFilterTable`
(`PID_ROUTETABLE_CONTROL`, `SRVID_CLEAR_FILTERTABLE`) and the filter table
through `A_FilterTable_Open`/`_Write` (`03_05_02 §3.41`). The procedure names the
router object by type, so frames can only be encoded during a live download
(which reads the object index). Compared with ETS 5.7 in knx-sim (step 4, an
SCN-IP100.02 as line coupler): ETS downloads it through the tunnel by its
individual address, the filter table and the procedure match; after clearing,
both write only the non-zero filter table octets; and
three octets of the router's memory differ (0112h/0113h C3h, main side
repetitions on BUSY 6 instead of 3, and 011Ah `LKerror` FFh "no errors" from
ETS, the template from knxcfg; no parameter covers them, ETS computes them).
Not supported: the legacy procedures (`LcSlave`, `LdCtrlSetControlVariable`),
couplers with 3.5 KiB tables (0900h–0911h) and Coupler Model 2.0 (2920h).
**M4** (bus access, in progress): live downloads work over KNXnet/IP
(`download --send -i <address>`, `download::execute`: device descriptor
check, `CompareProp`, load states checked per event, every memory write read
back, `LdCtrlWriteRelMem` through `PID_TABLE_REFERENCE`, objects named by
type, coupler filter tables), tested against knx-sim. USB: HID framing, `hidraw`, the EMI
handshake, the TL connection and DD0/memory reads are implemented and
tested against scripted mocks. Hardware runs (knx-usb interface, own
firmware in `knx-core/standalone/knx-usb`, 2026-11-04): Device Feature
handshake and `PID_COMM_MODE` write confirmed; no `L_Data.con` for any
`L_Data.req` (`T_Connect` to 1.1.1, several Ctrl1/source variants), no bus
traffic while listening, and `knx-usb-cli mem 1.1.1` got no reply either —
the TP1 side of the interface (or the absence of a device at 1.1.1) is the
open question, not the USB framing. Still to do: a working USB hardware run,
a live download to real hardware.
**M2** (`.knxproj` import, in progress): topology, group addresses, parameters
and links are imported, and re-importing gives byte-identical files. Checked on
three real projects in `refs/knxproj`: two ETS 5.0 ones (all 78 group object refs
agree with `IsActive`) and a real installation (ETS 5.7, 65 devices, modules): all
parameter and object refs resolve, the 607 recorded module arguments match, and
all 255 objects ETS shows to be active are active. On ETS 5.7 that check is
one-way, see `docs/knxproj-format.md`. A project holds parameter values and
visibility, not memory bytes, so comparing images still needs a capture of the
ETS download of the same project.
Per-object flags and priorities set in the project are imported (`objects` in
`devices/<ia>.yaml`, only what differs from the product), can be set with
`knxcfg object-set`, and are applied to the group object table; checked against
ETS in knx-sim for System 7 and System B.
The import also keeps what the export needs (group ranges, the building
structure, descriptions, serial numbers, line media, object texts set by the
user; see "Kept for the export" in `docs/knxproj-format.md`). M2 is done.
**knx-sim** (`docs/sim-plan.md`): all six steps done. knxcfg's live downloads
over KNXnet/IP give the same device state as ETS's for the BE-02001.02
(System 7) and the AKU-02UP.03 (System B, complete and partial); for the
IP router (coupler) all but three ETS-computed octets. Segment masks are
honoured (ETS does not write octets with mask 00h). `tools/vm.py` operates
ETS in the VM.
**M3** (`.knxproj` export): `knxcfg export <file> [--signing-key <pem>]` writes
a project ETS 5.7.4 imports; its download from ETS equals knxcfg's in knx-sim
(see "Export" in `docs/knxproj-format.md`). ETS needs the project signed; the
key is not part of knxcfg; instead of the key, ETS's own signing assembly can
sign (`--signing-dll`, works with .NET Framework on Windows, not with Mono).
**Read-back** (M5): `knxcfg read <ia>` reads what a download wrote (segments
the plan writes in full, tables), decodes parameters, links and object
settings (`device_image::decode_device`) and compares them with the project;
`--save` stores them. Parameters kept nowhere in the device (UI choices,
texts) come from the project; if the result does not reproduce the memory,
their enumeration values are searched (slow without the project's values).
Checked in knx-sim for System 7 and System B after a knxcfg download.
Next: finish **M4** · **M6** hardening (read-back after an ETS download,
error recovery).

## Known loose ends
- Not supported (reported, not silent): KNX Data Secure (download only works
  with security off), `Allocator`-based module arguments, `<Property>`
  parameters other than the device hardware checks, calculations outside
  the JS subset (KLIC's Steinhart-Hart tables), couplers other than masks
  0912h/091Ah.
- Unverified against ETS: System B tables with links, rounding of calculation
  results into integer parameters.
- Couplers: see "Couplers" under Milestones. Calculations with arrays and
  loops (KLIC's Steinhart-Hart tables) are outside the JS subset; `switch`
  (MDT's `MappingError`) is supported.
- Rust = Debian apt package (no rustup; leftover `~/.cargo` was removed).

## Build/test
`cargo build --offline` · `cargo test --offline` (144 tests, incl. the ETS5
oracle regression test that reads `refs/knxprod`, the import of the ETS
projects in `refs/knxproj`, and downloads into the simulator that must leave
the devices as ETS's downloads did, `refs/ets5/*-ets-dump.txt`).
Deps via apt (already installed): serde, serde_yaml, quick-xml(+serialize),
zip, base64, clap, anyhow, thiserror, ratatui 0.28, crossterm 0.27, rsa, sha1.
