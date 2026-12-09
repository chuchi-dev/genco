//! DMARC aggregate reports: receivers of the mail domains' mail send a
//! daily report (zipped XML) to the address in the domain's DMARC record,
//! `dmarc-reports@<domain>`. Postfix hands those mails to `genco
//! dmarc-receive` (`receive`), which keeps only the checked fields
//! (`parse`) in a spool; every minute the server takes them into the
//! stats database and the panel shows per mail domain who sends as it and
//! whether SPF and DKIM pass. Admins and agents hear of it only when the
//! domain's own mail fails.
//!
//! Anyone can send to that address: reports are data from strangers.
//! Only numbers, addresses, dates and domains are kept; of the reporter
//! free text only its org name cut down to plain characters, which only
//! the admins' list shows. Notices carry numbers, IP addresses and the
//! server's own domain names, never anything a reporter wrote.

mod parse;
mod receive;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as UrlPath, State};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::Serialize;

use crate::AppState;
use crate::config::Config;
use crate::db::{Db, now};
use crate::error::Result;
use crate::stats::StatsDb;
use crate::users::Authed;
pub use parse::Report;
pub use receive::main as receive;

/// The local part of each mail domain's report address.
pub const LOCAL: &str = "dmarc-reports";
/// The user the receiver runs as; it owns the spool.
pub const USER: &str = "genco-dmarc";
/// Postfix's transport for the report addresses (master.cf).
pub const TRANSPORT: &str = "genco-dmarc";
pub const SPOOL: &str = "/var/spool/genco-dmarc";
/// Reports waiting in the spool; more are dropped.
const MAX_SPOOL: usize = 500;
/// A report's JSON, `MAX_ROWS` records are far less.
const MAX_SPOOL_FILE: u64 = 4 << 20;
/// Reports taken in per minute.
const PER_ROUND: usize = 100;
/// Reports a domain takes in 24 hours; a flood of made-up ones stops
/// there.
const PER_DAY: i64 = 100;

const DAY: i64 = 24 * 3600 * 1000;
/// How long reports stay.
const KEEP: i64 = 180 * DAY;
/// Records of all reports together; the oldest reports go first.
const MAX_STORED: i64 = 200_000;
/// What the panel sums up.
const SHOWN_DAYS: i64 = 30;
const SHOWN_SOURCES: usize = 100;
/// Sources whose reverse DNS the panel looks up.
const PTR_LOOKUPS: usize = 30;
/// An address that passed for the domain this recently is a known sender.
const KNOWN: i64 = 30 * DAY;
/// Failing mails from unknown senders in one report that are worth a
/// notice, when also more than the domain's passing mail.
const UNKNOWN_NOTICE: u64 = 50;
/// One notice per domain in this time.
const NOTICE_EVERY: i64 = DAY;

/// The report address of a mail domain.
pub fn address(domain: &str) -> String {
	format!("{LOCAL}@{domain}")
}

pub const SCHEMA: &str = "
	CREATE TABLE IF NOT EXISTS dmarc_reports (
		id INTEGER PRIMARY KEY,
		domain TEXT NOT NULL,
		org TEXT,
		org_domain TEXT,
		key TEXT NOT NULL UNIQUE,
		begin INTEGER NOT NULL,
		end INTEGER NOT NULL,
		policy TEXT,
		received_at INTEGER NOT NULL
	);
	CREATE INDEX IF NOT EXISTS dmarc_reports_domain
		ON dmarc_reports (domain, received_at);
	CREATE TABLE IF NOT EXISTS dmarc_rows (
		report_id INTEGER NOT NULL,
		ip TEXT NOT NULL,
		count INTEGER NOT NULL,
		disposition TEXT,
		dkim INTEGER NOT NULL,
		spf INTEGER NOT NULL,
		header_from TEXT,
		dkim_domain TEXT,
		dkim_result TEXT,
		spf_domain TEXT,
		spf_result TEXT
	);
	CREATE INDEX IF NOT EXISTS dmarc_rows_report ON dmarc_rows (report_id);
	CREATE TABLE IF NOT EXISTS dmarc_notices (
		domain TEXT PRIMARY KEY,
		at INTEGER NOT NULL
	);
";

/// Every minute: the new reports of the spool.
pub fn spawn(cfg: Arc<Config>, db: Db, stats: StatsDb) {
	tokio::spawn(async move {
		let mut tick = tokio::time::interval(Duration::from_secs(60));
		loop {
			tick.tick().await;
			import(&cfg, &db, &stats).await;
		}
	});
}

async fn import(cfg: &Config, db: &Db, stats: &StatsDb) {
	let reports = take_spool(Path::new(SPOOL));
	if reports.is_empty() {
		return;
	}
	let domains: Vec<String> = match mail_domains(&db.conn()) {
		Ok(d) => d,
		Err(e) => {
			tracing::error!("dmarc: {e}");
			return;
		}
	};
	let own = own_ips().await;

	let mut notices = vec![];
	for report in reports {
		// the server's own name of the domain, not the report's string
		let Some(domain) = domains.iter().find(|d| **d == report.domain) else {
			continue;
		};
		let res = store(&mut stats.conn(), &report, &own, now());
		match res {
			Ok(Some(f)) if f.attention() => notices.push((domain, f)),
			Ok(_) => {}
			Err(e) => tracing::error!("dmarc report for {domain}: {e}"),
		}
	}
	if let Err(e) = prune(&stats.conn(), now()) {
		tracing::error!("dmarc: {e}");
	}

	for (domain, f) in notices {
		if !notice_due(&stats.conn(), domain, now()).unwrap_or(false) {
			continue;
		}
		let n = notice(cfg, db, domain, &f).await;
		crate::notify::send(cfg, db, n).await;
	}
}

async fn own_ips() -> Vec<IpAddr> {
	crate::dns::own_ips()
		.await
		.iter()
		.filter_map(|ip| ip.parse().ok())
		.collect()
}

fn mail_domains(conn: &Connection) -> rusqlite::Result<Vec<String>> {
	let mut stmt = conn.prepare("SELECT name FROM mail_domains")?;
	stmt.query_map([], |r| r.get(0))?.collect()
}

/// The reports in the spool, read and removed; a file that is no report
/// (or not a plain file) is removed unread.
fn take_spool(dir: &Path) -> Vec<Report> {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return vec![];
	};
	let mut reports = vec![];
	for entry in entries.flatten().take(PER_ROUND) {
		let path = entry.path();
		let name = entry.file_name();
		let name = name.to_string_lossy();
		// the receiver's temporary files are `.<hex>.tmp`
		if name.starts_with('.') {
			if is_stale(&path) {
				let _ = std::fs::remove_file(&path);
			}
			continue;
		}
		if let Some(r) = read_report(&path) {
			reports.push(r);
		}
		let _ = std::fs::remove_file(&path);
	}
	reports
}

/// A temporary file a receiver left an hour ago.
fn is_stale(path: &Path) -> bool {
	std::fs::symlink_metadata(path)
		.and_then(|m| m.modified())
		.is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 3600))
}

/// The report of a spool file: never through a link, never a big one, the
/// same checks as the receiver's.
fn read_report(path: &Path) -> Option<Report> {
	let file = std::fs::OpenOptions::new()
		.read(true)
		.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
		.open(path)
		.ok()?;
	let meta = file.metadata().ok()?;
	if !meta.is_file() || meta.len() > MAX_SPOOL_FILE {
		return None;
	}
	let mut json = vec![];
	file.take(MAX_SPOOL_FILE).read_to_end(&mut json).ok()?;
	let report: Report = serde_json::from_slice(&json).ok()?;
	report.check().ok()?;
	Some(report)
}

/// What a report says about the domain's senders, for a notice.
#[derive(Debug, Default, PartialEq)]
struct Findings {
	/// the report's end, seconds
	end: i64,
	passed: u64,
	/// mail from this server that failed, and its addresses
	own_failed: u64,
	own_ips: Vec<IpAddr>,
	/// mail that failed from addresses that passed before
	known_failed: u64,
	known_ips: Vec<IpAddr>,
	/// mail that failed from other addresses
	unknown_failed: u64,
	unknown_sources: usize,
}

impl Findings {
	fn attention(&self) -> bool {
		self.own_failed > 0
			|| self.known_failed > 0
			|| (self.unknown_failed >= UNKNOWN_NOTICE
				&& self.unknown_failed > self.passed)
	}
}

/// Stores a report, None when it is one already stored or the domain had
/// enough today.
fn store(
	conn: &mut Connection,
	r: &Report,
	own: &[IpAddr],
	at: i64,
) -> rusqlite::Result<Option<Findings>> {
	let tx = conn.transaction()?;
	let (today, seen): (i64, bool) = tx.query_row(
		"SELECT
		(SELECT count(*) FROM dmarc_reports
			WHERE domain = ?1 AND received_at > ?2),
		EXISTS (SELECT 1 FROM dmarc_reports WHERE key = ?3)",
		params![r.domain, at - DAY, r.key],
		|row| Ok((row.get(0)?, row.get(1)?)),
	)?;
	if today >= PER_DAY || seen {
		return Ok(None);
	}

	let known: HashSet<IpAddr> = {
		let mut stmt = tx.prepare(
			"SELECT DISTINCT w.ip FROM dmarc_rows w
			JOIN dmarc_reports p ON p.id = w.report_id
			WHERE p.domain = ?1 AND p.received_at > ?2
			AND (w.dkim OR w.spf)",
		)?;
		let ips = stmt.query_map(params![r.domain, at - KNOWN], |row| {
			row.get::<_, String>(0)
		})?;
		ips.filter_map(|ip| ip.ok()?.parse().ok()).collect()
	};
	let f = findings(r, own, &known);

	tx.execute(
		"INSERT INTO dmarc_reports (domain, org, org_domain, key, begin, end,
		policy, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
		params![
			r.domain,
			r.org,
			r.org_domain,
			r.key,
			r.begin,
			r.end,
			r.policy.map(|p| p.as_str()),
			at
		],
	)?;
	let id = tx.last_insert_rowid();
	{
		let mut insert = tx.prepare(
			"INSERT INTO dmarc_rows (report_id, ip, count, disposition, dkim,
			spf, header_from, dkim_domain, dkim_result, spf_domain,
			spf_result) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
		)?;
		for w in &r.rows {
			insert.execute(params![
				id,
				w.ip.to_string(),
				w.count as i64,
				w.disposition.map(|d| d.as_str()),
				w.dkim,
				w.spf,
				w.header_from,
				w.dkim_domain,
				w.dkim_result.map(|d| d.as_str()),
				w.spf_domain,
				w.spf_result.map(|d| d.as_str()),
			])?;
		}
	}
	tx.commit()?;
	Ok(Some(f))
}

fn findings(r: &Report, own: &[IpAddr], known: &HashSet<IpAddr>) -> Findings {
	let mut f = Findings {
		end: r.end,
		..Default::default()
	};
	let mut unknown = HashSet::new();
	for w in &r.rows {
		if w.passes() {
			f.passed += w.count;
		} else if own.contains(&w.ip) {
			f.own_failed += w.count;
			if !f.own_ips.contains(&w.ip) {
				f.own_ips.push(w.ip);
			}
		} else if known.contains(&w.ip) {
			f.known_failed += w.count;
			if !f.known_ips.contains(&w.ip) {
				f.known_ips.push(w.ip);
			}
		} else {
			f.unknown_failed += w.count;
			unknown.insert(w.ip);
		}
	}
	f.unknown_sources = unknown.len();
	f
}

/// Reports past `KEEP`; while there are more than `MAX_STORED` records,
/// the oldest report of the domain with the most goes, so a flood of
/// made-up reports for one domain doesn't push out the others'.
fn prune(conn: &Connection, at: i64) -> rusqlite::Result<()> {
	conn.execute(
		"DELETE FROM dmarc_reports WHERE received_at < ?1",
		[at - KEEP],
	)?;

	// per domain its records and its reports with theirs, oldest first
	let mut domains: HashMap<String, (i64, VecDeque<(i64, i64)>)> =
		HashMap::new();
	let mut total = 0;
	let mut stmt = conn.prepare(
		"SELECT p.domain, p.id, count(*) FROM dmarc_rows w
		JOIN dmarc_reports p ON p.id = w.report_id
		GROUP BY p.id ORDER BY p.id",
	)?;
	let mut rows = stmt.query([])?;
	while let Some(r) = rows.next()? {
		let n: i64 = r.get(2)?;
		let d = domains.entry(r.get(0)?).or_default();
		d.0 += n;
		d.1.push_back((r.get(1)?, n));
		total += n;
	}
	while total > MAX_STORED {
		let Some(d) = domains.values_mut().max_by_key(|d| d.0) else {
			break;
		};
		let Some((id, n)) = d.1.pop_front() else {
			break;
		};
		d.0 -= n;
		total -= n;
		conn.execute("DELETE FROM dmarc_reports WHERE id = ?1", [id])?;
	}
	conn.execute(
		"DELETE FROM dmarc_rows
		WHERE report_id NOT IN (SELECT id FROM dmarc_reports)",
		[],
	)?;
	Ok(())
}

/// Whether the domain may get a notice now; remembers it if so.
fn notice_due(
	conn: &Connection,
	domain: &str,
	at: i64,
) -> rusqlite::Result<bool> {
	let last: Option<i64> = conn
		.query_row(
			"SELECT at FROM dmarc_notices WHERE domain = ?1",
			[domain],
			|r| r.get(0),
		)
		.optional()?;
	if last.is_some_and(|l| at - l < NOTICE_EVERY) {
		return Ok(false);
	}
	conn.execute(
		"INSERT INTO dmarc_notices (domain, at) VALUES (?1, ?2)
		ON CONFLICT (domain) DO UPDATE SET at = excluded.at",
		params![domain, at],
	)?;
	Ok(true)
}

/// Only numbers, addresses and the domain's name as the server knows it.
async fn notice(
	cfg: &Config,
	db: &Db,
	domain: &str,
	f: &Findings,
) -> crate::notify::Notice {
	let day = crate::util::format_time(f.end * 1000).await;
	let day = day.get(..10).unwrap_or(&day);
	let ips = |ips: &[IpAddr]| {
		let list: Vec<String> =
			ips.iter().take(5).map(|i| i.to_string()).collect();
		list.join(", ")
	};
	let mut text = format!(
		"A DMARC report of {domain} up to {day}: {} mails passed SPF or DKIM.",
		f.passed
	);
	text.push_str(
		" Reports are unsigned, anyone can send one: check the senders on \
		the domain's page before changing its DNS.",
	);
	if f.own_failed > 0 {
		text.push_str(&format!(
			"\n- {} mails from this server ({}) failed SPF and DKIM: a site \
			sends without the group's SMTP login, or the domain's SPF or DKIM \
			record is missing.",
			f.own_failed,
			ips(&f.own_ips)
		));
	}
	if f.known_failed > 0 {
		text.push_str(&format!(
			"\n- {} mails from senders that passed before ({}) failed SPF \
			and DKIM.",
			f.known_failed,
			ips(&f.known_ips)
		));
	}
	if f.unknown_failed > 0 {
		text.push_str(&format!(
			"\n- {} mails from {} other {} failed: someone sends as \
			{domain}, or a service of the domain is missing in its SPF \
			record or doesn't sign with DKIM.",
			f.unknown_failed,
			f.unknown_sources,
			if f.unknown_sources == 1 {
				"address"
			} else {
				"addresses"
			}
		));
	}
	let id: Option<i64> = db
		.conn()
		.query_row(
			"SELECT id FROM mail_domains WHERE name = ?1",
			[domain],
			|r| r.get(0),
		)
		.ok();
	crate::notify::Notice {
		kind: "dmarc",
		attention: true,
		title: format!("DMARC: mail of {domain} fails"),
		text,
		url: id.and_then(|id| cfg.panel_url(&format!("/mail/{id}"))),
		proposal: None,
	}
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
	/// where the domain's DMARC record sends reports
	address: String,
	days: i64,
	reports: i64,
	/// milliseconds, the newest report
	last: Option<i64>,
	mails: i64,
	passed: i64,
	reporters: Vec<Reporter>,
	sources: Vec<Source>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Reporter {
	/// the org name the reporter gave, plain characters only
	org: Option<String>,
	domain: Option<String>,
	reports: i64,
	mails: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Source {
	ip: String,
	/// reverse DNS, only a plain domain name
	ptr: Option<String>,
	/// this server's own address
	own: bool,
	mails: i64,
	/// passed DMARC (SPF or DKIM aligned), and each of them
	passed: i64,
	dkim: i64,
	spf: i64,
	/// what the receivers did with the failing ones
	quarantined: i64,
	rejected: i64,
	/// the domains it signed or sent with (DKIM, SPF), as the receivers
	/// saw them
	domains: Vec<String>,
}

fn summary(conn: &Connection, domain: &str, at: i64) -> Result<Summary> {
	let since = at - SHOWN_DAYS * DAY;
	let (reports, last, mails, passed): (i64, Option<i64>, i64, i64) = conn
		.query_row(
			"SELECT count(DISTINCT p.id), max(p.received_at),
			coalesce(sum(w.count), 0),
			coalesce(sum(CASE WHEN w.dkim OR w.spf THEN w.count END), 0)
			FROM dmarc_reports p JOIN dmarc_rows w ON w.report_id = p.id
			WHERE p.domain = ?1 AND p.received_at > ?2",
			params![domain, since],
			|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
		)?;

	let mut stmt = conn.prepare(
		"SELECT p.org, p.org_domain, count(DISTINCT p.id), sum(w.count)
		FROM dmarc_reports p JOIN dmarc_rows w ON w.report_id = p.id
		WHERE p.domain = ?1 AND p.received_at > ?2
		GROUP BY p.org, p.org_domain ORDER BY 4 DESC LIMIT 50",
	)?;
	let reporters = stmt
		.query_map(params![domain, since], |r| {
			Ok(Reporter {
				org: r.get(0)?,
				domain: r.get(1)?,
				reports: r.get(2)?,
				mails: r.get(3)?,
			})
		})?
		.collect::<rusqlite::Result<_>>()?;

	let mut stmt = conn.prepare(
		"SELECT w.ip, sum(w.count),
		sum(CASE WHEN w.dkim OR w.spf THEN w.count ELSE 0 END),
		sum(CASE WHEN w.dkim THEN w.count ELSE 0 END),
		sum(CASE WHEN w.spf THEN w.count ELSE 0 END),
		sum(CASE WHEN w.disposition = 'quarantine' THEN w.count ELSE 0 END),
		sum(CASE WHEN w.disposition = 'reject' THEN w.count ELSE 0 END),
		group_concat(DISTINCT w.dkim_domain),
		group_concat(DISTINCT w.spf_domain)
		FROM dmarc_rows w JOIN dmarc_reports p ON p.id = w.report_id
		WHERE p.domain = ?1 AND p.received_at > ?2
		GROUP BY w.ip ORDER BY 2 DESC LIMIT ?3",
	)?;
	let domains = |dkim: Option<String>, spf: Option<String>| {
		let mut v: Vec<String> = [dkim, spf]
			.into_iter()
			.flatten()
			.flat_map(|s| s.split(',').map(String::from).collect::<Vec<_>>())
			.filter(|d| parse::is_domain(d))
			.collect();
		v.sort();
		v.dedup();
		v.truncate(5);
		v
	};
	let sources = stmt
		.query_map(params![domain, since, SHOWN_SOURCES], |r| {
			Ok(Source {
				ip: r.get(0)?,
				ptr: None,
				own: false,
				mails: r.get(1)?,
				passed: r.get(2)?,
				dkim: r.get(3)?,
				spf: r.get(4)?,
				quarantined: r.get(5)?,
				rejected: r.get(6)?,
				domains: domains(r.get(7)?, r.get(8)?),
			})
		})?
		.collect::<rusqlite::Result<_>>()?;

	Ok(Summary {
		address: address(domain),
		days: SHOWN_DAYS,
		reports,
		last,
		mails,
		passed,
		reporters,
		sources,
	})
}

/// The report summary of a mail domain with the reverse DNS of its top
/// sources.
async fn summary_route(
	_authed: Authed,
	State(db): State<Db>,
	State(stats): State<StatsDb>,
	UrlPath(id): UrlPath<i64>,
) -> Result<Json<Summary>> {
	let (_, name) = crate::mailbox::domain_by_id(&db.conn(), id)?;
	let mut s = summary(&stats.conn(), &name, now())?;

	let own = own_ips().await;
	let lookups = s.sources.iter().take(PTR_LOOKUPS).map(|src| async {
		let ip: IpAddr = src.ip.parse().ok()?;
		tokio::time::timeout(Duration::from_secs(5), crate::dns::ptr(ip))
			.await
			.ok()
			.flatten()
			.filter(|n| parse::is_domain(n))
	});
	let ptrs = futures::future::join_all(lookups).await;
	for (src, ptr) in s.sources.iter_mut().zip(ptrs) {
		src.ptr = ptr;
	}
	for src in &mut s.sources {
		src.own = src.ip.parse().is_ok_and(|ip| own.contains(&ip));
	}
	Ok(Json(s))
}

pub fn routes() -> Router<AppState> {
	Router::new().route("/mail-domains/{id}/dmarc", get(summary_route))
}

#[cfg(test)]
mod tests;
