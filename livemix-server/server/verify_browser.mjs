/* ヘッドレス Chromium で検証用ビューアを開き、REST→サーバ→gRPC-Web→ビューアの
   実反映を検証する（EXTERNAL-CONTROL-SPEC §7 フェーズ1検収条件相当）。
   使い方： node verify_browser.mjs   （サーバ起動中であること） */
import { spawn } from "node:child_process";
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

const SERVER = "http://127.0.0.1:18080";
const TOKEN = readFileSync(new URL("./token.txt", import.meta.url), "utf8").trim();
const OUT = new URL("./verify/", import.meta.url);
mkdirSync(OUT, { recursive: true });
const CHROME = process.env.HOME + "/.cache/ms-playwright/chromium_headless_shell-1148/chrome-linux/headless_shell";
const CDP_PORT = 9333;

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, pass: !!ok, detail });
  console.log(`[${ok ? "PASS" : "FAIL"}] ${name} ${detail}`);
}

/* ---------- REST helpers ---------- */
async function rest(method, path, body, token = TOKEN) {
  const headers = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const resp = await fetch(SERVER + path, { method, headers, body: body !== undefined ? JSON.stringify(body) : undefined });
  const text = await resp.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: resp.status, json };
}

/* ---------- CDP ---------- */
const chrome = spawn(CHROME, [
  "--headless", "--no-sandbox", "--disable-dev-shm-usage",
  "--use-angle=swiftshader", `--remote-debugging-port=${CDP_PORT}`,
  "--window-size=1100,950", "about:blank",
], { stdio: "ignore", detached: true });
function killChrome() {
  try { process.kill(-chrome.pid, "SIGKILL"); } catch { try { chrome.kill("SIGKILL"); } catch {} }
}

async function cdpHttp(path, method = "GET") {
  const resp = await fetch(`http://127.0.0.1:${CDP_PORT}${path}`, { method });
  return resp.json();
}

let ws, msgId = 0;
const pending = new Map();
async function send(method, params = {}, sessionId) {
  const id = ++msgId;
  const msg = { id, method, params };
  if (sessionId) msg.sessionId = sessionId;
  ws.send(JSON.stringify(msg));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}

async function openPage(url) {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  await send("Page.enable", {}, sessionId);
  await send("Runtime.enable", {}, sessionId);
  await send("Page.navigate", { url }, sessionId);
  return { targetId, sessionId };
}
async function evalJs(sessionId, expr) {
  const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true }, sessionId);
  if (r.exceptionDetails) throw new Error("page JS error: " + (r.exceptionDetails.text || JSON.stringify(r.exceptionDetails)));
  return r.result.value;
}
async function waitFor(sessionId, expr, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try { if (await evalJs(sessionId, expr)) return true; } catch {}
    await sleep(500);
  }
  throw new Error(`timeout waiting: ${label}`);
}
async function screenshot(sessionId, name) {
  const { data } = await send("Page.captureScreenshot", { format: "png" }, sessionId);
  writeFileSync(new URL(name, OUT), Buffer.from(data, "base64"));
}

async function main() {
  // CDP 接続
  let version;
  for (let i = 0; i < 40; i++) {
    try { version = await cdpHttp("/json/version"); break; } catch { await sleep(500); }
  }
  if (!version) throw new Error("chromium CDP not up");
  ws = new WebSocket(version.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(JSON.stringify(msg.error))); else resolve(msg.result);
    }
  };

  /* ===== ページ1：接続→スナップショット→反映 ===== */
  const page = await openPage(`${SERVER}/test/`);
  await waitFor(page.sessionId, "!!(window.MotionLayers && window.LivemixAdapter)", 30000, "viewer boot");
  await waitFor(page.sessionId, "window.LivemixAdapter.connected && window.LivemixAdapter.snapshotsReceived >= 1", 30000, "adapter snapshot");
  check("ビューア接続→スナップショット受信", true, "snapshots>=1");
  await waitFor(page.sessionId, "!!(window.MotionLayers.samplePose && window.MotionLayers.samplePose())", 120000, "model load");
  check("モデル読み込み", true);

  let st = await rest("POST", "/api/v1/layer-mode", { on: true });
  check("REST layer-mode on 受理", st.status === 200 && st.json.layerModeOn === true, `seq=${st.json.seq}`);
  await waitFor(page.sessionId, "window.MotionLayers.isOn() === true", 45000, "layer mode on in viewer");
  check("ビューアでライブミックスON", true);

  st = await rest("PUT", "/api/v1/params", { breath: 0.9 });
  await waitFor(page.sessionId, "Math.abs(window.MotionLayers.getParams().breath - 0.9) < 0.01", 10000, "breath sync");
  check("REST setParam → ビューア反映（breath=0.9）", true);

  st = await rest("PUT", "/api/v1/emotion", { emotion: "happy", emotionW: 1.0 });
  await waitFor(page.sessionId, "window.MotionLayers.getParams().emotion === 'happy'", 10000, "emotion sync");
  check("REST emotion → ビューア反映（happy）", true);
  await sleep(1200);
  await screenshot(page.sessionId, "browser-idle-happy.png");

  // ポーズの時系列レンジで仕草を判定する（土台の待機自体が腕を動かすため、
  // 2時点比較ではなく「右前腕の振れ幅」を待機時と比較する。実測根拠は debug_pose.mjs）
  async function armRange(sessionId, durationMs) {
    const series = [];
    const start = Date.now();
    while (Date.now() - start < durationMs) {
      series.push(await evalJs(sessionId, "window.MotionLayers.samplePose()"));
      await sleep(250);
    }
    const range = new Array(43).fill(0);
    for (let i = 0; i < 43; i++) {
      let mn = Infinity, mx = -Infinity;
      for (const p of series) { if (p) { mn = Math.min(mn, p[i]); mx = Math.max(mx, p[i]); } }
      range[i] = mx - mn;
    }
    return range;
  }
  const baseRange = await armRange(page.sessionId, 5000);
  st = await rest("POST", "/api/v1/gestures/wave");
  check("REST wave 発火受理", st.status === 200 && st.json.accepted === true, `seq=${st.json.seq}`);
  await sleep(700);
  const midState = await rest("GET", "/api/v1/state");
  check("再生中はサーバ状態が activeGesture=wave", midState.json.activeGesture === "wave",
        `phase=${midState.json.gesturePhase}`);
  await screenshot(page.sessionId, "browser-wave.png");
  const waveRange = await armRange(page.sessionId, 9000);
  // 仕草の特徴が出る要素：左上腕x/y(19,20) の振れ幅。この VM の描画は約 5fps で
  // 負荷によりアニメーションの進みが大きく揺れるため、絶対値ではなく
  // 「同一 run の待機時との比率」で判定する（実測：wave 中は待機時の数倍〜数十倍）。
  const sig = (r) => r[19] + r[20];
  check("wave 中に腕ポーズが実際に動く（時系列レンジ）",
        sig(waveRange) > 0.02 && sig(waveRange) > sig(baseRange) * 4,
        `wave sig=${sig(waveRange).toFixed(3)} / idle sig=${sig(baseRange).toFixed(3)}`);

  // 終了報告（ReportPlayback）でサーバ状態が戻ること
  let finished = false;
  for (let i = 0; i < 30; i++) {
    const s = await rest("GET", "/api/v1/state");
    if (s.json.activeGesture === null) { finished = true; break; }
    await sleep(500);
  }
  check("仕草終了がサーバへ報告され状態が戻る", finished);

  /* ===== ビューア画面操作 → サーバ一致 ===== */
  await evalJs(page.sessionId, `(() => {
    const el = document.getElementById('lm-breath-w');
    el.value = 30; el.dispatchEvent(new Event('input', { bubbles: true }));
    return el.value; })()`);
  let uiSync = false;
  for (let i = 0; i < 20; i++) {
    const s = await rest("GET", "/api/v1/state");
    if (Math.abs(s.json.params.breath - 0.3) < 0.02) { uiSync = true; break; }
    await sleep(500);
  }
  check("ビューア画面のスライダー操作 → GET /state 一致", uiSync);

  /* ===== 切断→再接続でスナップショット復帰 ===== */
  await send("Target.closeTarget", { targetId: page.targetId });
  let disconnected = false;
  for (let i = 0; i < 40; i++) {
    st = await rest("GET", "/api/v1/state");
    if (st.json.viewerConnected === false) { disconnected = true; break; }
    await sleep(500);
  }
  check("ビューア切断をサーバが検知", disconnected);
  await rest("PUT", "/api/v1/params", { breath: 0.77 });
  await rest("PUT", "/api/v1/emotion", { emotion: "sad", emotionW: 0.5 });

  const page2 = await openPage(`${SERVER}/test/`);
  await waitFor(page2.sessionId, "!!(window.MotionLayers && window.LivemixAdapter && window.LivemixAdapter.connected)", 30000, "reconnect");
  await waitFor(page2.sessionId,
    "Math.abs(window.MotionLayers.getParams().breath - 0.77) < 0.01 && window.MotionLayers.getParams().emotion === 'sad'",
    20000, "snapshot restore");
  check("再接続→スナップショットで状態復帰（breath=0.77, sad）", true);
  await waitFor(page2.sessionId, "window.MotionLayers.isOn() === true", 45000, "layer mode restored on");
  check("再接続後にレイヤーモードも復帰", true);
  await screenshot(page2.sessionId, "browser-reconnected.png");
  await send("Target.closeTarget", { targetId: page2.targetId });

  /* ===== gRPC-Web の認証 ===== */
  const noAuth = await fetch(`${SERVER}/livemix.v1.LiveMixViewer/GetState`, {
    method: "POST",
    headers: { "Content-Type": "application/grpc-web+proto", "X-Grpc-Web": "1" },
    body: new Uint8Array([0, 0, 0, 0, 0]),
  });
  const buf = new Uint8Array(await noAuth.arrayBuffer());
  const trailer = new TextDecoder().decode(buf);
  check("gRPC-Web トークンなしは grpc-status 16", trailer.includes("grpc-status: 16"),
        `trailer=${JSON.stringify(trailer.slice(0, 60))}`);

  const failed = results.filter((r) => !r.pass);
  writeFileSync(new URL("browser-results.json", OUT), JSON.stringify(results, null, 2));
  console.log(`\n${results.length - failed.length}/${results.length} passed`);
  killChrome();
  process.exit(failed.length ? 1 : 0);
}

main().catch((e) => {
  console.error("HARNESS ERROR:", e);
  killChrome();
  process.exit(2);
});
