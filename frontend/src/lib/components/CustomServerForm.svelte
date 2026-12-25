<script lang="ts">
	import type { Runtime, ServerMode } from '#lib/api/types.ts';
	import EnvSpecList from '#lib/components/EnvSpecList.svelte';
	import Select from '#lib/components/Select.svelte';
	import type { CustomServerDraft } from '#lib/custom-server.ts';
	import { i18n } from '#lib/i18n/index.svelte.ts';

	const RUNTIMES: Runtime[] = ['bun', 'node', 'uv', 'binary'];
	const MODES: ServerMode[] = ['stdio', 'http'];

	let {
		idPrefix,
		draft = $bindable()
	}: {
		idPrefix: string;
		draft: CustomServerDraft;
	} = $props();

	const t = $derived(i18n.t.custom);
	const isBinary = $derived(draft.runtime === 'binary');
	const isPython = $derived(draft.runtime === 'uv');
	const id = (name: string) => `${idPrefix}-${name}`;
</script>

<div class="fields">
	<div class="pair">
		<div class="cb-field">
			<label class="cb-label" for={id('runtime')}>{t.runtime}</label>
			<Select id={id('runtime')} bind:value={draft.runtime}>
				{#each RUNTIMES as runtime (runtime)}
					<option value={runtime}>{runtime}</option>
				{/each}
			</Select>
		</div>
		<div class="cb-field">
			<label class="cb-label" for={id('mode')}>{t.mode}</label>
			<Select id={id('mode')} bind:value={draft.mode}>
				{#each MODES as mode (mode)}
					<option value={mode}>{mode}</option>
				{/each}
			</Select>
		</div>
	</div>

	<div class="cb-field">
		<label class="cb-label" for={id('package')}>{isBinary ? t.binaryPath : t.package}</label>
		<input
			class="cb-input"
			id={id('package')}
			bind:value={draft.package}
			placeholder={isBinary ? '/opt/mcp/my-server' : 'name@1.2.3'}
			autocapitalize="none"
			autocomplete="off"
			spellcheck="false"
			required
			aria-describedby={id('package-note')}
		/>
		<span class="cb-field-help" id={id('package-note')}>
			{isBinary ? t.binaryPathHelp : t.packageHelp}
		</span>
	</div>

	{#if !isBinary}
		<div class="cb-field">
			<label class="cb-label" for={id('bin')}>{t.bin}</label>
			<input
				class="cb-input"
				id={id('bin')}
				bind:value={draft.bin}
				autocapitalize="none"
				autocomplete="off"
				spellcheck="false"
				required={isPython}
				aria-describedby={id('bin-note')}
			/>
			<span class="cb-field-help" id={id('bin-note')}>{isPython ? t.binPython : t.binHelp}</span>
		</div>
	{/if}

	<div class="cb-field">
		<label class="cb-label" for={id('args')}>{t.args}</label>
		<textarea
			class="cb-input text"
			id={id('args')}
			bind:value={draft.args}
			rows="3"
			autocapitalize="none"
			autocomplete="off"
			spellcheck="false"
			aria-describedby={id('args-note')}></textarea>
		<span class="cb-field-help" id={id('args-note')}>{t.argsHelp}</span>
	</div>

	{#if draft.mode === 'http'}
		<div class="pair">
			<div class="cb-field">
				<label class="cb-label" for={id('port-env')}>{t.portEnv}</label>
				<input
					class="cb-input"
					id={id('port-env')}
					bind:value={draft.portEnv}
					autocapitalize="none"
					autocomplete="off"
					spellcheck="false"
					required
				/>
			</div>
			<div class="cb-field">
				<label class="cb-label" for={id('path')}>{t.path}</label>
				<input
					class="cb-input"
					id={id('path')}
					bind:value={draft.path}
					autocapitalize="none"
					autocomplete="off"
					spellcheck="false"
					required
				/>
			</div>
		</div>
		<div class="cb-field">
			<label class="cb-label" for={id('headers')}>{t.headers}</label>
			<textarea
				class="cb-input text"
				id={id('headers')}
				bind:value={draft.headers}
				rows="2"
				placeholder={'Authorization: Bearer {MY_TOKEN}'}
				autocapitalize="none"
				autocomplete="off"
				spellcheck="false"
				aria-describedby={id('headers-note')}></textarea>
			<span class="cb-field-help" id={id('headers-note')}>{t.headersHelp}</span>
		</div>
	{/if}

	<EnvSpecList {idPrefix} bind:env={draft.env} />
</div>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
	}
	.pair {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
		gap: var(--space-4);
	}
	.text {
		height: auto;
		padding-top: var(--space-2);
		padding-bottom: var(--space-2);
		resize: vertical;
	}
</style>
