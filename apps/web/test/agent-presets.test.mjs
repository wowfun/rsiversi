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
