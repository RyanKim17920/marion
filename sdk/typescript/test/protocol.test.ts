// The published protocol description against this SDK, both ways. The type-level half of the
// check is in src/protocol.ts (`ProtocolAgrees`): the tables there must name exactly the
// interfaces' fields, or `npm run check` fails. This file checks the tables against
// sdk/protocol.json, so a method, field, event, type or error kind added to or removed from either
// side fails here.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { describe, test } from "node:test";

import { KIND_CLASSES, MarionError, errorFromWire } from "../src/errors.ts";
import { SUPPORTED_KEYWORDS } from "../src/output.ts";
import {
  CLIENT_NOTIFICATIONS,
  CONTRACT_TYPE,
  PROTOCOL_VERSION,
  ERROR_KINDS,
  EVENT_FIELDS,
  FRAMING_CODES,
  METHOD_FIELDS,
  TYPE_NAMES,
} from "../src/protocol.ts";
const FIXTURES = path.resolve(import.meta.dirname, "..", "..", "fixtures");

interface Fields {
  fields: string[];
}
interface Protocol {
  protocol: number;
  contract: string;
  client_notifications: string[];
  errors: { framing: Record<string, number>; kinds: { code: number; kind: string }[] };
  events: Record<string, Fields>;
  methods: Record<string, { params: Fields | null; result: Fields | null }>;
  types: Record<string, { fields?: string[]; variants?: string[] }>;
}

const PROTOCOL = JSON.parse(fs.readFileSync(path.join(FIXTURES, "..", "protocol.json"), "utf8")) as Protocol;

const sorted = (names: readonly string[]): string[] => [...names].sort();
const listed = (f: Fields | null): string[] | null => (f === null ? null : sorted(f.fields));
const ours = (f: readonly string[] | null): string[] | null => (f === null ? null : sorted(f));

describe("protocol.json and this SDK", () => {
  test("speak the same protocol number", () => {
    assert.equal(PROTOCOL.protocol, PROTOCOL_VERSION);
    assert.equal(PROTOCOL.contract, CONTRACT_TYPE);
  });

  test("name the same methods, each with the same param and result fields", () => {
    assert.deepEqual(sorted(Object.keys(METHOD_FIELDS)), sorted(Object.keys(PROTOCOL.methods)));
    for (const [method, published] of Object.entries(PROTOCOL.methods)) {
      const mine = METHOD_FIELDS[method as keyof typeof METHOD_FIELDS];
      assert.deepEqual(ours(mine.params), listed(published.params), `${method} params`);
      assert.deepEqual(ours(mine.result), listed(published.result), `${method} result`);
    }
  });

  test("name the same events with the same fields", () => {
    assert.deepEqual(sorted(Object.keys(EVENT_FIELDS)), sorted(Object.keys(PROTOCOL.events)));
    for (const [event, published] of Object.entries(PROTOCOL.events)) {
      assert.deepEqual(sorted(EVENT_FIELDS[event as keyof typeof EVENT_FIELDS]), sorted(published.fields), event);
    }
    assert.deepEqual(sorted(CLIENT_NOTIFICATIONS), sorted(PROTOCOL.client_notifications));
  });

  test("name the same types with the same fields or variants", () => {
    assert.deepEqual(sorted(Object.keys(TYPE_NAMES)), sorted(Object.keys(PROTOCOL.types)));
    for (const [name, published] of Object.entries(PROTOCOL.types)) {
      const mine: { fields?: readonly string[]; variants?: readonly string[] } = TYPE_NAMES[name as keyof typeof TYPE_NAMES];
      assert.deepEqual(
        { fields: mine.fields && sorted(mine.fields), variants: mine.variants && sorted(mine.variants) },
        { fields: published.fields && sorted(published.fields), variants: published.variants && sorted(published.variants) },
        name,
      );
    }
  });

  test("name the same error kinds and codes, and map each to its own class", () => {
    assert.deepEqual(
      ERROR_KINDS.map((k) => ({ ...k })),
      PROTOCOL.errors.kinds,
    );
    assert.deepEqual(sorted(Object.keys(KIND_CLASSES)), sorted(PROTOCOL.errors.kinds.map((k) => k.kind)));
    assert.deepEqual({ ...FRAMING_CODES }, PROTOCOL.errors.framing);
    for (const entry of PROTOCOL.errors.kinds) {
      const error = errorFromWire({ code: entry.code, message: "m", data: { kind: entry.kind, spec: "" } });
      assert.equal(error.name, entry.kind);
      assert.equal(error.code, entry.code);
      assert.ok(error instanceof MarionError);
    }
  });

  test("the report schema keywords are the supervisor's", () => {
    const source = fs.readFileSync(
      path.join(FIXTURES, "..", "..", "crates", "marion-core", "src", "report_schema.rs"),
      "utf8",
    );
    const block = /pub const SUPPORTED: \[&str; \d+\] = \[([^\]]*)\]/.exec(source);
    assert.ok(block, "report_schema.rs names its SUPPORTED keywords");
    const theirs = [...block[1]!.matchAll(/"([^"]+)"/g)].map((m) => m[1]!);
    assert.deepEqual([...SUPPORTED_KEYWORDS], theirs);
  });
});
