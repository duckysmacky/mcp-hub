import { expect, test } from 'vitest';
import type { InstanceStatus } from '#lib/api/types.ts';
import { missingRequiredValues, statusLabel } from './status';

const base: InstanceStatus = {
	enabled: true,
	needs_attention: null,
	type: 'local',
	mode: 'stdio',
	runtime: 'bun',
	package: 'demo@1.0.0',
	remote_url: null,
	auth: null,
	live_processes: 0,
	last_exit: null,
	output_tail: ''
};

const wordFor = (change: Partial<InstanceStatus>, missing: string[] = []) =>
	statusLabel({ ...base, ...change }, missing).word;

test('an instance waiting for its first connection is idle', () => {
	expect(wordFor({})).toBe('IDLE');
});

test('a remote server has no process, so it is ready as soon as it is on', () => {
	expect(wordFor({ type: 'remote' })).toBe('READY');
	expect(wordFor({ type: 'remote', enabled: false })).toBe('STOPPED');
	expect(wordFor({ type: 'remote', needs_attention: 'reconnect_required' })).toBe(
		'NEEDS ATTENTION'
	);
});

test('live processes mean running, even after an earlier crash', () => {
	expect(wordFor({ live_processes: 2, last_exit: 'exit status: 1' })).toBe('RUNNING');
});

test('only real failures read as errors', () => {
	expect(wordFor({ last_exit: 'exit status: 1' })).toBe('ERROR');
	expect(wordFor({ last_exit: 'signal: 9 (SIGKILL)' })).toBe('ERROR');
	expect(wordFor({ last_exit: 'stopped by the hub' })).toBe('IDLE');
	expect(wordFor({ last_exit: 'exit status: 0' })).toBe('IDLE');
});

test('stopping is a choice, not an error', () => {
	expect(wordFor({ enabled: false, last_exit: 'exit status: 1' })).toBe('STOPPED');
});

test('needing attention wins over everything', () => {
	expect(wordFor({ enabled: false, needs_attention: 'server_removed' })).toBe('NEEDS ATTENTION');
});

test('missing required values need attention, even while stopped', () => {
	expect(wordFor({ enabled: false }, ['TAIGA_TOKEN'])).toBe('NEEDS ATTENTION');
});

test('multi-profile instances only need attention when no profile is complete', () => {
	expect(missingRequiredValues([{ missing_required: ['TOKEN'] }])).toEqual(['TOKEN']);
	expect(
		missingRequiredValues([{ missing_required: ['TOKEN'] }, { missing_required: [] }])
	).toEqual([]);
	expect(
		missingRequiredValues([{ missing_required: ['TOKEN'] }, { missing_required: ['TOKEN'] }])
	).toEqual(['TOKEN']);
});
