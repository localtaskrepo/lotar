import type { ProjectDTO } from '../api/types'

const MAX_PREFIX_BYTES = 64
const MAX_NAME_LENGTH = 100

function stripLeadingDots(value: string): string {
    return value.replace(/^\.+/, '')
}

export function generateProjectPrefix(name: string): string {
    const cleaned = stripLeadingDots(name).trim()
    if (!cleaned) {
        return ''
    }
    if (cleaned.length <= 4) {
        return cleaned.toUpperCase()
    }
    const normalized = cleaned.toUpperCase()
    if (/[-_.\s]/.test(normalized)) {
        return normalized
            .split(/[-_.\s]+/)
            .filter((segment) => segment.length > 0)
            .map((segment) => segment.charAt(0))
            .join('')
            .slice(0, 4)
    }
    return normalized.slice(0, 4)
}

export function normalizePrefixInput(prefix: string): string {
    return prefix.toUpperCase().replace(/[^\p{Alphabetic}\p{N}_-]/gu, '')
}

/** The server's rule (`is_valid_project_prefix`): letters and digits of any script, length in UTF-8 bytes. */
export function prefixFormatError(prefix: string): string | null {
    const valid =
        /^[\p{Alphabetic}\p{N}][\p{Alphabetic}\p{N}_-]*$/u.test(prefix) &&
        new TextEncoder().encode(prefix).length <= MAX_PREFIX_BYTES
    return valid
        ? null
        : `Use letters, digits, hyphens and underscores, starting with a letter or digit, up to ${MAX_PREFIX_BYTES} bytes.`
}

function prefixConflicts(prefix: string, projects: ProjectDTO[]): boolean {
    const upper = prefix.toUpperCase()
    if (!upper) return true
    return projects.some((project) => {
        const nameUpper = project.name.toUpperCase()
        const prefixUpper = project.prefix.toUpperCase()
        return prefixUpper === upper || nameUpper === upper
    })
}

export function suggestUniquePrefix(name: string, projects: ProjectDTO[]): string {
    const base = normalizePrefixInput(generateProjectPrefix(name)).replace(/^[-_]+/, '')
    if (!base) {
        return ''
    }
    if (!prefixConflicts(base, projects)) {
        return base
    }
    let attempt = 1
    while (attempt < 1000) {
        attempt += 1
        const candidate = `${base}${attempt}`
        if (!prefixConflicts(candidate, projects)) {
            return candidate
        }
    }
    return base
}

export function validateProjectName(name: string, projects: ProjectDTO[]): string | null {
    const trimmed = name.trim()
    if (!trimmed) {
        return 'Project name is required.'
    }
    if (trimmed.length > MAX_NAME_LENGTH) {
        return `Project name cannot exceed ${MAX_NAME_LENGTH} characters.`
    }
    const upper = trimmed.toUpperCase()
    if (projects.some((project) => project.name.trim().toUpperCase() === upper)) {
        return 'A project with this name already exists.'
    }
    if (projects.some((project) => project.prefix.trim().toUpperCase() === upper)) {
        return 'Project name cannot match an existing project prefix.'
    }
    return null
}

export function validateProjectPrefix(prefix: string): string | null {
    const normalized = prefix.trim()
    if (!normalized) {
        return 'Project prefix is required.'
    }
    return prefixFormatError(normalized)
}

export function detectPrefixConflict(prefix: string, projects: ProjectDTO[]): string | null {
    const upper = prefix.trim().toUpperCase()
    if (!upper) {
        return 'Project prefix is required.'
    }
    for (const project of projects) {
        if (project.prefix.trim().toUpperCase() === upper) {
            return `Prefix ${upper} is already used by ${project.name || project.prefix}.`
        }
        if (project.name.trim().toUpperCase() === upper) {
            return `Prefix ${upper} conflicts with the existing project name ${project.name}.`
        }
    }
    return null
}
