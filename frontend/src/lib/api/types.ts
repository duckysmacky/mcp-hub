// These mirror the backend's DTOs by hand: change them together.

export type Runtime = 'bun' | 'node' | 'uv' | 'binary';
export type ServerMode = 'stdio' | 'http';
export type ServerType = 'local' | 'remote';
export type RemoteAuth = 'none' | 'oauth';
/** How a remote server authenticates its users, as seen from outside. */
export type LoginKind = 'oauth' | 'token' | 'none';
export type SignupMode = 'enabled' | 'disabled' | 'invite-only';

export interface AdminCapabilities {
	allow_custom_servers: boolean;
	manage_users: boolean;
	manage_admins: boolean;
	manage_config: boolean;
	manage_catalog: boolean;
}

export interface User {
	id: number;
	username: string;
	is_admin: boolean;
	admin_capabilities: AdminCapabilities;
}

export interface AuthConfig {
	signup: SignupMode;
	needs_setup: boolean;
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

export interface AdminUser {
	id: number;
	username: string;
	is_admin: boolean;
	created_at: string;
	disabled_at: string | null;
	instance_count: number;
}

export interface ResetPasswordResult {
	password: string;
}

export interface AdminInvite {
	id: number;
	note: string | null;
	is_admin: boolean;
	created_at: string;
	expires_at: string;
	used_at: string | null;
	used_by_username: string | null;
}

export interface CreatedInvite {
	id: number;
	code: string;
	is_admin: boolean;
	days: number;
}

export interface EditableSettings {
	server: {
		signup: SignupMode;
	};
	catalog: {
		require_lock: boolean;
		allow_custom_servers: boolean;
		allow_custom_remotes: boolean;
		custom_install_timeout_secs: number;
	};
	limits: {
		max_processes_per_user: number;
		max_sessions_per_instance: number;
		max_processes_total: number;
		max_spawns_per_user_per_minute: number;
		max_pending_requests_per_session: number;
		max_instances_per_user: number;
		max_concurrent_password_hashes: number;
		idle_timeout_secs: number;
		initialize_timeout_secs: number;
		request_timeout_secs: number;
		upstream_start_timeout_secs: number;
		max_body_bytes: number;
		max_line_bytes: number;
		output_tail_bytes: number;
	};
	http_mode: {
		port_range: [number, number];
	};
	network: {
		self_addresses: string[];
		allow_http_urls: boolean;
		trusted_proxies: string[];
	};
	rate_limits: {
		login: number;
		login_per_username: number;
		signup: number;
		password_change: number;
		oauth_register: number;
		oauth_authorize: number;
		oauth_token: number;
		oauth_revoke: number;
		remote_connect: number;
	};
	audit: {
		retention_days: number;
	};
	sessions: {
		web_session_ttl_secs: number;
	};
	oauth: {
		access_token_ttl_secs: number;
		refresh_token_ttl_secs: number;
		auth_code_ttl_secs: number;
	};
	password_kdf: {
		memory_kib: number;
		iterations: number;
		parallelism: number;
	};
}

export interface ReadonlySettings {
	admin: {
		first_user_setup: boolean;
		allow_custom_servers: boolean;
		manage_users: boolean;
		manage_admins: boolean;
		manage_config: boolean;
		manage_catalog: boolean;
	};
	paths: {
		catalog: string;
		packages: string;
		scratch: string;
		static: string;
	};
	runtimes: {
		bun: string;
		node: string;
		uv: string;
	};
}

export interface AdminConfig {
	writable: boolean;
	settings_path: string;
	editable: EditableSettings;
	readonly: ReadonlySettings;
	restart_required: boolean;
	restart_required_fields: string[];
}

export interface AdminCatalogServer {
	id: string;
	enabled: boolean;
	type: ServerType;
	env: EnvSpec[];
	mode: ServerMode | null;
	runtime: Runtime | null;
	package: string | null;
	bin: string | null;
	bin_args: string[];
	http: { port_env: string; path: string; headers: Record<string, string> } | null;
	url: string | null;
	auth: RemoteAuth | null;
	headers: Record<string, string>;
	locked: boolean;
	instance_count: number;
}

export interface AdminCatalogResponse {
	writable: boolean;
	catalog_path: string;
	lock_path: string;
	servers: AdminCatalogServer[];
}
