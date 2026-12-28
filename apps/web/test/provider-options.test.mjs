import assert from "node:assert/strict";
import test from "node:test";
import {
  blankModelRow,
  buildValidatedProviderDefinition,
  deepseekFixedMapping,
  discoveredModelRow,
  editProviderDraft,
  formatCapacity,
  mountModelRow,
  mountRetryPolicyEditor,
  newProviderDraft,
  parseCapacity,
  providerKey,
  supplementDiscoveredModel,
  switchCustomRouteProtocol,
} from "../src/plugins/provider-options.ts";
import { modelDisplayName, modelRouteKey, SetupController } from "../src/models/setup-store.ts";
import { modelOption } from "../src/plugins/model-option.ts";
import { filterModelCandidates } from "../src/features/composer/model-selection.ts";

const wire = value => JSON.parse(JSON.stringify(value));

test("the provider editor supplements capacities only for known official models", () => {
  assert.equal(parseCapacity("128K"), 128_000);
  assert.equal(parseCapacity("1M"), 1_000_000);
  assert.equal(formatCapacity(128_000), "128K");
  assert.equal(formatCapacity(1_000_000), "1M");
  assert.deepEqual(
    supplementDiscoveredModel(
      { provider: "deepseek", endpoint: "https://api.deepseek.com/", slot: "default" },
      { id: "deepseek-chat" },
    ),
    { id: "deepseek-chat", context_window_tokens: 128_000, max_output_tokens: 8_192 },
  );
  assert.deepEqual(
    supplementDiscoveredModel(
      { provider: "deepseek", endpoint: "https://custom.example.org", slot: "default" },
      { id: "deepseek-chat" },
    ),
    { id: "deepseek-chat" },
  );
});

test("provider key input distinguishes an untouched field from a malformed paste", () => {
  assert.equal(providerKey(""), "");
  for (const draft of [" ", "\t", "foo bar", "x\x7f", "x\n1", "xé", "x\u200b", "API_KEY=abc",
    "'abc'", '"abc"', "`abc`", "x".repeat(65_537)]) {
    assert.equal(providerKey(draft), undefined);
  }
  for (const key of ["ABCD==", "ABCD=", "a=b", "sk-key_1", "x".repeat(65_536)]) {
    assert.equal(providerKey(" \t" + key + "\n"), key);
  }
});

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

  const longest = "v".repeat(255);
  for (const entry of [nullRow.reasoning.levels[0], nullRow.reasoning.levels[2]]) {
    entry.apiValue = longest;
    const built = buildValidatedProviderDefinition(draft);
    assert(!("error" in built), built.error);
    assert.equal(built.definition.config.reasoning_values["null-off"][entry.level], longest);
    entry.apiValue += "v";
    assert("error" in buildValidatedProviderDefinition(draft));
    entry.apiValue = entry.level;
  }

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

test("retry on provider codes alone survives reopening, including the pending code", () => {
  const draft = newProviderDraft("openai", "1", [], false);
  draft.rows[0].id = "model";
  const retry = draft.retry;
  retry.mode = "custom";
  retry.kinds = [];
  const build = () => buildValidatedProviderDefinition(draft);
  for (const code of [" ", "bad code", "错", "a".repeat(256)]) {
    retry.codeText = code;
    assert("error" in build());
  }
  retry.codes.set("Code", true);
  retry.codes.set("retired", false);
  retry.codeText = " Code ";
  assert("error" in build());
  retry.codeText = " code ";
  const saved = build();
  assert.deepEqual(saved.definition.config.retry_policy.retryable_kinds, []);
  assert.deepEqual(saved.definition.config.retry_policy.retryable_codes, ["Code", "code"]);
  const edit = editProviderDraft(saved.definition, "2");
  assert.deepEqual(edit.retry.kinds, []);
  assert.deepEqual([...edit.retry.codes], [["Code",true], ["code",true]]);
  retry.codes = new Map(Array.from({length:15}, (_,i) => [String(i),true]));
  retry.codeText = "a".repeat(255);
  assert.equal(build().definition.config.retry_policy.retryable_codes.length, 16);
  retry.codes.set("another", true);
  assert("error" in build());
  retry.mode = "inherit";
  assert(!("retry_policy" in build().definition.config));
});

test("model rows and retry editor mount inner controls lazily and report validation targets", () => {
  class FakeEl {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.children = [];
      this.dataset = {};
      this.attrs = new Map();
      this.listeners = new Map();
      this.open = false;
      this.hidden = false;
      this.disabled = false;
      this.className = "";
      this.textContent = "";
      this.value = "";
      this.type = "";
      this.id = "";
      this.isConnected = true;
    }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = [...nodes]; }
    setAttribute(k, v) { this.attrs.set(k, String(v)); }
    getAttribute(k) { return this.attrs.get(k) ?? null; }
    focus() {}
    querySelector(sel) {
      const match = el => {
        if (sel.startsWith("#")) return el.id === sel.slice(1);
        const dataAction = /^\[data-action="([^"]+)"\]$/.exec(sel);
        if (dataAction) return el.dataset.action === dataAction[1];
        if (sel.startsWith(".")) return el.className.split(/\s+/).includes(sel.slice(1));
        return false;
      };
      const walk = node => {
        for (const child of node.children ?? []) {
          if (typeof child !== "object" || !child) continue;
          if (match(child)) return child;
          const found = walk(child);
          if (found) return found;
        }
        return null;
      };
      return walk(this);
    }
    addEventListener(type, fn) {
      const list = this.listeners.get(type) ?? [];
      list.push(fn);
      this.listeners.set(type, list);
    }
    dispatch(type) {
      for (const fn of this.listeners.get(type) ?? []) fn({ target: this });
    }
  }
  const fakeDoc = {
    createElement: tag => Object.assign(new FakeEl(tag), {ownerDocument:fakeDoc}),
    createElementNS: (_ns, tag) => new FakeEl(tag),
    createTextNode: text => ({ textContent: text }),
  };
  const draft = newProviderDraft("openai", "1", [], false);
  const abort = new AbortController();

  // ModelRow starts folded for preset catalog models and mounts zero advanced controls.
  const entry = mountModelRow(fakeDoc, draft, draft.rows[0], 0, {
    disabled: false,
    removable: true,
    signal: abort.signal,
    onRemove: () => {},
  });
  assert.equal(entry.querySelector(".rsi-models-advanced"), null, "folded model row must mount zero advanced controls");
  assert.equal(entry.querySelector("#rsi-model-img-0"), null);
  assert.equal(entry.querySelector(".rsi-models-help"), null);

  // Expanding mounts capacity, input-types, and reasoning switch lazily.
  entry.querySelector('[data-action="toggle-model-row-0"]').dispatch("click");
  assert.ok(entry.querySelector(".rsi-models-advanced"), "expanding model row mounts advanced controls on demand");
  assert.ok(entry.querySelector("#rsi-model-img-0"));
  assert.equal(entry.querySelector(".rsi-models-help-btn").getAttribute("aria-describedby"),
    entry.querySelector(".rsi-models-help").id);

  // Collapsing releases mounted advanced controls.
  entry.querySelector('[data-action="toggle-model-row-0"]').dispatch("click");
  assert.equal(entry.querySelector(".rsi-models-advanced"), null, "collapsing model row releases mounted controls");

  // RetryPolicyEditor mounts empty hidden body until switched to custom.
  const retryWrap = mountRetryPolicyEditor(fakeDoc, draft, false, abort.signal);
  const retrySelect = retryWrap.querySelector("#rsi-retry-mode");
  const retryBody = retryWrap.querySelector(".rsi-models-retry-body");
  assert.equal(retryBody.hidden, true);
  assert.equal(retryBody.children.length, 0, "default retry mode must mount zero custom controls");
  retrySelect.value = "custom";
  retrySelect.dispatch("change");
  assert.equal(retryBody.hidden, false);
  assert(retryBody.children.length > 0, "custom retry mode mounts controls on demand");
  assert.ok(retryWrap.querySelector("#rsi-retry-max"));
  assert.ok(retryWrap.querySelector("#rsi-retry-initial-delay"));

  // Structured validation targets guide auto-unfolding of closed sections/rows.
  draft.endpoint = "ftp://invalid";
  const epFail = buildValidatedProviderDefinition(draft);
  assert("error" in epFail && epFail.section === "advanced");
  draft.endpoint = "https://api.openai.com";
  draft.rows[0].contextText = "1";
  const rowFail = buildValidatedProviderDefinition(draft);
  assert("error" in rowFail && rowFail.section === "models" && rowFail.rowIndex === 0);
  draft.rows[0].contextText = "400K";
  draft.retry.mode = "custom";
  draft.retry.jitterText = "9999";
  const backoffFail = buildValidatedProviderDefinition(draft);
  assert("error" in backoffFail && backoffFail.section === "retry" && backoffFail.backoff === true);

  abort.abort();
});

test("model display names round-trip, validate, render on folded/expanded rows, and resolve in catalog and search", async () => {
  // Discovery adopts distinct display names and leaves identical names empty.
  const namedDiscovered = discoveredModelRow({
    id: "deepseek-flash",
    name: "DeepSeek Flash",
    context_window_tokens: 1_000_000,
    max_output_tokens: 384_000,
  });
  assert.equal(namedDiscovered.name, "DeepSeek Flash");
  const sameNameDiscovered = discoveredModelRow({
    id: "deepseek-chat",
    name: "deepseek-chat",
    context_window_tokens: 128_000,
    max_output_tokens: 8_192,
  });
  assert.equal(sameNameDiscovered.name, "");

  // Provider draft reads and writes model_names, omitting empty entries and rejecting invalid names.
  const seeded = {
    provider: "deepseek",
    config: {
      deployment: "deepseek",
      endpoint: "https://api.deepseek.com",
      protocol: "responses",
      credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
      language_models: {
        "deepseek-flash": { context_window_tokens: 1_000_000, default_output_reserve_tokens: 4096, max_output_reserve_tokens: 384_000 },
        "deepseek-v4-pro": { context_window_tokens: 1_000_000, default_output_reserve_tokens: 4096, max_output_reserve_tokens: 384_000 },
      },
      model_names: {
        "deepseek-flash": "DeepSeek 极速版",
      },
    },
  };
  const draft = editProviderDraft(seeded, "1");
  assert.equal(draft.rows[0].name, "DeepSeek 极速版");
  assert.equal(draft.rows[1].name, "");

  const unchanged = buildValidatedProviderDefinition(draft);
  assert(!("error" in unchanged), "error" in unchanged ? unchanged.error : "");
  assert.deepEqual(wire(unchanged.definition.config.model_names), { "deepseek-flash": "DeepSeek 极速版" });

  // Clearing display names removes model_names completely.
  draft.rows[0].name = "   ";
  const cleared = buildValidatedProviderDefinition(draft);
  assert(!("error" in cleared), "error" in cleared ? cleared.error : "");
  assert.equal("model_names" in cleared.definition.config, false);

  // Control characters or >256 UTF-8 bytes are rejected with rowIndex.
  for (const invalidName of ["bad\nname", "a".repeat(257)]) {
    draft.rows[0].name = invalidName;
    const failed = buildValidatedProviderDefinition(draft);
    assert("error" in failed && failed.section === "models" && failed.rowIndex === 0);
  }

  // SetupController reads display_names from models/list/1 and display_name from models/describe/1.
  const setup = new SetupController({
    connected: true,
    onStatusChange: () => () => {},
    close() {},
    subscribe: () => () => {},
    async call(path) {
      if (path.includes("/models/list/1/read")) {
        return {
          models: [
            { deployment: "deepseek", model: "deepseek-flash" },
            { deployment: "deepseek", model: "deepseek-v4-pro" },
          ],
          has_more: false,
          display_names: {
            deepseek: { "deepseek-flash": "DeepSeek 极速版" },
          },
        };
      }
      if (path.includes("/models/describe/1/read")) {
        return {
          model: { deployment: "deepseek", model: "deepseek-v4-pro" },
          profile: {
            context_window_tokens: 1_000_000,
            default_output_reserve_tokens: 4096,
            max_output_reserve_tokens: 384_000,
            tool_dialect: "responses",
            supports_freeform_tools: true,
            image_tool_result: { support: "no" },
            accepted_provider_extensions: [],
            reasoning_efforts: { supported: ["off", "low", "high", "max"], default: "high" },
          },
          config_generation: 1,
          endpoint_fingerprint: "fp",
          protocol: "openai-responses",
          transport: "https",
          provider_family: "deepseek",
          display_name: "DeepSeek V4 Pro",
        };
      }
      throw new Error(`unexpected call: ${path}`);
    },
  });
  await setup.refreshConfiguredModels();
  const flash = { deployment: "deepseek", model: "deepseek-flash" };
  const pro = { deployment: "deepseek", model: "deepseek-v4-pro" };
  assert.equal(modelDisplayName(setup.store.getSnapshot().modelDisplayNames, flash), "DeepSeek 极速版");
  assert.equal(modelDisplayName(setup.store.getSnapshot().modelDisplayNames, pro), "deepseek-v4-pro");

  await setup.describeModel(pro);
  assert.equal(modelDisplayName(setup.store.getSnapshot().modelDisplayNames, pro), "DeepSeek V4 Pro");

  // Search matches display name as well as model ID and deployment.
  const names = setup.store.getSnapshot().modelDisplayNames;
  const byDisplayName = filterModelCandidates([flash, pro], "极速版", ref => modelDisplayName(names, ref));
  assert.deepEqual(byDisplayName, [flash]);
  const byModelId = filterModelCandidates([flash, pro], "deepseek-v4-pro", ref => modelDisplayName(names, ref));
  assert.deepEqual(byModelId, [pro]);

  // modelOption displays deployment / displayName while preserving exact modelRouteKey value.
  const fakeDoc = { createElement: () => ({ value: "", textContent: "" }) };
  const opt = modelOption(fakeDoc, flash, names[modelRouteKey(flash)]);
  assert.equal(opt.value, "deepseek / deepseek-flash");
  assert.equal(opt.textContent, "deepseek / DeepSeek 极速版");

  // Folded and expanded model rows render the configured display name and placeholder.
  class MiniEl {
    constructor(tag) { this.tagName = tag.toUpperCase(); this.children = []; this.attrs = {}; this.dataset = {}; this.listeners = new Map(); this.className = ""; this.textContent = ""; this.value = ""; this.placeholder = ""; }
    setAttribute(k, v) { this.attrs[k] = String(v); }
    getAttribute(k) { return this.attrs[k] ?? null; }
    append(...nodes) { for (const n of nodes) { if (n && typeof n === "object") this.children.push(n); else if (n != null) this.textContent += String(n); } }
    replaceChildren(...nodes) { this.children = []; this.textContent = ""; this.append(...nodes); }
    addEventListener(type, fn) { (this.listeners.get(type) ?? this.listeners.set(type, []).get(type)).push(fn); }
    dispatch(type) { for (const fn of this.listeners.get(type) ?? []) fn({ target: this }); }
    focus() {}
    querySelector(sel) {
      const match = el => {
        if (sel.startsWith("#")) return el.id === sel.slice(1);
        if (sel.startsWith(".")) return (el.className || "").split(/\s+/).includes(sel.slice(1));
        const dm = sel.match(/^\[data-action="([^"]+)"\]$/);
        if (dm) return el.dataset?.action === dm[1];
        return false;
      };
      const walk = node => { for (const c of node.children ?? []) { if (match(c)) return c; const f = walk(c); if (f) return f; } return null; };
      return walk(this);
    }
  }
  const rowDoc = {
    createElement: tag => Object.assign(new MiniEl(tag), {ownerDocument:rowDoc}),
    createElementNS: (_ns, tag) => new MiniEl(tag),
    createTextNode: text => ({ textContent: text }),
  };
  const namedDraft = editProviderDraft(seeded, "1");
  const rowAbort = new AbortController();
  const rowEl = mountModelRow(rowDoc, namedDraft, namedDraft.rows[0], 0, {
    disabled: false,
    removable: true,
    signal: rowAbort.signal,
    onRemove: () => {},
  });
  assert.equal(rowEl.querySelector(".rsi-models-summary-name")?.textContent, "DeepSeek 极速版");
  rowEl.querySelector('[data-action="toggle-model-row-0"]').dispatch("click");
  const nameInput = rowEl.querySelector("#rsi-model-name-0");
  assert.equal(nameInput?.value, "DeepSeek 极速版");
  assert.ok(nameInput?.placeholder && nameInput.placeholder.length > 0);
  rowAbort.abort();
});

test("Messages and Gemini retain custom deployments, fixed API roots and declared efforts", () => {
  const openai = newProviderDraft("openai", "2", [], false, {customRoute: true});
  openai.deployment = "gateway";
  openai.endpoint = "https://gateway.invalid";
  openai.rows[0].id = "m";
  openai.rows[0].reasoning = {mode: "custom", defaultLevel:"high",
    levels: [{level:"high", apiValue:"enhanced", useProtocolDisable:false}]};
  for (const provider of ["anthropic", "gemini"]) {
    const draft = switchCustomRouteProtocol(openai, provider);
    const built = buildValidatedProviderDefinition(draft);
    assert(!("error" in built), built.error);
    const {config} = built.definition;
    assert.equal(config.deployment,"gateway");
    assert.equal(config.endpoint,openai.endpoint);
    assert.equal(config.credential.owner,"rsi.ai.provider." + provider);
    assert.deepEqual(config.reasoning_efforts.m.supported,["high"]);
    assert.equal(config.reasoning_values?.m?.high,provider==="anthropic" ? "enhanced" : undefined);
    assert.equal(config.path,undefined);
    assert.equal(config.allow_image_input,undefined);
    const edit = editProviderDraft(built.definition, "3");
    assert.deepEqual(wire(buildValidatedProviderDefinition(edit).definition), wire(built.definition));
    edit.endpoint += "?secret=misplaced";
    assert("error" in buildValidatedProviderDefinition(edit));
  }
  const gemini = newProviderDraft("gemini","1",[],false);
  gemini.rows[0].id = "g";
  gemini.rows[0].reasoning = {mode:"custom", defaultLevel:null,
    levels:[{level:"off",apiValue:"",useProtocolDisable:true}]};
  assert("error" in buildValidatedProviderDefinition(gemini));
});
