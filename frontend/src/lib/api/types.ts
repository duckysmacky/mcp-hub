// These mirror the backend's DTOs by hand: change them together.

export type Runtime = 'bun' | 'node' | 'uv' | 'binary';
export type ServerMode = 'stdio' | 'http';
export type ServerType = 'local' | 'remote';
export type RemoteAuth = 'none' | 'oauth';
/** How a remote server authenticates its users, as seen from outside. */
export type LoginKind = 'oauth' | 'token' | 'none';
export type SignupMode = 'enabled' | 'disabled' | 'invite-only';

export interface User {
	id: number;
	username: string;
}

export interface AuthConfig {
	signup: SignupMode;
}

export interface EnvSpec {
	name: string;
	description: string;
	type: 'string' | 'number' | 'boolean' | 'enum';
	enum_values: string[];
	secret: boolean;
	required: boolean;
	conflicts: string[];
}

/** A local server has the first three, a remote one the last two. */
export interface ServerSource {
	type: ServerType | null;
	mode: ServerMode | null;
	runtime: Runtime | null;
	package: string | null;
	remote_url: string | null;
	auth: RemoteAuth | null;
}

export interface CatalogServer extends ServerSource {
	id: string;
	env: EnvSpec[];
}

export interface CustomLocal {
	type: 'local';
	mode: ServerMode;
	runtime: Runtime;
	package: string;
	bin: string | null;
	bin_args: string[];
	env: EnvSpec[];
	http: { port_env: string; path: string; headers: Record<string, string> } | null;
}

export interface CustomRemote {
	type: 'remote';
	url: string;
	auth: RemoteAuth;
	headers: Record<string, string>;
	env: EnvSpec[];
}

export type CustomServer = CustomLocal | CustomRemote;

export interface CatalogSettings {
	custom_servers: boolean;
	custom_remotes: boolean;
}

export interface EnvStatus {
	var: string;
	is_set: boolean;
	updated_at: string;
	in_catalog: boolean;
	/** Only for variables the catalog marks `secret = false`. */
	value?: string;
}

export interface Connection {
	state: 'not_connected' | 'connected' | 'reconnect_required';
	issuer: string | null;
	connected_at: string | null;
}

export interface Profile {
	id: number;
	label: string;
	env: EnvStatus[];
	missing_required: string[];
	/** Set only for a remote server with an OAuth login. */
	connection: Connection | null;
}

export interface Instance extends ServerSource {
	id: number;
	slug: string;
	server_id: string;
	enabled: boolean;
	needs_attention: string | null;
	url: string;
	profiles: Profile[];
	fallback_profile_id: number | null;
	disabled_tools: string[];
	/** Set only on the owner's custom instance. */
	custom: CustomServer | null;
	created_at: string;
	updated_at: string;
}

export interface InstanceStatus extends ServerSource {
	enabled: boolean;
	needs_attention: string | null;
	live_processes: number;
	last_exit: string | null;
	output_tail: string;
}

export interface ToolStatus {
	name: string;
	description: string | null;
	disabled: boolean;
}

export interface Grant {
	id: number;
	instance_id: number;
	slug: string;
	server_id: string;
	client_name_self_reported: string | null;
	client_uri_self_reported: string | null;
	logo_uri_self_reported: string | null;
	redirect_hosts: string[];
	created_at: string;
	last_used_at: string | null;
}

export interface PendingAuthorization {
	client_name_self_reported: string | null;
	redirect_host: string | null;
	redirect_is_loopback: boolean;
	scope: string;
	requested_slug: string | null;
	instance: { slug: string; server_id: string } | null;
}

export interface ConsentDecision {
	redirect_url: string;
}
