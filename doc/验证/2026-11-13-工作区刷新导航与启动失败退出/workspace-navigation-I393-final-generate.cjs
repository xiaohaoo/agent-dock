const fs = require('node:fs');
const prefix = '.playwright-mcp/workspace-navigation-I393-';
const nextPrefix = '.playwright-mcp/workspace-navigation-I393-final-';
for (const suffix of ['desktop.cjs', 'restart.cjs', 'offline.cjs', 'launch.ps1']) {
  let source = fs.readFileSync(prefix + suffix, 'utf8').replaceAll('workspace-navigation-I393-', 'workspace-navigation-I393-final-');
  source = source.replaceAll('dist-portable-smoke-I393-navigation-20261113', 'dist-portable-smoke-I393-navigation-final-20261113');
  if (suffix === 'launch.ps1') {
    source = source.replaceAll('workspace-navigation-I393-final-native-build.json', 'workspace-navigation-I393-final-build.json')
      .replaceAll('$build.exitCode', '$build.nativeExitCode')
      .replaceAll('workspace-navigation-I393-final-native-build.log', 'workspace-navigation-I393-final-native.log');
  }
  fs.writeFileSync(nextPrefix + suffix, source);
}
