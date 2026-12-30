//! Where genco's reports go: the webhooks of the AI agents (peers.rs) and,
//! by default only when no agent got one, a mail to the admins. Deletion
//! confirmations, invites and plans to approve always go by mail, a person
//! acts on them. With mail off only the webhooks and the panel get reports.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::config::Config;
use crate::db::{Db, set_setting};
use crate::error::Result;
use crate::users::Authed;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifySettings {
	/// reports that need attention go to every admin by mail
	#[serde(default = "crate::util::yes")]
	pub mail: bool,
	/// only when no AI agent got the report by webhook
	#[serde(default = "crate::util::yes")]
	pub unless_agent: bool,
}

impl Default for NotifySettings {
	fn default() -> Self {
		Self {
			mail: true,
			unless_agent: true,
		}
	}
}

fn settings(db: &Db) -> NotifySettings {
	crate::db::get_json(&db.conn(), "notify").unwrap_or_default()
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
}

/// Whether the admins get a mail about a report that needs attention.
fn wants_mail(s: &NotifySettings, agent_got_it: bool) -> bool {
	s.mail && !(s.unless_agent && agent_got_it)
}

/// Sends `n` to the agents and, depending on the settings, the admins;
/// errors are logged, a report must not fail because a webhook is down.
pub async fn send(cfg: &Config, db: &Db, n: Notice) {
	let agent_got_it = crate::peers::notify(cfg, db, &n).await;
	if n.attention && wants_mail(&settings(db), agent_got_it) {
		mail(cfg, db, &n).await;
	}
}

/// Like `send`, but the admins get the mail even if an agent got it: what
/// must not happen without a person seeing it. The mail goes first, a slow
/// webhook must not hold it up.
pub async fn send_to_all(cfg: &Config, db: &Db, n: Notice) {
	if settings(db).mail {
		mail(cfg, db, &n).await;
	}
	crate::peers::notify(cfg, db, &n).await;
}

async fn mail(cfg: &Config, db: &Db, n: &Notice) {
	if crate::mail::off(db) {
		return;
	}
	if let Err(e) = mail_admins(cfg, db, n).await {
		tracing::error!("mail about {}: {e}", n.title);
	}
}

async fn mail_admins(cfg: &Config, db: &Db, n: &Notice) -> Result<()> {
	let to = crate::mail::admins(db)?;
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

async fn get_settings(
	_authed: Authed,
	State(db): State<Db>,
) -> Json<NotifySettings> {
	Json(settings(&db))
}

async fn save_settings(
	_authed: Authed,
	State(db): State<Db>,
	Json(new): Json<NotifySettings>,
) -> Result<Json<()>> {
	set_setting(&db.conn(), "notify", &serde_json::to_string(&new).unwrap())?;
	Ok(Json(()))
}

pub fn routes() -> Router<AppState> {
	Router::new()
		.route("/settings/notify", get(get_settings).post(save_settings))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mails_only_what_no_agent_got() {
		let db = Db::memory();
		assert!(wants_mail(&settings(&db), false));
		assert!(!wants_mail(&settings(&db), true));

		// saved before there was `unlessAgent`
		let save = |json| set_setting(&db.conn(), "notify", json).unwrap();
		save(r#"{"mail":true}"#);
		assert!(!wants_mail(&settings(&db), true));
		save(r#"{"mail":false}"#);
		assert!(!wants_mail(&settings(&db), false));

		save(r#"{"mail":true,"unlessAgent":false}"#);
		assert!(wants_mail(&settings(&db), true));
	}
}
