/* LiveMix 外部制御アダプタ（検証用ビューア向け）
   gRPC-Web クライアントを最小実装し、サーバの正本状態を window.MotionLayers へ
   反映する／画面操作を ReportParams・ReportPlayback で報告する。
   仕様：docs/EXTERNAL-CONTROL-SPEC.md v2 §3.3 / §3.4。
   既知の制限：仕草の局面・終了はアダプタ側の推定（クリップ尺×繰り返し＋余裕）で
   報告する（ビューア本体に仕草状態の公開口がないため）。 */
(function () {
  "use strict";
  var CFG = window.LIVEMIX_CONFIG || {};
  var BASE = CFG.grpcWebPath || "/livemix.v1.LiveMixViewer";
  var TOKEN = CFG.token || "";
  var GESTURE_MS = { wave: 2300, nod: 2600, clap: 3100 }; // 実測尺×回数＋フェード余裕

  /* ---------------- 最小 protobuf コーデック ---------------- */
  function Writer() { this.bytes = []; }
  Writer.prototype.varint = function (v) {
    var b = BigInt(v);
    do { var n = Number(b & 0x7fn); b >>= 7n; if (b) n |= 0x80; this.bytes.push(n); } while (b);
    return this;
  };
  Writer.prototype.tag = function (field, wire) { return this.varint((field << 3) | wire); };
  Writer.prototype.float = function (field, v) {
    this.tag(field, 5);
    var buf = new ArrayBuffer(4); new DataView(buf).setFloat32(0, v, true);
    var u = new Uint8Array(buf); for (var i = 0; i < 4; i++) this.bytes.push(u[i]);
    return this;
  };
  Writer.prototype.bool = function (field, v) { this.tag(field, 0); return this.varint(v ? 1 : 0); };
  Writer.prototype.uint = function (field, v) { this.tag(field, 0); return this.varint(v); };
  Writer.prototype.str = function (field, s) {
    var u = new TextEncoder().encode(s || "");
    this.tag(field, 2); this.varint(u.length);
    for (var i = 0; i < u.length; i++) this.bytes.push(u[i]);
    return this;
  };
  Writer.prototype.msg = function (field, w) {
    this.tag(field, 2); this.varint(w.bytes.length);
    for (var i = 0; i < w.bytes.length; i++) this.bytes.push(w.bytes[i]);
    return this;
  };
  Writer.prototype.out = function () { return new Uint8Array(this.bytes); };

  function readFields(u8) {
    var fields = {}, i = 0;
    function varint() {
      var r = 0n, s = 0n;
      while (i < u8.length) { var b = u8[i++]; r |= BigInt(b & 0x7f) << s; if (!(b & 0x80)) break; s += 7n; }
      return r;
    }
    while (i < u8.length) {
      var tagv = Number(varint()), field = tagv >> 3, wire = tagv & 7, val;
      if (wire === 0) val = varint();
      else if (wire === 5) { var dv = new DataView(u8.buffer, u8.byteOffset + i, 4); val = dv.getFloat32(0, true); i += 4; }
      else if (wire === 1) { i += 8; val = null; }
      else if (wire === 2) { var len = Number(varint()); val = u8.subarray(i, i + len); i += len; }
      else break;
      (fields[field] = fields[field] || []).push({ wire: wire, val: val });
    }
    return fields;
  }
  function fStr(f, n) { return f[n] ? new TextDecoder().decode(f[n][0].val) : ""; }
  function fBool(f, n) { return f[n] ? f[n][0].val !== 0n : false; }
  function fNum(f, n) { return f[n] ? Number(f[n][0].val) : 0; }
  function fFloat(f, n) { return f[n] ? f[n][0].val : 0; }

  function decodeParams(u8) {
    var f = readFields(u8);
    return { base: fFloat(f, 1), breathOn: fBool(f, 2), breath: fFloat(f, 3),
             gesture: fFloat(f, 4), emotion: fStr(f, 5), emotionW: fFloat(f, 6) };
  }
  function decodeSnapshot(u8) {
    var f = readFields(u8);
    return { seq: fNum(f, 1), params: f[2] ? decodeParams(f[2][0].val) : null,
             layerModeOn: fBool(f, 3), building: fBool(f, 4),
             activeGesture: fStr(f, 5), gesturePhase: fStr(f, 6), lastWriter: fStr(f, 7) };
  }
  function decodeEvent(u8) {
    var f = readFields(u8);
    if (f[1]) return { kind: "state", state: decodeSnapshot(f[1][0].val) };
    if (f[2]) { var g = readFields(f[2][0].val); return { kind: "finished", name: fStr(g, 1) }; }
    if (f[3]) return { kind: "ping" };
    if (f[4]) { var e = readFields(f[4][0].val); return { kind: "error", code: fStr(e, 1), message: fStr(e, 2) }; }
    return { kind: "unknown" };
  }
  function encodePatch(patch) {
    var w = new Writer();
    if ("base" in patch) w.float(1, patch.base);
    if ("breathOn" in patch) w.bool(2, patch.breathOn);
    if ("breath" in patch) w.float(3, patch.breath);
    if ("gesture" in patch) w.float(4, patch.gesture);
    if ("emotion" in patch) w.str(5, patch.emotion);
    if ("emotionW" in patch) w.float(6, patch.emotionW);
    return w;
  }

  /* ---------------- gRPC-Web トランスポート ---------------- */
  function frame(bytes) {
    var out = new Uint8Array(5 + bytes.length);
    out[0] = 0;
    new DataView(out.buffer).setUint32(1, bytes.length, false);
    out.set(bytes, 5);
    return out;
  }
  function parseFrames(buf, onData, onTrailer) {
    var i = 0;
    while (i + 5 <= buf.length) {
      var flag = buf[i], len = new DataView(buf.buffer, buf.byteOffset + i + 1, 4).getUint32(0, false);
      if (i + 5 + len > buf.length) break;
      var payload = buf.subarray(i + 5, i + 5 + len);
      if (flag === 0) onData(payload); else onTrailer(new TextDecoder().decode(payload));
      i += 5 + len;
    }
    return buf.subarray(i);
  }
  function trailerStatus(text) {
    var m = /grpc-status:\s*(\d+)/.exec(text || "");
    return m ? parseInt(m[1], 10) : 0;
  }
  function unary(method, reqBytes) {
    return fetch(BASE + "/" + method, {
      method: "POST",
      headers: { "Content-Type": "application/grpc-web+proto", "X-Grpc-Web": "1",
                 "Authorization": "Bearer " + TOKEN },
      body: frame(reqBytes),
    }).then(function (resp) {
      return resp.arrayBuffer();
    }).then(function (ab) {
      var data = null, status = 0;
      parseFrames(new Uint8Array(ab), function (p) { data = p; }, function (t) { status = trailerStatus(t); });
      if (status !== 0) throw new Error("grpc-web status " + status + " on " + method);
      return data;
    });
  }

  /* ---------------- 状態同期 ---------------- */
  var A = window.LivemixAdapter = {
    connected: false, snapshotsReceived: 0, lastSeq: 0, sessionId: "",
    appliedParams: null, errors: [], reconnects: 0,
  };
  A.sessionId = sessionStorage.getItem("livemix-session");
  if (!A.sessionId) {
    A.sessionId = "web-" + Math.random().toString(36).slice(2, 10);
    sessionStorage.setItem("livemix-session", A.sessionId);
  }
  var ML = function () { return window.MotionLayers; };
  function modelReady() {
    var ml = ML();
    try { return !!(ml && ml.samplePose && ml.samplePose()); } catch (e) { return false; }
  }
  var desiredOn = false;        // 直近スナップショットの layerModeOn
  var pendingOnSince = 0;       // 自分が setLayerMode した／desiredOn が変わった時刻
  var lastRetryAt = 0;
  var lastReported = null;      // 最後にサーバへ報告したパラメーター
  var lastReportedBuilding = false;
  var gesture = null;           // {name, timers:[], seq}

  function applySnapshot(snap) {
    A.snapshotsReceived++;
    A.lastSeq = snap.seq;
    if (snap.params) A.appliedParams = snap.params;
    if (snap.layerModeOn !== desiredOn) pendingOnSince = Date.now();
    desiredOn = snap.layerModeOn;
    var ml = ML(); if (!ml) return;
    var cur = ml.getParams();
    if (modelReady() && !cur.building && snap.layerModeOn !== cur.on) {
      ml.setLayerMode(snap.layerModeOn); pendingOnSince = Date.now(); lastRetryAt = Date.now();
    }
    if (snap.params) {
      var p = snap.params;
      if (Math.abs(cur.base - p.base) > 1e-4) ml.setParam("base", p.base);
      if (cur.breathOn !== p.breathOn) ml.setParam("breathOn", p.breathOn);
      if (Math.abs(cur.breath - p.breath) > 1e-4) ml.setParam("breath", p.breath);
      if (Math.abs(cur.gesture - p.gesture) > 1e-4) ml.setParam("gesture", p.gesture);
      if (cur.emotion !== p.emotion) ml.setParam("emotion", p.emotion);
      if (Math.abs(cur.emotionW - p.emotionW) > 1e-4) ml.setParam("emotionW", p.emotionW);
      lastReported = { base: p.base, breathOn: p.breathOn, breath: p.breath,
                       gesture: p.gesture, emotion: p.emotion, emotionW: p.emotionW };
    }
    // 仕草：スナップショットの activeGesture 遷移で発火する
    if (snap.activeGesture && (!gesture || gesture.name !== snap.activeGesture)) {
      startGesture(snap.activeGesture);
    } else if (!snap.activeGesture && gesture) {
      cancelGesture();
    }
  }

  function reportPlayback(name, phase, building) {
    var w = new Writer();
    w.str(1, name || ""); w.str(2, phase || "idle"); w.bool(3, !!building);
    unary("ReportPlayback", w.out()).catch(function (e) { A.errors.push(String(e)); });
  }
  function startGesture(name) {
    var ml = ML(); if (!ml || !ml.isOn()) return;
    cancelGestureTimers();
    ml.trigger(name);
    var total = GESTURE_MS[name] || 2500;
    var timers = [];
    timers.push(setTimeout(function () { reportPlayback(name, "play", lastReportedBuilding); }, 200));
    timers.push(setTimeout(function () { reportPlayback(name, "out", lastReportedBuilding); }, Math.max(300, total - 500)));
    timers.push(setTimeout(function () {
      gesture = null;
      reportPlayback("", "idle", lastReportedBuilding);
    }, total));
    gesture = { name: name, timers: timers };
    reportPlayback(name, "in", lastReportedBuilding);
  }
  function cancelGestureTimers() { if (gesture) gesture.timers.forEach(clearTimeout); }
  function cancelGesture() { cancelGestureTimers(); gesture = null; }

  function reportParams(patch, layerOn) {
    var w = new Writer();
    w.msg(1, encodePatch(patch));
    w.bool(2, layerOn);
    unary("ReportParams", w.out()).catch(function (e) { A.errors.push(String(e)); });
  }

  // 画面操作・状態変化のポーリング報告（§3.3c）
  setInterval(function () {
    var ml = ML(); if (!ml) return;
    var p = ml.getParams();
    if (lastReported) {
      var patch = {};
      ["base", "breath", "gesture", "emotionW"].forEach(function (k) {
        if (Math.abs(p[k] - lastReported[k]) > 1e-4) patch[k] = p[k];
      });
      if (p.breathOn !== lastReported.breathOn) patch.breathOn = p.breathOn;
      if (p.emotion !== lastReported.emotion) patch.emotion = p.emotion;
      // レイヤーのオンオフ追随：モデルの読み込み完了を待って setLayerMode を
      // リトライする。遷移待ちの猶予（20秒）を過ぎても食い違う場合は、画面側の
      // 手動トグルとみなして実状態をサーバへ報告する（last-write-wins）。
      var localToggle = false;
      if (!p.building && p.on !== desiredOn && modelReady()) {
        if (Date.now() - pendingOnSince < 20000) {
          if (Date.now() - lastRetryAt > 3000) {
            lastRetryAt = Date.now();
            ml.setLayerMode(desiredOn);
          }
        } else {
          localToggle = true;
        }
      }
      if (Object.keys(patch).length || localToggle) {
        if (localToggle) desiredOn = p.on;
        reportParams(patch, desiredOn);
        lastReported = { base: p.base, breathOn: p.breathOn, breath: p.breath,
                         gesture: p.gesture, emotion: p.emotion, emotionW: p.emotionW };
      }
    }
    if (p.building !== lastReportedBuilding) {
      lastReportedBuilding = p.building;
      reportPlayback(gesture ? gesture.name : "", gesture ? "play" : "idle", p.building);
    }
  }, 400);

  // ハートビート（§3.4、5秒間隔）
  setInterval(function () {
    var w = new Writer();
    w.str(1, A.sessionId); w.uint(2, Date.now());
    unary("Heartbeat", w.out()).catch(function () {});
  }, 5000);

  // SubscribeState（server-streaming）＋自動再接続
  var backoff = 1000;
  function subscribe() {
    var w = new Writer(); w.str(1, A.sessionId);
    fetch(BASE + "/SubscribeState", {
      method: "POST",
      headers: { "Content-Type": "application/grpc-web+proto", "X-Grpc-Web": "1",
                 "Authorization": "Bearer " + TOKEN },
      body: frame(w.out()),
    }).then(function (resp) {
      if (!resp.ok || !resp.body) throw new Error("subscribe HTTP " + resp.status);
      A.connected = true; backoff = 1000;
      var reader = resp.body.getReader();
      var buf = new Uint8Array(0);
      function pump() {
        return reader.read().then(function (r) {
          if (r.done) throw new Error("stream closed");
          var next = new Uint8Array(buf.length + r.value.length);
          next.set(buf); next.set(r.value, buf.length);
          buf = parseFrames(next, function (payload) {
            var ev = decodeEvent(payload);
            if (ev.kind === "state") applySnapshot(ev.state);
          }, function () {});
          return pump();
        });
      }
      return pump();
    }).catch(function (e) {
      A.connected = false;
      A.reconnects++;
      A.errors.push("subscribe: " + String(e));
      setTimeout(subscribe, backoff);
      backoff = Math.min(backoff * 2, 5000);
    });
  }
  subscribe();
})();
