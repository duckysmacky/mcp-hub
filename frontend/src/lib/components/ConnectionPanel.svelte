<script lang="ts">
	import type { Connection } from '#lib/api/types.ts';
	import Button from '#lib/components/Button.svelte';
	import { i18n } from '#lib/i18n/index.svelte.ts';

	let {
		connection,
		profileLabel,
		isConnecting,
		isDisconnecting,
		onconnect,
		ondisconnect
	}: {
		connection: Connection;
		profileLabel?: string;
		isConnecting: boolean;
		isDisconnecting: boolean;
		onconnect: () => void;
		ondisconnect: () => void;
	} = $props();

	const TONES = { not_connected: 'muted', connected: 'ok', reconnect_required: 'warn' };

	const t = $derived(i18n.t.remote);
	const isConnected = $derived(connection.state === 'connected');
	const hasLogin = $derived(connection.state !== 'not_connected');
</script>

<section class="cb-panel">
	<div class="cb-panel-head">
		<h2 class="cb-label">{profileLabel ? `${t.panel} - ${profileLabel}` : t.panel}</h2>
		<span class={['state', 'cb-state', `cb-state--${TONES[connection.state]}`]}>
			{t.state[connection.state]}
		</span>
	</div>
	{#if connection.issuer && connection.connected_at}
		<dl class="cb-kv-list">
			<div class="cb-kv">
				<dt>{t.kvService}</dt>
				<dd>{new URL(connection.issuer).host}</dd>
			</div>
			<div class="cb-kv">
				<dt>{t.kvSince}</dt>
				<dd>{connection.connected_at.slice(0, 10)}</dd>
			</div>
		</dl>
	{/if}
	<p class="cb-panel-body cb-field-help">{isConnected ? t.connectedHelp : t.connectHelp}</p>
	<div class="cb-panel-foot">
		<Button variant={isConnected ? 'secondary' : 'primary'} busy={isConnecting} onclick={onconnect}>
			{isConnecting ? t.connecting : hasLogin ? t.reconnect : t.connect}
		</Button>
		{#if hasLogin}
			<Button variant="ghost-danger" busy={isDisconnecting} onclick={ondisconnect}>
				{t.disconnect}
			</Button>
		{/if}
	</div>
</section>

<style>
	.state {
		font-size: 11px;
	}
</style>
