<script lang="ts">
	import { api, messageOf } from '#lib/api/client.ts';
	import type { AdminCatalogServer } from '#lib/api/types.ts';
	import Banner from '#lib/components/Banner.svelte';
	import Button from '#lib/components/Button.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import CustomServerForm from '#lib/components/CustomServerForm.svelte';
	import { definitionOf, draftOf, emptyDraft, type CustomServerDraft } from '#lib/custom-server.ts';
	import { i18n } from '#lib/i18n/index.svelte.ts';
	import { toasts } from '#lib/toasts.svelte.ts';
	import { invalidateAll } from '$app/navigation';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const t = $derived(i18n.t.adminCatalog);

	type EditorState =
		| { mode: 'create'; id: string; enabled: boolean; draft: CustomServerDraft }
		| { mode: 'edit'; id: string; enabled: boolean; draft: CustomServerDraft };

	let editor = $state<EditorState | null>(null);
	let saving = $state(false);
	let saveError = $state('');

	let pendingAction = $state<
		| { kind: 'delete'; server: AdminCatalogServer }
		| { kind: 'reinstall'; server: AdminCatalogServer }
		| null
	>(null);
	let busyServerId = $state<string | null>(null);

	function startCreate() {
		saveError = '';
		editor = {
			mode: 'create',
			id: '',
			enabled: true,
			draft: emptyDraft()
		};
	}

	function startEdit(server: AdminCatalogServer) {
		saveError = '';
		editor = {
			mode: 'edit',
			id: server.id,
			enabled: server.enabled,
			draft: draftOf({
				mode: server.mode,
				runtime: server.runtime,
				package: server.package,
				bin: server.bin,
				bin_args: server.bin_args,
				env: server.env,
				http: server.http
			})
		};
	}

	function cancelEdit() {
		editor = null;
		saveError = '';
	}

	async function saveServer(event: SubmitEvent) {
		event.preventDefault();
		if (!editor) return;
		saving = true;
		saveError = '';
		try {
			const definition = definitionOf($state.snapshot(editor.draft));
			const targetId = editor.id.trim();
			if (editor.mode === 'create') {
				await api.post<AdminCatalogServer>('/admin/catalog/servers', {
					id: targetId,
					enabled: editor.enabled,
					...definition
				});
			} else {
				await api.put<AdminCatalogServer>(
					`/admin/catalog/servers/${encodeURIComponent(targetId)}`,
					{
						enabled: editor.enabled,
						...definition
					}
				);
			}
			await invalidateAll();
			editor = null;
			toasts.show('ok', t.saved(targetId));
		} catch (failure) {
			saveError = messageOf(failure);
		} finally {
			saving = false;
		}
	}

	async function reinstallServer(server: AdminCatalogServer) {
		pendingAction = null;
		busyServerId = server.id;
		try {
			await api.post(`/admin/catalog/servers/${encodeURIComponent(server.id)}/reinstall`);
			await invalidateAll();
			toasts.show('ok', t.reinstalled(server.id));
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			busyServerId = null;
		}
	}

	async function deleteServer(server: AdminCatalogServer) {
		pendingAction = null;
		busyServerId = server.id;
		try {
			await api.delete(`/admin/catalog/servers/${encodeURIComponent(server.id)}`);
			await invalidateAll();
			if (editor?.mode === 'edit' && editor.id === server.id) {
				editor = null;
			}
			toasts.show('ok', t.deleted(server.id));
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			busyServerId = null;
		}
	}
</script>

<svelte:head>
	<title>{t.pageTitle}</title>
</svelte:head>

<div class="cb-page-head">
	<div>
		<h1 class="cb-page-title">{t.title}</h1>
		<div class="cb-meta">{data.catalog.catalog_path}</div>
	</div>
	{#if !editor && data.catalog.writable}
		<Button variant="primary" onclick={startCreate}>{t.addServer}</Button>
	{/if}
</div>

{#if !data.catalog.writable}
	<Banner tone="warn" tag={t.readOnlyTag}>{t.readOnlyBody(data.catalog.catalog_path)}</Banner>
{/if}

{#if editor}
	<form class="cb-panel editor-panel" onsubmit={saveServer}>
		<div class="cb-panel-head">
			<h2 class="cb-label">
				{editor.mode === 'create' ? t.newServerHeading : t.editServerHeading(editor.id)}
			</h2>
			<Button variant="ghost" size="sm" onclick={cancelEdit}>{i18n.t.common.cancel}</Button>
		</div>
		<div class="cb-panel-body editor-body">
			<div class="editor-top">
				<div class="cb-field">
					<label class="cb-label" for="catalog-server-id">{t.serverId}</label>
					<input
						class="cb-input"
						id="catalog-server-id"
						bind:value={
							() => editor?.id ?? '',
							(typed) => {
								if (editor && editor.mode === 'create') {
									editor.id = typed.toLowerCase();
								}
							}
						}
						disabled={editor.mode === 'edit'}
						autocapitalize="none"
						autocomplete="off"
						spellcheck="false"
						maxlength="32"
						pattern="[a-z0-9][a-z0-9\-]*"
						required
						aria-describedby="catalog-server-id-help"
					/>
					<span class="cb-field-help" id="catalog-server-id-help">{t.serverIdHelp}</span>
				</div>
				<div class="cb-field enabled-field">
					<span class="cb-label">{t.enabledLabel}</span>
					<button
						class="cb-toggle"
						type="button"
						role="switch"
						aria-checked={editor.enabled}
						onclick={() => {
							if (editor) editor.enabled = !editor.enabled;
						}}
					>
						<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
						<span class="cb-toggle-text">
							{editor.enabled ? i18n.t.tools.on : i18n.t.tools.off}
						</span>
					</button>
					<span class="cb-field-help">{t.enabledHelp}</span>
				</div>
			</div>

			<CustomServerForm idPrefix="catalog" bind:draft={editor.draft} />

			{#if saveError}
				<p class="cb-field-error" role="alert">{saveError}</p>
			{/if}
		</div>
		<div class="cb-panel-foot">
			<Button type="submit" variant="primary" busy={saving}>
				{saving ? t.savingAndLocking : t.saveAndLock}
			</Button>
			<Button variant="ghost" onclick={cancelEdit}>{i18n.t.common.cancel}</Button>
		</div>
	</form>
{:else if data.catalog.servers.length === 0}
	<div class="cb-empty">
		<span class="cb-empty-mark">{t.emptyMark}</span>
		<h2 class="cb-empty-title">{t.emptyTitle}</h2>
		<p class="cb-empty-body">{t.emptyBody}</p>
		{#if data.catalog.writable}
			<Button variant="primary" onclick={startCreate}>{t.addServer}</Button>
		{/if}
	</div>
{:else}
	<section class="cb-panel">
		<div class="cb-rows">
			{#each data.catalog.servers as server (server.id)}
				{@const busy = busyServerId === server.id}
				<div class="cb-row server-row">
					<div class="server-main">
						<div class="server-title">
							<strong>{server.id}</strong>
							<span class={['cb-badge', server.enabled ? 'cb-badge--ok' : 'cb-badge--idle']}>
								[ {server.enabled ? t.statusEnabled : t.statusDisabled} ]
							</span>
							{#if server.enabled}
								<span class={['cb-tag', server.locked ? '' : 'cb-tag--warn']}>
									{server.locked ? t.lockedTag : t.unlockedTag}
								</span>
							{/if}
						</div>
						<div class="cb-meta">
							<span>{server.mode}</span>
							<span class="cb-meta-sep">/</span>
							<span>{server.runtime}</span>
							<span class="cb-meta-sep">/</span>
							<span class="pkg">{server.package}</span>
							<span class="cb-meta-sep">/</span>
							<span>{t.instancesCount(server.instance_count)}</span>
						</div>
					</div>
					{#if data.catalog.writable}
						<div class="cb-actions">
							<Button variant="ghost" size="sm" {busy} onclick={() => startEdit(server)}>
								{t.edit}
							</Button>
							{#if server.enabled}
								<Button
									variant="ghost"
									size="sm"
									{busy}
									onclick={() => (pendingAction = { kind: 'reinstall', server })}
								>
									{busy ? t.reinstalling : t.reinstall}
								</Button>
							{/if}
							<Button
								variant="ghost-danger"
								size="sm"
								{busy}
								onclick={() => (pendingAction = { kind: 'delete', server })}
							>
								{t.delete}
							</Button>
						</div>
					{/if}
				</div>
			{/each}
		</div>
	</section>
{/if}

{#if pendingAction}
	{@const current = pendingAction}
	{#if current.kind === 'reinstall'}
		<ConfirmDialog
			context={t.title}
			title={t.reinstallTitle(current.server.id)}
			detail={t.reinstallDetail(current.server.instance_count)}
			action={t.reinstall}
			variant="secondary"
			onconfirm={() => reinstallServer(current.server)}
			oncancel={() => (pendingAction = null)}
		/>
	{:else}
		<ConfirmDialog
			context={t.title}
			title={t.deleteTitle(current.server.id)}
			detail={t.deleteDetail(current.server.instance_count)}
			action={t.delete}
			onconfirm={() => deleteServer(current.server)}
			oncancel={() => (pendingAction = null)}
		/>
	{/if}
{/if}

<style>
	.editor-panel {
		max-width: 820px;
	}
	.editor-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
	}
	.editor-top {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
		gap: var(--space-4);
	}
	.enabled-field {
		align-items: flex-start;
	}
	.server-row {
		justify-content: space-between;
		padding-block: var(--space-3);
	}
	.server-main {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-width: 0;
		flex: 1 1 320px;
	}
	.server-title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}
	.pkg {
		overflow-wrap: anywhere;
	}
</style>
