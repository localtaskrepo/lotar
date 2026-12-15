import assert from 'node:assert/strict';
import test from 'node:test';
import { movesChannel } from '../../.github/scripts/next-channel.mjs';

test('a stable tag always moves its channel', () => {
    assert.equal(movesChannel('v0.16.19', '0.16.18'), true);
    assert.equal(movesChannel('v0.16.19', ''), true);
});

test('a next build moves the pointer past an older next build', () => {
    // next.9 sorts after next.10 as text; the numbers decide.
    assert.equal(movesChannel('v0.17.0-next.10', '0.17.0-next.9'), true);
    assert.equal(movesChannel('v0.18.0-next.1', '0.17.0-next.12'), true);
});

test('an older next run that finishes last moves nothing', () => {
    assert.equal(movesChannel('v0.17.0-next.9', '0.17.0-next.10'), false);
    assert.equal(movesChannel('v0.17.0-next.12', '0.18.0-next.1'), false);
});

test('overlapping runs: next.1 finishing after next.2 published leaves next.2', () => {
    // next.1 and next.2 both start before either publishes. The pointer jobs
    // run one at a time (concurrency group), so each reads what the other wrote.
    let pointer = '0.17.0-next.0';
    for (const tag of ['v0.17.0-next.2', 'v0.17.0-next.1']) {
        if (movesChannel(tag, pointer)) pointer = tag.slice(1);
    }
    assert.equal(pointer, '0.17.0-next.2');
});

test('a newer tag whose run failed does not hold back an older build', () => {
    // next.2 is tagged but never published: the pointer still names next.0.
    assert.equal(movesChannel('v0.17.0-next.1', '0.17.0-next.0'), true);
});

test('a rerun of the published build moves the pointer to itself', () => {
    assert.equal(movesChannel('v0.17.0-next.4', '0.17.0-next.4'), true);
});

test('a hand-made prerelease, or a pointer on one, moves the channel as before', () => {
    assert.equal(movesChannel('v1.0.0-rc.1', '0.17.0-next.12'), true);
    assert.equal(movesChannel('v0.17.0-next.13', '1.0.0-rc.1'), true);
});
