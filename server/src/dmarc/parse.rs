//! A DMARC aggregate report from a mail anyone can send: the attachment
//! (zip, gzip or plain XML) unpacked with limits, the XML read without a
//! DTD or entities, only the aggregate schema's fields, each checked
//! against its format. Free text of the reporter never gets through, only
//! its org name reduced to a few plain characters for the admins' list.

use std::io::Read;
use std::net::IpAddr;

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A whole report mail: reports are a few KB, big senders' some 100 KB.
pub const MAX_MAIL: usize = 5 << 20;
/// The unpacked XML.
const MAX_XML: u64 = 10 << 20;
/// Parts of a mail and files of a zip looked at.
const MAX_PARTS: usize = 16;
const MAX_ZIP_FILES: usize = 4;
/// Records of a report; one is a source address with its counts.
pub const MAX_ROWS: usize = 2000;
const MAX_DEPTH: usize = 10;
const MAX_ELEMENTS: usize = 200_000;
/// The text of one field.
const MAX_TEXT: usize = 512;
/// The reporter's org name as shown to the admins.
const MAX_ORG: usize = 64;
/// Mails one record counts; more is no real report.
const MAX_COUNT: u64 = 100_000_000;
/// A report covers a day, rarely a week.
const MAX_RANGE: i64 = 31 * 24 * 3600;
/// 2010-01-01, before DMARC.
const MIN_TIME: i64 = 1_262_304_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
	None,
	Quarantine,
	Reject,
}

impl Policy {
	fn parse(s: &str) -> Option<Self> {
		match s {
			"none" => Some(Self::None),
			"quarantine" => Some(Self::Quarantine),
			"reject" => Some(Self::Reject),
			_ => None,
		}
	}

	pub fn as_str(self) -> &'static str {
		match self {
			Self::None => "none",
			Self::Quarantine => "quarantine",
			Self::Reject => "reject",
		}
	}
}

/// The result of an SPF or DKIM check (RFC 8601), `other` for anything
/// else.
#[derive(
	Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum AuthResult {
	None,
	Pass,
	Fail,
	Softfail,
	Neutral,
	Temperror,
	Permerror,
	Policy,
	#[default]
	Other,
}

impl AuthResult {
	fn parse(s: &str) -> Self {
		match s {
			"none" => Self::None,
			"pass" => Self::Pass,
			"fail" => Self::Fail,
			"softfail" => Self::Softfail,
			"neutral" => Self::Neutral,
			"temperror" => Self::Temperror,
			"permerror" => Self::Permerror,
			"policy" => Self::Policy,
			_ => Self::Other,
		}
	}

	pub fn as_str(self) -> &'static str {
		match self {
			Self::None => "none",
			Self::Pass => "pass",
			Self::Fail => "fail",
			Self::Softfail => "softfail",
			Self::Neutral => "neutral",
			Self::Temperror => "temperror",
			Self::Permerror => "permerror",
			Self::Policy => "policy",
			Self::Other => "other",
		}
	}
}

/// A checked report, also what the receiver hands to the server: the
/// server reads it back with the same checks (`check`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
	/// the reporter's org name, letters, digits and a few signs only
	pub org: Option<String>,
	/// the domain of the reporter's address
	pub org_domain: Option<String>,
	/// sha256 of the reporter and its report id: a report sent twice is
	/// stored once, the id itself (free text) is not kept
	pub key: String,
	/// seconds
	pub begin: i64,
	pub end: i64,
	/// the domain whose policy was applied
	pub domain: String,
	pub policy: Option<Policy>,
	pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
	pub ip: IpAddr,
	pub count: u64,
	/// what the receiver did, None for an unknown value
	pub disposition: Option<Policy>,
	/// DKIM and SPF passed aligned with the From domain: DMARC passes
	/// with either
	pub dkim: bool,
	pub spf: bool,
	pub header_from: Option<String>,
	pub dkim_domain: Option<String>,
	pub dkim_result: Option<AuthResult>,
	pub spf_domain: Option<String>,
	pub spf_result: Option<AuthResult>,
}

impl Report {
	/// Everything again, for a report read back from the spool.
	pub fn check(&self) -> Result<(), String> {
		let domain_ok = |d: &Option<String>| d.as_deref().is_none_or(is_domain);
		let ok = self.org.as_deref().is_none_or(|o| org_name(o) == Some(o))
			&& domain_ok(&self.org_domain)
			&& self.key.len() == 64
			&& self.key.bytes().all(|b| b.is_ascii_hexdigit())
			&& times_ok(self.begin, self.end)
			&& is_domain(&self.domain)
			&& !self.rows.is_empty()
			&& self.rows.len() <= MAX_ROWS
			&& self.rows.iter().all(|r| {
				(1..=MAX_COUNT).contains(&r.count)
					&& domain_ok(&r.header_from)
					&& domain_ok(&r.dkim_domain)
					&& domain_ok(&r.spf_domain)
			});
		if ok {
			Ok(())
		} else {
			Err("not a valid report".into())
		}
	}
}

impl Row {
	/// DMARC passes with SPF or DKIM aligned.
	pub fn passes(&self) -> bool {
		self.dkim || self.spf
	}
}

fn times_ok(begin: i64, end: i64) -> bool {
	let max = crate::db::now() / 1000 + 24 * 3600;
	begin >= MIN_TIME && end >= begin && end <= max && end - begin <= MAX_RANGE
}

/// A domain name: labels of a-z, 0-9, `-` and `_`, lowercase.
pub fn is_domain(d: &str) -> bool {
	d.len() <= 253
		&& d.split('.').all(|l| {
			!l.is_empty()
				&& l.len() <= 63
				&& !l.starts_with('-')
				&& !l.ends_with('-')
				&& l.bytes().all(|b| {
					b.is_ascii_lowercase()
						|| b.is_ascii_digit()
						|| b == b'-'
						|| b == b'_'
				})
		})
}

/// A domain from the report, lowercase without the root's dot; None if it
/// is no plain domain.
fn domain(s: &str) -> Option<String> {
	let d = s.trim().trim_end_matches('.').to_ascii_lowercase();
	is_domain(&d).then_some(d)
}

/// The org name with letters, digits, spaces and `.,-&()` only (ASCII),
/// at most `MAX_ORG` characters; None when nothing is left.
pub fn org_name(s: &str) -> Option<&str> {
	let s = s.trim();
	let ok = !s.is_empty()
		&& s.len() <= MAX_ORG
		&& !s.contains("  ")
		&& s.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b" .,-&()".contains(&b));
	ok.then_some(s)
}

fn clean_org(s: &str) -> Option<String> {
	let kept: String = s
		.chars()
		.map(|c| if c.is_whitespace() { ' ' } else { c })
		.filter(|c| c.is_ascii_alphanumeric() || " .,-&()".contains(*c))
		.collect();
	let kept = kept.split(' ').filter(|w| !w.is_empty());
	let kept = kept.collect::<Vec<_>>().join(" ");
	let kept: String = kept.chars().take(MAX_ORG).collect();
	org_name(&kept).map(String::from)
}

/// The report in a mail: the first attachment (or body) that is a zip,
/// gzip or XML file and holds one.
pub fn from_mail(mail: &[u8]) -> Result<Report, String> {
	if mail.len() > MAX_MAIL {
		return Err("too big".into());
	}
	let msg = mail_parser::MessageParser::new()
		.max_depth(4)
		.max_parts(MAX_PARTS)
		.max_encoded_nesting(0)
		.parse(mail)
		.ok_or("no mail")?;
	let mut last = "no report in the mail".to_string();
	for part in msg.parts().take(MAX_PARTS) {
		if part.is_multipart() || part.decoded_len() > MAX_MAIL {
			continue;
		}
		match unpack(&part.decoded()).and_then(|x| from_xml(&x)) {
			Ok(r) => return Ok(r),
			Err(e) => last = e,
		}
	}
	Err(last)
}

/// The XML of a zip, a gzip or the XML itself, at most `MAX_XML`.
fn unpack(data: &[u8]) -> Result<Vec<u8>, String> {
	if data.starts_with(b"PK\x03\x04") {
		let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data))
			.map_err(|e| format!("zip: {e}"))?;
		for i in 0..zip.len().min(MAX_ZIP_FILES) {
			let file = zip.by_index(i).map_err(|e| format!("zip: {e}"))?;
			if file.is_file() && file.name().is_ok_and(|n| n.ends_with(".xml"))
			{
				return read_limited(file);
			}
		}
		return Err("no XML file in the zip".into());
	}
	if data.starts_with(&[0x1f, 0x8b]) {
		return read_limited(flate2::read::GzDecoder::new(data));
	}
	let start = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
	if start.trim_ascii_start().starts_with(b"<") {
		return read_limited(start);
	}
	Err("no zip, gzip or XML".into())
}

/// All of `r`, an error past `MAX_XML` (sizes in headers can lie).
fn read_limited(r: impl Read) -> Result<Vec<u8>, String> {
	let mut out = vec![];
	r.take(MAX_XML + 1)
		.read_to_end(&mut out)
		.map_err(|e| format!("unpacking: {e}"))?;
	if out.len() as u64 > MAX_XML {
		return Err("unpacks to too much".into());
	}
	Ok(out)
}

/// A record while it is read.
#[derive(Default)]
struct RawRow {
	ip: Option<IpAddr>,
	count: Option<u64>,
	disposition: Option<Policy>,
	dkim: bool,
	spf: bool,
	header_from: Option<String>,
	dkim_auth: Vec<(Option<String>, AuthResult)>,
	spf_auth: Vec<(Option<String>, AuthResult)>,
	/// the domain and result of the auth result being read
	auth: (Option<String>, AuthResult),
}

impl RawRow {
	/// The first passing DKIM signature or SPF check, else the first.
	fn best(
		v: &[(Option<String>, AuthResult)],
	) -> (Option<String>, Option<AuthResult>) {
		let pick = v.iter().find(|a| a.1 == AuthResult::Pass).or(v.first());
		match pick {
			Some((d, r)) => (d.clone(), Some(*r)),
			None => (None, None),
		}
	}

	fn finish(self) -> Option<Row> {
		let count = self.count.filter(|c| (1..=MAX_COUNT).contains(c))?;
		let (dkim_domain, dkim_result) = Self::best(&self.dkim_auth);
		let (spf_domain, spf_result) = Self::best(&self.spf_auth);
		Some(Row {
			ip: self.ip?,
			count,
			disposition: self.disposition,
			dkim: self.dkim,
			spf: self.spf,
			header_from: self.header_from,
			dkim_domain,
			dkim_result,
			spf_domain,
			spf_result,
		})
	}
}

#[derive(Default)]
struct Raw {
	org: Option<String>,
	email: Option<String>,
	report_id: Option<String>,
	begin: Option<i64>,
	end: Option<i64>,
	domain: Option<String>,
	policy: Option<Policy>,
	rows: Vec<Row>,
	row: Option<RawRow>,
}

impl Raw {
	/// The text of the element at `path` (names below `feedback`).
	fn field(&mut self, path: &[String], text: &str) -> Result<(), String> {
		let path: Vec<&str> = path.iter().map(String::as_str).collect();
		let t = text.trim();
		match path.as_slice() {
			["report_metadata", "org_name"] => self.org = clean_org(t),
			["report_metadata", "email"] => self.email = Some(t.into()),
			["report_metadata", "report_id"] => self.report_id = Some(t.into()),
			["report_metadata", "date_range", "begin"] => {
				self.begin = Some(t.parse().map_err(|_| "bad begin")?)
			}
			["report_metadata", "date_range", "end"] => {
				self.end = Some(t.parse().map_err(|_| "bad end")?)
			}
			["policy_published", "domain"] => self.domain = domain(t),
			["policy_published", "p"] => self.policy = Policy::parse(t),
			["record", rest @ ..] => {
				let Some(row) = self.row.as_mut() else {
					return Ok(());
				};
				match rest {
					["row", "source_ip"] => row.ip = t.parse().ok(),
					["row", "count"] => row.count = t.parse().ok(),
					["row", "policy_evaluated", "disposition"] => {
						row.disposition = Policy::parse(t)
					}
					["row", "policy_evaluated", "dkim"] => {
						row.dkim = t == "pass"
					}
					["row", "policy_evaluated", "spf"] => row.spf = t == "pass",
					["identifiers", "header_from"] => {
						row.header_from = domain(t)
					}
					["auth_results", "dkim" | "spf", "domain"] => {
						row.auth.0 = domain(t)
					}
					["auth_results", "dkim" | "spf", "result"] => {
						row.auth.1 = AuthResult::parse(t)
					}
					_ => {}
				}
			}
			_ => {}
		}
		Ok(())
	}

	fn start(&mut self, path: &[String]) -> Result<(), String> {
		match path {
			[r] if r == "record" => {
				if self.rows.len() >= MAX_ROWS {
					return Err("too many records".into());
				}
				self.row = Some(RawRow::default());
			}
			[r, a, _] if r == "record" && a == "auth_results" => {
				if let Some(row) = self.row.as_mut() {
					row.auth = (None, AuthResult::Other);
				}
			}
			_ => {}
		}
		Ok(())
	}

	fn end(&mut self, path: &[String]) {
		match path {
			[r] if r == "record" => {
				if let Some(row) = self.row.take().and_then(RawRow::finish) {
					self.rows.push(row);
				}
			}
			[r, a, kind] if r == "record" && a == "auth_results" => {
				let Some(row) = self.row.as_mut() else {
					return;
				};
				// a few of each are enough to pick from
				let list = match kind.as_str() {
					"dkim" => &mut row.dkim_auth,
					"spf" => &mut row.spf_auth,
					_ => return,
				};
				if list.len() < 8 {
					list.push(std::mem::replace(
						&mut row.auth,
						(None, AuthResult::Other),
					));
				}
			}
			_ => {}
		}
	}

	fn finish(self) -> Result<Report, String> {
		let policy_domain = self.domain.ok_or("no policy domain")?;
		let (begin, end) = (
			self.begin.ok_or("no date range")?,
			self.end.ok_or("no date range")?,
		);
		if !times_ok(begin, end) {
			return Err("bad date range".into());
		}
		if self.rows.is_empty() {
			return Err("no records".into());
		}
		let org_domain = self
			.email
			.as_deref()
			.and_then(|e| e.rsplit_once('@'))
			.and_then(|(_, d)| domain(d.trim_end_matches('>')));
		let mut key = Sha256::new();
		for part in [
			org_domain.as_deref().unwrap_or(""),
			self.org.as_deref().unwrap_or(""),
			self.report_id.as_deref().unwrap_or(""),
			&begin.to_string(),
			&end.to_string(),
			&policy_domain,
		] {
			key.update(part.as_bytes());
			key.update([0]);
		}
		let report = Report {
			org: self.org,
			org_domain,
			key: format!("{:x}", key.finalize()),
			begin,
			end,
			domain: policy_domain,
			policy: self.policy,
			rows: self.rows,
		};
		report.check()?;
		Ok(report)
	}
}

/// The aggregate report in `xml`: `feedback` at the root, no DTD, only
/// the five predefined entities and character references.
pub fn from_xml(xml: &[u8]) -> Result<Report, String> {
	let xml = std::str::from_utf8(xml).map_err(|_| "XML is not UTF-8")?;
	let mut reader = Reader::from_str(xml);
	let mut raw = Raw::default();
	// element names below the root
	let mut path: Vec<String> = vec![];
	let mut root = false;
	let mut text = String::new();
	let mut elements = 0;

	loop {
		let event = reader.read_event().map_err(|e| format!("XML: {e}"))?;
		match event {
			Event::DocType(_) => return Err("XML with a DTD".into()),
			Event::Start(e) if !root => {
				if e.local_name().as_ref() != "feedback" {
					return Err("not a DMARC aggregate report".into());
				}
				root = true;
			}
			Event::Empty(_) if !root => return Err("empty report".into()),
			Event::Start(e) => {
				elements += 1;
				if elements > MAX_ELEMENTS || path.len() >= MAX_DEPTH {
					return Err("XML too big or too deep".into());
				}
				path.push(name(e.local_name().as_ref())?);
				text.clear();
				raw.start(&path)?;
			}
			Event::Empty(e) => {
				elements += 1;
				if elements > MAX_ELEMENTS {
					return Err("XML too big".into());
				}
				// `<x/>` is empty text, nothing to keep
				let _ = name(e.local_name().as_ref())?;
			}
			Event::Text(t) => push(&mut text, &t.xml10_content())?,
			Event::CData(t) => {
				push(&mut text, &t)?;
			}
			Event::GeneralRef(r) => {
				let c = match r.resolve_char_ref() {
					Ok(Some(c)) => c,
					_ => match &*r {
						"amp" => '&',
						"lt" => '<',
						"gt" => '>',
						"quot" => '"',
						"apos" => '\'',
						_ => return Err("XML with an entity".into()),
					},
				};
				push(&mut text, c.encode_utf8(&mut [0; 4]))?;
			}
			Event::End(_) => {
				if path.is_empty() {
					// the root's end, nothing may follow but space
					break;
				}
				raw.field(&path, &text)?;
				raw.end(&path);
				text.clear();
				path.pop();
			}
			Event::Eof => return Err("XML ends early".into()),
			Event::Comment(_) | Event::Decl(_) | Event::PI(_) => {}
		}
	}
	raw.finish()
}

/// An element name: plain ASCII, short.
fn name(n: &str) -> Result<String, String> {
	let ok = !n.is_empty()
		&& n.len() <= 64
		&& n.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
	if !ok {
		return Err("odd element name".into());
	}
	Ok(n.to_string())
}

/// More text for the current element, at most `MAX_TEXT`.
fn push(text: &mut String, more: &str) -> Result<(), String> {
	if text.len() + more.len() > MAX_TEXT {
		return Err("XML text too long".into());
	}
	text.push_str(more);
	Ok(())
}
