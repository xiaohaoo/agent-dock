import { defineConfig, mergeConfig } from 'vite';
import baseConfig from '../vite.config';

export default defineConfig(environment => mergeConfig(
  typeof baseConfig === 'function' ? baseConfig(environment) : baseConfig,
  {
    optimizeDeps: { entries: ['.playwright-mcp/workspace-navigation-I393.html', '.playwright-mcp/workspace-refresh-I392.html'] },
    server: {
      host: '127.0.0.1', port: 14393, strictPort: true,
      watch: { ignored: ['**/src-tauri/**', '**/.playwright-mcp/**', '**/doc/**', '**/dist-portable-smoke-I393*/**'] },
    },
  },
));
