# Download tracking

What is loaded in each device is kept in `state/<ia>.yaml`, next to the
configuration and committed with it. `knxcfg status` compares it with what
the project would load now.

## The problem

Before, knxcfg did not know what is loaded in a device. `knxcfg download --send`
wrote nothing back, the import dropped ETS's download state on purpose
(`docs/knxproj-format.md`, "Not imported"), and `knxcfg read <ia>` told the
truth for one device, with the bus attached, and kept no record.

So nothing answered "which devices need a download?" after a few edits, a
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

## `state/<ia>.yaml`

```yaml
ia: 1.1.100
source: download          # download, partial-download, read-back, ets, prog-ia
at: 2026-12-25T14:02:11Z  # UTC
by: knxcfg 0.1.0          # or ETS
commit: c34286f           # the project's git commit, if it is a repository
dirty: true               # it had uncommitted changes (outside state/)
address: true             # the device has its individual address
serial_number: 0083:12345678
application: M-0083_A-0023-39-4FE7
image: 45f1233186558b58   # digest of the complete download
parameters: 3c0e5a9d1b2f7781  # digest of the partial download, if the application has one
tables: 9d221d77b4ead165  # digest of address, association and group object tables, filter table
```

The digests are the first 16 hex digits of a SHA-1 over what a download
writes (its plan, every octet and property), not over the YAML files. A
knxprod update, an encoder change in knxcfg, or other devices' links
changing a coupler's filter table all show. The plans do not hold the
device's own address (the group address table writes `00 00` for it), so a
new address alone changes no digest.

Who writes it:

| Command | What it records |
|---|---|
| `download --send`, rpc `download.start` | after the last step: all digests (`download`); a partial download only `parameters`, and `image` if application and tables are the project's (`partial-download`) |
| a download that stops after it loaded something | `incomplete: true`, no digests: the device needs a full download |
| `read <ia>` that matches the project, or `read --save`, rpc `readback.*` | all digests (`read-back`) |
| `prog-ia <ia>` | `address: true`, with `--serial` also the serial number; a different serial number than recorded starts the record anew |
| `assign <old> <new>` | moves the file to `<new>`, `address: false` |
| `rm <ia>` | removes it |
| `import` | from ETS's flags, see below |

Devices without an application program (power supplies) have no state.

## `knxcfg status`

Builds every device's download (2.6 s for the 67 devices of Haus) and
compares the digests:

```
1.1.13    full download (application not loaded)  [ets 2026-06-04T20:01:53Z, ETS]
1.2.37    full download (never downloaded)
1.2.100   partial download (parameters)  [download 2026-12-25T14:02:11Z (c34286f), knxcfg 0.1.0]
51 of 67 device(s) up to date
```

Exit status 1 when any device is due. A partial download is offered when
only the parameters differ and the application has one; tables, application
or an unknown state need a full one. An image that differs while tables and
parameters do not means the knxprod or knxcfg's encoding changed: shown as
`application`, a full download.

`knxcfg download --changed` lists those devices (dry run);
`download --changed --send` loads them, partial where it can, and goes on
after a device fails. rpc `state.get` gives the same per device; the web UI
shows a badge in the device list (D full, P partial, A address only, ! no
download can be built).

## Another device at the address

After connecting, a download reads the device's serial number
(`PID_SERIAL_NUMBER`). When it is not the one recorded in `state/`, or else
in the project (`DeviceRef::serial_number`), it warns and loads nothing.
`--force` (rpc `force: true`, the web UI's "Download anyway") loads it and
records the new serial number.

## From ETS

`import` takes the state from ETS's flags by default and replaces `state/`
with it. A flag ETS sets means it loaded that part of the configuration it
has; ETS clears it when the project changes. So each part ETS marks loaded
gets the digest of the imported configuration:

| ETS | state |
|---|---|
| `IndividualAddressLoaded` | `address` |
| `ApplicationProgramLoaded` | `application` |
| `CommunicationPartLoaded` | `tables` |
| `ParametersLoaded` | `parameters` |
| all of these and `MediumConfigLoaded` | `image` |
| `LastDownload`, `SerialNumber` | `at`, `serial_number` |

The flags are only as good as the file: an ETS project checked in from an
old copy rolls them back (above). `import --no-ets-flags` keeps knxcfg's own
`state/` instead, for the devices still there with the same serial number;
use it when re-importing a project knxcfg exported, since ETS knows nothing
of knxcfg's downloads.

ETS's `LoadedImage` would be exact without the bus; its layout is not known
yet, so it is not used.

## Git

`state/` is committed with the project, one file per device: another host
sees what this one loaded, two hosts downloading different devices merge
cleanly, and `git log state/` is the download history. A download records
the commit it was made from, and whether the work tree had other changes.
