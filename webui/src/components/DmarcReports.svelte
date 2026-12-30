<script lang="ts">
	import { untrack } from 'svelte';
	import {
		formatAgo,
		get,
		newest,
		type DmarcSource,
		type DmarcSummary,
	} from '@/lib/api';
	import ListView from './win/ListView.svelte';

	// what the DMARC reports of a mail domain say: who sends as it and
	// whether SPF and DKIM pass. Reporters are strangers: their names are
	// text, never markup
	let { domainId }: { domainId: number } = $props();

	let summary = $state<DmarcSummary | null>(null);
	let error = $state<string | null>(null);

	const load = newest();
	$effect(() => {
		const path = `/mail-domains/${domainId}/dmarc`;
		untrack(() =>
			load(
				get(path),
				(s: DmarcSummary) => {
					summary = s;
					error = null;
				},
				e => (error = e.message),
			),
		);
	});

	function sender(s: DmarcSource): string {
		if (s.own) return 'this server';
		if (s.passed === s.mails) return 'passes';
		if (s.passed === 0) return 'fails';
		return 'partly fails';
	}

	function percent(n: number, of: number): string {
		return of ? `${Math.round((n / of) * 100)}%` : '';
	}
</script>

{#if error}<p class="error">{error}</p>{/if}
{#if summary}
	<p class="hint">
		Receivers of the domain's mail send a daily report to
		<code>{summary.address}</code> (set in its DMARC record below); genco
		reads them, nobody gets them by mail.
		{#if summary.reports}
			Last {summary.days} days: {summary.reports} reports about
			{summary.mails} mails, {percent(summary.passed, summary.mails)} passed
			SPF or DKIM; the newest {summary.last
				? formatAgo(summary.last)
				: ''}.
		{:else}
			No reports in the last {summary.days} days.
		{/if}
	</p>
	{#if summary.sources.length}
		<ListView
			items={summary.sources}
			key={s => s.ip}
			columns={[
				{ label: 'Sent from' },
				{ label: 'Reverse DNS' },
				{ label: 'Mails', num: true },
				{ label: 'DKIM', num: true },
				{ label: 'SPF', num: true },
				{ label: 'Sender' },
				{ label: 'Signed / sent as' },
			]}
			maxHeight={260}
		>
			{#snippet row(s)}
				<td>{s.ip}</td>
				<td>{s.ptr ?? ''}</td>
				<td class="num">{s.mails}</td>
				<td class="num">{percent(s.dkim, s.mails)}</td>
				<td class="num">{percent(s.spf, s.mails)}</td>
				<td class:error={s.passed < s.mails}>
					{sender(s)}{#if s.quarantined || s.rejected}
						({s.quarantined} to spam, {s.rejected} refused){/if}
				</td>
				<td>{s.domains.join(', ')}</td>
			{/snippet}
		</ListView>
		<p class="hint">
			A sender that fails is someone sending as the domain, or a service
			of the domain (a newsletter tool, a CRM) missing in its SPF record
			or not signing with DKIM.
		</p>
	{/if}
	{#if summary.reporters.length}
		<ListView
			items={summary.reporters}
			key={r => JSON.stringify([r.org, r.domain])}
			columns={[
				{ label: 'Reported by' },
				{ label: 'Domain' },
				{ label: 'Reports', num: true },
				{ label: 'Mails', num: true },
			]}
			maxHeight={160}
		>
			{#snippet row(r)}
				<td>{r.org ?? ''}</td>
				<td>{r.domain ?? ''}</td>
				<td class="num">{r.reports}</td>
				<td class="num">{r.mails}</td>
			{/snippet}
		</ListView>
	{/if}
{/if}

<style lang="scss">
	.hint {
		margin: 6px 0;
	}
</style>
