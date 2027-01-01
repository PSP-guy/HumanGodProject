"use strict";

// ---- small helpers ----

const $ = (id) => document.getElementById(id);

/** Builds an element. Strings become text, never HTML, so names from a save cannot do anything. */
function el(tag, props = {}, ...children) {
  const [name, ...classes] = tag.split(".");
  const node = document.createElement(name || "div");
  if (classes.length) node.className = classes.join(" ");
  for (const [key, value] of Object.entries(props)) {
    const val = (key === "title" || key === "aria-label" || key === "placeholder") ? trUi(value) : value;
    if (key.includes("-") || key === "role") node.setAttribute(key, val);
    else node[key] = val;
  }
  node.append(...children.flat(Infinity).filter((c) => c != null && c !== false).map((c) => (typeof c === "string" ? trUi(c) : c)));
  return node;
}

function toast(text, bad = false) {
  if (!text) return;
  const node = el("div" + (bad ? ".bad" : ""), { onclick: () => node.remove() }, trUi(text));
  $("toasts").append(node);
  setTimeout(() => node.remove(), bad ? 12000 : 5000);
}

/** The look of a control, which goes over into the new one when a page is drawn again. */
const LOOK = ["opacity", "filter", "color", "backgroundColor", "borderColor"], STATE_TIME = 150;
const isStill = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const lookOf = (node, part) => { const style = getComputedStyle(node, part); return Object.fromEntries((part ? ["translate"] : LOOK).map((key) => [key, style[key]])); };

/** Draws the same page again. `draw` makes new nodes; those with an id go on from the look of the old ones instead of jumping. */
function redrawn(find, draw) {
  if (isStill()) return draw();
  const partOf = (node) => (node.getAttribute("role") === "switch" ? "::before" : null);
  const looks = () => new Map([...find()?.querySelectorAll("[id]") ?? []].map((node) => [node.id, { node, part: partOf(node), look: lookOf(node), inner: partOf(node) && lookOf(node, "::before") }]));
  const before = looks();
  draw();
  for (const [id, now] of looks()) {
    const old = before.get(id);
    if (!old) continue;
    if (LOOK.some((key) => old.look[key] !== now.look[key])) now.node.animate([old.look, now.look], STATE_TIME);
    if (now.inner && old.inner?.translate !== now.inner.translate) now.node.animate([old.inner, now.inner], { duration: STATE_TIME, pseudoElement: "::before" });
  }
}

/**
 * Shows other content: what `find` gives fades out while the new content fades in. `change` works at once, so the page is never
 * locked; a copy of the old content stays behind for the moment. Everything else on the page stands still.
 */
function fade(find, change, { hasCopy = true } = {}) {
  document.querySelectorAll(".leaving").forEach((node) => node.remove());
  const old = find();
  if (isStill() || !old?.isConnected) return change();
  const places = [...old.querySelectorAll("aside")].map((node) => node.getBoundingClientRect());
  let copy = null;
  if (hasCopy && old.childElementCount) {
    const at = old.getBoundingClientRect(), view = document.querySelector("main").getBoundingClientRect();
    copy = old.cloneNode(true);
    copy.classList.add("leaving");
    copy.inert = true;
    copy.removeAttribute("id");
    copy.querySelectorAll("[id]").forEach((node) => node.removeAttribute("id"));
    const fields = old.querySelectorAll("input");
    copy.querySelectorAll("input").forEach((field, i) => { field.value = fields[i].value; });
    // The place in the window, without what is scrolled out of sight.
    Object.assign(copy.style, { left: `${at.left}px`, top: `${at.top}px`, width: `${at.width}px`, height: `${at.height}px`, display: getComputedStyle(old).display,
      clipPath: `inset(${Math.max(0, view.top - at.top)}px -9px ${Math.max(0, at.bottom - view.bottom)}px)` });
  }
  const done = change(), now = find();
  if (!now?.isConnected) return done;
  now.getAnimations().forEach((a) => a.cancel());
  now.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 180, easing: "ease-out" });
  if (copy) {
    now.after(copy);
    // What is placed by the page, or stays while it scrolls, finds another place in the copy.
    copy.querySelectorAll("aside").forEach((node, i) => {
      const at = node.getBoundingClientRect();
      node.style.translate = `${places[i].left - at.left}px ${places[i].top - at.top}px`;
    });
    copy.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 120, easing: "ease-in", fill: "forwards" }).onfinish = () => copy.remove();
  }
  return done;
}

/** Runs `work` in a moment, or right now with `isNow`, but never while a mouse button is held: a click must not lose what it was aimed at. */
function soon(work, isNow = false) {
  if (isNow && !soon.isHeld) return void work();
  soon.todo.add(work);
  if (!soon.isHeld) setTimeout(soon.run);
}
soon.todo = new Set();
soon.run = () => {
  if (soon.isHeld) return;
  const todo = [...soon.todo];
  soon.todo.clear();
  todo.forEach((work) => work());
};
document.addEventListener("pointerdown", () => { soon.isHeld = true; }, true);
for (const end of ["pointerup", "pointercancel"]) document.addEventListener(end, () => { soon.isHeld = false; setTimeout(soon.run); }, true);
// The button can also be let go outside of the window.
document.addEventListener("pointermove", (e) => { if (soon.isHeld && !e.buttons) { soon.isHeld = false; soon.run(); } }, true);

async function call(path, body) {
  const options = body === undefined ? {} : {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  };
  let answer;
  try {
    answer = await fetch("/api/launcher/" + path, options);
  } catch {
    throw new Error(tr("本地服务没有响应，请重新打开启动器", "Local server is not responding. Please reopen the launcher."));
  }
  if (!answer.ok) throw new Error(await answer.text() || tr("操作没有成功", "Action failed"));
  return answer.json();
}

/** Runs the work of a button once, shows the result and never leaves the button stuck. */
function button(tag, text, work, props = {}) {
  const node = el("button." + tag, { type: "button", ...props }, text);
  node.onclick = async () => {
    node.disabled = true;
    try {
      const done = await work();
      toast(done?.message);
    } catch (e) {
      toast(e.message, true);
    } finally {
      node.disabled = Boolean(props.disabled);
      refresh();
    }
  };
  return node;
}

/** Shows our own dialog with a button for each choice: [text, look, , properties]. Returns the number of the chosen one, or -1. */
function choose(title, body, choices, field) {
  const dialog = $("dialog");
  // The news that a dialog is closed can come after the next one has opened.
  if (!dialog.open) choose.settle?.();
  dialog.className = "";
  dialog.onkeydown = null;
  $("dialog-title").textContent = trUi(title);
  $("dialog-body").replaceChildren(...[body, field].flat().filter(Boolean));
  const buttons = choices.map(([text, look, , props], i) => el("button." + look, { value: String(i), ...props }, text));
  const no = el("button.plain", { value: "", formNoValidate: true }, buttons.length ? "取消" : "关闭");
  $("dialog-buttons").replaceChildren(...buttons, no);
  dialog.returnValue = "";
  // A click beside the dialog is a no, but it must not cost the user a text. Pressing and letting go both count, so that
  // dragging out of the dialog does not close it; the buttons of the window are not beside it.
  const isBeside = (e) => {
    const r = dialog.getBoundingClientRect(), top = window.ipc ? $("bar").offsetHeight : 0;
    return e.clientY >= top && (e.clientX < r.left || e.clientX >= r.right || e.clientY < r.top || e.clientY >= r.bottom);
  };
  let startsBeside = false;
  dialog.onpointerdown = (e) => { startsBeside = !field && !e.button && isBeside(e); };
  // Enter on a button clicks it at 0, 0 without a pointer. The second click of a double click belongs to what opened the dialog.
  dialog.onclick = (e) => { if (startsBeside && e.detail === 1 && isBeside(e)) dialog.close(""); startsBeside = false; };
  dialog.showModal();
  (field ?? (!buttons.length || buttons[0].disabled || choices[0][1] === "danger" ? no : buttons[0])).focus();
  field?.select();
  return new Promise((done) => {
    choose.settle = () => { choose.settle = null; done(dialog.returnValue === "" ? -1 : Number(dialog.returnValue)); };
    dialog.onclose = () => { if (!dialog.open) choose.settle?.(); };
  });
}

/** One question. Returns false, or true, or the text of the input. */
async function ask(title, body, ok, { danger = false, input } = {}) {
  const field = input === undefined ? undefined : el("input", { value: input, maxLength: 30, required: true });
  const isYes = (await choose(title, body, [[ok, danger ? "danger" : "go"]], field)) === 0;
  return isYes && (field ? field.value : true);
}

function when(ms) {
  const date = new Date(ms), today = new Date();
  const locale = isEn() ? "en-US" : "zh-CN";
  const time = date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hour12: false });
  const days = Math.round((new Date(today).setHours(0, 0, 0, 0) - new Date(ms).setHours(0, 0, 0, 0)) / 86400000);
  if (days === 0) return tr("今天 ", "Today ") + time;
  if (days === 1) return tr("昨天 ", "Yesterday ") + time;
  const year = date.getFullYear() === today.getFullYear() ? undefined : "numeric";
  return date.toLocaleDateString(locale, { year, month: isEn() ? "short" : "long", day: "numeric" }) + " " + time;
}

const KINDS = {
  local_save: "手动备份", auto: "自动备份", before_reset: "重新开始之前", before_restore: "更换存档之前",
  before_upgrade: "程序升级之前", before_edit: "修改之前", edited: "修改过的备份", imported: "导入的存档",
};
const kindOf = (file) => trUi(KINDS[file.replace(/_\d+(_\d+)?\.db$/, "")] ?? "备份");
const titleOf = (save) => save.name || kindOf(save.file);

// ---- state shared by the pages ----

let status = null;
let catalog = null;
let catalogLang = null;
let current = "home";

const locked = () => status && ["running", "starting"].includes(status.game);
const getCatalog = async () => {
  if (catalog && catalogLang === currentLang) return catalog;
  catalogLang = currentLang;
  catalog = await call(`catalog?lang=${encodeURIComponent(currentLang)}`);
  return catalog;
};

/** Whether a number of `kind` (heroes, things, skins) comes from a mod. */
const isOfMod = (kind, id) => {
  const [from, to] = catalog.mod_ids[kind];
  return id >= from && id <= to;
};
/** The pages under "Mod" show what mods bring, the others everything else. */
const isHere = (kind, id) => isOfMod(kind, id) === Boolean(pages[current].isMods);
const modRows = (rows) => rows.filter((r) => isOfMod("things", r[0]));

function lockNotice(what) {
  return el("p.notice", { hidden: !locked() }, `游戏正在运行，现在不能${what}。请先退出游戏。`);
}

/** The one in the picture has run away. */
const MISSING = "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" fill="none" stroke="#a9adb5" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M44 20V10H6v44h38V44M11 47l9-11 7 7 4-4M27 26h7M25 31h6"/><circle cx="16" cy="21" r="3.5"/><g stroke="#ff8a2b"><circle cx="50" cy="20" r="4"/><path d="M48 25l-4 11 7 5-2 9M44 36l-4 7-7 1M47 28l-7 1-3 5M47 28l6 5 6-3"/></g></svg>`);
/** Pictures are optional: the next file, of this folder or as "other/file", is tried when one is missing, and in the end our own drawing stands for it. */
function icon(folder, ...files) {
  const image = el("img", { alt: "", loading: "lazy" });
  const next = () => {
    const file = files.shift();
    const path = file?.includes("/") ? file : `${folder}/${file}`;
    if (file) return void (image.src = `/assets/${path.split("/").map(encodeURIComponent).join("/")}.png`);
    image.onerror = null;
    image.src = MISSING;
    image.title = trUi("游戏里没有这张图");
    image.classList.add("missing");
  };
  image.onerror = next;
  next();
  return image;
}

/** Heroes and costumes. Most costumes also have a tamer picture, which only stands in when the usual one is missing. */
const portrait = (folder, art) => icon(folder, ...(!art ? [] : /_N\d+$/.test(art) ? [""] : ["", "_NonAdult"]).map((end) =>
  (folder === "hero_full_art" ? "UI_Icon_Hero_Full_" : "UI_Icon_Hero_") + art + end));

/** Our own line drawings, 24 by 24. */
const DRAWINGS = {
  star: "M12 3.8l2.5 5.2 5.7.8-4.1 4 1 5.7-5.1-2.7-5.1 2.7 1-5.7-4.1-4 5.7-.8z",
  heart: "M12 20l-7.3-7.2a4.7 4.7 0 0 1 6.7-6.6l.6.6.6-.6a4.7 4.7 0 0 1 6.7 6.6z",
  shirt: "M8.5 4L3.5 7l2 4 2-1v10h9V10l2 1 2-4-5-3c-.6 1.6-2 2.4-3.5 2.4S9.1 5.6 8.5 4z",
  sword: "M19.5 4.5L9.5 14.5M19.5 4.5V8L11 16.5l-3-3L16 4.5zM6 12l6 6M8.5 15.5L4.5 19.5",
  items: "M4 8l8-4 8 4v8.5l-8 4-8-4zM4 8l8 4 8-4M12 12v8.5M8 6l8 4",
  gem: "M7.5 4.5h9L20.5 10 12 20 3.5 10zM3.5 10h17M9 10l3 10 3-10",
  plus: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM12 8v8M8 12h8",
  minus: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM8.8 8.8l6.4 6.4M15.2 8.8l-6.4 6.4",
  restart: "M19 12a7 7 0 1 1-2.2-5.1M17.5 3v4.4h-4.4",
  crown: "M4 8l4 4 4-7 4 7 4-4-1.6 9.5H5.6zM5.6 20.5h12.8",
  coin: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM8 12h8",
  home: "M4 11l8-7 8 7v9h-5.5v-6h-5v6H4z",
  save: "M4 4h13l3 3v13H4zM8 4v5h7V4M7.5 20v-7h9v7",
  event: "M4 6h16v14H4zM4 10.5h16M8.5 3.5V8M15.5 3.5V8M9 15.2l2.2 2.2 4-4",
  edit: "M4 20l1-4.5L16.5 4 20 7.5 8.5 19zM14 6.5l3.5 3.5",
  mail: "M3.5 6h17v12.5h-17zM4 6.5l8 6.5 8-6.5",
  mods: "M4 4h6.5v6.5H4zM4 13.5h6.5V20H4zM13.5 13.5H20V20h-6.5zM16.75 4v6.5M13.5 7.25H20",
  gear: "M12 2.8l8 4.6v9.2l-8 4.6-8-4.6V7.4zM12 8.6a3.4 3.4 0 1 0 0 6.8 3.4 3.4 0 0 0 0-6.8z",
  folder: "M3.5 6h6l2 2.5h9V19h-17z",
  help: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM9.6 9.8c0-3.3 4.9-3.2 4.9-.1 0 2-2.5 2-2.5 4M12 16.4v.4",
  more: "M5 7h14M5 12h14M5 17h14",
  play: "M8.5 5.5v13l10-6.5z",
  skip: "M5 5.5v13l8-6.5zM13 5.5v13l8-6.5z",
  heroes: "M9 11a3.6 3.6 0 1 0 0-7.2A3.6 3.6 0 0 0 9 11zM2.5 20c0-4 2.8-6.3 6.5-6.3s6.5 2.3 6.5 6.3M18.5 8v6M15.5 11h6",
  female: "M12 13.5a4.8 4.8 0 1 0 0-9.6 4.8 4.8 0 0 0 0 9.6zM12 13.5v7M9 17.5h6",
  book: "M4.5 5.5c2.2 0 4.8.6 7.5 2.2 2.7-1.6 5.3-2.2 7.5-2.2v12.8c-2.2 0-4.8.6-7.5 2.2-2.7-1.6-5.3-2.2-7.5-2.2zM12 7.7v12.8",
  shield: "M12 3.5l7.5 3v5.4c0 4.6-3.1 7.7-7.5 9.1-4.4-1.4-7.5-4.5-7.5-9.1V6.5zM9.2 12l2 2 3.8-4",
  levels: "M12 20V5M5.5 11.5L12 5l6.5 6.5M5.5 18L12 11.5l6.5 6.5",
};
function drawing(name) {
  const box = el("span.drawing", { "aria-hidden": "true" });
  box.innerHTML = `<svg viewBox="0 0 24 24"><path d="${DRAWINGS[name]}"/></svg>`;
  return box;
}

/** Our own lock, which hangs on a chain (see `.chain`). */
function padlock() {
  const box = el("span", { "aria-hidden": "true" });
  box.innerHTML = '<svg viewBox="0 0 40 46"><path d="M11 21v-7a9 9 0 0 1 18 0v7" fill="none" stroke="#b9bec8" stroke-width="4.5"/><rect x="4" y="19" width="32" height="25" rx="4" fill="#2b2f38" stroke="#8d939e" stroke-width="2"/><path d="M4 26h32" stroke="#ffffff1f" stroke-width="1.5"/><circle cx="20" cy="31" r="3.4" fill="#ff8a2b"/><path d="M20 32v6" stroke="#ff8a2b" stroke-width="2.6" stroke-linecap="round"/></svg>';
  return box;
}

const percent = ([done, all]) => (all ? Math.floor((100 * done) / all) : 0);

/** Name, number and bar. A bar is only full when really everything is done. */
const meter = (name, progress, text = `${number.format(progress[0])} / ${number.format(progress[1])}`) => el("div.meter", {},
  el("span", {}, name), el("b", {}, text),
  el("div", { role: "progressbar", "aria-label": name, "aria-valuenow": percent(progress), "aria-valuemin": 0, "aria-valuemax": 100 },
    el("i", { style: `width:${progress[0] && Math.max(2, percent(progress))}%` })));

const meters = (info) => info
  ? el("div.meters", {}, meter("信仰等级", info.faith_progress), meter("角色", info.hero_progress), meter("主线关卡", info.main_progress), meter("支线关卡", info.side_progress))
  : el("p.lead", {}, "这份存档读取不了，可能已损坏");

/** Stands small beside a save. Which mods those are is told before the save is used. */
const OF_MODS = "该存档有Mod物品";

/** What is being made for the mods, and how far it is. */
const preparing = () => {
  const { step, done, all } = status?.progress ?? {};
  const label = step ? trUi(step) : tr("正在准备 Mod", "Preparing Mods");
  return label + (all ? (isEn() ? ` (${done} / ${all})` : `（${done} / ${all}）`) : "");
};

/** The mods a backup has things of, and what happens to those. */
async function modsOf(save) {
  if (!save.info?.has_mods) return null;
  const what = {
    on: "已打开，可以直接用。",
    off: "没有打开。它的东西会先收起来，打开这个 Mod 就会回来。",
    missing: "这台电脑上没有。它的东西会先收起来，把 Mod 放回来并打开就会回来。",
  };
  const mods = await call("mods-in-save?file=" + encodeURIComponent(save.file));
  return mods.length > 0 && el("div.notice", {}, el("b", {}, "这份存档里有这些 Mod 的东西："),
    mods.map((m) => el("p", {}, isEn() ? `${m.name} (${m.things.join(", ")})` : `${m.name}（${m.things.join("、")}）`, el("br"), el("small", {}, what[m.presence]))));
}

/** A round button with a menu. `entries` makes its buttons when it opens. */
function moreButton(entries, look = "") {
  const opener = el("button.round" + look, { type: "button", title: "更多", "aria-label": "更多", onclick: () => {
    const menu = el("div.popup", { popover: "auto", onclick: () => menu.hidePopover() }, entries());
    menu.addEventListener("toggle", (e) => { if (e.newState === "closed") setTimeout(() => menu.remove(), 200); });
    opener.after(menu);
    menu.showPopover();
    const at = opener.getBoundingClientRect(), isLow = at.bottom + menu.offsetHeight + 10 > innerHeight;
    menu.style.right = `${document.documentElement.clientWidth - at.right}px`;
    menu.style.top = `${Math.max(4, isLow ? at.top - menu.offsetHeight - 8 : at.bottom + 8)}px`;
  } }, drawing("more"));
  return opener;
}

/** Saves one setting at once. The box, or the list of `choices`, shows what was really stored. */
function configBox(name, choices) {
  const [box, value] = choices
    ? [el("select", { "aria-label": name }, Object.entries(choices).map(([key, text]) => el("option", { value: key }, text))), "value"]
    : [el("input", { type: "checkbox" }), "checked"];
  box[value] = status.config[name];
  box.onchange = async () => {
    box.disabled = true;
    try { toast((await call("config", { ...status.config, [name]: box[value] })).message); } catch (e) { toast(e.message, true); }
    await refresh();
    box[value] = status.config[name];
    box.disabled = false;
  };
  return box;
}

async function backupNow() {
  if (status?.safe_mode) throw new Error("安全模式使用临时副本，请返回正常模式管理存档。");
  const name = await ask("备份当前存档", el("p.lead", {}, "取个名字，方便以后找。"), "备份", { input: tr("手动备份", "Manual Backup") });
  return name ? call("backup", { name }) : null;
}

const safeNote = "安全模式 · 本次暂停 Mod 和 HWMI。正在使用存档副本，本次进度不会写回原档。";

function modeButton(look) {
  const safe = status?.safe_mode;
  const label = safe ? "返回正常模式" : "进入安全模式";
  return button(look, label, async () => {
    if (locked()) throw new Error("请先退出游戏，再切换模式。");
    if (!window.ipc) {
      const hint = safe ? tr("退出后正常打开启动器。", "Exit and reopen the launcher normally.") : tr("退出后用 HorizonWalkerPS.exe --safe-mode 启动。", "Exit and launch with HorizonWalkerPS.exe --safe-mode.");
      await choose(label, el("p", {}, hint), []);
      return;
    }
    const note = safe
      ? "重启后使用原存档和原来的 Mod 启用顺序。本次排查进度会丢弃。"
      : "启动器将重启一次，暂停 Mod 和 HWMI。你可以使用当前存档的临时副本测试游戏，进度不会写回原档。下次正常打开时恢复原设置。";
    if (await ask(label, el("p", {}, note), "重启启动器")) window.ipc.postMessage("switch-mode");
  });
}

async function patchAction(operation) {
  const dir = status.config.game_dir;
  const starting = operation === "launch";
  while (true) {
    try {
      return await call(operation, {});
    } catch (error) {
      const choice = await choose(starting ? "没有启动游戏" : "未能移除补丁",
        el("p.patch-error", {}, error.message),
        [[starting ? "重试启动" : "重试移除", "go"], ["查看检查结果", "plain"]]);
      if (choice === 1) return go("help");
      if (choice !== 0) return;
      const now = await call("status");
      if (now.config.game_dir !== dir) throw new Error("游戏目录已变更，请核对位置后重新操作。");
      if (["starting", "running"].includes(now.game)) throw new Error("游戏正在启动或运行，请勿重复操作。");
    }
  }
}

const removePatch = (tag) => button(tag, "移除补丁，还原游戏", () => patchAction("uninstall-patch"), { disabled: locked() || !status.patch_installed });

const PROJECT_REPO_URL = "https://github.com/PSP-guy/HumanGodProject";
const PROJECT_RELEASES_URL = "https://github.com/PSP-guy/HumanGodProject/releases";
const PROJECT_QQ_GROUP = "214282545";

let updateInfo = null;
let updateChecking = false;
let updateDismissed = false;

const openProjectPage = (target = "repo") =>
  call("open-project-page", { target }).catch((e) => toast(e.message, true));

async function copyText(text, label) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`已复制 ${label}：${text}`);
  } catch {
    toast(`未能自动复制，请手动复制 ${label}：${text}`, true);
  }
}

function renderUpdatePill() {
  const bar = $("bar");
  if (!bar) return;
  const existing = $("update-pill");
  if (updateInfo?.state === "update_available") {
    const pill = existing ?? el("button", {
      id: "update-pill",
      type: "button",
      title: "点击查看 GitHub 新版本说明并下载",
      onclick: () => showUpdateDialog(),
    });
    pill.title = trUi("点击查看 GitHub 新版本说明并下载");
    pill.textContent = tr(`发现新版本 v${updateInfo.latest}`, `Update v${updateInfo.latest}`);
    if (!existing) bar.prepend(pill);
  } else {
    existing?.remove();
  }
}

function renderHomeUpdate() {
  const box = $("home-update");
  if (!box) return;
  if (updateInfo?.state !== "update_available" || updateDismissed) {
    box.hidden = true;
    box.replaceChildren();
    return;
  }
  box.hidden = false;
  box.replaceChildren(
    el("div", {},
      el("b", {}, tr(`发现新版本 v${updateInfo.latest}`, `New Version v${updateInfo.latest}`)),
      el("small", {}, tr(`当前 v${updateInfo.current}`, `Current v${updateInfo.current}`) + (updateInfo.published_at ? ` · ${updateInfo.published_at}` : ""))),
    el("div.buttons", {},
      el("button.go.small", { type: "button", onclick: () => openProjectPage("latest") }, "前往下载"),
      el("button.plain.small", { type: "button", onclick: () => showUpdateDialog() }, "更新说明"),
      el("button.link", {
        type: "button", title: "本次不再提醒", "aria-label": "关闭提醒",
        onclick: () => { updateDismissed = true; renderHomeUpdate(); },
      }, "×")));
}

async function showUpdateDialog(info = updateInfo) {
  if (!info || info.state !== "update_available") return;
  const url = info.url || PROJECT_RELEASES_URL;
  const body = [
    el("p", {}, tr(`当前版本：v${info.current} → GitHub 最新版本：`, `Current: v${info.current} → Latest on GitHub: `), el("b", { style: "color:var(--accent)" }, `v${info.latest}`)),
    info.published_at && el("p.lead", { style: "margin:.2rem 0 .6rem" }, `发布日期：${info.published_at}`),
    info.notes && el("pre.update-notes", {}, info.notes),
    el("p.lead", { style: "margin:.7rem 0 0" }, "提示：升级时请保留旧文件夹，把新版解压到空目录后按说明迁移存档与 Mod，原进度不会丢失。"),
    el("div.buttons", { style: "margin-top:.6rem" },
      el("button.plain.small", { type: "button", onclick: () => copyText(url, tr("下载链接", "Release URL")) }, "复制发布页链接")),
  ].filter(Boolean);
  const chosen = await choose(info.title || tr(`发现新版本 v${info.latest}`, `Update Available v${info.latest}`), body, [["前往 GitHub 下载", "go"]]);
  if (chosen === 0) openProjectPage("latest");
}

async function checkUpdates(force = false, silent = false) {
  if (updateChecking) return updateInfo;
  updateChecking = true;
  if (force) updateDismissed = false;
  pages.launcher?.drawUpdate?.();
  try {
    updateInfo = await (force ? call("check-update", {}) : call("update"));
    if (!silent) {
      if (updateInfo.state === "update_available") toast(tr(`发现新版本 v${updateInfo.latest}，可在下方或顶部点开下载`, `Update v${updateInfo.latest} available—click the banner above or below to download.`));
      else if (updateInfo.state === "up_to_date") toast(tr(`当前已是最新版本（v${updateInfo.current}）`, `Already up to date (v${updateInfo.current}).`));
      else if (updateInfo.state === "offline") toast(updateInfo.message);
      else toast(updateInfo.message || "检查更新失败", true);
    }
    return updateInfo;
  } catch (e) {
    updateInfo = {
      state: "error",
      current: status?.version ?? "",
      latest: null,
      url: PROJECT_RELEASES_URL,
      message: e.message || "检查更新失败",
    };
    if (!silent) toast(updateInfo.message, true);
    return updateInfo;
  } finally {
    updateChecking = false;
    renderUpdatePill();
    renderHomeUpdate();
    pages.launcher?.drawUpdate?.();
  }
}

// ---- pages ----

const pages = {};

pages.home = {
  title: "主页", tab: "活动", scene: "Home",
  open(page) {
    const side = (name, title, work) => button("round", drawing(name), work, { title, "aria-label": title });
    const more = moreButton(() => status ? [
      button("entry", "选择游戏位置", chooseGame, { disabled: locked() }), modeButton("entry"), removePatch("entry"),
      button("entry", "导出错误日志", exportLog), button("entry", "启动器设置", () => go("launcher"))] : [], ".more-round");
    const guest = el("img.guest", { src: "/assets/live_event_banners/Hongpamang.png", alt: "", onerror: () => guest.remove() });
    const speech = el("div.guest-speech", { id: "home-disclaimer" },
      el("div.home-disclaimer-warn", {},
        el("span.disclaimer-badge", {}, "免费声明"),
        "本工具完全免费开源。如果你花钱买了这个工具，你被骗了，请立刻去退款！"),
      el("div.home-disclaimer-meta", {},
        el("span", {}, "GitHub: ",
          el("button.inline-link", {
            type: "button", title: PROJECT_REPO_URL,
            onclick: () => openProjectPage("repo"),
          }, "PSP-guy/HumanGodProject"),
          " ",
          el("button.mini-copy", { type: "button", onclick: () => copyText(PROJECT_REPO_URL, tr("GitHub 链接", "GitHub URL")) }, "复制")),
        el("span", {}, tr(`QQ 群：${PROJECT_QQ_GROUP} `, `QQ Group: ${PROJECT_QQ_GROUP} `),
          el("button.mini-copy", { type: "button", onclick: () => copyText(PROJECT_QQ_GROUP, tr("QQ 群号", "QQ Group ID")) }, "复制")),
        el("span", {}, tr("出 Bug 请点 ", "Bug? "),
          el("button.inline-link", { type: "button", onclick: () => exportLog().then((d) => toast(d?.message)).catch((e) => toast(e.message, true)) }, "导出错误日志"),
          tr(" 发给 ", " → "), el("b", {}, tr("阿爆", "Abao / GitHub Issues")))),
      el("div.home-update", { id: "home-update", hidden: true }));
    page.append(el("div.home", {},
      el("div.guest-stage", {}, speech, guest),
      el("div", { id: "home-text" }),
      el("aside", {}, !status?.safe_mode && side("save", "备份当前存档", backupNow), side("folder", "打开存档文件夹", () => call("open-saves", {})), side("help", "检查与修复", () => go("help"))),
      el("div.news", { id: "home-news" }),
      el("div.launch", {}, el("div", {}, el("div", { id: "home-button" }), more), el("div.pill", { id: "home-option" }))));
    renderHomeUpdate();
    this.shown = null;
    this.refresh();
  },
  refresh() {
    if (!status || !$("home-text")) return;
    const { game, problem, connected, save, events, config } = status;
    const texts = {
      missing: ["没有找到游戏", problem || "没在 Steam 里找到地平线行者，请选择游戏所在的文件夹。"],
      blocked: ["现在还不能开始", problem],
      damaged: ["程序文件不完整", problem],
      preparing: ["正在准备 Mod", tr(`${preparing()}。Mod 更新后的第一次会久一点，完成后就能开始。`, `${preparing()}. First run after updating Mods takes a little longer.`)],
      ready: [save?.registered ? `欢迎回来，${save.nickname}` : "欢迎来到地平线行者", status.safe_mode ? "本次暂停 Mod 和 HWMI，退出后丢弃测试进度。" : "一切正常，可以开始。"],
      starting: ["正在启动游戏", "补丁已装好，正在等 Steam 打开游戏。第一次可能要等一会儿。"],
      running: ["游戏运行中", connected ? "已连接。游戏过程中请不要关闭启动器。" : "正在等游戏连接。请不要关闭启动器。"],
    };
    const [title, text] = texts[game];
    const failed = game === "ready" && problem;
    const key = JSON.stringify([game, problem, status.progress, connected, save, events?.chosen, events?.running, events?.round, config]);
    if (this.shown === key) return;
    this.shown = key;
    $("home-text").replaceChildren(
      el("h1", {}, title),
      el("p.pill." + (failed || game === "blocked" || game === "damaged" ? "note" : game === "ready" ? "good" : "lead"), {}, failed ? "上次没有启动成功：" + problem : text),
      game === "running" && problem ? el("p.pill.bad-text", {}, problem) : "",
      el("div.save-info", {},
        el("div.save-actions", {}, status.safe_mode ? modeButton("line-button") : button("line-button", "更换存档", () => go("saves")), save?.has_mods && el("small.of-mods", {}, OF_MODS)),
        el("div.glass", {}, meters(save))),
    );
    const big = (label, work) => button("go.start", [drawing("play"), el("span", {}, label)], work ?? (() => null), { disabled: !work });
    const start = {
      missing: () => big("选择游戏位置", chooseGame),
      blocked: () => big("重新检查", refresh),
      damaged: () => big("查看解决办法", () => go("help")),
      preparing: () => big("正在准备 Mod"),
      ready: () => big(status.safe_mode ? "安全启动" : "开始游戏", () => patchAction("launch")),
      starting: () => big("启动中"),
      running: () => big("游戏运行中"),
    };
    $("home-button").replaceChildren(start[game]());
    $("home-option").replaceChildren(el("label", {}, configBox("auto_guest_login"), "自动登录"), button("link", "说明 ›", () => go("launcher")));
    this.drawNews();
  },
  /** The card with the picture of the open event and three short lists: events, official notices and questions. */
  drawNews() {
    const { events } = status;
    const line = (text, side, open) => el("button.news-line", { type: "button", title: text, onclick: typeof open === "string" ? () => go(open) : open }, el("span", {}, text), el("small", {}, side));
    const lists = {
      活动: () => {
        const event = events?.events.find((e) => e.id === events.running), latest = events?.events.find((e) => e.is_latest);
        const round = events?.round ? tr(` · 多巴胺${roundName(events.round)}`, ` · Dopamine ${roundName(events.round)}`) : "";
        return [
          event ? line(eventTitle(event) + round, events.is_permanent ? "永久开放" : tr(`到 ${shortDay(event.end_ms)}`, `Until ${shortDay(event.end_ms)}`), "events") : line(eventNow(events), "", "events"),
          latest && latest !== event && line(tr(`最新一期：${eventTitle(latest)}`, `Latest: ${eventTitle(latest)}`), tr(`到 ${shortDay(latest.end_ms)}`, `Until ${shortDay(latest.end_ms)}`), "events"),
        ];
      },
      公告: async () => {
        const notices = await readNews();
        return notices.length ? notices.slice(0, 3).map((n) => line(tr(`官方 · ${n.title}`, `Official · ${n.title}`), n.day, () => openNews(n.id)))
          : [line("现在读取不到，点这里打开 Steam 公告页", "", () => openNews())];
      },
      常见问题: () => FAQ.slice(0, 3).map(([question]) => line(question, "", "help")),
    };
    const box = el("div.news-lines");
    const keys = Object.keys(lists);
    const tabs = keys.map((name) => el("button", { type: "button", onclick: () => { this.tab = name; fade(() => box, draw, { hasCopy: false }); } }, name));
    const draw = async () => {
      const { tab } = this;
      tabs.forEach((t, i) => t.setAttribute("aria-pressed", keys[i] === tab));
      let lines = lists[tab]();
      if (lines instanceof Promise) {
        box.replaceChildren(line("正在读取…", ""));
        lines = await lines;
      }
      if (this.tab === tab) box.replaceChildren(...lines.filter(Boolean));
    };
    const picture = eventNow(events, true);
    $("home-news").replaceChildren(
      picture && el("button.news-picture", { type: "button", title: "更换活动", "aria-label": "更换活动", onclick: () => go("events") }, picture),
      el("div.tabs", {}, tabs), box);
    draw();
  },
};

/** The official notices on Steam: [{ id, title, day }]. Nothing without a connection, if there never was one. */
async function readNews() {
  try {
    const feed = new DOMParser().parseFromString((await call("news")) ?? "", "text/xml");
    return [...feed.querySelectorAll("item")].map((item) => {
      const text = (name) => item.querySelector(name)?.textContent.trim() ?? "";
      const time = new Date(text("pubDate")), isThisYear = time.getFullYear() === new Date().getFullYear();
      return {
        id: /\/view\/(\d+)$/.exec(text("link"))?.[1],
        // All titles begin with the name of the game.
        title: text("title").replace(/^《[^》]*》\s*[l|]?\s*/i, "") || "公告",
        day: isNaN(time) ? "" : isThisYear ? shortDay(time) : day(time.toISOString().slice(0, 10)),
      };
    }).filter((n) => n.id);
  } catch {
    return [];
  }
}

const openNews = (id) => call("open-news", { id }).catch((e) => toast(e.message, true));

const shortDay = (ms) => new Date(ms).toLocaleDateString(isEn() ? "en-US" : "zh-CN", { month: isEn() ? "short" : "long", day: "numeric" });
/** "2026-01-05" as 2026.1.5. */
const day = (date) => date.split("-").map(Number).join(".");

const channelTitle = (e) => isEn() ? `${e.channel[0]} (Season ${e.channel[1]})` : `${e.channel[0]}（第 ${e.channel[1]} 届）`;

/** Some events were held more than once under the same name, so the part and the month belong to it. */
const eventName = (e) => e.part ? `${e.name} · ${e.part}` : e.name;
const eventTitle = (e) => {
  const [year, month] = e.ran[0].split("-").map(Number);
  return e.is_activity
    ? (isEn() ? `${eventName(e)} (${year}-${String(month).padStart(2, "0")})` : `${eventName(e)}（${year} 年 ${month} 月）`)
    : channelTitle(e);
};

/** One of several challenges of an event, counted from 1. */
const roundName = (n) => isEn() ? `Round ${n}` : `第${"一二三四五六七八九"[n - 1] ?? n}期`;

/** What is open now, as a text or as its picture. */
function eventNow(events, isPicture = false) {
  const event = events?.events.find((e) => e.id === events.running);
  if (isPicture) return event ? icon("live_event_banners", event.is_activity ? event.banner : CHANNEL_BANNER) : "";
  if (!events) return tr("存档读取不了，看不到活动", "Cannot read save; events unavailable.");
  if (events.is_permanent) {
    return isEn()
      ? [event ? eventTitle(event) : "Event", events.round && `Dopamine ${roundName(events.round)}`, "Permanent"].filter(Boolean).join(", ")
      : [event ? eventTitle(event) : "活动", events.round && `多巴胺${roundName(events.round)}`, "永久开放"].filter(Boolean).join("，");
  }
  return event
    ? tr(`${eventTitle(event)}，按原版日期开放到 ${when(event.end_ms)}`, `${eventTitle(event)} (original schedule until ${when(event.end_ms)})`)
    : tr("按原版日期，现在没有活动", "No event active on the original calendar today.");
}

const CHANNEL_BANNER = "Event_Dopamine";

/** Turns a card around; `change` draws its other side while it cannot be seen. It never depends on the animation, which
 *  may stand still in a hidden window. */
function turn(card, change) {
  if (card.getAnimations().length) return;
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return change();
  const half = 180;
  const at = (angle, offset, easing) => ({ transform: `perspective(60rem) rotateY(${angle}deg)`, offset, easing });
  const motion = card.animate([at(0, 0, "ease-in"), at(90, .5), at(-90, .5, "ease-out"), at(0, 1)], half * 2);
  setTimeout(change, half);
  setTimeout(() => motion.cancel(), half * 2 + 100);
}

pages.events = {
  title: "活动", scene: "LiveEvent_Lalina_BG", kind: "全部",
  open(page) {
    page.append(el("div", { id: "event-lock" }), el("div", { id: "event-list" }));
    this.shown = null;
    this.refresh();
  },
  refresh() {
    if (!status || !$("event-list")) return;
    const { events } = status;
    const key = JSON.stringify([events, locked()]);
    if (this.shown === key) return;
    this.shown = key;
    $("event-lock").replaceChildren(lockNotice("更换活动"));
    if (!events) {
      $("event-list").replaceChildren(el("p.notice", {}, "现在的存档读取不了。请到“存档”页面换一份。"));
      return;
    }
    const { events: list } = events;
    this.channels ??= new Set(list.filter((e) => !e.is_activity).map((e) => e.id));
    const face = (e, isChannel) => {
      const progress = isChannel ? e.challenge_progress : e.story_progress;
      const [from, until] = e.ran;
      const which = isChannel ? tr(`第 ${e.channel[1]} 届`, `Season ${e.channel[1]}`) : e.part;
      const daysCount = until ? Math.round((Date.parse(until) - Date.parse(from)) / 864e5) : 0;
      const length = until && tr(`原版持续 ${daysCount} 天`, `${daysCount} days original run`);
      return [
        icon("live_event_banners", isChannel ? CHANNEL_BANNER : e.banner),
        e.id === events.running && el("span.tag", {}, "正在开放"),
        el("button.card-main", { type: "button", onclick: () => this.details(e, isChannel) },
          el("b", {}, isChannel ? e.channel[0] : e.name),
          el("small", {}, [which, length].filter(Boolean).join(" · ")), el("small", {}, until ? `${day(from)} – ${day(until)}` : tr(`${day(from)} 开始，结束日期不详`, `Started ${day(from)} (end date unknown)`)),
          progress[1] ? meter(isChannel ? "挑战进度" : "剧情进度", progress, `${percent(progress)}%`) : el("small.no-meter", {}, "当前版本里没有剧情关卡")),
      ].filter(Boolean);
    };
    const card = (e) => {
      const node = el("div.event" + (e.id === events.running ? ".now" : ""));
      const draw = () => node.replaceChildren(...face(e, this.channels.has(e.id)), ...(e.is_activity && e.channel ? [flip] : []));
      const flip = el("button.flip", { type: "button", title: "切换活动和多巴胺", "aria-label": `切换“${e.name}”的活动和多巴胺`, onclick: () => turn(node, () => {
        this.channels.has(e.id) ? this.channels.delete(e.id) : this.channels.add(e.id);
        draw();
      }) });
      flip.innerHTML = '<svg viewBox="0 0 20 20"><path d="M16.5 8.5A7 7 0 0 0 4.2 6M3.5 11.5A7 7 0 0 0 15.8 14M4 2.5V6h3.5M16 17.5V14h-3.5"/></svg>';
      draw();
      return node;
    };
    const kinds = { 全部: () => true, 活动: (e) => e.is_activity, 多巴胺: (e) => e.channel };
    const grid = el("div.events");
    const tabs = Object.keys(kinds).map((kind) => el("button", { type: "button", onclick: () => {
      this.kind = kind;
      this.channels = new Set(list.filter((e) => kind === "多巴胺" || !e.is_activity).map((e) => e.id));
      fade(() => grid, filter);
    } }, kind));
    const filter = () => {
      tabs.forEach((tab, i) => tab.setAttribute("aria-pressed", Object.keys(kinds)[i] === this.kind));
      grid.replaceChildren(...list.filter(kinds[this.kind]).map(card));
    };
    $("line").replaceChildren(el("div.tabs", {}, tabs));
    $("event-list").replaceChildren(grid);
    filter();
  },
  /** Everything about one event, and the buttons that open it or start it again. */
  async details(e, isChannel) {
    const { events } = status, isNow = e.id === events.running, isChosen = e.id === events.chosen;
    const pick = (round, restart = false) => () => call("choose-event", { event: e.id, round, restart });
    const rounds = e.can_choose_round ? Array.from({ length: e.challenges }, (_, i) => i + 1) : [];
    const openings = rounds.length
      ? rounds.filter((round) => !isChosen || round !== events.round).map((round) => [
        isEn() ? `${isChosen ? "Switch to " : "Activate "}${roundName(round)}` : `${isChosen ? "换到" : "打开"}${roundName(round)}`, "go", pick(round),
      ])
      : isNow ? [] : [["打开", "go", pick(1)]];
    const choices = locked() ? [] : [...openings, ...(e.is_known ? [["从头开始", "danger", async () => {
      const yes = await ask("从头开始这个活动？", el("p", {}, tr(
        `${eventTitle(e)}：关卡、挑战、签到、任务和商店的购买次数都会清零。已经拿到的东西不会收回，现在的存档会先自动备份。`,
        `${eventTitle(e)}: stage clears, challenges, attendance, missions, and shop limits will reset. Earned rewards stay; your save is backed up first.`
      )), "从头开始", { danger: true });
      return yes ? pick(isChosen && events.round || 1, true)() : null;
    }]] : [])];
    const bars = [["剧情关卡进度", e.story_progress], ["困难关卡进度", e.hard_progress], ["防卫战进度", e.defence_progress], ["多巴胺挑战进度", e.challenge_progress]];
    const body = [
      isNow && el("p", {}, el("span.tag", {}, tr("正在开放", "Active") + (events.round ? tr(` · 多巴胺${roundName(events.round)}`, ` · Dopamine ${roundName(events.round)}`) : ""))),
      !isChannel && e.story && el("p.story", {}, e.story),
      el("div.meters", {}, bars.filter(([, progress]) => progress[1] && (!isChannel || progress === e.challenge_progress)).map((bar) => meter(...bar))),
      locked() && el("p.notice", {}, "游戏正在运行，现在不能更换活动。请先退出游戏。"),
    ].filter(Boolean);
    const chosen = await choose(isChannel ? channelTitle(e) : eventName(e), body, choices);
    if (chosen < 0) return;
    try { toast((await choices[chosen][2]())?.message); } catch (error) { toast(error.message, true); }
    refresh();
  },
};

pages.mods = {
  title: "Mod",
  async open(page) {
    if (status?.safe_mode) {
      page.append(el("h1", {}, "Mod 已暂停"), el("p.lead", {}, "原来的文件和启用顺序已保留（含 HWMI 换装）。返回正常模式后可继续导入或调整。"), modeButton("go"));
      return;
    }
    const importing = button("go", "导入 Mod", () => this.import("pick-mod"), {
      title: "支持 .zip、.7z、.rar 压缩包（内容 Mod 或 HWMI 换装 Mod）",
    });
    const importingFolder = button("plain", "导入文件夹", () => this.import("pick-mod-folder"), {
      id: "mod-import-folder",
      title: "直接导入已经解压好的内容 Mod 或 HWMI 换装文件夹",
    });
    $("line").replaceChildren(el("div.buttons", {}, importing, importingFolder, button("plain", "打开 Mod 文件夹", () => call("open-mods", {}), { title: "打开内容 Mod 文件夹（Files\\Runtime\\mods）" }), button("plain", "重新读取", () => this.load())));
    page.append(el("div", { id: "mod-lock" }), el("div", { id: "mod-list" }));
    this.wait(Boolean(this.busy));
    await this.load();
  },
  async load() {
    [this.data, this.hwmi] = await Promise.all([call("mods"), call("hwmi")]);
    await getCatalog();
    if (pages[current] === this) markMenu();
    if ($("mod-list")) redrawn(() => $("mod-list"), () => this.draw());
    this.refresh();
  },
  refresh() {
    if (!status || !$("mod-lock")) return;
    if (this.locked !== locked() || !$("mod-lock").childElementCount) {
      this.locked = locked();
      $("mod-lock").replaceChildren(lockNotice("导入、开关和删除 Mod"));
      if (this.data) this.draw();
    }
  },
  /** Making the files of the mods takes a while, in which nothing can be pressed. */
  wait(isBusy) {
    const list = $("mod-list");
    if (!list) return; // another page is open by now
    list.inert = isBusy;
    showProgress(isBusy);
    if (isBusy) setTimeout(refresh, 300);
  },
  /** Lets the player choose an archive (.zip/.7z/.rar) or extracted folder (auto-detects native Mod, HWMI Mod or HWMI tool). */
  async import(picker = "pick-mod") {
    if (this.busy || this.asking) return null;
    if (locked()) throw new Error("游戏正在运行，请先退出游戏再导入 Mod");
    const { path } = await call(picker, {});
    if (!path) return null;
    this.busy = true;
    this.wait(true);
    try { return await this.change("import-mod", { path }); } finally { this.busy = false; this.wait(false); }
  },
  /** Opens a modal with the GameBanana HWMI costume Mod page link (HWMI runtime itself is built-in). */
  async openHwmiModsLink() {
    if (this.busy || this.asking) return;
    const url = "https://gamebanana.com/games/23295";
    const openLink = (e) => {
      e.preventDefault();
      call("open-hwmi-page", { target: "mods" }).catch((err) => toast(err.message, true));
    };
    const copyLink = async () => {
      try {
        await navigator.clipboard.writeText(url);
        toast("链接已复制");
      } catch {
        toast("未能自动复制，请直接选中网址复制", true);
      }
    };
    this.asking = true;
    try {
      await choose(
        "获取 HWMI 换装 Mod",
        [
          el("p", {}, "启动器已内置客制稳定版 HWMI 换装工具，无需额外下载原版工具包。直接下载角色换装 Mod 后点“导入 Mod”或“导入文件夹”即可："),
          el("div.hwmi-links", {},
            el("div.hwmi-link-item", {},
              el("div", {},
                el("b", {}, "GameBanana 角色换装 Mod 区"),
                el("small", {}, "支持 .zip / .7z / .rar 压缩包或已解压文件夹，不改动 Steam 游戏目录，也不影响存档。"),
                el("a.hwmi-link", { href: url, onclick: openLink }, url)),
              el("div.buttons", {},
                el("button.plain.small", { type: "button", onclick: openLink }, "打开网页"),
                el("button.plain.small", { type: "button", onclick: copyLink }, "复制")))),
        ],
        [],
      );
    } finally {
      this.asking = false;
    }
  },
  /** Confirms and permanently deletes a native mod folder from the library. */
  async remove(m) {
    if (this.busy || this.asking) return;
    if (locked()) return toast("游戏正在运行，请先退出游戏再删除 Mod", true);
    this.asking = true;
    let yes = false;
    try {
      let inSave = null;
      if (status?.save?.has_mods) {
        try {
          inSave = (await call("mods-in-save")).find((x) => x.id === m.id) ?? null;
        } catch { /* Proceed with confirmation even if the hint query fails. */ }
      }
      const body = [
        el("p", {}, `将彻底删除文件夹 mods\\${m.id}，删除后无法从启动器找回。`),
        m.is_on && el("p.lead", { style: "margin:.5rem 0 0" }, "该 Mod 当前已打开，删除时会先停用。"),
        inSave && el("div.notice", { style: "margin:.8rem 0 0" },
          el("b", {}, `当前存档里有这个 Mod 的东西（${inSave.things.join("、")}）`),
          el("p", {}, el("small", {}, "它们会先安全收起来，不会丢失进度；以后重新导入同一个 Mod 并打开就会恢复原样。"))),
        !inSave && el("p.lead", { style: "margin:.5rem 0 0" }, "如果存档里有这个 Mod 的角色或物品，它们会先安全收起来，以后重新导入同一个 Mod 并打开就会恢复。"),
      ].filter(Boolean);
      yes = await ask(`删除 Mod「${m.name}」？`, body, "删除", { danger: true });
    } finally {
      this.asking = false;
    }
    if (!yes || this.busy) return;
    if (locked()) return toast("游戏正在运行，请先退出游戏再删除 Mod", true);
    this.busy = true;
    this.wait(true);
    try {
      const done = await this.change("delete-mod", { id: m.id });
      toast(done?.message);
    } catch (e) {
      toast(e.message, true);
    } finally {
      this.busy = false;
      this.wait(false);
      refresh();
    }
  },
  /** Confirms and permanently deletes an HWMI appearance mod folder. */
  async removeHwmi(m) {
    if (this.busy || this.asking) return;
    if (locked()) return toast("游戏正在运行，请先退出游戏再删除换装 Mod", true);
    this.asking = true;
    let yes = false;
    try {
      yes = await ask(`删除 HWMI 换装 Mod「${m.name}」？`, [
        el("p", {}, `将彻底删除文件夹 hwmi_mods\\${m.id}，删除后无法从启动器找回。`),
        el("p.lead", { style: "margin:.5rem 0 0" }, "这是外观换装 Mod，删除不会影响你的存档。"),
      ], "删除", { danger: true });
    } finally {
      this.asking = false;
    }
    if (!yes || this.busy) return;
    if (locked()) return toast("游戏正在运行，请先退出游戏再删除换装 Mod", true);
    this.busy = true;
    this.wait(true);
    try {
      const done = await call("delete-hwmi-mod", { id: m.id });
      toast(done?.message);
      await this.load();
    } catch (e) {
      toast(e.message, true);
    } finally {
      this.busy = false;
      this.wait(false);
      refresh();
    }
  },
  /** Turns on exactly these native mods, in this order. */
  enable(ids) { return this.change("mods", { enabled: ids }); },
  /** Turns on exactly these HWMI mods, in this order. */
  async enableHwmi(ids) {
    try {
      return await call("hwmi", { enabled: ids });
    } finally {
      await this.load();
    }
  },
  async change(path, body) {
    try {
      return await call(path, body);
    } finally {
      // Names, pictures and what there is to give come from the mods too.
      catalog = null;
      await getCatalog();
      await this.load();
    }
  },
  draw() {
    const { mods, problem } = this.data, on = mods.filter((m) => m.is_on).map((m) => m.id);
    const hwmi = this.hwmi ?? { installed: false, builtin: false, version: null, enabled: true, require_admin: false, mods: [], problem: null };
    const hwmiOn = hwmi.mods.filter((m) => m.is_on).map((m) => m.id);
    const act = (work) => async () => {
      if (this.busy) return;
      this.busy = true;
      this.wait(true);
      try { await work(); } catch (e) { toast(e.message, true); } finally { this.busy = false; this.wait(false); }
    };
    const move = (m, by) => {
      const from = on.indexOf(m.id), to = from + by, list = [...on];
      [list[from], list[to]] = [list[to], list[from]];
      return el("button.round", { type: "button", title: by < 0 ? "往前移" : "往后移，重复的内容以后面的为准", "aria-label": `${by < 0 ? "往前移" : "往后移"}：${m.name}`,
        disabled: locked() || to < 0 || to >= on.length, onclick: act(() => this.enable(list)) }, by < 0 ? "↑" : "↓");
    };
    const moveHwmi = (m, by) => {
      const from = hwmiOn.indexOf(m.id), to = from + by, list = [...hwmiOn];
      [list[from], list[to]] = [list[to], list[from]];
      return el("button.round", { type: "button", title: by < 0 ? "往前移" : "往后移", "aria-label": `${by < 0 ? "往前移" : "往后移"}：${m.name}`,
        disabled: locked() || to < 0 || to >= hwmiOn.length, onclick: act(() => this.enableHwmi(list)) }, by < 0 ? "↑" : "↓");
    };
    const card = (m) => {
      const cover = m.has_cover ? el("img", { alt: "", src: `/api/launcher/mod-cover?id=${encodeURIComponent(m.id)}` }) : drawing("mods");
      const by = [m.version && tr(`版本 ${m.version}`, `v${m.version}`), m.author && tr(`作者 ${m.author}`, `by ${m.author}`)].filter(Boolean).join(" · ");
      const toggle = el("input", { id: "mod-" + m.id, type: "checkbox", role: "switch", checked: m.is_on, disabled: locked() || (!m.is_on && Boolean(m.problem)), "aria-label": `使用 ${m.name}`,
        onchange: act(() => this.enable(m.is_on ? on.filter((id) => id !== m.id) : [...on, m.id])) });
      const remove = el("button.danger.small", { id: "mod-delete-" + m.id, type: "button", title: `删除 ${m.name}`, "aria-label": `删除 ${m.name}`,
        disabled: locked(), onclick: () => this.remove(m) }, "删除");
      return el("div.mod" + (m.is_on && !m.problem ? ".now" : ""), {}, el("div.cover", {}, cover),
        el("div", {}, el("b", {}, m.name), by && el("small", {}, by), m.description && el("p", {}, m.description),
          m.content.length > 0 && el("div.facts", {}, m.content.map((text) => el("small", {}, text))),
          m.problem && el("p.bad-text", {}, `不能用：${m.problem}`), m.notes.map((note) => el("p.note", {}, note))),
        el("div.buttons", {}, m.is_on && on.length > 1 && [move(m, -1), move(m, 1)], el("label.switch", {}, toggle), remove));
    };
    const hwmiCard = (m) => {
      const cover = m.has_cover ? el("img", { alt: "", src: `/api/launcher/hwmi-cover?id=${encodeURIComponent(m.id)}` }) : drawing("mods");
      const active = m.is_on && !m.problem && hwmi.installed && hwmi.enabled;
      const toggle = el("input", { id: "hwmi-mod-" + m.id, type: "checkbox", role: "switch", checked: m.is_on, disabled: locked() || (!m.is_on && Boolean(m.problem)), "aria-label": `使用 HWMI 换装 ${m.name}`,
        onchange: act(() => this.enableHwmi(m.is_on ? hwmiOn.filter((id) => id !== m.id) : [...hwmiOn, m.id])) });
      const remove = el("button.danger.small", { id: "hwmi-delete-" + m.id, type: "button", title: `删除 ${m.name}`, "aria-label": `删除 ${m.name}`,
        disabled: locked(), onclick: () => this.removeHwmi(m) }, "删除");
      return el("div.mod" + (active ? ".now" : ""), {}, el("div.cover", {}, cover),
        el("div", {},
          el("div.mod-title", {}, el("b", {}, m.name), el("span.tag.hwmi-tag", {}, "HWMI 换装")),
          m.ini_count > 0 && el("small", {}, `含 ${m.ini_count} 个换装配置 · 不影响存档`),
          m.problem && el("p.bad-text", {}, `不能用：${m.problem}`)),
        el("div.buttons", {}, m.is_on && hwmiOn.length > 1 && [moveHwmi(m, -1), moveHwmi(m, 1)], el("label.switch", {}, toggle), remove));
    };
    const hwmiMasterToggle = el("input", {
      id: "hwmi-master-toggle", type: "checkbox", role: "switch", checked: hwmi.enabled, disabled: locked(),
      "aria-label": "启用 HWMI 换装工具",
      onchange: act(async () => {
        await call("config", { ...status.config, hwmi_enabled: !hwmi.enabled });
        await refresh();
        await this.load();
      }),
    });
    const hwmiStatusText = hwmi.installed
      ? (hwmi.enabled
        ? "已内置客制稳定版，不改动游戏文件夹，也不影响存档。游戏里按 F6 可临时开关，F10 重新加载，F12 查看快捷键。"
        : "已暂停。打开右侧总开关后，下次开始游戏会自动加载已开启的换装 Mod。")
      : "内置 HWMI 组件不完整，请从完整发布包重新解压后再试。";
    const hwmiTitle = hwmi.installed
      ? (hwmi.builtin ? "HWMI 换装工具（已内置）" : "HWMI 换装工具已就绪")
      : "HWMI 换装工具（未就绪）";
    const hwmiBox = el("div.box.hwmi-box", {},
      el("div.hwmi-head", {},
        el("div", {},
          el("div.mod-title", {},
            el("b", {}, hwmiTitle),
            hwmi.version && el("span.tag.hwmi-tag", {}, `v${hwmi.version}`)),
          el("small", {}, hwmiStatusText),
          hwmi.problem && el("p.bad-text", { style: "margin-top:.35rem" }, `异常：${hwmi.problem}`)),
        el("div.buttons", {},
          hwmi.installed && el("label.switch", { title: "开启或暂停全部 HWMI 换装" }, hwmiMasterToggle),
          el("button.plain.small", { id: "hwmi-mods-link", type: "button", onclick: () => this.openHwmiModsLink() }, "获取换装 Mod"),
          (hwmi.installed || hwmi.mods.length > 0) && button("plain.small", "打开换装文件夹", () => call("open-hwmi-mods", {}), { title: "打开 HWMI 换装文件夹（Files\\Runtime\\hwmi_mods）" }))));

    $("mod-list").replaceChildren(...[
      el("h3.divider.mod-section", {}, "游戏内容 Mod（新角色、剧情、道具）"),
      problem && el("p.notice.bad", {}, `所有内容 Mod 都没有生效：${problem}`),
      ...mods.map(card),
      !mods.length && el("p.notice", {}, "还没有内容 Mod。点上面的“导入 Mod”（支持 .zip / .7z / .rar），或点“导入文件夹”选择已解压的目录就行。"),
      el("h3.divider", {}, "HWMI 换装 Mod（角色外观、服装）"),
      hwmiBox,
      ...hwmi.mods.map(hwmiCard),
      hwmi.installed && !hwmi.mods.length && el("p.notice", {}, "还没有 HWMI 换装 Mod。点上面的“导入 Mod”（支持 .zip / .7z / .rar），或点“导入文件夹”即可一键导入。"),
    ].filter(Boolean));
  },
};

async function chooseGame() {
  const { path } = await call("pick-game", {});
  return path ? call("config", { ...status.config, game_dir: path }) : null;
}

pages.saves = {
  title: "存档", scene: "Texture_LiveEvent_Yeonwoo_BG",
  open(page) {
    if (status?.safe_mode) {
      page.append(el("h1", {}, "临时存档副本"), el("p.lead", {}, "原存档和备份没有改动。请返回正常模式管理存档。"), modeButton("go"));
      return;
    }
    page.append(el("div", { id: "save-lock" }), el("div", { id: "save-list" }, el("p.lead", {}, "正在读取…")));
    this.text = "";
    this.picking = false;
    this.picked = new Set();
    // Which of the two parts is open, for the whole list and for what a search found.
    this.side = { all: null, found: null };
    this.search = el("input.grow", { type: "search", placeholder: "搜索存档名", "aria-label": "搜索存档名", oninput: () => { this.text = this.search.value; this.draw(true); } });
    $("line").append(el("div.bar", {}, this.search,
      button("plain.small", "导入存档", async () => { const done = await call("import", {}); await this.load(); return done; }),
      button("plain.small", "打开文件夹", () => call("open-saves", {}))));
    this.load();
  },
  async load() {
    let lists;
    try { lists = await call("saves"); } catch (e) { toast(e.message, true); return; }
    if (current !== "saves") return;
    const valid = new Set(lists.backups.map((b) => b.file));
    for (const file of [...this.picked]) if (!valid.has(file)) this.picked.delete(file);
    if (!lists.backups.length) this.picking = false;
    this.wasLocked = locked();
    this.shown = JSON.stringify(status?.save);
    const then = (work) => async () => { const done = await work(); await this.load(); return done; };
    const act = (path, body) => then(() => call(path, body));
    const card = (look, title, text, info, ...buttons) => el("div.save" + look, {},
      el("div.name", {}, el("b", { title }, title)), el("small", {}, text), el("small", {}, info ? (info.registered ? info.nickname : tr("还没取名", "Unnamed")) : " ", info?.has_mods && ` · ${trUi(OF_MODS)}`), meters(info), buttons.length > 0 && el("div.buttons", {}, buttons));
    const backup = (save) => {
      const text = `${when(save.time_ms)}${save.name ? " · " + kindOf(save.file) : ""}`;
      if (this.picking) {
        const isPicked = this.picked.has(save.file);
        const toggle = () => { isPicked ? this.picked.delete(save.file) : this.picked.add(save.file); this.draw(); };
        const box = el("input", { type: "checkbox", checked: isPicked, "aria-label": `选择 ${titleOf(save)}`, onchange: toggle });
        const node = el("div.save.picking" + (isPicked ? ".picked" : ""), { onclick: (e) => { if (e.target !== box) toggle(); } },
          el("div.name", {}, el("b", { title: titleOf(save) }, titleOf(save)), box),
          el("small", {}, text),
          el("small", {}, save.info ? (save.info.registered ? save.info.nickname : tr("还没取名", "Unnamed")) : " ", save.info?.has_mods && ` · ${trUi(OF_MODS)}`),
          meters(save.info));
        return node;
      }
      return card("", titleOf(save), text, save.info,
        button("go.small", "换成这份", async () => {
          const yes = await ask("换成这份存档？", el("div", {}, el("p", {}, tr(`${titleOf(save)}（${when(save.time_ms)}）。现在的进度会先自动备份。`, `${titleOf(save)} (${when(save.time_ms)}). Your current save will be backed up automatically first.`)), await modsOf(save)), "换成这份");
          return yes ? then(() => call("restore", { file: save.file }))() : null;
        }, { disabled: locked() || !save.info }),
        moreButton(() => [
          button("entry", "改名", async () => {
            const name = await ask("给存档取个名字", null, "保存", { input: save.name || kindOf(save.file) });
            return name ? then(() => call("rename", { file: save.file, name }))() : null;
          }),
          button("entry", "导出", () => call("export", { file: save.file })),
          button("entry", "删除（移到回收站）", act("throw-away", { file: save.file }))]));
    };
    const bin = (save) => card("", titleOf(save), when(save.time_ms), save.info,
      button("plain.small", "找回", act("take-back", { file: save.file })),
      button("danger.small", "彻底删除", async () => {
        const yes = await ask("彻底删除这份存档？", el("p", {}, tr(`${titleOf(save)}（${when(save.time_ms)}）。删除后无法找回。`, `${titleOf(save)} (${when(save.time_ms)}). This cannot be undone.`)), "彻底删除", { danger: true });
        return yes ? then(() => call("delete", { file: save.file }))() : null;
      }));
    const now = () => card(".now", "当前存档", "正在使用", status?.save,
      button("go.small", "立即备份", async () => {
        const done = await backupNow();
        if (done) { this.side.all = "backups"; await this.load(); }
        return done;
      }),
      moreButton(() => [
        button("entry", "导出", () => call("export", {})),
        button("entry", "重新开始", async () => {
          const yes = await ask("从头开始新游戏？", el("p", {}, "当前进度会先自动备份，以后可以换回来。"), "重新开始", { danger: true });
          return yes ? then(() => call("new-game", {}))() : null;
        }, { disabled: locked() })]));
    $("save-lock").replaceChildren(lockNotice("更换存档"));
    this.draw = (isNewSearch) => {
      const hit = query(this.text), view = this.text.trim() ? "found" : "all", { side } = this;
      const found = (list) => list.filter((save) => hit(`${titleOf(save)} ${kindOf(save.file)} ${when(save.time_ms)}`.toLowerCase()));
      const backups = found(lists.backups), trash = found(lists.trash);
      if (isNewSearch) side.found = backups.length ? "backups" : trash.length ? "trash" : null;
      // The browser closes one part when the other opens.
      const part = (name, title, content, hidden) => el("details", {
        name: "saves", open: side[view] === name, hidden,
        ontoggle: (e) => { if (e.target.open) side[view] = name; else if (side[view] === name) side[view] = null; },
      }, el("summary.divider", {}, title), content);
      const none = "还没有备份。有了进度以后，每次打开启动器都会自动备份一份。";
      const visiblePicked = backups.filter((b) => this.picked.has(b.file));
      const allPicked = backups.length > 0 && visiblePicked.length === backups.length;
      const backupTools = backups.length > 0 && el("div.bar", {}, this.picking
        ? [
          el("span.lead.grow", {}, `已选 ${visiblePicked.length} / ${backups.length} 份`),
          el("button.plain.small", { id: "saves-select-all", type: "button", onclick: () => {
            for (const b of backups) allPicked ? this.picked.delete(b.file) : this.picked.add(b.file);
            this.draw();
          } }, allPicked ? "取消全选" : "全选"),
          button("danger.small", `移到回收站（${visiblePicked.length}）`, async () => {
            const files = visiblePicked.map((b) => b.file);
            const yes = await ask(`将这 ${files.length} 份备份移到回收站？`, el("p", {}, "移到回收站后，还可以随时找回。"), "移到回收站", { danger: true });
            if (!yes) return null;
            const done = await call("throw-away-many", { files });
            this.picking = false;
            this.picked.clear();
            await this.load();
            return done;
          }, { id: "saves-batch-confirm", disabled: !visiblePicked.length }),
          el("button.plain.small", { id: "saves-batch-cancel", type: "button", onclick: () => { this.picking = false; this.picked.clear(); this.draw(); } }, "取消"),
        ]
        : [
          el("span.lead.grow", {}, `共 ${backups.length} 份备份`),
          el("button.plain.small", { id: "saves-batch-toggle", type: "button", onclick: () => { this.picking = true; this.picked.clear(); this.draw(); } }, "批量删除"),
        ]);
      const trashTools = trash.length > 0 && el("div.bar", {},
        el("span.lead.grow", {}, trash.length === lists.trash.length ? `回收站共 ${lists.trash.length} 份存档` : `匹配 ${trash.length} 份（回收站共 ${lists.trash.length} 份）`),
        button("danger.small", "清空回收站", async () => {
          const yes = await ask("清空回收站？", el("p", {}, `将彻底删除回收站里的全部 ${lists.trash.length} 份存档，删除后无法找回。`), "清空回收站", { danger: true });
          return yes ? then(() => call("empty-trash", {}))() : null;
        }, { id: "saves-empty-trash" }));
      $("save-list").replaceChildren(...view === "all" ? [el("div.saves", {}, now())] : backups.length || trash.length ? [] : [el("p.lead", {}, "没有找到这个名字的存档")],
        part("backups", backups.length ? `备份（${backups.length}）` : "备份", backups.length ? el("div", {}, backupTools, el("div.saves", {}, backups.map(backup))) : el("p.lead", {}, none), view === "found" && !backups.length),
        part("trash", trash.length ? `回收站（${trash.length}）` : "回收站", el("div", {}, trashTools, el("div.saves", {}, trash.map(bin))), !trash.length));
    };
    this.draw();
  },
  draw() {},
  refresh() {
    if (this.wasLocked === undefined) return;
    if (this.wasLocked !== locked()) this.load();
    else if (this.shown !== JSON.stringify(status?.save)) { this.shown = JSON.stringify(status?.save); this.draw(); }
  },
};

/** One click each: grouped commands with scope tags, card summaries and full pre-apply notices. */
const QUICK_GROUPS = [
  {
    id: "progress", code: "01", name: "账号与进度",
    edits: [
      {
        key: "skip_tutorial", icon: "skip", scope: "一次性",
        title: "跳过新手教程", short: "完成前 5 关并加入教程角色",
        text: "将前 5 关标记为通关，教程阶段赠送的角色直接加入队伍。",
        warning: "新手教程将直接视为完成，当前存档无法再从头体验教程。",
      },
      {
        key: "clear_stages", icon: "event", scope: "全进度",
        title: "通关全部关卡", short: "主线、支线与地下城三星通关，发放首通奖励",
        text: "将全部主线、支线关卡及地下城标记为三星通关，按规则发放首次通关奖励并加入剧情角色。",
        warning: "常驻剧情将直接视为完成，无法再从头推进；活动关卡进度不受影响。",
      },
      {
        key: "max_faith", icon: "levels", scope: "全进度",
        title: "提升信仰等级至满级", short: "信仰等级升至 60 级，解锁全部等级功能",
        text: "将账号信仰等级直接提升至 60 级，所有依赖信仰等级的功能随之开放。",
        warning: "升级途中的里程碑奖励仍可在游戏内手动领取。",
      },
    ],
  },
  {
    id: "vanguards", code: "02", name: "角色招募与养成",
    edits: [
      {
        key: "all_guards", icon: "heroes", scope: "全图鉴",
        title: "解锁全部可招募角色", short: "招募全部已实装护卫角色（不含佣兵）",
        text: "将当前版本可招募的全部护卫角色加入队伍，已有角色数据不变，佣兵不包含在内。",
        warning: "后续抽卡将只会获得重复角色。",
      },
      {
        key: "all_female_guards", icon: "female", scope: "筛选范围",
        title: "解锁全部女性角色", short: "招募女性护卫（不含古拉姆、卡尼斯克、古尔斯尼）",
        text: "将当前版本可招募的护卫角色加入队伍，仅排除古拉姆、卡尼斯克、古尔斯尼三位角色；已有角色不变，佣兵不包含在内。",
        warning: "除上述排除名单外的常驻护卫均会直接加入队伍。",
      },
      {
        key: "max_owned_skills", icon: "book", scope: "仅已拥有",
        title: "提升已拥有角色技能至满级", short: "将已拥有角色的已习得技能全部升至满级",
        text: "将当前已拥有角色所有已学会的技能提升至满级，同时为人神习得并拉满全部技能书技能。不改动角色等级、品级、转职、好感及神王之路。",
        warning: "之后不再需要消耗技能升级材料；未转职角色的进阶技能需转职后才能升级。",
      },
      {
        key: "unlock_demigods", icon: "crown", scope: "仅已拥有",
        title: "解锁已拥有角色半神化", short: "默认赋予「西风的神威」Lv.5，低于 EX 自动升品",
        text: "为当前已拥有且支持半神化、尚未觉醒的角色解锁半神化，默认赋予「西风的神威」Lv.5；品级低于 EX 的角色会先同步提升至 EX。已觉醒过其他神威的角色保持原选择不变。",
        warning: "部分初始品级低于 EX 的可半神化角色会被同步提升至 EX；之后可在“角色”页面更换神威。",
      },
      {
        key: "all_skins", icon: "shirt", scope: "仅已拥有",
        title: "解锁已拥有角色全部服装", short: "解锁已拥有角色的全部常规服装，不改当前穿戴",
        text: "解锁当前已拥有角色的全部常规服装，不影响角色正在穿戴的外观，也不影响 Mod 服装。",
        warning: "已拥有角色的所有常驻服装将直接变为已解锁状态。",
      },
      {
        key: "max_friendship", icon: "heart", scope: "仅已拥有",
        title: "提升已拥有角色好感度至满级", short: "好感度升满，轻语聊与轻语Plus 一并标记为已完成",
        text: "将当前已拥有且能提升好感的角色升至好感满级；相关的轻语聊、轻语Plus 帖子和好感剧情同时标记为已完成，首次奖励照发。无法提升好感的角色（如人神、闵恩率）不受影响，已看过的聊天和选过的回答保持原样。",
        warning: "好感剧情将直接视为完成，无法再从头逐段体验。",
      },
    ],
  },
  {
    id: "gear", code: "03", name: "装备、外观与容量",
    edits: [
      {
        key: "all_weapons", icon: "sword", scope: "全图鉴",
        title: "发放全部武器", short: "每种未满破武器发放一把满级满破版本",
        text: "为每种尚未拥有满破（+5）版本的武器各发放一把满级满破武器，不可突破的武器发放满级版本。",
        warning: "背包中会一次性新增一百余把武器。",
      },
      {
        key: "all_lobbies", icon: "home", scope: "全图鉴",
        title: "解锁全部圣所", short: "解锁全部 19 个圣所场景",
        text: "解锁游戏内全部 19 个圣所背景，不影响饰品数量。",
        warning: "之后无需再通过商店或活动收集圣所背景。",
      },
      {
        key: "add_accessories", icon: "gem", scope: "可重复", capCheck: true,
        title: "发放全部饰品（各 +3）", short: "全部 75 种饰品各叠加 3 件（单种上限 999）",
        shortCap: "全部 75 种饰品均已达 999 上限",
        text: "为全部 75 种饰品各增加 3 件，可重复执行叠加；单种数量达到 999 上限后自动停止，全部达到上限时按钮将变灰。",
        warning: "单种饰品达到 999 后不会继续增加，操作不会扣减已有饰品。",
      },
      {
        key: "max_space", icon: "folder", scope: "全进度",
        title: "扩充背包与名额至上限", short: "装备背包与护卫名额扩充至最大容量",
        text: "将装备背包容量与护卫名额一次性扩充至游戏允许的最大上限。",
        warning: "容量扩充后无法缩回。",
      },
    ],
  },
  {
    id: "currency", code: "04", name: "货币管理",
    edits: [
      {
        key: "max_money", icon: "plus", scope: "全进度",
        title: "填充全部货币至上限", short: "光辉币、星辉结晶设为上限，魂泉水位充满",
        text: "将光辉币与星辉结晶补至 999,999,999，并将魂泉水位充满至上限（已高于上限的部分不会减少）。",
        warning: "之后在常规玩法中不再需要刷取基础货币。",
      },
      {
        key: "clear_money", icon: "minus", scope: "危险操作", danger: true,
        title: "清零全部货币", short: "光辉币与星辉结晶归零（不含道具与活动代币）",
        text: "将光辉币与星辉结晶（含付费与免费结晶）全部归零，背包道具与活动代币不受影响。",
        warning: "清零后需要重新赚取，或通过“邮件”与“填充全部货币至上限”重新获取。",
      },
    ],
  },
  {
    id: "reset", code: "05", name: "副本与周期重置",
    edits: [
      {
        key: "reset_wish", icon: "star", scope: "可重复",
        title: "重置今日愿望次数", short: "恢复愿望入场券与今日愿望关卡状态",
        text: "将今日愿望入场券恢复至每日上限，并重置今日愿望关卡的完成标记，可重新挑战。",
        warning: "已经领取过的通关奖励不会收回。",
      },
      {
        key: "reset_boss", icon: "shield", scope: "可重复",
        title: "重置今日讨伐次数", short: "恢复讨伐入场券与今日购买上限",
        text: "将今日讨伐入场券恢复至每日上限，并清零今日额外购买计数；已多买的入场券与今日已解锁的扫荡资格保留。",
        warning: "已经获得的讨伐奖励不会收回。",
      },
      {
        key: "reset_crack", icon: "restart", scope: "可重复",
        title: "重置裂缝进度", short: "重置本周普通裂缝奖励与深层裂缝进度",
        text: "重置普通裂缝的本周奖励领取记录（保留历史最高层数），并清空本周深层裂缝的层数与奖励进度。",
        warning: "重置后本周可重新挑战并再次领取层数及限时奖励。",
      },
    ],
  },
];

pages.quick = {
  title: "一键修改", scene: "Texture_LiveEvent_1stAn_BG",
  open(page) {
    this.activeGroup = "all";
    this.query = "";
    this.accessoriesMaxed = false;
    this.capSeq = 0;
    this.lastSaveKey = null;
    this.entries = [];

    const totalCount = QUICK_GROUPS.reduce((sum, g) => sum + g.edits.length, 0);
    const run = (edit) => async () => {
      const change = { file: null, edit: { quick: [edit.key] } };
      const lines = await call("preview", change);
      if (!lines.length) {
        if (edit.capCheck) {
          this.accessoriesMaxed = true;
          this.syncButtons();
        }
        return { message: tr(`不需要“${edit.title}”：存档已经是这样了`, `No changes needed for "${trUi(edit.title)}": save is already in this state.`) };
      }
      const body = [
        el("p", {}, edit.text),
        el("p.notice", {}, edit.warning, tr(" 想反悔时，到“存档”页面换回“修改之前”那份备份。", " To undo later, restore the \"Before Edit\" backup on the Saves page.")),
        el("small.lead", {}, "将要修改"),
        el("ul.changes", {}, lines.map((line) => el("li", {}, line))),
      ];
      const ok = await ask(edit.title, body, "备份并修改", { danger: edit.danger });
      if (!ok) return null;
      const done = await call("edit", change);
      if (edit.capCheck) await this.checkCap();
      return done;
    };

    const makeCard = (edit) => {
      const badge = el(edit.danger ? "span.quick-badge.danger-badge" : "span.quick-badge", {}, edit.scope);
      const subtitle = el("small", {}, edit.short);
      const cls = edit.danger ? "quick danger-card" : "quick";
      const props = { "data-quick": edit.key };
      const node = button(cls, [drawing(edit.icon), el("div.quick-head", {}, el("b", {}, edit.title), badge), subtitle], run(edit), props);
      const entry = { edit, node, badge, subtitle, props };
      this.entries.push(entry);
      return node;
    };

    const navButtons = [
      { id: "all", label: "全部", count: totalCount },
      ...QUICK_GROUPS.map((g) => ({ id: g.id, label: g.name, count: g.edits.length })),
    ].map((tab) => {
      const btn = el("button", {
        type: "button",
        "data-group": tab.id,
        "aria-pressed": tab.id === this.activeGroup,
        onclick: () => {
          this.activeGroup = tab.id;
          this.applyFilter();
        },
      }, tab.label, el("span.quick-count", {}, String(tab.count)));
      return btn;
    });

    const filterInput = el("input.quick-search", {
      type: "search",
      placeholder: "筛选指令…",
      "aria-label": "筛选一键指令",
      oninput: () => {
        this.query = filterInput.value.trim().toLowerCase();
        this.applyFilter();
      },
    });

    const nav = el("div.quick-nav", {},
      el("div.tabs", { role: "group", "aria-label": "一键指令分类" }, navButtons),
      filterInput);

    const sections = QUICK_GROUPS.map((group) => {
      const cards = group.edits.map((edit) => {
        const card = makeCard(edit);
        const searchText = [group.name, trUi(group.name), edit.title, trUi(edit.title), edit.short, trUi(edit.short), edit.scope, trUi(edit.scope)].join(" ").toLowerCase();
        return { edit, card, searchText };
      });
      const grid = el("div.quicks", {}, cards.map((c) => c.card));
      const head = el("h2.quick-section-title", {},
        el("span.quick-code", {}, group.code),
        el("span", {}, group.name),
        el("small.quick-section-count", {}, `${group.edits.length}`));
      const section = el("section.quick-section", { "data-group": group.id }, head, grid);
      return { group, section, cards };
    });

    const emptyNotice = el("p.lead.quick-empty", { hidden: true }, "没有匹配的一键指令");

    this.applyFilter = () => {
      navButtons.forEach((btn) => btn.setAttribute("aria-pressed", String(btn.dataset.group === this.activeGroup)));
      let visibleCount = 0;
      for (const item of sections) {
        const inTab = this.query ? true : (this.activeGroup === "all" || this.activeGroup === item.group.id);
        let sectionVisible = 0;
        for (const c of item.cards) {
          const match = inTab && (!this.query || c.searchText.includes(this.query));
          c.card.hidden = !match;
          if (match) sectionVisible += 1;
        }
        item.section.hidden = sectionVisible === 0;
        visibleCount += sectionVisible;
      }
      emptyNotice.hidden = visibleCount > 0;
    };

    this.syncButtons = () => {
      const isLocked = Boolean(locked());
      for (const { edit, node, badge, subtitle, props } of this.entries) {
        const capped = Boolean(edit.capCheck && this.accessoriesMaxed);
        node.classList.toggle("capped", capped);
        props.disabled = isLocked || capped;
        node.disabled = isLocked || capped;
        if (edit.capCheck) {
          badge.textContent = trUi(capped ? "已达上限" : edit.scope);
          badge.classList.toggle("capped-badge", capped);
          subtitle.textContent = trUi(capped ? edit.shortCap : edit.short);
          node.title = capped ? trUi(edit.shortCap) : "";
        }
      }
    };

    this.checkCap = async () => {
      if (!status?.save) {
        this.accessoriesMaxed = false;
        this.syncButtons();
        return;
      }
      const seq = ++this.capSeq;
      try {
        const lines = await call("preview", { file: null, edit: { quick: ["add_accessories"] } });
        if (seq !== this.capSeq) return;
        this.accessoriesMaxed = !lines.length;
      } catch {
        if (seq !== this.capSeq) return;
        this.accessoriesMaxed = false;
      }
      this.syncButtons();
    };

    page.append(el("div", { id: "quick-lock" }), nav, ...sections.map((s) => s.section), emptyNotice);
    this.applyFilter();
    this.refresh();
  },
  refresh() {
    $("quick-lock")?.replaceChildren(lockNotice("修改当前存档"));
    this.syncButtons?.();
    const saveKey = JSON.stringify(status?.save ?? null);
    if (saveKey !== this.lastSaveKey) {
      this.lastSaveKey = saveKey;
      this.checkCap?.();
    }
  },
};

/** Controls that change the save. They rest while the game runs; looking around still works. */
const zone = (...nodes) => el("fieldset.edit", { disabled: Boolean(locked()) }, nodes);

const PAGE = 120;

/** Above everything that shows the leftovers of the developers. */
const unusedNote = () => el("div.bar.warning", {}, el("small.grow", {}, "这些物品没有正式实装，可能引发 bug，建议先备份存档。"), button("plain.small", "立即备份", backupNow));

/**
 * Search box, tabs and a grid that grows on demand. `sources` maps a tab to its rows [id, name, icon, ...]. `steps(tab)` gives
 * functions that name the finer groups of a row, one line of tabs for each; `note(tab)` is shown above the grid.
 * `words(row)` is what a search in a tab looks at.
 * A search stays in its tab, unless `isWide(tab)`: then it goes through everything, see `search`. The search box is not part of `node`.
 */
function browser(sources, card, { steps = () => [], note = () => null, words = (r) => r[1], isWide } = {}) {
  let tab = Object.keys(sources)[0], text = "", shown = PAGE, path = [];
  const finer = el("div"), above = el("div");
  const grid = el("div"), more = el("button.plain.more", { type: "button" }, "显示更多"), none = el("p.lead", {}, "没有找到");
  const body = el("div", {}, finer, above, grid, none, more), change = () => fade(() => body, draw);
  const open = (name) => {
    tab = name;
    path = [];
    shown = PAGE;
    // What was found everywhere is in no tab, so a tab ends the search.
    if (text && isWide?.(tab)) {
      text = "";
      box.clear();
    }
    change();
  };
  const tabs = Object.keys(sources).map((name) => el("button", { type: "button", onclick: () => open(name) }, name));
  const seek = (value) => { text = value.trim().toLowerCase(); shown = PAGE; draw(); };
  const field = isWide ? null : el("input.grow", { type: "search", placeholder: "输入名字搜索", "aria-label": "搜索", oninput: () => seek(field.value) });
  const box = isWide ? searchBox(seek) : { node: field };
  more.onclick = () => { shown += PAGE; draw(); };
  /** One line of tabs for each step; the first group is open until another one is chosen. Returns the rows of the open groups. */
  function narrow(rows) {
    const lines = [];
    steps(tab).forEach((step, depth) => {
      const names = [...new Set(rows.map(step))];
      if (names.length < 2) return;
      const chosen = names.includes(path[depth]) ? path[depth] : names[0];
      path[depth] = chosen;
      lines.push(el("div.bar.tabs.finer", { role: "group", "aria-label": `第 ${depth + 2} 级分类` }, names.map((name) => el("button", {
        type: "button", "aria-pressed": name === chosen, onclick: () => { path = [...path.slice(0, depth), name]; shown = PAGE; change(); },
      }, name ?? "其他"))));
      rows = rows.filter((r) => step(r) === chosen);
    });
    finer.replaceChildren(...lines);
    return rows;
  }
  function draw() {
    const found = text && isWide?.(tab) ? search(text) : null;
    finer.replaceChildren();
    const sections = found?.sections
      ?? [["", text ? sources[tab]().filter((r) => words(r).toLowerCase().includes(text) || String(r[0]) === text) : narrow(sources[tab]())]];
    const count = sections.reduce((n, [, rows]) => n + rows.length, 0);
    let left = shown;
    grid.replaceChildren(...sections.flatMap(([title, rows]) => {
      const part = rows.slice(0, left);
      left -= part.length;
      return part.length ? [title && el("h3.group", {}, title), el("div.items", {}, part.map(card))].filter(Boolean) : [];
    }));
    more.hidden = count <= shown;
    none.hidden = count > 0;
    above.replaceChildren(...[note(tab), found?.guesses.length > 0 && el("p.guess", {}, "您要找的是不是：",
      found.guesses.map((n) => el("button.link", { type: "button", onclick: () => box.pick(n.name) }, n.name)))].filter(Boolean));
    tabs.forEach((t) => t.setAttribute("aria-pressed", !found && t.textContent === tab));
  }
  draw();
  return { search: box.node, node: el("div", {}, el("div.bar.tabs", {}, tabs), body), draw };
}

function amountInput(value, max, change, props = {}) {
  const input = el("input", { type: "number", min: 0, max, step: 1, value, ...props });
  input.oninput = () => {
    const n = input.value === "" ? null : Number(input.value);
    input.setCustomValidity(n === null || (Number.isInteger(n) && n >= Number(input.min) && n <= max) ? "" : tr(`请输入 ${input.min} 到 ${number.format(max)} 之间的整数`, `Enter a whole number between ${input.min} and ${number.format(max)}`));
    change(input.validity.valid ? n : NaN);
  };
  return input;
}

/**
 * A number that can be typed, with buttons around it for `steps` such as [[1, "1"], [10, "10"]]; `ends` adds « and » for the
 * least and the most. `change` gets NaN while the text is no number in the range. Nothing typed counts as the least.
 */
function counter(label, value, min, max, steps, change, { ends = false, sign = "" } = {}) {
  const clamp = (n) => Math.min(max, Math.max(min, n));
  const input = el("input", { type: "text", inputMode: "numeric", autocomplete: "off", "aria-label": label });
  const read = () => {
    const text = input.value.normalize("NFKC").replace(/[,，+\s]/g, "");
    const n = text === "" ? min : /^\d+$/.test(text) ? Number(text) : NaN;
    return n === clamp(n) ? n : NaN;
  };
  const step = (by, text, name) => {
    const node = el("button.plain", { type: "button", "aria-label": `${label} ${name ?? text}`, onclick: () => set((read() || min) + by) }, text);
    return Object.assign(node, { by });
  };
  const more = steps.map(([by, text]) => step(by, "+" + text)), less = steps.map(([by, text]) => step(-by, "-" + text)).reverse();
  if (ends) {
    less.unshift(step(-Infinity, "«", "最少"));
    more.push(step(Infinity, "»", "最多"));
  }
  const show = () => {
    const n = read();
    input.setCustomValidity(Number.isNaN(n) ? tr(`请输入 ${number.format(min)} 到 ${number.format(max)} 之间的整数`, `Enter a whole number between ${number.format(min)} and ${number.format(max)}`) : "");
    for (const b of [...less, ...more]) b.disabled = n === (b.by < 0 ? min : max);
    return n;
  };
  const write = (n) => { input.value = sign + number.format(clamp(n)); };
  const set = (n) => { write(n); change(show()); };
  input.oninput = () => change(show());
  input.onfocus = () => input.select();
  input.onblur = () => { const n = read(); if (!Number.isNaN(n)) write(n); };
  write(value);
  show();
  return Object.assign(el("div.counter", {}, less, input, more), { set, input, put: (n) => { write(n); show(); } });
}

/** The two kinds of money, each on a line of its own. */
const MONEY = { gold: ["光辉币", [[1e6, "1M"], [1e7, "10M"]]], cash_free: ["星辉结晶", [[1e3, "1k"], [1e4, "10k"]]] };
const moneyInput = (key, value, max, change) => counter(MONEY[key][0], value, 0, max, MONEY[key][1], change);

const wrongNumber = (min, max) => toast(tr(`没有保存：请填 ${number.format(min)} 到 ${number.format(max)} 之间的整数`, `Not saved: enter a whole number between ${number.format(min)} and ${number.format(max)}`), true);

/**
 * Buttons around a number, as `-10 -1 [5] +1 +10`. With `show` the number is text; `ends` adds Min and Max. A typed number counts
 * when the typing is finished; one out of the range is not taken.
 */
function stepper(id, label, value, min, max, change, { steps = [1], show, ends = false } = {}) {
  const write = () => {
    if (show) field.textContent = show(value); else field.defaultValue = field.value = value;
    for (const b of buttons) b.disabled = b.by < 0 ? value <= min : value >= max;
  };
  const set = (n) => {
    const old = value;
    value = Math.min(max, Math.max(min, n));
    write();
    if (value !== old) change(value);
  };
  const finish = () => {
    const n = field.value === "" ? NaN : Number(field.value);
    if (Number.isInteger(n) && n >= min && n <= max) return set(n);
    wrongNumber(min, max);
    write();
  };
  const step = (key, text, by) => Object.assign(el("button.plain", {
    id: `${id}${key}`, type: "button", "aria-label": `${label} ${text}`, onclick: () => set(value + by) }, text), { by });
  const field = show ? el("b", { id })
    : el("input", { id, type: "number", min, max, "aria-label": label, disabled: min >= max, onchange: finish });
  const less = [ends && step("min", "Min", -Infinity), ...[...steps].reverse().map((n) => step("-" + n, "-" + n, -n))].filter(Boolean);
  const more = [...steps.map((n) => step("+" + n, "+" + n, n)), ends && step("max", "Max", Infinity)].filter(Boolean);
  const buttons = [...less, ...more];
  write();
  return el("div.stepper", {}, less, field, more);
}

/** Text of the game: {a,b,c} holds the value of each level, and a few tags set the style. */
function rich(text, lv = 1) {
  const root = el("p.rich"), open = [root];
  // Some values bring their own percent sign although one follows.
  const filled = text.replace(/\{([^}]*)\}(%?)/g, (_, list, sign) => {
    const values = list.split(","), value = (values[lv - 1] ?? values.at(-1)).trim();
    return `<b>${value}</b>${value.endsWith("%") ? "" : sign}`;
  });
  for (const part of filled.split(/(<\/?(?:b|i|u|size|color)(?:=[^>]*)?\s*>|\[#sepline\])/i)) {
    // What follows is about another skill, which comes with this one.
    if (part === "[#sepline]") { root.append(el("hr")); open.length = 1; continue; }
    const tag = /^<(\/?)(\w+)(?:=([^>]*))?\s*>$/.exec(part);
    if (!tag) open.at(-1).append(part);
    else if (tag[1]) { if (open.length > 1) open.pop(); }
    else {
      const node = el(/^[biu]$/i.test(tag[2]) ? tag[2].toLowerCase() : "span");
      if (tag[2].toLowerCase() === "color") node.style.color = tag[3];
      open.at(-1).append(node);
      open.push(node);
    }
  }
  return root;
}

/** What a weapon of this level or a set of stigmata does. */
const effectNodes = (id, lv) => ([...catalog.gear, ...catalog.unused_gear].find((g) => g[0] === id)?.[7] ?? []).map(([name, text]) =>
  el("div.effect", {}, el("b", {}, name), rich(text || "游戏里没有写说明", lv || 1)));

/** Words that must all be there; `-word` or `not word` must not, and `or` or `|` starts another choice. */
function query(text) {
  const choices = text.toLowerCase().replace(/(^|\s)not\s+/g, "$1-").split(/\s*\|\s*|\s+or\s+/)
    .map((c) => c.split(/[\s+]+/).filter((w) => w && w !== "-" && w !== "and")).filter((c) => c.length);
  return (words) => !choices.length || choices.some((c) => c.every((w) => (w[0] === "-" ? !words.includes(w.slice(1)) : words.includes(w))));
}

const tierOf = (n) => "r" + Math.min(5, Math.max(1, n || 1));

/**
 * Things on shelves: a tile for each group, then for each group inside, and the cards at the end. A search shows cards at once.
 * `rows` gives the things and `card` draws one; a step gives [key, label, picture] of a row, or nothing where the shelf ends early;
 * `grid` is the look of the cards and `empty` the text when there is nothing at all. With `grades` there is a tab for each
 * rarity, the highest first: over the cards of a shelf, or with `isOutside` over the shelves. `face` gives { folder, file, grade } of
 * a row and `words` what the search looks at. `place` remembers where the user is.
 */
function shelves(place, { rows, steps, card, unit, empty, grid = "things", face, words, tools = () => [], grades }) {
  place.path ??= [];
  place.text ??= "";
  place.shown ??= PAGE;
  const content = el("div");
  const search = el("input.grow", { type: "search", value: place.text, placeholder: "搜索，可以写多个词，-词 表示排除", "aria-label": "搜索",
    oninput: () => { place.text = search.value; place.shown = PAGE; draw(); } });
  const enter = (path) => {
    place.path = path;
    place.shown = PAGE;
    fade(() => content, () => { draw(); document.querySelector("main").scrollTop = 0; });
  };
  /** The tabs of the rarities among `list`, and what belongs to the open one. */
  function byGrade(list) {
    const there = [...new Set(list.map((r) => face(r).grade))].sort((a, b) => b - a);
    const chosen = there.includes(place.grade) ? place.grade : there[0];
    const tabs = there.length > 0 && el("div.bar.tabs.finer", { role: "group", "aria-label": "稀有度" }, there.map((g) => el("button", {
      type: "button", "aria-pressed": g === chosen, onclick: () => { place.grade = g; place.shown = PAGE; fade(() => content, draw); },
    }, grades.names[g - 1])));
    return { tabs, list: list.filter((r) => face(r).grade === chosen), name: grades.names[chosen - 1] };
  }
  function draw() {
    const everything = rows(), text = place.text.trim();
    // A search looks everywhere; the shelf comes back once the text is gone.
    if (text) {
      const hit = query(text);
      return cards(everything.filter((r) => hit(words(r).join(" ").toLowerCase())));
    }
    const outside = grades?.isOutside ? byGrade(everything) : null;
    const inside = (path) => (outside?.list ?? everything).filter((r) => path.every((key, i) => steps[i](r)?.[0] === key));
    // The last piece of a shelf may be gone by now.
    while (place.path.length > steps.length || (place.path.length && !inside(place.path).length)) place.path.pop();
    const depth = place.path.length, all = inside(place.path);
    if (!all.length) return content.replaceChildren(el("p.lead", {}, empty));
    const names = [depth > 0 && outside?.name, ...place.path.map((key, i) => steps[i](all[0])[1])].filter(Boolean);
    const crumbs = (count) => depth > 0 && el("div.bar", {},
      el("button.plain.small", { type: "button", onclick: () => enter(place.path.slice(0, -1)) }, "← 返回"),
      depth > 1 && el("button.plain.small", { type: "button", onclick: () => enter([]) }, "全部分类"),
      el("h3.grow", { style: "margin:0" }, names.join(" · ")), el("span.lead", {}, `${count} ${unit}`));
    if (depth === steps.length || !steps[depth](all[0])) {
      const open = grades && !outside ? byGrade(all) : { list: all };
      return cards(open.list, crumbs(open.list.length), open.tabs);
    }
    const groups = new Map();
    for (const r of all) {
      const [key, label, picture] = steps[depth](r);
      if (!groups.has(key)) groups.set(key, { key, label, picture, rows: [] });
      groups.get(key).rows.push(r);
    }
    const tiles = [...groups.values()].map((g) => {
      const best = g.rows.reduce((a, r) => (face(r).grade > face(a).grade ? r : a)), { folder, file, grade } = face(best);
      // A sign of its own stands for all rarities.
      return el("button.tile" + (g.picture ? "" : "." + tierOf(grade)), { type: "button", onclick: () => enter([...place.path, g.key]) },
        icon(folder, ...[g.picture, file].filter(Boolean)), el("span", {}, g.label), el("small", {}, `${g.rows.length} ${unit}`));
    });
    content.replaceChildren(...[depth ? crumbs(all.length) : outside?.tabs, el("div.tiles", {}, tiles)].filter(Boolean));
  }
  function cards(found, ...above) {
    content.replaceChildren(...[...above, found.length ? el("div." + grid, {}, found.slice(0, place.shown).map(card)) : el("p.lead", {}, "没有找到"),
      found.length > place.shown && el("button.plain.more", { type: "button", onclick: () => { place.shown += PAGE; draw(); } }, "显示更多")].filter(Boolean));
  }
  draw();
  return { node: el("div", {}, el("div.bar", {}, search, tools(draw)), content), draw };
}

/**
 * What the pages share that change the save. Every change is saved at once, one after another: numbers a moment after the last
 * click, see `touched`, everything else with `act`. What the server refuses goes back to the old value.
 * The page itself has `source` to read from, draw() for its nodes, forget() that sets `drafts` (maps of numbers on their way),
 * edit() that makes one change of them, and update() after a change that went well.
 */
function editor(page) {
  let queue = Promise.resolve(), timer = 0, wasLocked = false, isFine = true;
  const isOpen = () => pages[current] === page, acting = new Set();
  const next = (work) => (queue = queue.then(work).catch((e) => { isFine = false; toast(e.message, true); }));

  // A redraw waits for the mouse button, see `soon`; the data is new at once, because the next change may depend on it.
  const update = () => { if (isOpen()) page.update(); };
  function drawAll() {
    if (!isOpen()) return;
    const main = document.querySelector("main"), scroll = main.scrollTop, at = document.activeElement?.id;
    $("edit-body").replaceChildren(...page.draw());
    main.scrollTop = scroll;
    if (at) $(at)?.focus({ preventScroll: true });
    page.refresh();
  }
  async function send(edit, done) {
    let saved = null;
    try {
      saved = await call("change", { edit });
    } catch (e) {
      isFine = false;
      toast("没有保存：" + e.message, true);
    }
    const data = await call(page.source);
    done?.();
    if (!isOpen()) return;
    page.data = data;
    soon(saved ? update : drawAll, true);
  }
  /** Saves the numbers that are still on their way. Those that change meanwhile stay for the next time. */
  function flush() {
    clearTimeout(timer);
    return next(async () => {
      const sent = page.drafts.map((d) => new Map(d));
      if (!sent.some((d) => d.size)) return;
      await send(page.edit(), () => sent.forEach((old, i) => old.forEach((value, key) => {
        if (page.drafts[i].get(key) === value) page.drafts[i].delete(key);
      })));
    });
  }

  return Object.assign(page, {
    async open(node) {
      node.append(el("div", { id: "edit-lock" }), el("div", { id: "edit-body" }, el("p.lead", {}, "正在读取…")));
      page.forget();
      wasLocked = Boolean(locked());
      page.refresh();
      await getCatalog();
      await page.reload();
    },
    reload: () => next(async () => {
      const data = await call(page.source);
      if (!isOpen()) return;
      page.data = data;
      page.forget();
      soon(drawAll, true);
    }),
    redrawAll: drawAll,
    touched() {
      clearTimeout(timer);
      timer = setTimeout(flush, 400);
    },
    /**
     * One change right now. The second click of a double click does nothing. A function gives the change when everything before
     * it is saved; it is for what depends on the state then, and may give nothing.
     */
    async act(edit) {
      const key = JSON.stringify(edit) ?? edit;
      if (acting.has(key)) return;
      acting.add(key);
      flush();
      await next(() => {
        const now = typeof edit === "function" ? edit() : edit;
        return now && send(now);
      });
      acting.delete(key);
    },
    /** Waits until everything is saved, also what is just being typed. Returns whether that went well. */
    async settle() {
      isFine = true;
      if (document.activeElement?.closest("#edit-body, #dialog")) document.activeElement.blur();
      await flush();
      return isFine;
    },
    mayLeave: () => page.settle().then(() => true),
    refresh() {
      const stop = Boolean(locked());
      $("edit-lock")?.replaceChildren(lockNotice("修改存档"));
      document.querySelectorAll("fieldset.edit").forEach((f) => { f.disabled = stop; });
      // The game has changed the save.
      if (wasLocked && !stop) page.reload();
      wasLocked = stop;
    },
  });
}

const itemPage = (isMods) => editor({
  title: "道具", scene: "Texture_LiveEvent_1stAn_BG", source: "bag", isMods,
  forget() {
    this.edits = new Map();
    this.drafts = [this.edits];
  },
  edit() {
    return { items: [...this.edits] };
  },
  /** The cards show their new numbers already, and one that went to zero stays until the page is left. */
  update() {},
  draw() {
    const max = catalog.max_amount, amountOf = (id) => this.edits.get(id) ?? this.data.items[id] ?? 0;
    const card = ([id, name, file, grade, , sort, text]) => el("div.thing." + tierOf(grade), {}, el("div.art", {}, icon("item_icons", file)),
      el("div.name", {}, el("b", {}, nameNodes(name)), el("small", {}, sort)), rich(text),
      zone(el("div.line3", {}, el("span", {}, "数量"), stepper("item" + id, name + "的数量", amountOf(id), 0, Math.max(max, amountOf(id)),
        (n) => { this.edits.set(id, n); this.touched(); }))));
    const step = (depth) => (i) => i[4][depth] && [i[4][depth], i[4][depth]];
    const all = [...catalog.items, ...catalog.unused_items].filter((i) => isHere("things", i[0]));
    return [shelves(this.place ??= {}, {
      rows: () => all.filter((i) => this.data.items[i[0]] || this.edits.has(i[0])), card, unit: tr("种", "types"), empty: isMods ? "还没有 Mod 的道具，可以在“发送物品”里领取" : "背包是空的，可以用邮件发送物品",
      steps: [step(0), step(1), step(2)],
      face: (i) => ({ folder: "item_icons", file: i[2], grade: i[3] }), words: (i) => [i[0], i[1], i[5], i[6]],
    }).node];
  },
});

pages.items = itemPage(false);

/** Numbers on their way to the save, by the index of their thing. An old value counts too: a newer one may be on its way already. */
class Drafts extends Map {
  put(idx, key, value) {
    this.set(idx, { ...this.get(idx), [key]: value });
  }
}

const upTo = (from, to) => Array.from({ length: Math.max(0, to - from + 1) }, (_, i) => from + i);

/** A list of choices [value, text, reason]; one with a reason cannot be chosen. Values keep their type. */
function choice(id, label, choices, value, change, props = {}) {
  const node = el("select", { id, "aria-label": label, ...props },
    choices.map(([v, text, reason]) => el("option", { value: String(v), disabled: Boolean(reason) && v !== value }, reason ? `${text}（${reason}）` : text)));
  node.value = String(value);
  node.onchange = () => change(choices[node.selectedIndex][0]);
  return node;
}

const levels = (from, to, name = (lv) => tr(`${lv} 级`, `Lv. ${lv}`)) => upTo(from, to).map((lv) => [lv, name(lv)]);

const numbered = (byId) => Object.entries(byId).map(([id, lv]) => [Number(id), lv]);

/** The badge of a rarity; demigods have their own from EX on. */
const PROTAGONIST = 1;
const leaderName = () => heroOf(PROTAGONIST)[0];
/** The protagonist has badges of his own instead of the letters. */
const tierIcon = (id, rarity, demigod) => (id === PROTAGONIST ? "Protagonist_Tier_" : "Tier_Icon_") + (demigod && rarity >= 5 ? 100 + rarity : String(rarity).padStart(2, "0"));

/** With `isMods` the heroes of mods, and those of the game with nothing but the costumes that mods bring them. */
const heroPage = (isMods) => editor({
  title: "角色", scene: "Texture_LiveEvent_Yeonwoo_BG", source: "roster", isMods,
  forget() {
    this.edits = new Drafts();
    this.drafts = [this.edits];
  },
  edit() {
    return { heroes: [...this.edits].map(([hero_idx, { skills = {}, god_roads = {}, ...rest }]) => ({
      hero_idx, ...rest, skills: numbered(skills), god_roads: numbered(god_roads),
    })) };
  },
  update() {
    const had = this.hero;
    this.hero = this.data.heroes.find((h) => h.idx === this.hero?.idx);
    if (!this.hero) {
      if (had) {
        this.figure = undefined;
        this.cards = new Map();
        this.wish = { classes: {} };
      }
      return this.redrawAll();
    }
    this.redraw();
  },
  draw() {
    if (!this.data.tutorial_over) return [el("p.notice", {}, "这份存档还没打完新手教程，现在改角色会打乱教程。请先在游戏里打完，或者在“一键修改”里跳过。")];
    this.hero = this.data.heroes.find((h) => h.idx === this.hero?.idx);
    const newcomer = ([id, name, art]) => zone(el("button.hero", {
      type: "button", onclick: () => this.act({ new_heroes: [id] }),
    }, portrait("skin_portraits", art), el("span", {}, name), el("small", {}, "+ 添加")));
    const card = (row) => {
      const h = row[3];
      if (!h) return newcomer(row);
      const weapon = this.weaponOf(h);
      return el("button.hero." + tierOf(h.rarity), { type: "button", "data-idx": h.idx, onclick: () => this.show(h) },
        portrait("skin_portraits", h.art), el("span", {}, h.name), el("small", {}, tr(`${h.lv} 级`, `Lv. ${h.lv}`) + (h.max_friendship ? tr(` · 好感 ${h.friendship}`, ` · Aff. ${h.friendship}`) : "") + (h.demigod ? tr(" · 半神", " · Demigod") : "")),
        weapon && el("small", {}, weapon.skill_lv ? tr(`专武 +${weapon.skill_lv}`, `Sig. +${weapon.skill_lv}`) : tr("没有专武", "No Sig. Weapon")), icon("rarity_icons", tierIcon(h.id, h.rarity, h.demigod)));
    };
    const rows = (keep) => () => this.data.heroes.filter(keep).map((h) => [h.id, h.name, "", h]);
    const missing = () => this.data.missing.filter((r) => isHere("heroes", r[0]));
    const guards = (h) => !h.mercenary && isHere("heroes", h.id), guests = (h) => !isOfMod("heroes", h.id) && this.skinsOf(h).length > 0;
    const sources = {};
    if (!isMods || this.data.heroes.some(guards)) sources[isMods ? "已加入" : "护卫"] = rows(guards);
    if (!isMods && this.data.heroes.some((h) => h.mercenary)) sources.佣兵 = rows((h) => h.mercenary);
    if (!isMods || missing().length) sources.未拥有 = missing;
    if (isMods && this.data.heroes.some(guests)) sources.新服装 = rows(guests);
    if (!Object.keys(sources).length) return [el("p.lead", {}, "打开的 Mod 里没有角色和服装")];
    this.list = browser(sources, card, { words: (r) => [r[1], ...(OTHER_NAMES[r[0]] ?? [])].join(" ") });
    this.list.node.prepend(el("div.bar", {}, this.list.search));
    Object.assign(this.list.node, { id: "hero-list", className: "hero-list" });
    this.list.node.hidden = Boolean(this.hero);
    return [this.list.node, el("div.hero-page", { id: "hero" }, this.hero ? this.detail(this.hero) : [])];
  },
  /** The costumes that belong on this page. A hero of a mod has all of its own here. */
  skinsOf: (h) => h.skins.filter((s) => isOfMod("heroes", h.id) || isHere("skins", s.id)),
  /** The own weapon, unless it is one of a mod for a hero of the game. */
  weaponOf: (h) => (h.own_weapon && isOfMod("things", h.own_weapon.id) && !isOfMod("heroes", h.id) ? null : h.own_weapon),
  /** Opens a hero, or the list without one. */
  async show(h) {
    const from = this.hero, page = document.querySelector("main");
    if (h) this.scroll = page.scrollTop;
    else await this.settle();
    this.hero = h;
    this.figure = undefined;
    this.cards = new Map();
    this.wish = { classes: {} };
    fade(() => $("edit-body"), () => {
      this.drawNow();
      page.scrollTop = h ? 0 : this.scroll ?? 0;
    });
    if (h) $("hero-back").focus({ preventScroll: true });
    else [...document.querySelectorAll("button.hero")].find((b) => b.dataset.idx === String(from?.idx))?.focus({ preventScroll: true });
  },
  value(h, key) {
    return this.edits.get(h.idx)?.[key] ?? h[key];
  },
  redraw() {
    soon(this.drawLater ??= () => {
      const field = document.activeElement;
      // Somebody is typing a number; finishing it draws again.
      if (pages[current] === this && !(field?.closest("#hero") && field.type === "number" && field.value !== field.defaultValue)) this.drawNow();
    });
  },
  /** Draws what is open again, the list or one hero, and stays at the same control. */
  drawNow() {
    $("hero-list").hidden = Boolean(this.hero);
    if (!this.hero) {
      $("hero").replaceChildren();
      return this.list.draw();
    }
    // The new page takes the pictures of the costumes over, so the old one gets short for a moment and would lose its place.
    const at = document.activeElement?.id, main = document.querySelector("main"), scroll = main.scrollTop;
    redrawn(() => $("hero"), () => $("hero").replaceChildren(...this.detail(this.hero)));
    main.scrollTop = scroll;
    if (at) $(at)?.focus({ preventScroll: true });
  },
  /** Notes a number that is saved in a moment. */
  put(h, key, value) {
    this.edits.put(h.idx, key, value);
    this.redraw();
    this.touched();
  },
  /** Changes one hero right now. */
  actOn(h, edit) {
    return this.act({ heroes: [{ hero_idx: h.idx, ...edit }] });
  },
  /** The figure of a costume. The last one stays until the next one has loaded. */
  stand(art) {
    this.figure ??= { node: el("div.stand") };
    const place = this.figure;
    if (place.art !== art) {
      place.art = art;
      figure(art).then((node) => { if (place.art === art) fade(() => place.node, () => place.node.replaceChildren(node)); });
    }
    return place.node;
  },
  /**
   * The switches for the later classes. Turning one on takes those before it as well, turning one off gives back those after it.
   * The server raises the skills that a class needs.
   */
  classes(h, skillLv) {
    const { steps } = h, taken = steps.filter((s) => s.chosen !== null).length, first = h.classes.length - taken;
    const picked = (i) => steps[i].chosen ?? this.wish.classes[i] ?? steps[i].choices[0].id;
    const taught = (i, id) => steps[i].choices.find((c) => c.id === id)?.skills.map((s) => s.id) ?? [];
    /** The first skill that nothing on this way teaches. */
    const lacking = (way) => {
      const later = new Set(steps.slice(0, taken).flatMap((s, i) => taught(i, s.chosen)));
      const known = new Set(h.skills.map((s) => s.id).filter((id) => !later.has(id)));
      for (const [i, id] of way.entries()) {
        const need = steps[i].skills.find(([skill]) => !known.has(skill));
        if (need) return { name: need[1], from: i && steps[i - 1].choices.find((c) => c.skills.some((s) => s.id === need[0]))?.name };
        taught(i, id).forEach((skill) => known.add(skill));
      }
      return null;
    };
    const wayTo = (i) => upTo(0, i).map(picked);
    return steps.map((step, i) => {
      const isOn = step.chosen !== null, lack = isOn ? null : lacking(wayTo(i));
      const raised = isOn ? [] : steps.slice(taken, i + 1).flatMap((s) => s.skills).filter(([id, , need]) => skillLv(id) < need);
      const turn = (on) => {
        const way = wayTo(i);
        return this.act(() => {
          // Another switch may have been turned a moment ago.
          const now = this.data.heroes.find((x) => x.idx === h.idx)?.steps.filter((s) => s.chosen !== null).length ?? 0;
          if (on ? now > i : now <= i) return null;
          return { heroes: [{ hero_idx: h.idx, ...(on ? { classes: way.slice(now) } : { class_back: now - i }) }] };
        });
      };
      const pick = (id) => {
        this.wish.classes[i] = id;
        if (!isOn) return this.redraw();
        const way = [...upTo(0, i - 1).map(picked), id, ...steps.slice(i + 1, taken).map((s) => s.chosen)];
        // Another class may not lead to the one after it.
        while (way.length > i + 1 && lacking(way)) way.pop();
        this.actOn(h, { class_back: taken - i, classes: way.slice(i) });
      };
      const name = step.choices.find((c) => c.id === picked(i))?.name;
      return el("div.class", {},
        el("label.switch", {}, el("input", { id: "class" + i, type: "checkbox", role: "switch", checked: isOn, disabled: Boolean(lack), onchange: (e) => turn(e.target.checked) }),
          el("span", {}, tr(`第 ${first + i + 1} 阶`, `Tier ${first + i + 1}`), step.choices.length < 2 && tr(`：${name}`, `: ${name}`))),
        step.choices.length > 1 && choice("choice" + i, "职业", step.choices.map((c) => [c.id, c.name]), picked(i), pick),
        lack ? el("small", {}, tr(`需要「${lack.name}」` + (lack.from ? `，请在上一阶选「${lack.from}」` : ""), `Requires "${lack.name}"` + (lack.from ? ` (choose "${lack.from}" in previous tier)` : "")))
          : raised.length > 0 && el("small", {}, tr("会把" + raised.map(([, skill, need]) => `「${skill}」升到 ${need} 级`).join("、"), "Raises " + raised.map(([, skill, need]) => `"${skill}" to Lv. ${need}`).join(", "))));
    });
  },
  /**
   * The god roads of the protagonist. Every few levels of a road raise one skill by its ten levels, and the levels come in
   * their order: the switch of a skill sets its road to just that level, or to the one before it.
   */
  roads(h) {
    const all = this.data.god_roads.map(([kind, lv, max]) => {
      const [name, steps] = catalog.roads[kind];
      return { kind, name, steps, max, lv: this.edits.get(h.idx)?.god_roads?.[kind] ?? lv, raised: steps.flatMap(([, , id], i) => (id ? [{ id, at: i + 1 }] : [])) };
    });
    const set = (road, lv) => this.put(h, "god_roads", { ...this.edits.get(h.idx)?.god_roads, [road.kind]: lv });
    const placeOf = (id) => {
      const road = all.find((r) => r.raised.some((s) => s.id === id));
      return road && { road, at: road.raised.find((s) => s.id === id).at };
    };
    const raises = (id) => {
      const place = placeOf(id);
      return Boolean(place) && place.road.lv >= place.at;
    };
    const toggle = (id) => {
      const place = placeOf(id);
      if (!place) return null;
      const { road, at } = place, isOn = road.lv >= at;
      const others = road.raised.filter((s) => s.id !== id && (isOn ? s.at > at && s.at <= road.lv : s.at < at && s.at > road.lv));
      return el("div.raise", {}, el("label.switch", {},
        el("input", { id: "raise" + id, type: "checkbox", role: "switch", checked: isOn, onchange: (e) => set(road, e.target.checked ? at : at - 1) }),
        el("span", {}, "神王之路强化")),
      el("small", { title: others.map((s) => catalog.skills[s.id][0]).join(isEn() ? ", " : "、") }, tr(
        `${road.name} ${at} 级` + (others.length ? isOn ? `，关掉时会一起退回 ${others.length} 个技能` : `，会一起强化 ${others.length} 个技能` : ""),
        `${road.name} Lv. ${at}` + (others.length ? isOn ? ` (disabling reverts ${others.length} other skill(s))` : ` (also boosts ${others.length} other skill(s))` : "")
      )));
    };
    const showAll = (road) => choose(road.name, [el("div.levels", {}, road.steps.map(([name, text, id], i) => el(i < road.lv ? "div.on" : "div", {},
      el("b", {}, `${i + 1} 级`), el("div", {}, el("span", {}, name), rich(text, 1), id > 0 && el("small", {}, tr(`强化技能「${catalog.skills[id][0]}」`, `Boosts skill "${catalog.skills[id][0]}"`))))))], []);
    const line = (road) => {
      const now = road.steps[road.lv - 1];
      return el("div.road", {}, el("div.bar", {}, el("b.grow", {}, road.name),
        el("button.plain.small", { id: "road-all" + road.kind, type: "button", onclick: () => showAll(road) }, "每级效果"),
        stepper("road" + road.kind, road.name + "的等级", road.lv, Math.min(1, road.lv), road.max, (n) => set(road, n), { ends: true })),
      road.raised.length > 0 && el("div.raised", {}, road.raised.map((s) => {
        const image = icon("skill_icons", catalog.skills[s.id][1]);
        image.title = tr(`${s.at} 级强化「${catalog.skills[s.id][0]}」`, `Lv. ${s.at} boosts "${catalog.skills[s.id][0]}"`);
        image.classList.toggle("off", road.lv < s.at);
        return image;
      })),
      el("small", {}, now ? tr(`现在 ${road.lv} 级：${now[0]}`, `Current Lv. ${road.lv}: ${now[0]}`) : "还没有开放，改任意一条就会全部开放"));
    };
    return { all, raises, toggle, line };
  },
  /** The names the game gives the trees of passive skills (PlayerPassiveSkillTree). */
  treeNames: { 1: "狩猎的神圣", 2: "断罪的神圣", 3: "守护的神圣", 4: "修复的神圣" },
  /** The skills of the protagonist, who has too many for one list. */
  sorted(skills, skillLine, allUp, roads, part) {
    const trees = [...new Set(skills.map((s) => s.tree).filter(Boolean))].sort();
    const kinds = {
      普攻: skills.filter((s) => s.normal_attack), 主动: skills.filter((s) => !s.normal_attack && !s.tree),
      被动: skills.filter((s) => s.tree), 神王之路: roads.all,
    };
    this.kind ??= "普攻";
    if (!trees.includes(this.tree)) this.tree = trees[0];
    const isRoad = this.kind === "神王之路", isTree = this.kind === "被动", rows = kinds[this.kind].filter((s) => !isTree || s.tree === this.tree);
    const tab = (id, name, isOpen, open) => el("button", { id, type: "button", "aria-pressed": isOpen, onclick: () => { open(); fade(() => $("skill-rows"), () => this.drawNow()); } }, name);
    const tabs = Object.keys(kinds).map((name) => tab("kind-" + name, name, name === this.kind, () => { this.kind = name; }));
    const finer = trees.map((tree) => tab("tree-" + tree, this.treeNames[tree] ?? `第 ${tree} 组`, tree === this.tree, () => { this.tree = tree; }));
    const top = () => this.actOn(this.hero, { god_roads: roads.all.map((r) => [r.kind, r.max]) });
    return part("技能", allUp(rows, isRoad ? { onclick: top } : {}), el("div.bar.tabs", {}, tabs),
      el("div", { id: "skill-rows" }, isTree && [el("div.bar.tabs.finer", {}, finer), el("p.lead", {}, "一支队伍里只能同时装备同一组的被动。")],
        rows.map(isRoad ? roads.line : skillLine)));
  },
  detail(h) {
    const draft = this.edits.get(h.idx) ?? {};
    const lv = this.value(h, "lv"), rarity = this.value(h, "rarity");
    const line = (name, ...nodes) => el("div.line3", {}, el("span", {}, name), el("div.buttons", {}, nodes));
    const note = (text) => el("small.lead", { style: "margin:0" }, text);
    const grade = (r) => catalog.grades[r - 1];
    const part = (title, ...nodes) => el("section.box", {}, el("div.bar", {}, el("h3.grow", {}, title), nodes.shift()), nodes);

    const leader = this.data.heroes.find((x) => x.id === PROTAGONIST);
    const cap = h === leader ? this.data.max_level : Math.min(this.data.max_level, this.value(leader, "lv"));
    const demigod = this.value(h, "demigod"), low = this.data.demigod_rarity;

    const skills = [...h.skills, ...h.learnable];
    const skillLv = (id) => draft.skills?.[id] ?? skills.find((s) => s.id === id)?.lv ?? 0;
    const about = (id, lv) => {
      const [, , texts, facts] = catalog.skills[id] ?? [, , [], []];
      const text = (texts.find(([to]) => lv <= to) ?? texts.at(-1))?.[1];
      return [facts.length > 0 && el("div.facts", {}, facts.map((f) => el("small", {}, f))), text && rich(text, lv)];
    };
    const picture = (id) => icon("skill_icons", catalog.skills[id]?.[1]);
    const roads = h === leader ? this.roads(h) : null;
    const skillLine = (s) => el("div.skill", {}, picture(s.id), el("div", {},
      el("div.bar", {}, el("b.grow", {}, s.name), stepper("skill" + s.id, s.name + "的等级", skillLv(s.id), s.lv ? s.min : 0, s.max,
        (n) => this.put(h, "skills", { ...this.edits.get(h.idx)?.skills, [s.id]: n }), { ends: true })), roads?.toggle(s.id), about(s.id, Math.max(1, skillLv(s.id)) + (roads?.raises(s.id) ? s.max : 0))));
    const allUp = (rows, props = {}) => el("button.plain.small", { id: "skills-max", type: "button", onclick: () => this.actOn(h, { skills: rows.map((s) => [s.id, s.max]) }), ...props }, "全部升满");

    const traits = Object.fromEntries(h.traits);
    const traitLine = (place) => {
      const id = traits[place] ?? 0, trait = catalog.traits.find((t) => t[0] === id);
      return line([trait ? icon("trait_icons", trait[4]) : el("img.none", { alt: "" }), `第 ${place} 栏`], el("button.plain.small", {
        id: "trait" + place, type: "button", title: trait?.[2] ?? "", onclick: async () => {
          const chosen = await pickTrait(Object.values(traits).filter((x) => x !== id));
          if (chosen !== null && chosen !== id) await this.actOn(h, { traits: [[place, chosen]] });
        },
      }, trait?.[1] ?? (id ? `特性 ${id}` : "空")), trait && note(trait[2]));
    };

    const worn = h.skins.find((s) => s.id === h.skin);
    const skins = this.skinsOf(h), closed = skins.filter((s) => !s.owned).map((s) => s.id), open = skins.filter((s) => s.owned && !s.free).map((s) => s.id);
    const small = (art) => {
      if (!this.cards.has(art)) this.cards.set(art, smallFigure(art));
      return this.cards.get(art);
    };
    // The first click unlocks and the next one wears; a click while that is still being saved does not count.
    const choose = async (s) => {
      if (this.isDressing || s.id === h.skin) return;
      this.isDressing = true;
      try { await this.actOn(h, s.owned ? { skin: s.id } : { skins: [s.id] }); } finally { this.isDressing = false; }
    };
    const skinCard = (s) => el(s.wide ? "button.skin.wide" : "button.skin", {
      id: "skin" + s.id, type: "button", "aria-pressed": s === worn,
      title: s.in_bag ? "背包里已有此服装礼盒：游戏内无锁并可直接赠送解锁，点这里也可直接解锁" : "",
      onclick: () => choose(s),
    }, el("div.look", {}, el("div" + (s.owned || s.in_bag ? "" : ".dim"), { id: "look" + s.id }, small(s.art)),
      el("div.chain" + (s.owned || s.in_bag ? "" : ".on"), { id: "chain" + s.id }, padlock())),
    el("span", {}, s.name), el("small" + (s.in_bag ? ".note" : ""), {}, s === worn ? "已穿戴" : s.owned ? "已拥有" : s.in_bag ? "待赠送（背包已有）" : "未拥有"));

    const weapon = this.weaponOf(h), best = this.data.max_weapon_skill;
    const weaponLv = draft.own_weapon ?? (weapon?.skill_lv || 1);
    const row = weapon && thing(weapon.id);
    const god = (id, level) => this.put(h, "demigod", [id, level]);
    const godSkill = demigod && h.demigod_skills.find((s) => s.id === demigod[0]);
    // Another skill keeps the level as far as it goes.
    const godLv = (s) => Math.min(demigod?.[1] ?? 1, s.max);

    // The way back belongs to the left side, which stays in its place while the right side is scrolled.
    const left = el("aside", {},
      el("div.bar", {}, el("button.plain.small", { id: "hero-back", type: "button", onclick: () => this.show() }, "← 返回角色列表"), el("h2.grow", { title: h.name }, h.name)),
      this.stand(worn?.art ?? h.art));

    const isGuest = isMods && !isOfMod("heroes", h.id);
    const removeHero = async () => {
      if (h.locked) return;
      const kind = h.mercenary ? tr("佣兵", "Mercenary") : tr("角色", "Vanguard");
      const yes = await ask(tr(`移除${kind}「${h.name}」？`, `Remove ${kind} "${h.name}"?`), [
        el("p", {}, tr(`将从当前存档中移除「${h.name}」，其等级、技能、特性、好感度和已解锁服装记录会被一并清除。`, `Removes "${h.name}" from your current save, clearing their level, skills, traits, affection, and unlocked costume records.`)),
        el("p.lead", { style: "margin:0" }, "穿戴中的武器、圣痕和饰品会自动退回背包；若在大厅展示将切回人神。移除前会单独备份，可在“存档”页恢复。"),
      ], "确认移除", { danger: true });
      if (!yes) return;
      this.edits.delete(h.idx);
      await this.act({ delete_heroes: [h.idx] });
    };
    const right = [
      part("属性", h !== leader && el("button.danger.small", {
        id: "hero-remove", type: "button", disabled: h.locked, onclick: removeHero,
        title: h.locked ? "请先在游戏中解除角色锁定" : "",
      }, h.locked ? "已锁定" : "移除角色"),
        line("等级", stepper("lv", "等级", lv, 1, Math.max(cap, h.lv), (n) => this.put(h, "lv", n), { steps: [1, 10] }),
          h !== leader && note(tr(`不能超过${leaderName()}，${leaderName()}现在 ${this.value(leader, "lv")} 级`, `Cannot exceed ${leaderName()} (currently Lv. ${this.value(leader, "lv")})`))),
        line("突破", stepper("rarity", "突破", rarity, Math.min(h.rarity, demigod ? low : h.min_rarity), h.max_rarity, (r) => this.put(h, "rarity", r), { show: h === leader ? (n) => tr(`${n} 阶`, `Tier ${n}`) : grade }),
          el(h === leader ? "span.badge" : "span", {}, icon("rarity_icons", tierIcon(h.id, rarity, demigod))), demigod && note(`半神不能低于 ${grade(low)}`)),
        h !== leader && line("好感度", h.max_friendship ? stepper("friendship", "好感度", this.value(h, "friendship"), 0, Math.max(h.max_friendship, h.friendship), (n) => this.put(h, "friendship", n)) : note("这名角色没有好感度")),
        // The protagonist has none with a real name; its power comes with the story.
        h !== leader && line("职业", el("span", {}, h.classes.join(" → "))),
        h.steps.length > 0 && line("转职", el("div.classes", {}, this.classes(h, skillLv)))),
      (weapon || h.weapon_skin_slot !== null) && part("专属武器", null,
        el(weapon ? "div.own" : "div", {}, weapon && (row ? icon(...pictureOf(row, true)) : icon("weapon_art", weapon.icon)), el("div", {},
        weapon && line("名称", el("b", {}, weapon.name), !weapon.skill_lv && note("未拥有")),
        weapon?.skill_lv > 0 && line("突破", stepper("weapon", "专属武器的突破", weaponLv, 1, best, (n) => this.put(h, "own_weapon", n), { show: (n) => "+" + n, ends: true })),
        h.weapon_skin_slot !== null && line("外观槽", h.weapon_skin_slot ? note("已解锁") : el("button.plain.small", { id: "slot", type: "button", onclick: () => this.actOn(h, { weapon_skin_slot: true }) }, "解锁")))),
        weapon && el("div.texts", {}, row ? textsOf(row, weaponLv, []) : effectNodes(weapon.id, weaponLv))),
      h.demigod_skills.length > 0 && part("半神", null,
        el("div.skill", {}, godSkill ? picture(godSkill.id) : el("img.none", { alt: "" }), el("div", {},
          el("div.bar", {}, el("div.grow.buttons", {}, el("b", {}, godSkill?.name ?? "还没有神威"),
            el("button.plain.small", { id: "god", type: "button", disabled: rarity < low, onclick: async () => {
              const chosen = await pickSkill("选择神威", h.demigod_skills, demigod?.[0], (s) => about(s.id, godLv(s)));
              if (chosen) god(chosen.id, godLv(chosen));
            } }, godSkill ? "更换" : "选择"),
            rarity < low && note(`需要品级 ${grade(low)}`)),
            godSkill && stepper("god-lv", "神威的等级", demigod[1], 1, Math.max(godSkill.max, demigod[1]), (n) => god(demigod[0], n), { ends: true })),
          godSkill && about(godSkill.id, demigod[1])))),
      roads ? this.sorted(skills, skillLine, allUp, roads, part) : part("技能", allUp(skills), skills.map(skillLine)),
      // The game has no places for them on the page of the protagonist.
      h !== leader && part("特性", null, upTo(1, 6).map(traitLine)),
      skins.length > (isGuest ? 0 : 1) && part("皮肤",
        el("div.buttons", {}, el("button.plain.small", { id: "skins-none", type: "button", disabled: !open.length, onclick: () => this.actOn(h, { lock_skins: open }) }, "全部锁定"),
          el("button.plain.small", { id: "skins-all", type: "button", disabled: !closed.length, onclick: () => this.actOn(h, { skins: closed }) }, "全部解锁")),
        el("div.skins", {}, skins.map(skinCard))),
    ].slice(isGuest ? -1 : 0);
    return [el("div.heroes", {}, left, zone(el("div", {}, right)))];
  },
});

pages.heroes = heroPage(false);

/** Asks for one of a few skills, each with its picture and what `about` says of it; null when nothing was chosen. */
async function pickSkill(title, skills, current, about) {
  let chosen = null;
  await choose(title, [el("div.traits", {}, skills.map((s) => el("button.row", {
    id: "pick" + s.id, type: "button", "aria-pressed": s.id === current, onclick: () => { chosen = s; $("dialog").close(""); },
  }, icon("skill_icons", catalog.skills[s.id]?.[1]), el("div", {}, el("b", {}, s.name), about(s)))))], []);
  return chosen?.id === current ? null : chosen;
}

/** Returns the trait, 0 to leave the place empty, or null when nothing was decided. */
async function pickTrait(used) {
  let chosen = 0, text = "";
  const all = [...catalog.traits].sort((a, b) => b[3] - a[3] || a[0] - b[0]);
  const list = el("div.traits"), search = el("input", { type: "search", placeholder: "搜索名字或效果，比如 暴击", "aria-label": "搜索特性" });
  const draw = () => {
    const rows = all.filter((t) => !text || t[1].includes(text) || t[2].includes(text));
    list.replaceChildren(...rows.slice(0, PAGE).map(([id, name, effect, rarity, file]) => el("button.row", {
      type: "button", disabled: used.includes(id), onclick: () => { chosen = id; $("dialog").close("0"); },
    }, icon("trait_icons", file), el("div", {}, tr(`${name}（稀有度 ${rarity}）`, `${name} (Rarity ${rarity})`), el("small", {}, used.includes(id) ? "已经装在别的栏里" : effect)))),
    rows.length > PAGE ? el("p.lead", {}, `还有 ${rows.length - PAGE} 个，输入文字可以缩小范围`) : rows.length ? "" : el("p.lead", {}, "没有找到"));
  };
  search.oninput = () => { text = search.value.trim(); draw(); };
  // Enter would press the first button of the dialog.
  search.onkeydown = (e) => { if (e.key === "Enter") e.preventDefault(); };
  draw();
  const answer = ask("选择特性", [search, list], "留空");
  search.focus();
  return (await answer) ? chosen : null;
}

/**
 * The pages for weapons and stigmata of the save; new ones come by mail. The cards are small; a click shows everything about a
 * piece and what can be done with it.
 */
function gearPage(stigma, title, scene, isMods = false) {
  const folder = stigma ? "stigma_art" : "weapon_art";
  return editor({
    title, scene, source: "roster", isMods,
    forget() {
      this.edits = new Drafts();
      this.drafts = [this.edits];
    },
    edit() {
      return { gear: [...this.edits].map(([idx, draft]) => ({ idx, ...draft })) };
    },
    mine() {
      return this.data.gear.filter((g) => g.stigma === stigma && isHere("things", g.id)).sort((a, b) => b.grade - a.grade || a.id - b.id || b.skill_lv - a.skill_lv || b.lv - a.lv || a.idx - b.idx);
    },
    update() {
      this.shown = this.mine();
      this.shelf.draw();
      this.showPiece?.();
    },
    draw() {
      const setOf = (id) => thing(id)?.[6] || "没有套装";
      const kindOf = (key) => [key, catalog.kinds[key], !stigma && catalog.kind_icons[key] && "item_art/" + catalog.kind_icons[key]];
      const locked = (g) => this.edits.get(g.idx)?.lock ?? g.lock;
      const kept = (g) => (g.hero ? `${g.hero}装备着，不能删除` : locked(g) ? "已锁定，不能删除" : "");
      const rowOf = (g) => thing(g.id) ?? [g.id, g.name, g.icon, g.grade, stigma, 0, "", [], ""];
      const owned = (g) => {
        const { lv, skill_lv } = { ...g, ...this.edits.get(g.idx) };
        const row = rowOf(g), card = el("button.item." + tierOf(row[3]), { type: "button", onclick: () => this.inspect(g.idx, { rowOf, locked, kept, remove }) },
          icon(...pictureOf(row)), el("span.title", {}, nameNodes(g.name)), hint(row), el("small", {}, tr(`${lv} 级`, `Lv. ${lv}`) + (skill_lv > 0 ? ` · +${skill_lv}` : "") + (g.hero ? tr(" · 装备中", " · Equipped") : "")), locked(g) && el("span.locked", { title: "已锁定" }, "🔒"));
        card.dataset.idx = g.idx;
        return card;
      };
      const remove = async (list, question) => {
        if (await ask(question, el("p", {}, "删除后不能找回，需要时可以再用邮件发送。"), "删除", { danger: true })) await this.act({ delete_gear: list.map((g) => g.idx) });
      };
      this.shown = this.mine();
      const clean = (id, text, wanted) => el("button.plain.small", {
        id, type: "button", onclick: () => {
          const found = this.shown.filter((g) => wanted(g) && !kept(g));
          if (found.length) remove(found, tr(`${text}：删除 ${found.length} 件？`, `${trUi(text)}: delete ${found.length} item(s)?`)); else toast("没有可以清理的。装备着的和锁定的都会保留");
        },
      }, text);
      const cleaners = [
        stigma ? clean("clean-low", "清理非 EX", (g) => g.grade < 5) : clean("clean-low", "清理 S 级及以下", (g) => g.grade <= 3 && !isLook(g.id)),
        clean("clean-all", "清理未装备", () => true)];
      this.shelf = shelves(this.place ??= {}, {
        tools: () => zone(cleaners),
        rows: () => this.shown, card: owned, unit: tr("件", "pcs"), grid: "items", empty: isMods ? tr(`还没有 Mod 的${title}，可以在“发送物品”里领取`, `No Mod ${trUi(title).toLowerCase()} yet. Claim them under "Send Items".`) : tr(`还没有${title}，可以用邮件发送`, `No ${trUi(title).toLowerCase()} yet. Send some via Mail.`),
        // Almost every set has one rarity only, so it parts the sets and not what is inside.
        steps: [(g) => (stigma ? [setOf(g.id), setOf(g.id)] : isLook(g.id) ? ["look", "外观"] : kindOf(rowOf(g)[5]))], grades: { names: catalog.grades, isOutside: stigma },
        face: (g) => ({ folder, file: g.icon, grade: g.grade }),
        words: (g) => [g.id, g.name, g.kind, setOf(g.id), catalog.grades[g.grade - 1], g.hero, ...g.options.map((o) => optionText(g.id, o))],
      });
      // Something was refused, so the open piece goes back as well.
      this.showPiece?.();
      return [this.shelf.node];
    },
    /** A piece of the save. Everything that is changed is saved at once, as on the page itself. */
    async inspect(idx, { rowOf, locked, kept, remove }) {
      const now = () => this.shown.find((g) => g.idx === idx), { max_weapon_skill } = this.data, row = rowOf(now());
      const panel = el("div.piece"), id = (key) => `g${idx}-${key}`;
      let texts = null, isGone = false;
      const draw = () => {
        const g = now(), at = document.activeElement?.id;
        if (!g) { if (panel.isConnected) $("dialog").close(""); return; }
        const draft = this.edits.get(idx) ?? {}, lv = draft.skill_lv ?? g.skill_lv;
        const put = (key, value) => { this.edits.put(idx, key, value); soon(draw); this.touched(); };
        const line = (name, ...nodes) => el("div.line3", {}, el("span", {}, name), nodes);
        const wearer = this.data.heroes.find((h) => h.name === g.hero);
        texts(lv || 1);
        redrawn(() => panel, () => panel.replaceChildren(zone(
          line("等级", stepper(id("lv"), g.name + "的等级", draft.lv ?? g.lv, 1, Math.max(g.max_lv, g.lv), (n) => put("lv", n), { steps: [1, 10], ends: true })),
          g.skill_lv > 0 && line("突破", stepper(id("skill"), g.name + "的突破", lv, 1, max_weapon_skill, (n) => put("skill_lv", n), { show: (n) => "+" + n, ends: true })),
          stigma && optionRows(g, draft.options ?? g.options, id, (list) => put("options", list)),
          line("装备角色", el("div.wearer", {}, wearer && portrait("skin_portraits", wearer.art), g.hero || "没有")),
          line("锁定", el("label.switch", {}, el("input", { id: id("lock"), type: "checkbox", role: "switch", checked: locked(g), onchange: (e) => put("lock", e.target.checked) }), el("span", {}, "锁定后不会被删除"))),
          el("button.plain.small", { id: id("gone"), type: "button", disabled: Boolean(kept(g)), title: kept(g), onclick: () => { isGone = true; $("dialog").close(""); } }, "删除"))));
        if (at?.startsWith(id(""))) $(at)?.focus({ preventScroll: true });
      };
      this.showPiece = draw;
      try {
        await showThing(row, [], (redraw) => { texts = redraw; draw(); return [panel]; });
      } finally {
        // The next piece may be open by now.
        if (this.showPiece === draw) this.showPiece = null;
      }
      if (isGone && now()) await remove([now()], `删除「${row[1]}」？`);
    },
  });
}

/** Critical damage, which is useful for everybody. */
const BEST_STAT = 52;
/** The options that a stigma starts with, as many as it has places: the best one each time, as high as it gets. */
function bestOptions(id) {
  const [count, stats] = catalog.options[id] ?? [0, []], best = stats.find((s) => s[0] === BEST_STAT) ?? stats[0];
  return best ? Array.from({ length: count }, () => [best[0], best[4]]) : [];
}
function optionText(id, [stat, value]) {
  const [, name, percent] = catalog.options[id]?.[1].find((s) => s[0] === stat) ?? [stat, `属性 ${stat}`];
  return `${name}+${value}${percent ? "%" : ""}`;
}
/** Equal options in one: "暴击伤害+10% ×3". */
function optionSummary(id, options) {
  const counts = new Map();
  for (const text of options.map((o) => optionText(id, o))) counts.set(text, (counts.get(text) ?? 0) + 1);
  return [...counts].map(([text, n]) => (n > 1 ? `${text} ×${n}` : text)).join(isEn() ? ", " : "，");
}

/** The options of a stigma `g` { id, name }, which can be any of its stats, also the same one again. Nothing for one without places. */
function optionRows(g, now, id, change) {
  const [count, stats] = catalog.options[g.id] ?? [0, []], list = now.slice(0, count);
  if (!count) return null;
  // An old stigma may lack options; they are filled up as soon as something changes.
  const full = [...list, ...bestOptions(g.id).slice(list.length)];
  const lines = full.map(([stat, value], i) => {
    const row = stats.find((s) => s[0] === stat);
    const set = (option) => change(full.map((o, j) => (j === i ? option : o)));
    const names = stats.map((s) => [s[0], s[1]]);
    if (!row) names.unshift([stat, `属性 ${stat}`]);
    const values = upTo(Math.min(row?.[3] ?? value, value), Math.max(row?.[4] ?? value, value));
    return el("div.option", {},
      choice(id("stat" + i), `${g.name}的第 ${i + 1} 条属性`, names, stat, (s) => set([s, stats.find((x) => x[0] === s)[4]])),
      stepper(id("value" + i), `${g.name}的第 ${i + 1} 条数值`, value, values[0], values.at(-1), (v) => set([stat, v]), { show: (v) => `+${v}${row?.[2] ? "%" : ""}` }));
  });
  return el("div.options", {}, list.length < count && el("small", {}, "这件还缺属性，下面是建议"), lines);
}

/** The same for one that does not exist yet: `wish.options` gets what the player chooses. */
function optionPicker(g, wish) {
  const box = el("div"), draw = () => {
    const at = document.activeElement?.id;
    box.replaceChildren(optionRows(g, wish.options, (key) => "wish-" + key, (list) => { wish.options = list; soon(draw); }));
    if (at?.startsWith("wish-")) $(at)?.focus({ preventScroll: true });
  };
  draw();
  return box;
}

pages.weapons = gearPage(false, "武器", "Texture_LiveEvent_Citadel_BG");
pages.stigmata = gearPage(true, "圣痕", "Texture_LiveEvent_Yui_Background");

/** The game keeps every weapon and stigma apart, so it has no limit for one kind. */
const MOST_GEAR = 99;

const mailPage = (isMods) => ({
  title: "发送物品", scene: "Texture_LiveEvent_Yui_Background", isMods,
  cart: new Map(),
  async open(page) {
    page.append(el("div", { id: "mail-body" }, el("p.lead", {}, "正在读取…")));
    await getCatalog();
    if (pages[current] !== this) return;
    const card = (row) => thingCard(row, (r) => this.show(r));
    const sources = {}, here = (r) => isHere("things", r[0]), items = catalog.items.filter(here);
    for (const name of new Set(items.map((i) => i[4][0]))) sources[name] = () => items.filter((i) => i[4][0] === name);
    // By kind, the rarest first.
    const gear = catalog.gear.filter(here).sort((a, b) => a[5] - b[5] || b[3] - a[3] || a[0] - b[0]);
    const looks = gear.filter((g) => isLook(g[0])), weapons = gear.filter((g) => !g[4] && !isLook(g[0]));
    const tabAppear = tr("外观", "Appearance"), tabWeapon = tr("武器", "Weapons"), tabStigma = tr("圣痕", "Stigmata"), tabUnused = tr("未实装", "Unreleased");
    if (looks.length) {
      const others = sources[tabAppear] ?? (() => []);
      sources[tabAppear] = () => [...others(), ...looks];
    }
    if (weapons.length) sources[tabWeapon] = () => weapons;
    // Almost every set has one rarity only, so the rarity comes first here.
    if (gear.some((g) => g[4])) sources[tabStigma] = () => gear.filter((g) => g[4]).sort((a, b) => b[3] - a[3] || !a[6] - !b[6]);
    if (!isMods) sources[tabUnused] = () => [...catalog.unused_items, ...catalog.unused_gear];
    if (!Object.keys(sources).length) return $("mail-body").replaceChildren(el("p.lead", {}, "打开的 Mod 里没有物品"));
    const steps = (tab) => {
      if (tab === tabUnused) return [(r) => (isGear(r) ? tr("武器与圣痕", "Weapons & Stigmata") : r[4][1])];
      const grade = (g) => catalog.grades[g[3] - 1];
      if (tab === tabWeapon) return [(g) => catalog.kinds[g[5]], grade];
      return tab === tabStigma ? [grade, (g) => g[6] || tr("没有套装", "No Set")] : [(i) => (isGear(i) ? tabWeapon : i[4][1]), (i) => i[4][2]];
    };
    // What is not in the game is only found in its own tab, so that nobody sends it by mistake.
    const isWide = (tab) => tab !== tabUnused;
    const list = browser(sources, card, { steps, isWide, note: (tab) => tab === tabUnused && unusedNote() });
    $("line").append(el("div.bar", {}, list.search));
    const field = (name, node) => el("label.field", {}, el("small", {}, name), node);
    const title = el("input", { value: tr("启动器的礼物", "Launcher Gift"), maxLength: 30 }), body = el("textarea", { value: tr("由启动器发送。", "Sent from HorizonWalkerPS Launcher."), maxLength: 300, rows: 2 });
    const wealth = { gold: 0, cash_free: 0 };
    const purses = isMods ? [] : Object.keys(wealth).map((key) => [MONEY[key][0], moneyInput(key, 0, catalog.max_amount, (v) => { wealth[key] = v; })]);
    const send = async () => {
      const lines = [...this.cart.values()];
      if ([wealth.gold, wealth.cash_free, ...lines.map((l) => l.count)].some((n) => Number.isNaN(n) || n === null)) throw new Error("有数量没填对，请检查红框的地方");
      const pick = (kind) => lines.filter((l) => l.kind === kind).map((l) => (kind === "gear" ? { id: l.id, count: l.count, skill_lv: l.lv, options: l.options ?? [] } : [l.id, l.count]));
      const done = await call("mail", { title: title.value, body: body.value, ...wealth, items: pick("items"), gear: pick("gear") });
      this.cart.clear();
      this.drawCart();
      for (const [, purse] of purses) purse.set(0);
      return done;
    };
    $("mail-body").replaceChildren(el("div.mail", {}, list.node,
      el("aside.box", {}, field("标题", title), field("内容", body), purses.map(([name, purse]) => el("div.field", {}, el("small", {}, name), purse)),
        el("small", {}, "附带的物品"), el("div", { id: "cart", style: "margin:.4rem 0 1rem" }), button("go", "发送邮件", send))));
    this.drawCart();
  },
  /** Everything about one thing, how many of it go into the mail, and with which options. */
  async show(row) {
    const [id, name] = row, kind = isGear(row) ? "gear" : "items", key = kind + id, line = this.cart.get(key);
    const max = isGear(row) ? MOST_GEAR : row[8];
    const isFull = !line && this.cart.size >= catalog.max_mail_lines;
    const wish = { lv: line?.lv || 1, count: Math.min(max, line?.count || 1), options: line?.options ?? bestOptions(id) };
    const extra = (redraw) => [
      wish.options.length > 0 && part("副属性", optionPicker({ id, name }, wish)),
      ...amounts(row, wish, max, line ? "邮件里的数量" : "加入数量", redraw),
      max <= 1 && el("p.lead", {}, tr(`${catalog.links.costumes[id] ? "服装" : "这件物品"}每封邮件只能放 1 件。`, `${catalog.links.costumes[id] ? "Costumes" : "This item"} are limited to 1 per mail.`)),
      isFull && el("p.notice", {}, tr(`一封邮件最多附带 ${catalog.max_mail_lines} 种物品，已经放满了。请先发送，或从右侧拿掉一些。`, `Mail attachment limit (${catalog.max_mail_lines} items) reached. Send now or remove items from the right panel.`)),
    ].filter(Boolean);
    const chosen = await showThing(row, [[line ? (mostSkill(row) > 1 || wish.options.length ? "更新" : "更新数量") : "加入邮件", "go", , { disabled: isFull }]], extra);
    if (chosen < 0) return;
    this.cart.set(key, { kind, id, name, max, ...wish });
    this.drawCart();
    const gear = [...this.cart.values()].reduce((n, l) => n + (l.kind === "gear" ? l.count || 0 : 0), 0);
    if (gear > catalog.max_gear) toast(tr(`一封邮件最多附带 ${catalog.max_gear} 件武器和圣痕，现在有 ${gear} 件`, `A single mail can hold up to ${catalog.max_gear} weapons/stigmata (currently ${gear}).`), true);
  },
  drawCart() {
    if (!$("cart")) return;
    const lines = [...this.cart].map(([key, line]) => el("div.line", {}, el("span", {}, line.lv > 1 ? `${line.name} +${line.lv}` : line.name, line.options?.length > 0 && el("small", {}, optionSummary(line.id, line.options))),
      amountInput(line.count, line.max, (v) => { line.count = v; }, { min: 1, "aria-label": line.name + "的数量" }),
      el("button.plain", { type: "button", "aria-label": "移除" + line.name, onclick: () => { this.cart.delete(key); this.drawCart(); } }, "×")));
    $("cart").replaceChildren(...(lines.length ? lines : [el("span.lead", {}, "点物品就能加进来")]));
  },
});
pages.mail = mailPage(false);

Object.assign(pages, {
  "mod-heroes": heroPage(true),
  "mod-weapons": gearPage(false, "武器", "Texture_LiveEvent_Citadel_BG", true),
  "mod-stigmata": gearPage(true, "圣痕", "Texture_LiveEvent_Yui_Background", true),
  "mod-items": itemPage(true),
  "mod-mail": mailPage(true),
});
/** Whether the mods that are on bring anything for such a page. */
const MOD_PAGES = {
  mods: () => true,
  "mod-heroes": () => catalog.mod_skins || Object.keys(catalog.heroes).some((id) => isOfMod("heroes", id)),
  "mod-weapons": () => modRows(catalog.gear).some((g) => !g[4]),
  "mod-stigmata": () => modRows(catalog.gear).some((g) => g[4]),
  "mod-items": () => modRows(catalog.items).length > 0,
  "mod-mail": () => modRows([...catalog.gear, ...catalog.items]).length > 0,
};

pages.play = {
  title: "玩法", scene: "LiveEvent_Lalina_BG",
  open(page) {
    page.append(el("h1", {}, "玩法"), el("p.lead", {}, "这些设置会改变原版的规则。"), el("div", { id: "play-body" }));
    this.refresh();
  },
  refresh() {
    if (!status || !$("play-body")) return;
    const rate = status.config.ex_rate;
    if (this.shown === rate && $("play-body").childElementCount) return;
    this.shown = rate;
    const set = (ex_rate) => () => call("config", { ...status.config, ex_rate });
    $("play-body").replaceChildren(
      el("div.box", {}, "EX 级角色和武器的抽取概率", el("small", {}, "立即生效，游戏里显示的概率数字不会变。保底照常，佣兵不受影响。"),
        el("div.buttons", { style: "margin-top:.8rem" }, [1, 2, 3, 5, 10].map((n) => button((n === rate ? "go" : "plain") + ".small", n === 1 ? "原版" : `${n} 倍`, set(n))))),
      el("div.box", { style: "margin-top:.6rem" }, "免费商店", el("small", {}, "原来要用真钱买的礼包全部免费，一直开启。本地游戏没有付费功能。")));
  },
};

pages.launcher = {
  title: "启动器", scene: "LiveEvent_Lalina_BG",
  open(page) {
    page.append(el("h1", {}, "启动器设置"), el("p.lead", {}, "改动会马上保存。和游戏有关的，下次开始游戏时生效。"), el("div", { id: "set-body" }));
    this.shown = null;
    this.refresh();
  },
  refresh() {
    if (!status || !$("set-body")) return;
    const { config, patch_installed, game, problem } = status;
    const key = JSON.stringify([config, patch_installed, game, problem, locked()]);
    const patchText = game === "blocked" || game === "missing"
      ? problem || "请先选择游戏所在的文件夹。"
      : patch_installed ? "已安装。想连官方服务器时，先移除补丁。" : "没有安装。开始游戏时会自动装好。";
    if (this.shown === key) return;
    this.shown = key;
    const toggle = (name, title, text) =>
      el("label.row.pick", {}, el("div", { style: "display:flex;gap:.8rem" }, configBox(name), el("div", {}, title, el("small", {}, text))));
    const find = async () => {
      const { path } = await call("find-game", {});
      return call("config", { ...status.config, game_dir: path });
    };
    $("set-body").replaceChildren(
      el("h3.divider", {}, "游戏"),
      el("div.row", {}, el("div", {}, "游戏位置", el("small", {}, config.game_dir || "还没有设置"), locked() && el("small", {}, "退出游戏后可更换游戏位置。")),
        el("div.buttons", {}, button("plain.small", "自动查找", find, { disabled: locked() }), button("plain.small", "手动选择", chooseGame, { disabled: locked() }))),
      el("div.row", {}, el("div", {}, "游戏补丁", el("small", {}, patchText)),
        el("div.buttons", {}, removePatch("plain.small"))),
      el("h3.divider", {}, "登录和修复"),
      toggle("auto_guest_login", "自动登录", "打开游戏后不用再选登录方式。"),
      toggle("chat_scroll_fix", "修复聊天滚动", "修正轻语聊天里消息显示不全的问题。"),
      el("h3.divider", {}, "窗口"),
      el("div.row", {}, el("div", {}, "点关闭按钮时", el("small", {}, "缩小到托盘后，启动器在时钟旁边继续运行，游戏不会断线。")), configBox("on_close", ON_CLOSE)),
      el("h3.divider", {}, "版本与更新"),
      toggle("check_updates_on_startup", "启动时自动检查更新", "打开启动器时检查 GitHub 是否有新版本。只读取公开版本信息，不发送任何个人数据。"),
      el("div.row", { id: "update-row" }),
      el("h3.divider", {}, "高级"),
      ...(status.safe_mode ? [el("p.lead", {}, "安全模式暂停 HWMI，下次正常启动游戏时恢复原设置。")]
        : [
          toggle("hwmi_require_admin", "HWMI 以管理员权限运行", "一般不用开。只有当你平时用管理员身份运行 Steam 或游戏时才需要打开。"),
        ]));
    this.drawUpdate();
  },
  drawUpdate() {
    const row = $("update-row");
    if (!row || !status) return;
    let detail = status.offline ? "当前为离线模式，已停用在线更新检查。" : "点击右侧按钮检查 GitHub 最新版本。";
    let tone = "";
    if (updateChecking) {
      detail = "正在连接 GitHub 检查最新版本…";
    } else if (updateInfo) {
      detail = updateInfo.message;
      if (updateInfo.state === "update_available") tone = ".note";
      else if (updateInfo.state === "up_to_date") tone = ".good";
      else if (updateInfo.state === "error") tone = ".bad-text";
    }
    row.replaceChildren(
      el("div", {}, `当前版本 v${status.version}`, el("small" + tone, { id: "update-status-text" }, detail)),
      el("div.buttons", {},
        updateInfo?.state === "update_available" && el("button.go.small", { type: "button", onclick: () => showUpdateDialog() }, `查看 v${updateInfo.latest}`),
        el("button.plain.small", {
          id: "check-update-btn",
          type: "button",
          disabled: updateChecking,
          onclick: () => checkUpdates(true, false),
        }, updateChecking ? "检查中…" : "检查更新"),
        el("button.plain.small", {
          type: "button",
          onclick: () => openProjectPage("releases"),
        }, "GitHub 发布页")));
  },
};

/** Both formats are local, filtered text. */
async function exportLog() {
  const note = el("textarea", { rows: 4, maxLength: 2000, placeholder: "例如：打开背包时闪退，每次都会。不写也可以。", "aria-label": "发生了什么" });
  const full = el("input", { id: "log-full", type: "checkbox" });
  const body = [
    el("p", {}, "报告只保存在本机，包含检查结果、版本和日志摘录。会隐藏识别出的账号、令牌和个人路径。请勿填写密码，分享前请自行检查内容。"),
    el("div.row", { style: "margin:1rem 0" }, el("div", {}, el("label", { htmlFor: "log-full" }, "导出扩展日志（ZIP）", el("small", {}, "保留更长的日志片段。两种格式都不包含存档、原始日志附件或内存转储。"))), el("label.switch", {}, full)),
    el("p", { style: "margin-bottom:.4rem" }, "发生了什么？"),
  ];
  if ((await choose("导出错误日志", body, [["导出", "go"]], note)) === 0) return call("report", { note: note.value, is_full: full.checked });
}

const FAQ = [
  ["点了开始游戏，游戏没出现", "先看看 Steam 是不是弹出了窗口，比如登录、云存档或更新。处理完再点一次开始。"],
  ["提示缺少 version.dll", "核对启动器安装包是否完整，从原安装包重新解压。不要改动系统目录中的同名文件。"],
  ["提示拒绝访问或文件被占用", "退出游戏，按提示的完整路径检查只读属性、目录权限。可用资源监视器搜索关联句柄，正常退出对应程序后重试。若仍失败，可重启后再试，并按失败时间和路径核对系统防护记录。不要强删文件。"],
  ["提示游戏已更新", "新版本需要先检查才能保证存档安全。请等待新版启动器，存档不受影响。"],
  ["想玩官方服务器", "先退出游戏，再到“启动器”页面点“移除补丁，还原游戏”。本地存档会保留。"],
  ["改了存档后想反悔", "到“存档”页面，找到“修改之前”那份备份，点“换成这份”。"],
];

pages.help = {
  title: "检查与修复", scene: "LiveEvent_Lalina_BG",
  open(page) {
    const summary = el("div.check-counts", { role: "status" });
    const checks = el("div", { id: "checks" });
    const result = el("p.notice", { role: "status", hidden: true });
    const log = el("pre", { id: "log" });
    const backup = el("div");
    const tools = el("fieldset.repair", { "aria-label": "本地检查与修复" });
    const show = (message, failed = false) => {
      result.hidden = !message;
      result.classList.toggle("bad", failed);
      result.textContent = trUi(message);
    };
    const readChecks = async () => {
      summary.textContent = trUi("正在检查…");
      checks.replaceChildren();
      try {
        const all = await call("checks");
        const groups = [["bad", "bad-text", "异常"], ["note", "note", "留意"], ["good", "good", "正常"]];
        summary.replaceChildren();
        for (const [level, color, label] of groups) {
          const rows = all.filter((c) => c.level === level);
          summary.append(el("span." + (rows.length ? color : "muted"), {}, trUi(label) + " " + rows.length));
          for (const c of rows) checks.append(el("div.check-item", {},
            el("span." + color, {}, label), el("div", {}, c.title, el("small", {}, c.text))));
        }
      } catch (e) {
        summary.textContent = trUi("检查未完成");
        checks.append(el("p.bad-text", {}, e.message + tr("。请重新检查。", ". Please recheck.")));
      }
    };
    const readLog = async () => {
      try {
        log.textContent = (await call("log")).join("\n") || trUi("还没有记录");
        log.scrollTop = log.scrollHeight;
      } catch (e) {
        log.textContent = tr("读取记录失败，请刷新记录。\n", "Failed to read logs. Try refreshing.\n") + e.message;
      }
    };
    const restore = async (lists, save) => {
      const mods = await modsOf(save);
      if (!tools.isConnected) return;
      const yes = await ask("恢复这份备份？", [
        el("p", {}, titleOf(save) + " · " + when(save.time_ms)),
        el("div.repair-files", {},
          el("small", {}, "读取备份"), lists.backup_dir + "\\" + save.file,
          el("small", {}, "先保存当前进度（文件名按时间生成）"), lists.backup_dir + "\\before_restore_*.db",
          el("small", {}, "再替换当前存档"), lists.save_path),
        el("p", {}, "恢复后如需撤销，选择“更换存档之前”的备份。"), mods,
      ], "确认恢复", { danger: true });
      if (yes) return call("restore", { file: save.file, selected: [save.time_ms, save.size] });
    };
    const readBackups = async () => {
      if (status?.safe_mode) {
        backup.textContent = trUi("安全模式仅使用临时副本。请返回正常模式再恢复备份。");
        return;
      }
      try {
        const lists = await call("saves");
        if (!lists.backups.length) {
          backup.textContent = trUi("还没有备份。可先到“存档”页备份当前进度。");
          return;
        }
        const pick = el("select", { "aria-label": "选择备份" }, lists.backups.map((save) =>
          el("option", { disabled: !save.info }, (save.info ? "" : tr("无法读取 · ", "Unreadable · ")) + titleOf(save) + " · " + when(save.time_ms))));
        const usable = lists.backups.some((save) => save.info);
        backup.replaceChildren(pick, usable
          ? button("plain.small", "恢复备份", () => run(() => restore(lists, lists.backups[pick.selectedIndex])))
          : el("small.bad-text", {}, "备份均无法读取。请保留原文件并检查权限。"));
      } catch (e) {
        backup.replaceChildren(el("p.bad-text", {}, tr("备份列表读取失败。请重新检查。", "Failed to load backups. Please recheck. ") + e.message));
      }
    };
    const inspect = () => Promise.all([readChecks(), readBackups(), readLog()]);
    const run = async (action) => {
      if (tools.disabled) return;
      tools.disabled = true;
      try {
        show("");
        if (action) {
          if (locked()) throw new Error("请先退出游戏，再进行修复或恢复。");
          const done = await action();
          if (!done) return;
          show(done.message);
        }
        await inspect();
      } catch (e) {
        show(e.message, true);
        await inspect();
      } finally {
        tools.disabled = false;
      }
    };
    const repair = async () => {
      const files = await call("repair-plan");
      if (!tools.isConnected) return;
      if (!files.length) return { message: "补丁与当前设置一致，无需修改。" };
      const yes = await ask("确认修复补丁？", [
        el("p", {}, "将修改以下文件。不会启动游戏或改动存档。"),
        el("div.repair-files", {}, files.map((f) => [
          el("small", {}, f.before ? "更新" : "新建"), el("b", {}, f.path.split("\\").pop()), el("div", {}, f.path),
        ])),
        el("p", {}, "安装期间会临时保存恢复包和校验记录。失败时会尝试还原。"),
      ], "确认修复");
      if (yes) return call("repair-patch", files);
    };
    const patch = button("plain.small", "预览修复", () => run(async () => {
      try {
        const done = await repair();
        if (done) patch.textContent = trUi("预览修复");
        return done;
      } catch (e) {
        patch.textContent = trUi("重试修复");
        throw e;
      }
    }));
    const section = (icon, title, ...content) => el("div.repair-section", {},
      el("b", {}, drawing(icon), title), ...content);
    tools.append(
      el("div.repair-head", {}, el("h1", {}, this.title), button("go", "重新检查", () => run())),
      result,
      el("div.repair-grid", {},
        el("div.box", {}, el("div.repair-head", {}, el("b", {}, "本机检查"), summary), checks),
        el("div.box", {},
          section("gear", "游戏补丁", el("small", {}, "先查看文件清单，确认后再安装或更新。"), patch),
          section("save", "存档恢复", backup),
          section("mods", "安全模式", el("small", {}, "暂停 Mod，用临时存档排查启动问题。"), modeButton("plain.small")),
          section("help", "本地诊断", el("small", {}, "可在下方查看运行记录，或导出到本机。"), button("plain.small", "导出错误日志", exportLog)))));
    page.append(tools,
      el("h3", {}, "常见问题"), ...FAQ.map(([q, a]) => el("details.box", {}, el("summary", {}, q), el("p", {}, a))),
      el("h3", {}, "运行记录"), log, el("div.buttons", { style: "margin-top:.6rem" }, button("plain.small", "刷新记录", readLog)));
    run();
  },
};

// ---- frame ----

/** The groups of the bar on the left. The pages of one group are tabs on top. */
const MENU = [
  { name: "主页", icon: "home", pages: ["home"] },
  { name: "存档", icon: "save", pages: ["saves"] },
  { name: "活动", icon: "event", pages: ["events"] },
  { name: "修改", icon: "edit", pages: ["quick", "heroes", "weapons", "stigmata", "items"] },
  { name: "邮件", icon: "mail", pages: ["mail"] },
];
const MODS = { name: "Mod", pages: Object.keys(MOD_PAGES), isUseful: (key) => key === "mods" || (catalog && MOD_PAGES[key]()) };
const SETTINGS = { name: "设置", pages: ["play", "launcher", "help"] };

/** The pages of a group that have something to show. */
const usefulPages = (group) => group.pages.filter(group.isUseful ?? (() => true));
/** A group opens where the player left it. */
const openGroup = (group) => go(usefulPages(group).includes(group.last) ? group.last : group.pages[0]);

function applyStaticChrome() {
  document.documentElement.lang = isEn() ? "en" : "zh-CN";
  document.title = trUi("地平线行者 启动器");
  $("menu")?.setAttribute("aria-label", trUi("页面"));
  $("tabs")?.setAttribute("aria-label", trUi("分页"));
  const gear = $("gear");
  if (gear) {
    gear.title = trUi("设置");
    gear.setAttribute("aria-label", trUi("设置"));
  }
  document.querySelector('[data-do="minimize"]')?.setAttribute("aria-label", trUi("最小化"));
  document.querySelector('[data-do="close"]')?.setAttribute("aria-label", trUi("关闭"));
  const offline = $("offline");
  if (offline) offline.textContent = trUi("本地服务没有响应。请关闭启动器再重新打开，存档不受影响。");
  const safePill = $("safe-mode");
  if (safePill) {
    safePill.textContent = trUi("安全模式 · 临时存档，进度不回写");
    safePill.title = trUi(safeNote);
  }
  document.querySelectorAll("#lang-switch button[data-lang]").forEach((btn) => {
    btn.setAttribute("aria-pressed", String(btn.dataset.lang === currentLang));
  });
}

async function switchLanguage(next) {
  if (next !== "zh" && next !== "en") return;
  if (next === currentLang) return;
  currentLang = next;
  try { localStorage.setItem("hwps_lang", next); } catch { /* ignore storage errors */ }
  catalog = null;
  catalogLang = null;
  applyStaticChrome();
  try {
    await call("language", { lang: next });
  } catch (e) {
    toast(e.message, true);
  }
  drawMenu();
  await refresh();
  renderUpdatePill();
  if (updateInfo) checkUpdates(false, true);
  $("notices").replaceChildren(...(status?.notices ?? []).map((text) => el("p.notice", {}, text)));
  await go(current);
}

function setupLanguageSwitch() {
  document.querySelectorAll("#lang-switch button[data-lang]").forEach((btn) => {
    btn.onclick = () => switchLanguage(btn.dataset.lang);
  });
  applyStaticChrome();
}

function drawMenu() {
  for (const group of MENU)
    group.button = el("button", { type: "button", onclick: () => openGroup(group) }, drawing(group.icon), group.name);
  SETTINGS.button = $("gear");
  SETTINGS.button.replaceChildren(drawing("gear"));
  SETTINGS.button.onclick = () => openGroup(SETTINGS);
  const logo = el("img", { alt: "", src: "/ui/icon.ico", onerror: () => { logo.hidden = true; } });
  $("menu").replaceChildren(logo, ...MENU.map((g) => g.button), el("hr"),
    MODS.button = el("button", { type: "button", onclick: () => openGroup(MODS) }, drawing("mods"), MODS.name));
}

function markMenu() {
  for (const group of [...MENU, MODS, SETTINGS]) {
    const isOpen = group.pages.includes(current);
    isOpen ? group.button.setAttribute("aria-current", "true") : group.button.removeAttribute("aria-current");
    if (!isOpen) continue;
    group.last = current;
    const shown = usefulPages(group);
    $("tabs").replaceChildren(...(shown.length < 2 ? [] : shown.map((key) => {
      const tab = el("button", { type: "button", onclick: () => go(key) }, pages[key].title);
      if (key === current) tab.setAttribute("aria-current", "page");
      return tab;
    })));
  }
}

async function go(key) {
  if (!(await (pages[current].mayLeave?.() ?? true))) return;
  try {
    await fade(() => $("page"), async () => {
      current = key;
      markMenu();
      document.body.dataset.page = key;
      document.body.style.setProperty("--scene", pages[key].scene ? `url("/assets/live_event_banners/${pages[key].scene}.png")` : "none");
      document.querySelector("main").scrollTop = 0;
      $("page").replaceChildren();
      $("line").replaceChildren();
      await pages[key].open($("page"));
    });
  } catch (e) {
    toast(e.message, true);
  }
}

/** The home page has a place of its own for it. */
function showProgress(isBusy = Boolean(status.progress)) {
  $("preparing").hidden = !isBusy || current === "home";
  $("preparing").textContent = isBusy ? tr(`${preparing()}，请稍等…`, `${preparing()}, please wait...`) : "";
}

async function refresh() {
  try {
    status = await call("status");
    if (status.safe_mode && !$("safe-mode")) {
      $("bar").prepend(el("span", { id: "safe-mode", role: "status", title: safeNote }, "安全模式 · 临时存档，进度不回写"));
    }
    $("offline").hidden = true;
    showProgress();
  } catch {
    $("offline").hidden = false;
    return;
  }
  // A page with a mistake must not stop the others from being updated.
  try { pages[current].refresh?.(); } catch (e) { console.error(e); }
}

const ON_CLOSE = { ask: "每次询问", tray: "缩小到托盘", exit: "退出启动器" };

/** Closes the launcher or hides it beside the clock, after the question that is due. `isExit`: the player chose to exit in the tray. */
async function leaveLauncher(isExit) {
  const tell = (what) => window.ipc.postMessage(what);
  tell("asking");
  if (leaveLauncher.isBusy) return tell("open");
  leaveLauncher.isBusy = true;
  try {
    // While the launcher is hidden nobody keeps the status up to date.
    await refresh();
    // What could not be saved is told first; the next try closes.
    if ((await pages[current].settle?.()) === false) return tell("open");
    const wish = isExit ? "exit" : status?.config.on_close ?? "ask";
    if (wish === "tray") return tell("hide");
    if (wish === "exit" && !locked()) return tell("exit");
    tell("open");
    if ($("dialog").open) {
      const isGone = new Promise((done) => $("dialog").addEventListener("close", done, { once: true }));
      $("dialog").close("");
      await isGone;
    }
    const box = wish === "ask" && el("input", { type: "checkbox" });
    const body = [
      locked() && el("p.notice", {}, "游戏还在运行。退出启动器后，游戏会断开连接。"),
      el("p.lead", {}, "缩小到托盘后，启动器在屏幕右下角的时钟旁边继续运行。"),
      box && el("label.pick", {}, box, el("div", {}, "不再提示", el("small", {}, "记住这次的选择，以后可以在设置里改。"))),
    ];
    const ways = [["exit", "退出启动器"], ["tray", "缩小到托盘"]];
    if (locked()) ways.reverse();
    const chosen = ways[await choose("关闭启动器？", body, ways.map(([, text], i) => [text, i ? "plain" : "go"]))]?.[0];
    if (!chosen) return;
    if (box?.checked) await call("config", { ...status.config, on_close: chosen }).catch((e) => toast(e.message, true));
    tell(chosen === "tray" ? "hide" : "exit");
  } finally {
    leaveLauncher.isBusy = false;
  }
}

/** Tab only goes from text to text. The launcher is made for the mouse, a frame around some button would look like a mistake. */
function onTab(e) {
  if (e.key !== "Tab" || e.ctrlKey || e.altKey) return;
  e.preventDefault();
  const fields = [...($("dialog").open ? $("dialog") : document).querySelectorAll("input:not([type=checkbox]), textarea, select")]
    .filter((field) => !field.disabled && field.checkVisibility());
  const at = fields.indexOf(document.activeElement);
  if (!fields.length || (at < 0 && !$("dialog").open)) return;
  const next = at < 0 ? fields[0] : fields[(at + (e.shiftKey ? -1 : 1) + fields.length) % fields.length];
  next.focus();
  next.select?.();
}

/** The buttons of the window. In a browser there is no window to control. */
function windowFrame() {
  if (!window.ipc) return;
  const tell = (what) => window.ipc.postMessage(what);
  $("bar-buttons").hidden = false;
  // An open dialog takes all clicks, so the place counts and not the target: the window must always close.
  document.addEventListener("click", (e) => {
    const chosen = [...document.querySelectorAll("[data-do]")].find((b) => {
      const r = b.getBoundingClientRect();
      return e.detail ? e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom : b === e.target;
    });
    if (chosen) tell(chosen.dataset.do);
  });
  // The window covers the taskbar. It comes when the mouse touches the bottom, and goes when the mouse is back on the page.
  // Lock --app-h across the 2px taskbar reveal so nothing on the page jumps or reflows.
  let showsTaskbar = false, lockedHeight = 0, unlockTimer = 0;
  const unlockHeight = () => {
    clearTimeout(unlockTimer);
    unlockTimer = 0;
    lockedHeight = 0;
    document.documentElement.style.removeProperty("--app-h");
  };
  addEventListener("resize", () => {
    if (!lockedHeight) return;
    if (Math.abs(innerHeight - lockedHeight) > 12 || (!showsTaskbar && innerHeight >= lockedHeight)) unlockHeight();
  });
  document.addEventListener("mousemove", (e) => {
    const isLow = e.clientY >= innerHeight - (showsTaskbar ? 24 : 2);
    if (isLow === showsTaskbar) return;
    showsTaskbar = isLow;
    if (isLow) {
      clearTimeout(unlockTimer);
      if (!lockedHeight) {
        lockedHeight = innerHeight;
        document.documentElement.style.setProperty("--app-h", `${lockedHeight}px`);
      }
      tell("show-taskbar");
    } else {
      tell("hide-taskbar");
      clearTimeout(unlockTimer);
      unlockTimer = setTimeout(unlockHeight, 220);
    }
  });
  tell("ready");
}

async function begin() {
  document.addEventListener("keydown", onTab);
  windowFrame();
  setupLanguageSwitch();
  drawMenu();
  await refresh();
  const savedLang = status?.config?.language;
  if ((savedLang === "en" || savedLang === "zh") && savedLang !== currentLang) {
    currentLang = savedLang;
    try { localStorage.setItem("hwps_lang", savedLang); } catch { /* ignore */ }
    applyStaticChrome();
    drawMenu();
    await refresh();
  }
  $("notices").replaceChildren(...(status?.notices ?? []).map((text) => el("p.notice", {}, text)));
  await go("home");
  if (status && !status.offline && status.config?.check_updates_on_startup !== false) {
    checkUpdates(false, true);
  }
  // One question at a time, so a slow answer never piles up.
  for (;;) {
    await new Promise((next) => setTimeout(next, status?.progress ? 300 : 2000));
    if (!document.hidden) await refresh();
  }
}

begin();
