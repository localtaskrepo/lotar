/**
 * The version line the app shell shows. A prerelease's version names the
 * release it leads up to, so the line says this build is a prerelease (DEV-1469).
 * The no-break space keeps `· prerelease` together: the 208 px sidebar wraps
 * before the dot, not after it.
 */
export function appVersionLabel(version: string): string {
    return version.includes('-') ? `LoTaR v${version} ·\u00a0prerelease` : `LoTaR v${version}`
}
