/**
 * Where a supervisor's socket and the operator's key live, by the rule marion's own clients use,
 * and the checks made before a key is sent.
 *
 * The socket is `<state>/<project-hash>/supervisor.sock`, where `<project-hash>` is the first 12
 * hex characters of BLAKE3 over the canonical git common directory of the repository. When that
 * path does not fit a unix socket (103 bytes), it is `/tmp/marion-<uid>/<key>.sock` instead, with
 * `<key>` the first 12 hex characters of BLAKE3 over the state directory and the project root
 * joined by a NUL. `sdk/fixtures/paths.json` holds both cases as the Rust code computes them.
 *
 * BLAKE3 is not in Node's standard library, so a small implementation of it is here. It hashes a
 * path, so speed does not matter.
 */

import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";

import { NotFound, Refused } from "./errors.ts";

export const MAX_SOCKET_PATH_BYTES = 103;
export const PROJECT_HASH_LEN = 12;

// -------------------------------------------------------------------------------------------------
// BLAKE3, default hash mode, 32-byte output.
// -------------------------------------------------------------------------------------------------

const IV = [
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];
const PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const CHUNK_START = 1;
const CHUNK_END = 2;
const PARENT = 4;
const ROOT = 8;
const BLOCK_LEN = 64;
const CHUNK_LEN = 1024;

function rotr(x: number, n: number): number {
  return ((x >>> n) | (x << (32 - n))) >>> 0;
}

function g(s: number[], a: number, b: number, c: number, d: number, x: number, y: number): void {
  s[a] = (s[a]! + s[b]! + x) >>> 0;
  s[d] = rotr(s[d]! ^ s[a]!, 16);
  s[c] = (s[c]! + s[d]!) >>> 0;
  s[b] = rotr(s[b]! ^ s[c]!, 12);
  s[a] = (s[a]! + s[b]! + y) >>> 0;
  s[d] = rotr(s[d]! ^ s[a]!, 8);
  s[c] = (s[c]! + s[d]!) >>> 0;
  s[b] = rotr(s[b]! ^ s[c]!, 7);
}

function compress(cv: number[], block: number[], counter: number, blockLen: number, flags: number): number[] {
  const s = [...cv, IV[0]!, IV[1]!, IV[2]!, IV[3]!, counter >>> 0, Math.floor(counter / 2 ** 32) >>> 0, blockLen, flags];
  let m = [...block];
  for (let round = 0; round < 7; round++) {
    g(s, 0, 4, 8, 12, m[0]!, m[1]!);
    g(s, 1, 5, 9, 13, m[2]!, m[3]!);
    g(s, 2, 6, 10, 14, m[4]!, m[5]!);
    g(s, 3, 7, 11, 15, m[6]!, m[7]!);
    g(s, 0, 5, 10, 15, m[8]!, m[9]!);
    g(s, 1, 6, 11, 12, m[10]!, m[11]!);
    g(s, 2, 7, 8, 13, m[12]!, m[13]!);
    g(s, 3, 4, 9, 14, m[14]!, m[15]!);
    if (round < 6) m = PERMUTATION.map((i) => m[i]!);
  }
  for (let i = 0; i < 8; i++) {
    s[i] = (s[i]! ^ s[i + 8]!) >>> 0;
    s[i + 8] = (s[i + 8]! ^ cv[i]!) >>> 0;
  }
  return s;
}

function words(block: Uint8Array): number[] {
  const padded = new Uint8Array(BLOCK_LEN);
  padded.set(block);
  const view = new DataView(padded.buffer);
  return Array.from({ length: 16 }, (_, i) => view.getUint32(i * 4, true));
}

/** The last compression of a chunk or a parent, before it is known whether it is the root. */
interface Output {
  cv: number[];
  block: number[];
  counter: number;
  blockLen: number;
  flags: number;
}

function chainingValue(o: Output): number[] {
  return compress(o.cv, o.block, o.counter, o.blockLen, o.flags).slice(0, 8);
}

function rootBytes(o: Output): Uint8Array {
  const out = compress(o.cv, o.block, 0, o.blockLen, o.flags | ROOT).slice(0, 8);
  const bytes = new Uint8Array(32);
  const view = new DataView(bytes.buffer);
  out.forEach((w, i) => view.setUint32(i * 4, w, true));
  return bytes;
}

function slices(data: Uint8Array, size: number): Uint8Array[] {
  const out: Uint8Array[] = [];
  for (let i = 0; i < data.length; i += size) out.push(data.subarray(i, i + size));
  return out.length > 0 ? out : [new Uint8Array(0)];
}

function chunkOutput(chunk: Uint8Array, counter: number): Output {
  const blocks = slices(chunk, BLOCK_LEN);
  let cv = [...IV];
  blocks.slice(0, -1).forEach((block, i) => {
    cv = compress(cv, words(block), counter, BLOCK_LEN, i === 0 ? CHUNK_START : 0).slice(0, 8);
  });
  const last = blocks[blocks.length - 1]!;
  const flags = CHUNK_END | (blocks.length === 1 ? CHUNK_START : 0);
  return { cv, block: words(last), counter, blockLen: last.length, flags };
}

function parentOutput(left: number[], right: number[]): Output {
  return { cv: [...IV], block: [...left, ...right], counter: 0, blockLen: BLOCK_LEN, flags: PARENT };
}

/** BLAKE3 of `data`, 32 bytes, as lowercase hex. */
export function blake3Hex(data: Uint8Array): string {
  const chunks = slices(data, CHUNK_LEN);
  const stack: number[][] = [];
  chunks.slice(0, -1).forEach((chunk, counter) => {
    let cv = chainingValue(chunkOutput(chunk, counter));
    let total = counter + 1;
    while ((total & 1) === 0) {
      cv = chainingValue(parentOutput(stack.pop()!, cv));
      total >>= 1;
    }
    stack.push(cv);
  });
  let output = chunkOutput(chunks[chunks.length - 1]!, chunks.length - 1);
  while (stack.length > 0) output = parentOutput(stack.pop()!, chainingValue(output));
  return Buffer.from(rootBytes(output)).toString("hex");
}

// -------------------------------------------------------------------------------------------------
// The paths.
// -------------------------------------------------------------------------------------------------

function nonEmpty(v: string | undefined): string | undefined {
  return v === undefined || v === "" ? undefined : v;
}

/** `explicit`, else `$MARION_STATE_DIR`, else `$XDG_STATE_HOME/marion`, else
 * `$HOME/.local/state/marion`. An empty variable counts as unset. */
export function stateDir(explicit?: string, env: NodeJS.ProcessEnv = process.env): string {
  const chosen = nonEmpty(explicit) ?? nonEmpty(env["MARION_STATE_DIR"]);
  if (chosen !== undefined) return chosen;
  const xdg = nonEmpty(env["XDG_STATE_HOME"]);
  if (xdg !== undefined) return path.join(xdg, "marion");
  const home = nonEmpty(env["HOME"]);
  if (home !== undefined) return path.join(home, ".local", "state", "marion");
  throw new NotFound(
    "marion cannot find its state directory: none of MARION_STATE_DIR, XDG_STATE_HOME or HOME is " +
      "set. Pass stateDir to connect().",
  );
}

/** `p` with every symlink resolved, or `p` made absolute where it does not exist. */
export function realpath(p: string): string {
  try {
    return fs.realpathSync(p);
  } catch {
    return path.resolve(p);
  }
}

/** `s` as one shell word, quoted only where it needs to be (Python's `shlex.quote`). */
export function shellQuote(s: string): string {
  if (s !== "" && /^[\w@%+=:,./-]+$/.test(s)) return s;
  return `'${s.replaceAll("'", `'"'"'`)}'`;
}

/** The command that starts a supervisor for `repo`: any marion verb that needs one starts one
 * where none is listening, and it stays up while a client is connected. `runs list` changes
 * nothing. `stateDir` is named only when the caller named one. */
export function startCommand(repo: string, stateDir?: string): string {
  const start = `marion runs list --repo ${shellQuote(repo)}`;
  return stateDir === undefined ? start : `${start} --state-dir ${shellQuote(stateDir)}`;
}

/** The git common directory of `repo`, canonical, or `repo` itself outside git. */
export function projectRoot(repo: string): string {
  let common: string;
  try {
    common = execFileSync("git", ["rev-parse", "--git-common-dir"], {
      cwd: repo,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return realpath(repo);
  }
  if (common === "") return realpath(repo);
  return realpath(path.isAbsolute(common) ? common : path.join(repo, common));
}

export function projectHash(root: string): string {
  return blake3Hex(Buffer.from(root)).slice(0, PROJECT_HASH_LEN);
}

export function fallbackKey(state: string, root: string): string {
  return blake3Hex(Buffer.concat([Buffer.from(state), Buffer.from([0]), Buffer.from(root)])).slice(
    0,
    PROJECT_HASH_LEN,
  );
}

/** The socket for `(state, root)`, and whether the `/tmp` fallback was taken. */
export function socketPath(state: string, root: string, uid: number): { path: string; fallback: boolean } {
  const primary = path.join(state, projectHash(root), "supervisor.sock");
  if (Buffer.byteLength(primary) <= MAX_SOCKET_PATH_BYTES) return { path: primary, fallback: false };
  return { path: path.join(`/tmp/marion-${uid}`, `${fallbackKey(state, root)}.sock`), fallback: true };
}

/** This process's uid. A unix socket and an owner-only key need one. */
export function ownUid(): number {
  if (typeof process.getuid !== "function") {
    throw new Refused("marion's SDK needs a POSIX system: this process has no uid");
  }
  return process.getuid();
}

/** Why a directory another user could have made or could write into is unsafe, or nothing. */
function directoryFaults(st: fs.Stats, uid: number): string[] {
  const faults: string[] = [];
  if (st.isSymbolicLink()) faults.push("it is a symlink");
  else if (!st.isDirectory()) faults.push("it is not a directory");
  if (st.uid !== uid) faults.push(`it is owned by uid ${st.uid} and not ${uid}`);
  return faults;
}

/** Refuse a `/tmp` fallback directory another user could have made or could write into. */
export function checkFallbackDir(directory: string, uid: number): void {
  let st: fs.Stats;
  try {
    st = fs.lstatSync(directory);
  } catch {
    return;
  }
  const faults = directoryFaults(st, uid);
  if ((st.mode & 0o077) !== 0) {
    faults.push(`its mode is ${(st.mode & 0o7777).toString(8)} and group or other can write into it`);
  }
  if (faults.length > 0) {
    throw new Refused(`marion will not use the socket directory ${directory}: ${faults.join("; ")}`);
  }
}

/** A key or token file: owner-only, one line, not empty. Its content is never put in a message. */
export function readSecretFile(file: string, what: string, uid: number = ownUid()): string {
  let st: fs.Stats;
  try {
    st = fs.statSync(file);
  } catch {
    throw new NotFound(
      `there is no ${what} at ${file}. A supervisor writes it when it starts; start one with ` +
        "`marion` in this repository first.",
    );
  }
  if ((st.mode & 0o077) !== 0) {
    throw new Refused(`the ${what} at ${file} can be read by other users, so marion will not use it`);
  }
  if (st.uid !== uid) throw new Refused(`the ${what} at ${file} is not owned by this user`);
  const fd = fs.openSync(file, "r");
  let text: string;
  try {
    const buffer = Buffer.alloc(4096);
    const read = fs.readSync(fd, buffer, 0, buffer.length, 0);
    text = buffer.subarray(0, read).toString("utf8").trim();
  } finally {
    fs.closeSync(fd);
  }
  if (text === "") throw new Refused(`the ${what} at ${file} is empty`);
  return text;
}

/** The socket file's identity, for telling whether it was swapped while connecting. */
export interface SocketIdentity {
  dev: number;
  ino: number;
}

/**
 * Who serves the socket at `socket`, as far as Node can tell without the kernel's peer
 * credentials (Node has no `SO_PEERCRED` / `LOCAL_PEERCRED`).
 *
 * A unix socket's file is owned by the user whose process bound it, so the file must be a socket
 * owned by this user. Its directory must be a real directory owned by this user that neither
 * group nor other can write into, so no one else can replace the file between this check and the
 * connect; the file is checked again after the connect. The difference from the Python SDK, which
 * asks the kernel for the uid of the process at the other end: this check trusts the file. A
 * listening socket this user bound and then handed to another user's process passes here and
 * fails there, and root can replace anything.
 */
export function checkSocket(socket: string, uid: number): SocketIdentity {
  const dir = path.dirname(socket);
  let dirStat: fs.Stats;
  let sockStat: fs.Stats;
  try {
    dirStat = fs.lstatSync(dir);
    sockStat = fs.lstatSync(socket);
  } catch {
    throw new NotFound(`there is no supervisor socket at ${socket}; start marion in this repository first`);
  }
  const faults = directoryFaults(dirStat, uid);
  if ((dirStat.mode & 0o022) !== 0) {
    faults.push(`its mode is ${(dirStat.mode & 0o7777).toString(8)} and group or other can write into it`);
  }
  if (faults.length > 0) {
    throw new Refused(`marion will not trust the socket directory ${dir}: ${faults.join("; ")}`);
  }
  if (!sockStat.isSocket()) throw new Refused(`${socket} is not a unix socket, so marion sends its key to no one there`);
  if (sockStat.uid !== uid) {
    throw new Refused(
      `the socket at ${socket} is owned by uid ${sockStat.uid}, not by this user; marion sends its key to no one else`,
    );
  }
  return { dev: sockStat.dev, ino: sockStat.ino };
}
