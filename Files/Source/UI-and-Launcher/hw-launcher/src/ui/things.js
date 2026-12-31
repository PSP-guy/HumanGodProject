"use strict";
// Items, weapons and stigmata: their names, cards and dialogs, and how they are found. Uses the helpers of app.js.

/** Items and gear are told apart by the mark of a stigma, which only gear has. */
const isGear = (row) => typeof row[4] === "boolean";
/** A weapon that is only there to be looked at. It is too weak to stand among the others. */
const isLook = (id) => catalog.links.weapon_looks.includes(id);
/** Folder and file names for `icon`; the large one falls back to the small one. */
const pictureOf = (row, isLarge) => {
  const folder = isGear(row) ? (row[4] ? "stigma_art" : "weapon_art") : "item_icons";
  return isLarge ? ["item_art", row[2], `${folder}/${row[2]}`] : [folder, row[2], `item_art/${row[2]}`];
};

/** The row of an item, weapon or stigma; their numbers never meet. */
function thing(id) {
  // Mods change the catalog.
  if (thing.from !== catalog) {
    thing.from = catalog;
    thing.all = new Map([...catalog.unused_items, ...catalog.unused_gear, ...catalog.items, ...catalog.gear].map((r) => [r[0], r]));
  }
  return thing.all.get(Number(id));
}
const heroOf = (id) => catalog.heroes[id] ?? [tr(`角色 ${id}`, `Vanguard ${id}`), ""];

// ---- names ----

const wordsZh = globalThis.Intl?.Segmenter && new Intl.Segmenter("zh", { granularity: "word" });
const wordsEn = globalThis.Intl?.Segmenter && new Intl.Segmenter("en", { granularity: "word" });
/** Text that breaks between words only. */
const breakable = (text) => {
  const seg = isEn() ? wordsEn : wordsZh;
  return seg ? [...seg.segment(text)].flatMap(({ segment }, i) => (i ? [el("wbr"), segment] : segment)) : text;
};

/** A long name in lines that make sense: first after a sign that parts it, then between words. A subtitle at the end gets a line of its own. */
function nameNodes(name) {
  const [, main, , sub, whom] = /^(.+?)\s*(【(.+)】|（(for .+)）)$/.exec(name) ?? [, name];
  const parts = main.split(/(?<=[·：:])\s*|(?<= - )/).map((part) => el("span.part", {}, breakable(part)));
  return [...parts, (sub ?? whom) && el("small", {}, breakable(sub ?? whom))].filter(Boolean);
}

// ---- cards ----

const face = (id, look = "") => {
  const [name, art] = heroOf(id);
  return Object.assign(portrait("skin_portraits", art), { className: "face" + look, title: name, alt: name });
};

const isGift = (row) => !isGear(row) && (row[4][1] === "礼物" || row[4][1] === "Gifts");
const MOST_FACES = 5;

/** What is worth knowing before a click: who likes a gift, whose weapon it is, where a token belongs. */
function hint(row) {
  const { fans, own_weapons, origins } = catalog.links;
  if (isGear(row)) return own_weapons[row[0]] && el("div.faces", {}, face(own_weapons[row[0]]), el("small", {}, heroOf(own_weapons[row[0]])[0]));
  if (isGift(row)) {
    const [loved, liked] = fans[row[0]] ?? [[], []], all = [...loved.map((h) => face(h, " loved")), ...liked.map((h) => face(h))];
    if (!all.length) return el("small", {}, "所有护卫效果相同");
    const shown = all.length > MOST_FACES ? MOST_FACES - 1 : all.length;
    return el("div.faces", {}, all.slice(0, shown), all.length > shown && el("small", {}, `+${all.length - shown}`));
  }
  return origins[row[0]]?.[1].map((line) => el("small", {}, breakable(line)));
}

const thingCard = (row, open) => el("button.item", { type: "button", onclick: () => open(row) },
  icon(...pictureOf(row)), el("span.title", {}, nameNodes(row[1])), hint(row));

// ---- the dialog ----

const part = (title, ...content) => el("section", {}, el("h3", {}, title), content);
const person = (id, look = "") => el("span.person", {}, face(id, look), heroOf(id)[0]);

/** The parts about heroes and events that a thing has beside its texts. */
function links(row) {
  const { fans, own_weapons, origins } = catalog.links, [id] = row;
  if (isGear(row)) return own_weapons[id] ? [part("专属护卫", person(own_weapons[id]))] : [];
  if (isGift(row)) {
    const [loved, liked] = fans[id] ?? [[], []], [points, [like, love]] = catalog.gift_points, base = points[row[3] - 1] ?? 0;
    const line = (name, value, heroes) => el("div.fans", {}, el("b", {}, name, el("small", {}, `好感 +${value}`)), el("div", {}, heroes));
    return [part("谁喜欢", loved.length > 0 && line("最爱", base + love, loved.map((h) => person(h, " loved"))),
      liked.length > 0 && line("喜欢", base + like, liked.map((h) => person(h))),
      line(loved.length + liked.length ? "其他护卫" : "所有护卫", base, []))];
  }
  const origin = origins[id];
  return origin ? [part(origin[0], origin[2].length
    ? origin[2].map(([name, date]) => el("div.from", {}, el("span", {}, name), el("small", {}, date && day(date))))
    : el("p.rich", {}, origin[1].join("")))] : [];
}

const mostSkill = (row) => (isGear(row) && catalog.weapon_skills[row[0]]) || 1;
/** How much of a thing is wanted, and at which level: `wish` is { lv, count } and gets what the player chooses. */
function amounts(row, wish, max, title, redraw) {
  const best = mostSkill(row);
  redraw(wish.lv);
  return [
    best > 1 && part("突破", counter("突破", wish.lv, 1, best, [[1, "1"]], (n) => { wish.lv = n; redraw(n || 1); }, { ends: true, sign: "+" })),
    max > 1 && part(title, counter(title, wish.count, 1, max, [[1, "1"], [10, "10"]], (n) => { wish.count = n; }, { ends: true })),
  ].filter(Boolean);
}

/** Links, use and story; the numbers belong to the level `lv`. */
function textsOf(row, lv = 1, around = links(row)) {
  const story = row[isGear(row) ? 8 : 7];
  const use = isGear(row) ? row[7].map(([title, text]) => [el("b", {}, title), text && rich(text, lv)]) : row[6] ? [rich(row[6])] : [];
  if (isGear(row) && !use.length) {
    use.push(el("p.rich", {}, tr(`没有${row[4] ? "套装" : "特殊"}效果，只加属性。`, `No ${row[4] ? "set" : "special"} effect; stats only.`)));
  }
  return [...around, use.length > 0 && part(isGear(row) ? "效果" : "物品介绍", use), story && part("物品背景", el("p.rich", {}, story))].filter(Boolean);
}

const isBox = (id) => Boolean(catalog.boxes[id]);
/** What comes out of a box. One that only holds another box stands for that one. */
function unpack(id) {
  let box = catalog.boxes[id];
  for (const seen = new Set([id]); box.goods.length === 1; ) {
    const [kind, inner, count] = box.goods[0];
    if (kind !== "item" || count !== 1 || !isBox(inner) || seen.has(inner)) break;
    seen.add(inner);
    box = catalog.boxes[inner];
  }
  return box;
}

const MONEY_ART = { gold: "UI_Icon_itemGold", cash_free: "UI_Item_Icon_Cash01", cash: "UI_Item_Icon_Cash01" };
/** Picture and name of one line of goods, and whether there is more to tell about it. */
function ware([kind, id]) {
  if (kind === "hero") return { name: heroOf(id)[0], picture: face(id), more: true };
  if (kind === "accessory") {
    const [name, file] = catalog.links.accessories[id] ?? [`饰品 ${id}`];
    return { name, picture: icon("item_art", file ?? ""), more: Boolean(file) };
  }
  if (MONEY_ART[kind]) return { name: tr(kind === "gold" ? "光辉币" : "星辉结晶", kind === "gold" ? "Gold" : "Extersium"), picture: icon("item_art", MONEY_ART[kind]), more: false };
  const row = thing(id);
  return row ? { name: row[1], picture: icon(...pictureOf(row)), more: true } : { name: tr(`物品 ${id}`, `Item ${id}`), picture: icon("item_icons", ""), more: false };
}

const BOX_TITLES = { select: "选择一种", random: "随机获得一种", bundle: "获得全部", tribute: "获得全部" };

/** The heroes of the save that is played now. Without a readable save nobody is marked. */
const heroesInSave = () => call("roster").then((r) => new Set(r.heroes.map((h) => h.id)), () => new Set());

function goodsOf(id, open) {
  const box = unpack(id), sum = box.weights.reduce((a, b) => a + b, 0);
  const tiles = box.goods.map((good, i) => {
    const [kind, , count] = good, { name, picture, more } = ware(good);
    const note = box.kind === "random" ? `${Number((100 * box.weights[i] / sum).toFixed(2))}%` : "";
    return el(more ? "button.ware" : "div.ware", more ? { type: "button", onclick: () => open(good) } : {}, picture, el("span", {}, nameNodes(name)),
      count > 1 && box.kind !== "tribute" && el("small", {}, `×${number.format(count)}`), note && el("small", {}, note), kind === "hero" && el("small.owned", { hidden: true }, "已有"));
  });
  if (box.kind === "select" && box.goods.some(([kind]) => kind === "hero")) heroesInSave().then((mine) => box.goods.forEach(([kind, hero], i) => {
    if (kind !== "hero" || !mine.has(hero)) return;
    tiles[i].classList.add("have");
    tiles[i].querySelector(".owned").hidden = false;
  }));
  return part(BOX_TITLES[box.kind], box.kind === "tribute" && el("p.lead", {}, tr(`相当于 ${box.hours} 小时的贡品，数量随存档等级变化。`, `Equals ${box.hours} hours of tribute; amount scales with your Faith Level.`)), el("div.goods", {}, tiles));
}

/** The part of a loaded picture that is not empty, in shares of it. Nothing if it is all empty. */
function contentOf(image) {
  const scale = Math.min(1, 360 / Math.max(image.naturalWidth, image.naturalHeight));
  const w = Math.max(1, Math.round(image.naturalWidth * scale)), h = Math.max(1, Math.round(image.naturalHeight * scale));
  const pen = Object.assign(document.createElement("canvas"), { width: w, height: h }).getContext("2d", { willReadFrequently: true });
  pen.drawImage(image, 0, 0, w, h);
  const { data } = pen.getImageData(0, 0, w, h);
  let left = w, top = h, right = -1, bottom = -1;
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) if (data[(y * w + x) * 4 + 3] > 16) {
    left = Math.min(left, x); right = Math.max(right, x); top = Math.min(top, y); bottom = y;
  }
  return right < left ? null : { x: left / w, y: top / h, w: (right - left + 1) / w, h: (bottom - top + 1) / h, ratio: (right - left + 1) / (bottom - top + 1) };
}

/** Cuts the empty border of a loaded picture away. Returns false when there is no picture. */
function crop(image, node) {
  const c = image.naturalWidth && !image.classList.contains("missing") ? contentOf(image) : null;
  image.parentNode.classList.toggle("whole", !c);
  if (!c) return false;
  node.style.setProperty("--ratio", c.ratio);
  Object.assign(image.style, { width: `${100 / c.w}%`, height: `${100 / c.h}%`, left: `${-100 * c.x / c.w}%`, top: `${-100 * c.y / c.h}%` });
  return true;
}

/** A hero at full length without the empty border of the picture. The column is as wide as the picture needs. */
async function figure(art) {
  const image = portrait("hero_full_art", art), node = el("div.figure", {}, el("div.cut", {}, image));
  image.loading = "eager";
  // It loads in the end, even if only as the drawing for a missing one; the wait is for a disk that sleeps.
  if (!image.naturalWidth) await new Promise((done) => { image.addEventListener("load", done, { once: true }); setTimeout(done, 3000); });
  crop(image, node);
  return node;
}

/** The same for a card: it loads when it comes into view, and the small portrait stands in for a missing one. */
function smallFigure(art) {
  const image = portrait("hero_full_art", art), cut = el("div.cut.whole", {}, image), node = el("div.figure", {}, cut);
  image.addEventListener("load", () => { if (!crop(image, node)) cut.replaceChildren(portrait("skin_portraits", art)); }, { once: true });
  return node;
}

/** What the dialog shows about one thing: { name, node, isWide }. `extra` are the parts about the amount. */
async function about([kind, id], open, extra = []) {
  if (kind === "hero") {
    const [name, art] = heroOf(id);
    return { name, isWide: true, node: el("div.about", {}, await figure(art), el("div.texts", {}, part("护卫", person(id)))) };
  }
  if (kind === "accessory") {
    const [name, file, text] = catalog.links.accessories[id];
    return { name, node: el("div.about", {}, el("div.large", {}, icon("item_art", file)), el("div.texts", {}, text && part("饰品介绍", el("p.rich", {}, text)))) };
  }
  const row = thing(id), [, name] = row, costume = !isGear(row) && catalog.links.costumes[id];
  if (costume) {
    const picture = await figure(costume[1]);
    if (!picture.querySelector(".whole")) return { name, isWide: true, node: el("div.about", {}, picture,
      el("div.texts", {}, part("适用护卫", person(costume[0])), textsOf(row)), el("div.extra", {}, extra)) };
  }
  if (!isGear(row) && isBox(id)) return { name, isBox: true, node: el("div.about", {},
    el("div.intro", {}, el("div.large", {}, icon(...pictureOf(row, true))), el("div.texts", {}, row[6] ? rich(row[6]) : row[7] && el("p.rich", {}, row[7]))),
    goodsOf(id, open), extra) };
  const texts = el("div.texts", {}, textsOf(row));
  const sort = isGear(row) && catalog.kinds[row[5]] && el("p.lead", {}, [isLook(id) && tr("武器外观", "Weapon Skin"), catalog.kinds[row[5]], catalog.grades[row[3] - 1]].filter(Boolean).join(" · "));
  return { name, texts, node: el("div.about", {}, el("div.large", {}, icon(...pictureOf(row, true))), sort, texts, extra) };
}

/**
 * Everything about one thing, in a dialog with the buttons `choices`. What is inside a box opens in the same dialog, with a way back.
 * `extra(redraw)` gives the parts about the amount; `redraw(lv)` shows the numbers of another level. Returns the chosen button or -1.
 */
async function showThing(row, choices, extra) {
  const dialog = $("dialog"), trail = [];
  const enter = async (good) => {
    if (enter.isBusy) return;
    enter.isBusy = true;
    const from = document.activeElement;
    try {
      const next = await about(good, enter);
      if (!dialog.open || !trail.length) return;
      Object.assign(trail.at(-1), { from, scroll: trail.at(-1).node.querySelector(".goods")?.scrollTop });
      trail.push(next);
      draw();
    } finally {
      enter.isBusy = false;
    }
  };
  const back = (depth = trail.length - 1) => {
    trail.length = Math.max(1, depth);
    draw();
    const { from, scroll, node } = trail.at(-1), goods = node.querySelector(".goods");
    from?.focus({ preventScroll: true });
    if (goods) goods.scrollTop = scroll ?? 0;
  };
  const crumbs = el("small.crumbs"), arrow = el("button.back", { type: "button", "aria-label": "返回", title: "返回", onclick: () => back() }, "‹");
  const leave = el("button.plain", { type: "button", onclick: () => back() }, "返回");
  const draw = () => {
    const { name, node, isWide, isBox } = trail.at(-1), isInside = trail.length > 1;
    dialog.className = [isWide && "wide", isBox && "for-box"].filter(Boolean).join(" ");
    crumbs.replaceChildren(...trail.slice(0, -1).map((step, i) => el("button.link", { type: "button", onclick: () => back(i + 1) }, step.name + " ›")));
    $("dialog-title").replaceChildren(...[isInside && crumbs, isInside && arrow, name].filter(Boolean));
    fade(() => $("dialog-body"), () => $("dialog-body").replaceChildren(node), { hasCopy: false });
    for (const b of $("dialog-buttons").children) b.hidden = isInside !== (b === leave);
    if (isInside) arrow.focus();
  };
  let first = null, level = 1;
  const redraw = (lv) => { level = lv; first?.texts?.replaceChildren(...textsOf(row, lv)); };
  first = await about([isGear(row) ? "weapon" : "item", row[0]], enter, extra(redraw));
  redraw(level);
  trail.push(first);
  const answer = choose(first.name, first.node, choices);
  $("dialog-buttons").append(leave);
  // The way back must not close the dialog.
  dialog.onkeydown = (e) => {
    if (e.key !== "Escape" || trail.length < 2) return;
    e.preventDefault();
    back();
  };
  draw();
  const chosen = await answer;
  trail.length = 0;
  return chosen;
}

// ---- search ----

/** In this order they are shown. */
const RELATIONS = ["专属武器", "武器外形", "升阶与突破", "服装", "喜爱的礼物", "纪念品", "礼盒"];
const LEAST = 2; // letters before relations count: one letter is in too many names
const plain = (text) => text.normalize("NFKC").trim().toLowerCase();

/** The sound of each sign of a text; what is no Chinese stands for itself. */
function sounds(text) {
  sounds.of ??= new Map(Object.entries(catalog.links.pinyin).flatMap(([sound, signs]) => [...signs].map((sign) => [sign, sound])));
  return [...text].map((sign) => sounds.of.get(sign) ?? sign);
}

/** What players also call a hero. The search knows it, but shows the name of the game. */
const OTHER_NAMES = { 1: ["主角", "protagonist", "human god"] };

/** Everything the open page can search for: { name, kind, row or id }, heroes first, then events, then things. */
function names() {
  const isMods = Boolean(pages[current].isMods);
  if (names.from === catalog && names.isMods === isMods) return names.all;
  Object.assign(names, { from: catalog, isMods });
  const seen = new Set(), all = [];
  const add = (name, kind, value, called = name) => {
    const text = plain(called);
    if (!text || seen.has(text)) return;
    seen.add(text);
    const heard = sounds(text).map((s) => s.trim());
    all.push({ name, kind, value, text, heard, sound: heard.join(""), initials: heard.map((s) => s[0] ?? "").join("") });
  };
  for (const id of Object.keys(catalog.links.relations).filter((id) => isHere("heroes", id))) for (const called of [heroOf(id)[0], ...(OTHER_NAMES[id] ?? [])]) add(heroOf(id)[0], "hero", id, called);
  for (const [item, [, , rows]] of Object.entries(catalog.links.origins).filter(([item]) => isHere("things", item))) for (const [name] of rows) add(name.replace(/(?:（第 \d+ 届）| \(Season \d+\))$/, ""), "event", item);
  for (const row of [...catalog.items, ...catalog.gear]) if (isHere("things", row[0])) add(row[1], "thing", row);
  return (names.all = all);
}
const KIND_ORDER = ["hero", "event", "thing"];

/** What the player may be about to type, by signs, sound or first letters. */
function complete(typed, most = 8) {
  const text = plain(typed), latin = /^[a-z' ]+$/.test(text) && text.replace(/[' ]/g, "");
  if (!text) return [];
  const rank = (n) => {
    // Nothing is left to complete, except where the game has another name for it.
    if (n.text === text) return text === plain(n.name) ? -1 : 0;
    if (n.text.startsWith(text)) return 0;
    if (text.length > 1 && n.text.includes(text)) return 1;
    if (!latin) return -1;
    if (n.sound.startsWith(latin)) return 2;
    if (latin.length > 1 && n.initials.startsWith(latin)) return 3;
    // From the start of a later sign, as "caiying".
    return latin.length > 3 && n.heard.some((_, i) => i && n.heard.slice(i).join("").startsWith(latin)) ? 4 : -1;
  };
  return names().map((n) => ({ ...n, rank: rank(n) })).filter((n) => n.rank >= 0)
    .sort((a, b) => KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind) || a.rank - b.rank || a.text.length - b.text.length).slice(0, most);
}

/** How many signs differ (Levenshtein). */
function distance(a, b) {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) next.push(Math.min(row[j] + 1, next[j - 1] + 1, row[j - 1] + (a[i - 1] !== b[j - 1])));
    row = next;
  }
  return row[b.length];
}

const ALIKE = { hero: .34, event: .25, thing: .25 };
/** Names that sound or look like the text: heroes as a whole, other names in any part as long as the text. `kinds` limits them. */
function similar(typed, kinds = KIND_ORDER) {
  const text = [...plain(typed)];
  if (text.length < LEAST || !text.some((s) => /[\p{L}\p{N}]/u.test(s))) return [];
  const heard = sounds(text.join("")), sound = heard.join("");
  const difference = (signs, theirs) => {
    const other = theirs.join("");
    return .6 * distance(sound, other) / Math.max(sound.length, other.length) + .4 * distance(text, signs) / Math.max(text.length, signs.length);
  };
  const found = [];
  for (const n of names()) if (kinds.includes(n.kind)) {
    const signs = [...n.text];
    let best = 1;
    const last = n.kind === "hero" ? 0 : Math.max(0, signs.length - text.length);
    for (let i = 0; i <= last; i++) {
      const end = n.kind === "hero" ? signs.length : i + text.length;
      best = Math.min(best, difference(signs.slice(i, end), n.heard.slice(i, end)));
    }
    if (best <= ALIKE[n.kind]) found.push({ ...n, best });
  }
  found.sort((a, b) => KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind) || a.best - b.best);
  return found.filter((n) => found[0].kind !== "hero" || n.kind === "hero").slice(0, 3);
}

/** What a search finds: { sections: [[title, rows]], guesses }. Things that belong to a hero or an event are found by its name. */
function search(typed) {
  const text = plain(typed), all = names(), taken = new Set(), sections = [];
  const latin = /^[a-z' ]+$/.test(text) ? text.replace(/[' ]/g, "") : "";
  const isMeant = (n) => [...text].length >= LEAST && (n.text.includes(text) || (latin.length > 3 && n.sound === latin));
  const take = (title, ids) => {
    const rows = ids.filter((id) => !taken.has(id) && isHere("things", id)).map(thing);
    rows.forEach((r) => taken.add(r[0]));
    if (rows.length) sections.push([title, rows]);
  };
  const heroes = all.filter((n) => n.kind === "hero" && isMeant(n));
  for (const { name, value } of heroes)
    for (const group of RELATIONS) take(heroes.length > 1 ? `${name} · ${trRelation(group)}` : trRelation(group), catalog.links.relations[value][group] ?? []);
  const events = new Set(all.filter((n) => n.kind === "event" && isMeant(n)).map((n) => n.name));
  const tokens = Object.entries(catalog.links.origins).filter(([, [, , rows]]) => rows.some(([name]) => [...events].some((e) => name.startsWith(e))));
  if (events.size) take("活动代币", tokens.map(([id]) => Number(id)));
  const direct = [...catalog.items, ...catalog.gear].filter((r) => plain(r[1]).includes(text) || String(r[0]) === text || (latin.length > 3 && sounds(plain(r[1])).join("").includes(latin)));
  take(sections.length ? "名字匹配" : "", direct.map((r) => r[0]));
  const guesses = !sections.length ? similar(text) : heroes.length ? [] : similar(text, ["hero"]);
  return { sections, guesses };
}

/** Search box with a list of what may be meant. `change` gets the text; while a word is put together from its sounds nothing happens. */
function searchBox(change) {
  const list = el("div.hints", { hidden: true, role: "listbox" });
  let at = -1, isComposing = false;
  const close = () => { list.hidden = true; at = -1; };
  const pick = (name) => { input.value = name; close(); change(name); };
  const mark = (to) => {
    const lines = [...list.children];
    at = (to + lines.length + 1) % (lines.length + 1);
    lines.forEach((line, i) => line.setAttribute("aria-selected", i === at));
    lines[at]?.scrollIntoView({ block: "nearest" });
  };
  const typed = () => {
    if (isComposing) return;
    change(input.value);
    const found = complete(input.value);
    list.replaceChildren(...found.map((n) => {
      const picture = n.kind === "hero" ? face(n.value) : n.kind === "event" ? icon(...pictureOf(thing(n.value))) : icon(...pictureOf(n.value));
      return el("button", { type: "button", role: "option", tabIndex: -1, onclick: () => pick(n.name) }, picture, el("span", {}, n.name),
        el("small", {}, n.kind === "hero" ? "护卫" : n.kind === "event" ? "活动" : isGear(n.value) ? (n.value[4] ? "圣痕" : isLook(n.value[0]) ? "武器外观" : "武器") : n.value[4][0]));
    }));
    at = -1;
    list.hidden = !found.length;
  };
  const input = el("input.grow", { type: "search", placeholder: "搜索物品、护卫或活动", autocomplete: "off", spellcheck: false, "aria-label": "搜索", oninput: typed, onblur: close });
  input.addEventListener("compositionstart", () => { isComposing = true; close(); });
  input.addEventListener("compositionend", () => { isComposing = false; typed(); });
  // Pressing on the list must not take the focus, or it would be gone before the click.
  list.onpointerdown = (e) => e.preventDefault();
  list.onmousedown = (e) => e.preventDefault();
  input.onkeydown = (e) => {
    if (e.isComposing || isComposing || list.hidden) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") mark(e.key === "ArrowDown" ? at + 1 : at < 0 ? list.children.length - 1 : at - 1);
    else if (e.key === "Enter") at < 0 ? close() : list.children[at].click();
    else if (e.key === "Escape") close();
    else return;
    e.preventDefault();
  };
  return { node: el("div.search", {}, input, list), clear: () => { input.value = ""; close(); }, pick };
}
