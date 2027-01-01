import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import zlib from "node:zlib";

const ROOT = path.resolve(import.meta.dirname, "..");
const BIN = path.join(ROOT, "target", "sylphira");

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const tb = Buffer.from(type, "ascii");
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const crcInput = Buffer.concat([tb, data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(crcInput), 0);
  return Buffer.concat([len, tb, data, crc]);
}

function writeRgbaPng(filePath, w, h, rgbaBuf) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  const raw = Buffer.alloc(h * (1 + w * 4));
  for (let y = 0; y < h; y++) {
    raw[y * (1 + w * 4)] = 0;
    rgbaBuf.copy(raw, y * (1 + w * 4) + 1, y * w * 4, (y + 1) * w * 4);
  }
  const idat = zlib.deflateSync(raw);
  fs.writeFileSync(
    filePath,
    Buffer.concat([sig, pngChunk("IHDR", ihdr), pngChunk("IDAT", idat), pngChunk("IEND", Buffer.alloc(0))])
  );
}

function makeSolidPng(filePath, r, g, b, a) {
  const buf = Buffer.from([r, g, b, a, 0, 0, 0, 0]);
  writeRgbaPng(filePath, 2, 1, buf);
}

function makeBandedPng(filePath, w, h) {
  const buf = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    const c = y < Math.floor(h / 3) ? [255, 0, 0, 255] : y < Math.floor((h * 2) / 3) ? [0, 255, 0, 255] : [0, 0, 255, 255];
    for (let x = 0; x < w; x++) {
      const o = (y * w + x) * 4;
      buf[o] = c[0]; buf[o + 1] = c[1]; buf[o + 2] = c[2]; buf[o + 3] = c[3];
    }
  }
  writeRgbaPng(filePath, w, h, buf);
}

// Builds a real binary GLB VRM 1.0 bust/torso avatar with MToon materials, SpringBone, and morph target.
function makeVrmFixture(filePath) {
  const verts = [];
  const norms = [];
  const idx = [];
  function pushQuad(x0, y0, z0, x1, y1, z1, r) {
    const base = verts.length / 3;
    const pts = [
      [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
      [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ];
    for (const p of pts) {
      verts.push(p[0], p[1], p[2]);
      norms.push(0, 0, r);
    }
    const faces = [
      [4, 5, 6], [4, 6, 7], // front
      [1, 0, 3], [1, 3, 2], // back
      [3, 7, 6], [3, 6, 2], // top
      [0, 1, 5], [0, 5, 4], // bottom
      [5, 1, 2], [5, 2, 6], // right
      [0, 4, 7], [0, 7, 3], // left
    ];
    for (const f of faces) idx.push(base + f[0], base + f[1], base + f[2]);
  }
  // Torso + neck + head + hair side strand
  pushQuad(-0.22, 0.70, -0.10, 0.22, 1.22, 0.10, 1);
  pushQuad(-0.06, 1.20, -0.06, 0.06, 1.32, 0.06, 1);
  pushQuad(-0.15, 1.30, -0.13, 0.15, 1.60, 0.13, 1);
  pushQuad(0.14, 1.22, -0.05, 0.20, 1.56, 0.05, 1);
  pushQuad(-0.20, 1.22, -0.05, -0.14, 1.56, 0.05, 1);

  const vcount = verts.length / 3;
  const posBuf = Buffer.alloc(vcount * 12);
  const normBuf = Buffer.alloc(vcount * 12);
  const morphBuf = Buffer.alloc(vcount * 12);
  for (let i = 0; i < verts.length; i++) {
    posBuf.writeFloatLE(verts[i], i * 4);
    normBuf.writeFloatLE(norms[i], i * 4);
    morphBuf.writeFloatLE(i % 3 === 1 && verts[i] > 1.3 ? 0.04 : 0.0, i * 4);
  }
  const idxBuf = Buffer.alloc(idx.length * 2);
  for (let i = 0; i < idx.length; i++) idxBuf.writeUInt16LE(idx[i], i * 2);
  let bin = Buffer.concat([posBuf, normBuf, morphBuf, idxBuf]);
  if (bin.length % 4 !== 0) bin = Buffer.concat([bin, Buffer.alloc(4 - (bin.length % 4))]);

  const jsonObj = {
    asset: { version: "2.0" },
    buffers: [{ byteLength: bin.length }],
    bufferViews: [
      { buffer: 0, byteOffset: 0, byteLength: posBuf.length },
      { buffer: 0, byteOffset: posBuf.length, byteLength: normBuf.length },
      { buffer: 0, byteOffset: posBuf.length + normBuf.length, byteLength: morphBuf.length },
      { buffer: 0, byteOffset: posBuf.length + normBuf.length + morphBuf.length, byteLength: idxBuf.length },
    ],
    accessors: [
      { bufferView: 0, componentType: 5126, count: vcount, type: "VEC3" },
      { bufferView: 1, componentType: 5126, count: vcount, type: "VEC3" },
      { bufferView: 2, componentType: 5126, count: vcount, type: "VEC3" },
      { bufferView: 3, componentType: 5123, count: idx.length, type: "SCALAR" },
    ],
    materials: [
      {
        pbrMetallicRoughness: { baseColorFactor: [0.35, 0.50, 0.92, 1.0] },
        extensions: {
          VRMC_materials_mtoon: {
            shadeColorFactor: [0.15, 0.22, 0.48],
            shadingShiftFactor: -0.05,
            shadingToonyFactor: 0.85,
            parametricRimColorFactor: [0.4, 0.6, 1.0],
            parametricRimFresnelPowerFactor: 3.0,
            outlineWidthMode: "worldCoordinates",
            outlineWidthFactor: 0.008,
            outlineColorFactor: [0.08, 0.06, 0.14],
          },
        },
      },
    ],
    meshes: [
      {
        primitives: [
          {
            attributes: { POSITION: 0, NORMAL: 1 },
            indices: 3,
            material: 0,
            targets: [{ POSITION: 2 }],
          },
        ],
      },
    ],
    nodes: [
      { name: "hips", translation: [0, 0.8, 0], children: [1] },
      { name: "head", translation: [0, 0.6, 0], children: [2] },
      { name: "hair_strand", translation: [0.16, 0.0, 0.0] },
      { name: "body_mesh", mesh: 0 },
    ],
    extensions: {
      VRMC_vrm: {
        specVersion: "1.0",
        humanoid: { humanBones: { hips: { node: 0 }, head: { node: 1 } } },
      },
      VRMC_springBone: {
        springs: [{ joints: [{ node: 2, stiffness: 0.7, dragForce: 0.35, gravityPower: 0.2, hitRadius: 0.02 }] }],
      },
    },
  };
  let jbuf = Buffer.from(JSON.stringify(jsonObj), "utf8");
  if (jbuf.length % 4 !== 0) jbuf = Buffer.concat([jbuf, Buffer.alloc(4 - (jbuf.length % 4), 0x20)]);
  const total = 12 + 8 + jbuf.length + 8 + bin.length;
  const hdr = Buffer.alloc(12);
  hdr.write("glTF", 0, "ascii");
  hdr.writeUInt32LE(2, 4);
  hdr.writeUInt32LE(total, 8);
  const jh = Buffer.alloc(8);
  jh.writeUInt32LE(jbuf.length, 0);
  jh.writeUInt32LE(0x4e4f534a, 4);
  const bh = Buffer.alloc(8);
  bh.writeUInt32LE(bin.length, 0);
  bh.writeUInt32LE(0x004e4942, 4);
  fs.writeFileSync(filePath, Buffer.concat([hdr, jh, jbuf, bh, bin]));
}

function createSidecar(envOverride = {}) {
  const env = { ...process.env };
  delete env.SYLPHIRA_CUBISM_CORE_PATH;
  Object.assign(env, envOverride);
  const child = spawn(BIN, [], { stdio: ["pipe", "pipe", "pipe"], env });
  let buf = Buffer.alloc(0);
  const waiters = [];
  let closed = false;

  const pump = () => {
    while (waiters.length > 0) {
      const w = waiters[0];
      if (buf.length >= w.need) {
        const chunk = buf.subarray(0, w.need);
        buf = buf.subarray(w.need);
        waiters.shift();
        w.resolve(chunk);
      } else if (closed) {
        waiters.shift();
        w.reject(new Error("sidecar closed unexpectedly"));
      } else {
        break;
      }
    }
  };
  child.stdout.on("data", (d) => {
    buf = Buffer.concat([buf, d]);
    pump();
  });
  child.on("close", () => {
    closed = true;
    pump();
  });

  const readExact = (n) =>
    new Promise((resolve, reject) => {
      waiters.push({ need: n, resolve, reject });
      pump();
    });

  return {
    child,
    async exchange(obj) {
      const payload = Buffer.from(JSON.stringify(obj), "utf8");
      const lp = Buffer.alloc(4);
      lp.writeUInt32LE(payload.length, 0);
      child.stdin.write(lp);
      child.stdin.write(payload);
      const rlenBuf = await readExact(4);
      const rlen = rlenBuf.readUInt32LE(0);
      assert.ok(rlen >= 1 && rlen <= 8192, `header length out of bounds: ${rlen}`);
      const hbuf = await readExact(rlen);
      const header = JSON.parse(hbuf.toString("utf8"));
      const bytes = header.bytes;
      assert.ok(bytes >= 0 && bytes <= 640 * 640 * 4);
      const pixels = bytes > 0 ? await readExact(bytes) : Buffer.alloc(0);
      return { header, pixels };
    },
    waitExit() {
      return new Promise((resolve) => child.once("exit", (code, sig) => resolve({ code, sig })));
    },
    kill() {
      try { child.kill("SIGKILL"); } catch {}
    },
  };
}

function assertPremulBgra(pixels) {
  for (let i = 0; i < pixels.length; i += 4) {
    const b = pixels[i], g = pixels[i + 1], r = pixels[i + 2], a = pixels[i + 3];
    assert.ok(b <= a && g <= a && r <= a, `non-premultiplied pixel at ${i}: [${b},${g},${r},${a}]`);
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

test("static sprite premultiplied BGRA, framing & multi-state lip-sync", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-sprite-"));
  const p = createSidecar();
  try {
    const one = path.join(dir, "one.png");
    makeSolidPng(one, 128, 64, 32, 128);
    const { header: h0 } = await p.exchange({ type: "hello", version: 1 });
    assert.deepEqual(h0.formats, ["sprite", "live2d", "vrm"]);

    const { header: h1, pixels: px1 } = await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3,
    });
    assert.deepEqual(h1, { version: 1, ok: true, bytes: 24, width: 2, height: 3 });
    assert.deepEqual([...px1.subarray(8, 16)], [16, 32, 64, 128, 0, 0, 0, 0]);
    assertPremulBgra(px1);

    const { header: h2, pixels: px2 } = await p.exchange({ type: "update" });
    assert.deepEqual(h2, { version: 1, ok: true, bytes: 0 });
    assert.equal(px2.length, 0);
    assert.equal((await p.exchange({ type: "close" })).header.ok, true);
    assert.equal((await p.waitExit()).code, 0);

    // Multi-state sprite dir with framing check
    const sdir = path.join(dir, "states");
    fs.mkdirSync(sdir);
    makeSolidPng(path.join(sdir, "idle.png"), 255, 0, 0, 255);
    makeSolidPng(path.join(sdir, "talking.png"), 0, 255, 0, 255);
    makeSolidPng(path.join(sdir, "thinking.png"), 0, 0, 255, 255);
    const p2 = createSidecar();
    try {
      await p2.exchange({ type: "hello", version: 1 });
      const op = await p2.exchange({ type: "open", version: 1, format: "sprite", modelPath: sdir, width: 2, height: 1 });
      assert.deepEqual([...op.pixels.subarray(0, 4)], [0, 0, 255, 255]);
      await sleep(50);
      const th = await p2.exchange({ type: "update", state: "thinking" });
      assert.deepEqual([...th.pixels.subarray(0, 4)], [255, 0, 0, 255]);
      await sleep(50);
      const tk = await p2.exchange({ type: "update", state: "idle", open: 1 });
      assert.deepEqual([...tk.pixels.subarray(0, 4)], [0, 255, 0, 255]);
      await p2.exchange({ type: "close" });
      assert.equal((await p2.waitExit()).code, 0);
    } finally { p2.kill(); }

    // Banded framing test
    const banded = path.join(dir, "banded.png");
    makeBandedPng(banded, 30, 30);
    const p3 = createSidecar();
    try {
      await p3.exchange({ type: "hello", version: 1 });
      const bust = await p3.exchange({
        type: "open", version: 1, format: "sprite", modelPath: banded, width: 12, height: 12, framing: "bust",
      });
      assert.equal(bust.header.ok, true);
      assert.deepEqual([...bust.pixels.subarray(0, 4)], [0, 0, 255, 255]);
      for (let i = 0; i < bust.pixels.length; i += 4) {
        assert.notDeepEqual([...bust.pixels.subarray(i, i + 4)], [255, 0, 0, 255]);
      }
      await p3.exchange({ type: "close" });
    } finally { p3.kill(); }
  } finally {
    p.kill();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("VRM GLB open, full/waist/bust framing, update & --dump-sequence", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-vrm-"));
  const vrmPath = path.join(dir, "avatar.vrm");
  makeVrmFixture(vrmPath);
  try {
    for (const framing of ["full", "waist", "bust"]) {
      const p = createSidecar();
      try {
        await p.exchange({ type: "hello", version: 1 });
        const { header, pixels } = await p.exchange({
          type: "open", version: 1, format: "vrm", modelPath: vrmPath, width: 64, height: 64, framing,
        });
        assert.equal(header.ok, true);
        assert.equal(pixels.length, 64 * 64 * 4);
        assertPremulBgra(pixels);
        let opaque = 0;
        for (let i = 3; i < pixels.length; i += 4) if (pixels[i] > 0) opaque++;
        assert.ok(opaque > 50, `expected visible VRM pixels for framing=${framing}, got ${opaque}`);
        await sleep(50);
        const upd = await p.exchange({ type: "update", state: "talking", open: 0.85, form: 0.25 });
        assert.equal(upd.header.ok, true);
        assert.equal(upd.pixels.length, 64 * 64 * 4);
        assert.equal((await p.exchange({ type: "close" })).header.ok, true);
        assert.equal((await p.waitExit()).code, 0);
      } finally { p.kill(); }
    }

    // --dump-sequence emits 7 valid PNG files
    const seqDir = path.join(dir, "seq");
    const proc = spawn(BIN, ["--dump-sequence", seqDir, "--model", vrmPath, "--size", "160x160"], { stdio: "ignore" });
    const code = await new Promise((res) => proc.once("exit", res));
    assert.equal(code, 0);
    for (const name of [
      "01_neutral.png", "02_idle.png", "03_excited.png", "04_expression.png",
      "05_blink.png", "06_lipsync.png", "07_head_turn_physics.png",
    ]) {
      const fp = path.join(seqDir, name);
      const data = fs.readFileSync(fp);
      assert.ok(data.length > 100);
      assert.deepEqual([...data.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10]);
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("Live2D manifest open, cubismCorePath validation & protocol error safety", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-l2d-"));
  const core = path.join(dir, "libLive2DCubismCore.so");
  const validModel = path.join(dir, "hero.model3.json");
  const emptyModel = path.join(dir, "empty.model3.json");
  const texPng = path.join(dir, "atlas.png");
  const notVrm = path.join(dir, "not_vrm.png");
  fs.writeFileSync(core, "placeholder");
  makeSolidPng(texPng, 40, 120, 240, 255);
  makeSolidPng(notVrm, 255, 0, 0, 255);
  fs.writeFileSync(emptyModel, "{}");
  fs.writeFileSync(
    validModel,
    JSON.stringify({ Version: 3, FileReferences: { Moc: "hero.moc3", Textures: ["atlas.png"] } })
  );

  try {
    // 1. No core configured -> cubism_core_unconfigured, plus general error checks (no leaked paths!)
    const p1 = createSidecar();
    try {
      const r0 = await p1.exchange({ type: "open", version: 1, format: "sprite", modelPath: notVrm, width: 2, height: 1 });
      assert.equal(r0.header.error, "hello_required");
      assert.equal((await p1.exchange({ type: "hello", version: 2 })).header.error, "unsupported_version");
      await p1.exchange({ type: "hello", version: 1 });
      const rd = await p1.exchange({ type: "open", version: 1, format: "sprite", modelPath: notVrm, width: 641, height: 1 });
      assert.equal(rd.header.error, "invalid_dimensions");
      assert.equal(JSON.stringify(rd.header).includes(dir), false);
      const rp = await p1.exchange({ type: "open", version: 1, format: "sprite", modelPath: "relative.png", width: 2, height: 1 });
      assert.equal(rp.header.error, "invalid_model_path");
      const rl = await p1.exchange({ type: "open", version: 1, format: "live2d", modelPath: validModel, width: 32, height: 32 });
      assert.equal(rl.header.error, "cubism_core_unconfigured");
      assert.equal(JSON.stringify(rl.header).includes(dir), false);
      const rv = await p1.exchange({ type: "open", version: 1, format: "vrm", modelPath: notVrm, width: 32, height: 32 });
      assert.equal(rv.header.error, "invalid_vrm_path");
      p1.child.stdin.end();
      assert.equal((await p1.waitExit()).code, 0);
    } finally { p1.kill(); }

    // 2. Core configured -> mismatch rejected, empty manifest rejected, valid manifest renders premul BGRA!
    const p2 = createSidecar({ SYLPHIRA_CUBISM_CORE_PATH: core });
    try {
      await p2.exchange({ type: "hello", version: 1 });
      const mm = await p2.exchange({
        type: "open", version: 1, format: "live2d", modelPath: validModel, cubismCorePath: notVrm, width: 32, height: 32,
      });
      assert.equal(mm.header.error, "cubism_core_mismatch");
      assert.equal(JSON.stringify(mm.header).includes(dir), false);
      const em = await p2.exchange({
        type: "open", version: 1, format: "live2d", modelPath: emptyModel, cubismCorePath: core, width: 32, height: 32,
      });
      assert.equal(em.header.error, "live2d_open_failed");
      const ok = await p2.exchange({
        type: "open", version: 1, format: "live2d", modelPath: validModel, cubismCorePath: core, width: 32, height: 32,
      });
      assert.equal(ok.header.ok, true);
      assert.equal(ok.pixels.length, 32 * 32 * 4);
      assertPremulBgra(ok.pixels);
      assert.equal((await p2.exchange({ type: "update", state: "bogus" })).header.error, "invalid_state");
      await p2.exchange({ type: "close" });
      assert.equal((await p2.waitExit()).code, 0);
    } finally { p2.kill(); }

    // 3. Oversized length prefix terminates cleanly with non-zero exit
    const p3 = createSidecar();
    try {
      const bad = Buffer.alloc(4);
      bad.writeUInt32LE(8193, 0);
      p3.child.stdin.write(bad);
      const { code } = await p3.waitExit();
      assert.notEqual(code, 0);
    } finally { p3.kill(); }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

const SHM_MAGIC = 0x52345348;
const SHM_HDR_BYTES = 64;

function createPosixShmRing(name, capBytes) {
  const shmPath = path.join("/dev/shm", name);
  const fd = fs.openSync(shmPath, "w+", 0o600);
  fs.ftruncateSync(fd, SHM_HDR_BYTES + capBytes);
  const hdr = Buffer.alloc(SHM_HDR_BYTES);
  hdr.writeUInt32LE(SHM_MAGIC, 0);
  hdr.writeUInt32LE(capBytes, 4);
  fs.writeSync(fd, hdr, 0, SHM_HDR_BYTES, 0);
  return {
    name,
    shmPath,
    readFrame() {
      const h1 = Buffer.alloc(SHM_HDR_BYTES);
      fs.readSync(fd, h1, 0, SHM_HDR_BYTES, 0);
      const magic = h1.readUInt32LE(0);
      const cap = h1.readUInt32LE(4);
      const seq1 = h1.readUInt32LE(8);
      const width = h1.readUInt32LE(12);
      const height = h1.readUInt32LE(16);
      const fmt = h1.readUInt32LE(20);
      const stride = h1.readUInt32LE(24);
      const payloadLen = h1.readUInt32LE(28);
      const lock1 = h1.readUInt32LE(32);
      assert.equal(magic, SHM_MAGIC);
      assert.equal(lock1 & 1, 0);
      const pixels = Buffer.alloc(payloadLen);
      if (payloadLen > 0) fs.readSync(fd, pixels, 0, payloadLen, SHM_HDR_BYTES);
      const h2 = Buffer.alloc(SHM_HDR_BYTES);
      fs.readSync(fd, h2, 0, SHM_HDR_BYTES, 0);
      assert.equal(h2.readUInt32LE(32), lock1);
      assert.equal(h2.readUInt32LE(8), seq1);
      return { magic, cap, seq: seq1, width, height, fmt, stride, payloadLen, pixels };
    },
    unlink() {
      try { fs.closeSync(fd); } catch {}
      fs.rmSync(shmPath, { force: true });
    },
  };
}

function median(arr) {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

test("zero-copy shm_ring BGRA delivery, error safety & 7-trial paired latency", async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-shm-"));
  const tag = `${process.pid}-${Date.now()}`;
  const ring = createPosixShmRing(`syl-e2e-${tag}`, 640 * 640 * 4);
  const tiny = createPosixShmRing(`syl-tiny-${tag}`, 16);
  const p = createSidecar();
  const pStdio = createSidecar();
  const pShm = createSidecar();
  try {
    const one = path.join(dir, "one.png");
    makeSolidPng(one, 128, 64, 32, 128);
    await p.exchange({ type: "hello", version: 1 });

    // Error safety: empty, traversal, missing, undersized (no path leaks)
    assert.equal((await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3, shmName: "",
    })).header.error, "invalid_shm_name");
    const trav = await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3, shmName: "../escape",
    });
    assert.equal(trav.header.error, "shm_open_failed");
    assert.equal(JSON.stringify(trav.header).includes("/dev/shm"), false);
    assert.equal(JSON.stringify(trav.header).includes(".."), false);
    assert.equal((await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3, shmName: `syl-missing-${tag}`,
    })).header.error, "shm_open_failed");
    assert.equal((await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3, shmName: tiny.name,
    })).header.error, "shm_write_failed");

    // Static sprite exact premultiplied BGRA via shm_ring
    const { header: h1, pixels: px1 } = await p.exchange({
      type: "open", version: 1, format: "sprite", modelPath: one, width: 2, height: 3, shmName: ring.name,
    });
    assert.deepEqual(h1, { version: 1, ok: true, bytes: 0, width: 2, height: 3, shmSeq: 1 });
    assert.equal(px1.length, 0);
    const f1 = ring.readFrame();
    assert.equal(f1.seq, 1);
    assert.equal(f1.fmt, 2);
    assert.equal(f1.width, 2);
    assert.equal(f1.height, 3);
    assert.equal(f1.stride, 8);
    assert.equal(f1.payloadLen, 24);
    assert.deepEqual([...f1.pixels.subarray(8, 16)], [16, 32, 64, 128, 0, 0, 0, 0]);
    assertPremulBgra(f1.pixels);
    await p.exchange({ type: "close" });
    assert.equal((await p.waitExit()).code, 0);

    // 7-trial paired latency comparison on 640x640 multi-state sprite (1,638,400 B BGRA)
    const sdir = path.join(dir, "states");
    fs.mkdirSync(sdir);
    makeBandedPng(path.join(sdir, "idle.png"), 640, 640);
    makeBandedPng(path.join(sdir, "thinking.png"), 640, 640);
    makeBandedPng(path.join(sdir, "talking.png"), 640, 640);

    await pStdio.exchange({ type: "hello", version: 1 });
    await pShm.exchange({ type: "hello", version: 1 });
    const oStd = await pStdio.exchange({ type: "open", version: 1, format: "sprite", modelPath: sdir, width: 640, height: 640 });
    const oShm = await pShm.exchange({ type: "open", version: 1, format: "sprite", modelPath: sdir, width: 640, height: 640, shmName: ring.name });
    const fInit = ring.readFrame();
    assert.equal(oShm.header.shmSeq, fInit.seq);
    assert.equal(Buffer.compare(fInit.pixels, oStd.pixels), 0, "SHM BGRA must match stdio BGRA byte-for-byte");

    const stdioMs = [];
    const shmMs = [];
    const states = ["thinking", "idle"];
    for (let i = 0; i < 7; i++) {
      await sleep(40);
      const st = states[i % 2];
      const t0 = performance.now();
      const rs = await pStdio.exchange({ type: "update", state: st });
      stdioMs.push(performance.now() - t0);

      const t1 = performance.now();
      const rh = await pShm.exchange({ type: "update", state: st });
      const fr = ring.readFrame();
      shmMs.push(performance.now() - t1);

      assert.equal(rs.pixels.length, 640 * 640 * 4);
      assert.equal(rh.header.bytes, 0);
      assert.equal(fr.seq, rh.header.shmSeq);
      assert.equal(Buffer.compare(fr.pixels, rs.pixels), 0);
    }
    await pStdio.exchange({ type: "close" });
    await pShm.exchange({ type: "close" });
    await pStdio.waitExit();
    await pShm.waitExit();

    const medStdio = Number(median(stdioMs).toFixed(2));
    const medShm = Number(median(shmMs).toFixed(2));
    t.diagnostic(JSON.stringify({
      paired_trials: 7,
      size: "640x640",
      frame_bytes: 640 * 640 * 4,
      stdio_bgra_median_ms: medStdio,
      shm_ring_bgra_median_ms: medShm,
      speedup: Number((medStdio / medShm).toFixed(2)),
    }));
  } finally {
    p.kill();
    pStdio.kill();
    pShm.kill();
    ring.unlink();
    tiny.unlink();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// Builds a 2-frame 2x1 GIF89a: frame 0 = red (delay 50 ms), frame 1 = blue (delay 50 ms)
function makeAnimatedGif(filePath) {
  // Pack 3-bit LZW codes LSB-first: [clear(4), c, c, eoi(5)]
  function packLzw(c) {
    const bits = [4, c, c, 5];
    let val = 0;
    for (let i = 0; i < bits.length; i++) val |= bits[i] << (i * 3);
    return Buffer.from([2, val & 0xff, (val >> 8) & 0xff, 0]);
  }
  const buf = Buffer.concat([
    Buffer.from("GIF89a", "ascii"),
    Buffer.from([2, 0, 1, 0, 0x80, 0, 0]),
    Buffer.from([255, 0, 0, 0, 0, 255]), // GCT: 0=red, 1=blue
    // Frame 0: GCE delay=5cs (50ms), disposal=0, no transparency
    Buffer.from([0x21, 0xf9, 4, 0, 5, 0, 0, 0]),
    Buffer.from([0x2c, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2]),
    packLzw(0),
    // Frame 1: GCE delay=5cs (50ms), disposal=2, no transparency
    Buffer.from([0x21, 0xf9, 4, 0x08, 5, 0, 0, 0]),
    Buffer.from([0x2c, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2]),
    packLzw(1),
    Buffer.from([0x3b]),
  ]);
  fs.writeFileSync(filePath, buf);
}

// Builds a 2-frame 2x1 APNG: frame 0 = green (50 ms), frame 1 = orange (50 ms)
function makeAnimatedApng(filePath) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(2, 0); ihdr.writeUInt32BE(1, 4); ihdr[8] = 8; ihdr[9] = 6;
  const actl = Buffer.alloc(8);
  actl.writeUInt32BE(2, 0); actl.writeUInt32BE(0, 4);
  function fctl(seq, num, den, disp, blend) {
    const b = Buffer.alloc(26);
    b.writeUInt32BE(seq, 0);
    b.writeUInt32BE(2, 4); b.writeUInt32BE(1, 8);
    b.writeUInt32BE(0, 12); b.writeUInt32BE(0, 16);
    b.writeUInt16BE(num, 20); b.writeUInt16BE(den, 22);
    b[24] = disp; b[25] = blend;
    return b;
  }
  const f0Raw = Buffer.from([0, 0, 255, 0, 255, 0, 255, 0, 255]);
  const f1Raw = Buffer.from([0, 255, 128, 0, 255, 255, 128, 0, 255]);
  const f1Seq = Buffer.alloc(4);
  f1Seq.writeUInt32BE(2, 0);
  fs.writeFileSync(filePath, Buffer.concat([
    sig,
    pngChunk("IHDR", ihdr),
    pngChunk("acTL", actl),
    pngChunk("fcTL", fctl(0, 50, 1000, 0, 0)),
    pngChunk("IDAT", zlib.deflateSync(f0Raw)),
    pngChunk("fcTL", fctl(1, 50, 1000, 0, 0)),
    pngChunk("fdAT", Buffer.concat([f1Seq, zlib.deflateSync(f1Raw)])),
    pngChunk("IEND", Buffer.alloc(0)),
  ]));
}

// Builds a minimal spec-compliant 2x1 lossless WebP VP8L: RGBA(10, 200, 50, 255)
function makeLosslessWebp(filePath) {
  let acc = 0n, nbits = 0n;
  const push = (v, n) => { acc |= BigInt(v) << nbits; nbits += BigInt(n); };
  push(0, 1); // no transforms
  push(0, 1); // no color cache
  push(0, 1); // no meta huffman
  // Simple 1-symbol Huffman codes: G=200, R=10, B=50, A=255, Dist=0
  for (const sym of [200, 10, 50, 255]) {
    push(1, 1); push(0, 1); push(1, 1); push(sym, 8);
  }
  push(1, 1); push(0, 1); push(0, 1); push(0, 1);
  const blen = Number((nbits + 7n) / 8n);
  const stream = Buffer.alloc(blen);
  for (let i = 0; i < blen; i++) stream[i] = Number((acc >> BigInt(i * 8)) & 0xffn);
  const vp8lHdr = Buffer.alloc(5);
  vp8lHdr[0] = 0x2f;
  vp8lHdr.writeUInt32LE(0x10000001, 1); // w=2, h=1, alpha=1, ver=0
  const chunkData = Buffer.concat([vp8lHdr, stream]);
  const pad = chunkData.length & 1 ? Buffer.from([0]) : Buffer.alloc(0);
  const riff = Buffer.alloc(12);
  riff.write("RIFF", 0, "ascii");
  riff.writeUInt32LE(4 + 8 + chunkData.length + pad.length, 4);
  riff.write("WEBP", 8, "ascii");
  const ch = Buffer.alloc(8);
  ch.write("VP8L", 0, "ascii");
  ch.writeUInt32LE(chunkData.length, 4);
  fs.writeFileSync(filePath, Buffer.concat([riff, ch, chunkData, pad]));
}

test("animated GIF89a, animated APNG & WebP VP8L playback + lossy WebP rejection", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-anim-"));
  try {
    const gifPath = path.join(dir, "anim.gif");
    const apngPath = path.join(dir, "anim.apng");
    const webpPath = path.join(dir, "solid.webp");
    const lossyPath = path.join(dir, "lossy.webp");
    makeAnimatedGif(gifPath);
    makeAnimatedApng(apngPath);
    makeLosslessWebp(webpPath);
    const lossy = Buffer.alloc(28);
    lossy.write("RIFF", 0, "ascii"); lossy.writeUInt32LE(20, 4);
    lossy.write("WEBP", 8, "ascii"); lossy.write("VP8 ", 12, "ascii");
    lossy.writeUInt32LE(8, 16);
    fs.writeFileSync(lossyPath, lossy);

    // 1. GIF89a animation advances frame 0 (red) -> frame 1 (blue) -> frame 0 (red)
    const pg = createSidecar();
    try {
      await pg.exchange({ type: "hello", version: 1 });
      const og = await pg.exchange({ type: "open", version: 1, format: "sprite", modelPath: gifPath, width: 2, height: 1 });
      assert.equal(og.header.ok, true);
      assert.ok(og.header.nextFrameMs > 0, "GIF must report nextFrameMs > 0");
      assert.deepEqual([...og.pixels.subarray(0, 4)], [0, 0, 255, 255]);
      await sleep(70);
      const u1 = await pg.exchange({ type: "update" });
      assert.equal(u1.header.ok, true);
      assert.ok(u1.header.nextFrameMs > 0);
      assert.deepEqual([...u1.pixels.subarray(0, 4)], [255, 0, 0, 255]);
      await sleep(70);
      const u2 = await pg.exchange({ type: "update" });
      assert.deepEqual([...u2.pixels.subarray(0, 4)], [0, 0, 255, 255]);
      await pg.exchange({ type: "close" });
      assert.equal((await pg.waitExit()).code, 0);
    } finally { pg.kill(); }

    // 2. APNG animation advances frame 0 (green) -> frame 1 (orange)
    const pa = createSidecar();
    try {
      await pa.exchange({ type: "hello", version: 1 });
      const oa = await pa.exchange({ type: "open", version: 1, format: "sprite", modelPath: apngPath, width: 2, height: 1 });
      assert.equal(oa.header.ok, true);
      assert.ok(oa.header.nextFrameMs > 0, "APNG must report nextFrameMs > 0");
      assert.deepEqual([...oa.pixels.subarray(0, 4)], [0, 255, 0, 255]);
      await sleep(70);
      const u1 = await pa.exchange({ type: "update" });
      assert.equal(u1.header.ok, true);
      assert.deepEqual([...u1.pixels.subarray(0, 4)], [0, 128, 255, 255]);
      assertPremulBgra(u1.pixels);
      await pa.exchange({ type: "close" });
      assert.equal((await pa.waitExit()).code, 0);
    } finally { pa.kill(); }

    // 3. WebP VP8L lossless decodes exact BGRA, lossy VP8 rejected cleanly without leaking path
    const pw = createSidecar();
    try {
      await pw.exchange({ type: "hello", version: 1 });
      const ow = await pw.exchange({ type: "open", version: 1, format: "sprite", modelPath: webpPath, width: 2, height: 1 });
      assert.equal(ow.header.ok, true);
      assert.deepEqual([...ow.pixels.subarray(0, 4)], [50, 200, 10, 255]);
      assert.equal(ow.header.nextFrameMs, undefined);
      await pw.exchange({ type: "close" });
    } finally { pw.kill(); }

    const pl = createSidecar();
    try {
      await pl.exchange({ type: "hello", version: 1 });
      const ol = await pl.exchange({ type: "open", version: 1, format: "sprite", modelPath: lossyPath, width: 2, height: 1 });
      assert.equal(ol.header.ok, false);
      assert.equal(ol.header.error, "sprite_open_failed");
      assert.equal(JSON.stringify(ol.header).includes(dir), false);
      await pl.exchange({ type: "close" });
    } finally { pl.kill(); }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("sylphira host standalone presenter headless frames, chroma key & PPM output", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-host-"));
  try {
    const outPpm = path.join(dir, "host_vrm.ppm");
    const gifPath = path.join(dir, "anim.gif");
    const gifPpm = path.join(dir, "host_gif.ppm");
    makeAnimatedGif(gifPath);

    // 1. Procedural VRM with OBS chroma key + window flags + cursor follow + CUDA IPC probe
    const p1 = spawn(BIN, [
      "host",
      "--size", "128x128",
      "--chroma-key", "0,255,0",
      "--borderless",
      "--always-on-top",
      "--follow-cursor",
      "--cuda-ipc",
      "--headless-frames", "5",
      "--out-ppm", outPpm,
    ], { stdio: "pipe" });
    const c1 = await new Promise((res) => p1.once("exit", res));
    assert.equal(c1, 0);
    const ppm = fs.readFileSync(outPpm);
    const hdr = Buffer.from("P6\n128 128\n255\n", "ascii");
    assert.deepEqual(ppm.subarray(0, hdr.length), hdr);
    assert.equal(ppm.length, hdr.length + 128 * 128 * 3);
    let sawBg = false, sawAvatar = false;
    for (let i = hdr.length; i < ppm.length; i += 3) {
      if (ppm[i] === 0 && ppm[i + 1] === 255 && ppm[i + 2] === 0) sawBg = true;
      else sawAvatar = true;
    }
    assert.equal(sawBg, true, "host PPM must include chroma-key green background");
    assert.equal(sawAvatar, true, "host PPM must include rendered avatar pixels");

    // 2. Animated GIF sprite host presenter
    const p2 = spawn(BIN, [
      "host",
      "--sprite", gifPath,
      "--size", "64x64",
      "--transparent",
      "--headless-frames", "4",
      "--out-ppm", gifPpm,
    ], { stdio: "pipe" });
    const c2 = await new Promise((res) => p2.once("exit", res));
    assert.equal(c2, 0);
    const gppm = fs.readFileSync(gifPpm);
    const ghdr = Buffer.from("P6\n64 64\n255\n", "ascii");
    assert.deepEqual(gppm.subarray(0, ghdr.length), ghdr);
    assert.equal(gppm.length, ghdr.length + 64 * 64 * 3);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("opt-in Cubism Core dynamic dlopen/dlsym probe loads valid core cleanly", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-csm-"));
  try {
    const srcC = path.join(dir, "mock_csm.c");
    const coreSo = path.join(dir, "liblive2dcubismcore.so");
    const modelJson = path.join(dir, "probe.model3.json");
    const marker = path.join(dir, "probed.txt");
    fs.writeFileSync(
      srcC,
      `#include <stdint.h>
#include <stdio.h>
uint32_t csmGetVersion(void) {
  FILE *fp = fopen(${JSON.stringify(marker)}, "w");
  if (fp) { fputs("ok", fp); fclose(fp); }
  return 0x05000001U;
}
uint32_t csmGetLatestMocVersion(void) { return 5U; }
`
    );
    const cc = spawn("cc", ["-std=c11", "-O2", "-shared", "-fPIC", srcC, "-o", coreSo], { stdio: "ignore" });
    assert.equal(await new Promise((res) => cc.once("exit", res)), 0);
    fs.writeFileSync(modelJson, JSON.stringify({ Version: 3, FileReferences: { Moc: "probe.moc3" } }));

    const p = createSidecar({ SYLPHIRA_CUBISM_CORE_PATH: coreSo });
    try {
      await p.exchange({ type: "hello", version: 1 });
      const op = await p.exchange({
        type: "open", version: 1, format: "live2d", modelPath: modelJson, cubismCorePath: coreSo, width: 32, height: 32,
      });
      assert.equal(op.header.ok, true);
      assert.equal(op.pixels.length, 32 * 32 * 4);
      assertPremulBgra(op.pixels);
      assert.equal(fs.readFileSync(marker, "utf8"), "ok", "csmGetVersion should have been invoked via validated dlopen/dlsym");
      await p.exchange({ type: "close" });
      assert.equal((await p.waitExit()).code, 0);
    } finally { p.kill(); }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("full 19-symbol Cubism Core ABI stub: allowlist, deformation & pixel diff", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "syl-e2e-csm-full-"));
  const stubSrc = path.join(ROOT, "tests", "cubism_core_stub.c");
  const coreSo = path.join(dir, "liblive2dcubismcore.so");
  const badSo = path.join(dir, "evil_cubism_core.so");
  const mocPath = path.join(dir, "hero.moc3");
  const modelJson = path.join(dir, "hero.model3.json");
  const fallbackJson = path.join(dir, "fallback.model3.json");
  const unitBin = path.join(ROOT, "target", "sylphira_unit_test");

  try {
    const cc = spawn(
      "cc",
      ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", stubSrc, "-lm", "-o", coreSo],
      { stdio: "pipe" }
    );
    let ccErr = "";
    cc.stderr.on("data", (d) => { ccErr += d.toString(); });
    assert.equal(await new Promise((res) => cc.once("exit", res)), 0, `stub compile failed: ${ccErr}`);
    fs.copyFileSync(coreSo, badSo);

    // Valid 64-byte synthetic MOC3 header (magic "MOC3", version 5)
    const moc = Buffer.alloc(64);
    moc.write("MOC3", 0, "ascii");
    moc[4] = 5;
    fs.writeFileSync(mocPath, moc);
    fs.writeFileSync(modelJson, JSON.stringify({ Version: 3, FileReferences: { Moc: "hero.moc3" } }));
    fs.writeFileSync(fallbackJson, JSON.stringify({ Version: 3, FileReferences: { Moc: "missing.moc3" } }));

    // 1. Strict basename allowlist rejects non-allowlisted filename
    const pBad = createSidecar({ SYLPHIRA_CUBISM_CORE_PATH: badSo });
    try {
      await pBad.exchange({ type: "hello", version: 1 });
      const rej = await pBad.exchange({
        type: "open", version: 1, format: "live2d", modelPath: modelJson, cubismCorePath: badSo, width: 64, height: 64,
      });
      assert.equal(rej.header.ok, false);
      assert.equal(rej.header.error, "invalid_cubism_core_configuration");
      assert.equal(JSON.stringify(rej.header).includes(dir), false);
      pBad.child.stdin.end();
      assert.equal((await pBad.waitExit()).code, 0);
    } finally { pBad.kill(); }

    // 2. Capture fallback frame (no MOC file on disk) to prove stub rasterization is genuinely active
    const pFb = createSidecar({ SYLPHIRA_CUBISM_CORE_PATH: coreSo });
    let fallbackPx;
    try {
      await pFb.exchange({ type: "hello", version: 1 });
      const fb = await pFb.exchange({
        type: "open", version: 1, format: "live2d", modelPath: fallbackJson, cubismCorePath: coreSo, width: 64, height: 64,
      });
      assert.equal(fb.header.ok, true);
      assertPremulBgra(fb.pixels);
      fallbackPx = fb.pixels;
      await pFb.exchange({ type: "close" });
      assert.equal((await pFb.waitExit()).code, 0);
    } finally { pFb.kill(); }

    // 3. Full 19-symbol Cubism Core load + render-order sorting + parameter-driven pixel diff
    const p = createSidecar({ SYLPHIRA_CUBISM_CORE_PATH: coreSo });
    try {
      await p.exchange({ type: "hello", version: 1 });
      const f0 = await p.exchange({
        type: "open", version: 1, format: "live2d", modelPath: modelJson, cubismCorePath: coreSo, width: 64, height: 64,
      });
      assert.equal(f0.header.ok, true);
      assert.equal(f0.pixels.length, 64 * 64 * 4);
      assertPremulBgra(f0.pixels);
      assert.notEqual(Buffer.compare(f0.pixels, fallbackPx), 0, "Cubism Core frame must differ from fallback renderer");

      // Painter sort check: Mouth (idx 0, order 30) must render above FaceBase (idx 3, order 10)
      const mouthIdx = (37 * 64 + 32) * 4;
      assert.deepEqual([...f0.pixels.subarray(mouthIdx, mouthIdx + 4)], [108, 82, 206, 255]);

      // ParamMouthOpenY = 1.0 alone deforms mouth vertices and changes rendered pixels
      await sleep(50);
      const fMouth = await p.exchange({ type: "update", open: 1.0, angleX: 0 });
      assert.equal(fMouth.header.ok, true);
      assertPremulBgra(fMouth.pixels);
      assert.notEqual(Buffer.compare(f0.pixels, fMouth.pixels), 0, "ParamMouthOpenY update must change pixels");
      // Lower mouth pixel (y=42, x=32) turns mouth rose-red only when jaw drops open
      const jawIdx = (42 * 64 + 32) * 4;
      assert.notDeepEqual([...f0.pixels.subarray(jawIdx, jawIdx + 4)], [108, 82, 206, 255]);
      assert.deepEqual([...fMouth.pixels.subarray(jawIdx, jawIdx + 4)], [108, 82, 206, 255]);

      // ParamAngleX = 25.0 alone shifts/rotates vertices and changes rendered pixels
      await sleep(50);
      const fRot = await p.exchange({ type: "update", open: 0.0, angleX: 25 });
      assert.equal(fRot.header.ok, true);
      assertPremulBgra(fRot.pixels);
      let diffRot = 0;
      for (let i = 0; i < f0.pixels.length; i += 4) {
        if (f0.pixels[i] !== fRot.pixels[i] || f0.pixels[i + 1] !== fRot.pixels[i + 1] ||
            f0.pixels[i + 2] !== fRot.pixels[i + 2] || f0.pixels[i + 3] !== fRot.pixels[i + 3]) {
          diffRot++;
        }
      }
      assert.ok(diffRot > 100, `ParamAngleX=25 should alter >100 pixels, got ${diffRot}`);
      await p.exchange({ type: "close" });
      assert.equal((await p.waitExit()).code, 0);
    } finally { p.kill(); }

    // 4. Direct vertex-coordinate deformation check through sylphira_unit_test
    assert.ok(fs.existsSync(unitBin), "target/sylphira_unit_test must be built via ./build.sh --test");
    const uEnv = { ...process.env, SYLPHIRA_CUBISM_CORE_PATH: coreSo, SYLPHIRA_TEST_MOC_PATH: mocPath };
    const uProc = spawn(unitBin, [], { env: uEnv, stdio: "pipe" });
    let uOut = "";
    let uErr = "";
    uProc.stdout.on("data", (d) => { uOut += d.toString(); });
    uProc.stderr.on("data", (d) => { uErr += d.toString(); });
    const uCode = await new Promise((res) => uProc.once("exit", res));
    assert.equal(uCode, 0, `unit test with Cubism stub failed:\n${uOut}\n${uErr}`);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});




