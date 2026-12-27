// Direct JavaScript operations have no Node API boundary. Sample the innermost
// executed V8 block containing each operation in the pinned, unmodified build.
import {readFileSync} from 'node:fs';
import {Session} from 'node:inspector';

const verification = 5;
const budgets = 7;
const limits = new Map([
  ['host/device-hub', ['this.idleRows().length >= this.config.maxDevices', 'Math.max(0, idle.length - this.config.maxDevices)']],
  ['skill/skill-filesystem', ['this.projects.size > this.config.maxProjects', 'Math.max(0, maxUnits - usedUnits)']],
  ['compaction/compaction-basic', [
    'Math.min(DEFAULT_MIN_SUMMARY_TOKENS, maxTokens)', 'Math.min(policy.quoteTokens, Math.floor(contextWindow',
    'Math.min(maxTokens, Math.floor(room -', 'maxTokens < config.minSummaryTokens',
  ]],
  ['session-search/session-search-sqlite', [
    'Math.min(this.resolved.maxWarmupPauseMs,', 'resolved > config.maxLimit',
    'Math.min(this.config.candidateWindow,', 'found.size > spec.limit', 'spec.limit - emitted.size',
  ]],
  ['ptc-runtime/ptc-runtime-node', ['evaluation.pending >= this.config.maxPendingCalls', 'Math.min(this.config.timeoutMs, this.config.maxTimeoutMs)']],
  ['deliverables/tool-present', ['args.files.length > config.maxFiles']],
]);

function findSites(url) {
  const owner = /\/packages\/([\w-]+\/[\w-]+)\/lib\/index\.js$/.exec(url)?.[1];
  const markers = limits.get(owner);
  const zod = /\/node_modules\/zod\/v4\/core\/parse\.c?js$/.test(url);
  if (!markers && !zod) return;
  let source;
  try {
    source = readFileSync(new URL(url), 'utf8');
  } catch {
    return {category:markers ? budgets : verification, offsets:null};
  }
  if (markers) {
    const offsets = [];
    for (const token of markers) {
      const start = source.indexOf(token);
      if (start < 0 || source.includes(token, start + 1)) return {category:budgets, offsets:null};
      offsets.push(start);
    }
    return {category:budgets, offsets};
  }
  // Four public parse entries and two validate entries. validateFallback
  // reuses the current call and its private fallback must not count again.
  const calls = /(?:const|let) result = schema\._zod\.run\(|const validator = schema\._zod\.bag\.validator/g;
  const offsets = Array.from(source.matchAll(calls), match => match.index);
  return {category:verification, offsets:offsets.length === 6 ? offsets : null};
}

function executions(functions, offset) {
  let block;
  for (const fn of functions) {
    for (const range of fn.ranges) {
      if (range.startOffset <= offset && offset < range.endOffset &&
          (!block || range.endOffset - range.startOffset < block.endOffset - block.startOffset)) block = range;
    }
  }
  return block?.count ?? 0;
}

export function observeNodeOwners() {
  const inspector = new Session();
  inspector.connect();
  // The preload is also used by synchronous worker entry points and exit
  // handlers. The same-thread inspector must finish inside the barrier.
  function post(method, params = {}) {
    let result, failure;
    inspector.post(method, params, (error, reply) => { failure = error; result = reply; });
    if (!result) throw failure ?? Error('V8 coverage did not finish at the counter barrier');
    return result;
  }
  post('Profiler.enable');
  post('Profiler.startPreciseCoverage', {callCount:true, detailed:true});
  const sites = new Map();
  return counts => {
    for (const script of post('Profiler.takePreciseCoverage').result) {
      if (!script.url.startsWith('file:')) continue;
      let entry = sites.get(script.scriptId);
      if (!entry) {
        entry = findSites(script.url);
        if (!entry) continue;
        sites.set(script.scriptId, entry);
      }
      if (!entry.offsets) counts[entry.category] = NaN;
      else for (const offset of entry.offsets) counts[entry.category] += executions(script.functions, offset);
    }
  };
}
