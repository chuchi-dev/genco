<script lang="ts">
	import { get, type Mails } from '@/lib/api';
	import { dialogs } from '@/lib/dialogs.svelte';
	import Button from '../win/Button.svelte';
	import MailChoice from './MailChoice.svelte';

	// where genco's reports go: the admins' mail, for all and each their
	// own; the webhooks are the AI agents'
	let settings = $state<{ all: Mails; own: Mails | null } | null>(null);
	let error = $state<string | null>(null);

	get('/settings/notify')
		.then(s => (settings = s))
		.catch(e => (error = e.message));
</script>

<p>
	Security mails are alerts about signs of a break-in, reports genco's agent
	couldn't finish and remote backups that go somewhere else; they come even if
	an AI agent got the report. Other reports are those that need attention.
	Without the mails about plans you approve them in the panel, which needs
	two-factor login. Deletion confirmations and invites are always mailed.
</p>
{#if error}<p class="error">{error}</p>{/if}
{#if settings}
	<fieldset>
		<legend>Mails to all admins</legend>
		<MailChoice
			all={settings.all}
			mails={settings.all}
			onsaved={m => (settings!.all = m!)}
		/>
	</fieldset>
	<fieldset>
		<legend>Mails to you</legend>
		<MailChoice
			own
			all={settings.all}
			mails={settings.own}
			onsaved={m => (settings!.own = m)}
		/>
	</fieldset>
{/if}

<fieldset>
	<legend>Webhooks</legend>
	<div class="row">
		<span class="hint">
			Another AI agent gets the reports by webhook, set up in Start → AI
			Agents.
		</span>
		<Button onclick={() => (dialogs.open = 'agents')}>AI Agents…</Button>
	</div>
</fieldset>

<style lang="scss">
	@use 'styles/win' as *;

	p {
		margin: 0 0 8px;
	}

	fieldset {
		margin-top: 10px;
	}

	.row {
		display: flex;
		gap: 6px;
		align-items: center;

		.hint {
			flex: 1;
		}
	}
</style>
