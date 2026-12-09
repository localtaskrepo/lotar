#!/usr/bin/env node
// Pre-compress text assets from the Vite build so the server can serve
// Content-Encoding: gzip from the embedded bundle without runtime cost.
//
// Produces two trees:
//   target/web        - raw assets + .gz siblings (used by the dev-mode
//                       filesystem fallback and smoke:ui external serving)
//   target/web-embed  - the tree include_dir embeds into the binary:
//                       .gz variants for compressible text assets plus
//                       byte-exact raw copies of every other Vite-emitted
//                       file (ICO/PNG/JPG/WEBP/...), so assets that must not
//                       be recompressed still ship inside the binary while
//                       each text asset is carried only once (compressed).
import { gzipSync } from 'node:zlib';
import {
    existsSync,
    mkdirSync,
    readdirSync,
    readFileSync,
    realpathSync,
    rmdirSync,
    rmSync,
    statSync,
    writeFileSync,
} from 'node:fs';
import { dirname, join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const compressible = new Set(['.js', '.css', '.svg', '.html']);

// Resolve the asset directories relative to a script URL. fileURLToPath is
// load-bearing on Windows: URL.pathname keeps the leading slash and the
// percent-encoding, so joining it onto a drive produces D:\D:\... paths and
// never decodes spaces or Unicode in the checkout path.
export function targetDirPaths(baseUrl, options) {
    return {
        dist: fileURLToPath(new URL('../target/web', baseUrl), options),
        embed: fileURLToPath(new URL('../target/web-embed', baseUrl), options),
    };
}

// Importing the module (unit tests) must not touch the real target/ tree.
function invokedAsScript() {
    if (!process.argv[1]) return false;
    try {
        return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
    } catch {
        return false;
    }
}

// Pack the embed tree for one finished Vite build: compressible text assets
// are gzipped into `<dist>/<rel>.gz` mirrors and embedded as `<rel>.gz`;
// every other dist file is copied into the embed tree byte-exact with no
// recompression. `.gz` files already in dist are mirrors from a previous
// run, never sources, so they are skipped to avoid duplicating assets. The
// embed tree is synced, not rebuilt: a file is written only when its bytes
// differ and only entries no longer produced are deleted, so an unchanged
// build keeps every mtime and cargo doesn't rerun lotar-web-assets' build
// script or relink the binary (DEV-1225). Pure with respect to this
// checkout: both roots are caller-supplied, so tests drive it entirely with
// temp dirs.
export function packAssets(dist, embed) {
    let total = 0;
    let compressed = 0;
    let gzCount = 0;
    let rawCount = 0;
    // Embed-relative path (with `/` separators) -> the bytes it must hold.
    const wanted = new Map();

    function walk(dir) {
        for (const entry of readdirSync(dir)) {
            const full = join(dir, entry);
            if (statSync(full).isDirectory()) {
                walk(full);
                continue;
            }
            if (entry.endsWith('.gz')) continue;
            const rel = relative(dist, full).split(sep).join('/');
            const raw = readFileSync(full);
            if (compressible.has(entry.slice(entry.lastIndexOf('.')))) {
                total += raw.length;
                const gz = gzipSync(raw, { level: 9 });
                writeFileSync(`${full}.gz`, gz);
                compressed += gz.length;
                wanted.set(`${rel}.gz`, gz);
                gzCount += 1;
            } else {
                wanted.set(rel, raw);
                rawCount += 1;
            }
        }
    }

    walk(dist);
    syncTree(embed, wanted);

    return {
        gzCount,
        rawCount,
        totalBytes: total,
        compressedBytes: compressed,
    };
}

// Make `root` hold exactly `wanted` (relative path -> bytes): delete files
// and folders not wanted, write only files whose bytes differ.
function syncTree(root, wanted) {
    function prune(dir) {
        for (const entry of readdirSync(dir)) {
            const full = join(dir, entry);
            const rel = relative(root, full).split(sep).join('/');
            if (statSync(full).isDirectory()) {
                prune(full);
                if (readdirSync(full).length === 0) rmdirSync(full);
            } else if (!wanted.has(rel)) {
                rmSync(full);
            }
        }
    }
    if (existsSync(root)) prune(root);
    for (const [rel, bytes] of wanted) {
        const dest = join(root, ...rel.split('/'));
        if (existsSync(dest) && readFileSync(dest).equals(bytes)) continue;
        mkdirSync(dirname(dest), { recursive: true });
        writeFileSync(dest, bytes);
    }
}

function run() {
    const { dist, embed } = targetDirPaths(import.meta.url);
    const { gzCount, rawCount, totalBytes, compressedBytes } = packAssets(dist, embed);
    const saved = totalBytes > 0 ? ((1 - compressedBytes / totalBytes) * 100).toFixed(0) : '0';
    console.log(
        `compressed ${(totalBytes / 1024).toFixed(0)}KiB -> ${(compressedBytes / 1024).toFixed(0)}KiB ` +
            `(${saved}% saved), embedding ${gzCount} gz + ${rawCount} raw assets`,
    );
}

if (invokedAsScript()) run();
