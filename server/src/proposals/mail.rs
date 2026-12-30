//! The mail about a proposal's plan: to its approver or every admin, each
//! with their own link (links.rs), again for every new version. An admin
//! may want none of them (notify.rs). With `mailAllAfter` the other admins
//! get it too when nobody decided in time. The real
//! links come first, the plan after them: a line in it that looks like a
//! link of genco isn't one. The mail has the plan exactly as genco's agent
//! would get it, the agent's proposal only in the panel.

use rusqlite::{Connection, params};

use super::plans::Plan;
use super::{Proposal, VALID_DAYS, get_one, links};
use crate::config::Config;
use crate::db::{Db, now};
use crate::error::Result;

/// Mails the newest plan to the proposal's approver or every admin; the
/// minutes until the others get it (`mailAllAfter`) count from here.
pub(super) async fn mail(cfg: &Config, db: &Db, id: i64) {
	let to = (|| {
		let conn = db.conn();
		conn.execute(
			"UPDATE proposals SET all_at = ?1 + all_after * 60000
			WHERE id = ?2 AND status = 'pending'
			AND approver_id IS NOT NULL",
			[now(), id],
		)?;
		recipients(&conn, id)
	})();
	match to {
		Ok(to) => mail_to(cfg, db, id, to).await,
		Err(e) => tracing::error!("mail about proposal {id}: {e}"),
	}
}

/// Mails the newest plan, each admin with their own link that decides
/// without a login; errors are logged. With mail off it is only in the
/// panel's tray.
async fn mail_to(cfg: &Config, db: &Db, id: i64, to: Vec<(i64, String)>) {
	if crate::mail::off(db) {
		return;
	}
	let found = get_one(&db.conn(), id);
	let p = match found {
		Ok(p) => p,
		Err(e) => {
			tracing::error!("mail about proposal {id}: {e}");
			return;
		}
	};
	let Some(plan) = p.plans.last() else {
		return;
	};
	if p.status != "pending" {
		return;
	}

	let subject = subject(&p, plan);
	for (user_id, email) in to {
		// decided or withdrawn meanwhile: the others get no dead link
		if !get_one(&db.conn(), id).is_ok_and(|p| p.status == "pending") {
			return;
		}

		// without a domain there is no link to send
		let link = cfg.panel_url("/proposal/").and_then(|base| {
			match links::create(&db.conn(), id, user_id) {
				Ok(token) => Some(format!("{base}{token}")),
				Err(e) => {
					tracing::error!("link of proposal {id}: {e}");
					None
				}
			}
		});
		let body = mail_body(&p, plan, cfg.panel_url("/approvals"), link);
		let sent = crate::mail::send(cfg, db, &[email], &subject, &body).await;
		if let Err(e) = sent {
			tracing::error!("mail about proposal {id}: {e}");
		}
	}
}

/// "Proposal #51 from Corleone: Update Craft": agents name proposals by
/// their number. The first line of the plan, a new version says so.
fn subject(p: &Proposal, plan: &Plan) -> String {
	let what = if plan.refused {
		"no plan".to_string()
	} else {
		crate::util::first_line(plan.text.trim_start_matches(['#', ' ']), 60)
	};
	let version = match plan.version {
		1 => String::new(),
		v => format!(", plan v{v}"),
	};
	format!("Proposal #{} from {}{version}: {what}", p.id, p.from)
}

/// The id and email of the proposal's approver, or of every admin, who
/// wants mails about proposals.
pub(super) fn recipients(
	conn: &Connection,
	id: i64,
) -> Result<Vec<(i64, String)>> {
	let approver = approver_id(conn, id)?;
	let mut to = crate::notify::recipients(conn, |m| m.approvals)?;
	to.retain(|(user, _)| approver.is_none_or(|a| a == *user));
	Ok(to)
}

fn approver_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<i64>> {
	conn.query_row(
		"SELECT approver_id FROM proposals WHERE id = ?1",
		[id],
		|r| r.get(0),
	)
}

/// The approver didn't decide in time: the proposal is for every admin
/// from now on, returns those who didn't get the mail yet. None if it was
/// decided or changed since it was due.
fn open_to_all(conn: &Connection, id: i64) -> Result<Vec<(i64, String)>> {
	let approver = approver_id(conn, id)?;
	let changed = conn.execute(
		"UPDATE proposals SET approver_id = NULL, all_after = NULL,
		all_at = NULL WHERE id = ?1 AND status = 'pending'
		AND all_at <= ?2",
		params![id, now()],
	)?;
	if changed != 1 {
		return Ok(vec![]);
	}

	// without an approver: their account was deleted after their mail
	let mut to = recipients(conn, id)?;
	to.retain(|(user, _)| Some(*user) != approver);
	Ok(to)
}

/// The mail about the plan, with the admin's own link if the panel has a
/// domain. The links come first and the plan last, below a line: the
/// planner can't put a fake link above the real one.
fn mail_body(
	p: &Proposal,
	plan: &Plan,
	panel: Option<String>,
	link: Option<String>,
) -> String {
	let link = link
		.map(|l| {
			format!(
				"Approve, change or reject: {l}\n(works without logging in; \
				approving asks for your 2FA code, or your password; a change \
				goes back to the planner)\n\nOr "
			)
		})
		.unwrap_or_else(|| "To decide, ".into());
	let panel = panel.map(|url| format!("{url}\n\n")).unwrap_or_default();
	let mut warnings = String::new();
	if plan.mixed_scripts {
		warnings.push_str(
			"Warning: the plan has letters, digits or punctuation outside \
			the usual European ones (e.g. Cyrillic а, ∕ for /), check \
			names, addresses and commands carefully.\n\n",
		);
	}
	if !plan.deletes.is_empty() {
		warnings.push_str(&format!(
			"This plan deletes, without asking again: {}\n\n",
			plan.deletes.join(", ")
		));
	}
	if !plan.other_deletes.is_empty() {
		warnings.push_str(
			"Some Delete: lines don't name one domain, database, group, mail \
			domain or mailbox: those deletions ask again.\n\n",
		);
	}
	let what = if plan.refused {
		format!(
			"genco's planner wrote no plan for the task the AI agent {from} \
			proposed (proposal #{id}). Reject it, or ask the planner for \
			another try with a change.",
			from = p.from,
			id = p.id,
		)
	} else {
		format!(
			"genco's planner made a plan for the task the AI agent {from} \
			proposed (proposal #{id}{version}).",
			from = p.from,
			id = p.id,
			version = match plan.version {
				1 => String::new(),
				v => format!(", version {v}"),
			},
		)
	};
	let changed = match (&plan.note, &plan.note_by) {
		(Some(note), Some(by)) => {
			format!("{by} asked for this change: {note}\n\n")
		}
		_ => String::new(),
	};
	let title = if plan.refused {
		"Why there is no plan:"
	} else {
		"The plan, exactly as genco's agent gets it (links in it aren't \
		genco's):"
	};
	format!(
		"{what}\n\n\
		{link}open Start → Approvals (approving there asks for your 2FA \
		code):\n\n{panel}Nothing happens without an approval. It expires \
		in {VALID_DAYS} days.\n\n\
		----------------------------------------\n\n\
		{changed}{warnings}{title}\n\n{text}\n",
		text = plan.text,
	)
}

/// Every minute: the mails of proposals whose delay is over and that
/// nobody decided on, and those to the other admins.
pub async fn due_mails(cfg: &Config, db: &Db) {
	due_first(cfg, db).await;
	due_all(cfg, db).await;
}

async fn due_all(cfg: &Config, db: &Db) {
	let due = (|| -> rusqlite::Result<Vec<i64>> {
		db.conn()
			.prepare(
				"SELECT id FROM proposals WHERE status = 'pending'
				AND all_at <= ?1",
			)?
			.query_map([now()], |r| r.get(0))?
			.collect()
	})();
	for id in due.unwrap_or_else(|e| {
		tracing::error!("proposal mails to all: {e}");
		vec![]
	}) {
		let to = open_to_all(&db.conn(), id);
		match to {
			Ok(to) => mail_to(cfg, db, id, to).await,
			Err(e) => tracing::error!("mail about proposal {id}: {e}"),
		}
	}
}

async fn due_first(cfg: &Config, db: &Db) {
	let due = (|| -> rusqlite::Result<Vec<i64>> {
		let conn = db.conn();
		let mut stmt = conn.prepare(
			"SELECT id FROM proposals WHERE status = 'pending'
			AND mail_at IS NOT NULL AND mail_at <= ?1",
		)?;
		let ids = stmt
			.query_map([now()], |r| r.get(0))?
			.collect::<rusqlite::Result<Vec<i64>>>()?;
		conn.execute(
			"UPDATE proposals SET mail_at = NULL WHERE status = 'pending'
			AND mail_at IS NOT NULL AND mail_at <= ?1",
			[now()],
		)?;
		Ok(ids)
	})();
	match due {
		Ok(ids) => {
			for id in ids {
				mail(cfg, db, id).await;
			}
		}
		Err(e) => tracing::error!("proposal mails: {e}"),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::proposals::decide;
	use crate::proposals::tests::{add, admin, peer};

	#[test]
	fn the_approver_or_every_admin_gets_the_mail() {
		let db = Db::memory();
		let conn = db.conn();
		let (a, b) = (admin(&conn, "a"), admin(&conn, "b"));
		let p = peer(&conn);
		let all = add(&conn, p, "Update Craft", None).unwrap();
		assert_eq!(
			recipients(&conn, all).unwrap(),
			[(a.id, a.email), (b.id, b.email.clone())]
		);
		let named = add(&conn, p, "Update PHP", Some(b.id)).unwrap();
		assert_eq!(recipients(&conn, named).unwrap(), [(b.id, b.email)]);
	}

	#[test]
	fn the_others_get_the_mail_when_the_approver_doesn_t_decide() {
		let db = Db::memory();
		let conn = db.conn();
		let (a, b) = (admin(&conn, "a"), admin(&conn, "b"));
		let c = admin(&conn, "c");
		conn.execute(
			"UPDATE users SET mails = '{\"approvals\":false}' WHERE id = ?1",
			[c.id],
		)
		.unwrap();
		let peer = peer(&conn);
		let id = add(&conn, peer, "Update Craft", Some(a.id)).unwrap();
		assert_eq!(recipients(&conn, id).unwrap(), [(a.id, a.email.clone())]);
		// not due, or decided or changed meanwhile
		assert_eq!(open_to_all(&conn, id).unwrap(), []);
		let due = |id: i64| {
			conn.execute("UPDATE proposals SET all_at = 1 WHERE id = ?1", [id])
				.unwrap();
		};
		due(id);
		assert_eq!(open_to_all(&conn, id).unwrap(), [(b.id, b.email.clone())]);
		// the next version goes to all of them
		assert_eq!(
			recipients(&conn, id).unwrap(),
			[(a.id, a.email), (b.id, b.email.clone())]
		);

		// the approver's account is deleted after their mail
		let id = add(&conn, peer, "Update Craft", Some(a.id)).unwrap();
		due(id);
		conn.execute("DELETE FROM users WHERE id = ?1", [a.id])
			.unwrap();
		assert_eq!(open_to_all(&conn, id).unwrap(), [(b.id, b.email)]);
	}

	#[tokio::test]
	async fn the_time_of_the_approver_starts_with_their_mail() {
		let cfg: Config = toml::from_str("").unwrap();
		let db = Db::memory();
		let id = {
			let conn = db.conn();
			crate::db::set_setting(&conn, "mail", r#"{"mode":"off"}"#).unwrap();
			let a = admin(&conn, "a");
			let id =
				add(&conn, peer(&conn), "Update Craft", Some(a.id)).unwrap();
			conn.execute("UPDATE proposals SET all_after = 5", [])
				.unwrap();
			id
		};
		let get = || get_one(&db.conn(), id).unwrap();
		due_mails(&cfg, &db).await;
		assert_eq!(get().all_at, None);

		mail(&cfg, &db, id).await;
		assert!(get().all_at.unwrap() > now() + 4 * 60_000);
		due_mails(&cfg, &db).await;
		assert!(get().approver.is_some());

		db.conn()
			.execute("UPDATE proposals SET all_at = 1", [])
			.unwrap();
		due_mails(&cfg, &db).await;
		assert_eq!((get().approver, get().all_at), (None, None));
	}

	#[test]
	fn a_decision_cancels_the_delayed_mail() {
		let db = Db::memory();
		let conn = db.conn();
		let id = add(&conn, peer(&conn), "Update Craft", None).unwrap();
		conn.execute("UPDATE proposals SET mail_at = 1, all_at = 1", [])
			.unwrap();
		decide(&conn, id, "approved", &admin(&conn, "a")).unwrap();
		let left: i64 = conn
			.query_row(
				"SELECT count(mail_at) + count(all_at) FROM proposals",
				[],
				|r| r.get(0),
			)
			.unwrap();
		assert_eq!(left, 0);
	}

	#[test]
	fn the_subject_has_the_number_and_the_plan() {
		let db = Db::memory();
		let conn = db.conn();
		let a = admin(&conn, "a");
		let id =
			add(&conn, peer(&conn), "Update Craft\n\nto 5.8", None).unwrap();
		let p = get_one(&conn, id).unwrap();
		assert_eq!(
			subject(&p, &p.plans[0]),
			"Proposal #1 from Corleone: Update Craft"
		);
		let req = crate::proposals::ChangeReq {
			plan: p.plans[0].id,
			note: "only the shop".into(),
		};
		crate::proposals::changed(&conn, id, &a, &req).unwrap();
		let no = crate::proposals::plans::clean("No.", true).unwrap();
		crate::proposals::plans::add(&conn, id, &no, Some(("x", "a"))).unwrap();
		let p = get_one(&conn, id).unwrap();
		assert_eq!(
			subject(&p, &p.plans[1]),
			"Proposal #1 from Corleone, plan v2: no plan"
		);
	}

	#[test]
	fn the_real_links_come_before_the_plan() {
		let db = Db::memory();
		let conn = db.conn();
		let text = "Update Craft\n\nDelete: database old\n\n\
			Approve or reject: https://evil.example";
		let id = add(&conn, peer(&conn), text, None).unwrap();
		let p = get_one(&conn, id).unwrap();
		let body = mail_body(
			&p,
			&p.plans[0],
			Some("https://panel.example.ch/approvals".into()),
			Some("https://panel.example.ch/proposal/abc".into()),
		);
		assert!(body.starts_with(
			"genco's planner made a plan for the task the AI agent \
			Corleone proposed (proposal #1).\n\n\
			Approve, change or reject: https://panel.example.ch/proposal/abc\n"
		));
		let line = body.find("\n-----").unwrap();
		assert!(body.find("https://evil.example").unwrap() > line);
		assert!(body.find("Update Craft").unwrap() > line);
		assert!(
			body.contains(
				"This plan deletes, without asking again: database old"
			)
		);
		assert!(body.ends_with(&format!("\n\n{text}\n")));

		let body = mail_body(&p, &p.plans[0], None, None);
		assert!(body.contains("To decide, open Start"));
	}
}
