<script lang="ts">
	import { api, messageOf } from '#lib/api/client.ts';
	import type {
		AdminInvite,
		AdminUser,
		CreatedInvite,
		ResetPasswordResult
	} from '#lib/api/types.ts';
	import Banner from '#lib/components/Banner.svelte';
	import Button from '#lib/components/Button.svelte';
	import CodeBlock from '#lib/components/CodeBlock.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import { i18n } from '#lib/i18n/index.svelte.ts';
	import { toasts } from '#lib/toasts.svelte.ts';
	import { invalidateAll } from '$app/navigation';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const t = $derived(i18n.t.adminUsers);
	const canManageAdmins = $derived(data.user?.admin_capabilities.manage_admins ?? false);

	type PendingAction =
		| { kind: 'promote'; user: AdminUser }
		| { kind: 'demote'; user: AdminUser }
		| { kind: 'disable'; user: AdminUser }
		| { kind: 'reset'; user: AdminUser }
		| { kind: 'revoke-invite'; invite: AdminInvite };

	let confirm = $state.raw<PendingAction | null>(null);
	let busyUserId = $state<number | null>(null);
	let busyInviteId = $state<number | null>(null);

	let resetResult = $state<{ username: string; password: string } | null>(null);
	let createdInvite = $state<CreatedInvite | null>(null);

	let inviteDays = $state('7');
	let inviteNote = $state('');
	let inviteAdmin = $state(false);
	let creatingInvite = $state(false);
	let inviteError = $state('');

	function isExpired(iso: string): boolean {
		return new Date(iso).getTime() <= Date.now();
	}

	async function runUserAction(
		user: AdminUser,
		action: 'promote' | 'demote' | 'disable' | 'enable' | 'reset'
	) {
		confirm = null;
		busyUserId = user.id;
		try {
			if (action === 'promote') {
				await api.post(`/admin/users/${user.id}/promote`);
				toasts.show('ok', t.promoted(user.username));
			} else if (action === 'demote') {
				await api.post(`/admin/users/${user.id}/demote`);
				toasts.show('ok', t.demoted(user.username));
			} else if (action === 'disable') {
				await api.post(`/admin/users/${user.id}/disable`);
				toasts.show('ok', t.disabled(user.username));
			} else if (action === 'enable') {
				await api.post(`/admin/users/${user.id}/enable`);
				toasts.show('ok', t.enabled(user.username));
			} else {
				const result = await api.post<ResetPasswordResult>(
					`/admin/users/${user.id}/reset-password`
				);
				resetResult = { username: user.username, password: result.password };
			}
			await invalidateAll();
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			busyUserId = null;
		}
	}

	async function submitInvite(event: SubmitEvent) {
		event.preventDefault();
		creatingInvite = true;
		inviteError = '';
		try {
			const days = Number(inviteDays);
			const result = await api.post<CreatedInvite>('/admin/invites', {
				days,
				note: inviteNote.trim() || null,
				is_admin: canManageAdmins ? inviteAdmin : false
			});
			createdInvite = result;
			inviteNote = '';
			inviteAdmin = false;
			await invalidateAll();
		} catch (failure) {
			inviteError = messageOf(failure);
		} finally {
			creatingInvite = false;
		}
	}

	async function revokeInvite(invite: AdminInvite) {
		confirm = null;
		busyInviteId = invite.id;
		try {
			await api.delete(`/admin/invites/${invite.id}`);
			await invalidateAll();
			toasts.show('ok', t.inviteRevoked);
		} catch (failure) {
			toasts.show('err', messageOf(failure));
		} finally {
			busyInviteId = null;
		}
	}
</script>

<svelte:head>
	<title>{t.pageTitle}</title>
</svelte:head>

<div class="cb-page-head">
	<h1 class="cb-page-title">{t.title}</h1>
</div>

{#if resetResult}
	<div class="secret-reveal">
		<Banner tone="warn" tag={t.resetDoneTag}>
			{t.resetDoneBody(resetResult.username)}
			{#snippet action()}
				<Button variant="ghost" size="sm" onclick={() => (resetResult = null)}>
					{i18n.t.common.dismiss}
				</Button>
			{/snippet}
		</Banner>
		<CodeBlock value={resetResult.password} name={t.passwordCopyName} />
	</div>
{/if}

<section class="cb-panel">
	<div class="cb-panel-head">
		<h2 class="cb-label">{t.usersHeading}</h2>
		<span class="cb-hint">{data.users.length}</span>
	</div>
	<div class="cb-table-wrap">
		<table class="cb-table">
			<thead>
				<tr>
					<th>{t.user}</th>
					<th>{t.status}</th>
					<th>{t.instances}</th>
					<th>{t.created}</th>
					<th><span class="cb-hint">{t.actions}</span></th>
				</tr>
			</thead>
			<tbody>
				{#each data.users as account (account.id)}
					{@const isSelf = account.id === data.user?.id}
					{@const busy = busyUserId === account.id}
					<tr>
						<td data-label={t.user}>
							<div class="user-cell">
								<strong>{account.username}</strong>
								{#if account.is_admin}
									<span class="cb-tag cb-tag--accent">{t.tagAdmin}</span>
								{/if}
								{#if isSelf}
									<span class="cb-tag">{t.tagYou}</span>
								{/if}
							</div>
						</td>
						<td data-label={t.status}>
							{#if account.disabled_at}
								<span class="cb-badge cb-badge--err">[ {t.statusDisabled} ]</span>
							{:else}
								<span class="cb-badge cb-badge--ok">[ {t.statusActive} ]</span>
							{/if}
						</td>
						<td data-label={t.instances}>{account.instance_count}</td>
						<td data-label={t.created}>{account.created_at.slice(0, 10)}</td>
						<td class="cb-num">
							{#if !isSelf}
								<div class="row-actions">
									{#if canManageAdmins}
										{#if account.is_admin}
											<Button
												variant="ghost"
												size="sm"
												{busy}
												onclick={() => (confirm = { kind: 'demote', user: account })}
											>
												{t.demote}
											</Button>
										{:else}
											<Button
												variant="ghost"
												size="sm"
												{busy}
												onclick={() => (confirm = { kind: 'promote', user: account })}
											>
												{t.promote}
											</Button>
										{/if}
									{/if}
									{#if account.disabled_at}
										<Button
											variant="ghost"
											size="sm"
											{busy}
											onclick={() => runUserAction(account, 'enable')}
										>
											{t.enable}
										</Button>
									{:else}
										<Button
											variant="ghost-danger"
											size="sm"
											{busy}
											onclick={() => (confirm = { kind: 'disable', user: account })}
										>
											{t.disable}
										</Button>
									{/if}
									<Button
										variant="ghost-danger"
										size="sm"
										{busy}
										onclick={() => (confirm = { kind: 'reset', user: account })}
									>
										{t.resetPassword}
									</Button>
								</div>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
</section>

<section class="cb-panel">
	<div class="cb-panel-head">
		<h2 class="cb-label">{t.invitesHeading}</h2>
		<span class="cb-hint">{data.invites.length}</span>
	</div>

	{#if createdInvite}
		<div class="cb-panel-body secret-reveal">
			<Banner tone="ok" tag={t.inviteCreatedTag}>
				{t.inviteCreatedBody}
				{#snippet action()}
					<Button variant="ghost" size="sm" onclick={() => (createdInvite = null)}>
						{i18n.t.common.dismiss}
					</Button>
				{/snippet}
			</Banner>
			<CodeBlock value={createdInvite.code} name={t.inviteCopyName} />
		</div>
	{/if}

	<form class="cb-panel-foot invite-form" onsubmit={submitInvite}>
		<div class="cb-field invite-note">
			<label class="cb-label" for="invite-note">{t.inviteNote}</label>
			<input
				class="cb-input"
				id="invite-note"
				bind:value={inviteNote}
				placeholder={t.inviteNotePlaceholder}
				autocomplete="off"
			/>
		</div>
		<div class="cb-field invite-days">
			<label class="cb-label" for="invite-days">{t.inviteDays}</label>
			<input
				class="cb-input"
				id="invite-days"
				type="number"
				min="1"
				max="3650"
				bind:value={inviteDays}
				required
			/>
		</div>
		{#if canManageAdmins}
			<button
				class="cb-toggle invite-toggle"
				type="button"
				role="switch"
				aria-checked={inviteAdmin}
				onclick={() => (inviteAdmin = !inviteAdmin)}
			>
				<span class="cb-toggle-track"><span class="cb-toggle-thumb"></span></span>
				<span class="cb-toggle-text">{t.inviteAdmin}</span>
			</button>
		{/if}
		<Button type="submit" variant="primary" busy={creatingInvite}>
			{creatingInvite ? t.creatingInvite : t.createInvite}
		</Button>
		{#if inviteError}
			<p class="cb-field-error invite-error" role="alert">{inviteError}</p>
		{/if}
	</form>

	{#if data.invites.length === 0}
		<div class="cb-panel-body cb-muted">{t.inviteEmpty}</div>
	{:else}
		<div class="cb-table-wrap">
			<table class="cb-table">
				<thead>
					<tr>
						<th>{t.inviteColNote}</th>
						<th>{t.inviteColRole}</th>
						<th>{t.inviteColStatus}</th>
						<th><span class="cb-hint">{t.actions}</span></th>
					</tr>
				</thead>
				<tbody>
					{#each data.invites as invite (invite.id)}
						{@const expired = !invite.used_at && isExpired(invite.expires_at)}
						<tr>
							<td data-label={t.inviteColNote}>
								<strong>{invite.note ?? `#${invite.id}`}</strong>
								<div class="cb-hint">{invite.created_at.slice(0, 10)}</div>
							</td>
							<td data-label={t.inviteColRole}>
								{#if invite.is_admin}
									<span class="cb-tag cb-tag--accent">{t.tagAdmin}</span>
								{:else}
									<span class="cb-tag">{i18n.t.settings.roleUser}</span>
								{/if}
							</td>
							<td data-label={t.inviteColStatus}>
								{#if invite.used_at}
									<span class="cb-state cb-state--muted">
										{t.inviteStatusUsed(invite.used_by_username, invite.used_at.slice(0, 10))}
									</span>
								{:else if expired}
									<span class="cb-state cb-state--warn">
										{t.inviteStatusExpired(invite.expires_at.slice(0, 10))}
									</span>
								{:else}
									<span class="cb-state cb-state--ok">
										{t.inviteStatusExpires(invite.expires_at.slice(0, 10))}
									</span>
								{/if}
							</td>
							<td class="cb-num">
								{#if !invite.used_at}
									<Button
										variant="ghost-danger"
										size="sm"
										busy={busyInviteId === invite.id}
										onclick={() => (confirm = { kind: 'revoke-invite', invite })}
									>
										{t.revokeInvite}
									</Button>
								{/if}
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</section>

{#if confirm}
	{@const current = confirm}
	{#if current.kind === 'promote'}
		<ConfirmDialog
			context={t.title}
			title={t.promoteTitle(current.user.username)}
			detail={t.promoteDetail}
			action={t.promote}
			variant="secondary"
			onconfirm={() => runUserAction(current.user, 'promote')}
			oncancel={() => (confirm = null)}
		/>
	{:else if current.kind === 'demote'}
		<ConfirmDialog
			context={t.title}
			title={t.demoteTitle(current.user.username)}
			detail={t.demoteDetail}
			action={t.demote}
			onconfirm={() => runUserAction(current.user, 'demote')}
			oncancel={() => (confirm = null)}
		/>
	{:else if current.kind === 'disable'}
		<ConfirmDialog
			context={t.title}
			title={t.disableTitle(current.user.username)}
			detail={t.disableDetail}
			action={t.disable}
			onconfirm={() => runUserAction(current.user, 'disable')}
			oncancel={() => (confirm = null)}
		/>
	{:else if current.kind === 'reset'}
		<ConfirmDialog
			context={t.title}
			title={t.resetTitle(current.user.username)}
			detail={t.resetDetail}
			action={t.resetAction}
			onconfirm={() => runUserAction(current.user, 'reset')}
			oncancel={() => (confirm = null)}
		/>
	{:else}
		<ConfirmDialog
			context={t.invitesHeading}
			title={t.revokeInviteTitle}
			detail={t.revokeInviteDetail}
			action={t.revokeInvite}
			onconfirm={() => revokeInvite(current.invite)}
			oncancel={() => (confirm = null)}
		/>
	{/if}
{/if}

<style>
	.secret-reveal {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	.user-cell {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}
	.row-actions {
		display: inline-flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-1);
	}
	.invite-form {
		border-top: 0;
		border-bottom: var(--bw) solid var(--border);
	}
	.invite-note {
		flex: 1 1 220px;
	}
	.invite-days {
		flex: 0 1 140px;
	}
	.invite-toggle .cb-toggle-text {
		width: auto;
	}
	.invite-error {
		flex-basis: 100%;
		margin: 0;
	}
	td {
		padding-block: var(--space-2);
	}
	@media (max-width: 639px) {
		thead {
			display: none;
		}
		tr,
		td {
			display: block;
		}
		td {
			height: auto;
			padding: var(--space-1) var(--space-4);
			border-bottom: 0;
			white-space: normal;
			overflow-wrap: anywhere;
			text-align: left;
		}
		td[data-label]::before {
			content: attr(data-label);
			display: block;
			font-size: 10px;
			line-height: 14px;
			font-weight: 700;
			letter-spacing: 0.08em;
			text-transform: uppercase;
			color: var(--text-3);
		}
		tr {
			padding-block: var(--space-3);
		}
		tr + tr {
			border-top: var(--bw) solid var(--border);
		}
		.row-actions {
			justify-content: flex-start;
		}
	}
</style>
