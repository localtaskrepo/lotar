import { describe, expect, it } from 'vitest'
import { fieldLabel, fieldLabels } from '../utils/text'

describe('field labels (DEV-1401)', () => {
    it('reads a key as words', () => {
        expect(fieldLabel('source_repo')).toBe('Source repo')
        expect(fieldLabel('finding-seen')).toBe('Finding seen')
    })

    it('adds the raw key when two keys read the same', () => {
        const labels = fieldLabels(['source_repo', 'source repo', 'sprint'])
        expect(labels.get('source_repo')).toBe('Source repo (source_repo)')
        expect(labels.get('source repo')).toBe('Source repo (source repo)')
        expect(labels.get('sprint')).toBe('Sprint')
    })

    it('adds the raw key when a key reads like a reserved label', () => {
        const labels = fieldLabels(['type', 'Priority', 'owner'], ['Type', 'Priority'])
        expect(labels.get('type')).toBe('Type (type)')
        expect(labels.get('Priority')).toBe('Priority (Priority)')
        expect(labels.get('owner')).toBe('Owner')
    })

    it('keeps labels distinct when a suffixed label matches another key', () => {
        const keys = ['source_repo', 'source repo', 'source repo (source repo)', 'type', 'type (type)']
        const labels = fieldLabels(keys, ['Type'])
        const values = keys.map((key) => labels.get(key) ?? '')
        expect(new Set(values.map((label) => label.toLowerCase())).size).toBe(keys.length)
        expect(values.map((label) => label.toLowerCase())).not.toContain('type')
        expect(labels.get('source repo (source repo)')).toBe('Source repo (source repo) (source repo (source repo))')
    })

    it('shows the raw key when it has no words', () => {
        expect(fieldLabel('__')).toBe('__')
        expect(fieldLabels(['__', '-']).get('-')).toBe('-')
    })

    it('keeps labels distinct once whitespace collapses as in an option (DEV-1420)', () => {
        const keys = ['sample_key', 'sample- key', 'a  b', 'a b', '- -', '-  -']
        const labels = fieldLabels(keys)
        const values = keys.map((key) => labels.get(key) ?? '')
        expect(values.every((label) => !/\s{2}/.test(label))).toBe(true)
        expect(new Set(values.map((label) => label.toLowerCase())).size).toBe(keys.length)
        expect(labels.get('sample_key')).toBe('Sample key (sample_key)')
        expect(labels.get('sample- key')).toBe('Sample key (sample- key)')
        expect(labels.get('- -')).toBe('- - (- -)')
        expect(labels.get('-  -')).toBe('- - (- -) 2')
        expect(fieldLabels(['owner  name'], ['Owner name']).get('owner  name')).toBe('Owner name (owner name)')
    })
})
