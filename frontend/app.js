"use strict";

const $ = (id) => document.getElementById(id);

const state = {
  mode: "simple",
  preset: "best",
  meta: null,
  metaUrl: null,         // URL the look-up (under way or done) is for
  clipUrl: null,         // URL the clip fields were filled in for
  picked: false,         // the playlist items field was written by the picker
  fetchedItems: "",      // playlist items the fetched list was limited to
  blockedUrl: null,      // URL whose fetch said "this is a playlist" while in single-video scope
  fetchSeq: 0,
  previewSeq: 0,
  ytdlpOk: true,
  platform: "macos",     // from get_status: macos | windows | linux
  defaultTemplate: "%(title)s [%(id)s].%(ext)s",
  command: "",
  items: new Map(),      // queue item id -> { data, el, logLoaded }
  presets: [],           // from get_status: { id, label }
  view: "download",      // download | subs | history (see library.js)
  schedule: null,        // night downloads: { open, until } or null when off
  offer: "",             // copied link in the offer bar
  checkedLinks: "[]",    // links the "already downloaded" notice was looked up for
};

const PRESET_NOTES = { best: N("max"), "1080p": "FHD", "720p": "HD", "480p": "SD", audio: N("audio"), music: N("with cover") };
const isAudio = (preset) => preset === "audio" || preset === "music";

const VIDEO_CODECS = {
  auto: N("Automatic – best version of the site"),
  h264: N("H.264 – plays everywhere"),
  h265: N("H.265 – smaller files, for newer devices"),
  vp9: N("VP9 – for browsers and Android"),
  av1: N("AV1 – smallest files, for the newest devices"),
};
const AUDIO_CODECS = { auto: N("Automatic"), aac: "AAC", opus: "Opus", mp3: "MP3", flac: "FLAC" };

// Chromium-based browsers encrypt cookies with a key the OS keeps.
const CHROMIUM_HINT = {
  macos: N("macOS may ask for Keychain access the first time. Allow it so yt-dlp can decrypt the cookies."),
  linux: N("The cookie key is read from your desktop keyring (KWallet or GNOME Keyring). Unlock it if asked."),
  windows: N("Close the browser first: Windows locks its cookie database while it runs. If cookies still fail, use Firefox."),
};

// Ready-made output templates, besides the default one. "|" gives the text for
// videos that lack a field, and every name keeps the ID so none collide.
const TEMPLATE_PRESETS = [
  [N("Channel - Title [ID]"), "%(uploader|Unknown)s - %(title)s [%(id)s].%(ext)s"],
  [N("Date - Title [ID]"), "%(upload_date>%Y-%m-%d|Undated)s - %(title)s [%(id)s].%(ext)s"],
  [N("Channel folder / Title [ID]"), "%(uploader|Unknown)s/%(title)s [%(id)s].%(ext)s"],
  [N("Channel folder / Date - Title [ID]"), "%(uploader|Unknown)s/%(upload_date>%Y-%m-%d|Undated)s - %(title)s [%(id)s].%(ext)s"],
  [N("Playlist folder / Number - Title [ID]"), "%(playlist_title|Single videos)s/%(playlist_index&{} - |)s%(title)s [%(id)s].%(ext)s"],
];

function cookieHint(browser) {
  const p = state.platform;
  switch (browser) {
    case "firefox": return t("Reads cookies from your default Firefox profile.");
    case "chrome": case "brave": case "edge": return t(CHROMIUM_HINT[p] || CHROMIUM_HINT.linux);
    default: return t("Use your browser's login for age-restricted, members-only or private videos.");
  }
}

// How to install missing tools, per platform (HTML).
const INSTALL_HINT = {
  macos: (tools) => `<code>brew install ${tools}</code>`,
  windows: (tools) => `<code>winget install ${tools.replace("yt-dlp", "yt-dlp.yt-dlp").replace("ffmpeg", "Gyan.FFmpeg")}</code>`,
  linux: (tools) => t("your package manager (e.g. {pacman} or {apt})", {
    pacman: `<code>sudo pacman -S ${tools}</code>`, apt: `<code>sudo apt install ${tools}</code>`,
  }),
};

const STATUS_LABELS = {
  queued: N("Queued"), downloading: N("Downloading"), completed: N("Completed"), failed: N("Failed"), cancelled: N("Cancelled"),
};
const FINISHED = new Set(["completed", "failed", "cancelled"]);

// ================================================================ helpers

class ApiError extends Error {
  /** `message` is for the user, `raw` in English for error reports. */
  constructor(raw, code, warnings = []) { super(tb(raw)); this.raw = raw; this.code = code; this.warnings = warnings; }
}

// Rust backend bridge (Tauri v2, withGlobalTauri).
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

/** Call a Rust #[tauri::command]; errors arrive as {message, code?} (or a plain string). */
async function call(command, args = {}) {
  try {
    return await invoke(command, args);
  } catch (err) {
    if (err && typeof err === "object") throw new ApiError(err.message || String(err), err.code, err.warnings || []);
    throw new ApiError(String(err || "Request failed"));
  }
}

function fmtDuration(sec) {
  if (sec == null || !isFinite(sec)) return "—";
  sec = Math.round(sec);
  const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

function fmtBytes(n) {
  if (n == null || !isFinite(n)) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return `${decimal(n.toFixed(i === 0 ? 0 : n < 10 ? 2 : 1))} ${units[i]}`;
}

// "90", "1:30" or "1:02:03.5" → seconds; null when empty, NaN when invalid.
// Same rules as parse_time in options.rs, which gets it from `timeField`.
function parseTime(text) {
  text = text.trim().replace(",", ".");
  if (!text) return null;
  const m = /^(?:(?:(\d+):)?(\d{1,2}):)?(\d+(?:\.\d{1,3})?)$/.exec(text);
  if (!m) return NaN;
  const [h, min, s] = [m[1], m[2], m[3]].map((v) => Number(v || 0));
  if ((m[1] && min >= 60) || (m[2] && s >= 60)) return NaN;
  return h * 3600 + min * 60 + s;
}

// Seconds → text for a time field, keeping fractions: 90.5 → "1:30.5".
function timeText(sec) {
  const ms = Math.round(sec * 1000);
  const frac = ms % 1000 ? "." + String(ms % 1000).padStart(3, "0").replace(/0+$/, "") : "";
  return fmtDuration(Math.floor(ms / 1000)) + frac;
}

function show(el, on = true) { el.hidden = !on; }

function debounce(fn, ms) {
  let t;
  return (...args) => { clearTimeout(t); t = setTimeout(() => fn(...args), ms); };
}

function looksLikeUrl(v) { return /^https?:\/\/\S+$/i.test(v.trim()); }

// All http(s) links in some text, deduplicated, in order.
function urlsIn(text) {
  return [...new Set((text || "").split(/\s+/).filter(looksLikeUrl))];
}

// The links in the URL field when it holds more than one, else [].
function multiUrls() {
  const urls = urlsIn($("url").value);
  return urls.length > 1 ? urls : [];
}

/** Copy text to the clipboard; false if that did not work. */
async function toClipboard(text) {
  let copied = true;
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // The webview may refuse clipboard access: copy from a selection instead.
    const area = Object.assign(document.createElement("textarea"), { value: text, readOnly: true });
    area.style.cssText = "position:fixed;top:0;opacity:0";
    document.body.append(area);
    area.select();
    copied = document.execCommand("copy");
    area.remove();
  }
  return copied;
}

/** The same, saying so on the button. */
async function copyText(text, btn) {
  const label = btn.dataset.label ??= btn.textContent;
  btn.textContent = await toClipboard(text) ? t("Copied") : t("Failed");
  setTimeout(() => { btn.textContent = label; }, 1200);
}

const errorReport = (error, id = null) => call("error_report", { error, id });

// ================================================================ segmented controls

function setSegmented(group, value) {
  for (const b of group.querySelectorAll("button[role=radio]")) {
    const on = String(b.dataset.value ?? b.dataset.preset ?? b.dataset.mode) === String(value);
    b.setAttribute("aria-checked", String(on));
    b.tabIndex = on ? 0 : -1;
  }
}

function segmentedValue(group) {
  const b = group.querySelector('button[aria-checked="true"]');
  return b ? b.dataset.value : undefined;
}

// Arrow-key navigation for every radio group.
document.addEventListener("keydown", (e) => {
  if (!["ArrowLeft", "ArrowRight"].includes(e.key)) return;
  const group = e.target.closest?.("[role=radiogroup]");
  if (!group) return;
  const btns = [...group.querySelectorAll("button[role=radio]")];
  const i = btns.indexOf(e.target);
  if (i < 0) return;
  const next = btns[(i + (e.key === "ArrowRight" ? 1 : -1) + btns.length) % btns.length];
  next.click();
  next.focus();
  e.preventDefault();
});

// ================================================================ status & config

async function loadStatus() {
  const status = await call("get_status");
  state.defaultTemplate = status.default_template;
  state.platform = status.platform || "macos";
  $("template-preset").replaceChildren(
    new Option(t("Title [ID]"), state.defaultTemplate),
    ...TEMPLATE_PRESETS.map(([label, template]) => new Option(t(label), template)),
    new Option(t("Custom (edit the template below)"), ""),
  );
  // Safari only exists on macOS.
  const safari = $("cookies-browser").querySelector('option[value="safari"]');
  if (safari && state.platform !== "macos") safari.remove();

  const deps = $("deps");
  deps.replaceChildren();
  const missing = [];
  for (const [name, info] of Object.entries(status.dependencies)) {
    const pill = document.createElement("span");
    // Versions of the helpers matter in Advanced only, unless one is missing.
    pill.className = "dep" + (!info.found ? " missing" : name === "yt-dlp" ? "" : " adv");
    pill.textContent = info.found ? `${name} ${info.version}` : t("{name} missing", { name });
    pill.title = info.path || (info.optional
      ? t("Not found. YouTube downloads with browser cookies need it: install deno and restart.")
      : t("Not found on $PATH"));
    if (name === "yt-dlp" && info.found) {
      pill.id = "ytdlp-pill";
      const group = document.createElement("span");
      group.className = "dep-group";
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-mini";
      btn.id = "update-ytdlp";
      btn.textContent = t("Update");
      btn.title = t("Update yt-dlp (yt-dlp -U)");
      btn.addEventListener("click", () => updateYtdlp());
      group.append(pill, btn);
      deps.append(group);
    } else {
      deps.append(pill);
    }
    if (!info.found && !info.optional) missing.push(name);
  }
  state.ytdlpOk = status.dependencies["yt-dlp"]?.found ?? false;

  const banner = $("dep-banner");
  if (missing.length) {
    banner.replaceChildren();
    const strong = document.createElement("strong");
    strong.textContent = `${t("{names} not found.", { names: missing.join(" + ") })} `;
    const hint = document.createElement("span");
    const install = INSTALL_HINT[state.platform] || INSTALL_HINT.linux;
    hint.innerHTML = state.ytdlpOk
      ? t("Merging video+audio and audio extraction need ffmpeg. Install it with {command} and restart.", { command: install("ffmpeg") })
      : t("Downloads are disabled. Install with {command} and restart.", { command: install(missing.join(" ")) });
    banner.append(strong, hint);
    show(banner);
  } else {
    show(banner, false);
  }

  state.presets = status.presets;
  const seg = $("presets");
  seg.replaceChildren();
  for (const p of status.presets) {
    const b = document.createElement("button");
    b.type = "button";
    b.setAttribute("role", "radio");
    b.dataset.value = p.id;
    b.textContent = tb(p.label);
    const note = document.createElement("span");
    note.className = "note";
    note.textContent = t(PRESET_NOTES[p.id] || "");
    b.append(note);
    b.addEventListener("click", () => selectPreset(p.id));
    seg.append(b);
  }
  setSegmented(seg, state.preset);
  state.codecs = status.codecs || { video: ["auto"], audio: ["auto"] };
  codecOptions($("video-codec"));
  codecOptions($("audio-codec"), AUDIO_CODECS, state.codecs.audio);
}

/** Fill a codec list, keeping its choice. Those ffmpeg cannot write are off. */
function codecOptions(select, names = VIDEO_CODECS, offered = state.codecs.video) {
  const value = select.value || "auto";
  select.replaceChildren(...Object.entries(names).map(([id, text]) => {
    const missing = !offered.includes(id);
    const option = new Option(missing ? t("{codec} (needs another ffmpeg)", { codec: t(text) }) : t(text), id);
    option.disabled = missing;
    return option;
  }));
  select.value = value;
}

function selectPreset(id) {
  // Music takes whole albums and playlists from a link.
  const other = (state.preset === "music") !== (id === "music");
  state.preset = id;
  setSegmented($("presets"), id);
  updateDependents();
  schedulePreview();
  if (other && (state.blockedUrl || state.meta?.is_playlist)) refetchIfNeeded();
}

function applyConfig(cfg) {
  $("output-dir").value = cfg.output_dir || "";
  $("channel-folders").checked = !!cfg.channel_folders;
  $("cookies-browser").value = cfg.cookies_browser || "none";
  if (!$("cookies-browser").value) $("cookies-browser").value = "none"; // e.g. Safari off macOS
  state.preset = cfg.preset || "best";
  $("video-codec").value = cfg.video_codec || "auto";
  applyAdvanced(cfg.advanced || {});
  setMode(cfg.mode === "advanced" ? "advanced" : "simple", { save: false });
  state.lastView = cfg.view;
  updateCookiesHint();
  $("check-on-start").checked = !!cfg.check_subscriptions_on_start;
  $("offer-copied").checked = !!cfg.offer_copied_links;
  $("update-notice").checked = cfg.update_notice !== false;
  lookForUpdate();
  show($("offer-hint"), $("offer-copied").checked);
  showNight(cfg.night_downloads);
  showWhenFinished(cfg.when_finished);
}

// ================================================================ yt-dlp update & toast

let toastTimer;
let toastAction = null;
function showToast(message, kind = "info", { autoHide = 0, action = null, raw = "" } = {}) {
  clearTimeout(toastTimer);
  if (kind === "error") action ??= { label: t("Copy report"), run: () => copyReport(raw || message) };
  $("toast-msg").textContent = message;
  $("toast").className = `toast ${kind}`;
  toastAction = action;
  $("toast-action").textContent = action ? action.label : "";
  show($("toast-action"), !!action);
  show($("toast"));
  if (autoHide) toastTimer = setTimeout(hideToast, autoHide);
}
$("toast-action").addEventListener("click", () => {
  const action = toastAction;
  hideToast();
  if (action) action.run();
});
function hideToast() { clearTimeout(toastTimer); show($("toast"), false); }
$("toast-close").addEventListener("click", hideToast);
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("toast").hidden) hideToast(); });

async function copyReport(message) {
  let ok = false;
  try { ok = await toClipboard(await errorReport(message)); }
  catch { /* said below */ }
  showToast(ok ? t("Report copied. Nothing was sent.") : t("Could not copy the report"), "info", { autoHide: 5000 });
}

/** One update at a time; who asks during one gets its result. */
let updating = null;
function runUpdate(channel) {
  updating ??= (async () => {
    const btn = $("update-ytdlp");
    if (btn) {
      btn.disabled = true;
      btn.textContent = channel === "nightly" ? t("Updating to nightly…") : t("Updating…");
    }
    try {
      const res = await call("update_ytdlp", { channel });
      const pill = $("ytdlp-pill");
      if (pill && res.version && !["unknown", "missing"].includes(res.version)) {
        pill.textContent = `yt-dlp ${res.version}`;
      }
      if (res.updated) {
        fix = { ...NEWEST_UNKNOWN, updated: Date.now() / 1000 };
        renderFixes();
      }
      return res;
    } finally {
      updating = null;
      if (btn) {
        btn.disabled = false;
        btn.textContent = t("Update");
      }
    }
  })();
  return updating;
}

async function updateYtdlp(channel = "stable") {
  try {
    const res = await runUpdate(channel);
    if (res.nightly_available) {
      // Stable had nothing new (or failed): offer nightly, which gets site/extractor fixes first.
      showToast(`${tb(res.message)} ${t("Nightly builds get site fixes sooner.")}`, res.ok ? "ok" : "info", {
        action: { label: t("Try nightly"), run: () => updateYtdlp("nightly") },
      });
    } else {
      showToast(tb(res.message), res.ok ? "ok" : "info", { autoHide: res.ok ? 8000 : 0 });
    }
  } catch (err) {
    showToast(t("Update failed: {error}", { error: err.message }), "error", { raw: err.raw });
  }
}

// ---- a site has changed: update yt-dlp, then try again

/** What to try next, "stable", "nightly" or "none", and why there is nothing. */
const NEWEST_UNKNOWN = { step: "stable", note: "", asked: 0, updated: 0 };
let fix = NEWEST_UNKNOWN;
const ASK_AGAIN = 6 * 3600; // seconds until a newer version may be out

/** Text and button for a download or link that failed at `failed` (seconds). */
function outdatedHelp(failed) {
  if (fix.updated > failed) return { step: "", text: t("yt-dlp was updated since. Try again."), label: "" };
  const step = Date.now() / 1000 - fix.asked > ASK_AGAIN ? "stable" : fix.step;
  if (step === "stable") {
    return { step, text: t("The site has probably changed. Updating yt-dlp usually fixes this."), label: t("Update & retry") };
  }
  if (step === "nightly") {
    return { step, text: t("The site has probably changed. yt-dlp is up to date, but its nightly version may have the fix already."), label: t("Try nightly & retry") };
  }
  return { step: "", text: `${t("The site has probably changed.")} ${fix.note}`, label: "" };
}

function renderFixes() {
  for (const entry of state.items.values()) if (entry.data.outdated) renderItem(entry);
  for (const entry of subs.values()) if (entry.data.outdated) renderSub(entry);
  renderUrlFix();
}

async function updateAndRetry(btn, failed, retry) {
  const { step } = outdatedHelp(failed);
  if (!step) return;
  hideToast();
  btn.disabled = true;
  btn.textContent = t("Updating…");
  try {
    const res = await runUpdate(step);
    if (res.updated) showToast(tb(res.message), "ok", { autoHide: 8000 });
    else if (!res.ok && (res.nightly_available || step === "nightly")) showToast(tb(res.message), "error", { raw: res.message });
    else {
      fix = {
        ...fix,
        asked: Date.now() / 1000,
        step: res.nightly_available ? "nightly" : "none",
        note: res.ok ? t("There is no newer yt-dlp yet. Try again in a day or two.") : tb(res.message),
      };
    }
  } catch (err) {
    showToast(t("Update failed: {error}", { error: err.message }), "error", { raw: err.raw });
  }
  btn.disabled = false;
  renderFixes();
  if (fix.updated > failed) await retry();
}

// ================================================================ advanced settings

function collectAdvanced() {
  const adv = {};
  for (const el of document.querySelectorAll("[data-setting]")) {
    const key = el.dataset.setting;
    if (el.classList.contains("segmented")) {
      const v = segmentedValue(el);
      adv[key] = key === "playlist" ? v === "true" : v;
    } else if (el.type === "checkbox") {
      adv[key] = el.checked;
    } else {
      adv[key] = el.value.trim();
    }
  }
  adv.sponsorblock_remove = [...document.querySelectorAll("[data-sponsor]:checked")].map((el) => el.dataset.sponsor);
  if (!adv.output_template) adv.output_template = state.defaultTemplate;
  if (!adv.sub_langs) adv.sub_langs = "en.*";
  return adv;
}

function applyAdvanced(adv) {
  for (const el of document.querySelectorAll("[data-setting]")) {
    const key = el.dataset.setting;
    if (!(key in adv)) continue;
    if (el.classList.contains("segmented")) setSegmented(el, String(adv[key]));
    else if (el.type === "checkbox") el.checked = !!adv[key];
    else el.value = adv[key] ?? "";
  }
  const cats = new Set(adv.sponsorblock_remove || []);
  for (const el of document.querySelectorAll("[data-sponsor]")) el.checked = cats.has(el.dataset.sponsor);
  if (!$("output-template").value) $("output-template").value = state.defaultTemplate;
  updateDependents();
}

const saveAdvanced = debounce(() => {
  call("put_config", { update: { advanced: collectAdvanced() } }).catch(() => {
    /* invalid values are surfaced by the command preview instead */
  });
}, 400);

function onSettingChange() {
  updateDependents();
  saveAdvanced();
  schedulePreview();
}

// Segmented setting groups (container, playlist scope).
for (const group of document.querySelectorAll(".segmented[data-setting]")) {
  group.addEventListener("click", (e) => {
    const b = e.target.closest("button[role=radio]");
    if (!b) return;
    const before = segmentedValue(group);
    setSegmented(group, b.dataset.value);
    if (before === b.dataset.value) return;
    onSettingChange();
    if (group.dataset.setting === "playlist") refetchIfNeeded();
  });
}

document.addEventListener("change", (e) => {
  if (e.target.matches("input[type=checkbox][data-setting], select[data-setting], [data-sponsor]")) onSettingChange();
});
document.addEventListener("input", (e) => {
  if (e.target.matches("input[type=text][data-setting]")) onSettingChange();
});

$("playlist-items").addEventListener("input", schedulePreview);
$("format-id").addEventListener("change", schedulePreview);
$("video-codec").addEventListener("change", (e) => {
  updateDependents();
  schedulePreview();
  call("put_config", { update: { video_codec: e.target.value } }).catch(() => {});
});
$("template-preset").addEventListener("change", (e) => {
  if (e.target.value) {
    $("output-template").value = e.target.value;
    onSettingChange();
  } else {
    $("output-template").focus();
  }
});
$("template-reset").addEventListener("click", () => {
  $("output-template").value = state.defaultTemplate;
  onSettingChange();
});

/** Enable/disable controls that only apply in some combinations. */
function updateDependents() {
  const adv = collectAdvanced();
  const audio = isAudio(state.preset);
  const music = state.preset === "music";
  show($("video-codec-field"), !audio);
  show($("video-codec-hint"), $("video-codec").value !== "auto");
  show($("audio-format-field"), audio);
  show($("music-hint"), music);
  show($("channel-folders").closest(".field"), !music);
  $("output-template").disabled = $("template-preset").disabled = music;
  $("audio-codec-field").classList.toggle("is-disabled", audio);
  $("audio-codec-note").textContent = audio ? t("not for Audio Only") : "";
  document.querySelector('[data-setting="container"]').closest(".field").classList.toggle("is-disabled", audio);
  $("sub-langs").disabled = !adv.embed_subs || audio;
  $("playlist-items").disabled = !adv.playlist;
  const names = $("template-preset");
  names.value = [...names.options].some((o) => o.value === adv.output_template) ? adv.output_template : "";
}

// ================================================================ mode

function setMode(mode, { save = true } = {}) {
  state.mode = mode;
  document.body.classList.toggle("mode-advanced", mode === "advanced");
  setSegmented($("mode-toggle"), mode);
  // One cookies control, moved between the Simple and Advanced layouts.
  const slot = mode === "advanced" ? $("cookies-slot-advanced") : $("cookies-slot-simple");
  slot.append($("cookies-control"), $("cookies-hint"));
  if (save) {
    call("put_config", { update: { mode } }).catch(() => {});
    // Only the playlist scope changes what a fetch returns between modes.
    if (collectAdvanced().playlist || state.blockedUrl) refetchIfNeeded();
  }
  schedulePreview();
}

$("mode-toggle").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-mode]");
  if (b && b.dataset.mode !== state.mode) setMode(b.dataset.mode);
});

// ================================================================ request payload

/** The text of a time field with a decimal point, as the backend expects it. */
const timeField = (id) => $(id).value.trim().replace(",", ".");

function payload() {
  const base = {
    url: $("url").value.trim(),
    output_dir: $("output-dir").value.trim(),
    channel_folders: $("channel-folders").checked,
    preset: state.preset,
    video_codec: $("video-codec").value || "auto",
    audio_format: $("audio-format").value,
    mode: state.mode,
    cookies_browser: $("cookies-browser").value,
  };
  if (clipActive()) {
    base.clip_start = timeField("clip-start");
    base.clip_end = timeField("clip-end");
    base.clip_exact = $("clip-exact").checked;
  }
  const adv = state.mode === "advanced" ? collectAdvanced() : {};
  if (adv.playlist || pickerVisible()) base.playlist_items = $("playlist-items").value.trim();
  if (state.mode !== "advanced") return base;
  return { ...base, ...adv, format_id: $("format-id").value };
}

// ================================================================ command preview

const schedulePreviewNow = debounce(updatePreview, 120);
function schedulePreview() { if (state.mode === "advanced") schedulePreviewNow(); }

async function updatePreview() {
  if (state.mode !== "advanced") return;
  const seq = ++state.previewSeq;
  const code = $("cmd-preview");
  const warnings = $("cmd-warnings");
  try {
    const res = await call("preview", { opts: payload() });
    if (seq !== state.previewSeq) return;
    state.command = res.command;
    code.textContent = res.command;
    code.classList.remove("error");
    $("copy-cmd").disabled = false;
    warnings.replaceChildren(...res.warnings.map((w) => Object.assign(document.createElement("li"), { textContent: tb(w) })));
    show(warnings, res.warnings.length > 0);
  } catch (err) {
    if (seq !== state.previewSeq) return;
    state.command = "";
    code.textContent = err.message;
    code.classList.add("error");
    $("copy-cmd").disabled = true;
    show(warnings, false);
  }
}

$("copy-cmd").addEventListener("click", () => {
  if (state.command) copyText(state.command, $("copy-cmd"));
});

// ================================================================ metadata

async function fetchMeta() {
  const url = $("url").value.trim();
  if (!url) return;
  if (multiUrls().length) { clearMeta(); updateDownloadButton(); return; } // queued as-is
  const seq = ++state.fetchSeq;
  state.meta = null;
  state.metaUrl = url;
  state.blockedUrl = null;
  resetFormats();
  updateDownloadButton();
  show($("url-error"), false);
  show($("url-report"), false);
  urlFailed = null;
  renderUrlFix();
  showUrlWarnings([]);
  show($("meta"), false);
  show($("clip"), false);
  show($("picker"), false);
  quickLook(url, seq);
  show($("meta-loading"));
  $("fetch-btn").classList.add("loading");
  $("fetch-btn").disabled = true;

  try {
    const opts = payload();
    // Ticked videos must not narrow the list they are picked from.
    if (state.picked) opts.playlist_items = state.fetchedItems;
    const meta = await call("fetch_metadata", { opts });
    if (seq !== state.fetchSeq) return;
    state.fetchedItems = opts.playlist_items || "";
    state.meta = meta;
    renderMeta(meta);
    populateFormats(meta);
    renderClip(meta);
    renderPicker(meta);
    showUrlWarnings(meta.warnings || []);
  } catch (err) {
    if (seq !== state.fetchSeq) return;
    if (err.code === "playlist") state.blockedUrl = url;
    $("url-error").textContent = err.message;
    $("url-report").raw = err.raw;
    urlFailed = err.code === "outdated" ? Date.now() / 1000 : null;
    renderUrlFix();
    show($("url-error"));
    show($("url-report"), err.code !== "playlist");
    showUrlWarnings(err.warnings || []);
  } finally {
    if (seq === state.fetchSeq) {
      show($("meta-loading"), false);
      $("fetch-btn").classList.remove("loading");
      $("fetch-btn").disabled = false;
      updateDownloadButton();
    }
  }
}

/** Shows the picture and title while yt-dlp is still looking up the rest. */
async function quickLook(url, seq) {
  const img = $("quick-thumb");
  const showLook = (look) => {
    if (look && look.thumbnail) img.src = look.thumbnail;
    else { img.removeAttribute("src"); show(img, false); }
    $("quick-title").textContent = look && look.title || "";
    show($("quick-title"), !!(look && look.title));
    show($("quick-bar"), !(look && look.title));
  };
  if (state.quick && state.quick.url === url) return showLook(state.quick);
  state.quick = null;
  showLook(null);
  try {
    const look = await call("quick_look", { opts: payload() });
    if (seq !== state.fetchSeq || !look) return;
    state.quick = { ...look, url };
    showLook(look);
  } catch { /* yt-dlp's answer says what is wrong */ }
}
// Hidden until it is there, and for good if there is none.
$("quick-thumb").addEventListener("load", (e) => { state.quickSeen = e.target.src; show(e.target); });
$("quick-thumb").addEventListener("error", (e) => show(e.target, false));

/** When the look-up failed because the site has changed, in seconds. */
let urlFailed = null;
function renderUrlFix() {
  const help = urlFailed && outdatedHelp(urlFailed);
  if (help) $("url-error").textContent = help.text;
  $("url-fix").textContent = help ? help.label : "";
  show($("url-fix"), !!(help && help.label));
}
$("url-fix").addEventListener("click", (e) => updateAndRetry(e.currentTarget, urlFailed, refetchIfNeeded));

$("url-report").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  await copyText(await errorReport(btn.raw || $("url-error").textContent), btn);
});

// yt-dlp warnings from the last fetch, e.g. why formats are missing.
function showUrlWarnings(list) {
  const ul = $("url-warnings");
  ul.replaceChildren(...list.map((w) => Object.assign(document.createElement("li"), { textContent: tb(w) })));
  show(ul, list.length > 0);
}

function refetchIfNeeded() {
  const url = $("url").value.trim();
  if (looksLikeUrl(url)) fetchMeta();
}

function renderMeta(m) {
  const img = $("meta-thumb");
  const quick = state.quick && state.quick.url === state.metaUrl && state.quick.thumbnail;
  img.full = m.thumbnail;
  if (m.thumbnail && quick && state.quickSeen === quick) {
    // The small picture stays until the large one is there.
    img.src = quick;
    const full = new Image();
    full.onload = () => { if (img.full === full.src) img.src = full.src; };
    full.src = img.full = new URL(m.thumbnail, location.href).href;
  } else if (m.thumbnail) img.src = m.thumbnail;
  else if (quick) img.src = quick;
  else img.removeAttribute("src");
  img.alt = m.title;
  show(img, !!(m.thumbnail || quick));
  $("meta-title").textContent = $("meta-title").title = m.title === "Untitled playlist" ? t("Untitled playlist") : m.title;
  $("meta-uploader").textContent = $("meta-uploader").title = m.uploader || "—";
  $("meta-follow").account = m.account;
  updateFollowButton($("meta-follow"));
  $("meta-source").textContent = m.extractor || "—";
  if (m.is_playlist) {
    $("meta-duration").textContent = m.entry_count ? tn(m.entry_count, "{n} item", "{n} items") : t("playlist");
    $("meta-length-label").textContent = t("Items");
    $("meta-length").textContent = m.entry_count ?? "—";
    $("meta-maxres-label").textContent = t("Total");
    $("meta-maxres").textContent = m.duration ? fmtDuration(m.duration) : "—";
  } else {
    $("meta-duration").textContent = m.is_live ? "LIVE" : (m.duration ? fmtDuration(m.duration) : "");
    $("meta-length-label").textContent = t("Length");
    $("meta-length").textContent = m.is_live ? t("live") : fmtDuration(m.duration);
    $("meta-maxres-label").textContent = t("Max res");
    $("meta-maxres").textContent = m.max_height ? `${m.max_height}p` : "—";
  }
  show($("meta"));
}

function clearMeta() {
  state.fetchSeq++;
  state.meta = null;
  state.metaUrl = null;
  state.blockedUrl = null;
  show($("meta"), false);
  show($("clip"), false);
  state.clipUrl = null;
  hidePicker();
  show($("meta-loading"), false);
  show($("url-error"), false);
  show($("url-report"), false);
  urlFailed = null;
  renderUrlFix();
  showUrlWarnings([]);
  $("fetch-btn").classList.remove("loading");
  $("fetch-btn").disabled = false;
  resetFormats();
}

// ---- clip (download only part of the video)

/** Whether the fetched video in the URL field is to be cut to a clip. */
function clipActive() {
  return !$("clip").hidden && $("clip-on").checked && state.meta !== null && state.metaUrl === $("url").value.trim();
}

/** What is wrong with the clip times, or "". */
function clipProblem() {
  const start = parseTime($("clip-start").value);
  const end = parseTime($("clip-end").value);
  const length = state.meta?.duration;
  if (Number.isNaN(start) || Number.isNaN(end)) return t("Use seconds or a time such as 1:30 or 1:02:03.");
  if (!start && end === null) return t("Enter a start or an end time.");
  if (end !== null && end <= (start || 0)) return t("The end must be after the start.");
  if (length && start >= length) return t("The video is only {length} long.", { length: fmtDuration(length) });
  return "";
}

function updateClip() {
  const problem = clipProblem();
  const start = parseTime($("clip-start").value) || 0;
  const length = state.meta?.duration;
  const end = Math.min(parseTime($("clip-end").value) ?? length ?? Infinity, length || Infinity);
  const empty = !$("clip-start").value.trim() && !$("clip-end").value.trim();
  show($("clip-body"), $("clip-on").checked);
  $("clip-note").textContent = problem || (isFinite(end) ? t("Clip length {length}", { length: fmtDuration(end - start) }) : t("From the start time to the end of the video"));
  $("clip-note").classList.toggle("error", !!problem && !empty);
  // Name the chapter the times match, if any.
  const times = `${$("clip-start").value.trim()}|${$("clip-end").value.trim()}`;
  const chapters = $("clip-chapter");
  chapters.value = [...chapters.options].some((o) => o.value === times) ? times : "";
  updateDownloadButton();
  schedulePreview();
}

function renderClip(meta) {
  // Clips need a video with a known extent; a live stream has none yet.
  show($("clip"), !meta.is_playlist && !meta.is_live);
  if (state.clipUrl !== state.metaUrl) {
    state.clipUrl = state.metaUrl;
    $("clip-on").checked = false;
    $("clip-exact").checked = false;
    $("clip-start").value = "";
    $("clip-end").value = "";
  }
  const chapters = meta.chapters || [];
  $("clip-chapter").replaceChildren(
    new Option(t("Custom range"), ""),
    ...chapters.map((c, i) => new Option(
      `${fmtDuration(c.start)} · ${c.title || t("Chapter {n}", { n: i + 1 })}`,
      `${timeText(c.start)}|${timeText(c.end)}`)),
  );
  show($("clip-chapter-field"), chapters.length > 0);
  updateClip();
}

$("clip-chapter").addEventListener("change", (e) => {
  if (!e.target.value) return;
  [$("clip-start").value, $("clip-end").value] = e.target.value.split("|");
  updateClip();
});
for (const id of ["clip-start", "clip-end"]) {
  $(id).addEventListener("input", updateClip);
  $(id).addEventListener("keydown", (e) => { if (e.key === "Enter") enqueue(); });
}
$("clip-exact").addEventListener("change", schedulePreview);
$("clip-on").addEventListener("change", () => {
  updateClip();
  if ($("clip-on").checked) $("clip-start").focus();
});

// ---- playlist picker (ticks ⇄ the "Playlist items" field)

/** Numbers named by "1-5,8" (also "1:5"); null for forms only yt-dlp understands. */
function parseItems(text) {
  const wanted = new Set();
  for (const part of text.replace(/\s/g, "").split(",").filter(Boolean)) {
    const m = /^(\d+)(?:[-:](\d+))?$/.exec(part);
    if (!m) return null;
    const last = Math.min(Number(m[2] ?? m[1]), Number(m[1]) + 100_000);
    for (let i = Number(m[1]); i <= last; i++) wanted.add(i);
  }
  return wanted;
}

/** Ascending numbers → "1-5,8". */
function formatItems(numbers) {
  const ranges = [];
  for (const n of numbers) {
    const last = ranges[ranges.length - 1];
    if (last && n === last[1] + 1) last[1] = n;
    else ranges.push([n, n]);
  }
  return ranges.map(([a, b]) => (a === b ? `${a}` : `${a}-${b}`)).join(",");
}

const pickerBoxes = () => [...$("picker-list").querySelectorAll("input")];
const pickerVisible = () => !$("picker").hidden;

function renderPicker(meta) {
  const entries = meta.is_playlist ? meta.entries || [] : [];
  $("picker-list").replaceChildren(...entries.map((e) => {
    const box = Object.assign(document.createElement("input"), { type: "checkbox", value: e.index });
    const span = (cls, text) => Object.assign(document.createElement("span"), { className: cls, textContent: text });
    const label = document.createElement("label");
    label.append(box, span("box", ""), span("num", e.index), span("name", e.title), span("num", e.duration ? fmtDuration(e.duration) : ""));
    label.title = e.title;
    const li = document.createElement("li");
    li.append(label);
    return li;
  }));
  show($("picker"), entries.length > 0);
  tickFromField();
}

function hidePicker() {
  show($("picker"), false);
  $("picker-list").replaceChildren();
  state.fetchedItems = "";
  // Ticks belong to one playlist; a typed selection stays, as before.
  if (state.picked) $("playlist-items").value = "";
  state.picked = false;
}

function tickFromField() {
  const wanted = parseItems($("playlist-items").value);
  for (const box of pickerBoxes()) box.checked = !!wanted && (wanted.size === 0 || wanted.has(Number(box.value)));
  updatePickerCount(wanted === null);
}

function fieldFromTicks() {
  const boxes = pickerBoxes();
  const ticked = boxes.filter((b) => b.checked);
  $("playlist-items").value = ticked.length === boxes.length
    ? state.fetchedItems
    : formatItems(ticked.map((b) => Number(b.value)));
  state.picked = true;
  updatePickerCount();
  schedulePreview();
}

function updatePickerCount(custom = false) {
  const boxes = pickerBoxes();
  $("picker-count").textContent = custom
    ? t("set by Playlist items below")
    : t("{n} of {total}", { n: boxes.filter((b) => b.checked).length, total: boxes.length });
  updateDownloadButton();
}

$("picker-list").addEventListener("change", fieldFromTicks);
for (const [id, on] of [["picker-all", true], ["picker-none", false]]) {
  $(id).addEventListener("click", () => {
    for (const box of pickerBoxes()) box.checked = on;
    fieldFromTicks();
  });
}
$("playlist-items").addEventListener("input", () => {
  state.picked = false;
  if (pickerVisible()) tickFromField();
});

// ---- manual format list

function resetFormats(note = t("fetch a URL to list formats")) {
  const sel = $("format-id");
  sel.replaceChildren(new Option(t("Use quality preset"), ""));
  sel.disabled = true;
  $("format-note").textContent = note;
  schedulePreview();
}

function formatLabel(f) {
  const parts = [f.id, f.ext];
  if (f.kind !== "audio" && f.height) parts.push(`${f.height}p${f.fps && f.fps > 30 ? Math.round(f.fps) : ""}`);
  const codecs = [f.vcodec, f.acodec].filter(Boolean).join("+");
  if (codecs) parts.push(codecs);
  if (f.kind === "audio" && f.abr) parts.push(`${Math.round(f.abr)}k`);
  if (f.filesize) parts.push(fmtBytes(f.filesize));
  return parts.join(" · ");
}

function populateFormats(meta) {
  if (meta.is_playlist) return resetFormats(t("not available for playlists"));
  const formats = meta.formats || [];
  if (!formats.length) return resetFormats(t("no formats reported"));
  const sel = $("format-id");
  sel.replaceChildren(new Option(t("Use quality preset"), ""));
  const groups = [
    ["av", t("Video + audio")],
    ["video", t("Video only (merged with best audio)")],
    ["audio", t("Audio Only")],
    ["unknown", t("Other")],
  ];
  for (const [kind, label] of groups) {
    const list = formats.filter((f) => f.kind === kind);
    if (!list.length) continue;
    const og = document.createElement("optgroup");
    og.label = label;
    for (const f of list) og.append(new Option(formatLabel(f), kind === "video" ? `${f.id}+ba` : f.id));
    sel.append(og);
  }
  sel.disabled = false;
  $("format-note").textContent = tn(formats.length, "{n} format", "{n} formats");
  schedulePreview();
}

// ---- URL input events

$("url-form").addEventListener("submit", (e) => { e.preventDefault(); fetchMeta(); });
$("url").addEventListener("paste", (e) => {
  // Several links (one per line, say) would be flattened oddly by the
  // single-line field: normalise them to space-separated.
  const urls = urlsIn(e.clipboardData?.getData("text") || "");
  if (urls.length > 1) {
    e.preventDefault();
    setUrlField([...urlsIn($("url").value), ...urls]);
    return;
  }
  setTimeout(fetchMeta, 0);
});

function setUrlField(urls) {
  $("url").value = [...new Set(urls)].join(" ");
  $("url").dispatchEvent(new Event("input"));
  fetchMeta();
}

// Drop links anywhere on the window (dragDropEnabled is off in tauri.conf.json
// so the webview gets the HTML drag events).
function droppedUrls(dt) {
  const list = (dt.getData("text/uri-list") || "").split(/\r?\n/).filter((l) => l && !l.startsWith("#"));
  return urlsIn([...list, dt.getData("text/plain") || ""].join(" "));
}
document.addEventListener("dragover", (e) => {
  const types = [...(e.dataTransfer?.types || [])];
  if (!types.includes("text/uri-list") && !types.includes("text/plain")) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = "copy";
  document.body.classList.add("drop-target");
});
document.addEventListener("dragleave", (e) => {
  if (!e.relatedTarget) document.body.classList.remove("drop-target");
});
document.addEventListener("drop", (e) => {
  document.body.classList.remove("drop-target");
  const urls = droppedUrls(e.dataTransfer);
  if (!urls.length) return;
  e.preventDefault();
  if (state.view === "subs" && urls.length === 1) return fillSubscriptionUrl(urls[0]);
  setView("download");
  // Dropping onto a field that already holds links adds to them.
  const existing = e.target === $("url") ? urlsIn($("url").value) : [];
  setUrlField([...existing, ...urls]);
  $("url").focus();
});
$("url").addEventListener("input", () => {
  if ($("url").value.trim() !== state.metaUrl) {
    // Also drops a look-up under way: its video no longer belongs to the field.
    clearMeta();
    show($("enqueue-error"), false);
  }
  updateDownloadButton();
  schedulePreview();
});
$("url").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); enqueue(); }
});

// ---- copied-link offer

// The backend looks at the clipboard once per focus, and only if this is on.
async function checkCopiedLink() {
  if (!$("offer-copied").checked) return;
  let link = null;
  try { link = await call("copied_link"); }
  catch { /* only an offer */ }
  if (!link || !$("offer-copied").checked) return;
  const queued = [...state.items.values()].some(({ data }) => data.url === link && !FINISHED.has(data.status));
  if (queued || urlsIn($("url").value).includes(link)) return;
  state.offer = link;
  renderOffer();
}

function renderOffer() {
  const typed = $("url").value.trim();
  const onlyLinks = typed.split(/\s+/).every(looksLikeUrl);
  show($("offer"), state.offer !== "");
  document.body.classList.toggle("has-offer", state.offer !== "");
  $("offer-url").textContent = state.offer;
  $("offer-url").title = state.offer;
  const btn = $("offer-use");
  // Never touch something half-typed.
  btn.disabled = typed !== "" && !onlyLinks;
  btn.textContent = typed && onlyLinks ? t("Add to URL field") : t("Use link");
  btn.title = btn.disabled ? t("Clear the URL field first") : t("Put it in the URL field");
}

function dismissOffer() {
  state.offer = "";
  renderOffer();
}

/** Put links into the URL field without fetching them. */
function addLinks(links) {
  setView("download");
  const typed = $("url").value.trim();
  const fresh = links.filter((l) => !urlsIn(typed).includes(l));
  $("url").value = [typed, ...fresh].filter(Boolean).join(" ");
  $("url").dispatchEvent(new Event("input"));
  $("url").focus();
}

$("offer-use").addEventListener("click", () => {
  const link = state.offer;
  dismissOffer();
  addLinks([link]);
});
$("offer-close").addEventListener("click", dismissOffer);
$("offer-copied").addEventListener("change", async (e) => {
  const on = e.target.checked;
  show($("offer-hint"), on);
  if (!on) dismissOffer();
  try { await call("put_config", { update: { offer_copied_links: on } }); }
  catch (err) {
    e.target.checked = !on;
    show($("offer-hint"), !on);
    showToast(err.message, "error", { raw: err.raw });
  }
});

// ---- links the app was opened with

async function takeOpened() {
  const { links, empty } = await call("take_opened");
  if (links.length) addLinks(links);
  if (empty.length) showToast(t("No links found in {files}", { files: empty.join(", ") }), "info", { autoHide: 8000 });
}

// ================================================================ cookies & output dir

async function updateCookiesHint() {
  const browser = $("cookies-browser").value;
  $("cookies-hint").textContent = cookieHint(browser);
  if (browser !== "safari" || !(await call("safari_closed").catch(() => false))) return;
  if ($("cookies-browser").value !== "safari") return; // changed meanwhile
  $("cookies-hint").textContent = t("macOS does not let this app read Safari's cookies, so it goes on without them. For private or members-only videos, choose another browser.");
}

$("cookies-browser").addEventListener("change", () => {
  updateCookiesHint();
  call("put_config", { update: { cookies_browser: $("cookies-browser").value } }).catch(() => {});
  schedulePreview();
  // Cookies can change what the site returns (e.g. a login-gated video), so re-fetch.
  refetchIfNeeded();
});

// A click on a path or on its Browse button opens the system's window for it. Tab still
// reaches the field for typing. One listener, since rows of followed accounts come and go.
let picking = false;
document.addEventListener("click", async (e) => {
  const field = e.target.closest("[data-pick]") || e.target.closest("[data-choose]")?.parentElement.querySelector("[data-pick]");
  if (!field || field.disabled || picking) return;
  picking = true;
  const file = field.dataset.pick === "file";
  try {
    const text = { title: file ? t("cookies.txt file") : t("Output folder") };
    const path = await call(file ? "choose_file" : "choose_folder", { from: field.value, text });
    if (!path) return;
    field.value = path;
    field.dispatchEvent(new Event("input", { bubbles: true }));
    field.dispatchEvent(new Event("change", { bubbles: true }));
  } catch (err) {
    showToast(err.message, "error", { raw: err.raw });
  } finally {
    picking = false;
  }
});
$("output-dir").addEventListener("input", schedulePreview);
$("output-dir").addEventListener("change", () => {
  const v = $("output-dir").value.trim();
  if (v) call("put_config", { update: { output_dir: v } }).catch(() => {});
});

$("channel-folders").addEventListener("change", (e) => {
  schedulePreview();
  call("put_config", { update: { channel_folders: e.target.checked } }).catch(() => {});
});

// ================================================================ enqueue

function updateDownloadButton() {
  scheduleHistoryLookup();
  if (state.offer) renderOffer();
  const url = $("url").value.trim();
  const multi = multiUrls();
  const btn = $("download-btn");
  const clip = clipActive();
  btn.disabled = !state.ytdlpOk || (multi.length === 0 && (!looksLikeUrl(url) || url === state.blockedUrl))
    || (clip && clipProblem() !== "");
  btn.textContent = multi.length ? t("Add {n} to queue", { n: multi.length }) : clip ? t("Add clip to queue") : t("Add to queue");
  if (pickerVisible() && state.picked) {
    // An empty selection would mean "everything" to yt-dlp.
    const boxes = pickerBoxes();
    const count = boxes.filter((b) => b.checked).length;
    if (count === 0) btn.disabled = true;
    if (count < boxes.length) btn.textContent = tn(count, "Add {n} video to queue", "Add {n} videos to queue");
  }
  const note = $("url-multi");
  note.textContent = multi.length
    ? t("{n} links. Each is queued with the settings below; titles appear once downloads start.", { n: multi.length })
    : "";
  show(note, multi.length > 0);
}

// ---- "already downloaded" notice

function linksToLookUp() {
  const url = $("url").value.trim();
  const playlist = state.mode === "advanced" && collectAdvanced().playlist;
  return urlsIn(url).map((link) => ({
    url: link,
    playlist,
    video_key: (state.metaUrl === url && state.meta?.video_key) || null,
  }));
}

const lookUpHistory = debounce(async () => {
  const links = linksToLookUp();
  const key = JSON.stringify(links);
  if (key === state.checkedLinks) return;
  state.checkedLinks = key;
  let found = [];
  try { if (links.length) found = await call("find_in_history", { links }); }
  catch { /* only a hint */ }
  if (key !== state.checkedLinks) return;
  renderHistoryNotice(found);
}, 150);

function scheduleHistoryLookup() {
  // Never leave the notice of another link standing.
  if (JSON.stringify(linksToLookUp()) !== state.checkedLinks) show($("url-history"), false);
  lookUpHistory();
}

function renderHistoryNotice(found) {
  const hits = found.filter(Boolean);
  show($("url-history"), hits.length > 0);
  if (!hits.length) return;
  const [first] = hits;
  $("url-history-text").textContent = found.length > 1
    ? t("{n} of {total} links already downloaded: {titles}", { n: hits.length, total: found.length, titles: hits.map((h) => h.title).join(", ") })
    : [
      t(first.partial ? N("Already downloaded, but not completely: {date} ({settings}).") : N("Already downloaded: {date} ({settings})."),
        { date: fmtDate(first.finished), settings: summaryText(first.summary) }),
      first.exists ? "" : t("The file is no longer there."),
    ].join(" ").trim();
  const btn = $("url-history-show");
  btn.textContent = found.length === 1 && first.exists ? t("Show file") : t("History");
  btn.onclick = async () => {
    if (found.length > 1 || !first.exists) return openHistory(found.length > 1 ? "" : first.url);
    try { await call("reveal_history", { id: first.id }); }
    catch (err) { showToast(err.message, "error", { raw: err.raw }); }
  };
}

// Queue every link in the URL field with the current settings.
async function enqueueMany(urls) {
  const base = payload();
  base.format_id = ""; // a format ID belongs to one fetched video
  const failed = [];
  for (const url of urls) {
    try { upsertItem(await call("enqueue", { req: { ...base, url } })); }
    catch (err) { failed.push([url, err.message]); }
  }
  return failed;
}

async function enqueue() {
  const btn = $("download-btn");
  if (btn.disabled) return;
  const body = payload();
  if (state.meta && state.metaUrl === body.url) {
    body.title = state.meta.title;
    body.thumbnail = state.meta.thumbnail || null;
  }
  btn.disabled = true;
  btn.classList.add("loading");
  show($("enqueue-error"), false);
  const multi = multiUrls();
  if (multi.length) {
    const failed = await enqueueMany(multi);
    btn.classList.remove("loading");
    // Keep the links that failed in the field, so they can be fixed and re-added.
    $("url").value = failed.map(([url]) => url).join(" ");
    if (failed.length) {
      $("enqueue-error").textContent = failed.map((f) => f.join(": ")).join("\n");
      show($("enqueue-error"));
    } else {
      clearMeta();
    }
    $("url").focus();
    updateDownloadButton();
    schedulePreview();
    return;
  }
  try {
    const item = await call("enqueue", { req: body });
    upsertItem(item);  // the queue:item event delivers it too; upsert is idempotent
    $("url").value = "";
    clearMeta();
    $("url").focus();
  } catch (err) {
    $("enqueue-error").textContent = err.message;
    show($("enqueue-error"));
  } finally {
    btn.classList.remove("loading");
    updateDownloadButton();
    schedulePreview();
  }
}

$("download-btn").addEventListener("click", enqueue);

// ================================================================ queue rendering

function upsertItem(data) {
  let entry = state.items.get(data.id);
  if (!entry) {
    const el = $("queue-item-tpl").content.firstElementChild.cloneNode(true);
    el.dataset.id = data.id;
    entry = { data, el, logLoaded: false };
    state.items.set(data.id, entry);
    wireItem(entry);
    $("queue").append(el);
  } else {
    entry.data = { ...entry.data, ...data };
  }
  renderItem(entry);
  updateQueueChrome();
}

function removeItems(ids) {
  for (const id of ids) {
    const entry = state.items.get(id);
    if (entry) { entry.el.remove(); state.items.delete(id); }
  }
  updateQueueChrome();
}

function wireItem(entry) {
  const { el } = entry;
  el.querySelector(".q-cancel").addEventListener("click", async (e) => {
    e.currentTarget.disabled = true;
    try { await call("cancel_item", { id: entry.data.id }); }
    catch (err) { setItemMessage(entry, err.message, "error"); }
  });
  const retry = async () => {
    try {
      await call("retry_item", { id: entry.data.id });
      el.querySelector(".log pre").textContent = "";
      entry.logLoaded = el.querySelector("details.log").open;
    } catch (err) { setItemMessage(entry, err.message, "error"); }
  };
  el.querySelector(".q-retry").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    btn.disabled = true;
    await retry();
    btn.disabled = false;
  });
  el.querySelector(".q-fix").addEventListener("click", (e) => updateAndRetry(e.currentTarget, entry.data.finished, retry));
  el.querySelector(".q-now").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    btn.disabled = true;
    try { await call("start_now", { id: entry.data.id }); }
    catch (err) { setItemMessage(entry, err.message, "error"); }
    finally { btn.disabled = false; }
  });
  el.querySelector(".q-show").addEventListener("click", async () => {
    try { await call("reveal_item", { id: entry.data.id }); }
    catch (err) { setItemMessage(entry, err.message, "error"); }
  });
  el.querySelector(".q-report").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    try { await copyText(await errorReport(entry.data.error || "", entry.data.id), btn); }
    catch (err) { setItemMessage(entry, err.message, "error"); }
  });
  el.querySelector(".q-remove").addEventListener("click", async () => {
    try {
      await call("remove_item", { id: entry.data.id });
      removeItems([entry.data.id]);
    } catch (err) { setItemMessage(entry, err.message, "error"); }
  });
  el.querySelector(".q-copy").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    try {
      const { lines } = await call("queue_log", { id: entry.data.id });
      const { title, url, summary, status, error } = entry.data;
      const head = [title, title === url ? "" : url, `${summary} · ${status}`, error].filter(Boolean);
      await copyText([...head, "", ...lines].join("\n").trim() + "\n", btn);
    } catch (err) { setItemMessage(entry, err.message, "error"); }
  });
  el.querySelector("details.log").addEventListener("toggle", async (e) => {
    if (!e.target.open || entry.logLoaded) return;
    try {
      const { lines } = await call("queue_log", { id: entry.data.id });
      const pre = el.querySelector(".log pre");
      pre.textContent = lines.length ? lines.join("\n") + "\n" : "";
      entry.logLoaded = true;
      pre.scrollTop = pre.scrollHeight;
    } catch { /* item may have been removed */ }
  });
}

function setItemMessage(entry, text, cls = "") {
  const msg = entry.el.querySelector(".q-msg");
  msg.textContent = text;
  msg.className = "q-msg" + (cls ? " " + cls : "");
}

function renderItem(entry) {
  const { data: d, el } = entry;
  el.dataset.status = d.status;

  const title = el.querySelector(".q-title");
  title.textContent = d.title || d.url;
  title.title = d.url;

  const img = el.querySelector(".q-thumb img");
  if (d.thumbnail) { if (img.getAttribute("src") !== d.thumbnail) img.src = d.thumbnail; show(img); }
  else show(img, false);

  const waiting = waitsForNight(d);
  const badge = el.querySelector(".badge");
  badge.textContent = t(waiting ? N("Waiting") : STATUS_LABELS[d.status] || d.status);
  badge.className = `badge ${d.status}`;

  const p = d.progress;
  const sub = [summaryText(d.summary)];
  if (p && p.playlist_index && p.playlist_count) sub.push(t("item {n}/{total}", { n: p.playlist_index, total: p.playlist_count }));
  sub.push(d.output_dir);
  el.querySelector(".q-sub").textContent = sub.join(" · ");

  renderProgress(entry);

  // Result / error line. The full error stays in the log and the report.
  const help = d.outdated ? outdatedHelp(d.finished) : null;
  if (d.status === "completed") {
    const files = d.filepaths || [];
    setItemMessage(entry,
      files.length > 1 ? t("Saved {n} files → {folder}", { n: files.length, folder: d.output_dir })
        : files.length ? t("Saved → {file}", { file: files[0] }) : t("Done."),
      "ok");
  } else if (d.status === "failed") {
    setItemMessage(entry, help ? help.text : tb(d.error || N("Download failed.")), "error");
  } else if (d.status === "cancelled") {
    setItemMessage(entry, d.started ? t("Cancelled. Partial .part files may remain in the output folder.") : t("Cancelled before start."));
  } else if (waiting) {
    setItemMessage(entry, t("Waiting until {time}", { time: clockTime(state.schedule.until) }));
  } else if (el.querySelector(".q-msg").classList.contains("error") && d.status !== "downloading") {
    // keep transient action errors
  } else {
    setItemMessage(entry, "");
  }

  const active = d.status === "downloading";
  const cancel = el.querySelector(".q-cancel");
  show(cancel, d.status === "queued" || active);
  cancel.disabled = d.phase === "cancelling";
  cancel.textContent = d.phase === "cancelling" ? t("Stopping…") : t("Cancel");
  show(el.querySelector(".q-now"), waiting);
  show(el.querySelector(".q-remove"), !active);
  const fixBtn = el.querySelector(".q-fix");
  fixBtn.textContent = help ? help.label : "";
  show(fixBtn, !!(help && help.label));
  show(el.querySelector(".q-retry"), (d.status === "failed" || d.status === "cancelled") && fixBtn.hidden);
  show(el.querySelector(".q-report"), d.status === "failed");
  if (d.status !== entry.sendFor) offerSend(entry);
  show(el.querySelector(".q-show"), d.status === "completed" && (d.filepaths || []).length > 0);
}

// ---- send to another app

/** Show "Send to" on a finished download if another app can open its files. */
async function offerSend(entry) {
  const btn = entry.el.querySelector(".q-send");
  entry.sendFor = entry.data.status;
  const targets = entry.data.status === "completed"
    ? await call("send_targets", { id: entry.data.id }).catch(() => []) : [];
  show(btn, targets.length > 0);
  if (!targets.length) return;
  btn.textContent = targets.length === 1 ? t("Send to {app}", { app: targets[0].name }) : t("Send to…");
  btn.setAttribute("aria-haspopup", targets.length > 1 ? "menu" : "false");
  const send = async (target) => {
    show($("send-menu"), false);
    try { await call("send_to", { id: entry.data.id, target: target.id }); }
    catch (err) { showToast(err.message, "error", { raw: err.raw }); }
  };
  btn.onclick = () => {
    if (targets.length === 1) return send(targets[0]);
    const menu = $("send-menu");
    menu.replaceChildren(...targets.map((t) => {
      const b = Object.assign(document.createElement("button"), { type: "button", className: "btn small", textContent: t.name });
      b.setAttribute("role", "menuitem");
      b.addEventListener("click", () => { send(t); btn.focus(); });
      return b;
    }));
    show(menu);
    const at = btn.getBoundingClientRect();
    menu.style.top = `${Math.min(at.bottom + 4, innerHeight - menu.offsetHeight - 8)}px`;
    menu.style.left = `${Math.max(8, at.right - menu.offsetWidth)}px`;
    menu.firstChild.focus();
  };
}
document.addEventListener("pointerdown", (e) => { if (!$("send-menu").contains(e.target)) show($("send-menu"), false); });
document.addEventListener("keydown", (e) => { if (e.key === "Escape") show($("send-menu"), false); });
document.addEventListener("scroll", () => show($("send-menu"), false));

// ---- when finished

function showWhenFinished(when = {}) {
  for (const box of document.querySelectorAll("[data-finish]")) box.checked = !!when[box.dataset.finish];
  // Out of the way in Simple, but never on without being seen.
  $("when-finished").classList.toggle("adv", !Object.values(when).some(Boolean));
}

$("when-finished").addEventListener("change", async () => {
  const boxes = [...document.querySelectorAll("[data-finish]")];
  const when = Object.fromEntries(boxes.map((b) => [b.dataset.finish, b.checked]));
  try { showWhenFinished((await call("put_config", { update: { when_finished: when } })).when_finished); }
  catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

// Webviews only let a page make sound that a click has allowed once.
let audio;
document.addEventListener("click", () => {
  if (audio || !document.querySelector('[data-finish="sound"]').checked) return;
  audio = new AudioContext();
  audio.resume().then(() => audio.suspend());
});

/** Two soft notes, made here so that no sound file is needed. */
async function playDone() {
  audio ??= new AudioContext();
  await audio.resume();
  for (const [freq, at] of [[660, 0], [880, 0.18]]) {
    const tone = audio.createOscillator(), volume = audio.createGain();
    const t = audio.currentTime + at;
    tone.frequency.value = freq;
    volume.gain.setValueAtTime(0, t);
    volume.gain.linearRampToValueAtTime(0.25, t + 0.02);
    volume.gain.exponentialRampToValueAtTime(0.001, t + 0.6);
    tone.connect(volume).connect(audio.destination);
    tone.start(t);
    tone.stop(t + 0.65);
  }
  setTimeout(() => audio.suspend(), 1500);
}

function showSleep(left) {
  const was = $("sleep").hidden;
  show($("sleep"), left != null);
  $("sleep-left").textContent = left ?? "";
  if (was && left != null) $("sleep-cancel").focus();
}
$("sleep-cancel").addEventListener("click", () => {
  showSleep(null);
  call("cancel_sleep").catch((err) => showToast(err.message, "error", { raw: err.raw }));
});

function renderProgress(entry) {
  const { data: d, el } = entry;
  const p = d.progress;
  const wrap = el.querySelector(".q-progress");
  const fill = el.querySelector(".fill");
  wrap.classList.toggle("empty-progress", !p);

  fill.className = "fill";
  if (d.status === "completed") {
    fill.classList.add("done");
    fill.style.width = "100%";
  } else if (d.status === "downloading" && (!p || p.percent == null)) {
    fill.classList.add("indeterminate");
  } else {
    fill.style.width = `${p?.percent ?? 0}%`;
    if (d.status === "failed") fill.classList.add("failed");
    if (d.status === "cancelled") fill.classList.add("cancelled");
  }

  const pct = d.status === "completed" ? 100 : p?.percent;
  el.querySelector(".q-pct").textContent = pct != null ? `${decimal(pct.toFixed(1))}${language === "de" ? " " : ""}%` : "";
  el.querySelector(".q-speed").textContent = p?.speed ? `${fmtBytes(p.speed)}/s` : "";
  el.querySelector(".q-eta").textContent = p?.eta != null && d.status === "downloading" ? t("ETA {time}", { time: fmtDuration(p.eta) }) : "";
  el.querySelector(".q-size").textContent = p?.total
    ? `${fmtBytes(p.downloaded)} / ${fmtBytes(p.total)}`
    : p?.downloaded ? fmtBytes(p.downloaded) : "";
  el.querySelector(".q-phase").textContent = d.status === "downloading" ? tb(d.phase) : "";
}

// ---- night downloads

function waitsForNight(d) {
  return d.status === "queued" && !d.start_now && state.schedule !== null && !state.schedule.open;
}

function renderNight() {
  const s = state.schedule;
  const waiting = [...state.items.values()].filter(({ data }) => waitsForNight(data)).length;
  show($("night-start-all"), waiting > 1);
  if (!s) return;
  $("night-status").textContent = s.open
    ? t("Downloads may start until {time}", { time: clockTime(s.until) })
    : waiting
      ? tn(waiting, "Waiting until {time} · {n} download", "Waiting until {time} · {n} downloads", { time: clockTime(s.until) })
      : t("New downloads will wait until {time}", { time: clockTime(s.until) });
}

function setSchedule(schedule) {
  state.schedule = schedule || null;
  for (const entry of state.items.values()) if (entry.data.status === "queued") renderItem(entry);
  renderNight();
}

function showNight(night) {
  const { on = false, start = "01:00", end = "06:00" } = night || {};
  $("night-on").checked = on;
  $("night-start").value = start;
  $("night-end").value = end;
  show($("night-times"), on);
  show($("night-info"), on);
}

async function saveNight() {
  const on = $("night-on").checked;
  show($("night-times"), on);
  show($("night-info"), on);
  show($("night-error"), false);
  try {
    const night = { on, start: $("night-start").value, end: $("night-end").value };
    const cfg = await call("put_config", { update: { night_downloads: night } });
    // Not while the next time is being typed.
    if (!["night-start", "night-end"].includes(document.activeElement?.id)) showNight(cfg.night_downloads);
  } catch (err) {
    // The last valid times still apply; say so until this is corrected.
    $("night-error").textContent = t("Not saved: {error}", { error: err.message });
    show($("night-error"));
    show($("night-info"));
  }
}

$("night-on").addEventListener("change", saveNight);
for (const id of ["night-start", "night-end"]) {
  $(id).addEventListener("change", saveNight);
}
$("night-start-all").addEventListener("click", async () => {
  try { await call("start_now", { id: null }); }
  catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

function updateQueueChrome() {
  const counts = { queued: 0, downloading: 0, completed: 0, failed: 0, cancelled: 0 };
  for (const { data } of state.items.values()) counts[data.status] = (counts[data.status] || 0) + 1;
  const parts = [];
  if (counts.downloading) parts.push(t("{n} active", { n: counts.downloading }));
  if (counts.queued) parts.push(t("{n} queued", { n: counts.queued }));
  const finished = counts.completed + counts.failed + counts.cancelled;
  if (finished) parts.push(t("{n} finished", { n: finished }));
  $("queue-counts").textContent = parts.join(" · ");
  $("clear-finished").disabled = finished === 0;
  show($("queue-empty"), state.items.size === 0);
  renderNight();
}

$("clear-finished").addEventListener("click", async () => {
  try {
    const { removed } = await call("clear_finished");
    removeItems(removed);
  } catch { /* queue:removed events keep the list in sync */ }
});

// ================================================================ queue events

function applySnapshot({ items }) {
  const keep = new Set(items.map((i) => i.id));
  removeItems([...state.items.keys()].filter((id) => !keep.has(id)));
  for (const item of items) upsertItem(item);
  // Keep DOM order identical to the backend's queue order.
  for (const item of items) $("queue").append(state.items.get(item.id).el);
}

async function connectQueue() {
  // Listen before taking the snapshot so no update is missed.
  await listen("queue:item", (e) => upsertItem(e.payload));
  await listen("queue:progress", (e) => {
    const { id, ...progress } = e.payload;
    const entry = state.items.get(id);
    if (!entry) return;
    entry.data.progress = progress;
    renderProgress(entry);
    if (progress.playlist_index) renderItem(entry);
  });
  await listen("queue:log", (e) => {
    const { id, line } = e.payload;
    const entry = state.items.get(id);
    if (!entry || !entry.logLoaded) return;
    const pre = entry.el.querySelector(".log pre");
    const stick = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
    pre.append(line + "\n");
    if (pre.textContent.length > 200_000) pre.textContent = pre.textContent.slice(-150_000);
    if (stick) pre.scrollTop = pre.scrollHeight;
  });
  await listen("queue:removed", (e) => removeItems(e.payload.ids));
  await listen("queue:finished", (e) => { if (e.payload) playDone(); });
  await listen("sleep:countdown", (e) => showSleep(e.payload));
  await listen("app:error", (e) => showToast(tb(e.payload), "error", { raw: e.payload }));
  await listen("queue:done", (e) => notifyDone(e.payload));
  await listen("queue:schedule", (e) => setSchedule(e.payload));
  const snapshot = await call("get_queue");
  state.schedule = snapshot.schedule || null;
  applySnapshot(snapshot);
}

/** A download ended: the system tells it if the window is not in front. */
function notifyDone({ title, status, error }) {
  const heading = { completed: t("Download finished"), failed: t("Download failed") }[status];
  if (heading) call("notify", { heading, body: [title, tb(error)].filter(Boolean).join("\n") }).catch(() => {});
}

// ================================================================ language

$("language").addEventListener("change", async (e) => {
  try {
    await call("put_config", { update: { language: e.target.value, advanced: collectAdvanced() } });
    // Everything on the page is made anew; downloads go on in the backend.
    sessionStorage.setItem("links", $("url").value.trim());
    location.reload();
  } catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

// ============================================================ new versions

/** The answer of GitHub, asked for once. */
let newest;

async function lookForUpdate() {
  if ($("update-notice").checked) newest ??= call("newer_version").catch(() => null);
  const found = await newest;
  const version = $("update-notice").checked && found; // it may have been turned off meanwhile
  $("update").textContent = version ? t("Version {version} is available", { version }) : "";
  $("update").hidden = !version;
}
$("update").addEventListener("click", () => call("open_download_page"));
$("update-notice").addEventListener("change", async (e) => {
  try { await call("put_config", { update: { update_notice: e.target.checked } }); }
  catch (err) { showToast(err.message, "error", { raw: err.raw }); }
  lookForUpdate();
});

// ================================================================ boot

const booted = (async () => {
  try {
    const cfg = await call("get_config");
    $("language").value = cfg.language || "auto";
    setLanguage($("language").value);
    await loadStatus();
    applyConfig(cfg);
    setSegmented($("presets"), state.preset);
    updateDependents();
  } catch (err) {
    const banner = $("dep-banner");
    banner.textContent = t("Cannot reach the backend: {error}", { error: err.message });
    show(banner);
  }
  connectQueue().catch((err) => {
    const banner = $("dep-banner");
    banner.textContent = t("Cannot follow the download queue: {error}", { error: err.message });
    show(banner);
  });
  updateQueueChrome();
  updateDownloadButton();
  schedulePreview();
  // A link pasted while the app was starting stays, and is looked up again now
  // that the settings (cookies, say) are known.
  const early = $("url").value.trim() !== "";
  if (!early) $("url").value = sessionStorage.getItem("links") || ""; // see "language"
  sessionStorage.removeItem("links");
  $("url").dispatchEvent(new Event("input"));
  if (early) refetchIfNeeded();
  $("url").focus();
  try {
    await listen("window:focused", () => {
      checkCopiedLink();
      // Another app may have been installed meanwhile.
      for (const entry of state.items.values()) if (entry.data.status === "completed") offerSend(entry);
    });
  }
  catch { /* only an offer */ }
  checkCopiedLink(); // the window may have had the focus before this was listening
})();
