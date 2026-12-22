// Runs the drawer page's script (ui/index.html) in Node with a tiny fake DOM
// and checks the workbench question, workbench step cards and done cards.
// Run: node clients/windows-gui/ui/page_test.mjs   (exit code 0 = pass)
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import vm from "node:vm";
import assert from "node:assert/strict";

const html = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "index.html"), "utf8");
const script = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].pop()[1];

// ---- a fake DOM: every element accepts anything the page does to it
const byId = new Map();
function makeEl(tag = "div", id = "") {
  const classes = new Set();
  const e = {
    tagName: tag.toUpperCase(), id, children: [], style: {}, dataset: {}, attributes: {}, hidden: false,
    textContent: "", value: "", checked: false, disabled: false, dir: "", title: "", placeholder: "", scrollTop: 0, scrollHeight: 0,
    classList: {
      add: (...c) => c.forEach(x => classes.add(x)), remove: (...c) => c.forEach(x => classes.delete(x)),
      toggle: (c, on) => { const v = on === undefined ? !classes.has(c) : !!on; v ? classes.add(c) : classes.delete(c); return v; },
      contains: c => classes.has(c),
    },
    get className() { return [...classes].join(" "); },
    set className(v) { classes.clear(); String(v).split(/\s+/).filter(Boolean).forEach(c => classes.add(c)); },
    appendChild(c) { this.children.push(c); c.parentNode = this; return c; },
    append(...cs) { cs.forEach(c => typeof c === "string" ? this.children.push({ textContent: c }) : this.appendChild(c)); },
    prepend(...cs) { this.children.unshift(...cs); },
    replaceChildren(...cs) { this.children = []; this.append(...cs); },
    remove() { if (this.parentNode) this.parentNode.children = this.parentNode.children.filter(x => x !== this); },
    insertBefore(c) { return this.appendChild(c); },
    querySelector() { return makeEl(); }, querySelectorAll() { return []; },
    closest() { return makeEl(); }, setAttribute(k, v) { this.attributes[k] = v; }, getAttribute(k) { return this.attributes[k]; },
    removeAttribute(k) { delete this.attributes[k]; },
    addEventListener() {}, removeEventListener() {}, focus() { focused = this.id; }, blur() {}, click() { this.onclick && this.onclick(); },
    scrollIntoView() {}, getBoundingClientRect() { return { top: 0, left: 0, width: 0, height: 0 }; }, select() {},
  };
  return e;
}
let focused = "";
const document = {
  getElementById(id) { if (!byId.has(id)) byId.set(id, makeEl("div", id)); return byId.get(id); },
  createElement: tag => makeEl(tag), createTextNode: t => ({ textContent: t }),
  querySelector: () => makeEl(), querySelectorAll: () => [], addEventListener() {},
  documentElement: makeEl("html"), body: makeEl("body"), activeElement: null,
};
const posted = [];
const timers = [];
const ctx = {
  document, console, navigator: { language: "en" }, matchMedia: () => ({ matches: false, addEventListener() {} }),
  setTimeout: () => 0, clearTimeout() {}, setInterval: f => { timers.push(f); return timers.length; }, clearInterval() {},
  requestAnimationFrame: () => 0, localStorage: { getItem: () => null, setItem() {} },
  ipc: { postMessage: m => posted.push(typeof m === "string" ? JSON.parse(m) : m) },
  Intl, Date, Math, JSON, Number, String, Array, Object, Set, Map, RegExp, Promise, Error, isFinite, parseInt, parseFloat,
};
ctx.window = ctx; ctx.self = ctx; ctx.globalThis = ctx;
vm.createContext(ctx);
vm.runInContext(script, ctx);
const send = m => ctx.window.ff(m);
const $ = id => document.getElementById(id);
const text = n => (n.textContent || "") + (n.children || []).map(text).join("");

// ---- 1. the workbench question: full text, Allow/Deny, Deny first, no on timeout
const q = "Qudra wants to run Python code and write files in ~/Qudra for this task. The code can also reach other files and the internet. Allow?\nيريد قدرة تشغيل كود بايثون وكتابة ملفات في ~/Qudra لهذه المهمة. يمكن للكود أيضًا الوصول إلى ملفات أخرى وإلى الإنترنت. هل تسمح؟";
send({ t: "ask", id: 7, kind: "workbench", text: q, seconds: 3, task: true });
assert.ok($("askOv").classList.contains("show"), "the dialog is open");
assert.ok($("askDlg").classList.contains("workbench"), "the workbench dialog");
assert.equal($("askTitle").textContent, "Allow Python and files for this task?");
assert.equal($("askWhat").textContent, q, "the whole question, Arabic included");
assert.equal($("askYes").textContent, "Allow");
assert.equal($("askNo").textContent, "Deny");
assert.equal($("askTask").style.display, "none", "never 'for this task'");
assert.equal(focused, "askNo", "Deny has the focus: Enter never allows");
for (let i = 0; i < 3; i++) timers[timers.length - 1]();
assert.deepEqual(posted.filter(m => m.t === "answer"), [{ t: "answer", id: 7, text: "n" }], "the countdown ends in no");
assert.ok(!$("askOv").classList.contains("show"), "and the dialog closes");

// Allow is a yes.
send({ t: "ask", id: 8, kind: "workbench", text: q, seconds: 60 });
$("askYes").onclick();
assert.deepEqual(posted.filter(m => m.t === "answer").pop(), { t: "answer", id: 8, text: "y" });

// A web submission: its own title, the whole question, Deny first, no on timeout.
const wq = 'Qudra wants to submit a form by clicking "Buy now" on shop.example. This may send, pay, delete or confirm something.\n  Email: "a@b.c"\n  Password: ••••\nAllow?';
send({ t: "ask", id: 9, kind: "web", text: wq, seconds: 2, task: true });
assert.equal($("askTitle").textContent, "Send this on a website?");
assert.equal($("askWhat").textContent, wq);
assert.equal($("askTask").style.display, "none");
assert.equal(focused, "askNo");
for (let i = 0; i < 2; i++) timers[timers.length - 1]();
assert.deepEqual(posted.filter(m => m.t === "answer").pop(), { t: "answer", id: 9, text: "n" });

// ---- 2. workbench steps and done words in the timeline
const chat = $("chat");
const before = chat.children.length;
send({ t: "work_step", verb: "run_python", target: null, ok: true, summary: "Result: 49.75" });
send({ t: "work_step", verb: "write_file", target: "result.txt", ok: true, summary: "wrote result.txt (5 bytes)" });
send({ t: "work_step", verb: "fetch", target: "https://example.com/", ok: false, summary: "fetch refused: only public sites" });
send({ t: "work_step", verb: "<img src=x onerror=alert(1)>", ok: true, summary: "x" });
const cards = chat.children.slice(before).filter(c => c.className.includes("work"));
assert.equal(cards.length, 3, "an unknown verb draws nothing");
assert.match(text(cards[0]), /Ran Python.*Result: 49\.75.*done/);
assert.match(text(cards[1]), /Wrote result\.txt.*wrote result\.txt \(5 bytes\).*done/);
assert.match(text(cards[2]), /Fetched https:\/\/example\.com\/.*fetch refused.*Failed/);
send({ t: "work_step", verb: "web_open", target: "https://example.com/", ok: true, summary: "Example Domain · 1 elements" });
const web = chat.children.filter(c => c.className.includes("work")).pop();
assert.match(text(web), /Opened https:\/\/example\.com\/.*Example Domain.*done/);
send({ t: "work_step", verb: "web_click", target: '"Buy now"', ok: false, summary: "not allowed (Deny, or no answer in time)" });
const click = chat.children.filter(c => c.className.includes("work")).pop();
assert.match(text(click), /Clicked "Buy now".*not allowed.*Failed/);

send({ t: "step", card: { cmd_id: "c9", verb: "done", text: "تم حفظ 49.75 في result.txt", quiet: true, raw: "done ..." } });
const done = chat.children.filter(c => c.dataset && c.dataset.cmd === "c9").pop();
assert.ok(done.className.includes("done") && !done.className.includes("quiet"), "a done with words is a full card");
assert.match(text(done), /Done.*تم حفظ 49\.75 في result\.txt/);

// ---- 3. a model outage and a refused backup key, in words
send({ t: "model_waiting", active: true, wait_s: 14.6, reason: "down" });
assert.match(text(chat.children[chat.children.length - 1]), /paused, not lost: trying again in 15 s/);
const n = chat.children.length;
send({ t: "model_waiting", active: false, wait_s: 0, reason: "down" });
assert.equal(chat.children.length, n, "going on needs no line");
send({ t: "key_problem", service: "OpenRouter", model: "openrouter:x", state: "refused" });
assert.match(text(chat.children[chat.children.length - 1]), /OpenRouter refused your key/);
send({ t: "key_problem", service: "X", model: "x", state: "<b>" });
assert.equal(chat.children.length, n + 1, "an unknown state draws nothing");

// ---- 4. verdicts: no percentages; a claim without a check is a report
const last = () => chat.children[chat.children.length - 1];
const tail = k => chat.children.slice(-k).map(text).join(" | ");
send({ t: "verified", status: "verified", summary: "Saved a.txt" });
assert.match(tail(2), /Confirmed ✓ \| .*Saved a\.txt/);
send({ t: "verified", status: "unverified", summary: "opened the chat" });
assert.match(tail(2), /Not confirmed.*\| .*Qudra reports: opened the chat/);
assert.doesNotMatch(tail(4), /%/);
const m0 = chat.children.length;
send({ t: "done", ok: false, result: "not_confirmed", error: null });
assert.equal(chat.children.length, m0, "the verdict card said it already");
send({ t: "busy", busy: true });
send({ t: "done", ok: false, result: "not_confirmed", error: null });
assert.match(text(last()), /Not confirmed/);
assert.ok(!last().className.includes("err"), "not confirmed is no error");
send({ t: "verified", status: "verified", summary: "", evidence: { code: "shows", value: "1,081" } });
assert.match(text(last()), /^Confirmed ✓The screen shows .“1,081”.$/);
send({ t: "verified", status: "unverified", summary: "", evidence: { code: "missing", value: "<b>the total</b>" } });
assert.match(text(last()), /^Not confirmedCould not see this on the screen: .<b>the total<\/b>.$/);
send({ t: "verified", status: "unverified", summary: "", evidence: { code: "constructor", value: "x" } });
assert.equal(text(last()), "Not confirmed", "an unknown code says nothing");
send({ t: "standby", active: true, result: "not_confirmed", summary: "opened it" });
assert.match(tail(3), /Not confirmed.*Qudra reports: opened it.*Waiting for you/);

// ---- 5. step cards: doing, then what the screen shows; one line of evidence
send({ t: "busy", busy: true });
assert.ok($("now").classList.contains("on"), "Now doing is there while it works");
const card = id => chat.children.filter(c => c.dataset && c.dataset.cmd === id).pop();
const step = (id, more) => send({ t: "step", card: { cmd_id: id, verb: "type", text: "hello", raw: "", ...more } });
step("s1");
assert.match(text(card("s1")), /Doing$/);
assert.match($("nowText").textContent, /hello/);
send({ t: "step_safety", cmd_id: "s1", outcome: "allow" });
send({ t: "step_result", cmd_id: "s1", ok: true });
assert.match(text(card("s1")), /Doing$/, "that it ran is not that it worked");
send({ t: "step_checked", cmd_id: "s1", ok: true, evidence: { code: "field", name: "Search", value: "hello" } });
assert.match(text(card("s1")), /.Search. now holds .“hello”.*Confirmed ✓$/);
step("s2", { verb: "click", text: null, name: "Save", role: "button" });
send({ t: "step_result", cmd_id: "s2", ok: true });
send({ t: "step_checked", cmd_id: "s2", ok: false, evidence: { code: "same" } });
assert.match(text(card("s2")), /Nothing changed on the screenNot confirmed$/);
step("s3");
send({ t: "step_result", cmd_id: "s3", ok: false, error: "no such window" });
assert.match(text(card("s3")), /Failed$/);
step("s4");
send({ t: "step_result", cmd_id: "s4", ok: true });
step("s5");
assert.doesNotMatch(text(card("s4")), /Doing|Confirmed|Failed/, "nobody could tell: no state");
send({ t: "step_checked", cmd_id: "nope", ok: true, evidence: { code: "now", value: "x" } });
send({ t: "busy", busy: false });
assert.ok(!$("now").classList.contains("on"));

// ---- 6. acting: asked once, remembered for the session, taken back in one click
const runs = () => posted.filter(m => m.t === "run");
const wasMode = document.querySelector;
document.querySelector = () => Object.assign(makeEl(), { value: "drive" });
const go = words => { $("text").value = words; $("send").onclick(); };
go("open my downloads");
assert.equal(runs().length, 0, "nothing runs before the yes");
assert.ok($("driveOv").classList.contains("show"));
assert.equal(focused, "driveNo", "Enter never allows");
assert.match($("driveNotice").textContent, /Esc twice[\s\S]*Sending, paying, deleting/);
$("driveYes").onclick();
assert.deepEqual([runs().length, runs()[0].drive_ok], [1, true]);
send({ t: "drive_session", on: true });
assert.equal($("actChip").hidden, false);
go("and again");
assert.equal(runs().length, 2);
assert.equal(runs()[1].drive_ok, false, "the app holds the yes, not the page");
$("actChip").onclick();
assert.equal(posted[posted.length - 1].t, "drive_revoke");
send({ t: "drive_session", on: false });
go("once more");
assert.equal(runs().length, 2, "asked again");
assert.ok($("actChip").hidden);
document.querySelector = wasMode;

const drawn = re => assert.ok(chat.children.some(c => re.test(text(c))), String(re));
// ---- 6b. Plan only: a loud warning, for one task, then back to Act
const picks = [];
let on = "plan";
document.querySelector = q => {
  const m = /value="(\w+)"/.exec(q);
  if (!m) return Object.assign(makeEl(), { value: on });
  return { set checked(_) { on = m[1]; picks.push(on); } };
};
$("planOff").onclick();
assert.equal(on, "drive");
on = "plan";
vm.runInContext("showAppRow()", ctx);
assert.equal($("planWarn").hidden, false, "Plan only is never silent");
go("plan this");
assert.equal(runs().at(-1).mode, "plan");
assert.equal(on, "drive", "the next task acts again");
assert.ok($("planWarn").hidden);
send({ t: "work_step", verb: "web_open", target: "https://example.com", ok: true, summary: "", planned: true });
drawn(/Planned, not done$/);
send({ t: "done", ok: true, result: "plan_only" });
drawn(/Plan only: nothing was done/);
// A task from the quick bar failed: Switch must not run this window's older task again.
send({ t: "model_problem", kind: "blind", text: "x", switch_to: "gemini:gemini-3.5-flash-lite" });
drawn(/no screenshots[\s\S]*Open Settings/);
document.querySelector = wasMode;
assert.match(script, /setMode\("drive"\); \/\/ every launch starts in Act/);

// ---- 6c. the quick bar: Act at launch, no saved mode, Tab never reaches Plan only
const bar = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "island.html"), "utf8");
new vm.Script([...bar.matchAll(/<script>([\s\S]*?)<\/script>/g)].pop()[1]);
assert.match(bar, /mode: "drive", listening/);
assert.match(bar, /localStorage\.removeItem\("ff_bar_mode"\)/);
assert.doesNotMatch(bar, /[gs]etItem\("ff_bar_mode"/);
assert.match(bar, /if \(st\.mode === "plan"\) setMode\("drive"\)/);
assert.match(bar, /setMode\(st\.mode === "drive" \? "show" : "drive"\)/);

// ---- 7. both languages say the same things; Act is the default; no emoji icons
const T = vm.runInContext("T", ctx);
const missing = (a, b) => Object.keys(a).filter(k => !(k in b));
assert.deepEqual([missing(T.en, T.ar), missing(T.ar, T.en)], [[], []]);
for (const code of ["field", "window", "now", "same", "shows", "page", "seen", "missing"])
  for (const l of ["en", "ar"]) assert.equal(typeof T[l]["ev_" + code]("x", "y"), "string");
assert.match(html, /value="drive" checked/);
assert.doesNotMatch(html.replace(/<!--[\s\S]*?-->/g, ""), /[\u{1F300}-\u{1FAFF}⚙⟳]/u);

console.log("page tests: ok");
