// knxcfg web UI: speaks the JSON-line protocol of `knxcfg rpc`
// (docs/rpc.md) over a WebSocket. websocketd starts one `knxcfg rpc` per
// connection, so every tab has its own process; the project files are the
// only shared state.
"use strict";

// --- connection --------------------------------------------------------------

const rpc = {
  ws: null,
  nextId: 1,
  pending: new Map(),
  connected: false,
};

function connect() {
  const url = (location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/";
  const ws = new WebSocket(url);
  rpc.ws = ws;
  setStatus("wait", "Connecting…", "");
  ws.onopen = async () => {
    rpc.connected = true;
    try {
      const hello = await call("hello");
      state.hello = hello;
      $("#project-name").textContent = hello.name || "Project";
      document.title = (hello.name || "Project") + " · knxcfg";
      setStatus("ok", "Connected", hello.project);
      await reload();
    } catch (e) {
      showError(e);
    }
  };
  ws.onmessage = (m) => {
    let msg;
    try { msg = JSON.parse(m.data); } catch { return; }
    if (msg.event) return onEvent(msg);
    const p = rpc.pending.get(msg.id);
    if (!p) return;
    rpc.pending.delete(msg.id);
    if (msg.error) p.reject(msg.error); else p.resolve(msg.result);
  };
  ws.onclose = () => {
    rpc.connected = false;
    for (const p of rpc.pending.values()) p.reject({ code: "failed", message: "connection lost" });
    rpc.pending.clear();
    setStatus("bad", "Disconnected", "retrying…");
    setTimeout(connect, 2000);
  };
}

function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    if (!rpc.connected) return reject({ code: "failed", message: "not connected" });
    const id = rpc.nextId++;
    rpc.pending.set(id, { resolve, reject });
    rpc.ws.send(JSON.stringify({ id, method, params }));
  });
}

function onEvent(ev) {
  if (ev.event === "changed") {
    if (!state.project || ev.rev !== state.project.rev) reload();
    return;
  }
  if (state.job && ev.job === state.job.id) state.job.onEvent(ev);
}

// --- state -------------------------------------------------------------------

const state = {
  hello: null,
  project: null,
  device: null,        // device.get of the open device
  route: { view: "groups", id: null },
  deviceTab: "params",
  devicePage: 0,
  search: { groups: "", devices: "" },
  job: null,
  interface: localStorage.getItem("knxcfg.interface") || "",
};

async function reload() {
  try {
    state.project = await call("project.get");
    await loadStatus();
    if (state.route.view === "devices" && state.route.id) await loadDevice(state.route.id, true);
    render();
  } catch (e) {
    showError(e);
  }
}

// What each device needs (state.get): ia -> entry.
async function loadStatus() {
  try {
    const r = await call("state.get");
    state.status = new Map(r.devices.map((d) => [d.ia, d]));
  } catch (e) {
    state.status = new Map();
  }
}

// A badge for a device that needs a download or its address.
function statusBadge(ia) {
  const s = state.status && state.status.get(ia);
  if (!s || s.up_to_date) return null;
  if (s.error) return h("span.due.bad", { title: s.error }, "!");
  const what = [];
  if (s.download !== "none") what.push(s.download + " download: " + s.reasons.join(", "));
  if (!s.address && s.state) what.push("address (prog-ia)");
  const last = s.state ? "\nlast: " + s.state.source + " " + s.state.at : "";
  return h("span.due", { title: what.join("; ") + last }, s.download === "partial" ? "P" : s.download === "full" ? "D" : "A");
}

async function loadDevice(ia, quiet) {
  try {
    state.device = await call("device.get", { ia });
  } catch (e) {
    state.device = { ia, error: e.message };
    if (!quiet) showError(e);
  }
}

/// A change: adds the revision of the file it is about, reloads afterwards.
async function change(method, params, file) {
  const rev = file && state.project && state.project.revs ? state.project.revs[file] : undefined;
  if (rev !== undefined && params.rev === undefined) params.rev = rev;
  try {
    const result = await call(method, params);
    for (const w of result.warnings || []) toast(w, "warn");
    await reload();
    return result;
  } catch (e) {
    if (e.code === "conflict") {
      toast("Changed elsewhere in the meantime; reloaded. Please check and try again.", "warn");
      await reload();
    } else {
      showError(e);
    }
    return null;
  }
}

const groupsFile = "groups.yaml";
const topologyFile = "topology.yaml";
const deviceFile = (ia) => "devices/" + ia + ".yaml";

// --- routing -----------------------------------------------------------------

function parseRoute() {
  const parts = location.hash.replace(/^#\/?/, "").split("/").filter(Boolean);
  const view = ["groups", "devices", "bus"].includes(parts[0]) ? parts[0] : "groups";
  const id = parts.length > 1 ? decodeURIComponent(parts.slice(1).join("/")) : null;
  return { view, id };
}

async function onRoute() {
  if (!$("#sheet").hidden && !state.job) closeSheet();
  const old = state.route;
  state.route = parseRoute();
  if (state.route.view === "devices" && state.route.id) {
    if (old.id !== state.route.id) { state.deviceTab = "params"; state.devicePage = 0; }
    if (state.project) await loadDevice(state.route.id);
  } else {
    state.device = null;
  }
  render();
}

function go(view, id) {
  location.hash = "#/" + view + (id ? "/" + id : "");
}

// --- DOM helpers -------------------------------------------------------------

const $ = (s) => document.querySelector(s);

/// h("div.a.b", {attrs, on: {click}}, children...)
function h(tag, props, ...children) {
  const [name, ...classes] = tag.split(".");
  const el = document.createElement(name || "div");
  if (classes.length) el.className = classes.join(" ");
  if (props && (typeof props !== "object" || props instanceof Node || Array.isArray(props))) {
    children.unshift(props);
    props = null;
  }
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "on") for (const [ev, fn] of Object.entries(v)) el.addEventListener(ev, fn);
    else if (k === "value") el.value = v;
    else if (k === "checked") el.checked = !!v;
    else if (k === "text") el.textContent = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat(Infinity)) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

function icon(path) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const p = document.createElementNS(ns, "path");
  p.setAttribute("d", path);
  svg.append(p);
  return svg;
}
const ICON = {
  back: "M15 6l-6 6 6 6",
  search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM20 20l-4-4",
  download: "M12 4v11M7 10l5 5 5-5M5 20h14",
  edit: "M4 20h4L19 9l-4-4L4 16v4zM14 6l4 4",
};

function setStatus(kind, text, detail) {
  const dot = $("#status-dot");
  dot.className = "dot" + (kind === "ok" ? " ok" : kind === "bad" ? " bad" : "");
  $("#status-text").textContent = text;
  $("#status-detail").textContent = detail || "";
}

function toast(text, kind) {
  const t = h("div.toast" + (kind ? "." + kind : ""), text);
  $("#toasts").append(t);
  setTimeout(() => t.remove(), kind === "error" ? 8000 : 4500);
}

function showError(e) {
  toast(e && e.message ? e.message : String(e), "error");
}

// --- sheet -------------------------------------------------------------------

let sheetClose = null;

function openSheet(content, onClose) {
  const sheet = $("#sheet");
  sheet.replaceChildren(...[content].flat());
  sheet.hidden = false;
  $("#sheet-backdrop").hidden = false;
  sheetClose = onClose || null;
  const first = sheet.querySelector("input, select, button");
  if (first) first.focus();
}

function closeSheet() {
  $("#sheet").hidden = true;
  $("#sheet-backdrop").hidden = true;
  $("#sheet").replaceChildren();
  const f = sheetClose;
  sheetClose = null;
  if (f) f();
}

// --- addresses ---------------------------------------------------------------

function gaNumber(ga) {
  const [a, b, c] = ga.split("/").map(Number);
  return (a << 11) | (b << 8) | c;
}

/// The names of the ranges a group address is in, outermost first.
function rangePath(ga, ranges) {
  const n = gaNumber(ga);
  for (const r of ranges || []) {
    if (n >= gaNumber(r.start) && n <= gaNumber(r.end)) {
      return [r, ...rangePath(ga, r.ranges)];
    }
  }
  return [];
}

function groupHeading(ga) {
  const path = rangePath(ga, state.project.ranges);
  if (path.length) {
    const last = path[path.length - 1];
    const [a, b] = last.start.split("/");
    const prefix = path.length > 1 ? a + "/" + b : a;
    return { key: last.start + "-" + last.end, title: prefix + " · " + path.map((r) => r.name).join(" · ") };
  }
  const [a, b] = ga.split("/");
  return { key: a + "/" + b, title: a + "/" + b };
}

function deviceName(ia) {
  const d = state.project && state.project.devices.find((x) => x.ia === ia);
  return d ? d.name : ia;
}

const DPTS = [
  ["DPST-1-1", "1.001 Switch"], ["DPST-1-2", "1.002 Boolean"], ["DPST-1-3", "1.003 Enable"],
  ["DPST-1-7", "1.007 Step"], ["DPST-1-8", "1.008 Up/Down"], ["DPST-1-9", "1.009 Open/Close"],
  ["DPST-1-10", "1.010 Start"], ["DPST-1-11", "1.011 State"], ["DPST-1-17", "1.017 Trigger"],
  ["DPST-1-18", "1.018 Occupancy"], ["DPST-1-19", "1.019 Window/Door"],
  ["DPST-3-7", "3.007 Dimming"], ["DPST-3-8", "3.008 Blinds"],
  ["DPST-5-1", "5.001 Percentage"], ["DPST-5-3", "5.003 Angle"], ["DPST-5-10", "5.010 Counter"],
  ["DPST-7-1", "7.001 Pulses"], ["DPST-9-1", "9.001 Temperature"], ["DPST-9-4", "9.004 Lux"],
  ["DPST-9-7", "9.007 Humidity"], ["DPST-10-1", "10.001 Time of day"], ["DPST-11-1", "11.001 Date"],
  ["DPST-12-1", "12.001 Counter"], ["DPST-13-10", "13.010 Active energy (Wh)"],
  ["DPST-14-56", "14.056 Power (W)"], ["DPST-16-0", "16.000 Text"], ["DPST-17-1", "17.001 Scene"],
  ["DPST-18-1", "18.001 Scene control"], ["DPST-20-102", "20.102 HVAC mode"],
];

function dptLabel(dpt) {
  if (!dpt) return "";
  const known = DPTS.find(([id]) => id === dpt);
  if (known) return known[1];
  const m = /^DPS?T-(\d+)(?:-(\d+))?$/.exec(dpt);
  if (!m) return dpt;
  return m[2] === undefined ? m[1] + ".xxx" : m[1] + "." + m[2].padStart(3, "0");
}

// --- render ------------------------------------------------------------------

function render() {
  const app = $("#app");
  const { view, id } = state.route;
  app.dataset.view = view;
  app.classList.toggle("has-detail", !!id);
  for (const a of document.querySelectorAll("[data-nav]")) {
    if (a.dataset.nav === view) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
  }
  if (!state.project) return;
  renderList();
  renderDetail();
}

let listView = null;

function renderList() {
  const pane = $("#list-pane");
  const view = state.route.view;
  if (view === "bus") {
    listView = "bus";
    pane.replaceChildren(busPage());
    return;
  }
  // Keep the head (and the search field's focus) while typing.
  if (listView !== view || !pane.querySelector(".scroll")) {
    listView = view;
    const title = view === "groups" ? "Group addresses" : "Devices";
    const add = view === "groups"
      ? h("button.btn.primary", { on: { click: addGroupSheet } }, "+ Add address")
      : h("button.btn.primary", { on: { click: addDeviceSheet } }, "+ Add device");
    const search = h("input", {
      type: "search",
      "aria-label": "Search",
      placeholder: view === "groups" ? "Search name, address or DPT" : "Search name or address",
      value: state.search[view],
      on: { input: (e) => { state.search[view] = e.target.value; renderRows(); } },
    });
    const head = h("div.pane-head",
      h("div.pane-title", h("h1", title), add),
      h("label.search", icon(ICON.search), search));
    const cols = view === "groups"
      ? h("div.list-head", h("span", "Address"), h("span", "Name"), h("span", "DPT"), h("span", "Links"))
      : h("div.list-head", h("span", "Address"), h("span", "Name"), h("span", "Description"), h("span", "Links"));
    pane.replaceChildren(head, cols, h("div.scroll"));
  }
  renderRows();
}

function renderRows() {
  const scroll = $("#list-pane .scroll");
  if (!scroll) return;
  const view = state.route.view;
  const q = state.search[view].trim().toLowerCase();
  const rows = [];
  if (view === "groups") {
    let lastKey = null;
    const groups = state.project.groups.filter((g) =>
      !q || g.ga.includes(q) || g.name.toLowerCase().includes(q) || dptLabel(g.dpt).toLowerCase().includes(q));
    for (const g of groups) {
      const head = groupHeading(g.ga);
      if (head.key !== lastKey) { rows.push(h("div.group-head", head.title)); lastKey = head.key; }
      rows.push(h("a.row.wide", {
        href: "#/groups/" + g.ga,
        "aria-current": state.route.id === g.ga ? "true" : null,
      },
        h("span.addr", g.ga),
        h("span.name", g.name),
        h("span.sub", dptLabel(g.dpt) || "–"),
        h("span.count" + (g.links.length ? "" : ".zero"), String(g.links.length))));
    }
    if (!groups.length) rows.push(h("div.empty", q ? "Nothing matches." : "No group addresses yet."));
  } else {
    const lines = state.project.topology;
    let any = false;
    for (const line of lines) {
      const devs = line.devices
        .map((ia) => state.project.devices.find((d) => d.ia === ia))
        .filter((d) => d && (!q || d.ia.includes(q) || d.name.toLowerCase().includes(q)));
      if (!devs.length) continue;
      any = true;
      rows.push(h("div.group-head", line.area + "." + line.line + " · " + line.name));
      for (const d of devs) {
        rows.push(h("a.row.wide", {
          href: "#/devices/" + d.ia,
          "aria-current": state.route.id === d.ia ? "true" : null,
        },
          h("span.addr", d.ia),
          h("span.name", d.name, statusBadge(d.ia)),
          h("span.sub", d.description || ""),
          h("span.count" + (d.links ? "" : ".zero"), String(d.links))));
      }
    }
    if (!any) rows.push(h("div.empty", q ? "Nothing matches." : "No devices yet."));
  }
  scroll.replaceChildren(...rows);
}

function renderDetail() {
  const pane = $("#detail-pane");
  const { view, id } = state.route;
  const keep = pane.querySelector(".detail-body");
  const scrollTop = keep && pane.dataset.for === view + ":" + id ? keep.scrollTop : 0;
  let content;
  if (view === "groups" && id) content = groupDetail(id);
  else if (view === "devices" && id) content = deviceDetail(id);
  else content = h("div.placeholder", view === "bus" ? "" : "Select an entry on the left.");
  pane.replaceChildren(...[content].flat());
  pane.dataset.for = view + ":" + id;
  const body = pane.querySelector(".detail-body");
  if (body) body.scrollTop = scrollTop;
}

function backButton(view) {
  return h("button.icon-btn.back", { "aria-label": "Back", on: { click: () => go(view) } }, icon(ICON.back));
}

// --- group detail --------------------------------------------------------------

function groupDetail(ga) {
  const g = state.project.groups.find((x) => x.ga === ga);
  if (!g) return h("div.placeholder", ga + " does not exist (any more).");
  const save = (field, value) => change("group.update", { ga, [field]: value }, groupsFile);
  const dptOptions = DPTS.some(([id]) => id === g.dpt) || !g.dpt ? DPTS : [[g.dpt, dptLabel(g.dpt)], ...DPTS];

  const form = h("div.form-grid.two",
    h("label.field.span", h("span", "Name"),
      h("input", { value: g.name, on: { change: (e) => save("name", e.target.value) } })),
    h("label.field", h("span", "Datapoint type"),
      h("select", { on: { change: (e) => save("dpt", e.target.value) } },
        h("option", { value: "", selected: !g.dpt }, "– none –"),
        dptOptions.map(([id, label]) => h("option", { value: id, selected: id === g.dpt }, label)))),
    h("label.check", { style: "align-self:end" },
      h("input", { type: "checkbox", checked: g.unfiltered, on: { change: (e) => save("unfiltered", e.target.checked) } }),
      "Pass all couplers (unfiltered)"),
    h("label.field.span", h("span", "Description"),
      h("textarea", { rows: 2, on: { change: (e) => save("description", e.target.value) } }, g.description || "")));

  const links = g.links.length
    ? h("div.links", g.links.map((l) =>
        h("div.link-row", { role: "link", tabindex: 0, on: { click: () => { state.deviceTab = "objects"; go("devices", l.ia); } } },
          h("span.mono", l.ia),
          h("span.what", h("span", "#" + l.object), h("span", deviceName(l.ia))),
          h("span.send" + (l.send ? ".on" : ""), l.send ? "sends" : "listens"))))
    : h("p.note", "No group object is linked. Link one from a device's group objects.");

  return [
    h("div.detail-head",
      h("div.detail-title", backButton("groups"),
        h("div", h("span.mono.detail-sub", { style: "color:var(--accent);font-size:14px" }, ga), h("h2", g.name)))),
    h("div.detail-body", form,
      h("h3.section-title", "Linked group objects"), links),
    h("div.detail-foot",
      h("button.btn.danger", { on: { click: () => removeGroup(g) } }, "Delete")),
  ];
}

async function removeGroup(g) {
  const n = g.links.length;
  const text = n
    ? `Delete ${g.ga} "${g.name}" and its ${n} link${n > 1 ? "s" : ""}?`
    : `Delete ${g.ga} "${g.name}"?`;
  if (!confirm(text)) return;
  const r = await change("group.remove", { ga: g.ga, force: n > 0 }, groupsFile);
  if (r) go("groups");
}

function addGroupSheet() {
  const ga = h("input", { placeholder: "1/2/3", inputmode: "numeric", autocomplete: "off" });
  const name = h("input", { placeholder: "Kitchen light" });
  const dpt = h("select", h("option", { value: "" }, "– none –"), DPTS.map(([id, l]) => h("option", { value: id }, l)));
  const submit = async (e) => {
    e.preventDefault();
    const params = { ga: ga.value.trim(), name: name.value.trim() || undefined, dpt: dpt.value || undefined };
    const r = await change("group.add", params, groupsFile);
    if (r) { closeSheet(); go("groups", r.ga); }
  };
  openSheet(h("form.form-grid", { on: { submit } },
    h("h2", "Add group address"),
    h("label.field", h("span", "Address"), ga),
    h("label.field", h("span", "Name"), name),
    h("label.field", h("span", "Datapoint type"), dpt),
    h("div.actions",
      h("button.btn", { type: "button", on: { click: closeSheet } }, "Cancel"),
      h("button.btn.primary", { type: "submit" }, "Add"))));
}

// --- device detail ---------------------------------------------------------------

function deviceDetail(ia) {
  const d = state.device;
  const listed = state.project.devices.find((x) => x.ia === ia);
  if (!listed) return h("div.placeholder", ia + " does not exist (any more).");
  const head = h("div.detail-head",
    h("div.detail-title", backButton("devices"),
      h("div", { style: "flex:1" },
        h("h1", listed.name),
        h("span.detail-sub", h("span.mono", ia), d && d.product ? " · " + d.product : "")),
      h("button.icon-btn", { "aria-label": "Device settings", on: { click: () => deviceSheet(listed) } }, icon(ICON.edit))),
    d && !d.error ? h("div.tabs", { role: "tablist" },
      h("button", { role: "tab", "aria-selected": String(state.deviceTab === "params"), on: { click: () => { state.deviceTab = "params"; renderDetail(); } } }, "Parameters"),
      h("button", { role: "tab", "aria-selected": String(state.deviceTab === "objects"), on: { click: () => { state.deviceTab = "objects"; renderDetail(); } } },
        "Group objects · " + d.objects.length)) : null);
  if (!d || d.ia !== ia) return [head, h("div.placeholder", "Loading…")];
  if (d.error) return [head, h("div.placeholder", d.error)];

  const foot = h("div.detail-foot",
    h("button.btn.big", { on: { click: () => startReadback(ia) }, disabled: !!state.job }, "Read back"),
    h("button.btn.big.primary.grow", { on: { click: () => startDownload(ia) }, disabled: !!state.job },
      icon(ICON.download), "Download to device"));

  if (state.deviceTab === "objects") return [head, h("div.detail-body", objectList(d)), foot];

  const pages = d.pages;
  if (state.devicePage >= pages.length) state.devicePage = 0;
  const chips = pages.length > 1
    ? h("div.chips", pages.map((p, i) =>
        h("button.chip", { "aria-pressed": String(i === state.devicePage), on: { click: () => { state.devicePage = i; renderDetail(); } } }, p.title || "Page " + (i + 1))))
    : null;
  const page = pages[state.devicePage];
  const body = h("div.detail-body",
    page ? page.sections.map((s) => s.fields.length ? h("section.card",
      s.title ? h("h3", s.title) : null,
      s.fields.map((f) => h("div.item", paramField(ia, f)))) : null) : h("p.note", "This application has no parameters."),
    h("p.note", "Saved to " + deviceFile(ia) + " as you change it. Fields a choice hides or shows update straight away."));
  return [head, chips, body, foot];
}

function paramField(ia, f) {
  const set = async (value) => {
    if (value === f.value) return;
    const r = await change("device.set", { ia, values: { [f.id]: value }, rev: state.device.rev }, null);
    if (!r) renderDetail();
  };
  const disabled = !f.enabled;
  switch (f.kind) {
    case "checkbox":
      return h("label.toggle",
        h("span", f.label),
        h("input", { type: "checkbox", checked: f.value === f.on.value, disabled,
          on: { change: (e) => set(e.target.checked ? f.on.value : f.off.value) } }),
        h("span.track"));
    case "enum":
      return h("label.field" + (disabled ? ".disabled" : ""), h("span", f.label),
        h("select", { disabled, on: { change: (e) => set(e.target.value) } },
          f.options.map((o) => h("option", { value: o.value, selected: o.value === f.value }, o.label)),
          f.options.some((o) => o.value === f.value) ? null : h("option", { value: f.value, selected: true }, f.value)));
    case "number": {
      const range = f.min !== null && f.max !== null ? f.min + "–" + f.max : "";
      const unit = [f.unit, range].filter(Boolean).join(" · ");
      const input = h("input", { value: f.value, inputmode: "decimal", disabled, on: { change: (e) => set(e.target.value.trim()) } });
      return h("label.field" + (disabled ? ".disabled" : ""), h("span", f.label),
        h("span.with-unit", input, unit ? h("span.unit", unit) : null));
    }
    default:
      return h("label.field" + (disabled ? ".disabled" : ""), h("span", f.label),
        h("input", { value: f.value, disabled, on: { change: (e) => set(e.target.value) } }));
  }
}

function flagString(fl) {
  return [["communication", "C"], ["read", "R"], ["write", "W"], ["transmit", "T"], ["update", "U"], ["read_on_init", "I"]]
    .map(([k, c]) => (fl[k] ? c : "-")).join("");
}

function objectList(d) {
  if (!d.objects.length) return h("p.note", "No group objects are active with these parameters.");
  return d.objects.map((o) => h("div.object" + (o.active ? "" : ".inactive"),
    h("div.object-head",
      h("span.num", "#" + o.number),
      h("span.name", [o.function_text, o.text].filter(Boolean).join(" · ") || "Object " + o.number,
        h("small", [dptLabel(o.dpt.split(" ")[0]), o.size, o.active ? null : "not active"].filter(Boolean).join(" · "))),
      h("span.flags", { title: "Communication, Read, Write, Transmit, Update, read on Init" }, flagString(o.flags))),
    h("div.object-links",
      o.links.map((l) => h("button.ga-chip" + (l.send ? ".send" : ""), {
        title: (state.project.groups.find((g) => g.ga === l.ga) || {}).name || "",
        on: { click: () => unlinkSheet(d, o, l) },
      }, l.ga + (l.send ? " send" : ""))),
      o.active ? h("button.btn.small.dashed", { on: { click: () => linkSheet(d, o) } }, "+ Link") : null)));
}

function linkSheet(d, o) {
  const groups = state.project.groups;
  if (!groups.length) return toast("Add a group address first.", "warn");
  const linked = new Set(o.links.map((l) => l.ga));
  const ga = h("select", groups.filter((g) => !linked.has(g.ga)).map((g) =>
    h("option", { value: g.ga }, g.ga + "  " + g.name + (g.dpt ? "  (" + dptLabel(g.dpt) + ")" : ""))));
  const send = h("input", { type: "checkbox", checked: o.links.length === 0 });
  const submit = async (e) => {
    e.preventDefault();
    const r = await change("link.add", { ia: d.ia, object: o.number, ga: ga.value, send: send.checked, rev: d.rev }, null);
    if (r) closeSheet();
  };
  openSheet(h("form.form-grid", { on: { submit } },
    h("h2", "Link #" + o.number + " " + ([o.function_text, o.text].filter(Boolean).join(" · "))),
    h("label.field", h("span", "Group address"), ga),
    h("label.check", send, "Sends to this address (the first link sends)"),
    h("div.actions",
      h("button.btn", { type: "button", on: { click: closeSheet } }, "Cancel"),
      h("button.btn.primary", { type: "submit" }, "Link"))));
}

function unlinkSheet(d, o, l) {
  const g = state.project.groups.find((x) => x.ga === l.ga);
  openSheet(h("div.form-grid",
    h("h2", l.ga + (g ? " " + g.name : "")),
    h("p.note", "Linked to #" + o.number + (l.send ? "; this object sends to it." : "; this object listens to it.")),
    h("div.actions",
      h("button.btn", { on: { click: () => { closeSheet(); go("groups", l.ga); } } }, "Open address"),
      l.send ? null : h("button.btn", { on: { click: async () => {
        const r = await change("link.add", { ia: d.ia, object: o.number, ga: l.ga, send: true, rev: d.rev }, null);
        if (r) closeSheet();
      } } }, "Make it send"),
      h("button.btn.danger", { on: { click: async () => {
        const r = await change("link.remove", { ia: d.ia, object: o.number, ga: l.ga, rev: d.rev }, null);
        if (r) closeSheet();
      } } }, "Unlink"))));
}

function deviceSheet(dev) {
  const name = h("input", { value: dev.name });
  const description = h("textarea", { rows: 2 }, dev.description || "");
  const submit = async (e) => {
    e.preventDefault();
    const r = await change("device.update", { ia: dev.ia, name: name.value, description: description.value }, topologyFile);
    if (r) closeSheet();
  };
  const remove = async () => {
    if (!confirm(`Remove ${dev.ia} "${dev.name}" and its configuration from the project?`)) return;
    const r = await change("device.remove", { ia: dev.ia }, topologyFile);
    if (r) { closeSheet(); go("devices"); }
  };
  openSheet(h("form.form-grid", { on: { submit } },
    h("h2", "Device " + dev.ia),
    h("label.field", h("span", "Name"), name),
    h("label.field", h("span", "Description"), description),
    h("div.actions",
      h("button.btn.danger", { type: "button", on: { click: remove } }, "Remove"),
      h("button.btn", { type: "button", on: { click: closeSheet } }, "Cancel"),
      h("button.btn.primary", { type: "submit" }, "Save"))));
}

async function addDeviceSheet() {
  let catalog;
  try { catalog = (await call("catalog.list")).products; } catch (e) { return showError(e); }
  if (!catalog.length) return toast("No products. Import a .knxprod with `knxcfg import-product <file>` first.", "warn");
  const product = h("select", catalog.map((p, i) => h("option", { value: i }, p.name + (p.order_number ? " (" + p.order_number + ")" : ""))));
  const ia = h("input", { value: nextFreeAddress(), inputmode: "decimal", autocomplete: "off" });
  const name = h("input", { placeholder: "as the product" });
  const submit = async (e) => {
    e.preventDefault();
    const p = catalog[Number(product.value)];
    const r = await change("device.add", { h2p: p.h2p, ia: ia.value.trim(), name: name.value.trim() || undefined }, topologyFile);
    if (r) { closeSheet(); go("devices", r.ia); }
  };
  openSheet(h("form.form-grid", { on: { submit } },
    h("h2", "Add device"),
    h("label.field", h("span", "Product"), product),
    h("label.field", h("span", "Individual address"), ia),
    h("label.field", h("span", "Name"), name),
    h("div.actions",
      h("button.btn", { type: "button", on: { click: closeSheet } }, "Cancel"),
      h("button.btn.primary", { type: "submit" }, "Add"))));
}

function nextFreeAddress() {
  const used = new Set(state.project.devices.map((d) => d.ia));
  const line = state.project.topology[0];
  const prefix = line ? line.area + "." + line.line + "." : "1.1.";
  for (let i = 1; i < 256; i++) if (!used.has(prefix + i)) return prefix + i;
  return prefix;
}

// --- jobs ----------------------------------------------------------------------

function jobParams(params) {
  if (state.interface) params.interface = state.interface;
  return params;
}

function setJob(job) {
  state.job = job;
  if (state.hello) {
    if (job) setStatus("ok", job.label, state.interface || "default interface");
    else setStatus("ok", "Connected", state.hello.project);
  }
  renderDetail();
}

async function startDownload(ia, force) {
  let started;
  try {
    started = await call("download.start", jobParams(force ? { ia, force: true } : { ia }));
  } catch (e) {
    return showError(e);
  }
  const total = started.total;
  const bar = h("div");
  const count = h("span", "0 / " + total);
  const pct = h("span", "0 %");
  const steps = h("ol.steps");
  const log = h("pre.log", { hidden: true });
  const close = h("button.btn", { hidden: true, on: { click: closeSheet } }, "Close");
  const cancel = h("button.btn.danger", { on: { click: () => call("job.cancel", { job: started.job }).catch(showError) } }, "Cancel");
  const toggle = h("button.btn", { on: { click: () => { log.hidden = !log.hidden; steps.hidden = !log.hidden; } } }, "Show log");
  const anyway = h("button.btn.danger", { hidden: true, on: { click: () => { closeSheet(); startDownload(ia, true); } } }, "Download anyway");
  const title = h("h2", "Downloading to " + ia);
  const sub = h("p.note", deviceName(ia) + " · keep the device on the bus until this is done.");
  let lastStep = 0;
  let current = null;
  const job = {
    id: started.job,
    label: "Downloading " + ia,
    onEvent(ev) {
      if (ev.event === "progress" || ev.event === "log") log.append(ev.text + "\n");
      if (ev.event === "progress") {
        if (ev.step !== lastStep) {
          if (current) current.className = "done";
          current = h("li.now", h("span", ev.text));
          steps.append(current);
          current.scrollIntoView({ block: "nearest" });
          lastStep = ev.step;
        } else if (current) {
          current.firstChild.textContent = ev.text;
        }
        bar.style.width = Math.round((100 * ev.step) / total) + "%";
        count.textContent = ev.step + " / " + total;
        pct.textContent = Math.round((100 * ev.step) / total) + " %";
        setStatus("ok", "Downloading " + ia + " · " + ev.step + "/" + total, state.interface || "default interface");
      } else if (ev.event === "done") {
        if (current) current.className = "done";
        bar.style.width = "100%";
        count.textContent = total + " / " + total;
        pct.textContent = "100 %";
        title.textContent = "Downloaded to " + ia;
        sub.textContent = "The device runs the configuration of the project.";
        finish();
      } else if (ev.event === "failed") {
        if (current) current.className = "bad";
        title.textContent = ev.error.code === "cancelled" ? "Download cancelled" : "Download failed";
        sub.textContent = ev.error.message;
        // Another device at the address: offer to load it anyway.
        if (/serial number .* the project has/.test(ev.error.message)) {
          anyway.hidden = false;
        }
        finish();
      }
    },
  };
  function finish() {
    cancel.hidden = true;
    close.hidden = false;
    setJob(null);
    loadStatus().then(render);
  }
  setJob(job);
  openSheet([title, sub,
    h("div.progress", bar), h("div.progress-text", count, pct),
    steps, log,
    h("div.actions", cancel, toggle, anyway, close)]);
}

async function startReadback(ia) {
  let started;
  try {
    started = await call("readback.start", jobParams({ ia }));
  } catch (e) {
    return showError(e);
  }
  const title = h("h2", "Reading " + ia);
  const sub = h("p.note", deviceName(ia));
  const log = h("pre.log");
  const actions = h("div.actions", h("button.btn", { on: { click: closeSheet } }, "Close"));
  const job = {
    id: started.job,
    label: "Reading " + ia,
    onEvent(ev) {
      if (ev.event === "log" || ev.event === "progress") log.append(ev.text + "\n");
      if (ev.event === "done") {
        setJob(null);
        loadStatus().then(render);
        const r = ev.result;
        for (const w of r.warnings) toast(w, "warn");
        if (r.matches) {
          title.textContent = ia + " matches the project";
          sub.textContent = "What the device has loaded is what the project says.";
          log.hidden = true;
          return;
        }
        title.textContent = ia + " differs from the project";
        sub.textContent = "Lines only in the project are marked -, lines only in the device +.";
        log.replaceChildren(...r.diff.map((l) => h("div." + (l.startsWith("-") ? "diff-del" : "diff-add"), l)));
        actions.prepend(h("button.btn.primary", { on: { click: async () => {
          const res = await change("readback.save", { job: started.job, rev: state.device && state.device.rev }, null);
          if (res) { closeSheet(); toast("Saved what was read to " + deviceFile(ia)); }
        } } }, "Take the device's"));
      } else if (ev.event === "failed") {
        setJob(null);
        title.textContent = "Read-back failed";
        sub.textContent = ev.error.message;
      }
    },
  };
  setJob(job);
  openSheet([title, sub, log, actions]);
}

// --- bus page ------------------------------------------------------------------

function busPage() {
  const iface = h("input", {
    value: state.interface,
    placeholder: "default of knxcfg rpc",
    autocomplete: "off",
    on: { change: (e) => {
      state.interface = e.target.value.trim();
      localStorage.setItem("knxcfg.interface", state.interface);
      toast(state.interface ? "Interface " + state.interface : "Default interface");
    } },
  });
  const out = h("pre.log", { hidden: true });
  const run = async (method, params, label) => {
    let started;
    try { started = await call(method, jobParams(params)); } catch (e) { return showError(e); }
    out.hidden = false;
    out.textContent = label + "…\n";
    setJob({
      id: started.job,
      label,
      onEvent(ev) {
        if (ev.event === "log" || ev.event === "progress") out.append(ev.text + "\n");
        if (ev.event === "done") {
          setJob(null);
          const r = ev.result;
          out.append(r.summary || (r.mask ? r.ia + ": mask version " + r.mask + "h" : JSON.stringify(r)) + "\n");
        } else if (ev.event === "failed") {
          setJob(null);
          out.append(ev.error.message + "\n");
        }
      },
    });
  };
  const infoIa = h("input", { placeholder: "1.1.5", inputmode: "decimal" });
  const progIa = h("input", { value: nextFreeAddress(), inputmode: "decimal" });
  const serial = h("input", { placeholder: "optional, e.g. 0083:1234ABCD" });
  return h("div.scroll",
    h("div.pane-head", h("div.pane-title", h("h1", "Bus"))),
    h("div.detail-body",
      h("section.card",
        h("h3", "Interface"),
        h("div.item", h("label.field", h("span", "KNXnet/IP address or /dev/hidrawN"), iface)),
        h("p.note", { style: "padding-bottom:12px" }, "Used by downloads, read-backs and the tools below. Kept in this browser.")),
      h("section.card",
        h("h3", "Device info"),
        h("div.item", h("form.form-grid", { on: { submit: (e) => { e.preventDefault(); run("device_info.start", { ia: infoIa.value.trim() }, "Asking " + infoIa.value.trim()); } } },
          h("label.field", h("span", "Individual address"), infoIa),
          h("button.btn", { type: "submit" }, "Read mask version")))),
      h("section.card",
        h("h3", "Program individual address"),
        h("div.item", h("form.form-grid", { on: { submit: (e) => {
          e.preventDefault();
          run("prog_ia.start", { ia: progIa.value.trim(), serial: serial.value.trim() || undefined }, "Programming " + progIa.value.trim());
        } } },
          h("label.field", h("span", "New address"), progIa),
          h("label.field", h("span", "Serial number"), serial),
          h("p.note", "Without a serial number, press the programming button of the device after starting."),
          h("button.btn.primary", { type: "submit" }, "Program")))),
      out));
}

// --- start ---------------------------------------------------------------------

$("#sheet-backdrop").addEventListener("click", () => { if (!state.job) closeSheet(); });
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("#sheet").hidden && !state.job) closeSheet(); });
window.addEventListener("hashchange", onRoute);
state.route = parseRoute();
render();
connect();
