import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

const ROOT = path.resolve(import.meta.dirname, "..");
const BIN = path.join(ROOT, "target", "sylphira");
const TRIALS = 7;

function median(arr) {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

function makeSpritePng(filePath) {
  const w = 128, h = 128;
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 6;
  const raw = Buffer.alloc(h * (1 + w * 4));
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const o = y * (1 + w * 4) + 1 + x * 4;
      raw[o] = 100; raw[o + 1] = 160; raw[o + 2] = 240; raw[o + 3] = 255;
    }
  }
  const chunk = (t, d) => {
    const tb = Buffer.from(t, "ascii");
    const l = Buffer.alloc(4); l.writeUInt32BE(d.length, 0);
    let c = 0xffffffff;
    for (const b of Buffer.concat([tb, d])) {
      c ^= b;
      for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    }
    const cb = Buffer.alloc(4); cb.writeUInt32BE((c ^ 0xffffffff) >>> 0, 0);
    return Buffer.concat([l, tb, d, cb]);
  };
  fs.writeFileSync(filePath, Buffer.concat([sig, chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]));
}

async function measureColdHello() {
  const t0 = performance.now();
  const child = spawn(BIN, [], { stdio: ["pipe", "pipe", "ignore"] });
  try {
    const payload = Buffer.from('{"type":"hello","version":1}');
    const lp = Buffer.alloc(4); lp.writeUInt32LE(payload.length, 0);
    child.stdin.write(lp); child.stdin.write(payload);
    await new Promise((res, rej) => {
      let buf = Buffer.alloc(0);
      child.stdout.on("data", (d) => {
        buf = Buffer.concat([buf, d]);
        if (buf.length >= 4 && buf.length >= 4 + buf.readUInt32LE(0)) res();
      });
      child.once("error", rej);
      child.once("exit", () => res());
    });
    const dt = performance.now() - t0;
    const cl = Buffer.from('{"type":"close"}');
    const cp = Buffer.alloc(4); cp.writeUInt32LE(cl.length, 0);
    child.stdin.write(cp); child.stdin.write(cl);
    await new Promise((r) => child.once("exit", r));
    return dt;
  } finally {
    try { child.kill("SIGKILL"); } catch {}
  }
}

async function measureSpriteLatency(spriteDir) {
  const child = spawn(BIN, [], { stdio: ["pipe", "pipe", "ignore"] });
  let buf = Buffer.alloc(0);
  const waiters = [];
  const pump = () => {
    while (waiters.length > 0 && buf.length >= waiters[0].n) {
      const w = waiters.shift();
      const c = buf.subarray(0, w.n); buf = buf.subarray(w.n);
      w.res(c);
    }
  };
  child.stdout.on("data", (d) => { buf = Buffer.concat([buf, d]); pump(); });
  const readN = (n) => new Promise((res) => { waiters.push({ n, res }); pump(); });
  const xchg = async (o) => {
    const p = Buffer.from(JSON.stringify(o));
    const lp = Buffer.alloc(4); lp.writeUInt32LE(p.length, 0);
    child.stdin.write(lp); child.stdin.write(p);
    const rl = (await readN(4)).readUInt32LE(0);
    const h = JSON.parse((await readN(rl)).toString("utf8"));
    if (h.bytes > 0) await readN(h.bytes);
    return h;
  };
  try {
    await xchg({ type: "hello", version: 1 });
    await xchg({ type: "open", version: 1, format: "sprite", modelPath: spriteDir, width: 128, height: 128 });
    await new Promise((r) => setTimeout(r, 40));
    const t0 = performance.now();
    await xchg({ type: "update", state: "thinking", open: 0.9 });
    const dt = performance.now() - t0;
    await xchg({ type: "close" });
    await new Promise((r) => child.once("exit", r));
    return dt;
  } finally {
    try { child.kill("SIGKILL"); } catch {}
  }
}

function runVrmBench(size) {
  const r = spawnSync(BIN, ["--headless-benchmark", "600", "--size", size], { encoding: "utf8" });
  if (r.status !== 0) throw new Error(`benchmark failed (${size}): ${r.stderr}`);
  return JSON.parse(r.stdout.trim());
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-bench-"));
try {
  makeSpritePng(path.join(tmpDir, "idle.png"));
  makeSpritePng(path.join(tmpDir, "thinking.png"));
  makeSpritePng(path.join(tmpDir, "talking.png"));

  const binBytes = fs.statSync(BIN).size;
  const coldHello = [];
  const spriteUpd = [];
  const bench640 = [];
  const bench1080 = [];

  for (let i = 0; i < TRIALS; i++) {
    coldHello.push(await measureColdHello());
    spriteUpd.push(await measureSpriteLatency(tmpDir));
    bench640.push(runVrmBench("640x640"));
    bench1080.push(runVrmBench("1920x1080"));
  }

  const report = {
    binary_bytes: binBytes,
    trials: TRIALS,
    cold_hello_ms: {
      median: +median(coldHello).toFixed(2),
      samples: coldHello.map((v) => +v.toFixed(2)),
    },
    sprite_update_ms: {
      median: +median(spriteUpd).toFixed(2),
      samples: spriteUpd.map((v) => +v.toFixed(2)),
    },
    vrm_640x640_600f: {
      median_fps: +median(bench640.map((b) => b.fps)).toFixed(1),
      median_mean_ms: +median(bench640.map((b) => b.mean_ms)).toFixed(3),
      median_p95_ms: +median(bench640.map((b) => b.p95_ms)).toFixed(3),
      max_rss_kb: Math.max(...bench640.map((b) => b.rss_kb)),
    },
    vrm_1920x1080_600f: {
      median_fps: +median(bench1080.map((b) => b.fps)).toFixed(1),
      median_mean_ms: +median(bench1080.map((b) => b.mean_ms)).toFixed(3),
      median_p95_ms: +median(bench1080.map((b) => b.p95_ms)).toFixed(3),
      max_rss_kb: Math.max(...bench1080.map((b) => b.rss_kb)),
    },
  };
  console.log(JSON.stringify(report, null, 2));
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
