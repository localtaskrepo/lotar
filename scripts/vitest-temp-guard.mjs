// Vitest global setup for the UI and smoke suites (DEV-315): tests clean up after themselves. The run gets a fresh
// temp folder (workers, the lotar binary and browsers inherit it), and the run fails if anything is left in it.
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import process from 'node:process';

// os.tmpdir() reads TMPDIR on POSIX and TEMP/TMP on Windows.
const TEMP_VARS = ['TMPDIR', 'TEMP', 'TMP'];
// Chromium's own temp files (base::CreateTemporaryFile), which it can leave behind when Playwright closes the browser
// (DEV-589). They are removed with the folder.
const CHROMIUM_TEMP = /^\.org\.chromium\.Chromium\./;

const LISTED_ENTRIES = 20;

/** A folder's contents, two levels deep and at most LISTED_ENTRIES, as ` [a, a/b, …]`; nothing for a file. */
function describe(entry) {
    let names;
    try {
        names = readdirSync(entry, { recursive: true })
            .map(String)
            .filter((name) => name.split(path.sep).length <= 2);
    } catch {
        return '';
    }
    const shown = names.sort().slice(0, LISTED_ENTRIES);
    const more = names.length > shown.length ? `, … ${names.length - shown.length} more` : '';
    return ` [${shown.join(', ')}${more}]`;
}

export default function setup() {
    const root = mkdtempSync(path.join(tmpdir(), 'lotar-vitest-temp-'));
    for (const name of TEMP_VARS) {
        process.env[name] = root;
    }

    return () => {
        const leftovers = readdirSync(root).filter((name) => !CHROMIUM_TEMP.test(name));
        // What a left folder holds tells what wrote it, for example a process that outlived its test (DEV-1286).
        const details = leftovers.map((name) => `${name}${describe(path.join(root, name))}`);
        rmSync(root, { recursive: true, force: true });
        if (leftovers.length > 0) {
            throw new Error(
                `Tests left ${leftovers.length} entries in the temp folder; remove them where they are created: ${details.join(', ')}`,
            );
        }
    };
}
