from pathlib import Path

source = Path('scripts/verify-native-codex-project.mjs').read_text(encoding='utf-8')
start = source.index('await writeFile(join(root, "mcp.cjs")')
end = source.index('\nfunction respond', start)
stub = source[start:end].replace('I398', 'I399')
start = source.index('function respond')
end = source.index('const baseUrl', start)
model = source[start:end].replace('I398', 'I399')
header = '''import { randomUUID } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import http from "node:http";

// 复用I398已验明的Responses/MCP原生夹具协议；只记录布尔观测，不保存原始请求。
export async function writeDesktopMcp(root) {
'''
output = header + stub + '\n}\n\nexport async function startDesktopModel(root, key, redact) {\nconst requestList = [], phaseCounts = new Map();\nlet serverError;\n' + model + '''return {
  baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
  requestList,
  get serverError() { return serverError; },
  async close() { server.closeAllConnections(); await new Promise(done => server.close(done)); },
};
}
'''
target = Path('scripts/verify-desktop-project-model.mjs')
assert not target.exists()
target.write_text(output, encoding='utf-8')
