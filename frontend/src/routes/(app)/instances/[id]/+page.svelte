<script lang="ts">
	import { api, messageOf } from '#lib/api/client.ts';
	import type { CustomLocal, InstanceStatus, ToolStatus } from '#lib/api/types.ts';
	import Banner from '#lib/components/Banner.svelte';
	import Button from '#lib/components/Button.svelte';
	import ClientGuides from '#lib/components/ClientGuides.svelte';
	import CodeBlock from '#lib/components/CodeBlock.svelte';
	import ConnectionPanel from '#lib/components/ConnectionPanel.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import CustomServerPanel from '#lib/components/CustomServerPanel.svelte';
	import EnvVars from '#lib/components/EnvVars.svelte';
	import LogPanel from '#lib/components/LogPanel.svelte';
	import ProfilesPanel from '#lib/components/ProfilesPanel.svelte';
	import SegmentedControl from '#lib/components/SegmentedControl.svelte';
	import SlugField from '#lib/components/SlugField.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { i18n } from '#lib/i18n/index.svelte.ts';
	import ToolFilter from '#lib/components/ToolFilter.svelte';
	import { loginKind } from '#lib/custom-server.ts';
	import { failedExit, missingRequiredValues, statusLabel } from '#lib/status.ts';
	import { toasts } from '#lib/toasts.svelte.ts';
	import { goto, invalidateAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { PageProps } from './$types';

	const STATUS_POLL_MS = 5000;

	type Action =
		'start' | 'stop' | 'restart' | 'delete' | 'rename' | 'definition' | 'connect' | 'disconnect';
	type Confirmation = {
		name: Action;
		title: string;
		detail: string;
		action: string;
		variant?: 'danger' | 'secondary';
		run: () => Promise<void>;
	};

	let { data }: PageProps = $props();

	const t = $derived(i18n.t.instance);
	const instance = $derived(data.instance);
	const server = $derived(data.servers.find((candidate) => candidate.id === instance.server_id));
	const path = $derived(`/instances/${instance.id}`);
	const specs = $derived(instance.custom?.env ?? server?.env ?? []);
	const isRemote = $derived((instance.type ?? instance.custom?.type) === 'remote');
	const isMultiProfile = $derived(instance.profiles.length > 1);

	let selectedProfileKey = $state('');
	const selectedProfile = $derived(
		instance.profiles.find((profile) => String(profile.id) === selectedProfileKey) ??
			instance.profiles[0]
	);
	$effect(() => {
		if (selectedProfile && String(selectedProfile.id) !== selectedProfileKey) {
			selectedProfileKey = String(selectedProfile.id);
		}
	});
	const profileOptions = $derived(
		instance.profiles.map((profile) => ({ value: String(profile.id), label: profile.label }))
	);
	const cannotStart = $derived(
		instance.needs_attention === 'server_removed' ||
			instance.needs_attention === 'server_disabled' ||
			instance.needs_attention === 'custom_disabled'
	);
	const hasProfileCredentials = $derived(
		Boolean(selectedProfile?.connection && !cannotStart) ||
			specs.length > 0 ||
			instance.profiles.some((profile) => profile.env.length > 0)
	);
	const blockingMissing = $derived(missingRequiredValues(instance.profiles));

	let status = $derived<InstanceStatus>(data.status);
	const label = $derived(statusLabel(status, blockingMissing));
	const lastFailure = $derived(failedExit(status));

	let tools = $derived<ToolStatus[]>(data.tools);
	let slug = $derived(instance.slug);
	let settingsError = $state('');

	let confirmation = $state.raw<Confirmation | null>(null);
	let pendingAction = $state<Action | null>(null);

	// Polls while this page is open and visible. Background tabs stay quiet.
	$effect(() => {
		const id = instance.id;
		const timer = setInterval(async () => {
			if (document.visibilityState !== 'visible') {
				return;
			}
			try {
				status = await api.get<InstanceStatus>(`/instances/${id}/status`);
				// Only while empty: once listed, the filter owns its own state.
				if (tools.length === 0) {
					tools = await api.get<ToolStatus[]>(`/instances/${id}/tools`);
				}
			} catch {
				// The next tick tries again; a lost session is already redirected by the client.
			}
		}, STATUS_POLL_MS);
		return () => clearInterval(timer);
	});

	async function act(name: Action, action: () => Promise<void>) {
		confirmation = null;
		pendingAction = name;
		try {
			await action();
			await invalidateAll();
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			pendingAction = null;
		}
	}

	const liveNote = $derived(status.live_processes > 0 ? t.liveNote(status.live_processes) : '');

	const start = () => act('start', () => api.post(`${path}/start`));

	const connect = () => {
		if (!selectedProfile) return;
		const profileId = selectedProfile.id;
		return act('connect', async () => {
			const { authorize_url } = await api.post<{ authorize_url: string }>(
				`${path}/connect?profile=${profileId}`
			);
			// This leaves the site on purpose, for the service's own login page.
			window.location.assign(authorize_url);
			// Stays busy until the browser has left.
			await new Promise(() => {});
		});
	};

	function askToDisconnect() {
		if (!selectedProfile) return;
		const profileId = selectedProfile.id;
		const otherConnected = instance.profiles.some(
			(profile) => profile.id !== profileId && profile.connection?.state === 'connected'
		);
		confirmation = {
			name: 'disconnect',
			title: i18n.t.remote.disconnectTitle,
			detail: otherConnected
				? i18n.t.remote.disconnectProfileDetail
				: i18n.t.remote.disconnectDetail,
			action: i18n.t.remote.disconnect,
			run: async () => {
				await api.delete(`${path}/connection?profile=${profileId}`);
				toasts.show('ok', i18n.t.remote.disconnected);
			}
		};
	}

	async function onProfilesChange(selectProfileId?: number) {
		await invalidateAll();
		if (selectProfileId !== undefined) {
			selectedProfileKey = String(selectProfileId);
		}
	}

	function askToStop() {
		confirmation = {
			name: 'stop',
			title: t.stopTitle,
			detail: `${liveNote}${t.stopDetail}`,
			action: t.stopAction,
			run: () => api.post(`${path}/stop`)
		};
	}

	function askToRestart() {
		confirmation = {
			name: 'restart',
			title: t.restartTitle,
			detail: `${liveNote}${t.restartDetail}`,
			action: t.restartAction,
			variant: 'secondary',
			run: async () => {
				await api.post(`${path}/restart`);
				toasts.show('ok', t.restarted(instance.slug));
			}
		};
	}

	function askToDelete() {
		confirmation = {
			name: 'delete',
			title: t.deleteTitle,
			detail: t.deleteDetail,
			action: t.deleteHeading,
			run: async () => {
				await api.delete(path);
				toasts.show('ok', t.deleted(instance.slug));
				await goto(resolve('/(app)/instances'));
			}
		};
	}

	async function rename() {
		settingsError = '';
		try {
			await api.patch(path, { slug });
			toasts.show('ok', t.settingsSaved);
		} catch (failure) {
			settingsError = messageOf(failure);
		}
	}

	function askToSaveDefinition(custom: CustomLocal) {
		confirmation = {
			name: 'definition',
			title: i18n.t.custom.saveTitle,
			detail: `${liveNote}${i18n.t.custom.saveDetail}`,
			action: i18n.t.custom.save,
			variant: 'secondary',
			run: async () => {
				await api.patch(path, { custom });
				toasts.show('ok', i18n.t.custom.saved);
			}
		};
	}

	function askToRename(event: SubmitEvent) {
		event.preventDefault();
		confirmation = {
			name: 'rename',
			title: t.renameTitle(slug),
			detail: t.renameDetail,
			action: t.rename,
			variant: 'secondary',
			run: rename
		};
	}
</script>

<!-- Going back from the service's login page can restore this one as it was left. -->
<svelte:window onpageshow={(event) => event.persisted && (pendingAction = null)} />

<svelte:head>
	<title>{instance.slug} - MCP Hub</title>
</svelte:head>

<div class="cb-crumbs">
	<a href={resolve('/(app)/instances')}>{i18n.t.instances.crumb}</a> /
	<span class="crumb-here">{instance.slug}</span>
</div>

<div class="cb-page-head">
	<div>
		<span class="cb-label">{t.label}</span>
		<h1 class="cb-page-title">{instance.slug}</h1>
		<div class="cb-meta">
			<span>{instance.custom ? t.metaCustom : t.metaCatalog(instance.server_id)}</span>
			{#if instance.remote_url}
				<span class="cb-meta-sep">|</span>
				<span>{i18n.t.remote.meta(new URL(instance.remote_url).host)}</span>
			{/if}
			{#if status.mode}
				<span class="cb-meta-sep">|</span>
				<span>{t.metaMode(status.mode)}</span>
			{/if}
			{#if status.runtime}
				<span class="cb-meta-sep">|</span>
				<span>{t.metaRuntime(status.runtime)}</span>
			{/if}
		</div>
	</div>
	<div class="cb-actions">
		<StatusBadge status={label} />
		{#if !cannotStart}
			{#if status.enabled}
				{#if !isRemote}
					<Button busy={pendingAction === 'restart'} onclick={askToRestart}>
						{pendingAction === 'restart' ? t.restarting : t.restart}
					</Button>
				{/if}
				<Button variant="danger" busy={pendingAction === 'stop'} onclick={askToStop}>
					{pendingAction === 'stop' ? t.stopping : t.stop}
				</Button>
			{:else}
				<Button busy={pendingAction === 'start'} onclick={start}>
					{pendingAction === 'start' ? t.starting : t.start}
				</Button>
			{/if}
		{/if}
	</div>
</div>

{#if instance.needs_attention === 'server_removed'}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{t.serverRemovedLead}</strong>
		{t.serverRemovedBody}
	</Banner>
{:else if instance.needs_attention === 'server_disabled'}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{t.serverDisabledLead}</strong>
		{t.serverDisabledBody}
	</Banner>
{:else if instance.needs_attention === 'custom_disabled'}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{isRemote ? t.customRemoteDisabledLead : t.customDisabledLead}</strong>
		{t.customDisabledBody}
	</Banner>
{:else if instance.needs_attention === 'secrets_reset'}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{t.secretsResetLead}</strong>
		{t.secretsResetBody}
	</Banner>
{:else if instance.needs_attention === 'reconnect_required'}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{i18n.t.remote.reconnectLead}</strong>
		{i18n.t.remote.reconnectBody}
	</Banner>
{/if}

{#if blockingMissing.length > 0 && !cannotStart}
	<Banner tone="warn" tag={t.needsAttention}>
		<strong>{t.missingLead}</strong>
		{t.missingBody(blockingMissing.join(', '))}
	</Banner>
{/if}

<div class="cb-cols">
	<div class="cb-col-main">
		<section class="cb-panel">
			<div class="cb-panel-head">
				<h2 class="cb-label">{t.connection}</h2>
				<span class="cb-hint">OAuth 2.1</span>
			</div>
			<div class="cb-panel-body">
				<CodeBlock value={instance.url} name={t.connectionUrl} />
			</div>
			<ClientGuides slug={instance.slug} url={instance.url} />
		</section>

		{#if !cannotStart}
			<ProfilesPanel
				instanceId={instance.id}
				slug={instance.slug}
				profiles={instance.profiles}
				fallbackProfileId={instance.fallback_profile_id}
				onchange={onProfilesChange}
			/>
		{/if}

		{#if isMultiProfile && hasProfileCredentials}
			<div class="profile-switcher">
				<SegmentedControl
					label={i18n.t.profiles.switcherLabel}
					name="active-profile"
					options={profileOptions}
					bind:value={selectedProfileKey}
				/>
			</div>
		{/if}

		{#if selectedProfile}
			{#if selectedProfile.connection && !cannotStart}
				<ConnectionPanel
					connection={selectedProfile.connection}
					profileLabel={isMultiProfile ? selectedProfile.label : undefined}
					isConnecting={pendingAction === 'connect'}
					isDisconnecting={pendingAction === 'disconnect'}
					onconnect={connect}
					ondisconnect={askToDisconnect}
				/>
			{/if}

			{#if specs.length > 0 || selectedProfile.env.length > 0}
				{#key selectedProfile.id}
					<EnvVars
						instanceId={instance.id}
						profileId={selectedProfile.id}
						profileLabel={isMultiProfile ? selectedProfile.label : undefined}
						slug={instance.slug}
						env={selectedProfile.env}
						{specs}
						{isRemote}
						missingRequired={selectedProfile.missing_required}
						liveProcesses={status.live_processes}
						onchange={invalidateAll}
						onrestart={askToRestart}
					/>
				{/key}
			{/if}
		{/if}

		{#if instance.custom?.type === 'local' && !cannotStart}
			{#key JSON.stringify(instance.custom)}
				<CustomServerPanel
					custom={instance.custom}
					busy={pendingAction === 'definition'}
					onsave={askToSaveDefinition}
				/>
			{/key}
		{/if}

		<ToolFilter instanceId={instance.id} {tools} />

		<form class="cb-panel" onsubmit={askToRename}>
			<div class="cb-panel-head">
				<h2 class="cb-label">{t.settings}</h2>
			</div>
			<div class="fields">
				<SlugField id="settings-slug" bind:value={slug} error={settingsError} />
			</div>
			<div class="cb-panel-foot">
				<Button type="submit" disabled={slug === instance.slug}>{t.saveSettings}</Button>
			</div>
		</form>

		<section class="cb-panel">
			<div class="cb-panel-head">
				<h2 class="cb-label">{t.deleteHeading}</h2>
			</div>
			<div class="cb-panel-body delete">
				<p>{t.deleteBody}</p>
				<Button variant="danger" busy={pendingAction === 'delete'} onclick={askToDelete}>
					{pendingAction === 'delete' ? t.deleting : t.deleteHeading}
				</Button>
			</div>
		</section>
	</div>

	<div class="cb-col-side">
		<section class="cb-panel">
			<div class="cb-panel-head">
				<h2 class="cb-label">{t.statusPanel}</h2>
				<span class="cb-live">{t.live}</span>
			</div>
			<dl class="cb-kv-list">
				<div class="cb-kv">
					<dt>{t.kvStatus}</dt>
					<dd><StatusBadge status={label} /></dd>
				</div>
				{#if isMultiProfile}
					<div class="cb-kv">
						<dt>{t.kvProfiles}</dt>
						<dd>{instance.profiles.length}</dd>
					</div>
				{/if}
				{#if isRemote}
					<div class="cb-kv">
						<dt>{i18n.t.remote.kvAddress}</dt>
						<dd>{instance.remote_url ?? '-'}</dd>
					</div>
					<div class="cb-kv">
						<dt>{i18n.t.remote.loginLabel}</dt>
						<dd>{i18n.t.remote.login[loginKind(instance.auth, specs)]}</dd>
					</div>
				{:else}
					<div class="cb-kv">
						<dt>{t.kvMode}</dt>
						<dd>{status.mode ?? '-'}</dd>
					</div>
					<div class="cb-kv">
						<dt>{t.kvRuntime}</dt>
						<dd>{status.runtime ?? '-'}</dd>
					</div>
					<div class="cb-kv">
						<dt>{t.kvPackage}</dt>
						<dd>{instance.package ?? '-'}</dd>
					</div>
					<div class="cb-kv">
						<dt>{t.kvProcesses}</dt>
						<dd>{t.liveCount(status.live_processes)}</dd>
					</div>
					<div class={['cb-kv', lastFailure && 'cb-kv--err']}>
						<dt>{t.kvLastExit}</dt>
						<dd>{status.last_exit ?? '-'}</dd>
					</div>
				{/if}
			</dl>
		</section>

		{#if !isRemote}
			<LogPanel output={status.output_tail} />
		{/if}
	</div>
</div>

{#if confirmation}
	{@const current = confirmation}
	<ConfirmDialog
		context={i18n.t.common.instanceContext(instance.slug)}
		title={current.title}
		detail={current.detail}
		action={current.action}
		variant={current.variant}
		onconfirm={() => act(current.name, current.run)}
		oncancel={() => (confirmation = null)}
	/>
{/if}

<style>
	.crumb-here {
		color: var(--text);
	}
	.profile-switcher {
		display: flex;
		flex-wrap: wrap;
	}
	.fields {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
		padding: var(--space-5);
	}
	.delete {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-4);
		font-size: 12px;
		line-height: 18px;
		color: var(--text-2);
	}
</style>
