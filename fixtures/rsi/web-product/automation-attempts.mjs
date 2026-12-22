export async function checkAttempts({protocol, epoch, granted}) {
  function check(ok, message) {
    if (!ok) throw new Error(message);
  }
  async function call(operation, args) {
    const effect = operation === 'resume' ? 'mutation' : 'read';
    const path = '/api/v2/' + protocol.name + '/' + protocol.version + '/deploy-check/' + operation + '/1/' + effect;
    const reply = await fetch(path, {method:'POST', body:JSON.stringify({operation, ...args}), headers:{
      'content-type':'application/json', 'x-rsi-wire-version':'2', 'x-rsi-csrf':'1', 'x-rsi-host-epoch':epoch,
    }});
    check(reply.ok, operation + ' returned HTTP ' + reply.status);
    return reply.json();
  }

  const list = () => call('list', {after:'0', watermark:null, limit:16});
  const page = await list();
  if (!granted) {
    check(page.entries.length === 0 && !page.more, 'Unapproved Device can read attempts');
    return {visible_before_grant:page.entries.length};
  }
  const [row] = page.entries;
  check(page.entries.length === 1 && row.source === 'visual' && row.rule === 'visual', 'Missing seeded attempt');
  const original = await call('get', {id:row.id});
  check(original.may_resume && original.id === row.id && original.result.outcome === 'assertion_failed'
    && original.result.assertions[0].detail === 'Expected visible text is missing', 'Original predicate changed');
  const {png} = await call('artifact', {id:row.id, ordinal:0});
  const bytes = Uint8Array.from(atob(png), c => c.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], {type:'image/png'}));
  const {width, height} = bitmap;
  bitmap.close();
  check(width === 1280 && height > 0, 'Expected checker image');

  const resume = {id:row.id, request_id:'visual-resume', rule_revision:original.current_rule_revision};
  const {id} = await call('resume', resume);
  check(id && id !== row.id, 'Expected a distinct attempt');
  const duplicate = await call('resume', resume);
  check(duplicate.id === id, 'Duplicate resume was executed twice');
  const end = performance.now() + 20000;
  let next;
  do {
    next = await call('get', {id});
    if (next.result) break;
    await new Promise(resolve => setTimeout(resolve, 100));
  } while (performance.now() < end);
  check(next.result?.outcome === 'policy_blocked', 'Unexpected new verdict: ' + next.result?.outcome);
  const again = await call('get', {id:row.id});
  check(JSON.stringify(again.result) === JSON.stringify(original.result), 'New attempt rewrote the original');
  const final = await list();
  check(final.entries.length === 2 && !final.more, 'Unexpected attempt count');
  return {original:row.id, verdict:again.result.outcome, image:{width,height}, resumed:id, duplicate:duplicate.id,
    second_verdict:next.result.outcome, attempts:final.entries.length};
}
