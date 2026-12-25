import type {
	CustomLocal,
	CustomRemote,
	EnvSpec,
	LoginKind,
	RemoteAuth,
	Runtime,
	ServerMode
} from '#lib/api/types.ts';

/** What the form edits: lists and headers are text until they're sent. */
export interface CustomServerDraft {
	mode: ServerMode;
	runtime: Runtime;
	package: string;
	bin: string;
	args: string;
	env: EnvSpecDraft[];
	portEnv: string;
	path: string;
	headers: string;
}

export interface EnvSpecDraft extends EnvSpec {
	enumText: string;
}

const DEFAULT_MCP_PATH = '/mcp';

export function emptyDraft(): CustomServerDraft {
	return {
		mode: 'stdio',
		runtime: 'bun',
		package: '',
		bin: '',
		args: '',
		env: [],
		portEnv: 'PORT',
		path: DEFAULT_MCP_PATH,
		headers: ''
	};
}

export function emptyEnvSpec(): EnvSpecDraft {
	return {
		name: '',
		description: '',
		type: 'string',
		enum_values: [],
		enumText: '',
		// Like the catalog: a forgotten choice must not expose a value.
		secret: true,
		required: false,
		conflicts: []
	};
}

export function draftOf(server: CustomLocal): CustomServerDraft {
	return {
		mode: server.mode,
		runtime: server.runtime,
		package: server.package,
		bin: server.bin ?? '',
		args: server.bin_args.join('\n'),
		env: server.env.map((spec) => ({ ...spec, enumText: spec.enum_values.join(', ') })),
		portEnv: server.http?.port_env ?? 'PORT',
		path: server.http?.path ?? DEFAULT_MCP_PATH,
		headers: Object.entries(server.http?.headers ?? {})
			.map(([name, template]) => `${name}: ${template}`)
			.join('\n')
	};
}

export function parseHeaders(text: string): Record<string, string> {
	const headers: Record<string, string> = {};
	for (const line of text.split('\n')) {
		const separator = line.indexOf(':');
		// A line without a name still goes through, for the backend to refuse by name.
		const name = (separator < 0 ? line : line.slice(0, separator)).trim();
		if (name) {
			headers[name] = separator < 0 ? '' : line.slice(separator + 1).trim();
		}
	}
	return headers;
}

export function formatHeaders(headers: Record<string, string> | null | undefined): string {
	return Object.entries(headers ?? {})
		.map(([name, template]) => `${name}: ${template}`)
		.join('\n');
}

/** Toggles a symmetric conflict between `env[index]` and the variable named `otherName`. */
export function toggleConflict(env: EnvSpecDraft[], index: number, otherName: string): void {
	const current = env[index];
	if (!current) return;
	const currentName = current.name.trim();
	const target = env.find((spec, i) => i !== index && spec.name.trim() === otherName);
	if (!currentName || !target) return;

	const exists = current.conflicts.includes(otherName);
	if (exists) {
		current.conflicts = current.conflicts.filter((name) => name !== otherName);
		target.conflicts = target.conflicts.filter((name) => name !== currentName);
	} else {
		current.conflicts = [...current.conflicts, otherName];
		if (!target.conflicts.includes(currentName)) {
			target.conflicts = [...target.conflicts, currentName];
		}
	}
}

/** Removes a variable and cleans up any conflict references pointing to it. */
export function removeEnvSpec(env: EnvSpecDraft[], index: number): void {
	const [removed] = env.splice(index, 1);
	const removedName = removed?.name.trim();
	if (!removedName) return;
	for (const spec of env) {
		spec.conflicts = spec.conflicts.filter((name) => name !== removedName);
	}
}

export function normalizeEnvSpecs(draftEnv: EnvSpecDraft[]): EnvSpec[] {
	const validNames = new Set(draftEnv.map((spec) => spec.name.trim()).filter(Boolean));
	const env = draftEnv.map(({ enumText, ...spec }) => {
		const name = spec.name.trim();
		return {
			...spec,
			name,
			enum_values:
				spec.type === 'enum'
					? enumText
							.split(',')
							.map((value) => value.trim())
							.filter(Boolean)
					: [],
			conflicts: Array.from(
				new Set(spec.conflicts.filter((other) => other !== name && validNames.has(other)))
			)
		};
	});
	// Enforce symmetry in case a variable was renamed after its conflicts were toggled.
	for (const spec of env) {
		for (const otherName of spec.conflicts) {
			const other = env.find((candidate) => candidate.name === otherName);
			if (other && !other.conflicts.includes(spec.name)) {
				other.conflicts.push(spec.name);
			}
		}
	}
	return env;
}

export function definitionOf(draft: CustomServerDraft): CustomLocal {
	return {
		type: 'local',
		mode: draft.mode,
		runtime: draft.runtime,
		package: draft.package.trim(),
		bin: draft.runtime === 'binary' ? null : draft.bin.trim() || null,
		bin_args: draft.args.split('\n').filter((arg) => arg.trim()),
		env: normalizeEnvSpecs(draft.env),
		http:
			draft.mode === 'http'
				? {
						port_env: draft.portEnv.trim(),
						path: draft.path.trim(),
						headers: parseHeaders(draft.headers)
					}
				: null
	};
}

export interface RemoteServerDraft {
	url: string;
	/** Empty until the hub's check or the user picks one. */
	login: LoginKind | '';
	header: string;
	token: string;
}

/** The variable a pasted server's token is saved in. */
export const TOKEN_VAR = 'TOKEN';

const AUTHORIZATION = 'Authorization';

export function emptyRemoteDraft(): RemoteServerDraft {
	return { url: '', login: '', header: AUTHORIZATION, token: '' };
}

/** The token isn't part of it: it's saved on its own, as a secret. */
export function remoteDefinitionOf(draft: RemoteServerDraft): CustomRemote {
	const header = draft.header.trim();
	const isBearer = header.toLowerCase() === AUTHORIZATION.toLowerCase();
	const usesToken = draft.login === 'token';
	return {
		type: 'remote',
		url: draft.url.trim(),
		auth: draft.login === 'oauth' ? 'oauth' : 'none',
		headers: usesToken ? { [header]: isBearer ? `Bearer {${TOKEN_VAR}}` : `{${TOKEN_VAR}}` } : {},
		env: usesToken
			? [
					{
						name: TOKEN_VAR,
						description: '',
						type: 'string',
						enum_values: [],
						secret: true,
						required: true,
						conflicts: []
					}
				]
			: []
	};
}

export function loginKind(auth: RemoteAuth | null, env: EnvSpec[]): LoginKind {
	if (auth === 'oauth') {
		return 'oauth';
	}
	return env.length > 0 ? 'token' : 'none';
}
