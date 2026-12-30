//! Where genco's reports go: the webhooks of the AI agents (peers.rs) and,
//! by default only when no agent got one, a mail to the admins. Which mails
//! they get is chosen for all, and each admin may choose their own.
//! Deletion confirmations and invites always go by mail. With mail off only
//! the webhooks and the panel get reports.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::config::Config;
use crate::db::{Db, set_setting};
use crate::error::Result;
use crate::users::{Authed, StepUp, verify_step_up};

/// Which mails of genco an admin gets: the server's choice for all of
/// them, or an admin's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mails {
	/// plans of AI agents that wait for an approval
	#[serde(default = "crate::util::yes")]
	pub approvals: bool,
	/// what must not happen without a person seeing it, see
	/// `Notice::security`
	#[serde(default = "crate::util::yes")]
	pub security: bool,
	#[serde(default)]
	pub reports: Reports,
}

/// The mails about the other reports that need attention.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reports {
	Always,
	/// only when no AI agent got the report by webhook
	#[default]
	NoAgent,
	Off,
}

impl Default for Mails {
	fn default() -> Self {
		Self {
			approvals: true,
			security: true,
			reports: Reports::default(),
		}
	}
}

impl Mails {
	fn wants(&self, n: &Notice, agent_got_it: bool) -> bool {
		if n.security {
			return self.security;
		}
		match self.reports {
			Reports::Always => true,
			Reports::NoAgent => !agent_got_it,
			Reports::Off => false,
		}
	}
}

/// The choice for every admin without their own.
fn for_all(conn: &Connection) -> Mails {
	crate::db::get_json(conn, "notify").unwrap_or_default()
}

/// The admin's own choice, `None` follows the one for all.
fn own(conn: &Connection, user_id: i64) -> rusqlite::Result<Option<Mails>> {
	let raw: Option<String> = conn.query_row(
		"SELECT mails FROM users WHERE id = ?1",
		[user_id],
		|r| r.get(0),
	)?;
	Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()))
}

/// The id and email of every admin whose choice `wants` the mail.
pub fn recipients(
	conn: &Connection,
	wants: impl Fn(&Mails) -> bool,
) -> rusqlite::Result<Vec<(i64, String)>> {
	let all = for_all(conn);
	let mut to = vec![];
	for u in crate::users::list(conn)? {
		if wants(own(conn, u.id)?.as_ref().unwrap_or(&all)) {
			to.push((u.id, u.email));
		}
	}
	Ok(to)
}

/// What happened, for the mail and the webhooks alike.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
	/// "report" (routines and alerts), "update", "proposal", "test"
	pub kind: &'static str,
	pub attention: bool,
	pub title: String,
	pub text: String,
	/// where to look at it in the panel
	pub url: Option<String>,
	/// the proposal a "proposal" notice answers
	#[serde(skip_serializing_if = "Option::is_none")]
	pub proposal: Option<i64>,
	/// signs of a break-in, genco's agent can't work or the remote backups
	/// go somewhere else: mailed even if an agent got it
	#[serde(skip)]
	pub security: bool,
}

/// Sends `n` to the agents and, if it needs attention, to the admins who
/// want it by mail; errors are logged, a report must not fail because a
/// webhook is down. A security mail goes first, a slow webhook must not
/// hold it up.
pub async fn send(cfg: &Config, db: &Db, n: Notice) {
	if n.security {
		mail(cfg, db, &n, false).await;
		crate::peers::notify(cfg, db, &n).await;
	} else {
		let agent_got_it = crate::peers::notify(cfg, db, &n).await;
		mail(cfg, db, &n, agent_got_it).await;
	}
}

async fn mail(cfg: &Config, db: &Db, n: &Notice, agent_got_it: bool) {
	if !n.attention || crate::mail::off(db) {
		return;
	}
	if let Err(e) = mail_admins(cfg, db, n, agent_got_it).await {
		tracing::error!("mail about {}: {e}", n.title);
	}
}

async fn mail_admins(
	cfg: &Config,
	db: &Db,
	n: &Notice,
	agent_got_it: bool,
) -> Result<()> {
	let to = recipients(&db.conn(), |m| m.wants(n, agent_got_it))?;
	let to: Vec<String> = to.into_iter().map(|(_, email)| email).collect();
	if to.is_empty() {
		return Ok(());
	}
	let mut body = n.text.clone();
	if let Some(url) = &n.url {
		body.push_str(&format!("\n\n{url}\n"));
	}
	let subject = match n.kind {
		"update" => format!("genco: {}", n.title),
		_ => format!("genco needs attention: {}", n.title),
	};
	crate::mail::send(cfg, db, &to, &subject, &body).await
}

#[derive(Debug, Serialize)]
struct Settings {
	all: Mails,
	/// the admin's own choice, `None` follows `all`
	own: Option<Mails>,
}

async fn get_settings(
	authed: Authed,
	State(db): State<Db>,
) -> Result<Json<Settings>> {
	let conn = db.conn();
	Ok(Json(Settings {
		all: for_all(&conn),
		own: own(&conn, authed.user.id)?,
	}))
}

#[derive(Debug, Deserialize)]
struct SaveReq<T> {
	mails: T,
	/// only needed to turn the security mails off
	#[serde(flatten)]
	auth: StepUp,
}

async fn save_all(
	authed: Authed,
	State(db): State<Db>,
	Json(req): Json<SaveReq<Mails>>,
) -> Result<Json<()>> {
	let before = for_all(&db.conn());
	if before.security && !req.mails.security {
		verify_step_up(&db, &authed.user, &req.auth).await?;
	}
	let json = serde_json::to_string(&req.mails).unwrap();
	set_setting(&db.conn(), "notify", &json)?;
	Ok(Json(()))
}

async fn save_own(
	authed: Authed,
	State(db): State<Db>,
	Json(req): Json<SaveReq<Option<Mails>>>,
) -> Result<Json<()>> {
	let id = authed.user.id;
	let (all, before) = {
		let conn = db.conn();
		(for_all(&conn), own(&conn, id)?)
	};
	// dropping the own choice may turn them off too
	let security = |m: &Option<Mails>| m.as_ref().unwrap_or(&all).security;
	if security(&before) && !security(&req.mails) {
		verify_step_up(&db, &authed.user, &req.auth).await?;
	}
	let json = req.mails.map(|m| serde_json::to_string(&m).unwrap());
	db.conn().execute(
		"UPDATE users SET mails = ?1 WHERE id = ?2",
		params![json, id],
	)?;
	Ok(Json(()))
}

pub fn routes() -> Router<AppState> {
	Router::new()
		.route("/settings/notify", get(get_settings).post(save_all))
		.route("/settings/notify/own", post(save_own))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn notice(security: bool) -> Notice {
		Notice {
			kind: "report",
			attention: true,
			title: String::new(),
			text: String::new(),
			url: None,
			proposal: None,
			security,
		}
	}

	#[test]
	fn reports_go_to_the_admins_an_agent_doesn_t_cover() {
		let mails: Mails = serde_json::from_str("{}").unwrap();
		assert_eq!(mails, Mails::default());
		assert!(mails.wants(&notice(false), false));
		assert!(!mails.wants(&notice(false), true));
		assert!(mails.wants(&notice(true), true));

		let mails: Mails =
			serde_json::from_str(r#"{"security":false,"reports":"always"}"#)
				.unwrap();
		assert!(mails.wants(&notice(false), true));
		assert!(!mails.wants(&notice(true), false));
	}

	#[test]
	fn an_own_choice_replaces_the_one_for_all() {
		let db = Db::memory();
		let conn = db.conn();
		let a = crate::users::create(&conn, "a@x.ch", "a", "").unwrap().id;
		crate::users::create(&conn, "b@x.ch", "b", "").unwrap();
		let security = || -> Vec<String> {
			let to = recipients(&conn, |m| m.security).unwrap();
			to.into_iter().map(|(_, email)| email).collect()
		};
		assert_eq!(security(), ["a@x.ch", "b@x.ch"]);

		set_setting(&conn, "notify", r#"{"security":false}"#).unwrap();
		assert!(security().is_empty());
		conn.execute("UPDATE users SET mails = '{}' WHERE id = ?1", [a])
			.unwrap();
		assert_eq!(security(), ["a@x.ch"]);
	}

	#[tokio::test]
	async fn security_mails_go_off_only_with_a_step_up() {
		let db = Db::memory();
		let hash = crate::users::hash_password("a long password").unwrap();
		let user =
			crate::users::create(&db.conn(), "a@x.ch", "a", &hash).unwrap();
		let off = Mails {
			security: false,
			..Default::default()
		};
		let save = |mails: Option<Mails>, password: &str| {
			let auth = StepUp {
				password: password.into(),
				code: String::new(),
			};
			let authed = Authed {
				user: user.clone(),
				token: String::new(),
			};
			let req = SaveReq { mails, auth };
			save_own(authed, State(db.clone()), Json(req))
		};
		assert!(save(Some(off.clone()), "").await.is_err());
		assert_eq!(own(&db.conn(), user.id).unwrap(), None);
		let _ = save(Some(off.clone()), "a long password").await.unwrap();
		assert_eq!(own(&db.conn(), user.id).unwrap(), Some(off));
		// turning them on needs none
		let _ = save(None, "").await.unwrap();
	}
}
