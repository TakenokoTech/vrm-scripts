/* rAF レートとポーズ進行速度の診断（検証ハーネスの wave 判定が不安定な理由の切り分け）。 */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

const SERVER = "http://127.0.0.1:18080";
const TOKEN = readFileSync(new URL("./token.txt", import.meta.url), "utf8").trim();
const CHROME = process.env.HOME + "/.cache/ms-playwright/chromium_headless_shell-1148/chrome-linux/headless_shell";
const CDP_PORT = 9335;

async function rest(method, path, body) {
  const headers = { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" };
  const resp = await fetch(SERVER + path, { method, headers, body: body !== undefined ? JSON.stringify(body) : undefined });
  return { status: resp.status, json: await resp.json().catch(() => null) };
}

const chrome = spawn(CHROME, ["--headless", "--no-sandbox", "--disable-dev-shm-usage",
  "--use-angle=swiftshader", `--remote-debugging-port=${CDP_PORT}`, "--window-size=1100,950", "about:blank"],
  { stdio: "ignore" });

let ws, msgId = 0;
const pending = new Map();
async function send(method, params = {}, sessionId) {
  const id = ++msgId;
  const msg = { id, method, params };
  if (sessionId) msg.sessionId = sessionId;
  ws.send(JSON.stringify(msg));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}

async function main() {
  let version;
  for (let i = 0; i < 40; i++) {
    try { version = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json/version`)).json(); break; }
    catch { await sleep(500); }
  }
  ws = new WebSocket(version.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) { const p = pending.get(msg.id); pending.delete(msg.id); msg.error ? p.reject(new Error(JSON.stringify(msg.error))) : p.resolve(msg.result); }
  };
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  await send("Page.enable", {}, sessionId);
  await send("Runtime.enable", {}, sessionId);
  await send("Page.navigate", { url: `${SERVER}/test/` }, sessionId);
  const ev = async (expr) => {
    const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true }, sessionId);
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
    return r.result.value;
  };
  const waitFor = async (expr, ms, label) => {
    const dl = Date.now() + ms;
    while (Date.now() < dl) { try { if (await ev(expr)) return; } catch {} await sleep(500); }
    throw new Error("timeout: " + label);
  };
  await waitFor("!!(window.MotionLayers && window.LivemixAdapter && window.LivemixAdapter.connected)", 30000, "adapter");
  await waitFor("!!(window.MotionLayers.samplePose && window.MotionLayers.samplePose())", 120000, "model");

  // rAF レート測定（3秒）
  const fps = await ev(`new Promise((resolve) => {
    let n = 0; const t0 = performance.now();
    function tick() { n++; if (performance.now() - t0 < 3000) requestAnimationFrame(tick); else resolve(n / 3); }
    requestAnimationFrame(tick);
  })`);
  console.log(`rAF rate: ${fps.toFixed(1)} fps`);

  await rest("POST", "/api/v1/layer-mode", { on: true });
  await waitFor("window.MotionLayers.isOn() === true", 45000, "lm on");
  await sleep(1000);

  // 6秒間のポーズ変化（idx32 と全要素の最大レンジ）
  const series = [];
  const start = Date.now();
  while (Date.now() - start < 6000) {
    series.push(await ev("window.MotionLayers.samplePose()"));
    await sleep(200);
  }
  const range = (i) => {
    let mn = Infinity, mx = -Infinity;
    for (const p of series) { mn = Math.min(mn, p[i]); mx = Math.max(mx, p[i]); }
    return mx - mn;
  };
  console.log(`samples=${series.length} range idx32=${range(32).toFixed(3)} idx21=${range(21).toFixed(3)} idx19+20=${(range(19) + range(20)).toFixed(3)}`);
  const p0 = series[0], p1 = series[series.length - 1];
  let total = 0;
  for (let i = 0; i < 43; i++) total += Math.abs(p1[i] - p0[i]);
  console.log(`total pose drift over 6s: ${total.toFixed(3)}`);
  await send("Target.closeTarget", { targetId });
  chrome.kill();
  process.exit(0);
}
main().catch((e) => { console.error(e); try { chrome.kill(); } catch {} process.exit(2); });
