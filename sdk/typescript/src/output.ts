/**
 * `output:`: the JSON Schema a typed report is held to, and the type its `data` is read back as.
 *
 * The type below admits only the subset of JSON Schema the supervisor checks
 * (crates/marion-core/src/report_schema.rs): `type`, `properties`, `required`,
 * `additionalProperties`, `items`, `enum`, `const`, `anyOf`, the numeric and length bounds, and the
 * annotations `title`, `description`, `default`, `examples` (with `$schema` and `$id` at the top).
 * Any other keyword is a compile error here and is refused by the supervisor at the spawn.
 *
 * {@link ReportData} derives the TypeScript type of a report from a schema written inline, so
 * `client.agent("impl", task, { output: { type: "object", ... } })` returns a contract whose `data`
 * has that shape. The supervisor checked the data against the schema; the SDK does not check it
 * again.
 */

import type { JsonValue } from "./protocol.ts";

export type JsonType = "object" | "array" | "string" | "number" | "integer" | "boolean" | "null";

/** One schema in the supported subset: an object, or `true` (anything) or `false` (nothing). */
export type JsonSchema = boolean | JsonSchemaObject;

export interface JsonSchemaObject {
  readonly type?: JsonType | readonly JsonType[];
  readonly properties?: { readonly [name: string]: JsonSchema };
  readonly required?: readonly string[];
  readonly additionalProperties?: JsonSchema;
  readonly items?: JsonSchema;
  readonly enum?: readonly JsonValue[];
  readonly const?: JsonValue;
  readonly anyOf?: readonly JsonSchema[];
  readonly minimum?: number;
  readonly maximum?: number;
  readonly exclusiveMinimum?: number;
  readonly exclusiveMaximum?: number;
  readonly minLength?: number;
  readonly maxLength?: number;
  readonly minItems?: number;
  readonly maxItems?: number;
  readonly title?: string;
  readonly description?: string;
  readonly default?: JsonValue;
  readonly examples?: readonly JsonValue[];
}

/** A report schema: a schema object, which may also carry `$schema` and `$id` at its top. */
export interface ReportSchema extends JsonSchemaObject {
  readonly $schema?: string;
  readonly $id?: string;
}

/** The keywords the supervisor checks or reads as annotation, as report_schema.rs lists them. */
export const SUPPORTED_KEYWORDS = [
  "type", "properties", "required", "additionalProperties", "items", "enum", "const", "anyOf",
  "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "minLength", "maxLength",
  "minItems", "maxItems", "title", "description", "default", "examples",
] as const;

/** The value a schema describes. */
export type ReportData<S> = S extends true
  ? JsonValue
  : S extends false
    ? never
    : S extends { readonly const: infer C }
      ? C
      : S extends { readonly enum: readonly (infer E)[] }
        ? E
        : S extends { readonly anyOf: readonly (infer A)[] }
          ? ReportData<A>
          : S extends { readonly type: infer T }
            ? T extends readonly (infer U)[]
              ? ByType<S, U>
              : ByType<S, T>
            : JsonValue;

type ByType<S, T> = T extends "string"
  ? string
  : T extends "number" | "integer"
    ? number
    : T extends "boolean"
      ? boolean
      : T extends "null"
        ? null
        : T extends "array"
          ? S extends { readonly items: infer I }
            ? ReportData<I>[]
            : JsonValue[]
          : T extends "object"
            ? ObjectOf<S>
            : never;

type Required_<S> = S extends { readonly required: readonly (infer R)[] } ? R : never;

type ObjectOf<S> = S extends { readonly properties: infer P }
  ? Flat<
      { -readonly [K in keyof P as K extends Required_<S> ? K : never]: ReportData<P[K]> } & {
        -readonly [K in keyof P as K extends Required_<S> ? never : K]?: ReportData<P[K]>;
      }
    >
  : S extends { readonly additionalProperties: infer A }
    ? { [key: string]: ReportData<A> }
    : { [key: string]: JsonValue };

type Flat<T> = { [K in keyof T]: T[K] };

/** `schema`, unchanged, with its literal type kept so {@link ReportData} can read it. For a schema
 * declared apart from the call that uses it. */
export function reportSchema<const S extends ReportSchema>(schema: S): S {
  return schema;
}

// The schema type names exactly the supported keywords, or this fails to compile.
type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
type MustBeTrue<T extends true> = T;
export type KeywordsAgree = MustBeTrue<Same<keyof JsonSchemaObject, (typeof SUPPORTED_KEYWORDS)[number]>>;
