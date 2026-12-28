"use strict";

// The Following and History views. Shares the helpers and `state` of app.js.

const fromTemplate = (id) => $(id).content.firstElementChild.cloneNode(true);

// ================================================================ views

const VIEWS = ["download", "subs", "history"];

function setView(view) {
  if (view === state.view) return;
  state.view = view;
  if (state.started) call("put_config", { update: { view } }).catch(() => {});
  for (const v of VIEWS) show($(`view-${v}`), v === view);
  for (const b of $("views").querySelectorAll("button")) {
    if (b.dataset.view === view) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
  window.scrollTo(0, 0);
  if (view === "history") loadHistory();
  if (view === "subs") {
    // Start from the current settings, unless a link is already being added.
    if (!$("sub-url").value) {
      $("sub-preset").value = state.preset;
      $("sub-codec").value = $("video-codec").value;
      subCodecShown();
      $("sub-dir").value = $("output-dir").value;
      $("sub-folders").checked = $("channel-folders").checked;
    }
    if (!subs.size) $("sub-url").focus();
  }
}

$("views").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-view]");
  if (b) setView(b.dataset.view);
});

// ================================================================ following

const subs = new Map();     // id -> { data, el, group, shown }
const ticked = new Set();   // `${subscription id} ${video key}`
let check = { running: false };

const tickKey = (id, video) => `${id} ${video.key}`;

function presetOptions(select) {
  select.replaceChildren(...state.presets.map((p) => new Option(tb(p.label), p.id)));
}

function upsertSub(data) {
  let entry = subs.get(data.id);
  if (!entry) {
    entry = { data, el: fromTemplate("sub-tpl"), group: fromTemplate("new-tpl"), shown: "" };
    subs.set(data.id, entry);
    wireSub(entry);
    wireGroup(entry);
    $("subs-list").append(entry.el);
    $("new-groups").append(entry.group);
  }
  entry.data = data;
  renderSub(entry);
  renderGroup(entry);
  updateSubsChrome();
}

function removeSub(id) {
  const entry = subs.get(id);
  if (!entry) return;
  entry.el.remove();
  entry.group.remove();
  subs.delete(id);
  updateSubsChrome();
}

function subMessage(entry, text, cls = "") {
  const msg = entry.el.querySelector(".q-msg");
  msg.textContent = text;
  msg.className = `q-msg ${cls}`;
}

function renderSub({ data: d, el }) {
  const title = el.querySelector(".q-title");
  title.textContent = title.title = d.title;
  show(el.querySelector(".badge"), d.auto);
  el.querySelector(".s-site").textContent = d.site;
  const link = el.querySelector(".s-link");
  link.textContent = link.title = d.url;
  const settings = el.querySelector(".s-settings");
  settings.textContent = settings.title =
    [summaryText(d.summary), d.cookies !== "none" && t("{browser} cookies", { browser: d.cookies }), d.output_dir].filter(Boolean).join(" · ");
  const help = d.outdated ? outdatedHelp(d.failed) : null;
  subMessage({ el }, help ? help.text : tb(d.error || d.note), d.error ? "error" : "warn");
  const fixBtn = el.querySelector(".s-fix");
  fixBtn.textContent = help ? help.label : "";
  show(fixBtn, !!(help && help.label));
  el.querySelector(".row-note").textContent = [
    d.last_checked ? t("Checked {date}", { date: fmtDate(d.last_checked) }) : t("Not checked yet"),
    d.new.length && t("{n} new", { n: d.new.length }),
    d.limit_gb && t("{used} of {limit} used", { used: fmtBytes(d.used), limit: fmtBytes(d.limit_gb * 2 ** 30) }),
    d.waiting && t("{n} live or upcoming", { n: d.waiting }),
    d.left_out && t("{n} left out by the rules", { n: d.left_out }),
  ].filter(Boolean).join(" · ");
  el.querySelector(".row-note").title = d.left_out ? [...d.left_out_titles, d.left_out > d.left_out_titles.length && "…"].filter(Boolean).join("\n") : "";
}

function wireSub(entry) {
  const { el } = entry;
  const form = el.querySelector(".s-form");
  const error = form.querySelector(".msg");
  const edit = el.querySelector(".s-edit");
  const id = entry.data.id;
  presetOptions(form.elements.preset);
  codecOptions(form.elements.codec);
  const codecShown = () => show(form.querySelector(".s-codec"), !isAudio(form.elements.preset.value));
  form.elements.preset.addEventListener("change", codecShown);

  const setOpen = (open) => {
    show(form, open);
    edit.setAttribute("aria-expanded", String(open));
    show(error, false);
  };
  edit.addEventListener("click", () => {
    if (!form.hidden) return setOpen(false);
    const d = entry.data;
    form.elements.title.value = d.title;
    form.elements.preset.value = d.preset;
    form.elements.codec.value = d.video_codec || "auto";
    codecShown();
    form.elements.dir.value = d.output_dir;
    form.elements.folders.checked = d.channel_folders;
    form.elements.auto.checked = d.auto;
    form.elements.copy.checked = false;
    const { rules } = d;
    form.elements.words.value = rules.words;
    form.elements.not_words.value = rules.not_words;
    form.elements.min.value = rules.min_minutes ?? "";
    form.elements.max.value = rules.max_minutes ?? "";
    form.elements.shorts.checked = rules.skip_shorts;
    show(form.querySelector(".s-shorts"), d.site === "YouTube" && !/\/shorts\/?$/.test(d.url));
    form.querySelector(".s-rules:not(.s-limit)").open = !!(rules.words || rules.not_words || rules.min_minutes || rules.max_minutes || rules.skip_shorts);
    form.elements.limit.value = d.limit_gb || "";
    form.querySelector(".s-limit").open = !!d.limit_gb;
    setOpen(true);
    form.elements.title.focus();
  });
  form.querySelector(".s-cancel").addEventListener("click", () => { setOpen(false); edit.focus(); });
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const f = form.elements;
    const req = { title: f.title.value, preset: f.preset.value, video_codec: f.codec.value, output_dir: f.dir.value.trim(), channel_folders: f.folders.checked, auto: f.auto.checked };
    req.rules = {
      words: f.words.value,
      not_words: f.not_words.value,
      min_minutes: f.min.valueAsNumber || null,
      max_minutes: f.max.valueAsNumber || null,
      skip_shorts: f.shorts.checked,
    };
    req.limit_gb = f.limit.valueAsNumber || 0;
    if (f.copy.checked) req.opts = { ...payload(), url: "" };
    try {
      upsertSub(await call("update_subscription", { id, req }));
      setOpen(false);
      edit.focus();
    } catch (err) {
      error.textContent = err.message;
      show(error);
    }
  });

  el.querySelector(".s-check").addEventListener("click", () => startCheck([id]));
  el.querySelector(".s-fix").addEventListener("click", (e) => updateAndRetry(e.currentTarget, entry.data.failed, () => startCheck([id])));
  el.querySelector(".s-remove").addEventListener("click", async () => {
    try {
      const { title } = entry.data;
      await call("remove_subscription", { id });
      removeSub(id);
      undoToast(t("No longer following {title}", { title }), "undo_subscriptions", loadSubs);
    } catch (err) { subMessage(entry, err.message, "error"); }
  });
}

function undoToast(message, command, after) {
  showToast(message, "ok", {
    autoHide: 10000,
    action: {
      label: t("Undo"),
      run: async () => {
        try { await call(command); await after(); }
        catch (err) { showToast(err.message, "error", { raw: err.raw }); }
      },
    },
  });
}

// ---- new videos, one group per subscription

function tickedIn({ data }) {
  return data.new.filter((v) => ticked.has(tickKey(data.id, v))).map((v) => v.key);
}

function renderGroup(entry) {
  const { data: d, group } = entry;
  show(group, d.new.length > 0);
  group.querySelector(".new-title").textContent = d.title;
  const current = JSON.stringify(d.new);
  if (current !== entry.shown) {
    entry.shown = current;
    const keep = new Set(d.new.map((v) => tickKey(d.id, v)));
    for (const key of ticked) if (key.startsWith(`${d.id} `) && !keep.has(key)) ticked.delete(key);
    group.querySelector(".new-list").replaceChildren(...d.new.map((v) => {
      const box = Object.assign(document.createElement("input"), { type: "checkbox", value: v.key });
      box.checked = ticked.has(tickKey(d.id, v));
      const span = (cls, text) => Object.assign(document.createElement("span"), { className: cls, textContent: text });
      const tags = [v.downloaded && t("downloaded"), v.restricted && t("members only"), v.unsure && (v.duration ? t("title unknown") : t("length unknown"))].filter(Boolean).join(" · ");
      const label = document.createElement("label");
      label.append(box, span("box", ""), span("name", v.title), span("tag", tags), span("num", v.duration ? fmtDuration(v.duration) : ""));
      label.title = `${v.title}\n${v.url}\n${t("Found {date}", { date: fmtDate(v.found) })}`;
      const li = document.createElement("li");
      li.append(label);
      return li;
    }));
  }
  updateGroup(entry);
}

function updateGroup(entry) {
  const { data: d, group } = entry;
  const count = tickedIn(entry).length;
  group.querySelector(".head-note").textContent = t("{n} of {total}", { n: count, total: d.new.length });
  const download = group.querySelector(".n-download");
  const skip = group.querySelector(".n-skip");
  download.textContent = count ? t("Download {n}", { n: count }) : t("Download|button");
  skip.textContent = count ? t("Skip {n}", { n: count }) : t("Skip");
  download.disabled = !count || !state.ytdlpOk || !!entry.busy;
  skip.disabled = !count || !!entry.busy;
}

function wireGroup(entry) {
  const { group } = entry;
  const { id } = entry.data;
  const tick = (video, on) => ticked[on ? "add" : "delete"](tickKey(id, video));
  group.querySelector(".new-list").addEventListener("change", (e) => {
    tick({ key: e.target.value }, e.target.checked);
    updateGroup(entry);
  });
  for (const [cls, on] of [[".n-all", true], [".n-none", false]]) {
    group.querySelector(cls).addEventListener("click", () => {
      for (const v of entry.data.new) tick(v, on);
      for (const box of group.querySelectorAll("input")) box.checked = on;
      updateGroup(entry);
    });
  }
  const act = async (run) => {
    const keys = tickedIn(entry);
    if (!keys.length || entry.busy) return;
    entry.busy = true;
    updateGroup(entry);
    try { await run(keys); }
    catch (err) { showToast(err.message, "error", { raw: err.raw }); }
    entry.busy = false;
    updateGroup(entry);
  };
  group.querySelector(".n-download").addEventListener("click", () => act(async (keys) => {
    const { queued, error } = await call("download_new_videos", { id, keys });
    const text = tn(queued, "{n} video added to the queue", "{n} videos added to the queue");
    if (error) showToast(`${text}. ${t("The rest stays here: {error}", { error: tb(error) })}`, "error", { raw: error });
    else showToast(text, "ok", { autoHide: 8000, action: { label: t("Show queue"), run: showQueue } });
  }));
  group.querySelector(".n-skip").addEventListener("click", () => act(async (keys) => {
    upsertSub(await call("skip_new_videos", { id, keys }));
    undoToast(tn(keys.length, "{n} video skipped", "{n} videos skipped"), "undo_subscriptions", loadSubs);
  }));
}

function showQueue() {
  setView("download");
  $("queue-panel").scrollIntoView();
}

// ---- checking

async function startCheck(ids = null) {
  try { await call("check_subscriptions", { ids }); }
  catch (err) { showToast(err.message, "error", { raw: err.raw }); }
}

function checkSummary(c) {
  if (c.error) return t("The check stopped: {error}", { error: tb(c.error) });
  if (c.total === undefined) return "";
  return [
    c.cancelled ? t("Cancelled after {n} of {total}", { n: c.done, total: c.total }) : tn(c.total, "{n} account checked", "{n} accounts checked"),
    c.found ? tn(c.found, "{n} new video", "{n} new videos") : t("nothing new"),
    c.queued && t("{n} added to the queue", { n: c.queued }),
    c.failed && t("{n} failed", { n: c.failed }),
    c.unchecked && t("{n} left out after the site turned requests away", { n: c.unchecked }),
  ].filter(Boolean).join(" · ");
}

function renderCheck(next, { announce = false } = {}) {
  check = next;
  const status = $("check-status");
  status.textContent = check.running
    ? [t("Checking {n} of {total}", { n: check.done + 1, total: check.total }), check.title, tb(check.detail)].filter(Boolean).join(" · ")
    : checkSummary(check);
  status.classList.toggle("error", !!check.failed || !!check.error);
  show(status, status.textContent !== "");
  $("check-cancel").disabled = false;
  updateSubsChrome();
  if (announce && !check.running && check.found && state.view !== "subs") {
    showToast(checkSummary(check), "ok", { action: { label: t("Show"), run: () => setView("subs") } });
  }
}

$("check-all").addEventListener("click", () => startCheck());
$("check-cancel").addEventListener("click", () => {
  $("check-cancel").disabled = true;
  call("cancel_subscription_check").catch(() => {});
});
$("check-on-start").addEventListener("change", async (e) => {
  try { await call("put_config", { update: { check_subscriptions_on_start: e.target.checked } }); }
  catch (err) { e.target.checked = !e.target.checked; showToast(err.message, "error", { raw: err.raw }); }
});

/** Files disappeared without a click, so say so. */
function videosTrashed({ title, count, bytes }) {
  historyChanged();
  showToast(tn(count, "{title}: {n} old video moved to the trash ({size})", "{title}: {n} old videos moved to the trash ({size})", { title, size: fmtBytes(bytes) }), "ok", {
    action: { label: t("Show"), run: () => setView("history") },
  });
}

function updateSubsChrome() {
  const total = [...subs.values()].reduce((n, { data }) => n + data.new.length, 0);
  $("subs-badge").textContent = total;
  show($("subs-badge"), total > 0);
  show($("new-panel"), subs.size > 0);
  show($("subs-panel"), subs.size > 0);
  show($("new-empty"), total === 0);
  $("subs-count").textContent = subs.size;
  show($("subs-backup"), subs.size > 0);
  show($("check-all"), !check.running);
  show($("check-cancel"), check.running);
  $("check-all").disabled = !state.ytdlpOk;
  for (const { el } of subs.values()) {
    for (const sel of [".s-check", ".s-fix"]) el.querySelector(sel).disabled = check.running || !state.ytdlpOk;
  }
  updateFollowButtons();
}

// ---- adding

let adding = false; // or the account being followed with a Follow button

function updateSubForm() {
  $("sub-add").disabled = adding || !state.ytdlpOk || !looksLikeUrl($("sub-url").value);
  $("sub-url").disabled = !!adding;
  show($("sub-add"), !adding);
  show($("sub-add-cancel"), !!adding);
  show($("sub-busy"), !!adding);
  updateFollowButtons();
}

/** Follow buttons carry the `account` of the video they belong to. */
function updateFollowButton(btn) {
  const { account } = btn;
  show(btn, !!account);
  if (!account) return;
  const following = [...subs.values()].some(({ data }) => data.account === account.key);
  btn.textContent = following ? t("Following|state") : adding === account.key ? t("Following…") : t("Follow");
  btn.classList.toggle("following", following);
  btn.disabled = following || !!adding || !state.ytdlpOk;
  btn.title = following
    ? t("{name} is in the Following tab", { name: account.name })
    : t("List new videos by {name} ({site}) in the Following tab", { name: account.name, site: account.site });
}

function updateFollowButtons() {
  for (const btn of [$("meta-follow"), ...document.querySelectorAll(".h-follow")]) updateFollowButton(btn);
}

/** Follow with the Download tab's settings; nothing is downloaded by itself. */
async function follow({ account }) {
  if (adding) return;
  adding = account.key;
  updateSubForm();
  try {
    const sub = await call("add_subscription", { req: { ...payload(), url: account.url, auto: false } });
    upsertSub(sub);
    showToast(t("Following {title}. New videos will be listed in the Following tab.", { title: sub.title }), "ok", {
      autoHide: 8000,
      action: { label: t("Show"), run: () => setView("subs") },
    });
  } catch (err) {
    if (err.code !== "cancelled") showToast(err.message, "error", { raw: err.raw });
  }
  adding = false;
  updateSubForm();
}

$("meta-follow").addEventListener("click", (e) => follow(e.currentTarget));

function fillSubscriptionUrl(url) {
  if (adding) return;
  $("sub-url").value = url;
  $("sub-url").dispatchEvent(new Event("input"));
  $("sub-url").focus();
}

$("sub-url").addEventListener("input", () => { show($("sub-error"), false); updateSubForm(); });
$("sub-add-cancel").addEventListener("click", () => call("cancel_add_subscription").catch(() => {}));
const subCodecShown = () => show($("sub-codec-field"), !isAudio($("sub-preset").value));
$("sub-preset").addEventListener("change", subCodecShown);
$("sub-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  if ($("sub-add").disabled) return;
  const req = {
    ...payload(),
    url: $("sub-url").value.trim(),
    preset: $("sub-preset").value,
    video_codec: $("sub-codec").value,
    output_dir: $("sub-dir").value.trim(),
    channel_folders: $("sub-folders").checked,
    auto: $("sub-auto").checked,
  };
  adding = true;
  show($("sub-error"), false);
  updateSubForm();
  try {
    const sub = await call("add_subscription", { req });
    upsertSub(sub);
    $("sub-url").value = "";
    $("sub-auto").checked = false;
    showToast(t("Following {title}. New videos will show up here from now on.", { title: sub.title }), "ok", { autoHide: 8000 });
  } catch (err) {
    if (err.code !== "cancelled") {
      $("sub-error").textContent = err.message;
      show($("sub-error"));
    }
  }
  adding = false;
  updateSubForm();
  $("sub-url").focus();
});

$("subs-backup").addEventListener("click", async () => {
  const day = new Date().toLocaleDateString("sv"); // 2026-01-31
  const text = { title: t("Back up followed accounts"), file_name: `${t("Followed accounts")} ${day}.json`, kind: t("Backup") };
  try {
    const count = await call("back_up_accounts", { text });
    if (count != null) showToast(tn(count, "Saved {n} account", "Saved {n} accounts"), "ok", { autoHide: 5000 });
  } catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

$("subs-restore").addEventListener("click", async () => {
  try {
    const done = await call("restore_accounts", { text: { title: t("Restore followed accounts"), kind: t("Backup") } });
    if (!done) return;
    const text = [tn(done.added, "Restored {n} account", "Restored {n} accounts")];
    if (done.known) text.push(t("{n} already followed", { n: done.known }));
    showToast(text.join(", "), "ok", { autoHide: 8000 });
  } catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

async function loadSubs() {
  const { items, check: current } = await call("get_subscriptions");
  const keep = new Set(items.map((s) => s.id));
  for (const id of [...subs.keys()]) if (!keep.has(id)) removeSub(id);
  for (const s of items) upsertSub(s);
  // Same order as the backend, also after an undo.
  for (const s of items) {
    $("subs-list").append(subs.get(s.id).el);
    $("new-groups").append(subs.get(s.id).group);
  }
  renderCheck(current);
}

// ================================================================ history

let historySeq = 0;

/** Show the entries the search matches; `more` appends the next page. */
async function loadHistory({ more = false } = {}) {
  const seq = ++historySeq;
  const list = $("history-list");
  const query = $("history-search").value.trim();
  try {
    const res = await call("get_history", { query, offset: more ? list.children.length : 0 });
    if (seq !== historySeq) return;
    const rows = res.entries.map(historyRow);
    if (more) list.append(...rows);
    else list.replaceChildren(...rows);
    $("history-count").textContent = query ? t("{n} of {total}", { n: res.matched, total: res.total }) : res.total || "";
    $("history-clear").disabled = res.total === 0;
    $("history-empty").textContent = res.total ? t("Nothing matches the search.")
      : t("Nothing downloaded yet. Finished downloads stay listed here after the queue is cleared.");
    show($("history-empty"), res.matched === 0);
    show($("history-more"), list.children.length < res.matched);
    show($("history-error"), false);
  } catch (err) {
    if (seq !== historySeq) return;
    $("history-error").textContent = err.message;
    show($("history-error"));
  }
}

function historyRow(d) {
  const el = fromTemplate("history-tpl");
  const text = (sel, value) => { const n = el.querySelector(sel); n.textContent = n.title = value; };
  const message = (value, cls) => { text(".q-msg", value); el.querySelector(".q-msg").className = `q-msg ${cls}`; };
  text(".q-title", d.title);
  text(".h-link", d.url);
  text(".h-file", d.files.length > 1 ? t("{n} files → {folder}", { n: d.files.length, folder: d.output_dir }) : d.files[0]);
  text(".row-note", `${fmtDate(d.finished)} · ${summaryText(d.summary)}`);
  const badge = el.querySelector(".badge");
  const gone = d.trashed ? t("Moved to the trash") : t("File missing");
  badge.textContent = d.exists ? t("Partial") : gone;
  if (d.trashed) badge.title = t("By the storage limit of the followed account");
  badge.classList.toggle("failed", !d.exists && !d.trashed);
  show(badge, !d.exists || d.partial);

  el.querySelector(".h-open").disabled = !d.exists;
  const on = (sel, run) => el.querySelector(sel).addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    btn.disabled = true;
    try { await run(); message("", ""); } catch (err) { message(err.message, "error"); }
    btn.disabled = false;
  });
  const followBtn = el.querySelector(".h-follow");
  followBtn.account = d.account;
  updateFollowButton(followBtn);
  followBtn.addEventListener("click", () => follow(followBtn));
  on(".h-open", () => call("open_history", { id: d.id }));
  on(".h-show", () => call("reveal_history", { id: d.id }));
  on(".h-again", async () => {
    upsertItem(await call("redownload_history", { id: d.id }));
    showToast(t("Added to the queue: {title}", { title: d.title }), "ok", { autoHide: 8000, action: { label: t("Show queue"), run: showQueue } });
  });
  on(".h-remove", () => forget(d.id, t("Forgot {title}. The file was not touched.", { title: d.title })));
  return el;
}

async function forget(id, message) {
  const { removed } = await call("remove_history", { id });
  historyChanged();
  undoToast(message || tn(removed, "Forgot {n} entry. The file was not touched.", "Forgot {n} entries. The files were not touched."), "undo_history", historyChanged);
}

/** Entries were added or removed: refresh what shows them. */
function historyChanged() {
  state.checkedLinks = "[]";
  scheduleHistoryLookup();
  // Listed new videos may count as downloaded now.
  if ([...subs.values()].some(({ data }) => data.new.length)) loadSubs().catch(() => {});
  if (state.view === "history") return loadHistory();
}

function openHistory(query) {
  $("history-search").value = query;
  if (state.view === "history") loadHistory();
  else setView("history");
}

$("history-search").addEventListener("input", debounce(() => loadHistory(), 150));
$("history-more").addEventListener("click", () => loadHistory({ more: true }));
$("history-clear").addEventListener("click", async () => {
  try { await forget(null); }
  catch (err) { showToast(err.message, "error", { raw: err.raw }); }
});

// ================================================================ boot

booted.then(async () => {
  presetOptions($("sub-preset"));
  codecOptions($("sub-codec"));
  updateSubForm();
  await listen("history:changed", historyChanged);
  await listen("subs:item", (e) => upsertSub(e.payload));
  await listen("subs:removed", (e) => removeSub(e.payload.id));
  await listen("subs:trashed", (e) => videosTrashed(e.payload));
  await listen("subs:check", (e) => renderCheck(e.payload, { announce: true }));
  setView(VIEWS.includes(state.lastView) ? state.lastView : "download");
  state.started = true;
  await listen("links:opened", takeOpened);
  await takeOpened();
  await loadSubs();
}).catch((err) => showToast(t("Cannot load the followed accounts: {error}", { error: err.message }), "error", { raw: err.raw }));
