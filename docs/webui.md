# Web UI

A browser front end for a knxcfg project, for the phone as well as the
desktop: group addresses, devices with their parameter forms and group
objects, download and read-back. It is a set of static files (`webui/www/`)
that talk to `knxcfg rpc` (`docs/rpc.md`) over a WebSocket. There is no
web server in knxcfg: `websocketd` serves the files and starts one
`knxcfg rpc` per browser connection.

```
browser ──WebSocket──> websocketd ──stdin/stdout──> knxcfg -C <project> rpc
                           │                         (one per connection)
                           └─ serves webui/www/
```

## Running it

```sh
apt install websocketd
webui/serve.sh ~/haus            # http://127.0.0.1:8080/
```

| variable | default | |
|---|---|---|
| `PORT` | `8080` | |
| `ADDRESS` | `127.0.0.1` | where websocketd listens |
| `KNXCFG` | `knxcfg` from `PATH` | e.g. `target/release/knxcfg` |
| `KNXCFG_INTERFACE` | (the only KNX USB interface) | default bus interface, e.g. `192.168.1.10` |

Options after `--` go to `knxcfg rpc`. The interface can also be set per
browser on the Bus page; it is kept in that browser.

### From the phone or another computer

serve.sh listens on localhost only, and websocketd accepts WebSocket
connections only from pages it served itself (`--origin=same`). There is no
login: anyone who can reach the port can change the project and download to
devices. To reach it from elsewhere, forward the port over SSH:

```sh
ssh -L 8080:localhost:8080 host-with-the-project
```

and open `http://localhost:8080/`. On a trusted home network,
`ADDRESS=0.0.0.0 webui/serve.sh ~/haus` works too.

On a phone the page can be added to the home screen (it has a web app
manifest) and then opens without browser chrome.

## Several tabs, the CLI and git

Every connection has its own `knxcfg rpc`. They share nothing but the
project files, which each change reads, checks and writes under the
project lock (`.knxcfg.lock`, the same lock the CLI takes). When the files
change, from another tab, a CLI command or a `git checkout`, every open
page is told within a second and reloads. A change made from a page that
had not caught up yet is refused (`conflict`), the page reloads and you
decide again; nothing is overwritten unseen.

Working on the same project from different hosts means separate git
clones, merged with git as usual.

## What it does

* **Group addresses**: list by range, search, add, rename, set the
  datapoint type and "unfiltered", delete (with its links after asking),
  see which group objects are linked.
* **Devices**: list by line, add from the products in `vendor/` and the
  global store, rename, remove. A device shows its parameter pages as
  knxcfg's form engine evaluates them; a change is saved at once and
  fields a choice hides or shows update. The group objects tab shows the
  flags, the links (tap one to open its address, make it the sending one or
  unlink it) and links new ones.
* **Download** with progress and cancel, **read back** with a diff against
  the project and the option to take the device's configuration.
* **Bus**: the interface, the mask version of a device, programming an
  individual address (programming button or serial number).

Import and export of ETS projects and of product files stay in the CLI.

## Files

| file | |
|---|---|
| `webui/www/index.html` | the page |
| `webui/www/app.js` | everything else: protocol, views, sheets (no libraries, no build step) |
| `webui/www/app.css` | phone first; from 900px a sidebar, list and detail side by side |
| `webui/www/manifest.webmanifest`, `icon.svg` | home screen app |
| `webui/serve.sh` | starts websocketd |

The page uses Inter and JetBrains Mono if they are installed and falls back
to system fonts; it loads nothing from the internet.
