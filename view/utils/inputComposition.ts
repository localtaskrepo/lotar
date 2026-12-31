/**
 * Whether a keydown belongs to an input method (Japanese, Chinese, Korean) that is composing text: its Enter confirms
 * a word, its arrows and Escape act on the candidates. A handler reachable from a text field leaves such a key alone.
 * Safari ends the composition before the confirming keydown, so only the old key code tells
 * (https://bugs.webkit.org/show_bug.cgi?id=165004).
 */
export function isComposingKey(event: KeyboardEvent): boolean {
    // oxlint-disable-next-line typescript/no-deprecated -- Safari gives no other sign
    return event.isComposing || event.keyCode === 229
}
