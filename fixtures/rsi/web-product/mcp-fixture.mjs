export async function replyToMcp(request, response) {
  if (request.method !== 'POST') return response.writeHead(405).end();
  let body = '';
  for await (const chunk of request) body += chunk;
  const {id,method} = JSON.parse(body);
  const reply = (status, value) => response.writeHead(status, {'content-type':'application/json'})
    .end(JSON.stringify({jsonrpc:'2.0',id,...value}));
  if (method === 'server/discover') return reply(400,{error:{code:-32602,message:'Initialize first'}});
  if (method === 'notifications/initialized') return response.writeHead(202).end();
  if (method === 'initialize') return reply(200,{result:{
    protocolVersion:'2025-11-25',serverInfo:{name:'test',version:'1'},capabilities:{tools:{}},
  }});
  if (method === 'tools/list') return reply(200,{result:{tools:[{
    name:'read_example',description:'Read the fixture',inputSchema:{type:'object',properties:{}},
  }]}});
  return reply(200,{error:{code:-32601,message:'Unknown method'}});
}
