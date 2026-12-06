import vue from '@vitejs/plugin-vue';
import { readFileSync } from 'fs';
import { dirname, resolve } from 'path';
import { fileURLToPath } from 'url';
import type { UserConfig } from 'vite';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

// Read Cargo.toml version once and inject into import.meta.env
function readCargoVersion(): string {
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

const baseConfig: UserConfig = {
    plugins: [vue()],
    root: resolve(__dirname, 'view'),
    build: {
        outDir: resolve(__dirname, 'target/web'),
        emptyOutDir: true,
        // DEV-274: pages load on demand; DEV-992: so does the global task
        // panel; DEV-1084: so do markdown charts (Chart.js). The entry chunk
        // (~506 kB) holds the default Tasks page and
        // the app shell. Keep the warning close above it so growth stays visible.
        chunkSizeWarningLimit: 520,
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
