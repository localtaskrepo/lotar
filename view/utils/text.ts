import type { TaskDTO } from '../api/types'

/** A ticket's title as the lists show it. */
export function taskTitle(task: Pick<TaskDTO, 'title'>): string {
    return task.title || 'Untitled task'
}

/**
 * DEV-92 deletion predicate: `deleted_at` PRESENCE decides the tombstone
 * state (mirrors the backend's Option<String>). An empty string is a present
 * value and therefore deleted — never use truthiness for this check.
 */
export function isDeletedTask(task: Pick<TaskDTO, 'deleted_at'> | null | undefined): boolean {
    return task?.deleted_at !== undefined && task.deleted_at !== null
}

/**
 * Merge a server task snapshot into a reactive task object while keeping the
 * deletion lifecycle key honest: an active DTO (no `deleted_at` key) must
 * CLEAR a previous tombstone — plain Object.assign would keep the stale key.
 */
export function applyTaskSnapshot(target: TaskDTO, source: TaskDTO | null | undefined): void {
    if (!source) return
    Object.assign(target, source)
    if (!isDeletedTask(source)) target.deleted_at = undefined
    // `archived` is omitted when false, so clear a stale flag the same way.
    if (!source.archived) target.archived = undefined
    // The server omits empty optional fields: an old value left here would make
    // the emptied form field look like the user's own edit (DEV-2120).
    for (const field of ['reporter', 'assignee', 'due_date', 'effort', 'description'] as const) {
        if (source[field] === undefined) target[field] = undefined
    }
}

/**
 * `text` without its emphasis marks (`*`, `_`, `~`), paired as the renderer pairs them (CommonMark's delimiter
 * rules), so that a mark without a partner stays: `**src/*.ts**` reads `src/*.ts`.
 */
function withoutEmphasis(text: string): string {
    const runs = Array.from(text.matchAll(/\*+|_+|~+/g), ({ 0: marks, index }) => {
        const end = index + marks.length
        // The characters next to the run: two code units hold any one character.
        const before = text.slice(Math.max(0, index - 2), index)
        const after = text.slice(end, end + 2)
        const [spaceBefore, spaceAfter] = [/(?:^|\s)$/u.test(before), /^(?:\s|$)/u.test(after)]
        const [signBefore, signAfter] = [/[\p{P}\p{S}\p{Co}]$/u.test(before), /^[\p{P}\p{S}\p{Co}]/u.test(after)]
        // Next to a `~`, `*` and `_` always open or close.
        const nested = !marks.startsWith('~')
        const left = (!spaceAfter && (!signAfter || spaceBefore || signBefore)) || (nested && after.startsWith('~'))
        const right = (!spaceBefore && (!signBefore || spaceAfter || signAfter)) || (nested && before.endsWith('~'))
        const inWord = marks.startsWith('_') && left && right
        return {
            index,
            end,
            mark: marks.charAt(0),
            left: marks.length,
            opens: left && (!inWord || spaceBefore || signBefore),
            closes: right && (!inWord || spaceAfter || signAfter),
        }
    })
    type Run = (typeof runs)[number]
    const pairs = (open: Run, close: Run) => {
        if (open.mark !== close.mark) return false
        if (open.mark === '~') return open.left === close.left && open.left <= 2
        const ambiguous = open.closes || close.opens
        return !ambiguous || (open.left + close.left) % 3 !== 0 || open.left % 3 === 0
    }
    // The runs that can still open a pair, and per kind of closing run how many of the first ones it can't pair with, so
    // that no search repeats an earlier one (DEV-2499). A kind is all that `pairs` reads of the closing run.
    const openers: Run[] = []
    const ruledOut = new Map<string, number>()
    for (const close of runs) {
        while (close.closes && close.left) {
            const size = close.mark === '~' ? Math.min(close.left, 3) : close.left % 3
            const kind = `${close.mark}${size}${close.opens}`
            const from = ruledOut.get(kind) ?? 0
            let at = openers.length - 1
            let open = openers[at]
            while (open && at >= from && !pairs(open, close)) open = openers[--at]
            if (!open || at < from) {
                ruledOut.set(kind, openers.length)
                break
            }
            const used = Math.min(open.left, close.left, 2)
            open.left -= used
            close.left -= used
            // Marks between a pair can't reach outside it.
            openers.length = open.left ? at + 1 : at
            // The opening run is shorter now, so it may pair with a kind it didn't before.
            for (const [other, count] of ruledOut) if (count > at) ruledOut.set(other, at)
        }
        if (close.opens && close.left) openers.push(close)
    }
    let out = ''
    let end = 0
    for (const run of runs) {
        out += text.slice(end, run.index) + run.mark.repeat(run.left)
        end = run.end
    }
    return out + text.slice(end)
}

/**
 * One line of Markdown as plain text, for a one-line summary in the entry chunk, which leaves the renderer out (DEV-2497).
 * Characters that mark nothing stay, as in `2 * 3` or `my_file`; so does everything in inline code.
 */
export function plainMarkdownLine(line: string): string {
    // Escaped characters, inline code and plain links wait outside the text, so the steps below don't read marks in them.
    const kept: string[] = []
    const text = line
        .replace(
            /\\([!-/:-@[-`{-~])|(?<!`)(`+)(?!`)(.+?)(?<!`)\2(?!`)|<((?:https?:|mailto:)[^\s<>]+)>/g,
            (_match, escaped?: string, _ticks?: string, code?: string, link?: string) =>
                `\uE000${kept.push(escaped ?? code?.trim() ?? link ?? '') - 1}\uE001`,
        )
        .replace(/^\s*(?:(?:#{1,6}|[-*+])\s+|>\s*)+/, '')
        .replace(/!?\[([^[\]]*)\]\((?:[^()]|\([^()]*\))*\)/g, '$1')
    return withoutEmphasis(text)
        .replace(/\uE000(\d+)\uE001/g, (_match, index: string) => kept[Number(index)] ?? '')
        .trim()
}

/** Latin letters that Unicode doesn't split into a letter and its accent. */
const UNSPLIT_LATIN: Record<string, string> = {
    æ: 'ae',
    đ: 'd',
    ð: 'd',
    ħ: 'h',
    ı: 'i',
    ĳ: 'ij',
    ŀ: 'l',
    ł: 'l',
    ø: 'o',
    œ: 'oe',
    ß: 'ss',
    ŧ: 't',
    þ: 'th',
}

/**
 * Lowercase text without Latin accents, as the server's `fold` (crates/lotar-core/src/utils/text_search.rs) writes it.
 * Marks on letters outside Latin stay: `й` is another letter than `и`.
 */
export function foldText(text: string): string {
    if (/^\p{ASCII}*$/u.test(text)) return text.toLowerCase()
    let out = ''
    // Letter by letter: lowercasing a whole word writes a final Greek sigma differently.
    for (const char of text) {
        for (const lower of char.toLowerCase()) {
            const base = lower.normalize('NFD').charAt(0)
            const plain = UNSPLIT_LATIN[base] ?? (/[a-z]/.test(base) ? base : null)
            if (plain !== null) out += plain
            else if (!/[\u0300-\u036f]/.test(lower) || !/[a-z]$/.test(out)) out += lower
        }
    }
    return out
}

/** The custom field a history change names (`field:<name>`), or null for a built-in field. */
export function customFieldOfChange(field: string): string | null {
    return field.startsWith('field:') ? field.slice('field:'.length) : null
}

/** Capitalize the first character of a string. */
export function titleCase(value: string): string {
    return value ? value.charAt(0).toUpperCase() + value.slice(1) : value
}

/** Text as a native `<option>` renders it: runs of ASCII whitespace read as one space, none at the ends (DEV-1420). */
function optionText(value: string): string {
    return value.replace(/[\t\n\f\r ]+/g, ' ').trim()
}

/**
 * A custom field key as a label: `source_repo` reads `Source repo`; a key with no words (`__`) stays raw (DEV-1401), its
 * whitespace collapsed like the rest (DEV-1420).
 */
export function fieldLabel(name: string): string {
    return titleCase(optionText(name.replace(/[_-]+/g, ' '))) || optionText(name) || name
}

/**
 * Labels for a set of custom field keys that stay distinct, also from the `reserved` built-in labels (case-insensitive).
 * A label shared with another choice adds the raw key, so `source_repo` and `source repo` read
 * `Source repo (source_repo)` and `Source repo (source repo)`; that repeats until no unsuffixed label collides, and a
 * suffixed label that still collides gets a number. Labels come out with whitespace collapsed, as an `<option>` shows
 * them, so `sample_key` and `sample-  key` never read the same (DEV-1420).
 */
export function fieldLabels(names: Iterable<string>, reserved: Iterable<string> = []): Map<string, string> {
    const keys = [...new Set(names)]
    const taken = [...reserved].map((label) => optionText(label).toLowerCase())
    const labels = new Map(keys.map((name) => [name, fieldLabel(name)]))
    const suffixed = new Set<string>()
    for (;;) {
        const counts = new Map<string, number>()
        for (const label of [...taken, ...[...labels.values()].map((label) => label.toLowerCase())]) {
            counts.set(label, (counts.get(label) ?? 0) + 1)
        }
        const clashing = keys.filter(
            (name) => !suffixed.has(name) && (counts.get((labels.get(name) ?? name).toLowerCase()) ?? 0) > 1,
        )
        if (clashing.length === 0) break
        for (const name of clashing) {
            labels.set(name, optionText(`${fieldLabel(name)} (${name})`))
            suffixed.add(name)
        }
    }
    const seen = new Set(taken)
    for (const name of keys) {
        const base = labels.get(name) ?? name
        let label = base
        for (let n = 2; seen.has(label.toLowerCase()); n++) label = `${base} ${n}`
        seen.add(label.toLowerCase())
        labels.set(name, label)
    }
    return labels
}

/** Longest project prefix accepted in a task ID, in bytes (backend grammar). */
const MAX_TASK_ID_PREFIX_BYTES = 64

/** Largest numeric task suffix supported (u64::MAX); compared exactly via BigInt. */
const MAX_TASK_NUMBER = 18446744073709551615n

const ASCII_DIGITS = /^[0-9]+$/
const UNICODE_ALPHANUMERIC = /[\p{Alphabetic}\p{Number}]/u

/** Canonical task ID parts: exact-case project prefix plus numeric suffix. */
export interface TaskIdParts {
    /** Project prefix; may itself contain dashes (`ABC-OPS` in `ABC-OPS-12`). */
    project: string
    /** Canonical numeric suffix without padding (`TP-001` → `1`), kept as a string so u64 values never lose JS number precision. */
    number: string
}

function isValidProjectPrefix(prefix: string): boolean {
    if (!prefix) return false
    if (new TextEncoder().encode(prefix).length > MAX_TASK_ID_PREFIX_BYTES) return false
    const characters = Array.from(prefix)
    const first = characters[0]
    if (!first || !UNICODE_ALPHANUMERIC.test(first)) return false
    return characters.every((char) => UNICODE_ALPHANUMERIC.test(char) || char === '_' || char === '-')
}

/**
 * Parse a task ID the way the backend does: the FINAL dash-separated segment
 * is the numeric suffix and the rest is the project prefix. Exact case, no
 * trimming, padded spellings collapse to their canonical number. Malformed IDs
 * (empty, no dash, non-ASCII-digit suffix, `+`/junk suffix, invalid or
 * overlong prefix, u64 overflow) return null so callers fail closed instead
 * of deriving a bogus project prefix.
 *
 * Prefix characters follow Rust's `char::is_alphanumeric` exactly: Unicode
 * `Alphabetic` (letters plus Other_Alphabetic marks) or `Number` (Nd/Nl/No),
 * so `\p{Alphabetic}`/`\p{Number}` are used rather than `\p{L}`/`\p{N}`,
 * which would wrongly reject marks the backend accepts. The numeric suffix
 * stays ASCII-digits-only regardless.
 */
export function parseTaskId(id: string | null | undefined): TaskIdParts | null {
    const value = id || ''
    const dash = value.lastIndexOf('-')
    if (dash <= 0 || dash === value.length - 1) return null
    const project = value.slice(0, dash)
    const suffix = value.slice(dash + 1)
    if (!isValidProjectPrefix(project)) return null
    if (!ASCII_DIGITS.test(suffix)) return null
    let number: bigint
    try {
        number = BigInt(suffix)
    } catch {
        return null
    }
    if (number > MAX_TASK_NUMBER) return null
    return { project, number: number.toString() }
}

/** Project prefix of a task ID (`ABC-OPS-12` → `ABC-OPS`); empty when malformed. */
export function projectOf(id: string | null | undefined): string {
    return parseTaskId(id)?.project ?? ''
}

/** Canonical numeric suffix of a task ID (`ABC-OPS-12` → `12`, `TP-001` → `1`); empty when malformed. */
export function numericOf(id: string | null | undefined): string {
    return parseTaskId(id)?.number ?? ''
}

/** Exact-case project prefix for config/sync/attachment requests, or null when the ID is malformed. */
export function projectPrefixOfTaskId(id: string | null | undefined): string | null {
    return parseTaskId(id)?.project ?? null
}

/**
 * Display text for a value from untyped data (rule YAML, custom fields): what `String()` writes, except that lists
 * are joined item by item and plain objects become JSON instead of "[object Object]".
 */
export function displayText(value: unknown): string {
    if (Array.isArray(value)) return value.map(displayText).join(',')
    if (value !== null && typeof value === 'object' && value.toString === Object.prototype.toString) {
        return JSON.stringify(value)
    }
    return String(value)
}

/**
 * Removes `key` from a record that is used as a dictionary, such as reactive per-id state that templates index.
 * Vue tracks the deletion; a Map would not be indexable from templates.
 */
export function removeKey(record: object, key: PropertyKey): void {
    Reflect.deleteProperty(record, key)
}
