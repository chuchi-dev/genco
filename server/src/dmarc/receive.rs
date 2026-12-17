//! `genco dmarc-receive`: Postfix pipes each mail to the report address
//! into it, as the user `genco-dmarc` that can write the spool and
//! nothing else. It reads the report and leaves only the checked fields,
//! as JSON, for the server to pick up (`super::import`). A mail without
//! a report is dropped without a bounce: senders there are anyone.

use std::io::{Read, Write};
use std::path::Path;

use super::{MAX_SPOOL, SPOOL, parse};

/// Postfix's "try again later".
const TEMPFAIL: i32 = 75;

/// Reads the mail from stdin; the exit code tells Postfix what happened.
pub fn main() -> i32 {
	limit_resources();

	let mut mail = vec![];
	let read = std::io::stdin()
		.lock()
		.take(parse::MAX_MAIL as u64 + 1)
		.read_to_end(&mut mail);
	if read.is_err() {
		return TEMPFAIL;
	}
	let report = match parse::from_mail(&mail) {
		Ok(r) => r,
		Err(e) => {
			// in Postfix's log; the reason is ours, never the mail's text
			eprintln!("dropped: {e}");
			return 0;
		}
	};
	match spool(Path::new(SPOOL), &report) {
		Ok(()) => 0,
		Err(Spool::Full) => {
			eprintln!("dropped: the spool is full");
			0
		}
		Err(Spool::Io(e)) => {
			eprintln!("spool: {e}");
			TEMPFAIL
		}
	}
}

/// Memory and CPU the process may take, whatever the mail does.
fn limit_resources() {
	for (resource, max) in [
		(libc::RLIMIT_AS, 512 << 20),
		(libc::RLIMIT_CPU, 30),
		(libc::RLIMIT_FSIZE, 8 << 20),
	] {
		let l = libc::rlimit {
			rlim_cur: max,
			rlim_max: max,
		};
		unsafe { libc::setrlimit(resource, &l) };
	}
}

pub(super) enum Spool {
	Full,
	Io(std::io::Error),
}

/// Writes the report as a new file, whole or not at all.
pub(super) fn spool(dir: &Path, report: &parse::Report) -> Result<(), Spool> {
	let files = std::fs::read_dir(dir).map_err(Spool::Io)?.count();
	if files >= MAX_SPOOL {
		return Err(Spool::Full);
	}
	let name = crate::util::random_hex(16);
	let tmp = dir.join(format!(".{name}.tmp"));
	let json = serde_json::to_vec(report).expect("a report serializes");
	let written = std::fs::File::create_new(&tmp)
		.and_then(|mut f| f.write_all(&json).and_then(|()| f.sync_all()))
		.and_then(|()| std::fs::rename(&tmp, dir.join(format!("{name}.json"))));
	if let Err(e) = written {
		let _ = std::fs::remove_file(&tmp);
		return Err(Spool::Io(e));
	}
	Ok(())
}
