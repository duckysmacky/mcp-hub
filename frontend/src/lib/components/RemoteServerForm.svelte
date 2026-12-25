<script lang="ts">
	import { api } from '#lib/api/client.ts';
	import type { LoginKind } from '#lib/api/types.ts';
	import SecretInput from '#lib/components/SecretInput.svelte';
	import Select from '#lib/components/Select.svelte';
	import type { RemoteServerDraft } from '#lib/custom-server.ts';
	import { i18n } from '#lib/i18n/index.svelte.ts';

	const LOGINS: LoginKind[] = ['oauth', 'token', 'none'];

	let { draft = $bindable() }: { draft: RemoteServerDraft } = $props();

	const t = $derived(i18n.t.remote);

	let check = $state<'none' | 'running' | 'unclear'>('none');
	let checkedUrl = '';

	const loginNote = $derived.by(() => {
		if (check === 'running') {
			return t.checking;
		}
		if (draft.login) {
			return t.loginHelp[draft.login];
		}
		return check === 'unclear' ? t.checkUnclear : '';
	});

	/** Preselects the login. Creating the instance reports a bad URL, so errors here only mean unclear. */
	async function checkUrl(input: HTMLInputElement) {
		const url = draft.url.trim();
		if (!url || url === checkedUrl || !input.validity.valid) {
			return;
		}
		checkedUrl = url;
		check = 'running';
		const before = draft.login;
		const auth = await api
			.post<{ auth: LoginKind | null }>('/remote/check', { url })
			.then((answer) => answer.auth)
			.catch(() => null);
		if (url !== checkedUrl) {
			return;
		}
		check = auth ? 'none' : 'unclear';
		// The user may have picked one while waiting.
		if (auth && draft.login === before) {
			draft.login = auth;
		}
	}
</script>

<div class="cb-field">
	<label class="cb-label" for="remote-url">{t.url}</label>
	<input
		class="cb-input"
		id="remote-url"
		type="url"
		bind:value={draft.url}
		onchange={(event) => checkUrl(event.currentTarget)}
		placeholder="https://mcp.example.com/mcp"
		autocapitalize="none"
		autocomplete="off"
		spellcheck="false"
		required
		aria-describedby="remote-url-note"
	/>
	<span class="cb-field-help" id="remote-url-note">{t.urlHelp}</span>
</div>

<div class="cb-field">
	<label class="cb-label" for="remote-login">{t.loginLabel}</label>
	<Select id="remote-login" bind:value={draft.login}>
		<option value="" disabled>{t.loginUnset}</option>
		{#each LOGINS as login (login)}
			<option value={login}>{t.login[login]}</option>
		{/each}
	</Select>
	<span class="cb-field-help" role="status">{loginNote}</span>
</div>

{#if draft.login === 'token'}
	<div class="cb-field">
		<label class="cb-label" for="remote-token">{t.token}</label>
		<SecretInput id="remote-token" bind:value={draft.token} autocomplete="new-password" required />
	</div>
	<div class="cb-field">
		<label class="cb-label" for="remote-header">{t.header}</label>
		<input
			class="cb-input"
			id="remote-header"
			bind:value={draft.header}
			autocapitalize="none"
			autocomplete="off"
			spellcheck="false"
			required
			aria-describedby="remote-header-note"
		/>
		<span class="cb-field-help" id="remote-header-note">{t.headerHelp}</span>
	</div>
{/if}
