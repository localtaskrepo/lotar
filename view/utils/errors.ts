/** The `message` of a thrown value, or '' when it has none (callers add their own fallback). */
export function errorMessage(error: unknown): string {
    if (error && typeof error === 'object' && 'message' in error && typeof error.message === 'string') {
        return error.message
    }
    return ''
}

/** An `Error`'s message, or any other thrown value as text. */
export function errorText(error: unknown): string {
    return error instanceof Error ? error.message : String(error)
}
