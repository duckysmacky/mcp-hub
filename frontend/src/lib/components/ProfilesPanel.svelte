<script lang="ts">
	import { api, messageOf } from '#lib/api/client.ts';
	import type { Profile } from '#lib/api/types.ts';
	import Banner from '#lib/components/Banner.svelte';
	import Button from '#lib/components/Button.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import { i18n } from '#lib/i18n/index.svelte.ts';
	import { toasts } from '#lib/toasts.svelte.ts';

	const MAX_PROFILES = 10;
	const CONNECTION_TONES = {
		not_connected: 'muted',
		connected: 'ok',
		reconnect_required: 'warn'
	} as const;

	let {
		instanceId,
		slug,
		profiles,
		fallbackProfileId,
		onchange
	}: {
		instanceId: number;
		slug: string;
		profiles: Profile[];
		fallbackProfileId: number | null;
		onchange: (selectProfileId?: number) => Promise<void>;
	} = $props();

	const t = $derived(i18n.t.profiles);
	const isMulti = $derived(profiles.length > 1);
	const canAdd = $derived(profiles.length < MAX_PROFILES);

	let adding = $state(false);
	let currentName = $state('');
	let newName = $state('');
	let addError = $state('');
	let addBusy = $state(false);

	let renamingId = $state<number | null>(null);
	let renameValue = $state('');
	let renameError = $state('');
	let renameBusy = $state(false);

	let removing = $state<Profile | null>(null);
	let removeBusy = $state(false);

	let fallbackBusy = $state(false);

	function openAdd() {
		const first = profiles[0];
		currentName = first && first.label !== 'Default' ? first.label : '';
		newName = '';
		addError = '';
		adding = true;
	}

	function cancelAdd() {
		adding = false;
		addError = '';
	}

	async function submitAdd(event: SubmitEvent) {
		event.preventDefault();
		addError = '';

		const trimmedNew = newName.trim();
		const trimmedCurrent = currentName.trim();
		if (!isMulti && !trimmedCurrent) {
			addError = t.nameRequired;
			return;
		}
		if (!trimmedNew) {
			addError = t.nameRequired;
			return;
		}
		if (!isMulti && trimmedCurrent.toLowerCase() === trimmedNew.toLowerCase()) {
			addError = t.sameNames;
			return;
		}

		addBusy = true;
		try {
			const first = profiles[0];
			if (!isMulti && first && trimmedCurrent !== first.label) {
				await api.patch(`/instances/${instanceId}/profiles/${first.id}`, {
					label: trimmedCurrent
				});
			}
			const created = await api.post<Profile>(`/instances/${instanceId}/profiles`, {
				label: trimmedNew
			});
			adding = false;
			await onchange(created.id);
			toasts.show('ok', t.added(created.label));
		} catch (failure) {
			addError = messageOf(failure);
		} finally {
			addBusy = false;
		}
	}

	function openRename(profile: Profile) {
		renamingId = profile.id;
		renameValue = profile.label;
		renameError = '';
	}

	function cancelRename() {
		renamingId = null;
		renameError = '';
	}

	async function submitRename(event: SubmitEvent, profile: Profile) {
		event.preventDefault();
		renameError = '';
		const trimmed = renameValue.trim();
		if (!trimmed) {
			renameError = t.nameRequired;
			return;
		}
		if (trimmed === profile.label) {
			renamingId = null;
			return;
		}
		renameBusy = true;
		try {
			const updated = await api.patch<Profile>(`/instances/${instanceId}/profiles/${profile.id}`, {
				label: trimmed
			});
			renamingId = null;
			await onchange();
			toasts.show('ok', t.renamed(updated.label));
		} catch (failure) {
			renameError = messageOf(failure);
		} finally {
			renameBusy = false;
		}
	}

	async function confirmRemove(profile: Profile) {
		removing = null;
		removeBusy = true;
		try {
			await api.delete(`/instances/${instanceId}/profiles/${profile.id}`);
			await onchange();
			toasts.show('ok', t.removed(profile.label));
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			removeBusy = false;
		}
	}

	async function updateFallback(event: Event) {
		const raw = (event.currentTarget as HTMLSelectElement).value;
		const next = raw === '' ? null : Number(raw);
		fallbackBusy = true;
		try {
			await api.patch(`/instances/${instanceId}`, { fallback_profile_id: next });
			await onchange();
			toasts.show('ok', t.fallbackSaved);
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			fallbackBusy = false;
		}
	}
</script>

<section class="cb-panel">
	<div class="cb-panel-head">
		<h2 class="cb-label">{t.heading}</h2>
		<div class="head-end">
			{#if isMulti}
				<span class="cb-hint">{t.count(profiles.length, MAX_PROFILES)}</span>
			{/if}
			{#if canAdd && !adding}
				<Button size="sm" onclick={openAdd}>{t.add}</Button>
			{/if}
		</div>
	</div>

	{#if !isMulti && !adding}
		<p class="cb-panel-body cb-field-help">{t.singleHelp}</p>
	{/if}

	{#if isMulti}
		<div class="cb-rows">
			{#each profiles as profile (profile.id)}
				{#if renamingId === profile.id}
					<form class="cb-row edit-row" onsubmit={(event) => submitRename(event, profile)}>
						<div class="edit-field">
							<label class="cb-sr-only" for="rename-profile-{profile.id}">{t.rename}</label>
							<input
								id="rename-profile-{profile.id}"
								class="cb-input"
								type="text"
								maxlength="40"
								bind:value={renameValue}
								aria-invalid={renameError ? 'true' : undefined}
								aria-describedby={renameError ? `rename-error-${profile.id}` : undefined}
							/>
							{#if renameError}
								<span id="rename-error-{profile.id}" class="cb-field-err">{renameError}</span>
							{/if}
						</div>
						<div class="row-actions">
							<Button type="submit" size="sm" busy={renameBusy}>
								{renameBusy ? t.saving : t.save}
							</Button>
							<Button variant="ghost" size="sm" onclick={cancelRename}>
								{i18n.t.common.cancel}
							</Button>
						</div>
					</form>
				{:else}
					<div class="cb-row">
						<div class="profile-info">
							<strong class="profile-name">{profile.label}</strong>
							{#if profile.connection}
								<span
									class={[
										'state',
										'cb-state',
										`cb-state--${CONNECTION_TONES[profile.connection.state]}`
									]}
								>
									{i18n.t.remote.state[profile.connection.state]}
								</span>
							{:else if profile.missing_required.length > 0}
								<span class="cb-tag cb-tag--warn">{t.missingValues}</span>
							{/if}
						</div>
						<div class="row-actions">
							<Button size="sm" onclick={() => openRename(profile)}>{t.rename}</Button>
							<Button
								variant="ghost-danger"
								size="sm"
								disabled={removeBusy}
								onclick={() => (removing = profile)}
							>
								{t.remove}
							</Button>
						</div>
					</div>
				{/if}
			{/each}
		</div>
	{/if}

	{#if adding}
		<form class={['add-form', isMulti && 'after-rows']} onsubmit={submitAdd}>
			{#if !isMulti}
				<Banner tone="info" tag={t.limitsTag}>{t.limitsBody}</Banner>
				<div class="cb-field">
					<label class="cb-label" for="profile-current-name">{t.currentName}</label>
					<input
						id="profile-current-name"
						class="cb-input"
						type="text"
						maxlength="40"
						placeholder={t.currentPlaceholder}
						bind:value={currentName}
						aria-invalid={addError ? 'true' : undefined}
						aria-describedby={addError ? 'profile-add-error' : 'profile-add-help'}
					/>
				</div>
			{:else}
				<p class="cb-field-help">{t.addedNote}</p>
			{/if}
			<div class="cb-field">
				<label class="cb-label" for="profile-new-name">{t.newName}</label>
				<input
					id="profile-new-name"
					class="cb-input"
					type="text"
					maxlength="40"
					placeholder={t.newPlaceholder}
					bind:value={newName}
					aria-invalid={addError ? 'true' : undefined}
					aria-describedby={addError ? 'profile-add-error' : 'profile-add-help'}
				/>
				<span id="profile-add-help" class="cb-field-help">{t.labelHelp}</span>
				{#if addError}
					<span id="profile-add-error" class="cb-field-err">{addError}</span>
				{/if}
			</div>
			<div class="form-actions">
				<Button type="submit" busy={addBusy}>{addBusy ? t.adding : t.add}</Button>
				<Button variant="ghost" onclick={cancelAdd}>{i18n.t.common.cancel}</Button>
			</div>
		</form>
	{/if}

	{#if isMulti}
		<div class="fallback">
			<div class="cb-field">
				<label class="cb-label" for="fallback-profile">{t.fallbackLabel}</label>
				<div class="cb-select-wrap">
					<select
						id="fallback-profile"
						class="cb-select"
						value={fallbackProfileId === null ? '' : String(fallbackProfileId)}
						disabled={fallbackBusy}
						onchange={updateFallback}
					>
						<option value="">{t.fallbackAsk}</option>
						{#each profiles as profile (profile.id)}
							<option value={String(profile.id)}>{t.fallbackUse(profile.label)}</option>
						{/each}
					</select>
					<svg class="cb-select-chev" width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
						<path d="M2 4l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" />
					</svg>
				</div>
				<span class="cb-field-help">{t.fallbackHelp}</span>
			</div>
		</div>
	{/if}
</section>

{#if removing}
	{@const target = removing}
	<ConfirmDialog
		context={i18n.t.common.instanceContext(slug)}
		title={t.removeTitle(target.label)}
		detail={t.removeDetail}
		action={t.removeAction}
		onconfirm={() => confirmRemove(target)}
		oncancel={() => (removing = null)}
	/>
{/if}

<style>
	.head-end {
		display: flex;
		align-items: center;
		gap: var(--space-3);
	}
	.profile-info {
		flex: 1 1 180px;
		min-width: 0;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-3);
	}
	.profile-name {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.state {
		font-size: 11px;
	}
	.row-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	.edit-row {
		align-items: flex-start;
	}
	.edit-field {
		flex: 1 1 200px;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}
	.add-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-5);
	}
	.after-rows {
		border-top: var(--bw) solid var(--border);
	}
	.form-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	.fallback {
		padding: var(--space-5);
		border-top: var(--bw) solid var(--border);
	}
	@media (max-width: 639px) {
		.add-form,
		.fallback {
			padding: var(--space-4);
		}
	}
</style>
