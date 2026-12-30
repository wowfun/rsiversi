import assert from 'node:assert/strict';

// A catalog can offer direct operations and a program SDK in the same Step.
export function fixtureCalls(tools, script, prefix, reference = false) {
  const catalog = new Map(tools.map(tool => [tool.name, tool]));
  const coordinator = catalog.get('run_code');
  return (script.calls ?? [script]).map(({name, input}, index) => {
    const id = prefix + '-' + index;
    if (catalog.has(name)) return {id, name, input};
    assert(coordinator && (reference || Object.hasOwn(coordinator.parameters?.$defs ?? {}, name)),
      'unavailable fixture operation ' + name);
    const marker = 'fixture-settled-' + id + '-' + name;
    const call = 'await tools[' + JSON.stringify(name) + '](' + JSON.stringify(input) + ')';
    // Only report settlement after the actual SDK call. Native errors can
    // also be returned as tool-owned values. Reference errors reject.
    const code = reference
      ? call + '; inspect(' + JSON.stringify(marker) + ')'
      : call + '.then(r => { if (r.is_error) throw Error("failed ' + name + '"); return ' + JSON.stringify(marker) + ' })';
    return {id, name:'run_code', input:{code, description:'Run ' + name}, marker};
  });
}

export function verifySettled(calls, results) {
  assert(calls, 'unexpected fixture continuation');
  assert.equal(results.length, calls.length, 'incomplete fixture batch');
  for (const {id, marker} of calls) {
    const result = results.find(r => (r.tool_use_id ?? r.tool_call_id) === id);
    assert(result && !result.is_error, 'failed or missing fixture call ' + id);
    const output = JSON.stringify(result.content);
    assert.doesNotMatch(output, /UNKNOWN_TOOL|unknown tool\b/i);
    if (marker) assert(output.includes(marker), 'missing nested settlement ' + id);
  }
}
