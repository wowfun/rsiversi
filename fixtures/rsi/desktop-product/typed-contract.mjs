export async function recordedCatalog({protocol, epoch, target}) {
  async function read(operation, input) {
    const url = '/api/v2/' + protocol.name + '/' + protocol.version + '/session/' + operation + '/read';
    const reply = await fetch(url, {
      method: 'POST', body: JSON.stringify({target, input}),
      headers: {'content-type':'application/json','x-rsi-csrf':'1','x-rsi-wire-version':'2','x-rsi-host-epoch':epoch},
    });
    if (!reply.ok) throw new Error(operation + ' HTTP ' + reply.status);
    const page = await reply.json();
    if (page.target !== target) throw new Error('Unexpected Session');
    return page.body;
  }
  const {entries} = await read('conversation-history/15', {before:null,limit:64,include_inherited:false});
  const tools = entries.filter(row => row.role === 'tool');
  if (tools.length !== 1 || tools[0].tool_name !== 'host_profile') throw new Error('Expected one catalog invocation');
  const {intent_seq, fact_seq, tool_result} = tools[0];
  const {contract} = await read('tool-result/1', {
    intent:{seq:String(intent_seq),field:{kind:'tool_arguments'}},
    result:{seq:String(fact_seq),field:{kind:'tool_value'}},
  });
  if (contract.kind !== 'matched') throw new Error('Unmatched catalog declaration');
  const result = document.querySelector('.rsi-entry-tool .rsi-record-detail > details[open]');
  const field = (tree, key) => [...tree.children].find(row =>
    row.querySelector('.rsi-json-key')?.textContent === JSON.stringify(key));
  const body = result.querySelector('.rsi-json-fields');
  const value = field(body, 'value').querySelector('.rsi-json-fields');
  const data = field(value, 'data').querySelector('.rsi-json-fields');
  const leaves = field(data, 'leaves').querySelector('summary');
  const stored = tool_result.value.data.leaves;
  result.scrollIntoView({block:'center'});
  return {
    locale:document.documentElement.lang,
    contract:{id:contract.id, version:contract.version},
    operation:JSON.parse(field(value, 'operation').querySelector('.rsi-json-string').textContent),
    leaves:Array.isArray(stored) && leaves.textContent === '"leaves": [' + stored.length + ']',
    fits:[result, data, document.documentElement].every(element => element.scrollWidth <= element.clientWidth + 1),
  };
}
