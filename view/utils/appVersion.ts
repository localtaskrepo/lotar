/**
 * The version line the app shell shows. A prerelease's version names the
 * release it leads up to, so the line says this build is a prerelease (DEV-1469).
 */
export function appVersionLabel(version: string): string {
    return version.includes('-') ? `LoTaR v${version} · prerelease` : `LoTaR v${version}`
}
