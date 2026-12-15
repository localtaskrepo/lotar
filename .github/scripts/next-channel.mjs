// release.yml asks this before it moves a channel pointer (npm and Docker
// `next`, Formula/lotar-next.rb) for a prerelease (DEV-1412). Release runs
// overlap (one takes over an hour, next.yml tags hourly) and can be rerun, so
// an older run that finishes last would move `next` backwards. The step reads
// the version the pointer names now and passes it here; a next build moves the
// pointer only past an older next build. Each pointer's check and write run in
// one job of a concurrency group, so no other run moves it in between. A newer
// tag whose run failed does not hold an older build back: the published
// version decides, not the tags. Any other tag (stable, or a hand-made
// prerelease such as v1.0.0-rc.1), or a pointer that names no next build,
// always moves.
//
// Usage: node .github/scripts/next-channel.mjs <tag> [<published version>]
// Writes move=true|false to GITHUB_OUTPUT (stdout without it).

import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const NEXT_VERSION = /^v?([0-9]+)\.([0-9]+)\.([0-9]+)-next\.([0-9]+)$/;

function parts(version) {
    const match = NEXT_VERSION.exec(version.trim());
    return match ? match.slice(1).map(Number) : null;
}

function compare(a, b) {
    for (let i = 0; i < a.length; i += 1) {
        if (a[i] !== b[i]) return a[i] - b[i];
    }
    return 0;
}

// tag: the release run's tag; published: the version the pointer names now
// (empty when it names none).
export function movesChannel(tag, published = '') {
    const own = parts(tag);
    const theirs = parts(published);
    if (!own || !theirs) return true;
    return compare(own, theirs) >= 0;
}

function main() {
    const [tag, published = ''] = process.argv.slice(2);
    if (!tag) throw new Error('usage: next-channel.mjs <tag> [<published version>]');
    const move = movesChannel(tag, published);
    if (!move) console.log(`::notice::${tag} is older than ${published}, which next names: this run moves no pointer.`);
    const output = `move=${move}\n`;
    if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, output);
    else process.stdout.write(output);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
