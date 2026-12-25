<script lang="ts">
	import { api, messageOf } from '#lib/api/client.ts';
	import type { AdminConfig, EditableSettings, SignupMode } from '#lib/api/types.ts';
	import Banner from '#lib/components/Banner.svelte';
	import Button from '#lib/components/Button.svelte';
	import Select from '#lib/components/Select.svelte';
	import { i18n } from '#lib/i18n/index.svelte.ts';
	import { toasts } from '#lib/toasts.svelte.ts';
	import { untrack } from 'svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const t = $derived(i18n.t.adminConfig);

	interface ConfigDraft {
		signup: SignupMode;
		require_lock: boolean;
		allow_custom_servers: boolean;
		allow_custom_remotes: boolean;
		custom_install_timeout_secs: number;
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
		port_range_start: number;
		port_range_end: number;
		self_addresses: string;
		allow_http_urls: boolean;
		trusted_proxies: string;
		rl_login: number;
		rl_login_per_username: number;
		rl_signup: number;
		rl_password_change: number;
		rl_oauth_register: number;
		rl_oauth_authorize: number;
		rl_oauth_token: number;
		rl_oauth_revoke: number;
		rl_remote_connect: number;
		access_token_ttl_secs: number;
		refresh_token_ttl_secs: number;
		auth_code_ttl_secs: number;
		web_session_ttl_secs: number;
		kdf_memory_kib: number;
		kdf_iterations: number;
		kdf_parallelism: number;
		audit_retention_days: number;
	}

	function toDraft(editable: EditableSettings): ConfigDraft {
		return {
			signup: editable.server.signup,
			require_lock: editable.catalog.require_lock,
			allow_custom_servers: editable.catalog.allow_custom_servers,
			allow_custom_remotes: editable.catalog.allow_custom_remotes,
			custom_install_timeout_secs: editable.catalog.custom_install_timeout_secs,
			max_processes_per_user: editable.limits.max_processes_per_user,
			max_sessions_per_instance: editable.limits.max_sessions_per_instance,
			max_processes_total: editable.limits.max_processes_total,
			max_spawns_per_user_per_minute: editable.limits.max_spawns_per_user_per_minute,
			max_pending_requests_per_session: editable.limits.max_pending_requests_per_session,
			max_instances_per_user: editable.limits.max_instances_per_user,
			max_concurrent_password_hashes: editable.limits.max_concurrent_password_hashes,
			idle_timeout_secs: editable.limits.idle_timeout_secs,
			initialize_timeout_secs: editable.limits.initialize_timeout_secs,
			request_timeout_secs: editable.limits.request_timeout_secs,
			upstream_start_timeout_secs: editable.limits.upstream_start_timeout_secs,
			max_body_bytes: editable.limits.max_body_bytes,
			max_line_bytes: editable.limits.max_line_bytes,
			output_tail_bytes: editable.limits.output_tail_bytes,
			port_range_start: editable.http_mode.port_range[0],
			port_range_end: editable.http_mode.port_range[1],
			self_addresses: editable.network.self_addresses.join('\n'),
			allow_http_urls: editable.network.allow_http_urls,
			trusted_proxies: editable.network.trusted_proxies.join('\n'),
			rl_login: editable.rate_limits.login,
			rl_login_per_username: editable.rate_limits.login_per_username,
			rl_signup: editable.rate_limits.signup,
			rl_password_change: editable.rate_limits.password_change,
			rl_oauth_register: editable.rate_limits.oauth_register,
			rl_oauth_authorize: editable.rate_limits.oauth_authorize,
			rl_oauth_token: editable.rate_limits.oauth_token,
			rl_oauth_revoke: editable.rate_limits.oauth_revoke,
			rl_remote_connect: editable.rate_limits.remote_connect,
			access_token_ttl_secs: editable.oauth.access_token_ttl_secs,
			refresh_token_ttl_secs: editable.oauth.refresh_token_ttl_secs,
			auth_code_ttl_secs: editable.oauth.auth_code_ttl_secs,
			web_session_ttl_secs: editable.sessions.web_session_ttl_secs,
			kdf_memory_kib: editable.password_kdf.memory_kib,
			kdf_iterations: editable.password_kdf.iterations,
			kdf_parallelism: editable.password_kdf.parallelism,
			audit_retention_days: editable.audit.retention_days
		};
	}

	function splitLines(text: string): string[] {
		return text
			.split('\n')
			.map((line) => line.trim())
			.filter(Boolean);
	}

	function toPayload(draft: ConfigDraft): EditableSettings {
		return {
			server: { signup: draft.signup },
			catalog: {
				require_lock: draft.require_lock,
				allow_custom_servers: draft.allow_custom_servers,
				allow_custom_remotes: draft.allow_custom_remotes,
				custom_install_timeout_secs: Number(draft.custom_install_timeout_secs)
			},
			limits: {
				max_processes_per_user: Number(draft.max_processes_per_user),
				max_sessions_per_instance: Number(draft.max_sessions_per_instance),
				max_processes_total: Number(draft.max_processes_total),
				max_spawns_per_user_per_minute: Number(draft.max_spawns_per_user_per_minute),
				max_pending_requests_per_session: Number(draft.max_pending_requests_per_session),
				max_instances_per_user: Number(draft.max_instances_per_user),
				max_concurrent_password_hashes: Number(draft.max_concurrent_password_hashes),
				idle_timeout_secs: Number(draft.idle_timeout_secs),
				initialize_timeout_secs: Number(draft.initialize_timeout_secs),
				request_timeout_secs: Number(draft.request_timeout_secs),
				upstream_start_timeout_secs: Number(draft.upstream_start_timeout_secs),
				max_body_bytes: Number(draft.max_body_bytes),
				max_line_bytes: Number(draft.max_line_bytes),
				output_tail_bytes: Number(draft.output_tail_bytes)
			},
			http_mode: {
				port_range: [Number(draft.port_range_start), Number(draft.port_range_end)]
			},
			network: {
				self_addresses: splitLines(draft.self_addresses),
				allow_http_urls: draft.allow_http_urls,
				trusted_proxies: splitLines(draft.trusted_proxies)
			},
			rate_limits: {
				login: Number(draft.rl_login),
				login_per_username: Number(draft.rl_login_per_username),
				signup: Number(draft.rl_signup),
				password_change: Number(draft.rl_password_change),
				oauth_register: Number(draft.rl_oauth_register),
				oauth_authorize: Number(draft.rl_oauth_authorize),
				oauth_token: Number(draft.rl_oauth_token),
				oauth_revoke: Number(draft.rl_oauth_revoke),
				remote_connect: Number(draft.rl_remote_connect)
			},
			audit: {
				retention_days: Number(draft.audit_retention_days)
			},
			sessions: {
				web_session_ttl_secs: Number(draft.web_session_ttl_secs)
			},
			oauth: {
				access_token_ttl_secs: Number(draft.access_token_ttl_secs),
				refresh_token_ttl_secs: Number(draft.refresh_token_ttl_secs),
				auth_code_ttl_secs: Number(draft.auth_code_ttl_secs)
			},
			password_kdf: {
				memory_kib: Number(draft.kdf_memory_kib),
				iterations: Number(draft.kdf_iterations),
				parallelism: Number(draft.kdf_parallelism)
			}
		};
	}

	let current = $state<AdminConfig>(untrack(() => data.config));
	let draft = $state<ConfigDraft>(toDraft(untrack(() => data.config.editable)));
	let busy = $state(false);
	let error = $state('');

	const isDirty = $derived(JSON.stringify(toPayload(draft)) !== JSON.stringify(current.editable));

	function resetChanges() {
		draft = toDraft(current.editable);
		error = '';
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		busy = true;
		error = '';
		try {
			const updated = await api.put<AdminConfig>(
				'/admin/config',
				toPayload($state.snapshot(draft))
			);
			current = updated;
			draft = toDraft(updated.editable);
			toasts.show('ok', t.saved);
		} catch (failure) {
			error = messageOf(failure);
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>{t.pageTitle}</title>
</svelte:head>

<div class="cb-page-head">
	<div>
		<h1 class="cb-page-title">{t.title}</h1>
		<div class="cb-meta">{current.settings_path}</div>
	</div>
</div>

{#if !current.writable}
	<Banner tone="warn" tag={t.readOnlyTag}>{t.readOnlyBody(current.settings_path)}</Banner>
{/if}

{#if current.restart_required}
	<Banner tone="info" tag={t.restartTag}>{t.restartBody}</Banner>
{/if}

<form class="stack" onsubmit={save}>
	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionServer}</h2>
		</div>
		<div class="fields">
			<div class="cb-field">
				<label class="cb-label" for="cfg-signup">{t.signupMode}</label>
				<Select id="cfg-signup" disabled={!current.writable} bind:value={draft.signup}>
					<option value="invite-only">{t.signupInviteOnly}</option>
					<option value="enabled">{t.signupEnabled}</option>
					<option value="disabled">{t.signupDisabled}</option>
				</Select>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionCatalog}</h2>
		</div>
		<div class="fields">
			<div class="switches">
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={draft.require_lock}
					disabled={!current.writable}
					onclick={() => (draft.require_lock = !draft.require_lock)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.requireLock}</span>
				</button>
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={draft.allow_custom_servers}
					disabled={!current.writable}
					onclick={() => (draft.allow_custom_servers = !draft.allow_custom_servers)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.allowCustomServers}</span>
				</button>
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={draft.allow_custom_remotes}
					disabled={!current.writable}
					onclick={() => (draft.allow_custom_remotes = !draft.allow_custom_remotes)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.allowCustomRemotes}</span>
				</button>
			</div>
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-install-timeout">{t.customInstallTimeout}</label>
					<input
						class="cb-input"
						id="cfg-install-timeout"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.custom_install_timeout_secs}
						required
					/>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionLimits}</h2>
		</div>
		<div class="fields">
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-proc-user">{t.maxProcessesPerUser}</label>
					<input
						class="cb-input"
						id="cfg-max-proc-user"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_processes_per_user}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-sess-inst">{t.maxSessionsPerInstance}</label>
					<input
						class="cb-input"
						id="cfg-max-sess-inst"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_sessions_per_instance}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-proc-total">{t.maxProcessesTotal}</label>
					<input
						class="cb-input"
						id="cfg-max-proc-total"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_processes_total}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-spawns">{t.maxSpawnsPerMinute}</label>
					<input
						class="cb-input"
						id="cfg-max-spawns"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_spawns_per_user_per_minute}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-pending">{t.maxPendingRequests}</label>
					<input
						class="cb-input"
						id="cfg-max-pending"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_pending_requests_per_session}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-max-inst">{t.maxInstancesPerUser}</label>
					<input
						class="cb-input"
						id="cfg-max-inst"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_instances_per_user}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-idle">{t.idleTimeout}</label>
					<input
						class="cb-input"
						id="cfg-idle"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.idle_timeout_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-init">{t.initTimeout}</label>
					<input
						class="cb-input"
						id="cfg-init"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.initialize_timeout_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-req">{t.requestTimeout}</label>
					<input
						class="cb-input"
						id="cfg-req"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.request_timeout_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-upstream">{t.upstreamStartTimeout}</label>
					<input
						class="cb-input"
						id="cfg-upstream"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.upstream_start_timeout_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-line">{t.maxLineBytes}</label>
					<input
						class="cb-input"
						id="cfg-line"
						type="number"
						min="1024"
						disabled={!current.writable}
						bind:value={draft.max_line_bytes}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-tail">{t.outputTailBytes}</label>
					<input
						class="cb-input"
						id="cfg-tail"
						type="number"
						min="1024"
						disabled={!current.writable}
						bind:value={draft.output_tail_bytes}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-body">{t.maxBodyBytes}</label>
					<input
						class="cb-input"
						id="cfg-body"
						type="number"
						min="1024"
						disabled={!current.writable}
						bind:value={draft.max_body_bytes}
						required
						aria-describedby="cfg-body-note"
					/>
					<span class="cb-field-help" id="cfg-body-note">{t.restartFieldHelp}</span>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-hashes">{t.maxConcurrentHashes}</label>
					<input
						class="cb-input"
						id="cfg-hashes"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.max_concurrent_password_hashes}
						required
						aria-describedby="cfg-hashes-note"
					/>
					<span class="cb-field-help" id="cfg-hashes-note">{t.restartFieldHelp}</span>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionHttpMode}</h2>
		</div>
		<div class="fields">
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-port-start">{t.portRangeStart}</label>
					<input
						class="cb-input"
						id="cfg-port-start"
						type="number"
						min="1"
						max="65535"
						disabled={!current.writable}
						bind:value={draft.port_range_start}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-port-end">{t.portRangeEnd}</label>
					<input
						class="cb-input"
						id="cfg-port-end"
						type="number"
						min="1"
						max="65535"
						disabled={!current.writable}
						bind:value={draft.port_range_end}
						required
					/>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionNetwork}</h2>
		</div>
		<div class="fields">
			<div class="switches">
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={draft.allow_http_urls}
					disabled={!current.writable}
					onclick={() => (draft.allow_http_urls = !draft.allow_http_urls)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.allowHttpUrls}</span>
				</button>
			</div>
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-self-addrs">{t.selfAddresses}</label>
					<textarea
						class="cb-input text"
						id="cfg-self-addrs"
						rows="3"
						disabled={!current.writable}
						bind:value={draft.self_addresses}
						spellcheck="false"></textarea>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-proxies">{t.trustedProxies}</label>
					<textarea
						class="cb-input text"
						id="cfg-proxies"
						rows="3"
						disabled={!current.writable}
						bind:value={draft.trusted_proxies}
						spellcheck="false"></textarea>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionRateLimits}</h2>
		</div>
		<div class="fields">
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-login">{t.rlLogin}</label>
					<input
						class="cb-input"
						id="cfg-rl-login"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_login}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-login-user">{t.rlLoginUser}</label>
					<input
						class="cb-input"
						id="cfg-rl-login-user"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_login_per_username}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-signup">{t.rlSignup}</label>
					<input
						class="cb-input"
						id="cfg-rl-signup"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_signup}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-pw">{t.rlPasswordChange}</label>
					<input
						class="cb-input"
						id="cfg-rl-pw"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_password_change}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-reg">{t.rlOauthRegister}</label>
					<input
						class="cb-input"
						id="cfg-rl-reg"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_oauth_register}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-auth">{t.rlOauthAuthorize}</label>
					<input
						class="cb-input"
						id="cfg-rl-auth"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_oauth_authorize}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-tok">{t.rlOauthToken}</label>
					<input
						class="cb-input"
						id="cfg-rl-tok"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_oauth_token}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-rev">{t.rlOauthRevoke}</label>
					<input
						class="cb-input"
						id="cfg-rl-rev"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_oauth_revoke}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-rl-remote">{t.rlRemoteConnect}</label>
					<input
						class="cb-input"
						id="cfg-rl-remote"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.rl_remote_connect}
						required
					/>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionOAuth}</h2>
		</div>
		<div class="fields">
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-access-ttl">{t.accessTokenTtl}</label>
					<input
						class="cb-input"
						id="cfg-access-ttl"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.access_token_ttl_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-refresh-ttl">{t.refreshTokenTtl}</label>
					<input
						class="cb-input"
						id="cfg-refresh-ttl"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.refresh_token_ttl_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-code-ttl">{t.authCodeTtl}</label>
					<input
						class="cb-input"
						id="cfg-code-ttl"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.auth_code_ttl_secs}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-sess-ttl">{t.webSessionTtl}</label>
					<input
						class="cb-input"
						id="cfg-sess-ttl"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.web_session_ttl_secs}
						required
					/>
				</div>
			</div>
		</div>
	</section>

	<section class="cb-panel">
		<div class="cb-panel-head">
			<h2 class="cb-label">{t.sectionKdfAndAudit}</h2>
		</div>
		<div class="fields">
			<div class="grid">
				<div class="cb-field">
					<label class="cb-label" for="cfg-kdf-mem">{t.kdfMemory}</label>
					<input
						class="cb-input"
						id="cfg-kdf-mem"
						type="number"
						min="8"
						disabled={!current.writable}
						bind:value={draft.kdf_memory_kib}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-kdf-iter">{t.kdfIterations}</label>
					<input
						class="cb-input"
						id="cfg-kdf-iter"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.kdf_iterations}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-kdf-par">{t.kdfParallelism}</label>
					<input
						class="cb-input"
						id="cfg-kdf-par"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.kdf_parallelism}
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for="cfg-audit-days">{t.auditRetention}</label>
					<input
						class="cb-input"
						id="cfg-audit-days"
						type="number"
						min="1"
						disabled={!current.writable}
						bind:value={draft.audit_retention_days}
						required
					/>
				</div>
			</div>
		</div>
		<div class="cb-panel-foot">
			<Button type="submit" variant="primary" disabled={!current.writable || !isDirty} {busy}>
				{busy ? t.saving : t.save}
			</Button>
			{#if isDirty}
				<Button variant="ghost" onclick={resetChanges}>{t.reset}</Button>
			{/if}
			{#if error}
				<p class="cb-field-error save-error" role="alert">{error}</p>
			{/if}
		</div>
	</section>
</form>

<section class="cb-panel readonly-panel">
	<div class="cb-panel-head">
		<h2 class="cb-label">{t.sectionOperatorOnly}</h2>
		<span class="cb-hint">{t.operatorOnlyHint}</span>
	</div>
	<dl class="cb-kv-list">
		{#each Object.entries(current.readonly.admin) as [key, enabled] (key)}
			<div class="cb-kv kv-wide">
				<dt>admin.{key}</dt>
				<dd>
					<span class={['cb-state', enabled ? 'cb-state--ok' : 'cb-state--muted']}>
						{enabled ? t.on : t.off}
					</span>
				</dd>
			</div>
		{/each}
		{#each Object.entries(current.readonly.paths) as [key, value] (key)}
			<div class="cb-kv kv-wide">
				<dt>paths.{key}</dt>
				<dd>{value}</dd>
			</div>
		{/each}
		{#each Object.entries(current.readonly.runtimes) as [key, value] (key)}
			<div class="cb-kv kv-wide">
				<dt>runtimes.{key}</dt>
				<dd>{value}</dd>
			</div>
		{/each}
	</dl>
</section>

<style>
	.stack,
	.readonly-panel {
		display: flex;
		flex-direction: column;
		gap: var(--space-6);
		max-width: 880px;
	}
	.readonly-panel {
		gap: 0;
	}
	.fields {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
		padding: var(--space-5);
	}
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
		gap: var(--space-4);
	}
	.switches {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
	}
	.switches .cb-toggle-text {
		width: auto;
	}
	.text {
		height: auto;
		padding-top: var(--space-2);
		padding-bottom: var(--space-2);
		resize: vertical;
	}
	.save-error {
		flex-basis: 100%;
		margin: 0;
	}
	.kv-wide {
		grid-template-columns: 220px minmax(0, 1fr);
	}
	@media (max-width: 639px) {
		.kv-wide {
			grid-template-columns: minmax(0, 1fr);
			gap: var(--space-1);
			padding-block: var(--space-2);
		}
	}
</style>
