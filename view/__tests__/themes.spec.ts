import { readdirSync, readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import {
    checkThemes,
    colorStops,
    DANGER_TINT_PERCENT,
    DERIVED_DEFAULTS,
    parseThemes,
    REQUIRED_TOKENS,
    resolveColor,
} from '../../scripts/check-theme-contrast.mjs'
import { LEGACY_THEME_ALIASES, THEMES, type ThemeInfo } from '../utils/themes'

const __dirname = dirname(fileURLToPath(import.meta.url))
const themesCss = readFileSync(resolve(__dirname, '../themes.css'), 'utf8')
const stylesCss = readFileSync(resolve(__dirname, '../styles.css'), 'utf8')
const brandingRs = readFileSync(resolve(__dirname, '../../crates/lotar-core/src/config/branding.rs'), 'utf8')

const skins = THEMES as readonly ThemeInfo[]

/** The body of a `pub const NAME: … = &[ … ];` list in branding.rs. */
function rustList(name: string): string {
    const list = brandingRs.match(new RegExp(`pub const ${name}: [^=]+= &\\[([\\s\\S]*?)\\n\\];`))
    expect(list, `${name} in branding.rs`).not.toBeNull()
    return list?.[1] ?? ''
}

/** `UI_THEMES` (server-side validation of `ui.theme`): skin → palette ids. */
function rustThemes(): [string, string[]][] {
    return [...rustList('UI_THEMES').matchAll(/\(\s*"([^"]+)",\s*&\[([^\]]*)\],?\s*\)/g)].map((m) => [
        m[1] ?? '',
        [...(m[2] ?? '').matchAll(/"([^"]+)"/g)].map((p) => p[1] ?? ''),
    ])
}

/** `UI_THEME_ALIASES`: legacy id → `skin[:palette]`. */
function rustAliases(): Record<string, string> {
    return Object.fromEntries(
        [...rustList('UI_THEME_ALIASES').matchAll(/\(\s*"([^"]+)",\s*"([^"]+)"\s*\)/g)].map((m) => [m[1], m[2]]),
    )
}

function declarationsOf(css: string, selector: string): Map<string, string> {
    const start = css.indexOf(`${selector} {`)
    expect(start, `styles.css block ${selector}`).toBeGreaterThanOrEqual(0)
    const body = css.slice(css.indexOf('{', start) + 1, css.indexOf('}', start))
    const tokens = new Map<string, string>()
    for (const declaration of body.replace(/\/\*[\s\S]*?\*\//g, '').split(';')) {
        const colon = declaration.indexOf(':')
        if (colon === -1) continue
        tokens.set(declaration.slice(0, colon).trim(), declaration.slice(colon + 1).trim())
    }
    return tokens
}

describe('colour themes (themes.css)', () => {
    const { themes, errors: parseErrors } = parseThemes(themesCss)

    it('parses without unexpected selectors or duplicate blocks', () => {
        expect(parseErrors).toEqual([])
    })

    it('defines a light and a dark block for every skin in THEMES, and nothing else', () => {
        const ids = skins.map((theme) => theme.id)
        expect(Object.keys(themes).sort()).toEqual([...ids].sort())
        for (const id of ids) {
            expect(themes[id]?.light, `${id} light`).toBeInstanceOf(Map)
            expect(themes[id]?.dark, `${id} dark`).toBeInstanceOf(Map)
        }
    })

    it('defines blocks for every non-default palette in THEMES, and nothing else', () => {
        for (const skin of skins) {
            const palettes = skin.palettes ?? []
            expect(palettes.length, `${skin.id}: a single palette should be none`).not.toBe(1)
            // The default (first) palette lives in the skin's own blocks.
            const expected = palettes.slice(1).map((palette) => palette.id)
            expect(Object.keys(themes[skin.id]?.palettes ?? {}).sort(), skin.id).toEqual([...expected].sort())
            for (const id of expected) {
                expect(themes[skin.id]?.palettes[id]?.light, `${skin.id}:${id} light`).toBeInstanceOf(Map)
                expect(themes[skin.id]?.palettes[id]?.dark, `${skin.id}:${id} dark`).toBeInstanceOf(Map)
            }
        }
    })

    it('matches UI_THEMES and UI_THEME_ALIASES in branding.rs, in the same order', () => {
        expect(rustThemes()).toEqual(
            skins.map((theme) => [theme.id, (theme.palettes ?? []).map((palette) => palette.id)]),
        )
        expect(rustAliases()).toEqual(LEGACY_THEME_ALIASES)
    })

    it('gives every palette a distinct, valid swatch', () => {
        for (const skin of skins) {
            const swatches = (skin.palettes ?? []).map((palette) => palette.swatch)
            expect(new Set(swatches).size, skin.id).toBe(swatches.length)
            for (const swatch of swatches) expect(swatch).toMatch(/^#[0-9a-f]{6}$/)
        }
    })

    it('lists the classic themes first, then the playful ones', () => {
        const groups = THEMES.map((theme) => theme.group)
        expect(groups.filter((group) => !['classic', 'playful'].includes(group))).toEqual([])
        expect(groups.lastIndexOf('classic')).toBeLessThan(groups.indexOf('playful'))
    })

    it('passes the completeness and contrast checks for every skin × palette × mode', () => {
        const { errors, rows } = checkThemes(themes)
        expect(errors).toEqual([])
        const combinations = skins.reduce((sum, skin) => sum + Math.max(1, skin.palettes?.length ?? 0), 0)
        expect(rows).toHaveLength(combinations * 2)
    })

    it('keeps the classic default palette identical to the styles.css fallback palette', () => {
        const light = declarationsOf(stylesCss, ':where(:root)')
        const dark = declarationsOf(stylesCss, ':where(:root[data-mode="dark"])')
        const darkMedia = declarationsOf(stylesCss, ':where(:root:not([data-mode]))')
        expect(Object.fromEntries(themes.classic?.light ?? [])).toEqual(Object.fromEntries(light))
        expect(Object.fromEntries(themes.classic?.dark ?? [])).toEqual(Object.fromEntries(dark))
        expect(Object.fromEntries(darkMedia)).toEqual(Object.fromEntries(dark))
    })

    it('checks red text with the derivation in styles.css, and reports a theme where it is too pale', () => {
        const derived = declarationsOf(stylesCss, ':root,\n[data-theme-name]')
        for (const [token, value] of Object.entries(DERIVED_DEFAULTS)) expect(derived.get(token)).toBe(value)

        const css = `
            [data-theme-name="pale"] { --color-bg: #ffffff; --color-surface: #eeeeee; --color-fg: #555555; --color-danger: #ff8888; }
            [data-theme-name="pale"][data-mode="dark"] { --color-bg: #000000; --color-surface: #111111; --color-fg: #ffffff; --color-danger: #ff8888; }
        `
        const { errors } = checkThemes(parseThemes(css).themes)
        const failed = errors.filter((e: string) => e.includes('danger-strong')).map((e: string) => e.split(':')[0])
        expect(failed).toEqual([
            'pale light danger-strong/bg',
            'pale light danger-strong/surface',
            'pale light danger-strong/chip on bg',
            'pale light danger-strong/chip on surface',
        ])
    })

    it('reports a theme where red text is readable on the surface but not on a red chip', () => {
        const css = `
            [data-theme-name="chip"] { --color-bg: #f8f3e8; --color-surface: #f0e8d6; --color-surface-contrast: #fffcf4; --color-fg: #5e1a26; --color-danger: #c2410c; }
            [data-theme-name="chip"][data-mode="dark"] { --color-bg: #000000; --color-surface: #111111; --color-surface-contrast: #000000; --color-fg: #ffffff; --color-danger: #ff8888; }
        `
        const { errors } = checkThemes(parseThemes(css).themes)
        const failed = errors.filter((e: string) => e.includes('danger-strong'))
        expect(failed).toEqual(['chip light danger-strong/chip on surface: 4.31 < 4.5'])
    })

    it('keeps every red tint behind red text within the tint the contrast check uses', () => {
        const view = resolve(__dirname, '..')
        const tints: { rule: string; percent: number }[] = []
        for (const file of readdirSync(view, { recursive: true, encoding: 'utf8' })) {
            if (!/\.(vue|css)$/.test(file)) continue
            for (const [rule, body] of readFileSync(resolve(view, file), 'utf8').matchAll(/\{([^{}]*)\}/g)) {
                if (!/(?<![-\w])color:\s*var\(--color-danger-strong\b/.test(body ?? '')) continue
                const tint = body?.match(/background(?:-color)?:\s*color-mix\(in \w+, var\(--color-danger\) (\d+)%/)
                if (tint) tints.push({ rule: `${file} ${rule}`, percent: Number(tint[1]) })
            }
        }
        expect(tints.length).toBeGreaterThan(0)
        expect(tints.filter(({ percent }) => percent > DANGER_TINT_PERCENT)).toEqual([])
        expect(Math.max(...tints.map(({ percent }) => percent))).toBe(DANGER_TINT_PERCENT)
    })

    it('reports missing tokens, mismatched sets and contrast failures', () => {
        const css = `
            [data-theme-name="broken"] { color-scheme: light; --color-bg: #ffffff; --color-fg: #eeeeee; --color-extra: #000; --radius-md: 0; }
            [data-theme-name="broken"][data-mode="dark"] { color-scheme: dark; --color-bg: #000000; --color-fg: #ffffff; --text-glow: none; }
            [data-theme-name="lonely"] { color-scheme: light; }
            .stray { color: red; }
        `
        const parsed = parseThemes(css)
        expect(parsed.errors).toEqual(['unexpected selector: .stray'])
        const { errors } = checkThemes(parsed.themes)
        // Colour tokens must be in both blocks; character tokens may live in
        // the light (base) block only, and the dark block may only override.
        expect(errors).toContain('broken: only in light block: --color-extra')
        expect(errors).toContain('broken: only in dark block: --text-glow')
        expect(errors.some((e: string) => e.includes('--radius-md'))).toBe(false)
        expect(errors).toContain('lonely: missing dark block')
        expect(errors.some((e: string) => e.startsWith('broken light: missing') && e.includes('--color-accent'))).toBe(
            true,
        )
        expect(errors.some((e: string) => e.startsWith('broken light fg/bg:'))).toBe(true)
        expect(REQUIRED_TOKENS).toContain('--color-chart-8')
        expect(REQUIRED_TOKENS).toContain('--shadow-lg')
    })

    it('checks fg against every colour stop of patterned backgrounds, in both modes', () => {
        const base = REQUIRED_TOKENS.filter((t) => t !== 'color-scheme')
            .map((t) => `${t}: #808080;`)
            .join(' ')
        const css = `
            [data-theme-name="striped"] { ${base} color-scheme: light; --color-bg: #ffffff; --color-fg: #000000;
                --page-background: repeating-linear-gradient(90deg, #222222 0 1px, transparent 1px 8px), var(--color-bg); }
            [data-theme-name="striped"][data-mode="dark"] { ${base} color-scheme: dark; --color-bg: #000000; --color-fg: #ffffff; }
        `
        const { errors, notes } = checkThemes(parseThemes(css).themes)
        // The dark block inherits the light pattern and is checked with its own
        // palette: the dark stripe fails under black text, passes under white.
        expect(errors.some((e: string) => e.startsWith('striped light fg on --page-background'))).toBe(true)
        expect(errors.some((e: string) => e.startsWith('striped dark fg on --page-background'))).toBe(false)
        expect(notes.some((n: string) => n.includes('--page-background'))).toBe(false)
    })

    it('checks header text tokens against every header stop, defaulting to the page colours', () => {
        const base = REQUIRED_TOKENS.filter((t) => t !== 'color-scheme')
            .map((t) => `${t}: #000000;`)
            .join(' ')
        const css = `
            [data-theme-name="navy"] { ${base} color-scheme: light; --color-bg: #ffffff; --color-accent: #0000aa;
                --topbar-background: linear-gradient(90deg, #000080, #1660b0); --topbar-fg: #ffffff; }
            [data-theme-name="navy"][data-mode="dark"] { ${base} color-scheme: dark; --color-bg: #ffffff; --color-accent: #0000aa; }
        `
        const { rows, errors } = checkThemes(parseThemes(css).themes)
        // Light text passes on navy; muted and accent default to the (dark)
        // page colours and fail there, the accent also under its own tint.
        expect(errors.some((e: string) => e.startsWith('navy light topbar-fg'))).toBe(false)
        expect(errors.some((e: string) => e.startsWith('navy light topbar-muted'))).toBe(true)
        expect(errors.some((e: string) => e.startsWith('navy light topbar-accent'))).toBe(true)
        expect(rows.find((row) => row.mode === 'light')?.results['topbar-fg']?.ratio).toBeGreaterThan(4.5)
    })

    it('checks palette blocks: order, dark counterparts and effective tokens', () => {
        const base = REQUIRED_TOKENS.filter((t) => t !== 'color-scheme')
            .map((t) => `${t}: #808080;`)
            .join(' ')
        const light = `${base} color-scheme: light; --color-bg: #ffffff; --color-fg: #000000;`
        const dark = `${base} color-scheme: dark; --color-bg: #000000; --color-fg: #ffffff; --text-glow: none;`
        const css = `
            [data-theme-name="early"][data-theme-palette="p"] { --color-accent: #000000; }
            [data-theme-name="early"][data-theme-palette="p"][data-mode="dark"] { --color-accent: #000000; }
            [data-theme-name="early"] { ${light} --text-glow: none; }
            [data-theme-name="early"][data-mode="dark"] { ${dark} }
            [data-theme-name="skin"] { ${light} --text-glow: none; --radius-md: 0; }
            [data-theme-name="skin"][data-mode="dark"] { ${dark} }
            [data-theme-name="skin"][data-theme-palette="leaky"] { --color-fg: #111111; --text-glow: 0 0 1px red; --radius-md: 2px; }
            [data-theme-name="skin"][data-theme-palette="leaky"][data-mode="dark"] { --color-accent: #ffffff; }
            [data-theme-name="skin"][data-theme-palette="dim"] { --color-fg: #111111; }
            [data-theme-name="skin"][data-theme-palette="dim"][data-mode="dark"] { --color-fg: #222222; }
            [data-theme-name="skin"][data-theme-palette="half"] { --color-fg: #111111; }
        `
        const parsed = parseThemes(css)
        expect(parsed.errors).toEqual([])
        const { errors, rows } = checkThemes(parsed.themes)
        expect(errors).toContain('early:p: palette blocks must come after the early dark block')
        // Mode tokens and tokens the skin's dark block sets need a dark
        // counterpart; pure character tokens (radius) may be shared.
        expect(errors).toContain(
            'skin:leaky: only in light block (would also apply in dark mode): --color-fg, --text-glow',
        )
        expect(errors).toContain('skin:half: missing dark block')
        // Palette dark is checked on skin light + skin dark + palette light + palette dark.
        expect(errors.some((e: string) => e.startsWith('skin:dim dark fg/bg:'))).toBe(true)
        expect(errors.some((e: string) => e.startsWith('skin:dim light fg/bg:'))).toBe(false)
        expect(rows.map((row) => `${row.theme} ${row.mode}`)).toContain('skin:dim dark')
    })

    it('parses colour stops, var() references and color-mix()', () => {
        const tokens = new Map([
            ['--color-bg', '#ffffff'],
            ['--color-accent', '#ff0000'],
        ])
        expect(
            colorStops(
                'radial-gradient(circle, color-mix(in oklab, var(--color-accent) 10%, transparent) 0 3px, transparent 4px) 0 0 / 8px 8px, #123456, var(--color-bg)',
                tokens,
            ),
        ).toEqual([
            'color-mix(in oklab, var(--color-accent) 10%, transparent)',
            'transparent',
            '#123456',
            'var(--color-bg)',
        ])
        const mixed = resolveColor('color-mix(in oklab, var(--color-accent) 10%, transparent)', tokens)
        expect(mixed?.slice(0, 3).map(Math.round)).toEqual([255, 0, 0])
        expect(mixed?.[3]).toBeCloseTo(0.1)
        expect(resolveColor('color-mix(in srgb, #000000, #ffffff)', tokens)?.slice(0, 3)).toEqual([127.5, 127.5, 127.5])
        expect(resolveColor('hsl(0 0% 0%)', tokens)).toBeNull()
    })
})
