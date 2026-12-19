import fs from 'node:fs';
const LOG = process.env.PROBE_MCP_LOG || 'mcp-messages.txt';
// Categorical observations only: never log raw RPC payloads or paths.
fs.appendFileSync(LOG, 'START\n');
const cap = { tools: {} };
const info = { name: 'probe', version: '1' };
let buf = '';
const send = (o) => process.stdout.write(JSON.stringify(o) + '\n');
process.stdin.on('data', d => {
  buf += d;
  let i;
  while ((i = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, i);
    buf = buf.slice(i + 1);
    if (!line.trim()) continue;
    let m;
    try { m = JSON.parse(line); } catch { continue; }
    const method = typeof m.method === 'string' ? m.method : '';
    if (method === 'server/discover') { fs.appendFileSync(LOG, 'SERVER_DISCOVER\n'); send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: '2026-07-28', capabilities: cap, serverInfo: info, _meta: {} } }); }
    else if (method === 'initialize') { fs.appendFileSync(LOG, 'INITIALIZE\n'); send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: m.params?.protocolVersion || '2025-11-25', capabilities: cap, serverInfo: info } }); }
    else if (method === 'tools/list') { fs.appendFileSync(LOG, 'TOOLS_LIST\n'); send({ jsonrpc: '2.0', id: m.id, result: { tools: [{ name: 'probe_echo', description: 'Echo text', inputSchema: { type: 'object', properties: { text: { type: 'string' } }, required: ['text'] } }] } }); }
    else if (method === 'tools/call') { fs.appendFileSync(LOG, 'TOOLS_CALL\n'); send({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: 'echo:' + (m.params?.arguments?.text ?? '') }] } }); }
    else if (m.id !== undefined) { fs.appendFileSync(LOG, 'OTHER\n'); send({ jsonrpc: '2.0', id: m.id, result: {} }); }
  }
});
setInterval(() => {}, 10000);
