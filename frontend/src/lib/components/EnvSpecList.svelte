<script lang="ts">
	import type { EnvSpec } from '#lib/api/types.ts';
	import Button from '#lib/components/Button.svelte';
	import Select from '#lib/components/Select.svelte';
	import {
		emptyEnvSpec,
		removeEnvSpec,
		toggleConflict,
		type EnvSpecDraft
	} from '#lib/custom-server.ts';
	import { i18n } from '#lib/i18n/index.svelte.ts';

	const TYPES: EnvSpec['type'][] = ['string', 'number', 'boolean', 'enum'];

	let {
		idPrefix,
		env = $bindable(),
		help
	}: {
		idPrefix: string;
		env: EnvSpecDraft[];
		help?: string;
	} = $props();

	const t = $derived(i18n.t.custom);
	const id = (name: string) => `${idPrefix}-${name}`;
</script>

<div class="cb-field">
	<span class="cb-label">{t.variables}</span>
	<span class="cb-field-help">{help ?? t.variablesHelp}</span>
	{#each env as spec, index (index)}
		<fieldset class="variable">
			<legend class="cb-label">{spec.name || t.newVariable}</legend>
			<div class="pair">
				<div class="cb-field">
					<label class="cb-label" for={id(`env-name-${index}`)}>{t.varName}</label>
					<input
						class="cb-input"
						id={id(`env-name-${index}`)}
						bind:value={spec.name}
						autocapitalize="none"
						autocomplete="off"
						spellcheck="false"
						required
					/>
				</div>
				<div class="cb-field">
					<label class="cb-label" for={id(`env-type-${index}`)}>{t.varType}</label>
					<Select id={id(`env-type-${index}`)} bind:value={spec.type}>
						{#each TYPES as type (type)}
							<option value={type}>{type}</option>
						{/each}
					</Select>
				</div>
			</div>
			{#if spec.type === 'enum'}
				<div class="cb-field">
					<label class="cb-label" for={id(`env-enum-${index}`)}>{t.varEnum}</label>
					<input
						class="cb-input"
						id={id(`env-enum-${index}`)}
						bind:value={spec.enumText}
						autocomplete="off"
						spellcheck="false"
						required
					/>
				</div>
			{/if}
			<div class="cb-field">
				<label class="cb-label" for={id(`env-description-${index}`)}>{t.varDescription}</label>
				<input
					class="cb-input"
					id={id(`env-description-${index}`)}
					bind:value={spec.description}
					autocomplete="off"
				/>
			</div>
			{#if env.length > 1 && spec.name.trim()}
				{@const otherNames = env
					.map((candidate, otherIndex) => (otherIndex === index ? '' : candidate.name.trim()))
					.filter(Boolean)}
				{#if otherNames.length > 0}
					<div class="cb-field">
						<span class="cb-label">{t.varConflicts}</span>
						<div class="conflict-list">
							{#each otherNames as otherName (otherName)}
								{@const active = spec.conflicts.includes(otherName)}
								<button
									class={['conflict-btn cb-tag', active && 'cb-tag--accent']}
									type="button"
									aria-pressed={active}
									onclick={() => toggleConflict(env, index, otherName)}
								>
									{otherName}
								</button>
							{/each}
						</div>
						<span class="cb-field-help">{t.varConflictsHelp}</span>
					</div>
				{/if}
			{/if}
			<div class="switches">
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={spec.secret}
					onclick={() => (spec.secret = !spec.secret)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.varSecret}</span>
				</button>
				<button
					class="cb-toggle"
					type="button"
					role="switch"
					aria-checked={spec.required}
					onclick={() => (spec.required = !spec.required)}
				>
					<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
					<span class="cb-toggle-text">{t.varRequired}</span>
				</button>
				<Button variant="ghost-danger" size="sm" onclick={() => removeEnvSpec(env, index)}>
					{t.removeVariable}
				</Button>
			</div>
		</fieldset>
	{/each}
	<div>
		<Button size="sm" onclick={() => env.push(emptyEnvSpec())}>{t.addVariable}</Button>
	</div>
</div>

<style>
	.pair {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
		gap: var(--space-4);
	}
	.variable {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		min-width: 0;
		margin: var(--space-2) 0;
		padding: var(--space-4);
		border: var(--bw) solid var(--border);
	}
	.switches {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-4);
	}
	/* Cobalt sizes this for ON and OFF; these are longer words. */
	.switches .cb-toggle-text {
		width: auto;
	}
	.conflict-list {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	.conflict-btn {
		height: var(--ctl-sm);
		padding: 0 var(--space-3);
		background: var(--input-bg);
		cursor: pointer;
	}
	.conflict-btn[aria-pressed='true'] {
		background: var(--accent-weak);
	}
</style>
