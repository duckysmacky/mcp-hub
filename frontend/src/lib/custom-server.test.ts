import { describe, expect, it } from 'vitest';
import {
	definitionOf,
	draftOf,
	emptyDraft,
	emptyEnvSpec,
	emptyRemoteDraft,
	remoteDefinitionOf,
	removeEnvSpec,
	toggleConflict
} from './custom-server.ts';

describe('custom server drafts', () => {
	it('turns text fields into a definition', () => {
		const draft = emptyDraft();
		draft.package = ' demo@1.2.3 ';
		draft.args = '--flag\n\n  \nvalue with spaces';
		draft.env = [{ ...emptyEnvSpec(), name: ' TOKEN ' }];

		expect(definitionOf(draft)).toMatchObject({
			package: 'demo@1.2.3',
			bin: null,
			bin_args: ['--flag', 'value with spaces'],
			http: null
		});
		expect(definitionOf(draft).env[0]).toMatchObject({ name: 'TOKEN', secret: true });
		expect(definitionOf(draft).env[0]).not.toHaveProperty('enumText');
	});

	it('sends no bin for a binary, and http settings only in http mode', () => {
		const draft = emptyDraft();
		draft.runtime = 'binary';
		draft.bin = 'left over';
		draft.mode = 'http';
		draft.headers = 'Authorization: Bearer {TOKEN}\nX-Url: https://a.example:8080\n\n';

		const definition = definitionOf(draft);
		expect(definition.bin).toBeNull();
		expect(definition.http).toEqual({
			port_env: 'PORT',
			path: '/mcp',
			headers: { Authorization: 'Bearer {TOKEN}', 'X-Url': 'https://a.example:8080' }
		});
	});

	it('only keeps enum values for an enum', () => {
		const draft = emptyDraft();
		draft.env = [
			{ ...emptyEnvSpec(), name: 'A', type: 'enum', enumText: 'one, two,' },
			{ ...emptyEnvSpec(), name: 'B', enumText: 'stale' }
		];
		const [first, second] = definitionOf(draft).env;
		expect(first?.enum_values).toEqual(['one', 'two']);
		expect(second?.enum_values).toEqual([]);
	});

	it('survives a round trip', () => {
		const definition = {
			type: 'local' as const,
			mode: 'http' as const,
			runtime: 'node' as const,
			package: 'demo@1.2.3',
			bin: 'server',
			bin_args: ['--a', '--b'],
			env: [
				{
					name: 'A',
					description: '',
					type: 'enum' as const,
					enum_values: ['x', 'y'],
					secret: true,
					required: false,
					conflicts: []
				}
			],
			http: { port_env: 'HTTP_PORT', path: '/rpc', headers: { 'X-A': '{A}' } }
		};
		expect(definitionOf(draftOf(definition))).toEqual(definition);
	});

	it('maintains symmetric conflicts and cleans them up on removal', () => {
		const draft = emptyDraft();
		draft.package = 'demo@1.0.0';
		draft.env = [
			{ ...emptyEnvSpec(), name: 'TOKEN' },
			{ ...emptyEnvSpec(), name: 'USERNAME' },
			{ ...emptyEnvSpec(), name: 'PASSWORD' }
		];

		toggleConflict(draft.env, 0, 'USERNAME');
		toggleConflict(draft.env, 0, 'PASSWORD');
		expect(draft.env[0]?.conflicts).toEqual(['USERNAME', 'PASSWORD']);
		expect(draft.env[1]?.conflicts).toEqual(['TOKEN']);
		expect(draft.env[2]?.conflicts).toEqual(['TOKEN']);

		removeEnvSpec(draft.env, 1);
		const definition = definitionOf(draft);
		expect(definition.env[0]?.conflicts).toEqual(['PASSWORD']);
		expect(definition.env[1]?.conflicts).toEqual(['TOKEN']);
	});
});

describe('remote server drafts', () => {
	const draft = { ...emptyRemoteDraft(), url: ' https://mcp.example.com/mcp ', token: 'hunter2' };

	it('sends a token as a bearer, unless it has a header of its own', () => {
		expect(remoteDefinitionOf({ ...draft, login: 'token' }).headers).toEqual({
			Authorization: 'Bearer {TOKEN}'
		});
		expect(remoteDefinitionOf({ ...draft, login: 'token', header: ' X-Api-Key ' }).headers).toEqual(
			{ 'X-Api-Key': '{TOKEN}' }
		);
	});

	it('never puts the token itself in the definition', () => {
		const definition = remoteDefinitionOf({ ...draft, login: 'token' });
		expect(JSON.stringify(definition)).not.toContain('hunter2');
		expect(definition.env[0]).toMatchObject({ name: 'TOKEN', secret: true, required: true });
	});

	it('asks for no values with an OAuth login or none', () => {
		expect(remoteDefinitionOf({ ...draft, login: 'oauth' })).toEqual({
			type: 'remote',
			url: 'https://mcp.example.com/mcp',
			auth: 'oauth',
			headers: {},
			env: []
		});
		expect(remoteDefinitionOf({ ...draft, login: 'none' }).auth).toBe('none');
	});
});
