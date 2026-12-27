import { reactive } from 'vue'
import { projectPrefixOfTaskId } from './text'

// Pure helpers for managed attachments and link references shown in the task
// panel. Repository-file references (`file`) are never managed blobs (DEV-61)
// and are not handled here.

/** Content hash embedded in a stored attachment name, if any. */
export function extractAttachmentHash(relPath: string): string | null {
    const cleaned = (relPath || '').trim()
    if (!cleaned) return null
    const parts = cleaned.split('/')
    const leaf = parts[parts.length - 1] || cleaned

    const lastDot = leaf.lastIndexOf('.')
    const base = lastDot > 0 ? leaf.slice(0, lastDot) : leaf
    const ext = lastDot > 0 ? leaf.slice(lastDot + 1) : ''

    if (ext.length === 32 && /^[0-9a-f]{32}$/i.test(ext)) {
        return ext
    }

    const m = base.match(/^(.*)[.-]([0-9a-f]{32})$/i)
    return m ? (m[2] ?? null) : null
}

/** Original file name of a stored attachment, without the content hash. */
export function attachmentDisplayName(relPath: string): string {
    const cleaned = (relPath || '').trim()
    if (!cleaned) return 'attachment'
    const parts = cleaned.split('/')
    const leaf = parts[parts.length - 1] || cleaned

    const dot = leaf.lastIndexOf('.')
    const stem = dot > 0 ? leaf.slice(0, dot) : leaf
    const ext = dot > 0 ? leaf.slice(dot) : ''

    const hashMatch = stem.match(/^(.*)[.-]([0-9a-f]{32})$/i)
    if (hashMatch) {
        const displayStem = (hashMatch[1] || '').trim()
        return `${displayStem || 'attachment'}${ext}`
    }

    return leaf
}

/** Download URL for a stored attachment, scoped to the task's project store. */
export function attachmentUrl(relPath: string, taskId: string | null | undefined): string {
    const stored = (typeof relPath === 'string' ? relPath : '').trim()
    if (!stored) return '/api/attachments/get?path='

    const project = projectPrefixOfTaskId((taskId || '').trim()) || ''

    const hash = extractAttachmentHash(stored)
    const display = attachmentDisplayName(stored)
    if (hash) {
        const qs = project ? `?${new URLSearchParams({ project }).toString()}` : ''
        return `/api/attachments/h/${encodeURIComponent(hash)}/${encodeURIComponent(display)}${qs}`
    }

    const params = new URLSearchParams({ path: stored })
    if (project) params.set('project', project)
    return `/api/attachments/get?${params.toString()}`
}

/** Workspace path of a stored attachment for hover titles. */
export function attachmentHoverTitle(relPath: string, attachmentsDir: string | null | undefined): string {
    const cleaned = (relPath || '').trim()
    if (!cleaned) return ''

    const configured = (attachmentsDir || '').trim()
    if (configured.startsWith('/')) {
        return `${configured.replace(/\/+$/, '')}/${cleaned.replace(/^\/+/, '')}`
    }

    const dir = (configured || '@attachments').replace(/^\/+/, '').replace(/\/+$/, '')
    const leaf = cleaned.replace(/^\/+/, '')
    return `.tasks/${dir}/${leaf}`
}

export function isImageAttachment(relPath: string): boolean {
    const name = attachmentDisplayName(relPath).toLowerCase()
    return (
        name.endsWith('.png') ||
        name.endsWith('.jpg') ||
        name.endsWith('.jpeg') ||
        name.endsWith('.gif') ||
        name.endsWith('.webp') ||
        name.endsWith('.svg')
    )
}

/**
 * The address to open for a stored link, or undefined when its scheme runs
 * script or opens embedded content: ticket files can hold any text. Like the
 * browser's URL parser, the check skips control characters and spaces in front
 * and tabs and line breaks anywhere (`has_refused_scheme` in the server's
 * reference service does the same for new links).
 */
export function linkHref(link: string): string | undefined {
    const cleaned = (link || '').trim()
    // eslint-disable-next-line no-control-regex -- control characters are what the check is about
    const address = cleaned.replace(/^[\u0000-\u0020]+|[\t\n\r]/g, '')
    return /^(?:javascript|data|vbscript):/i.test(address) ? undefined : cleaned
}

export function linkDisplayName(rawUrl: string): string {
    const cleaned = (rawUrl || '').trim()
    if (!cleaned) return 'link'
    if (!linkHref(cleaned)) return cleaned
    try {
        const url = new URL(cleaned)
        const suffix = `${url.pathname || ''}${url.search || ''}${url.hash || ''}`
        return `${url.hostname}${suffix || ''}`
    } catch {
        return cleaned
    }
}

/** Accept only absolute http(s) URLs, trimming wrappers and trailing punctuation. */
export function normalizeUrlCandidate(candidate: string): string | null {
    let value = (candidate || '').trim()
    if (!value) return null

    if ((value.startsWith('<') && value.endsWith('>')) || (value.startsWith('(') && value.endsWith(')'))) {
        value = value.slice(1, -1).trim()
    }

    // Strip common trailing punctuation after paste.
    value = value.replace(/[),.;!?]+$/, '')

    if (!/^https?:\/\//i.test(value)) return null
    try {
        new URL(value)
    } catch {
        return null
    }
    return value
}

/** Unique normalized http(s) URLs mentioned in free text, in order. */
export function extractUrlsFromText(text: string): string[] {
    const raw = (text || '').trim()
    if (!raw) return []

    const matches = raw.match(/https?:\/\/[^\s<>"]+/gi) ?? []
    const out: string[] = []
    const seen = new Set<string>()
    for (const match of matches) {
        const normalized = normalizeUrlCandidate(match)
        if (!normalized) continue
        const key = normalized.trim()
        if (seen.has(key)) continue
        seen.add(key)
        out.push(key)
    }
    return out
}

export function extractDroppedUrls(event: DragEvent): string[] {
    const dt = event.dataTransfer
    if (!dt) return []

    const candidates: string[] = []
    const uriList = dt.getData('text/uri-list')
    if (uriList) {
        for (const line of uriList.split(/\r?\n/)) {
            const trimmed = line.trim()
            if (!trimmed || trimmed.startsWith('#')) continue
            candidates.push(trimmed)
        }
    }

    // Firefox can expose URL drags as a single string with a newline-separated title.
    const moz = dt.getData('text/x-moz-url')
    if (moz) {
        const parts = moz
            .split(/\r?\n/)
            .map((p) => p.trim())
            .filter(Boolean)
        if (parts[0]) candidates.push(parts[0])
    }

    return candidates
        .map((c) => normalizeUrlCandidate(c))
        .filter((c): c is string => typeof c === 'string' && c.length > 0)
}

export function isFileDrag(event: DragEvent): boolean {
    const dt = event.dataTransfer
    if (!dt) return false

    const items = Array.from(dt.items)
    if (items.some((item) => item.kind === 'file')) return true

    const types = Array.from(dt.types)
    return types.includes('Files') || types.includes('public.file-url') || types.includes('application/x-moz-file')
}

export function isLinkDrag(event: DragEvent): boolean {
    const dt = event.dataTransfer
    if (!dt) return false
    const types = Array.from(dt.types)
    return (
        types.includes('text/uri-list') ||
        types.includes('text/x-moz-url') ||
        // Safari sometimes exposes URL drags as plain text; we only treat as link on drop.
        types.includes('public.url')
    )
}

export function fileToBase64(file: File): Promise<string> {
    return new Promise((resolve, reject) => {
        const reader = new FileReader()
        reader.onerror = () => reject(new Error('Failed to read file'))
        reader.onload = () => {
            const result = typeof reader.result === 'string' ? reader.result : ''
            const marker = 'base64,'
            const idx = result.indexOf(marker)
            if (idx >= 0) {
                resolve(result.slice(idx + marker.length))
                return
            }
            reject(new Error('Failed to encode file'))
        }
        reader.readAsDataURL(file)
    })
}

export type AttachmentKind = 'image' | 'pdf' | 'video' | 'audio' | 'sheet' | 'archive' | 'text' | 'doc' | 'file'

const KIND_EXTENSIONS: Record<Exclude<AttachmentKind, 'file'>, string[]> = {
    image: ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'avif', 'bmp', 'ico', 'heic', 'heif', 'tif', 'tiff'],
    pdf: ['pdf'],
    video: ['mp4', 'mov', 'webm', 'mkv', 'avi', 'm4v'],
    audio: ['mp3', 'wav', 'ogg', 'm4a', 'flac', 'aac'],
    sheet: ['csv', 'tsv', 'xls', 'xlsx', 'ods', 'numbers'],
    archive: ['zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', '7z', 'rar'],
    text: ['txt', 'md', 'log', 'json', 'yaml', 'yml', 'xml', 'html', 'csv'],
    doc: ['doc', 'docx', 'odt', 'rtf', 'pages', 'ppt', 'pptx', 'key', 'odp'],
}

/** File extension of a stored attachment's display name, lower case ("png"). */
export function attachmentExtension(relPath: string): string {
    const name = attachmentDisplayName(relPath)
    const dot = name.lastIndexOf('.')
    return dot > 0 ? name.slice(dot + 1).toLowerCase() : ''
}

/** What kind of file an attachment is, from its extension. */
export function attachmentKind(relPath: string): AttachmentKind {
    const ext = attachmentExtension(relPath)
    for (const [kind, extensions] of Object.entries(KIND_EXTENSIONS) as [AttachmentKind, string[]][]) {
        if (extensions.includes(ext)) return kind
    }
    return 'file'
}

export interface TaskAttachmentView {
    /** Stored path, as kept in the task's references. */
    path: string
    name: string
    kind: AttachmentKind
    /** Upper-case extension for file tiles ("PDF"), or "FILE". */
    label: string
    url: string
}

/** A task's managed attachments, in reference order, ready for display. */
export function taskAttachments(task: {
    id?: string | null
    references?: Array<{ attachment?: string | null }> | null
}): TaskAttachmentView[] {
    const out: TaskAttachmentView[] = []
    const seen = new Set<string>()
    for (const reference of task.references ?? []) {
        const path = (reference.attachment ?? '').trim()
        if (!path || seen.has(path)) continue
        seen.add(path)
        const ext = attachmentExtension(path)
        out.push({
            path,
            name: attachmentDisplayName(path),
            kind: attachmentKind(path),
            label: (ext || 'file').toUpperCase().slice(0, 4),
            url: attachmentUrl(path, task.id),
        })
    }
    return out
}

/**
 * How an image preview fills its box:
 * - `natural`: it already fits, so it is shown at its own size (no blurry upscaling).
 * - `contain`: shown whole on a backdrop — vector art, transparent logos, and
 *   images that cropping would cut by almost half (banners, square logos).
 * - `top`: tall images (screenshots, documents) crop from the top, where the
 *   content starts.
 * - `cover`: everything else fills the box.
 */
export type ImageFit = 'cover' | 'top' | 'contain' | 'natural'

interface Size {
    width: number
    height: number
}

const MAX_CROP = 0.45

export function imageFit(
    natural: Size,
    box: Size,
    options: { transparent?: boolean; vector?: boolean } = {},
): ImageFit {
    if (options.vector) return 'contain'
    if (natural.width <= 0 || natural.height <= 0 || box.width <= 0 || box.height <= 0) return 'cover'
    if (natural.width <= box.width && natural.height <= box.height) return 'natural'
    if (options.transparent) return 'contain'
    if (natural.height > natural.width * 1.2) return 'top'
    const imageRatio = natural.width / natural.height
    const boxRatio = box.width / box.height
    const cropped = imageRatio > boxRatio ? 1 - boxRatio / imageRatio : 1 - imageRatio / boxRatio
    return cropped > MAX_CROP ? 'contain' : 'cover'
}

// Image previews that failed to load this session. Attachment URLs are
// content-addressed, so a broken one stays broken; views skip it and fall back
// to the next image instead of showing an empty frame.
const brokenPreviews = reactive(new Set<string>())

export function markAttachmentPreviewBroken(url: string): void {
    brokenPreviews.add(url)
}

export function isAttachmentPreviewBroken(url: string): boolean {
    return brokenPreviews.has(url)
}

/** The first image attachment that can be previewed, for covers and hover cards. */
export function firstPreviewImage(task: Parameters<typeof taskAttachments>[0]): TaskAttachmentView | null {
    return taskAttachments(task).find((view) => view.kind === 'image' && !brokenPreviews.has(view.url)) ?? null
}

/** Preview widths the server renders (see `?w=` on attachment URLs). */
const LARGEST_THUMBNAIL_WIDTH = 1600
const THUMBNAIL_WIDTHS = [96, 240, 480, 960, LARGEST_THUMBNAIL_WIDTH]

/**
 * URL of a server-made preview at least `cssWidth` CSS pixels wide on this
 * screen. Small previews of large photos are much lighter than the original;
 * the server returns the original when it is already small.
 */
export function attachmentPreviewUrl(url: string, cssWidth: number): string {
    const ratio =
        typeof window !== 'undefined' && window.devicePixelRatio > 1 ? Math.min(window.devicePixelRatio, 2) : 1
    const wanted = Math.ceil(cssWidth * ratio)
    const width = THUMBNAIL_WIDTHS.find((candidate) => candidate >= wanted) ?? LARGEST_THUMBNAIL_WIDTH
    if (!url.includes('/api/attachments/h/')) return url
    return `${url}${url.includes('?') ? '&' : '?'}w=${width}`
}

/** TIFF only displays through a server-converted preview. */
export function needsConvertedPreview(view: Pick<TaskAttachmentView, 'path'>): boolean {
    const ext = attachmentExtension(view.path)
    return ext === 'tif' || ext === 'tiff'
}

/**
 * Apply a new order for some of the attachments (e.g. only the images) to
 * the full list: the subset's slots keep their places, filled in the new
 * order; everything else stays put.
 */
export function reorderSubset(all: string[], subsetInNewOrder: string[]): string[] {
    const members = new Set(subsetInNewOrder)
    const order = subsetInNewOrder.values()
    return all.map((path) => {
        if (!members.has(path)) return path
        const next = order.next()
        if (next.done) throw new Error(`The reordered attachments have fewer entries than the list (at ${path})`)
        return next.value
    })
}

/** Move one entry of `list` to `index` (clamped). */
export function moveTo<T>(list: T[], item: T, index: number): T[] {
    const without = list.filter((entry) => entry !== item)
    const clamped = Math.max(0, Math.min(index, without.length))
    return [...without.slice(0, clamped), item, ...without.slice(clamped)]
}

/** "840 KB", "1.2 MB". */
export function formatFileSize(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`
    const units = ['KB', 'MB', 'GB']
    let value = bytes / 1024
    let unit = 0
    while (value >= 1024 && unit < units.length - 1) {
        value /= 1024
        unit += 1
    }
    return `${value >= 10 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`
}
