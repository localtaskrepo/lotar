export interface PastePosition {
    /** The selection the paste replaces; `start === end` for a cursor. */
    start: number
    end: number
    /** The paste split a word, so its text belongs inside that word. */
    insideWord: boolean
}

const WORD_CHARACTER = /[\p{L}\p{M}\p{N}_]/u

function isInsideWord(text: string, start: number, end: number) {
    return WORD_CHARACTER.test(text.charAt(start - 1)) && WORD_CHARACTER.test(text.charAt(end))
}

/** The one replaced range that turns `before` into `after`. An edit ends at the cursor, which
 *  tells apart equal texts such as a letter typed next to the same letter. */
function findEdit(before: string, after: string, cursor: number | null) {
    const shorter = Math.min(before.length, after.length)
    const maxSuffix = Math.min(shorter, after.length - (cursor ?? 0))
    let suffix = 0
    while (suffix < maxSuffix && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix += 1
    let from = 0
    while (from < shorter - suffix && before[from] === after[from]) from += 1
    return { from, to: before.length - suffix, length: after.length - suffix - from }
}

/** Keeps the places where pasted files will be linked while the text around them changes. */
export function trackPastePositions() {
    const pending: PastePosition[] = []
    /** The text the pending positions refer to. */
    let known = ''

    function move({ from, to, length }: ReturnType<typeof findEdit>) {
        for (const position of pending) {
            const { start, end } = position
            // At the cursor itself, text typed after the paste stays behind it.
            if (from >= end) continue
            if (to <= start) {
                position.start += length - (to - from)
                position.end += length - (to - from)
            } else {
                // The edit changed the selected text, so what is there now is the user's: keep it.
                position.start = position.end = Math.min(start, from)
            }
        }
    }

    /** `cursor` is where typing left the text cursor, null when something else changed the text. */
    function textChanged(text: string, cursor: number | null) {
        if (pending.length && text !== known) move(findEdit(known, text, cursor))
        known = text
    }

    function add(text: string, start: number, end: number): PastePosition {
        textChanged(text, null)
        const position = { start, end, insideWord: isInsideWord(text, start, end) }
        pending.push(position)
        return position
    }

    function remove(position: PastePosition) {
        const index = pending.indexOf(position)
        if (index >= 0) pending.splice(index, 1)
    }

    /** Puts `snippet` at a position, which is done then. Returns the new text and the range of `text` it replaced. */
    function insert(text: string, position: PastePosition, snippet: string) {
        textChanged(text, null)
        const later = pending.slice(pending.indexOf(position) + 1).filter(({ start }) => start === position.start)
        remove(position)
        let { start, end } = position
        if (start === end && !position.insideWord && isInsideWord(text, start, end)) {
            // The word at the paste was continued meanwhile: don't split it.
            while (WORD_CHARACTER.test(text.charAt(end))) end += 1
            start = end
        }
        move({ from: start, to: end, length: snippet.length })
        for (const other of later) {
            // Pasted at the same place, but after this one.
            if (other.start === other.end) other.start = other.end = start + snippet.length
        }
        known = text.slice(0, start) + snippet + text.slice(end)
        return { text: known, start, end }
    }

    return { add, remove, textChanged, insert }
}
