import path from 'node:path';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, URL } from 'node:url';

import vue from '@vitejs/plugin-vue';
import { defineConfig, loadEnv } from 'vite';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoEnvDirCandidate = path.resolve(__dirname, '..');
const filesystemRoot = path.parse(repoEnvDirCandidate).root;
const envDir =
  process.env.VITE_ENV_DIR ||
  (repoEnvDirCandidate !== filesystemRoot &&
  (existsSync(path.join(repoEnvDirCandidate, '.env')) ||
    existsSync(path.join(repoEnvDirCandidate, '.env.example')))
    ? repoEnvDirCandidate
    : __dirname);
const viteCacheDir = path.resolve(__dirname, '..', 'node_modules', '.vite', 'wunder-frontend');

const parsePort = (value: unknown, fallback: number): number => {
  const parsed = Number.parseInt(String(value || '').trim(), 10);
  if (Number.isInteger(parsed) && parsed > 0) {
    return parsed;
  }
  return fallback;
};

const appVersionConfigCandidates = [
  process.env.WUNDER_APP_VERSION_CONFIG_PATH,
  process.env.APP_VERSION_CONFIG_PATH,
  path.resolve(__dirname, 'config', 'app_version.json'),
  path.resolve(__dirname, '..', 'config', 'app_version.json')
].filter((value): value is string => Boolean(value && String(value).trim()));

const loadVersionFromPackageJson = (): string => {
  const packageJsonPath = path.resolve(__dirname, 'package.json');
  if (!existsSync(packageJsonPath)) {
    return '';
  }
  const raw = JSON.parse(readFileSync(packageJsonPath, 'utf-8')) as { version?: unknown };
  return String(raw?.version || '').trim();
};

const loadAppVersion = (): string => {
  const explicitVersion = String(
    process.env.WUNDER_APP_VERSION || process.env.APP_VERSION || ''
  ).trim();
  if (explicitVersion) {
    return explicitVersion;
  }

  for (const configPath of appVersionConfigCandidates) {
    if (!existsSync(configPath)) {
      continue;
    }
    const raw = JSON.parse(readFileSync(configPath, 'utf-8')) as { version?: unknown };
    const version = String(raw?.version || '').trim();
    if (version) {
      return version;
    }
    throw new Error(`Missing app version in ${configPath}`);
  }

  const packageVersion = loadVersionFromPackageJson();
  if (packageVersion) {
    console.warn('[vite] app_version.json missing, falling back to frontend/package.json version');
    return packageVersion;
  }

  throw new Error(
    `Unable to resolve app version from env, config, or package.json. Tried: ${appVersionConfigCandidates.join(', ')}`
  );
};

const appVersion = loadAppVersion();

const normalizePath = (id: string) => id.replace(/\\/g, '/');

const resolveManualChunk = (rawId: string) => {
  const id = normalizePath(rawId);
  if (!id.includes('/node_modules/')) {
    return undefined;
  }
  if (
    id.includes('/node_modules/vue/') ||
    id.includes('/node_modules/@vue/') ||
    id.includes('/node_modules/vue-router/') ||
    id.includes('/node_modules/pinia/')
  ) {
    return 'vendor-vue';
  }
  if (id.includes('/node_modules/element-plus/')) {
    return 'vendor-element-plus';
  }
  if (id.includes('/node_modules/@antv/')) {
    return 'vendor-antv';
  }
  if (id.includes('/node_modules/echarts/') || id.includes('/node_modules/zrender/')) {
    return 'vendor-echarts';
  }
  if (id.includes('/node_modules/markdown-it/')) {
    return 'vendor-markdown';
  }
  if (id.includes('/node_modules/axios/')) {
    return 'vendor-http';
  }
  // Let Rollup keep editor, formula and other optional dependencies in their
  // actual entry chunks; a shared catch-all eagerly loads every feature.
  return undefined;
};

export default defineConfig(({ mode }) => {
  const desktopBuild = mode === 'desktop';
  const loadedEnv = loadEnv(mode, envDir, '');
  const devProxyTarget =
    loadedEnv.VITE_DEV_PROXY_TARGET || process.env.VITE_DEV_PROXY_TARGET || 'http://127.0.0.1:18000';
  const frontendPort = parsePort(loadedEnv.FRONTEND_PORT || process.env.FRONTEND_PORT, 18002);
  const makeProxyRule = () => ({
    target: devProxyTarget,
    changeOrigin: true,
    ws: true,
    secure: false
  });

  return {
    cacheDir: viteCacheDir,
    envDir,
    define: {
      __WUNDER_APP_VERSION__: JSON.stringify(appVersion),
      __WUNDER_DESKTOP_BUILD__: JSON.stringify(desktopBuild)
    },
    plugins: [vue()],
    build: {
      rollupOptions: {
        output: {
          manualChunks(id) {
            return resolveManualChunk(id);
          }
        }
      }
    },
    resolve: {
      // CodeMirror 靠 instanceof 识别扩展、用对象标识匹配 facet/tag。只要
      // node_modules 里出现第二份 @codemirror/*（例如嵌套安装、另一个
      // node_modules 根），编辑器创建时就会抛 “Unrecognized extension value”。
      // 强制这些包只解析到同一份实例，避免同一 bundle 里打进两套编辑器内核。
      dedupe: [
        '@codemirror/state',
        '@codemirror/view',
        '@codemirror/language',
        '@codemirror/commands',
        '@codemirror/search',
        '@codemirror/autocomplete',
        '@lezer/common',
        '@lezer/highlight',
        '@lezer/lr'
      ],
      alias: {
        '@': fileURLToPath(new URL('./src', import.meta.url))
      }
    },
    server: {
      host: '0.0.0.0',
      port: frontendPort,
      fs: {
        allow: [path.resolve(__dirname, '..')]
      },
      proxy: {
        '/bridge': makeProxyRule(),
        '/docs': makeProxyRule(),
        '/third': makeProxyRule(),
        '/wunder': makeProxyRule(),
        '/a2a': makeProxyRule(),
        '/.well-known/agent-card.json': makeProxyRule()
      }
    }
  };
});
