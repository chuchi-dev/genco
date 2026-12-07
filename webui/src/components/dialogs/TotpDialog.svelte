<script lang="ts">
	import { post } from '@/lib/api';
	import { copyText } from '@/lib/clipboard';
	import { session } from '@/lib/session.svelte';
	import Button from '../win/Button.svelte';
	import Dialog from '../win/Dialog.svelte';
	import Form from '../win/Form.svelte';

	// turns two-factor login on or off for the logged in admin
	let { onclose }: { onclose: () => void } = $props();

	const enabled = $derived(session.user?.totp ?? false);
	let setup = $state<{ secret: string; qr: string } | null>(null);
	let code = $state('');
	let password = $state('');
	let error = $state<string | null>(null);
	let done = $state<string | null>(null);
	let copied = $state(false);

	let copiedTimer: ReturnType<typeof setTimeout> | undefined;

	async function start() {
		error = null;
		try {
			setup = await post('/users/totp/setup');
		} catch (e: any) {
			error = e.message;
		}
	}

	async function copy() {
		error = null;
		try {
			await copyText(setup!.secret);
			copied = true;
			clearTimeout(copiedTimer);
			copiedTimer = setTimeout(() => (copied = false), 2000);
		} catch (e: any) {
			error = e.message;
		}
	}

	async function enable() {
		await post('/users/totp/enable', {
			secret: setup!.secret,
			code,
			password,
		});
		session.user = { ...session.user!, totp: true };
		done = 'Two-factor login is on. The next login asks for a code.';
	}

	async function disable() {
		await post('/users/totp/disable', { code });
		session.user = { ...session.user!, totp: false };
		done = 'Two-factor login is off.';
	}
</script>

<Dialog title="Two-Factor Login" icon="key" {onclose} width={420}>
	{#if done}
		<p>{done}</p>
		<div class="row-buttons end">
			<Button primary onclick={onclose}>OK</Button>
		</div>
	{:else if enabled}
		<p>
			Two-factor login is on. To turn it off, enter the code from your
			authenticator app.
		</p>
		<Form onsubmit={disable} oncancel={onclose} ok="Turn Off">
			<label for="t-code">Code:</label>
			<!-- svelte-ignore a11y_autofocus -->
			<input
				id="t-code"
				autofocus
				inputmode="numeric"
				autocomplete="one-time-code"
				bind:value={code}
			/>
		</Form>
	{:else if setup}
		<p>
			Scan the code with an authenticator app, or copy the secret into it,
			then type the code it shows.
		</p>
		<div class="qr">
			<img src="data:image/png;base64,{setup.qr}" alt="QR code" />
			<div class="secret">
				<input
					readonly
					class="selectable"
					aria-label="Secret"
					value={setup.secret}
					onfocus={e => e.currentTarget.select()}
				/>
				<Button onclick={copy}>{copied ? 'Copied' : 'Copy'}</Button>
			</div>
		</div>
		{#if error}<p class="error">{error}</p>{/if}
		<Form onsubmit={enable} oncancel={onclose} ok="Turn On">
			<label for="t-pw">Password:</label>
			<!-- svelte-ignore a11y_autofocus -->
			<input
				id="t-pw"
				autofocus
				type="password"
				autocomplete="current-password"
				bind:value={password}
			/>
			<label for="t-code">Code:</label>
			<input
				id="t-code"
				inputmode="numeric"
				autocomplete="one-time-code"
				bind:value={code}
			/>
		</Form>
	{:else}
		<p>
			With two-factor login, logging in also needs a code of an
			authenticator app on your phone.
		</p>
		{#if error}<p class="error">{error}</p>{/if}
		<div class="row-buttons end">
			<Button primary onclick={start}>Set Up…</Button>
			<Button onclick={onclose}>Cancel</Button>
		</div>
	{/if}
</Dialog>

<style lang="scss">
	@use 'styles/win' as *;

	p {
		margin: 0 0 10px;
	}

	.qr {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 6px;
		margin-bottom: 12px;

		img {
			width: 180px;
			height: 180px;
			image-rendering: pixelated;
			background: white;
		}

		.secret {
			display: flex;
			gap: 6px;
			width: 100%;

			input {
				flex: 1;
				min-width: 0;
				font-family: $mono;
			}
		}
	}
</style>
