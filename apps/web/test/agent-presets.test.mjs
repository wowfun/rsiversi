import assert from "node:assert/strict";
import test from "node:test";
import { setLocale } from "../src/kernel/i18n.ts";
import { SetupController, isPreviewPreset, requiresCodingTools } from "../src/models/setup-store.ts";

const revision = n => ({scope_id:"catalog", revision:n});
const system = id => ({id, name:id, description:id, source:"system", broken:null});

test("the five shipped preset names follow the locale and custom preset metadata stays intact", async () => {
  const setup = new SetupController({
    async call() {
      const presets = ["standard", "chat", "ptc", "minimal", "creator"].map(system);
      presets.push({...system("ptc"), source:"configured", name:"My workflow", description:"Private project"});
      return {presets};
    },
  });
  for (const [locale, labels] of [
    ["en", ["Standard mode", "Chat mode", "PTC mode", "Minimal mode", "Creator mode"]],
    ["zh-CN", ["标准模式", "聊天模式", "PTC 模式", "极简模式", "创造模式"]],
  ]) {
    setLocale(locale);
    const { presets } = await setup.readAgentPresets();
    assert.deepEqual(presets.map(row => row.name), [...labels, "My workflow"]);
    assert.equal(presets.at(-1).description, "Private project");
    assert.deepEqual(presets.filter(requiresCodingTools).map(row => row.id), ["ptc", "minimal"]);
    assert(isPreviewPreset(system("deploy-check")));
    assert(!isPreviewPreset({...system("deploy-check"), source:"user"}));
  }
  setLocale("en");
});

test("disabling Coding Tools waits for a pending default save and uses the updated roster revision", async () => {
  const first = Promise.withResolvers();
  const calls = [];
  const setup = new SetupController({
    async call(path, input) {
      calls.push(input);
      if (path.endsWith("/agent-presets/list/2/read")) {
        return {presets:[system("standard"), system("minimal")], default:"minimal", version:revision(2)};
      }
      if (input.fields.default === "minimal") return first.promise;
      return {...revision(3), value:input.fields};
    },
  });
  const pending = setup.setDefaultPreset("minimal", revision(1));
  const correction = setup.reconcileCodingTools(() => true);
  assert.equal(calls.length, 1);
  first.resolve({...revision(2), value:{default:"minimal"}});
  await Promise.all([pending, correction]);
  assert.deepEqual(calls, [
    {namespace:"rsi.agent-presets", expected:revision(1), fields:{default:"minimal"}},
    {},
    {namespace:"rsi.agent-presets", expected:revision(2), fields:{default:"standard"}},
  ]);
});

test("an obsolete preference change, a custom default or a broken Standard cannot trigger a write", async () => {
  const standard = system("standard");
  const selected = system("ptc");
  let current = true;
  let reads = 0;
  const setup = new SetupController({
    async call(path) {
      assert(path.endsWith("/agent-presets/list/2/read"));
      if (++reads === 1) current = false;
      return {presets:[standard, selected], default:"ptc", version:revision(1)};
    },
  });
  await setup.reconcileCodingTools(() => current);
  await setup.reconcileCodingTools(() => current);
  assert.equal(reads, 1);
  selected.source = "user";
  await setup.reconcileCodingTools(() => true);
  selected.source = "system";
  standard.broken = "missing";
  await assert.rejects(setup.reconcileCodingTools(() => true), /Standard/);
  assert.equal(reads, 3);
});

test("a roster opened during Coding Tools correction uses the acknowledged choice and revision", async () => {
  const write = Promise.withResolvers();
  const sent = Promise.withResolvers();
  let reads = 0;
  const setup = new SetupController({
    async call(path, request) {
      if (path.endsWith("/agent-presets/list/2/read")) {
        reads++;
        return {presets:[system("standard"), system("ptc")], default:"ptc", version:revision(3)};
      }
      assert.deepEqual(request.fields, {default:"standard"});
      sent.resolve();
      return write.promise;
    },
  });
  const correction = setup.reconcileCodingTools(() => true);
  await sent.promise;
  const opening = setup.readAgentPresets();
  write.resolve({...revision(4), value:{default:"standard"}});
  await correction;
  const visible = await opening;
  assert.equal(visible.default, "standard");
  assert.deepEqual(visible.version, revision(4));
  assert.equal(reads, 1);
  await setup.readAgentPresets();
  assert.equal(reads, 2, "the result is shared only while the correction is in flight");
});

test("a failed correction leaves the current Host choices available", async () => {
  let reads = 0;
  const setup = new SetupController({
    async call(path) {
      if (path.endsWith("/agent-presets/list/2/read")) {
        return {presets:[system("standard"), system("ptc"), system("chat")],
          default:++reads === 1 ? "ptc" : "chat", version:revision(reads)};
      }
      throw new Error("conflicting edit");
    },
  });
  const correction = setup.reconcileCodingTools(() => true);
  const opening = setup.readAgentPresets();
  await assert.rejects(correction, /conflicting edit/);
  assert.equal((await opening).default, "chat");
});
