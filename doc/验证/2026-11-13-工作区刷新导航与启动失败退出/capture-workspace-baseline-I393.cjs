const fs = require('node:fs');
const crypto = require('node:crypto');
const sourcePath = 'src/components/agent-dock-workspace.tsx';
const source = fs.readFileSync(sourcePath, 'utf8');
const outputPath = '.playwright-mcp/workspace-baseline-I393.tsx';
if (fs.existsSync(outputPath)) throw new Error('The pre-change baseline already exists');
const baseline = source.replaceAll('"./', '"/src/components/').replaceAll('"../', '"/src/');
fs.writeFileSync(outputPath, baseline);
fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-source-before.json', JSON.stringify({
  sourcePath, sha256: crypto.createHash('sha256').update(source).digest('hex'),
  baseline: outputPath, baselineSha256: crypto.createHash('sha256').update(baseline).digest('hex'),
  transformation: 'Only resolve relative module imports to original absolute /src/ paths for fixture mounting',
}, null, 2));
