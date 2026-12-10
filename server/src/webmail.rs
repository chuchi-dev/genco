//! Webmail: SnappyMail on the mail host, as its own user with its own
//! PHP. `genco setup` installs or updates it from snappymail.eu, checked
//! against the release key in this repository; `apply` writes its PHP
//! pool, unit, nginx site and the one domain setting that sends every
//! login to this server's IMAP and SMTP. Users change their mailbox
//! password with SnappyMail's change-password plugin, its genco driver
//! asks genco (`/api/webmail/password`).

use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};

use crate::render::{File, HEADER, server_blocks};
use crate::util::sh;

/// SnappyMail's code, only root writes it.
const APP: &str = "/usr/local/share/genco-webmail";
/// Its settings, caches and the users' settings.
pub const DATA: &str = "/var/lib/genco-webmail";
pub const USER: &str = "webmail";
pub const UNIT: &str = "genco-webmail.service";
const PHP: &str = "8.4";
const SOCKET: &str = "/run/genco-webmail/php-fpm.sock";
const POOL: &str = "/etc/genco/webmail/php-fpm.conf";
const RELEASE: &str = "https://snappymail.eu/repository/latest.tar.gz";
const KEY: &str = include_str!("webmail/snappymail-releases.asc");
/// SnappyMail's change-password plugin and genco's driver next to it
/// (the plugin looks for `../change-password-<name>/driver.php`), only
/// root writes them; the data folder links the plugin.
const PLUGINS: &str = "/usr/local/share/genco-webmail-plugins";
const PLUGIN: &str = "change-password";
const REPOSITORY: &str = "https://snappymail.eu/repository/v2";
const DRIVER: &str = include_str!("webmail/genco-driver.php");
/// The webmail's key for changing passwords in genco, only root and the
/// webmail read it.
const TOKEN: &str = "/etc/genco/webmail/password-token";

pub fn installed() -> bool {
	Path::new(APP).join("index.php").exists()
}

/// Downloads the latest release, checks its signature and puts it in
/// place if it is new. Returns the installed version.
pub async fn install() -> Result<String, String> {
	let tmp = sh("mktemp -d /tmp/genco-webmail.XXXXXX").await?;
	let tmp = tmp.as_str();
	fetch_signed(tmp, RELEASE, "release.tar.gz")
		.await
		.map_err(|e| format!("SnappyMail download or signature: {e}"))?;
	sh(&format!(
		"mkdir -p {tmp}/x && tar xzf {tmp}/release.tar.gz -C {tmp}/x"
	))
	.await?;

	let version = std::fs::read_to_string(format!("{tmp}/x/data/VERSION"))
		.map_err(|e| e.to_string())?
		.trim()
		.to_string();
	let current = std::fs::read_to_string(Path::new(APP).join("VERSION"))
		.unwrap_or_default();
	if current.trim() != version {
		// the data folder lives apart, the release's own one goes
		std::fs::write(
			format!("{tmp}/x/include.php"),
			format!(
				"<?php\n// written by genco\ndefine('APP_DATA_FOLDER_PATH', '{DATA}/');\n"
			),
		)
		.map_err(|e| e.to_string())?;
		std::fs::write(format!("{tmp}/x/VERSION"), &version)
			.map_err(|e| e.to_string())?;
		sh(&format!(
			"rm -rf {tmp}/x/data {tmp}/x/_include.php \
			&& chown -R root:root {tmp}/x && chmod -R go-w {tmp}/x \
			&& rm -rf {APP}.old && {{ [ ! -e {APP} ] || mv {APP} {APP}.old; }} \
			&& mv {tmp}/x {APP} && rm -rf {APP}.old"
		))
		.await?;
	}
	sh(&format!("rm -rf {tmp}")).await?;
	Ok(version)
}

/// Downloads `url` and its signature into `dir` as `file` and checks it
/// against SnappyMail's release key.
async fn fetch_signed(dir: &str, url: &str, file: &str) -> Result<(), String> {
	std::fs::write(format!("{dir}/key.asc"), KEY).map_err(|e| e.to_string())?;
	sh(&format!(
		"cd {dir} && curl -fsSL -o {file} {url} \
		&& curl -fsSL -o {file}.asc {url}.asc \
		&& gpg --batch --quiet --no-default-keyring --keyring {dir}/keys.gpg \
			--import key.asc \
		&& gpgv --keyring {dir}/keys.gpg {file}.asc {file}"
	))
	.await?;
	Ok(())
}

/// Puts the latest change-password plugin in place, checked like the
/// release, with genco's driver. Returns its version.
pub async fn install_plugin() -> Result<String, String> {
	let tmp = sh("mktemp -d /tmp/genco-webmail.XXXXXX").await?;
	let tmp = tmp.as_str();
	sh(&format!(
		"curl -fsSL -o {tmp}/packages.json {REPOSITORY}/packages.json"
	))
	.await?;
	let packages = std::fs::read_to_string(format!("{tmp}/packages.json"))
		.map_err(|e| e.to_string())?;
	let (file, version) = plugin_release(&packages)?;
	fetch_signed(tmp, &format!("{REPOSITORY}/{file}"), "plugin.tgz")
		.await
		.map_err(|e| format!("{PLUGIN} plugin download or signature: {e}"))?;

	let driver = format!("{tmp}/x/{PLUGIN}-genco");
	sh(&format!(
		"mkdir -p {driver} && tar xf {tmp}/plugin.tgz -C {tmp}/x \
		&& test -f {tmp}/x/{PLUGIN}/index.php"
	))
	.await?;
	std::fs::write(format!("{driver}/driver.php"), DRIVER)
		.map_err(|e| e.to_string())?;
	sh(&format!(
		"chown -R root:root {tmp}/x && chmod -R go-w,a+rX {tmp}/x \
		&& rm -rf {PLUGINS}.old && {{ [ ! -e {PLUGINS} ] || mv {PLUGINS} {PLUGINS}.old; }} \
		&& mv {tmp}/x {PLUGINS} && rm -rf {PLUGINS}.old {tmp}"
	))
	.await?;
	Ok(version)
}

/// The file and version of the newest change-password plugin in the
/// repository's list; only `plugins/change-password-<digits and dots>.tgz`
/// goes into the shell.
fn plugin_release(packages: &str) -> Result<(String, String), String> {
	let list: Vec<serde_json::Value> =
		serde_json::from_str(packages).map_err(|e| e.to_string())?;
	let parts = |v: &str| -> Vec<u32> {
		v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
	};
	let version = list
		.iter()
		.filter(|p| p["id"] == PLUGIN)
		.filter_map(|p| p["version"].as_str())
		.filter(|v| {
			!v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')
		})
		.max_by_key(|v| parts(v))
		.ok_or(format!("no {PLUGIN} plugin in SnappyMail's repository"))?;
	Ok((
		format!("plugins/{PLUGIN}-{version}.tgz"),
		version.to_string(),
	))
}

/// The key the webmail sends with a password change, once `settings`
/// made it; none while the file is missing or not a whole key.
pub fn token() -> Option<String> {
	let key = std::fs::read_to_string(TOKEN).ok()?.trim().to_string();
	(key.len() == 64).then_some(key)
}

/// Makes the webmail's key once, only readable by root from the start.
fn make_token() -> std::io::Result<String> {
	use std::io::Write as _;
	use std::os::unix::fs::OpenOptionsExt as _;

	std::fs::create_dir_all(Path::new(TOKEN).parent().unwrap())?;
	let new = std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(TOKEN);
	match new {
		Ok(mut f) => f.write_all(crate::util::random_hex(32).as_bytes())?,
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
		Err(e) => return Err(e),
	}
	token().ok_or_else(|| std::io::Error::other(format!("{TOKEN} is no key")))
}

/// The domain setting for every login (`default` is SnappyMail's `*`):
/// IMAP and SMTP of this server, sending only after a login.
fn domain_json() -> String {
	let server = |port: u16, extra: &str| {
		format!(
			"{{
		\"host\": \"127.0.0.1\",
		\"port\": {port},
		\"type\": 1,
		\"timeout\": 60,
		\"shortLogin\": false,
		\"lowerLogin\": true,
		\"sasl\": [\"PLAIN\", \"LOGIN\"],
		\"ssl\": {{
			\"verify_peer\": false,
			\"verify_peer_name\": false,
			\"allow_self_signed\": false,
			\"SNI_enabled\": true,
			\"disable_compression\": true,
			\"security_level\": 1
		}}{extra}
	}}"
		)
	};
	format!(
		"{{
	\"IMAP\": {},
	\"SMTP\": {},
	\"Sieve\": {{
		\"host\": \"127.0.0.1\",
		\"port\": 4190,
		\"type\": 0,
		\"enabled\": false
	}},
	\"whiteList\": \"\"
}}
",
		server(993, ",\n\t\t\"use_expunge_all_on_delete\": false"),
		server(
			465,
			",\n\t\t\"useAuth\": true,\n\t\t\"setSender\": false,\n\t\t\"usePhpMail\": false"
		),
	)
}

fn pool() -> String {
	let header = HEADER.replacen('#', ";", 1);
	format!(
		"{header}
[global]
error_log = syslog

[webmail]
listen = {SOCKET}
listen.mode = 0660
pm = ondemand
pm.max_children = 10
pm.process_idle_timeout = 60s
catch_workers_output = yes
php_admin_value[open_basedir] = {APP}/:{PLUGINS}/:{DATA}/:/tmp/
php_admin_value[upload_tmp_dir] = /tmp
php_admin_value[memory_limit] = 256M
php_admin_value[upload_max_filesize] = 25M
php_admin_value[post_max_size] = 30M
php_admin_flag[log_errors] = on
php_admin_flag[expose_php] = off
"
	)
}

fn service() -> String {
	format!(
		"{HEADER}
[Unit]
Description=Webmail (SnappyMail) of genco
After=network.target dovecot.service

[Service]
Type=notify
ExecStart=/usr/sbin/php-fpm{PHP} --nodaemonize --fpm-config {POOL}
ExecReload=/bin/kill -USR2 $MAINPID
RuntimeDirectory=genco-webmail
RuntimeDirectoryMode=0750
Restart=on-failure
{deny}
User={USER}
Group={USER}
UMask=0027
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths={DATA}
PrivateTmp=yes
PrivateDevices=yes
ProtectProc=invisible
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
",
		deny = crate::render::BIND_DENY,
	)
}

fn site(host: &str, cert: bool) -> String {
	// without a certificate nobody logs in over http, only ACME answers
	if !cert {
		return server_blocks(host, false, "");
	}
	let body = format!(
		"\taccess_log /var/log/nginx/genco/{host}.access.log;
	error_log /var/log/nginx/genco/{host}.error.log;
	add_header Strict-Transport-Security \"max-age=31536000\" always;
	client_max_body_size 30m;
	root {APP};
	index index.php;

	# SnappyMail's admin panel stays off (also in its config), genco sets
	# it up; it answers to ?admin and ?/admin
	if ($args ~* \"(^|[&/])admin\") {{
		return 403;
	}}

	location / {{
		try_files $uri $uri/ /index.php?$query_string;
	}}

	location ~ \\.php$ {{
		try_files $fastcgi_script_name =404;
		include fastcgi_params;
		fastcgi_param SCRIPT_FILENAME $realpath_root$fastcgi_script_name;
		fastcgi_pass unix:{SOCKET};
		fastcgi_read_timeout 120;
	}}

	location ~ /\\.(?!well-known) {{
		deny all;
	}}
"
	);
	server_blocks(host, true, &body)
}

/// Its files once it is installed and there is mail.
pub fn files(host: &str, cert: bool) -> Vec<File> {
	if !installed() {
		return vec![];
	}
	let domains = PathBuf::from(DATA).join("_data_/_default_/domains");
	vec![
		File {
			path: POOL.into(),
			content: pool(),
			private_to: None,
		},
		File {
			path: PathBuf::from("/etc/systemd/system").join(UNIT),
			content: service(),
			private_to: None,
		},
		File {
			path: crate::render::nginx_config(host),
			content: site(host, cert),
			private_to: None,
		},
		File {
			path: domains.join("default.json"),
			content: domain_json(),
			private_to: Some(USER.into()),
		},
		// SnappyMail copies its sample domains (gmail, …) without it
		File {
			path: domains.join("disabled"),
			content: String::new(),
			private_to: Some(USER.into()),
		},
	]
}

const DEFAULT: &str = "_data_/_default_";

/// SnappyMail's settings, which it writes itself on its first request:
/// its admin panel off, the change-password plugin on with genco's driver
/// once setup installed it. What changed. Its data folder is the
/// webmail's, so the webmail user reads and writes there: root would
/// follow links it put in.
pub fn settings(panel_port: u16) -> std::io::Result<Vec<&'static str>> {
	let dir = Path::new(DATA).join(DEFAULT);
	if !dir.exists() {
		return Ok(vec![]);
	}
	let mut changed = vec![];
	if own_configs()? {
		changed.push("webmail: its settings folder belongs to it again");
	}
	let plugin = Path::new(PLUGINS).join(PLUGIN).join("index.php").exists();

	let path = dir.join("configs/application.ini");
	let old = as_webmail("cat \"$1\" 2>/dev/null || true", &[&path], "")?;
	let mut ini = old.clone();
	set_ini(&mut ini, "security", "allow_admin_panel", "Off");
	if plugin {
		set_ini(&mut ini, "plugins", "enable", "On");
		set_ini(
			&mut ini,
			"plugins",
			"enabled_list",
			&format!("\"{PLUGIN}\""),
		);
	}
	if ini != old {
		write_private(&path, &ini)?;
		changed.push("webmail: admin panel off, password change on");
	}
	if !plugin {
		return Ok(changed);
	}

	let link = dir.join("plugins").join(PLUGIN);
	let target = Path::new(PLUGINS).join(PLUGIN);
	if std::fs::read_link(&link).ok().as_deref() != Some(target.as_path()) {
		as_webmail(
			"mkdir -p \"${1%/*}\" && ln -sfn \"$2\" \"$1\"",
			&[&link, &target],
			"",
		)?;
		changed.push("webmail: linked the change-password plugin");
	}

	let path = dir.join(format!("configs/plugin-{PLUGIN}.json"));
	let config = plugin_config(panel_port, &make_token()?);
	let old = as_webmail("cat \"$1\" 2>/dev/null || true", &[&path], "")?;
	if old != config {
		write_private(&path, &config)?;
		changed.push("webmail: password change settings");
	}
	Ok(changed)
}

/// Gives the settings folder and root's files in it to the webmail user:
/// older versions wrote them as root, and the webmail can't add its
/// plugin settings next to them. The folders above are the webmail's, so
/// it walks down by handle and never follows a link.
fn own_configs() -> std::io::Result<bool> {
	use std::os::unix::fs::{MetadataExt as _, fchown};

	let Ok(dir) = open_nofollow(None, DATA, libc::O_DIRECTORY)
		.and_then(|d| open_nofollow(Some(&d), "_data_", libc::O_DIRECTORY))
		.and_then(|d| open_nofollow(Some(&d), "_default_", libc::O_DIRECTORY))
		.and_then(|d| open_nofollow(Some(&d), "configs", libc::O_DIRECTORY))
	else {
		return Ok(false);
	};
	let (uid, gid) = crate::apply::user_ids(USER)
		.ok_or_else(|| std::io::Error::other("no webmail user"))?;

	let mut changed = false;
	if dir.metadata()?.uid() == 0 {
		fchown(&dir, Some(uid), Some(gid))?;
		changed = true;
	}

	let list = format!("/proc/self/fd/{}", dir.as_raw_fd());
	for entry in std::fs::read_dir(list)? {
		let name = entry?.file_name();
		let Some(name) = name.to_str() else { continue };
		let Ok(file) = open_nofollow(Some(&dir), name, libc::O_NONBLOCK) else {
			continue;
		};
		let meta = file.metadata()?;
		if meta.is_file() && meta.uid() == 0 && meta.nlink() == 1 {
			fchown(&file, Some(uid), Some(gid))?;
			changed = true;
		}
	}
	Ok(changed)
}

/// Opens `name` read only, in `dir` if given, failing on a link.
fn open_nofollow(
	dir: Option<&std::fs::File>,
	name: &str,
	flags: i32,
) -> std::io::Result<std::fs::File> {
	use std::os::fd::FromRawFd as _;

	let name = std::ffi::CString::new(name)?;
	let at = dir.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
	let flags = flags
		| libc::O_RDONLY
		| libc::O_NOFOLLOW
		| libc::O_CLOEXEC
		| libc::O_NOCTTY;
	// SAFETY: name is a valid C string and at an open folder or AT_FDCWD
	let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
	if fd < 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: fd was just opened and nothing else owns it
	Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Writes a file only the webmail reads.
fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
	as_webmail(
		"umask 077 && mkdir -p \"${1%/*}\" && cat > \"$1\"",
		&[path],
		content,
	)
	.map(|_| ())
}

/// Runs `sh -c script` with `args` as the webmail user, `input` on its
/// stdin; its output.
fn as_webmail(
	script: &str,
	args: &[&Path],
	input: &str,
) -> std::io::Result<String> {
	use std::io::Write as _;
	use std::process::{Command, Stdio};

	let mut child = Command::new("runuser")
		.args(["-u", USER, "--", "sh", "-c", script, "sh"])
		.args(args)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()?;
	child.stdin.take().unwrap().write_all(input.as_bytes())?;
	let out = child.wait_with_output()?;
	if !out.status.success() {
		return Err(std::io::Error::other(format!(
			"{script}: {}",
			String::from_utf8_lossy(&out.stderr).trim()
		)));
	}
	String::from_utf8(out.stdout).map_err(std::io::Error::other)
}

/// The change-password plugin's settings: SnappyMail's checks of a new
/// password, the breach check, genco's driver for every address.
fn plugin_config(panel_port: u16, token: &str) -> String {
	serde_json::to_string_pretty(&serde_json::json!({
		"plugin": {
			"pass_min_length": 10,
			"pass_min_strength": 70,
			"check_hibp": true,
			"driver_genco_enabled": true,
			"driver_genco_allowed_emails": "*",
			"genco_url": format!(
				"http://127.0.0.1:{panel_port}/api/webmail/password"
			),
			"genco_token": token,
		}
	}))
	.unwrap()
		+ "\n"
}

/// Sets `key = value` in `[section]` of an INI text, adding the key or
/// the section when missing.
fn set_ini(ini: &mut String, section: &str, key: &str, value: &str) {
	let line = format!("{key} = {value}");
	let mut current = "";
	let mut header = None;
	let mut lines: Vec<String> = ini.lines().map(String::from).collect();
	for (i, l) in lines.iter_mut().enumerate() {
		let t = l.trim();
		if let Some(name) =
			t.strip_prefix('[').and_then(|t| t.strip_suffix(']'))
		{
			current = name;
			if name == section {
				header = Some(i);
			}
			continue;
		}
		let found = t
			.split_once('=')
			.is_some_and(|(k, _)| k.trim() == key && current == section);
		if found {
			*l = line;
			*ini = lines.join("\n") + "\n";
			return;
		}
	}
	match header {
		Some(i) => lines.insert(i + 1, line),
		None => lines.extend([format!("[{section}]"), line]),
	}
	*ini = lines.join("\n") + "\n";
}

/// SnappyMail's sample domains (gmail, hotmail) would let anyone use it
/// for other servers: only genco's files stay.
pub fn remove_other_domains() -> Vec<PathBuf> {
	let dir = PathBuf::from(DATA).join("_data_/_default_/domains");
	let mut removed = vec![];
	for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
		let path = entry.path();
		let ours = path
			.file_name()
			.is_some_and(|n| n == "default.json" || n == "disabled");
		if !ours && std::fs::remove_file(&path).is_ok() {
			removed.push(path);
		}
	}
	removed
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn domain_setting_is_json_for_this_server() {
		let v: serde_json::Value =
			serde_json::from_str(&domain_json()).unwrap();
		assert_eq!(v["IMAP"]["port"], 993);
		assert_eq!(v["SMTP"]["port"], 465);
		assert_eq!(v["SMTP"]["useAuth"], true);
		assert_eq!(v["Sieve"]["enabled"], false);
	}

	#[test]
	fn ini_keys_are_set_in_their_section() {
		let mut ini =
			"[labs]\nenable = Off\n\n[plugins]\n; on?\nenable = Off\n"
				.to_string();
		set_ini(&mut ini, "plugins", "enable", "On");
		set_ini(&mut ini, "plugins", "enabled_list", "\"change-password\"");
		set_ini(&mut ini, "security", "allow_admin_panel", "Off");
		assert_eq!(
			ini,
			"[labs]\nenable = Off\n\n[plugins]\n\
			enabled_list = \"change-password\"\n; on?\nenable = On\n\
			[security]\nallow_admin_panel = Off\n"
		);

		let mut empty = String::new();
		set_ini(&mut empty, "security", "allow_admin_panel", "Off");
		assert_eq!(empty, "[security]\nallow_admin_panel = Off\n");
	}

	#[test]
	fn the_newest_plugin_release_and_nothing_for_the_shell() {
		let packages = r#"[
			{"id": "change-password", "version": "3.2.1"},
			{"id": "change-password", "version": "3.10.0"},
			{"id": "change-password", "version": "9; rm -rf /"},
			{"id": "change-password-ldap", "version": "9.0"}
		]"#;
		assert_eq!(
			plugin_release(packages).unwrap(),
			(
				"plugins/change-password-3.10.0.tgz".to_string(),
				"3.10.0".to_string()
			)
		);
		assert!(plugin_release("[]").is_err());
	}

	#[test]
	fn the_driver_asks_genco_on_localhost() {
		let v: serde_json::Value =
			serde_json::from_str(&plugin_config(4100, "k")).unwrap();
		let p = &v["plugin"];
		assert_eq!(
			p["genco_url"],
			"http://127.0.0.1:4100/api/webmail/password"
		);
		assert_eq!(p["genco_token"], "k");
		assert_eq!(p["driver_genco_enabled"], true);
		assert_eq!(p["pass_min_length"], 10);
		// the plugin finds the driver as change-password-genco/driver.php
		assert!(DRIVER.contains("class ChangePasswordgencoDriver"));
	}

	#[test]
	fn the_unit_binds_no_tcp_port_but_port_0() {
		let u = service();
		assert!(u.contains("SocketBindDeny=tcp:1-65535\n"));
		assert!(!u.contains("SocketBindAllow"));
	}

	#[test]
	fn no_webmail_over_http() {
		let s = site("mail.x.ch", false);
		assert!(!s.contains("fastcgi_pass"));
		assert!(site("mail.x.ch", true).contains("fastcgi_pass"));
	}
}
