import assert from "node:assert/strict";
import test from "node:test";
import {
  blankModelRow,
  buildValidatedProviderDefinition,
  deepseekFixedMapping,
  editProviderDraft,
  mountModelOptionsDisclosure,
  mountRetryPolicyEditor,
  newProviderDraft,
  switchCustomRouteProtocol,
} from "../src/plugins/provider-options.ts";

const wire = value => JSON.parse(JSON.stringify(value));

test("inherited optional fields stay omitted on save and image-only OpenAI deployments round-trip cleanly", () => {
  const imageOnly = {
    provider: "openai",
    config: {
      deployment: "illustration",
      endpoint: "https://images.invalid",
      language: false,
      image: true,
      language_models: {},
      credential: { owner: "rsi.ai.provider.openai", slot: "illustration" },
    },
  };
  const draft = editProviderDraft(imageOnly, "1");
  const built = buildValidatedProviderDefinition(draft);
  assert(!("error" in built), "error" in built ? built.error : "");
  assert.deepEqual(wire(built.definition.config), imageOnly.config);
  assert.equal("path" in built.definition.config, false);
  assert.equal("retry_policy" in built.definition.config, false);
  assert.equal("reasoning_efforts" in built.definition.config, false);
  assert.equal("reasoning_values" in built.definition.config, false);
  assert.equal("image_input" in built.definition.config, false);
});

test("custom named Responses and compatible Chat routes validate request paths and preserve draft across protocol switch", () => {
  const custom = newProviderDraft("openai", "1", [], false, { customRoute: true });
  assert.equal(custom.deployment, "custom");
  assert.equal(custom.customRoute, true);
  custom.deployment = 'gateway/v2"prod';
  custom.endpoint = "https://router.example.invalid";
  custom.requestPath = "/v2/responses";
  custom.rows[0].id = "vendor/model:v1@custom";
  custom.rows[0].imageInput = "enabled";

  const builtResponses = buildValidatedProviderDefinition(custom);
  assert(!("error" in builtResponses), "error" in builtResponses ? builtResponses.error : "");
  assert.equal(builtResponses.definition.provider, "openai");
  assert.equal(builtResponses.definition.config.path, "/v2/responses");
  assert.deepEqual(wire(builtResponses.definition.config.image_input), { "vendor/model:v1@custom": true });

  const switched = switchCustomRouteProtocol(custom, "openai-compatible");
  assert.equal(switched.provider, "openai-compatible");
  assert.equal(switched.deployment, 'gateway/v2"prod');
  assert.equal(switched.requestPath, "/v2/responses");
  assert.equal(switched.rows[0].imageInput, "enabled");

  for (const badPath of ["v1/responses", "/v1/responses?x=1", "/v1/responses#frag", "/bad path", "/" + "a".repeat(1024)]) {
    const broken = { ...custom, requestPath: badPath };
    const result = buildValidatedProviderDefinition(broken);
    assert("error" in result, `expected invalid path error for ${badPath}`);
  }
});

test("configurable routes distinguish literal off from protocol-disable null and preserve untouched declarations", () => {
  const seeded = {
    provider: "openai",
    config: {
      deployment: "lab",
      endpoint: "https://lab.invalid",
      language: true,
      image: false,
      credential: { owner: "rsi.ai.provider.openai", slot: "lab" },
      language_models: {
        "literal-off": { context_window_tokens: 128_000, default_output_reserve_tokens: 2048, max_output_reserve_tokens: 8192 },
        "null-off": { context_window_tokens: 128_000, default_output_reserve_tokens: 4096, max_output_reserve_tokens: 8192 },
        "empty-effort": { context_window_tokens: 64_000, default_output_reserve_tokens: 1024, max_output_reserve_tokens: 4096 },
      },
      reasoning_efforts: {
        "literal-off": { supported: ["off", "high"], default: "high" },
        "null-off": { supported: ["off", "low", "max"], default: "low" },
        "empty-effort": { supported: [] },
      },
      reasoning_values: {
        "null-off": { off: null, max: "ultra" },
      },
    },
  };

  // Untouched round-trip preserves literal off (omitted), null off, custom wire value, and explicit empty effort.
  const draft = editProviderDraft(seeded, "1");
  const literalRow = draft.rows.find(r => r.id === "literal-off");
  const nullRow = draft.rows.find(r => r.id === "null-off");
  const emptyRow = draft.rows.find(r => r.id === "empty-effort");
  assert.equal(literalRow.reasoning.levels[0].apiValue, "off");
  assert.equal(literalRow.reasoning.levels[0].useProtocolDisable, false);
  assert.equal(nullRow.reasoning.levels[0].apiValue, "");
  assert.equal(nullRow.reasoning.levels[0].useProtocolDisable, true);
  assert.equal(nullRow.reasoning.levels[2].apiValue, "ultra");
  assert.equal(emptyRow.reasoning.mode, "none");

  const unchanged = buildValidatedProviderDefinition(draft);
  assert(!("error" in unchanged), "error" in unchanged ? unchanged.error : "");
  assert.deepEqual(wire(unchanged.definition.config.reasoning_efforts), seeded.config.reasoning_efforts);
  assert.deepEqual(wire(unchanged.definition.config.reasoning_values), seeded.config.reasoning_values);

  // Clearing literal-off's API value switches it to wire null; typing "off" on null-off switches it back to literal off.
  literalRow.reasoning.levels[0].apiValue = "";
  literalRow.reasoning.levels[0].useProtocolDisable = true;
  nullRow.reasoning.levels[0].apiValue = "off";
  nullRow.reasoning.levels[0].useProtocolDisable = false;

  const flipped = buildValidatedProviderDefinition(draft);
  assert(!("error" in flipped), "error" in flipped ? flipped.error : "");
  assert.deepEqual(wire(flipped.definition.config.reasoning_values), {
    "literal-off": { off: null },
    "null-off": { max: "ultra" },
  });

  // Invalid API value with whitespace is rejected.
  nullRow.reasoning.levels[2].apiValue = "bad value";
  assert("error" in buildValidatedProviderDefinition(draft));
});

test("DeepSeek exposes fixed protocol mappings, forbids unsupported levels, and omits reasoning_values", () => {
  assert.equal(deepseekFixedMapping("responses", "off"), "none");
  assert.equal(deepseekFixedMapping("responses", "high"), "high");
  assert.notEqual(deepseekFixedMapping("chat-completions", "off"), "none");

  const draft = newProviderDraft("deepseek", "1", [], false);
  draft.rows[0].reasoning = {
    mode: "custom",
    levels: [
      { level: "off", apiValue: "ignored", useProtocolDisable: false },
      { level: "medium", apiValue: "", useProtocolDisable: false },
    ],
    defaultLevel: null,
  };
  const rejected = buildValidatedProviderDefinition(draft);
  assert("error" in rejected);

  draft.rows[0].reasoning.levels = [
    { level: "off", apiValue: "", useProtocolDisable: true },
    { level: "max", apiValue: "anything", useProtocolDisable: false },
  ];
  draft.rows[0].reasoning.defaultLevel = "max";
  const accepted = buildValidatedProviderDefinition(draft);
  assert(!("error" in accepted), "error" in accepted ? accepted.error : "");
  assert.deepEqual(wire(accepted.definition.config.reasoning_efforts), {
    "deepseek-flash": { supported: ["off", "max"], default: "max" },
  });
  assert.equal("reasoning_values" in accepted.definition.config, false);
});

test("renaming, deleting, and special model IDs clean up model maps and preserve reserve caps", () => {
  const seeded = {
    provider: "deepseek",
    config: {
      deployment: "ds",
      endpoint: "https://api.deepseek.com",
      protocol: "responses",
      credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
      language_models: {
        old_id: { context_window_tokens: 128_000, default_output_reserve_tokens: 2048, max_output_reserve_tokens: 8192 },
        drop_me: { context_window_tokens: 64_000, default_output_reserve_tokens: 1024, max_output_reserve_tokens: 4096 },
      },
      image_input: { old_id: true, drop_me: false },
      reasoning_efforts: { old_id: { supported: [] }, drop_me: { supported: ["low"] } },
      default_output_tokens: { old_id: 3000, drop_me: 1000 },
    },
  };
  const draft = editProviderDraft(seeded, "1");
  draft.rows[0].id = "__proto__";
  draft.rows.splice(1, 1);
  const special = blankModelRow("constructor", "64K", "4096");
  special.imageInput = "disabled";
  draft.rows.push(special);

  const built = buildValidatedProviderDefinition(draft);
  assert(!("error" in built), "error" in built ? built.error : "");
  const cfg = built.definition.config;
  assert.deepEqual(Object.keys(cfg.language_models), ["__proto__", "constructor"]);
  assert.equal(cfg.language_models["__proto__"].default_output_reserve_tokens, 2048);
  assert.deepEqual(Object.keys(cfg.image_input), ["__proto__", "constructor"]);
  assert.equal(cfg.image_input["__proto__"], true);
  assert.equal(cfg.image_input.constructor, false);
  assert.deepEqual(Object.keys(cfg.reasoning_efforts), ["__proto__"]);
  assert.deepEqual(cfg.reasoning_efforts["__proto__"], { supported: [] });
  assert.deepEqual(Object.keys(cfg.default_output_tokens), ["__proto__"]);
  assert.equal(cfg.default_output_tokens["__proto__"], 3000);
});

test("retry policy distinguishes inherit, disabled, valid custom, and rejects out-of-bounds fields", () => {
  const draft = newProviderDraft("openai-compatible", "1", [], false);
  draft.endpoint = "https://compat.invalid";
  draft.rows[0].id = "m1";

  let res = buildValidatedProviderDefinition(draft);
  assert(!("error" in res));
  assert.equal("retry_policy" in res.definition.config, false);

  draft.retry.mode = "disabled";
  res = buildValidatedProviderDefinition(draft);
  assert(!("error" in res));
  assert.equal(res.definition.config.retry_policy.max_retries, 0);
  assert.equal(res.definition.config.retry_policy.allow_language_regeneration, false);
  assert(res.definition.config.retry_policy.retryable_kinds.length > 0);

  const reopened = editProviderDraft(res.definition, "2");
  assert.equal(reopened.retry.mode, "disabled");

  draft.retry.mode = "custom";
  draft.retry.maxRetriesText = "0";
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.maxRetriesText = "17";
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.maxRetriesText = "3";

  draft.retry.initialDelayText = "2000";
  draft.retry.maxDelayText = "1000";
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.maxDelayText = "60001";
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.initialDelayText = "250";
  draft.retry.maxDelayText = "5000";

  draft.retry.jitterText = "1001";
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.jitterText = "150";

  draft.retry.kinds = [];
  assert("error" in buildValidatedProviderDefinition(draft));
  draft.retry.kinds = ["rate_limited", "timeout", "rate_limited"];
  draft.retry.allowRegeneration = true;

  res = buildValidatedProviderDefinition(draft);
  assert(!("error" in res), "error" in res ? res.error : "");
  assert.deepEqual(res.definition.config.retry_policy, {
    max_retries: 3,
    retryable_kinds: ["rate_limited", "timeout"],
    initial_delay_ms: 250,
    max_delay_ms: 5000,
    jitter_per_mille: 150,
    allow_language_regeneration: true,
  });
});

test("model options and retry disclosures mount inner controls lazily only when opened", () => {
  class FakeEl {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.children = [];
      this.dataset = {};
      this.listeners = new Map();
      this.open = false;
      this.className = "";
      this.textContent = "";
      this.isConnected = true;
    }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = [...nodes]; }
    setAttribute() {}
    querySelector() { return null; }
    addEventListener(type, fn) {
      const list = this.listeners.get(type) ?? [];
      list.push(fn);
      this.listeners.set(type, list);
    }
    dispatch(type) {
      for (const fn of this.listeners.get(type) ?? []) fn({ target: this });
    }
  }
  const fakeDoc = { createElement: tag => new FakeEl(tag) };
  const draft = newProviderDraft("openai", "1", [], false);
  const abort = new AbortController();

  const modelDetails = mountModelOptionsDisclosure(fakeDoc, draft, draft.rows[0], 0, false, abort.signal, () => {});
  const modelBody = modelDetails.children[1];
  assert.equal(modelBody.children.length, 0, "collapsed model options must mount zero controls");
  modelDetails.open = true;
  modelDetails.dispatch("toggle");
  assert(modelBody.children.length > 0, "opening model options mounts controls on demand");
  modelDetails.open = false;
  modelDetails.dispatch("toggle");
  assert.equal(modelBody.children.length, 0, "closing model options releases mounted controls");

  const retryDetails = mountRetryPolicyEditor(fakeDoc, draft, false, abort.signal);
  const retryBody = retryDetails.children[1];
  assert.equal(retryBody.children.length, 0, "collapsed retry editor must mount zero controls");
  retryDetails.open = true;
  retryDetails.dispatch("toggle");
  assert(retryBody.children.length > 0, "opening retry editor mounts controls on demand");
  abort.abort();
});
