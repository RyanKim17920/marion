// `output:` schemas and the types read from them. Most of this is checked by the compiler
// (`npm run check`): each `Expect` below fails to compile if the derived type is wrong.

import assert from "node:assert/strict";
import { test } from "node:test";

import { reportSchema } from "../src/output.ts";
import type { ReportData, ReportSchema } from "../src/output.ts";
import type { JsonValue } from "../src/protocol.ts";

type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
type Expect<T extends true> = T;

const plan = reportSchema({
  type: "object",
  title: "Plan",
  properties: {
    tasks: {
      type: "array",
      items: {
        type: "object",
        properties: {
          id: { type: "string" },
          after: { type: "array", items: { type: "string" } },
          size: { enum: ["s", "m", "l"] },
          weight: { type: ["number", "null"] },
        },
        required: ["id", "after"],
        additionalProperties: false,
      },
      minItems: 1,
    },
    note: { anyOf: [{ type: "string" }, { const: false }] },
  },
  required: ["tasks"],
});

export type Checks = [
  Expect<
    Same<
      ReportData<typeof plan>,
      {
        tasks: { id: string; after: string[]; size?: "s" | "m" | "l"; weight?: number | null }[];
        note?: string | false;
      }
    >
  >,
  Expect<Same<ReportData<{ type: "object" }>, { [key: string]: JsonValue }>>,
  Expect<Same<ReportData<{ type: "object"; additionalProperties: { type: "integer" } }>, { [key: string]: number }>>,
  Expect<Same<ReportData<true>, JsonValue>>,
  Expect<Same<ReportData<{ description: "anything" }>, JsonValue>>,
];

test("reportSchema returns its schema unchanged", () => {
  const schema: ReportSchema = { type: "string", maxLength: 3 };
  assert.equal(reportSchema(schema), schema);
});

test("a keyword marion does not check is a compile error", () => {
  // @ts-expect-error `pattern` is outside the subset the supervisor checks.
  const refused: ReportSchema = { type: "string", pattern: "^a" };
  assert.equal(refused.type, "string");
});
