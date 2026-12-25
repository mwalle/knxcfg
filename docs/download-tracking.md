# Download tracking (proposal)

Status: proposal, not implemented. Open questions at the end.

## The problem

knxcfg does not know what is loaded in a device. `knxcfg download --send`
writes nothing back, the import drops ETS's download state on purpose
(`docs/knxproj-format.md`, "Not imported"), and `knxcfg read <ia>` tells the
truth for one device, with the bus attached, and keeps no record.

So nothing answers "which devices need a download?" after a few edits, a
knxprod update or a `git pull` from another host. The Haus project shows the
cost: the ETS check-in of 2026-11-06 started from an old copy, undid the
"Dachfenster, Galeriefenster fix" of 2026-10-19 and with it ETS's record that
1.2.36 and 1.2.37 had been downloaded on 2026-10-19 (1.2.37 showed as never
loaded). Nobody could tell what the two actuators run without reading them.

## What ETS does

Per `DeviceInstance` in `0.xml`:

- flags `IndividualAddressLoaded`, `ApplicationProgramLoaded`,
  `ParametersLoaded`, `CommunicationPartLoaded` (group addresses, links),
  `MediumConfigLoaded`; an edit clears the flag of the part it touches;
- `LastModified`, `LastDownload`;
- `LoadedImage`: base64 of a raw-deflate stream of what it wrote (8450 octets
  for the SCN-IP100 1.0.1 in Haus). Its layout is not known yet;
- `CheckSums`, `Security/@SequenceNumber`.

The flags live in the project file, so they roll back with it, as above.

## Proposal

### 1. Record what a download wrote

After a download that ran to its end (`download --send`, the rpc's
`download.start` job), write `loaded/<ia>.yaml`:

```yaml
ia: 1.2.37
at: 2026-12-25T14:02:11Z
by: knxcfg 0.1.0
commit: 218b2b1        # HEAD of the project repository, if it is one
dirty: false           # uncommitted changes to the files this device uses
kind: full             # or partial
application: M-0083_A-0023-39-4FE7
serial_number: 2400:32300371   # read from the device, when it gives it
parts:
  application: 3f9a1c0e5b7d2a41
  parameters: 8c21d4e09f3b6a17
  tables: 51e0b9a2c7d4f381
```

The parts are digests (the first 16 hex digits of SHA-1, as for the store's
file revisions) of the octets the download writes, taken from the
`DeviceImage` that `download::prepare` builds:

| part | octets | ETS flag |
|---|---|---|
| `application` | application id, and the code segments without the parameter and table ranges | `ApplicationProgramLoaded` |
| `parameters` | the parameter memory and the parameter properties | `ParametersLoaded` |
| `tables` | address, association and group object tables; a coupler's filter table | `CommunicationPartLoaded` |

A partial download updates `parameters` only. A cancelled or failed download
writes `incomplete: true` and keeps no digests, so the device counts as
never downloaded. `prog-ia` records the address part (`address: true`, with the
serial number it was given by); that is ETS's `IndividualAddressLoaded`.

Digests of the octets, not of the YAML, because the octets are what the device
holds: a new knxprod version, an encoder fix, or another device's links
changing a coupler's filter table all change what has to be loaded, and the
digests see that. A digest of `devices/<ia>.yaml` would not.

### 2. `knxcfg status`

Builds every device's image (the import builds them all too: about 20 s for
the 67 devices of Haus, release build) and compares it with `loaded/`:

```
$ knxcfg status
1.1.100  parameters, tables      downloaded 2026-11-25 (c34286f)
1.2.37   never downloaded by knxcfg
1.0.0    tables (coupler filter)  downloaded 2026-11-29 (765a3e6)
64 device(s) up to date
```

- Exit status 1 when anything needs a download, for scripts.
- `knxcfg download --changed [--send]` loads what `status` lists: partial
  when only `parameters` differ and the application supports a partial
  download, full otherwise.
- The rpc's `project.get` gets `loaded: "ok" | "parameters" | "full" |
  "never"` per device. The web UI shows it as a badge and preselects partial
  or full in its download sheet.

### 3. Where `loaded/` lives

In the project directory, committed, one file per device:

- the installation is one physical thing; a second clone (another host) must
  see what the first one loaded, and git carries that;
- per device, so two hosts downloading different devices merge cleanly;
- its own directory, so `git log -- devices/ groups.yaml` stays the
  configuration history, and `git log -- loaded/` is the download history;
- `knxcfg` does not commit; like every other change, the user does.

A rollback like ETS's 2026-11-06 one cannot happen silently: an old copy
either fast-forwards or merges, and a conflict in `loaded/1.2.37.yaml` says
that two places loaded the device.

### 4. Starting state

Nothing is known for a project imported from ETS or older than this feature.
Three ways to fill it, in order of trust:

1. `knxcfg read <ia>`: when the device matches the project, record the
   digests (`by: read-back`). Exact, needs the bus. `knxcfg read --all` does
   every device.
2. ETS's `LoadedImage`: once its layout is known, compare it with knxcfg's
   image at import. Exact without the bus, but needs work: the layout has to
   be understood first, for System B and System 7 (an ETS download in the VM
   next to `knxcfg mem-read` of the same device would show it).
3. ETS's flags: at import, a device with all `*Loaded` flags set and
   `LastDownload` after `LastModified` gets the digests of knxcfg's image
   (`by: ets-flags`). Cheap, but trusts ETS. In Haus it would have been wrong
   for 1.2.36 (the flags came from the old copy and said "loaded 2026-09-02").

Recommended: 1 now (it is small), 3 behind `import --loaded-from-ets`, 2 later.

### 5. Edge cases

- **Device replaced:** `prog-ia --serial` with another serial number than
  `loaded/` has drops the state. A device that answers with another serial
  during a download too.
- **Device removed:** `rm` removes it, and with it `loaded/<ia>.yaml`.
- **Address changed:** `knxcfg assign <ia> <new-ia>` keeps the device's
  configuration, so its state moves to `loaded/<new-ia>.yaml` with
  `address: false`: only `prog-ia` is due, the application, parameters and
  tables in the device are still right (the address table's slot for the
  individual address is written as `00 00`, like ETS does, see
  `knx_prod::tables`).
- **knxcfg changes how it encodes:** every device affected shows as changed,
  although the device would do the same. `status` says so when `by:` is an
  older knxcfg, and `knxcfg loaded accept <ia>` (after a `read` that matches)
  records the new digests without a download.
- **Devices without an application** (power supplies) and devices without an
  address have nothing to load; `status` skips them.
- **Download state of the bus side** (couplers' filter tables depend on other
  devices): covered by the digests, see above.

### 6. Work

1. `knx_ops::loaded`: digests from `Prepared`, read and write
   `loaded/<ia>.yaml` through the store (a new file family next to
   `devices/`, same lock and atomic writes).
2. Record in `download::send` (CLI and rpc job) and in `prog-ia`; move it in
   `assign`, drop it in `rm`.
3. `knxcfg status`, `download --changed`.
4. `read` records on a match; `loaded accept`.
5. rpc `project.get` field, web UI badge.
6. Tests: knx-sim (`docs/sim-plan.md`) can check that the digests recorded
   after a simulated download equal those of a `read` of the simulated device.

Steps 1 to 4 make it useful from the CLI; 5 and 6 follow.

## Open questions

1. Commit `loaded/` (proposed), or keep it per host and out of git?
2. Seed from ETS's flags at import (`--loaded-from-ets`), or only by `read`?
3. Name: `loaded/`, `state/` or `downloads/`?
4. Should `download --send` refuse to load over a device whose serial number
   differs from the recorded one (a swapped device), or only warn?
