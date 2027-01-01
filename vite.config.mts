import vue from '@vitejs/plugin-vue';
import { readFileSync } from 'fs';
import { dirname, resolve } from 'path';
import { fileURLToPath } from 'url';
import type { UserConfig } from 'vite';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

// The version the UI shows: the release tag the release workflow builds
// (LOTAR_BUILD_VERSION, 0.17.0-next.3), else Cargo.toml's. Read once and
// injected into import.meta.env (DEV-1469).
function readCargoVersion(): string {
    if (process.env.LOTAR_BUILD_VERSION) return process.env.LOTAR_BUILD_VERSION;
    try {
        const cargoToml = readFileSync(resolve(__dirname, 'Cargo.toml'), 'utf8');
        // naive regex: first version = "x.y.z" occurrence
        const m = cargoToml.match(/^\s*version\s*=\s*"(.*?)"/m);
        return m?.[1] || '0.0.0';
    } catch {
        return '0.0.0';
    }
}
const CARGO_VERSION = readCargoVersion();

// DEV-274: pages load on demand; DEV-992: so does the global task panel;
// DEV-1084: so do markdown charts (Chart.js); DEV-2495: and the Markdown
// renderer (LazyMarkdownContent.vue). The entry chunk (~421 kB) holds
// the default Tasks page and the app shell. Keep the warning close above it so
// growth stays visible.
const CHUNK_SIZE_WARNING_KB = 520;

// A package's entry chunk is named after the package: Mermaid loads each
// diagram type from a package of its own, and all would be called `dist`.
const PACKAGE_ENTRY = /\/node_modules\/(?:@[^/]+\/)?([^/]+)\/dist\/index\.js$/;

const baseConfig: UserConfig = {
    plugins: [vue()],
    root: resolve(__dirname, 'view'),
    build: {
        outDir: resolve(__dirname, 'target/web'),
        emptyOutDir: true,
        chunkSizeWarningLimit: CHUNK_SIZE_WARNING_KB,
        rolldownOptions: {
            output: {
                chunkFileNames: ({ facadeModuleId }) => {
                    const name = facadeModuleId?.match(PACKAGE_ENTRY)?.[1];
                    return name ? `assets/npm-${name}-[hash].js` : 'assets/[name]-[hash].js';
                },
            },
        },
    },
    define: {
        'import.meta.env.VITE_CARGO_VERSION': JSON.stringify(CARGO_VERSION),
    },
    server: {
        port: 5173,
        open: false,
        proxy: {
            '/api': {
                target: 'http://localhost:8080',
                changeOrigin: true,
                // Don't proxy Vite module imports from view/api/ (*.ts etc.)
                bypass: (req) => {
                    if (req.url && /\.(ts|js|vue|css|json|mts)(\?|$)/.test(req.url)) {
                        return req.url;
                    }
                },
                // Prevent response buffering so SSE (text/event-stream) works
                configure: (proxy) => {
                    proxy.on('proxyReq', (proxyReq) => {
                        proxyReq.removeHeader('accept-encoding');
                        // The backend rejects mutating requests whose Origin does not
                        // match its own Host; the dev server proxies same-origin for
                        // the browser, so the rewritten request must carry no Origin.
                        proxyReq.removeHeader('origin');
                    });
                },
            },
        },
    },
};

export default baseConfig;
export { baseConfig };
