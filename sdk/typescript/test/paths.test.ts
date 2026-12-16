// The socket path rule and BLAKE3, against what the Rust code computes, and the checks made
// before a key is sent.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";

import * as marion from "../src/index.ts";
import * as paths from "../src/paths.ts";
import { FIXTURES } from "./fake-supervisor.ts";

// BLAKE3 of bytes i % 251 for i in 0..n, from the Rust `blake3` crate marion uses: one block, a
// block boundary, one chunk, and trees of several chunks.
const BLAKE3_VECTORS: Record<number, string> = {
  0: "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
  1: "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213",
  64: "4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98",
  65: "de1e5fa0be70df6d2be8fffd0e99ceaa8eb6e8c93a63f2d8d1c30ecb6b263dee",
  1024: "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
  1025: "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
  3073: "7124b49501012f81cc7f11ca069ec9226cecb8a2c850cfe644e327d22d3e1cd3",
  4097: "9b4052b38f1c5fc8b1f9ff7ac7b27cd242487b3d890d15c96a1c25b8aa0fb995",
  8193: "bab6c09cb8ce8cf459261398d2e7aef35700bf488116ceb94a36d0f5f1b7bc3b",
};

interface PathCase {
  fallback: boolean;
  fallback_key: string;
  project_hash: string;
  root: string;
  socket: string;
  state: string;
  uid: number;
}

function scratch(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), "mn-sdk-paths-"));
}

describe("blake3", () => {
  for (const [n, expected] of Object.entries(BLAKE3_VECTORS)) {
    test(`${n} bytes`, () => {
      const data = Uint8Array.from({ length: Number(n) }, (_, i) => i % 251);
      assert.equal(paths.blake3Hex(data), expected);
    });
  }
});

describe("socket path", () => {
  const cases = (JSON.parse(fs.readFileSync(path.join(FIXTURES, "paths.json"), "utf8")) as { cases: PathCase[] }).cases;

  test("the fixtures hold both cases", () => {
    assert.deepEqual(new Set(cases.map((c) => c.fallback)), new Set([false, true]));
  });

  for (const c of cases) {
    test(`the Rust rule for ${c.state}`, () => {
      assert.equal(paths.projectHash(c.root), c.project_hash);
      assert.equal(paths.fallbackKey(c.state, c.root), c.fallback_key);
      assert.deepEqual(paths.socketPath(c.state, c.root, c.uid), { path: c.socket, fallback: c.fallback });
    });
  }

  test("the state directory follows marion's precedence", () => {
    assert.equal(paths.stateDir(undefined, { MARION_STATE_DIR: "", XDG_STATE_HOME: "/x", HOME: "/h" }), "/x/marion");
    assert.equal(paths.stateDir(undefined, { MARION_STATE_DIR: "/m", XDG_STATE_HOME: "/x", HOME: "/h" }), "/m");
    assert.equal(paths.stateDir("/explicit", { MARION_STATE_DIR: "/m" }), "/explicit");
    assert.equal(paths.stateDir(undefined, { MARION_STATE_DIR: "", XDG_STATE_HOME: "", HOME: "/h" }), "/h/.local/state/marion");
    assert.throws(() => paths.stateDir(undefined, {}), marion.NotFound);
  });

  test("outside git the root is the directory", () => {
    const d = scratch();
    try {
      assert.equal(paths.projectRoot(d), fs.realpathSync(d));
    } finally {
      fs.rmSync(d, { recursive: true });
    }
  });
});

describe("before the key is sent", () => {
  const uid = paths.ownUid();

  test("an unsafe fallback directory is refused", () => {
    const d = scratch();
    try {
      const loose = path.join(d, "loose");
      fs.mkdirSync(loose);
      fs.chmodSync(loose, 0o777);
      assert.throws(() => paths.checkFallbackDir(loose, uid), marion.Refused);
      const tight = path.join(d, "tight");
      fs.mkdirSync(tight, { mode: 0o700 });
      paths.checkFallbackDir(tight, uid);
      paths.checkFallbackDir(path.join(d, "absent"), uid);
      assert.throws(() => paths.checkFallbackDir(tight, uid + 1), /owned by uid/);
    } finally {
      fs.rmSync(d, { recursive: true });
    }
  });

  test("a key others can read is refused and its content never named", () => {
    const d = scratch();
    try {
      const key = path.join(d, "operator.key");
      fs.writeFileSync(key, "fake-operator-key-for-tests-only");
      fs.chmodSync(key, 0o644);
      const error = (() => {
        try {
          paths.readSecretFile(key, "operator key");
        } catch (e) {
          return e;
        }
        return assert.fail("read");
      })();
      assert.ok(error instanceof marion.Refused);
      assert.ok(!String(error).includes("fake-operator-key"));
      fs.chmodSync(key, 0o600);
      assert.equal(paths.readSecretFile(key, "operator key"), "fake-operator-key-for-tests-only");
      assert.throws(() => paths.readSecretFile(path.join(d, "absent"), "operator key"), marion.NotFound);
      fs.writeFileSync(key, "\n");
      assert.throws(() => paths.readSecretFile(key, "operator key"), /is empty/);
    } finally {
      fs.rmSync(d, { recursive: true });
    }
  });

  test("only a socket this user owns, in a directory no one else can write, is trusted", async () => {
    // /tmp: a unix socket path must fit in 103 bytes.
    const d = fs.mkdtempSync("/tmp/mn-sdk-sock-");
    const socket = path.join(d, "s.sock");
    const server = net.createServer();
    await new Promise<void>((resolve) => server.listen(socket, resolve));
    try {
      const id = paths.checkSocket(socket, uid);
      assert.equal(id.ino, fs.statSync(socket).ino);
      // Another user's socket, as far as the check can tell.
      assert.throws(() => paths.checkSocket(socket, uid + 1), /not by this user|owned by uid/);
      // A directory group or other can write into.
      fs.chmodSync(d, 0o777);
      assert.throws(() => paths.checkSocket(socket, uid), /can write into it/);
      fs.chmodSync(d, 0o700);
      // A file that is not a socket, and a symlink to the socket.
      const plain = path.join(d, "plain");
      fs.writeFileSync(plain, "");
      assert.throws(() => paths.checkSocket(plain, uid), /not a unix socket/);
      const link = path.join(d, "link.sock");
      fs.symlinkSync(socket, link);
      assert.throws(() => paths.checkSocket(link, uid), /not a unix socket/);
      assert.throws(() => paths.checkSocket(path.join(d, "absent.sock"), uid), marion.NotFound);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      fs.rmSync(d, { recursive: true, force: true });
    }
  });

  test("connect refuses an untrusted socket before sending anything", async () => {
    const d = fs.mkdtempSync("/tmp/mn-sdk-sock-");
    const socket = path.join(d, "s.sock");
    const state = path.join(d, "state");
    fs.mkdirSync(state, { mode: 0o700 });
    fs.writeFileSync(path.join(state, "operator.key"), "fake-operator-key-for-tests-only", { mode: 0o600 });
    let received = "";
    const server = net.createServer((s) => s.on("data", (b) => (received += b.toString())));
    await new Promise<void>((resolve) => server.listen(socket, resolve));
    try {
      fs.chmodSync(d, 0o777);
      await assert.rejects(marion.connect({ repo: d, stateDir: state, socketPath: socket }), marion.Refused);
      await new Promise((resolve) => setTimeout(resolve, 20));
      assert.equal(received, "");
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      fs.rmSync(d, { recursive: true, force: true });
    }
  });
});
