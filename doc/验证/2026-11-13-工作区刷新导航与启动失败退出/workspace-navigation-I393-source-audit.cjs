const fs = require('node:fs');
const crypto = require('node:crypto');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const prefix = '.playwright-mcp/workspace-navigation-I393-';
const original = fs.readFileSync('.playwright-mcp/workspace-baseline-I393.tsx', 'utf8')
  .replaceAll('"/src/components/', '"./').replaceAll('"/src/', '"../');
assert.equal(crypto.createHash('sha256').update(original).digest('hex'), JSON.parse(fs.readFileSync(prefix + 'source-before.json')).sha256);
fs.writeFileSync(prefix + 'workspace-before.tsx', original);
const sourceList = [
  [prefix + 'workspace-before.tsx', 'src/components/agent-dock-workspace.tsx', 'workspace'],
  [prefix + 'api-before.ts', 'src/api.ts', 'api'],
  [prefix + 'app-before.rs', 'src-tauri/src/commands/app.rs', 'app'],
];
for (const [before, after, label] of sourceList) {
  const diff = spawnSync('git', ['diff', '--no-index', '--no-color', '--', before, after], { encoding: 'utf8' });
  assert.equal(diff.status, 1);
  fs.writeFileSync(prefix + label + '.diff', diff.stdout);
  fs.copyFileSync(after, prefix + label + '-final.' + after.split('.').pop());
}
console.log('Original source hash reconstructed; three scoped diffs saved');
