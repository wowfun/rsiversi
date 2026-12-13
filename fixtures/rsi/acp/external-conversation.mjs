export async function exerciseDelegation({protocol, epoch}) {
  function check(ok, message) {
    if (!ok) throw new Error(message);
  }
  async function call(name, body, effect = 'read') {
    const url = '/api/v2/' + protocol.name + '/' + protocol.version + '/external-conversation/' + name + '/1/' + effect;
    const result = await fetch(url, {method:'POST', body:JSON.stringify(body), headers:{
      'content-type':'application/json', 'x-rsi-wire-version':'2', 'x-rsi-csrf':'1', 'x-rsi-host-epoch':epoch,
    }});
    check(result.ok, name + ' returned HTTP ' + result.status);
    return result.json();
  }
  const listed = await call('list', {after:null});
  check(listed.length === 1 && listed[0].endpoint === 'sdk-agent', 'Expected one SDK delegation');
  const {id, epoch:initial} = listed[0];
  const receipt = document.querySelector('[data-tool-name=external_agent] .rsi-tool-output');
  check(receipt?.querySelector('pre')?.textContent === id &&
    receipt.innerText.includes('sdk-agent') && receipt.innerText.includes('Recorded state · Ready'), 'Wrong Tool receipt');
  const run = (name, options = {}) => call(name, {id, ...options}, 'mutation');
  async function waitFor(label, matches) {
    const deadline = performance.now() + 15000;
    do {
      const view = await call('view', {id});
      if (matches(view)) return view;
      await new Promise(resolve => setTimeout(resolve, 50));
    } while (performance.now() < deadline);
    throw new Error('Missing peer state: ' + label);
  }
  const ready = status => waitFor(status, view => view.snapshot.status === status);

  for (const [text, option] of [['permission', 'sdk-exact-always'], ['reject-always', 'sdk-exact-never']]) {
    await run('submit', {text});
    const {permissions} = await waitFor('permission', view => view.permissions.length === 1);
    const request = permissions[0];
    check(request.options.map(row => row.id).join(' ') === 'sdk-exact-once sdk-exact-always sdk-exact-reject sdk-exact-never',
      'The original permission choices changed');
    await run('answer', {generation:request.generation, permission:request.id, option});
    await ready('completed');
  }
  const history = await call('page', {id, epoch:initial, after:'0'});
  const marker = 'SDK_AGENT_VERIFIED 中文 <script>window.externalExecuted=true</script>';
  const replies = history.page.records.filter(row => JSON.stringify(row.value).includes(marker));
  check(replies.length === 2 && !window.externalExecuted, 'Missing literal SDK replies');
  const reply = replies[0];
  const raw = await call('window', {id, epoch:initial, sequence:reply.sequence, start:0});
  const source = Uint8Array.from(raw.hex.match(/../g), byte => parseInt(byte, 16));
  check(source.length === reply.bytes && new TextDecoder().decode(source).includes(marker), 'Source window differs');

  await run('submit', {text:'wait'});
  await ready('running');
  await run('cancel');
  await ready('cancelled');
  await run('close');
  await run('reconnect', {setup:'resume'});
  const resumed = await waitFor('resume', view => view.connected);
  check(resumed.snapshot.epoch === initial, 'Resume changed epoch');
  await run('close');
  await run('reconnect', {setup:'load'});
  const loaded = await waitFor('load', view => view.connected && view.snapshot.epoch !== initial);
  const current = loaded.snapshot.epoch;
  let after = '0', replay = 0;
  for (;;) {
    const {page, source} = await call('page', {id, epoch:current, after});
    check(source.id === id && source.epoch === current && source.after === after, 'Wrong history binding');
    check(page.records.length > 0 && page.records.length <= 64, 'Empty or oversized history page');
    for (const row of page.records) {
      check(row.epoch === current && row.value.content.text === String(replay), 'Replay mismatch at ' + replay);
      after = row.sequence;
      replay++;
    }
    if (!page.has_more) break;
  }
  check(replay === 1200, 'Incomplete replay');
  await run('close');
  const closed = await call('view', {id});
  check(!closed.connected, 'Peer survived close');
  return {permission_options:4, permissions:2, literal_replies:replies.length,
    source_bytes:source.length, cancelled:true, resumed:true, replay, closed:true};
}
