# `knxcfg rpc`: the JSON protocol

`knxcfg -C <project> rpc` reads requests from stdin and writes responses
and events to stdout, one JSON object per line. It is how the web UI
(`docs/webui.md`) talks to knxcfg: `websocketd` starts one `knxcfg rpc` per
browser connection and passes WebSocket messages through as lines. Anything
else that can start a process can use it too.

Each process serves one project. Changes go through the same project lock
as the CLI (`.knxcfg.lock` in the project directory), so several rpc
processes and CLI commands can work on the same project at the same time;
each change reads the project, checks it and writes it while holding the
lock. Nothing is cached between requests except parsed product data.

## Messages

Request:

```json
{"id": 1, "method": "group.add", "params": {"ga": "1/2/3", "name": "Kitchen light"}}
```

`id` is any JSON value; the response carries it back. `params` may be left
out when a method takes none.

Response, either:

```json
{"id": 1, "result": {...}}
{"id": 1, "error": {"code": "conflict", "message": "groups.yaml changed since it was read; reload and try again"}}
```

Event (no `id`):

```json
{"event": "changed", "rev": "3f2a9c01d4e5b677"}
```

Requests are answered in order. Bus operations run as **jobs** in the
background: the request is answered at once with a job id, and the job
reports with events until it ends (see [Jobs](#jobs)).

Addresses are strings: `"1.1.5"` for devices, `"1/2/3"` for group
addresses. Parameter keys are the short forms the project files use
(`P-12`, `MD-1_M-2_MI-1/P-3`).

## Errors

| code | meaning |
|---|---|
| `parse_error` | the line is not a JSON object |
| `unknown_method` | no such method |
| `invalid_params` | a parameter is missing or has the wrong type |
| `conflict` | a file changed since the client read it (see [Revisions](#revisions)); reload and decide again |
| `busy` | a job is already running; one at a time per process |
| `cancelled` | the job was cancelled |
| `failed` | anything else; `message` says what, in the same words as the CLI |

## Revisions

Every project file has a revision: 16 hex digits of its SHA-1. `project.get`
returns them all in `revs` (keyed by path within the project, such as
`groups.yaml` or `devices/1.1.5.yaml`) and their combination as `rev`.

A changing request may carry `"rev"`: the revision the client last saw of
the file the change is about. If that file has changed since, the request
fails with `conflict` and nothing is written. Leave `rev` out to apply the
change to whatever is on disk (as the CLI does). An empty string means the
file must not exist yet.

| methods | file `rev` refers to |
|---|---|
| `group.*` | `groups.yaml` |
| `device.add`, `device.remove`, `device.update`, `device.assign` | `topology.yaml` |
| `device.set`, `link.*`, `object.*`, `readback.save` | `devices/<ia>.yaml` |

A successful change returns `"rev"`, the project's revision afterwards.

## Events

| event | fields | when |
|---|---|---|
| `changed` | `rev` | the project's files changed on disk: by this process, another rpc process, the CLI or `git checkout`. Compare `rev` with the one you have and reload if it differs. Checked once a second. |
| `progress` | `job`, `step`, `total`, `text` | a job made progress. `step` counts from 1; `total` is 0 when unknown. |
| `log` | `job`, `text` | a job's line of output that is not a step |
| `done` | `job`, `result` | a job finished; `result` as the method describes |
| `failed` | `job`, `error` (`{code, message}`) | a job failed or was cancelled |

## Methods

### `hello`

→ `{"version": "0.1.0", "protocol": 1, "project": "/home/me/haus", "name": "Haus", "rev": "..."}`

Send it first: `protocol` changes when a method changes incompatibly.

### `project.get`

→
```json
{
  "rev": "...", "revs": {"knx.yaml": "...", "groups.yaml": "...", ...},
  "name": "Haus",
  "groups": [{"ga": "1/2/3", "name": "Kitchen light", "dpt": "DPST-1-1",
              "unfiltered": false, "description": null, "comment": null,
              "links": [{"ia": "1.1.5", "object": 3, "send": true}]}],
  "ranges": [{"start": "1/0/0", "end": "1/7/255", "name": "Lighting", "ranges": [...]}],
  "topology": [{"area": 1, "line": 1, "name": "Line 1", "medium": "TP",
                "devices": ["1.1.5", "1.1.6"]}],
  "devices": [{"ia": "1.1.5", "name": "Actuator kitchen", "hardware": "M-0083_H-...",
               "application": true, "description": null, "comment": null, "links": 12}],
  "unassigned": [{"id": "DI-46", "name": "KNX-40E-1280 Power Supply", "hardware": "M-0162_H-..._HP",
                  "line": null, "knxprod": "vendor/...", "product": "M-0162_H-..."}]
}
```

Everything a list view needs, without product data (so it is fast).
`application` is false for hardware without an application program (a power
supply): `device.get` refuses it, there is nothing to configure. `unassigned`
are the devices without an address (`unassigned.yaml`).

### `device.get` `{ia, lang?}`

The device with its product data: the parameter form, evaluated with the
stored values, and the group objects.

→
```json
{
  "ia": "1.1.5", "name": "...", "product": "AKU-1616.03", "application": "...",
  "rev": "<rev of devices/1.1.5.yaml>",
  "pages": [{"title": "General", "sections": [{"title": null, "fields": [
      {"id": "P-12", "label": "Delay", "value": "5", "enabled": true,
       "kind": "number", "min": "0", "max": "255", "unit": "s"},
      {"id": "P-13", "label": "Mode", "value": "1", "enabled": true,
       "kind": "enum", "options": [{"value": "0", "label": "Off"}, {"value": "1", "label": "On"}]},
      {"id": "P-14", "label": "Lock", "value": "0", "enabled": true,
       "kind": "checkbox", "off": {"value": "0", "label": "no"}, "on": {"value": "1", "label": "yes"}},
      {"id": "P-15", "label": "Name", "value": "", "enabled": true, "kind": "text"}]}]}],
  "objects": [{"number": 3, "text": "Switch", "function_text": "Channel A", "dpt": "DPST-1-1",
               "size": "1 Bit", "active": true,
               "flags": {"communication": true, "read": false, "write": true, "transmit": false,
                         "update": false, "read_on_init": false},
               "priority": "low",
               "links": [{"ga": "1/2/3", "send": true}]}]
}
```

`id` is the key to send to `device.set`. `flags` and `priority` are what
the device gets: the product's, with the project's settings applied. A
link's `send` says whether the object sends on that address: on the one
`link.add` marked with `send`, or else on its lowest address (also in
`project.get`).
Inactive objects are listed with `active: false` only if they have links.

### Changes

Each returns `{"rev": ..., "warnings": [...]}` plus what is listed.

| method | params | also returns |
|---|---|---|
| `group.add` | `ga`, `name?`, `dpt?` | `ga` |
| `group.update` | `ga`, `name?`, `dpt?`, `unfiltered?`, `description?`, `comment?` (`""` clears) | `ga` |
| `group.remove` | `ga`, `force?` (also remove its links) | `ga`, `removed_links` |
| `device.add` | `h2p`, `ia`, `name?` | `ia`, `product` |
| `device.remove` | `ia` (or the id of a device without one) | `ia` |
| `device.update` | `ia`, `name?`, `description?`, `comment?` | `ia` |
| `device.assign` | `ia` (or the id of a device without one), `to`: the new address, configuration kept | `ia` (the new one) |
| `device.set` | `ia`, `values` (`{"P-12": "5", ...}`, applied in order, all or none) | `ia`, `set` (`[{param, value, is_default}]`) |
| `link.add` | `ia`, `object`, `ga`, `send?` | |
| `link.remove` | `ia`, `object`, `ga` | |
| `object.set` | `ia`, `object`, `setting`, `value` (as `knxcfg object-set`) | `stored` |
| `object.texts` | `ia`, `object`, `text?`, `function_text?`, `dpt?` | |

### `state.get`

What each device with an application needs (`knxcfg status`,
`docs/download-tracking.md`): `{"devices": [{"ia", "name", "download":
"none"|"partial"|"full", "reasons": [...], "address", "up_to_date", "state"?:
<state/<ia>.yaml>}]}`, or `"error"` instead of `download` when no download can
be built. `state/` changes are no edits: they do not change `rev`.

### `catalog.list`

→ `{"products": [{"h2p": "...", "name": "...", "order_number": "...", "manufacturer": "M-0083", "knxprod": "vendor/x.knxprod", "store": "vendor"}]}`

The products `device.add` can use: the project's `vendor/` and the global
store.

### Jobs

| method | params | `done` result |
|---|---|---|
| `download.start` | `ia`, `partial?`, `force?` (another serial number), `interface?` | `{"ia"}`; records `state/<ia>.yaml` |
| `readback.start` | `ia`, `interface?` | `{"ia", "matches", "diff": ["- ...", "+ ..."], "warnings", "without_memory"}` |
| `device_info.start` | `ia`, `interface?` | `{"ia", "mask": "07B0"}` |
| `go_read.start` | `ia`, `object`, `interface?` | `{"ia", "object", "value", "status", "config"}` |
| `prog_ia.start` | `ia`, `serial?`, `wait?` (seconds, default 60), `interface?` | `{"ia", "summary"}` |

→ `{"job": 4, "total": 31}` (`total` as in the `progress` events; 0 when
unknown)

`interface` is as in the CLI: a KNXnet/IP tunnelling server
(`192.168.1.10`, `192.168.1.10:3671`) or a `/dev/hidrawN`; left out, the
only KNX USB interface. The default for the process is `--interface` of
`knxcfg rpc`.

A download is prepared (image, plan, consistency check) before the job
starts, so errors in the configuration come back as the request's error,
not as a `failed` event.

### `readback.save` `{job, rev?}`

Store what the read-back job read as the device's configuration.
→ `{"rev": ...}`

### `job.cancel` `{job}`

→ `{}`. A download stops before its next step and fails with `cancelled`;
the device is then not fully loaded and needs another download. Other jobs
are short and run to the end; their result is dropped and they fail with
`cancelled`.

## Example

```
→ {"id":1,"method":"hello"}
← {"id":1,"result":{"version":"0.1.0","protocol":1,"project":"/home/me/haus","name":"Haus","rev":"9c1e..."}}
→ {"id":2,"method":"download.start","params":{"ia":"1.1.5","interface":"192.168.1.10"}}
← {"id":2,"result":{"job":1,"total":31}}
← {"event":"progress","job":1,"step":1,"total":31,"text":"connected, mask 0705h"}
← ...
← {"event":"done","job":1,"result":{"ia":"1.1.5"}}
```
