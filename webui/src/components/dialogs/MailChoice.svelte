<script lang="ts">
	import { post, type Mails } from '@/lib/api';
	import Form from '../win/Form.svelte';
	import SecondFactor from '../SecondFactor.svelte';

	// which mails the admins get: for all of them, or with `own` only the
	// logged in one, who may follow the choice for all
	let {
		all,
		mails,
		own = false,
		onsaved,
	}: {
		all: Mails;
		/** what is saved, null follows `all` */
		mails: Mails | null;
		own?: boolean;
		onsaved: (mails: Mails | null) => void;
	} = $props();

	const saved = $derived(mails ?? all);
	// svelte-ignore state_referenced_locally
	let follow = $state(mails === null);
	// svelte-ignore state_referenced_locally
	let form = $state({ ...(mails ?? all) });
	let password = $state('');
	let code = $state('');

	const chosen = $derived(follow ? all : form);
	// a stolen session mustn't turn them off
	const stepUp = $derived(saved.security && !chosen.security);

	async function save() {
		const next = follow ? null : { ...form };
		await post(own ? '/settings/notify/own' : '/settings/notify', {
			mails: next,
			password,
			code,
		});
		password = code = '';
		onsaved(next);
	}
</script>

<Form onsubmit={save} ok="Save" done="Saved">
	{#if own}
		<span></span>
		<label class="check">
			<input
				type="checkbox"
				bind:checked={
					() => follow,
					v => {
						follow = v;
						form = { ...saved };
					}
				}
			/>
			The same as for all admins
		</label>
	{/if}
	{#if !follow}
		<span></span>
		<label class="check">
			<input type="checkbox" bind:checked={form.approvals} />
			Plans of AI agents to approve
		</label>
		<span></span>
		<label class="check">
			<input type="checkbox" bind:checked={form.security} />
			Security
		</label>
		<label for="reports-{own}">Other reports:</label>
		<select id="reports-{own}" bind:value={form.reports}>
			<option value="noAgent">Only when no AI agent got it</option>
			<option value="always">Always</option>
			<option value="off">Never</option>
		</select>
	{/if}
	{#if stepUp}
		<SecondFactor bind:password bind:code />
	{/if}
</Form>
