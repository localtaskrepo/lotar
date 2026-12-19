import { describe, expect, it } from 'vitest'
import { appVersionLabel } from '../utils/appVersion'

// DEV-1469: a next build's version names the coming release, so the label says it isn't one.
describe('appVersionLabel', () => {
    it('marks a prerelease build', () => {
        expect(appVersionLabel('0.17.0-next.3')).toBe('LoTaR v0.17.0-next.3 ·\u00a0prerelease')
    })

    it('shows a release as it is', () => {
        expect(appVersionLabel('0.17.0')).toBe('LoTaR v0.17.0')
    })
})
