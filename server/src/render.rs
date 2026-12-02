//! The config files genco writes, rendered from the database. Pure, so
//! `apply` writes them and the config view compares them with the disk.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::hosting::{Domain, Group, Kind, PhpSettings};
use crate::procs::{APP_PORTS, Schedule, TAKEN, Worker};

pub const HEADER: &str = "# written by genco, changes here are overwritten";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
	pub path: PathBuf,
	pub content: String,
	/// only root and this group's user may read it, others can read
	/// every file without
	pub private_to: Option<String>,
}

pub fn group_user(group: &str) -> String {
	format!("g-{group}")
}

pub fn group_dir(group: &str) -> PathBuf {
	PathBuf::from("/srv/genco").join(group)
}

pub fn slice(group: &str) -> String {
	format!("genco-{group}.slice")
}

pub fn php_unit(group: &str, version: &str) -> String {
	format!("genco-{group}-php{version}.service")
}

pub fn app_unit(group: &str, domain: &str) -> String {
	format!("genco-{group}-{domain}.service")
}

/// An app that restarts without downtime has two units: A is the usual
/// one, B its twin on another port. A restart starts the one that
/// doesn't run, nginx switches to it once it listens, then the old one
/// stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
	A,
	B,
}

impl Slot {
	pub fn other(self) -> Self {
		match self {
			Self::A => Self::B,
			Self::B => Self::A,
		}
	}
}

/// The slot nginx proxies to; always A without zero downtime.
pub fn live_slot(domain: &Domain) -> Slot {
	if domain.zero_downtime && domain.slot_b {
		Slot::B
	} else {
		Slot::A
	}
}

/// The slots that have a unit.
pub fn slots(domain: &Domain) -> &'static [Slot] {
	if domain.zero_downtime {
		&[Slot::A, Slot::B]
	} else {
		&[Slot::A]
	}
}

/// `_` can't be in a domain name: no other domain's unit has this name.
pub fn slot_unit(group: &str, domain: &str, slot: Slot) -> String {
	match slot {
		Slot::A => app_unit(group, domain),
		Slot::B => format!("genco-{group}-{domain}_b.service"),
	}
}

/// The unit of the app that runs now.
pub fn live_unit(group: &str, domain: &Domain) -> String {
	slot_unit(group, &domain.name, live_slot(domain))
}

/// How a deploy restarts an app.
#[derive(Debug, PartialEq, Eq)]
pub enum Restart {
	InPlace {
		unit: String,
	},
	/// start `start`, wait for `port`, point nginx at `to`, stop `stop`
	Switch {
		start: String,
		port: u16,
		to: Slot,
		stop: String,
	},
}

pub fn restart(group: &str, domain: &Domain) -> Restart {
	let live = live_slot(domain);
	if !domain.zero_downtime {
		return Restart::InPlace {
			unit: slot_unit(group, &domain.name, live),
		};
	}
	let to = live.other();
	Restart::Switch {
		start: slot_unit(group, &domain.name, to),
		port: slot_port(domain, to),
		to,
		stop: slot_unit(group, &domain.name, live),
	}
}

pub fn worker_unit(group: &str, name: &str) -> String {
	format!("genco-{group}-worker-{name}.service")
}

/// The service a schedule's timer starts; the timer is `.timer`.
pub fn schedule_unit(group: &str, name: &str) -> String {
	format!("genco-{group}-cron-{name}.service")
}

pub fn schedule_timer(group: &str, name: &str) -> String {
	format!("genco-{group}-cron-{name}.timer")
}

pub fn worker_script(group: &str, name: &str) -> PathBuf {
	PathBuf::from("/etc/genco/workers").join(format!("{group}-{name}.sh"))
}

pub fn schedule_script(group: &str, name: &str) -> PathBuf {
	PathBuf::from("/etc/genco/schedules").join(format!("{group}-{name}.sh"))
}

/// A worker waits for its first release like an app.
pub fn worker_ready(group: &str, w: &Worker) -> bool {
	group_dir(group).join(&w.dir).exists()
}

/// The PHP of the group's first PHP domain is `php` for its commands
/// (deploy steps, workers, schedules); the folder has links that
/// `genco setup` creates.
pub fn php_cli(group: &Group) -> Option<&str> {
	group
		.domains
		.iter()
		.filter(|d| d.kind == Kind::Php)
		.find_map(|d| d.php_version.as_deref())
}

pub fn php_bin_dir(version: &str) -> String {
	format!("/usr/local/lib/genco/php{version}")
}

/// PATH of a group's commands, with its PHP first.
pub fn group_path(group: &Group) -> String {
	let mut path = String::new();
	if let Some(v) = php_cli(group) {
		path.push_str(&format!("{}:", php_bin_dir(v)));
	}
	path.push_str("/usr/local/bin:/usr/bin:/bin");
	path
}

pub fn nginx_config(domain: &str) -> PathBuf {
	PathBuf::from("/etc/nginx/genco").join(format!("{domain}.conf"))
}

pub fn php_config(group: &str, version: &str) -> PathBuf {
	PathBuf::from("/etc/genco/php").join(format!("{group}-{version}.conf"))
}

fn php_socket(group: &str, version: &str) -> String {
	format!("/run/genco/{group}/php{version}/fpm.sock")
}

pub fn app_script(domain: &str) -> PathBuf {
	PathBuf::from("/etc/genco/apps").join(format!("{domain}.sh"))
}

/// The app's environment variables, root's alone (systemd reads it).
pub fn app_env(domain: &str) -> PathBuf {
	PathBuf::from("/etc/genco/apps").join(format!("{domain}.env"))
}

/// An app waits for its first release: its directory isn't there yet.
pub fn app_ready(group: &str, domain: &Domain) -> bool {
	group_dir(group).join(&domain.root).exists()
}

/// The key a group fetches its repository with (`.pub` beside it).
pub fn deploy_key_path(group: &str) -> PathBuf {
	group_dir(group).join(".ssh/deploy_key")
}

pub fn unit_path(unit: &str) -> PathBuf {
	PathBuf::from("/etc/systemd/system").join(unit)
}

pub const FIREWALL: &str = "/etc/genco/nftables.conf";
pub const RESERVED_PORTS: &str = "/etc/sysctl.d/60-genco.conf";

/// Above it slot A's port would be another domain's slot B, insert_domain
/// refuses such ids.
pub const MAX_DOMAIN_ID: i64 = 9999;

/// Node and Rust apps listen on 127.0.0.1 on this port, see `firewall`;
/// slot B on its own (workers can't take either, see procs).
pub fn slot_port(domain: &Domain, slot: Slot) -> u16 {
	let base = match slot {
		Slot::A => *APP_PORTS.start(),
		Slot::B => SLOT_B,
	};
	base + domain.id as u16
}

/// where slot B starts in `procs::APP_PORTS`
pub const SLOT_B: u16 = 30000;

/// The public ports of the workers, open in the firewall.
pub fn public_ports(groups: &[Group]) -> Vec<u16> {
	let mut ports: Vec<u16> = groups
		.iter()
		.flat_map(|g| &g.workers)
		.filter_map(|w| w.port)
		.collect();
	ports.sort();
	ports.dedup();
	ports
}

/// The ports genco's units and services listen on, kept out of the
/// kernel's ephemeral range: an app may bind port 0 (see `sandbox`),
/// without this it could do so until it gets another app's slot B, a
/// worker's port or Redis' while that one restarts, also when the range
/// was widened. A unit that binds its port explicitly still gets it.
/// Also for IPv6.
pub fn reserved_ports(groups: &[Group], panel_port: u16) -> String {
	let mut ports = public_ports(groups);
	ports.push(panel_port);
	// the databases, Redis, Rspamd, postsrsd, Dovecot's ManageSieve
	ports.extend(TAKEN);
	ports.retain(|p| !APP_PORTS.contains(p));
	ports.sort();
	ports.dedup();
	let mut list: Vec<String> = ports.iter().map(|p| p.to_string()).collect();
	// the apps' slots A and B, see slot_port
	list.push(format!("{}-{}", APP_PORTS.start(), APP_PORTS.end()));
	format!(
		"{HEADER}
net.ipv4.ip_local_reserved_ports = {}
",
		list.join(",")
	)
}

pub fn has_app(domain: &Domain) -> bool {
	matches!(domain.kind, Kind::Node | Kind::Rust)
}

/// The PHP versions the group's domains use.
pub fn php_versions(group: &Group) -> Vec<&str> {
	let mut versions: Vec<&str> = group
		.domains
		.iter()
		.filter_map(|d| d.php_version.as_deref())
		.collect();
	versions.sort();
	versions.dedup();
	versions
}

/// Every file of a group. `certs` are the domains that have a
/// certificate, they get https.
/// The group's SMTP login for its apps (host, user, password), once it
/// has mail domains and the mail host its certificate.
fn smtp(group: &Group) -> Option<(&str, &str, &str)> {
	if group.mail_domains.is_empty() {
		return None;
	}
	let (password, _) = group.smtp.as_ref()?;
	let host = group.mail_host.as_deref()?;
	Some((host, group.user.as_str(), password.as_str()))
}

pub fn group_files(group: &Group, certs: &HashSet<String>) -> Vec<File> {
	let g = &group.name;
	let mut files = vec![File {
		path: unit_path(&slice(g)),
		content: slice_unit(group),
		private_to: None,
	}];

	for v in php_versions(group) {
		files.push(File {
			path: php_config(g, v),
			content: php_pool(g, v, &group.php),
			private_to: Some(group_user(g)),
		});
		files.push(File {
			path: unit_path(&php_unit(g, v)),
			content: php_service(group, v),
			private_to: None,
		});
	}

	for d in &group.domains {
		let cert = certs.contains(&d.name);
		files.push(File {
			path: nginx_config(&d.name),
			content: nginx_site(group, d, cert),
			private_to: None,
		});
		if d.www {
			let www = format!("www.{}", d.name);
			let cert = certs.contains(&www);
			files.push(File {
				path: nginx_config(&www),
				content: www_redirect(d, &www, cert),
				private_to: None,
			});
		}
		if has_app(d) {
			files.push(File {
				path: app_script(&d.name),
				content: format!(
					"{HEADER}: change the command in the panel\n{}\n",
					d.command.as_deref().unwrap_or_default()
				),
				private_to: Some(group_user(g)),
			});
			files.push(File {
				path: app_env(&d.name),
				content: crate::appenv::file(&d.env, smtp(group)),
				private_to: Some("root".into()),
			});
			for &slot in slots(d) {
				files.push(File {
					path: unit_path(&slot_unit(g, &d.name, slot)),
					content: app_service(group, d, slot),
					private_to: None,
				});
			}
		}
	}

	for w in &group.workers {
		files.push(File {
			path: worker_script(g, &w.name),
			content: format!("{HEADER}\n{}\n", w.command),
			private_to: Some(group_user(g)),
		});
		files.push(File {
			path: unit_path(&worker_unit(g, &w.name)),
			content: worker_service(group, w),
			private_to: None,
		});
	}
	for s in &group.schedules {
		files.push(File {
			path: schedule_script(g, &s.name),
			content: format!("{HEADER}\n{}\n", s.command),
			private_to: Some(group_user(g)),
		});
		files.push(File {
			path: unit_path(&schedule_unit(g, &s.name)),
			content: schedule_service(group, s),
			private_to: None,
		});
		files.push(File {
			path: unit_path(&schedule_timer(g, &s.name)),
			content: schedule_timer_unit(g, s),
			private_to: None,
		});
	}

	files.push(File {
		path: PathBuf::from(format!("/etc/logrotate.d/genco-{g}")),
		content: logrotate(g),
		private_to: None,
	});

	files
}

/// The group's own logs (php-fpm, PHP errors). As the group's user: the
/// directory is theirs. php-fpm and PHP append, so a copy and truncate
/// needs no reopen.
fn logrotate(g: &str) -> String {
	format!(
		"{HEADER}
{dir}/logs/*.log {{
	su {user} {user}
	daily
	missingok
	rotate 14
	compress
	delaycompress
	notifempty
	copytruncate
}}
",
		dir = group_dir(g).display(),
		user = group_user(g),
	)
}

/// The panel itself, proxied to genco's listen address.
pub fn panel_file(domain: &str, listen: &str, cert: bool) -> File {
	let body = format!(
		"\taccess_log /var/log/nginx/genco/{domain}.access.log genco_panel;
	# its own error log with only the worst: nginx writes the request with
	# its query there, the event stream's has the session token
	error_log /var/log/nginx/genco/{domain}.error.log crit;
	add_header Strict-Transport-Security \"max-age=31536000\" always;
	# uploads of the file manager
	client_max_body_size 2g;

	location / {{
		proxy_pass http://{listen};
		proxy_set_header Host $host;
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
		proxy_set_header X-Forwarded-Proto $scheme;
		# the event stream (SSE) must not be buffered or time out
		proxy_buffering off;
		proxy_read_timeout 1h;
	}}

	location = /api/users/login {{
		limit_req zone=genco_login burst=5 nodelay;
		proxy_pass http://{listen};
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
	}}
"
	);
	File {
		path: nginx_config(domain),
		content: server_blocks(domain, cert, &body),
		private_to: None,
	}
}

/// An old name of the panel: every page redirects to the new one, except
/// the API, which runners, CI jobs and webhooks call and they don't
/// follow redirects.
pub fn panel_redirect_file(
	old: &str,
	new: &str,
	listen: &str,
	cert: bool,
) -> File {
	let body = format!(
		"\taccess_log /var/log/nginx/genco/{old}.access.log genco_panel;
	error_log /var/log/nginx/genco/{old}.error.log crit;
	# artifacts of the runners
	client_max_body_size 2g;

	location /api/ {{
		proxy_pass http://{listen};
		proxy_set_header Host $host;
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
		proxy_set_header X-Forwarded-Proto $scheme;
		proxy_buffering off;
		proxy_read_timeout 1h;
	}}

	location = /api/users/login {{
		limit_req zone=genco_login burst=5 nodelay;
		proxy_pass http://{listen};
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
	}}

	location / {{
		return 308 https://{new}$request_uri;
	}}
"
	);
	File {
		path: nginx_config(old),
		content: server_blocks(old, cert, &body),
		private_to: None,
	}
}

/// A port 80 server that answers ACME challenges, with a certificate it
/// redirects to a 443 server with `body`. 308, not 301: a POST stays a
/// POST with its body (a server-side GraphQL call to an http:// URL).
pub fn server_blocks(domain: &str, cert: bool, body: &str) -> String {
	let https =
		"\tlocation / {\n\t\treturn 308 https://$host$request_uri;\n\t}\n";
	blocks(domain, cert, body, https)
}

/// Like server_blocks, with a certificate the port 80 server has
/// `http_body` instead.
fn blocks(domain: &str, cert: bool, body: &str, http_body: &str) -> String {
	let http = format!(
		"server {{
	listen 80;
	listen [::]:80;
	server_name {domain};

	# ^~: no regex location of the extra config takes the challenges
	location ^~ /.well-known/acme-challenge/ {{
		root /var/lib/genco-acme;
	}}
"
	);

	if !cert {
		return format!("{HEADER}\n{http}\n{body}}}\n");
	}

	format!(
		"{HEADER}\n{http}
{http_body}}}

server {{
	listen 443 ssl;
	listen [::]:443 ssl;
	http2 on;
	server_name {domain};
	ssl_certificate /etc/letsencrypt/live/{domain}/fullchain.pem;
	ssl_certificate_key /etc/letsencrypt/live/{domain}/privkey.pem;

{body}}}
"
	)
}

/// www.<domain> sends every request to the domain (308 like the https
/// redirect), over https once the www name has its certificate; a
/// redirect domain's straight to its target.
fn www_redirect(d: &Domain, www: &str, cert: bool) -> String {
	if d.kind == Kind::Redirect {
		return redirect_site(d, www, cert);
	}
	let body = format!(
		"\tlocation / {{\n\t\treturn 308 https://{}$request_uri;\n\t}}\n",
		d.name
	);
	server_blocks(www, cert, &body)
}

/// A redirect domain (or its www name) sends every request but the ACME
/// challenges to its target, over http too: one hop. With the path kept
/// the request's comes after the target, without its trailing slash.
/// The extra config only goes where other kinds have it: the domain's
/// https server, or its port 80 one while there is no certificate.
fn redirect_site(d: &Domain, name: &str, cert: bool) -> String {
	let ret = match d.target.as_deref() {
		Some(t) if d.keep_path => format!(
			"return {} {}$request_uri;",
			d.redirect_status,
			t.trim_end_matches('/')
		),
		Some(t) => format!("return {} {t};", d.redirect_status),
		// set_domain refuses that, a broken row answers instead of
		// sending the requests somewhere made up
		None => {
			tracing::error!("redirect domain {} has no target", d.name);
			"return 503;".into()
		}
	};
	let http = format!(
		"\taccess_log /var/log/nginx/genco/{name}.access.log;
	error_log /var/log/nginx/genco/{name}.error.log;

	location / {{
		{ret}
	}}
"
	);
	let mut body = http.clone();
	if name == d.name {
		push_extra(&mut body, d);
	}
	blocks(name, cert, &body, &http)
}

fn push_extra(body: &mut String, d: &Domain) {
	let extra = d.nginx_extra.trim();
	if !extra.is_empty() {
		body.push_str("\n\t# extra config of the domain\n");
		for line in extra.lines() {
			body.push_str(&format!("\t{line}\n"));
		}
	}
}

fn nginx_site(group: &Group, d: &Domain, cert: bool) -> String {
	let root = group_dir(&group.name).join(&d.root);
	let root = root.display();
	let name = &d.name;

	let mut body = format!(
		"\taccess_log /var/log/nginx/genco/{name}.access.log;
	error_log /var/log/nginx/genco/{name}.error.log;
	client_max_body_size {max_body}m;
",
		// uploads of the sites, a bit more than PHP's own limit
		max_body = (group.php.upload_mb + 8).max(64),
	);

	// nginx may read every group's files: a link only counts when it and
	// its target have the same owner, one group can't link to another's
	// (also in the public folder of an app)
	body.push_str("\tdisable_symlinks if_not_owner;\n");

	// nothing of the group's runs or is served, a redirect has nothing
	if group.quarantine.is_some() && d.kind != Kind::Redirect {
		body.push_str(QUARANTINE_PAGE);
		return server_blocks(name, cert, &body);
	}

	match d.kind {
		Kind::Static => body.push_str(&format!(
			"	root {root};
	index index.html;

	# the site's own 404.html when it has one, nginx's page otherwise
	error_page 404 /404.html;
	location = /404.html {{
		internal;
		log_not_found off;
	}}

	location / {{
		try_files $uri $uri/ =404;
	}}

	location ~ /\\.(?!well-known) {{
		deny all;
	}}
"
		)),
		Kind::Php => body.push_str(&format!(
			"	root {root};
	index index.php index.html;

	location / {{
		try_files $uri $uri/ /index.php?$query_string;
	}}

	location ~ \\.php$ {{
		try_files $fastcgi_script_name =404;
		include fastcgi_params;
		fastcgi_param SCRIPT_FILENAME $realpath_root$fastcgi_script_name;
		fastcgi_param DOCUMENT_ROOT $realpath_root;
		fastcgi_pass unix:{};
		fastcgi_read_timeout {timeout};
	}}

	location ~ /\\.(?!well-known) {{
		deny all;
	}}
",
			php_socket(&group.name, d.php_version.as_deref().unwrap_or("")),
			timeout = (group.php.max_execution_s + 30).max(300),
		)),
		Kind::Node | Kind::Rust => body.push_str(&format!(
			"{}
	location {} {{
		proxy_pass http://127.0.0.1:{};
		proxy_http_version 1.1;
		proxy_set_header Host $host;
		proxy_set_header X-Real-IP $remote_addr;
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
		proxy_set_header X-Forwarded-Proto $scheme;
		proxy_set_header Upgrade $http_upgrade;
		proxy_set_header Connection $connection_upgrade;
		proxy_read_timeout 300;
	}}
",
			public_files(group, d),
			if d.public_dir.is_some() { "@app" } else { "/" },
			slot_port(d, live_slot(d))
		)),
		Kind::Proxy => {
			let upstream = d.upstream.as_deref().unwrap_or("http://127.0.0.1");
			// https upstreams get the domain's name in the handshake
			let sni = if upstream.starts_with("https://") {
				"\t\tproxy_ssl_server_name on;\n\t\tproxy_ssl_name $host;\n"
			} else {
				""
			};
			body.push_str(&format!(
				"
	location / {{
		proxy_pass {upstream};
		proxy_http_version 1.1;
		proxy_set_header Host $host;
		proxy_set_header X-Real-IP $remote_addr;
		proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
		proxy_set_header X-Forwarded-Proto $scheme;
		proxy_set_header Upgrade $http_upgrade;
		proxy_set_header Connection $connection_upgrade;
		proxy_read_timeout 300;
{sni}	}}
"
			));
		}
		// no files, no logs of the site's own besides its redirect
		Kind::Redirect => return redirect_site(d, name, cert),
	}

	push_extra(&mut body, d);
	server_blocks(name, cert, &body)
}

/// What every page of a site in quarantine answers.
const QUARANTINE_PAGE: &str = "
	location / {
		default_type text/html;
		add_header Retry-After 3600 always;
		return 503 '<!doctype html><meta charset=utf-8><title>Maintenance</title><p>This site is down for maintenance.</p>';
	}
";

/// nginx serves the files of the public folder itself, everything else
/// goes to the app.
fn public_files(group: &Group, d: &Domain) -> String {
	let Some(dir) = &d.public_dir else {
		return String::new();
	};
	format!(
		"
	root {}/{dir};

	location / {{
		try_files $uri @app;
	}}

	location ~ /\\.(?!well-known) {{
		deny all;
	}}
",
		group_dir(&group.name).display()
	)
}

/// apply sets them on the running slice too, systemd reads a changed
/// slice's file but doesn't apply it until a unit starts in it.
fn slice_unit(group: &Group) -> String {
	format!(
		"{HEADER}: change the limits in the panel or with genco group set
[Unit]
Description=Limits of the group {g}

[Slice]
{}
",
		group.limits.unit_properties().join("\n"),
		g = group.name,
	)
}

/// ImageMagick (PHP's Imagick) keeps a large photo's pixels in memory,
/// 500 MB and more: with these limits it goes to its disk cache instead of
/// pushing the group over its memory limit. ImageMagick reads them when
/// PHP starts, so they are in the units' environment; an app's .env comes
/// too late, only `Imagick::setResourceLimit()` in its code changes them.
fn magick_env(group: &Group) -> Option<String> {
	php_cli(group)?;
	let mb = group.limits.magick_memory_mb();
	Some(format!(
		"MAGICK_MEMORY_LIMIT={mb}MiB MAGICK_MAP_LIMIT={}MiB \
		MAGICK_THREAD_LIMIT=1",
		2 * mb
	))
}

/// genco's own state, the groups' processes never see it (`-`: fine if
/// it doesn't exist)
pub const HIDDEN: &[&str] = &[
	"-/var/lib/genco",
	"-/var/backups/genco",
	"-/etc/genco/config.toml",
	"-/etc/genco/secrets.key",
	"-/etc/genco/restic-password",
	"-/etc/genco/mail",
	"-/etc/genco/dkim",
];

/// Denies binding every TCP port but port 0: clients (SMTP) bind it before
/// they connect and the kernel picks an ephemeral one, `any` would deny
/// that too. UDP stays open, resolvers like hickory bind a random port of
/// their own; the firewall drops inbound UDP and genco listens on none.
pub const BIND_DENY: &str = "SocketBindDeny=tcp:1-65535";

/// Runs as the group's user and only sees its own files. `bind` is the
/// one port it may listen on: a free port of another app or of the panel
/// would otherwise be open to any group while its owner restarts. Port 0
/// can't land on one of them, see `reserved_ports`.
fn sandbox(g: &str, bind: Option<u16>) -> String {
	let bind = match bind {
		Some(port) => format!("SocketBindAllow=tcp:{port}\n"),
		None => String::new(),
	};
	format!(
		"{bind}{deny}
User={user}
Group={user}
Slice={slice}
UMask=0027
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths={dir}
InaccessiblePaths={hidden}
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
",
		deny = BIND_DENY,
		user = group_user(g),
		slice = slice(g),
		dir = group_dir(g).display(),
		hidden = HIDDEN.join(" "),
	)
}

fn php_pool(g: &str, v: &str, php: &PhpSettings) -> String {
	let dir = group_dir(g);
	let dir = dir.display();
	// ini files comment with ;
	let header = HEADER.replacen('#', ";", 1);
	format!(
		"{header}
[global]
error_log = {dir}/logs/php{v}-fpm.log

[{g}]
listen = {sock}
listen.mode = 0660
pm = ondemand
pm.max_children = 10
pm.process_idle_timeout = 60s
catch_workers_output = yes
php_admin_value[open_basedir] = {dir}/:/tmp/:/usr/share/php/
php_admin_value[session.save_path] = {dir}/tmp
php_admin_value[upload_tmp_dir] = {dir}/tmp
php_admin_value[error_log] = {dir}/logs/php-error.log
php_admin_flag[log_errors] = on
php_admin_value[memory_limit] = {memory}M
php_admin_value[upload_max_filesize] = {upload}M
php_admin_value[post_max_size] = {post}M
php_admin_value[max_execution_time] = {time}
php_admin_value[max_input_vars] = {vars}
php_admin_value[sendmail_path] = \"/usr/bin/msmtp --host=127.0.0.1 --port=25 --read-envelope-from -t\"
",
		sock = php_socket(g, v),
		memory = php.memory_mb,
		upload = php.upload_mb,
		post = php.upload_mb + 8,
		time = php.max_execution_s,
		vars = php.max_input_vars,
	)
}

fn php_service(group: &Group, v: &str) -> String {
	let g = &group.name;
	let magick = match magick_env(group) {
		Some(env) => format!("Environment={env}\n"),
		None => String::new(),
	};
	format!(
		"{HEADER}
[Unit]
Description=PHP {v} of the group {g}
After=network.target

[Service]
Type=notify
{magick}ExecStart=/usr/sbin/php-fpm{v} --nodaemonize --fpm-config {conf}
ExecReload=/bin/kill -USR2 $MAINPID
RuntimeDirectory=genco/{g}/php{v}
RuntimeDirectoryMode=0750
Restart=on-failure
{sandbox}
[Install]
WantedBy=multi-user.target
",
		conf = php_config(g, v).display(),
		sandbox = sandbox(g, None),
	)
}

fn app_service(group: &Group, d: &Domain, slot: Slot) -> String {
	let g = &group.name;
	let port = slot_port(d, slot);
	let kind = if d.kind == Kind::Node { "Node" } else { "Rust" };
	let node = if d.kind == Kind::Node {
		"Environment=NODE_ENV=production\n"
	} else {
		""
	};
	// an app may need the group's PHP (a Craft backend) when it starts
	let php: Vec<String> =
		php_versions(group).iter().map(|v| php_unit(g, v)).collect();
	let php = if php.is_empty() {
		String::new()
	} else {
		format!("Wants={0}\nAfter={0}\n", php.join(" "))
	};
	format!(
		"{HEADER}
[Unit]
Description={kind} app {name} of the group {g}
After=network.target mariadb.service
{php}
[Service]
WorkingDirectory={dir}
EnvironmentFile={env}
Environment=HOST=127.0.0.1 PORT={port}
{node}ExecStart=/bin/sh {script}
Restart=always
RestartSec=3
{sandbox}
[Install]
WantedBy=multi-user.target
",
		name = d.name,
		dir = group_dir(g).join(&d.root).display(),
		script = app_script(&d.name).display(),
		env = app_env(&d.name).display(),
		sandbox = sandbox(g, Some(port)),
	)
}

/// Environment of a worker or a schedule: the group's PHP first in PATH,
/// its directory as HOME, ImageMagick's limits with PHP.
fn group_env(group: &Group) -> String {
	let magick = match magick_env(group) {
		Some(env) => format!(" {env}"),
		None => String::new(),
	};
	format!(
		"Environment=PATH={} HOME={}{magick}\n",
		group_path(group),
		group_dir(&group.name).display()
	)
}

fn worker_service(group: &Group, w: &Worker) -> String {
	let g = &group.name;
	let port = match w.port {
		Some(p) => format!("Environment=HOST=0.0.0.0 PORT={p}\n"),
		None => String::new(),
	};
	format!(
		"{HEADER}
[Unit]
Description=Worker {name} of the group {g}
After=network.target mariadb.service postgresql.service
# one that only crashes fails after a while, the minute check reports it
StartLimitIntervalSec=10min
StartLimitBurst=20

[Service]
WorkingDirectory={dir}
{env}{port}ExecStart=/bin/sh {script}
Restart=always
RestartSec=5
{sandbox}
[Install]
WantedBy=multi-user.target
",
		name = w.name,
		dir = group_dir(g).join(&w.dir).display(),
		env = group_env(group),
		script = worker_script(g, &w.name).display(),
		sandbox = sandbox(g, w.port),
	)
}

fn schedule_service(group: &Group, s: &Schedule) -> String {
	let g = &group.name;
	format!(
		"{HEADER}
[Unit]
Description=Schedule {name} of the group {g}
After=network.target mariadb.service postgresql.service

[Service]
Type=oneshot
WorkingDirectory={dir}
{env}ExecStart=/bin/sh {script}
TimeoutStartSec={timeout}min
{sandbox}",
		name = s.name,
		dir = group_dir(g).join(&s.dir).display(),
		env = group_env(group),
		script = schedule_script(g, &s.name).display(),
		timeout = s.timeout,
		sandbox = sandbox(g, None),
	)
}

fn schedule_timer_unit(g: &str, s: &Schedule) -> String {
	format!(
		"{HEADER}
[Unit]
Description=Timer of the schedule {name} of the group {g}

[Timer]
OnCalendar={every}
AccuracySec=1s

[Install]
WantedBy=timers.target
",
		name = s.name,
		every = s.every,
	)
}

/// Only nginx, root and the app's own group may connect to an app's
/// port, a port on localhost is open to every user otherwise.
/// Local services the groups' processes may not talk to: the panel (its
/// login limit is in nginx), Redis, Rspamd and postsrsd.
const PRIVATE_PORTS: &[u16] = &[6379, 10001, 10002, 11332, 11333, 11334];

/// What blocked addresses can't reach besides the workers' public ports:
/// the sites and the mail. Never ssh, an admin who blocked themselves gets
/// in to unblock.
const BLOCKED_PORTS: &[u16] = &[80, 443, 25, 465, 587, 993];

/// `blocked` are the addresses and ranges of the blocklist (firewall.rs).
pub fn firewall(
	groups: &[Group],
	panel_port: u16,
	blocked: &[String],
) -> String {
	// the input chain of `genco setup` accepts the ports in this set
	let ports = public_ports(groups);
	let mut public = "add set inet filter genco_public { type inet_service; }
flush set inet filter genco_public
"
	.to_string();
	if !ports.is_empty() {
		let list: Vec<String> = ports.iter().map(|p| p.to_string()).collect();
		public.push_str(&format!(
			"add element inet filter genco_public {{ {} }}\n",
			list.join(", ")
		));
	}
	let mut rules = String::new();
	if !groups.is_empty() {
		let users: Vec<String> =
			groups.iter().map(|g| group_user(&g.name)).collect();
		let ports: Vec<String> = std::iter::once(panel_port)
			.chain(PRIVATE_PORTS.iter().copied())
			.map(|p| p.to_string())
			.collect();
		for (family, local) in [("ip", "127.0.0.0/8"), ("ip6", "::1")] {
			rules.push_str(&format!(
				"\t\tmeta skuid {{ {} }} {family} daddr {local} \
				tcp dport {{ {} }} reject with tcp reset\n",
				users.join(", "),
				ports.join(", "),
			));
		}
	}
	for g in groups {
		for d in g.domains.iter().filter(|d| has_app(d)) {
			for &slot in slots(d) {
				// nft resolves the user names when it loads the file
				rules.push_str(&format!(
					"\t\ttcp dport {} meta skuid != {{ 0, www-data, {} }} \
					reject with tcp reset\n",
					slot_port(d, slot),
					group_user(&g.name),
				));
			}
		}
	}

	let mut sets = String::new();
	for (name, kind, v6) in [
		("blocked4", "ipv4_addr", false),
		("blocked6", "ipv6_addr", true),
	] {
		let list: Vec<&str> = blocked
			.iter()
			.filter(|a| a.contains(':') == v6)
			.map(String::as_str)
			.collect();
		let elements = if list.is_empty() {
			String::new()
		} else {
			format!("\t\telements = {{ {} }}\n", list.join(", "))
		};
		sets.push_str(&format!(
			"\tset {name} {{\n\t\ttype {kind}; flags interval; auto-merge;\n\
			{elements}\t}}\n"
		));
	}
	// the ports, never all of them: ssh stays open
	let dports: Vec<String> = BLOCKED_PORTS
		.iter()
		.copied()
		.chain(ports.iter().copied())
		.map(|p| p.to_string())
		.collect();
	let dports = dports.join(", ");

	format!(
		"{HEADER}
{public}
table inet genco
delete table inet genco

table inet genco {{
{sets}
	# before the input chain of `genco setup` accepts them
	chain input {{
		type filter hook input priority filter - 1; policy accept;
		ip saddr @blocked4 tcp dport {{ {dports} }} drop
		ip6 saddr @blocked6 tcp dport {{ {dports} }} drop
	}}
	chain output {{
		type filter hook output priority filter; policy accept;
{rules}	}}
}}
"
	)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::limits;
	use std::path::Path;

	fn domain(id: i64, name: &str, kind: Kind) -> Domain {
		Domain {
			id,
			group_id: 1,
			name: name.into(),
			kind,
			php_version: (kind == Kind::Php).then(|| "8.4".into()),
			root: "public".into(),
			command: matches!(kind, Kind::Node | Kind::Rust)
				.then(|| "node build/index.js".into()),
			nginx_extra: String::new(),
			env: vec![],
			public_dir: None,
			upstream: (kind == Kind::Proxy)
				.then(|| "http://127.0.0.1:8081".into()),
			target: (kind == Kind::Redirect)
				.then(|| "https://soerenmeier.ch/".into()),
			keep_path: true,
			redirect_status: 301,
			www: false,
			zero_downtime: false,
			slot_b: false,
		}
	}

	fn group(domains: Vec<Domain>) -> Group {
		Group {
			id: 1,
			name: "shop".into(),
			client_id: 1,
			user: "g-shop".into(),
			dir: "/srv/genco/shop".into(),
			branch: "main".into(),
			domains,
			..Group::default()
		}
	}

	fn find<'a>(files: &'a [File], path: &str) -> &'a str {
		&files
			.iter()
			.find(|f| f.path == Path::new(path))
			.unwrap_or_else(|| panic!("no file {path}"))
			.content
	}

	#[test]
	fn a_group_in_quarantine_serves_only_the_maintenance_page() {
		let mut g = group(vec![
			domain(1, "shop.ch", Kind::Php),
			domain(2, "app.shop.ch", Kind::Node),
			domain(3, "old.shop.ch", Kind::Redirect),
		]);
		g.quarantine = Some(crate::quarantine::Quarantine {
			reason: "miner".into(),
			by: "agent".into(),
			at: 0,
		});
		let files = group_files(&g, &HashSet::new());
		for site in ["shop.ch", "app.shop.ch"] {
			let conf = find(&files, &format!("/etc/nginx/genco/{site}.conf"));
			assert!(conf.contains("return 503"), "{conf}");
			assert!(!conf.contains("fastcgi_pass"), "{conf}");
			assert!(!conf.contains("proxy_pass"), "{conf}");
		}
		let redirect = find(&files, "/etc/nginx/genco/old.shop.ch.conf");
		assert!(!redirect.contains("return 503"), "{redirect}");
	}

	#[test]
	fn an_old_panel_name_redirects_but_its_api_stays() {
		let f = panel_redirect_file(
			"old.example.ch",
			"panel.example.ch",
			"127.0.0.1:4100",
			true,
		);
		assert_eq!(f.path, Path::new("/etc/nginx/genco/old.example.ch.conf"));
		let site = &f.content;
		assert!(site.contains("server_name old.example.ch;"));
		assert!(site.contains("live/old.example.ch/fullchain.pem"));
		let api = site.find("location /api/ {").unwrap();
		assert!(site[api..].starts_with(
			"location /api/ {\n\t\tproxy_pass http://127.0.0.1:4100;"
		));
		assert!(site.contains(
			"location / {\n\t\treturn 308 https://panel.example.ch$request_uri;"
		));
		// without a certificate the same on port 80
		let f = panel_redirect_file(
			"old.example.ch",
			"panel.example.ch",
			"x",
			false,
		);
		assert!(!f.content.contains("443"));
		assert!(f.content.contains("location /api/ {"));
	}

	#[test]
	fn php_domain_gets_a_pool_and_a_unit() {
		let g = group(vec![domain(1, "admin.shop.ch", Kind::Php)]);
		let files = group_files(&g, &HashSet::new());

		let site = find(&files, "/etc/nginx/genco/admin.shop.ch.conf");
		assert!(site.contains("root /srv/genco/shop/public;"));
		assert!(site.contains("unix:/run/genco/shop/php8.4/fpm.sock"));
		assert!(!site.contains("443"));

		let unit =
			find(&files, "/etc/systemd/system/genco-shop-php8.4.service");
		assert!(unit.contains("User=g-shop"));
		assert!(unit.contains("ReadWritePaths=/srv/genco/shop"));
		assert!(unit.contains("/usr/sbin/php-fpm8.4"));
		assert!(unit.contains("SocketBindDeny=tcp:1-65535\n"));
		assert!(!unit.contains("SocketBindDeny=any"));
		assert!(!unit.contains("udp"));
		assert!(!unit.contains("SocketBindAllow"));
		assert!(site.contains("disable_symlinks if_not_owner;"));
	}

	#[test]
	fn the_slice_has_the_group_s_limits() {
		let mut g = group(vec![]);
		let slice = |g: &Group| {
			group_files(g, &HashSet::new())
				.into_iter()
				.find(|f| {
					f.path == Path::new("/etc/systemd/system/genco-shop.slice")
				})
				.unwrap()
				.content
		};
		// the values from before limits were a setting
		assert!(slice(&g).ends_with(
			"[Slice]\nMemoryHigh=1G\nMemoryMax=1536M\nTasksMax=512\n\
			CPUQuota=150%\n"
		));

		g.limits = limits::Limits {
			memory_max_mb: Some(2560),
			memory_high_mb: Some(2048),
			cpu_percent: Some(200),
			tasks_max: Some(1024),
		};
		assert!(slice(&g).ends_with(
			"[Slice]\nMemoryHigh=2G\nMemoryMax=2560M\nTasksMax=1024\n\
			CPUQuota=200%\n"
		));
	}

	#[test]
	fn php_gets_imagemagick_limits_from_its_soft_limit() {
		let mut g = group(vec![domain(1, "admin.shop.ch", Kind::Php)]);
		g.limits.memory_max_mb = Some(768);
		let files = group_files(&g, &HashSet::new());
		let unit =
			find(&files, "/etc/systemd/system/genco-shop-php8.4.service");
		assert!(unit.contains(
			"Environment=MAGICK_MEMORY_LIMIT=128MiB MAGICK_MAP_LIMIT=256MiB \
			MAGICK_THREAD_LIMIT=1\nExecStart=/usr/sbin/php-fpm8.4"
		));

		// an app without PHP doesn't
		let g = group(vec![domain(1, "shop.ch", Kind::Node)]);
		let files = group_files(&g, &HashSet::new());
		let unit =
			find(&files, "/etc/systemd/system/genco-shop-shop.ch.service");
		assert!(!unit.contains("MAGICK"));
	}

	#[test]
	fn group_logs_are_rotated_as_the_group() {
		let g = group(vec![domain(1, "shop.ch", Kind::Php)]);
		let files = group_files(&g, &HashSet::new());

		let conf = find(&files, "/etc/logrotate.d/genco-shop");
		assert!(conf.contains("/srv/genco/shop/logs/*.log {"));
		assert!(conf.contains("su g-shop g-shop"));
		assert!(conf.contains("rotate 14"));
		assert!(conf.contains("copytruncate"));
	}

	#[test]
	fn static_site_serves_its_own_404_page() {
		let g = group(vec![domain(1, "shop.ch", Kind::Static)]);
		let site = &group_files(&g, &HashSet::new())[1].content;

		assert!(site.contains("error_page 404 /404.html;"));
		assert!(site.contains("location = /404.html {\n\t\tinternal;"));
		assert!(site.contains("log_not_found off;"));
	}

	#[test]
	fn certificate_adds_https_and_redirect() {
		let g = group(vec![domain(1, "shop.ch", Kind::Static)]);
		let certs = HashSet::from(["shop.ch".to_string()]);
		let site = &group_files(&g, &certs)[1].content;

		assert!(site.contains("return 308 https://"));
		assert!(site.contains("listen 443 ssl;"));
		assert!(site.contains("/etc/letsencrypt/live/shop.ch/fullchain.pem"));
		// the challenges still work over http
		assert!(site.contains("acme-challenge"));
	}

	#[test]
	fn www_redirects_to_the_domain_with_its_own_certificate() {
		let mut d = domain(1, "shop.ch", Kind::Static);
		d.www = true;
		let g = group(vec![d]);

		let files = group_files(&g, &HashSet::new());
		let www = find(&files, "/etc/nginx/genco/www.shop.ch.conf");
		assert!(www.contains("server_name www.shop.ch;"));
		assert!(www.contains("return 308 https://shop.ch$request_uri;"));
		assert!(www.contains("acme-challenge"));
		assert!(!www.contains("listen 443"));

		let certs = HashSet::from(["www.shop.ch".to_string()]);
		let files = group_files(&g, &certs);
		let www = find(&files, "/etc/nginx/genco/www.shop.ch.conf");
		assert!(www.contains("/etc/letsencrypt/live/www.shop.ch/"));
		// the domain itself has no certificate yet
		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(!site.contains("listen 443"));
	}

	#[test]
	fn node_app_gets_a_port_and_a_firewall_rule() {
		let g = group(vec![domain(5, "shop.ch", Kind::Node)]);
		let files = group_files(&g, &HashSet::new());

		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(site.contains("proxy_pass http://127.0.0.1:20005;"));
		let unit =
			find(&files, "/etc/systemd/system/genco-shop-shop.ch.service");
		assert!(unit.contains("PORT=20005"));
		assert!(unit.contains("WorkingDirectory=/srv/genco/shop/public"));
		assert!(unit.contains("Slice=genco-shop.slice"));
		assert!(
			unit.contains(
				"SocketBindAllow=tcp:20005\nSocketBindDeny=tcp:1-65535"
			)
		);
		assert!(
			find(&files, "/etc/genco/apps/shop.ch.sh")
				.contains("node build/index.js")
		);

		let fw = firewall(&[g], 4100, &[]);
		assert!(
			fw.contains(
				"tcp dport 20005 meta skuid != { 0, www-data, g-shop }"
			)
		);
		// the panel and the mail services are no business of the groups
		assert!(fw.contains(
			"meta skuid { g-shop } ip daddr 127.0.0.0/8 tcp dport { 4100, 6379"
		));
	}

	#[test]
	fn app_starts_after_the_groups_php() {
		let mut d = domain(5, "shop.ch", Kind::Rust);
		d.zero_downtime = true;
		let g = group(vec![d.clone()]);
		let files = group_files(&g, &HashSet::new());
		let a = find(&files, "/etc/systemd/system/genco-shop-shop.ch.service");
		assert!(!a.contains("php"));

		let g = group(vec![d, domain(6, "admin.shop.ch", Kind::Php)]);
		let files = group_files(&g, &HashSet::new());
		for unit in ["shop.ch", "shop.ch_b"] {
			let path = format!("/etc/systemd/system/genco-shop-{unit}.service");
			let u = find(&files, &path);
			assert!(u.contains("Wants=genco-shop-php8.4.service\n"));
			assert!(u.contains("After=genco-shop-php8.4.service\n"));
			assert!(u.contains("Restart=always\nRestartSec=3\n"));
		}
	}

	#[test]
	fn zero_downtime_adds_slot_b_and_nginx_follows_the_live_slot() {
		let mut d = domain(5, "shop.ch", Kind::Node);
		d.zero_downtime = true;
		let g = group(vec![d.clone()]);
		let files = group_files(&g, &HashSet::new());

		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(site.contains("proxy_pass http://127.0.0.1:20005;"));
		let a = find(&files, "/etc/systemd/system/genco-shop-shop.ch.service");
		assert!(a.contains("PORT=20005"));
		let b =
			find(&files, "/etc/systemd/system/genco-shop-shop.ch_b.service");
		assert!(b.contains("PORT=30005"));
		assert!(
			b.contains("SocketBindAllow=tcp:30005\nSocketBindDeny=tcp:1-65535")
		);
		let fw = firewall(std::slice::from_ref(&g), 4100, &[]);
		assert!(fw.contains("tcp dport 20005 meta skuid"));
		assert!(fw.contains("tcp dport 30005 meta skuid"));

		d.slot_b = true;
		let files = group_files(&group(vec![d.clone()]), &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(site.contains("proxy_pass http://127.0.0.1:30005;"));

		// switched off, slot B is gone and nginx is back at A
		d.zero_downtime = false;
		let g = group(vec![d]);
		let files = group_files(&g, &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(site.contains("proxy_pass http://127.0.0.1:20005;"));
		assert!(!files.iter().any(|f| f.path.ends_with("shop.ch_b.service")));
		assert!(!firewall(&[g], 4100, &[]).contains("30005"));
	}

	#[test]
	fn restart_switches_slots_only_with_zero_downtime() {
		let mut d = domain(5, "shop.ch", Kind::Rust);
		assert_eq!(
			restart("shop", &d),
			Restart::InPlace {
				unit: "genco-shop-shop.ch.service".into()
			}
		);

		d.zero_downtime = true;
		assert_eq!(
			restart("shop", &d),
			Restart::Switch {
				start: "genco-shop-shop.ch_b.service".into(),
				port: 30005,
				to: Slot::B,
				stop: "genco-shop-shop.ch.service".into(),
			}
		);
		d.slot_b = true;
		assert_eq!(
			restart("shop", &d),
			Restart::Switch {
				start: "genco-shop-shop.ch.service".into(),
				port: 20005,
				to: Slot::A,
				stop: "genco-shop-shop.ch_b.service".into(),
			}
		);
	}

	#[test]
	fn php_settings_reach_the_pool_and_nginx() {
		let mut g = group(vec![domain(1, "admin.shop.ch", Kind::Php)]);
		g.php.upload_mb = 200;
		g.php.max_execution_s = 600;
		let files = group_files(&g, &HashSet::new());

		let pool = find(&files, "/etc/genco/php/shop-8.4.conf");
		assert!(pool.contains("upload_max_filesize] = 200M"));
		assert!(pool.contains("post_max_size] = 208M"));
		assert!(pool.contains("max_execution_time] = 600"));
		let site = find(&files, "/etc/nginx/genco/admin.shop.ch.conf");
		assert!(site.contains("client_max_body_size 208m;"));
		assert!(site.contains("fastcgi_read_timeout 630;"));
	}

	#[test]
	fn public_folder_is_served_by_nginx_before_the_app() {
		let mut d = domain(5, "shop.ch", Kind::Node);
		d.public_dir = Some("current/svelte/dist/public".into());
		let g = group(vec![d]);
		let files = group_files(&g, &HashSet::new());

		let site = find(&files, "/etc/nginx/genco/shop.ch.conf");
		assert!(
			site.contains("root /srv/genco/shop/current/svelte/dist/public;")
		);
		assert!(site.contains("try_files $uri @app;"));
		assert!(site.contains("location @app {"));
		assert!(site.contains("proxy_pass http://127.0.0.1:20005;"));
	}

	#[test]
	fn proxy_forwards_with_the_host() {
		let g = group(vec![domain(1, "old.shop.ch", Kind::Proxy)]);
		let files = group_files(&g, &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/old.shop.ch.conf");
		assert!(site.contains("proxy_pass http://127.0.0.1:8081;"));
		assert!(site.contains("proxy_set_header Host $host;"));
		assert!(!site.contains("proxy_ssl_server_name"));
		assert!(!site.contains("root /srv"));
	}

	#[test]
	fn redirect_sends_everything_but_acme_to_the_target() {
		let mut d = domain(1, "s-me.ch", Kind::Redirect);
		d.nginx_extra = "add_header X-Test 1;".into();
		let g = group(vec![d.clone()]);
		let certs = HashSet::from(["s-me.ch".to_string()]);
		let files = group_files(&g, &certs);
		let site = find(&files, "/etc/nginx/genco/s-me.ch.conf");

		let ret = "location / {\n\t\treturn 301 \
			https://soerenmeier.ch$request_uri;\n\t}";
		// on http and https, no hop over https://s-me.ch
		assert_eq!(site.matches(ret).count(), 2, "{site}");
		assert!(!site.contains("$host"));
		assert!(site.contains("location ^~ /.well-known/acme-challenge/ {"));
		assert!(site.contains("listen 443 ssl;"));
		// the extra config only in the https server, like other kinds
		let (http, https) = site.split_once("listen 443").unwrap();
		assert!(!http.contains("X-Test") && https.contains("X-Test 1;"));
		assert!(!site.contains("root /srv"));
		assert!(!site.contains("fastcgi"));
		assert!(!site.contains("proxy_pass"));
		// no app, no unit, no port
		assert_eq!(files.len(), 3, "slice, site, logrotate");
		assert!(!firewall(&[g], 4100, &[]).contains("20001"));

		// without the path, 308, a target with a path
		d.keep_path = false;
		d.redirect_status = 308;
		d.target = Some("https://example.ch/new/".into());
		let files = group_files(&group(vec![d.clone()]), &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/s-me.ch.conf");
		assert!(site.contains("return 308 https://example.ch/new/;"));
		assert!(!site.contains("$request_uri"));

		// without a certificate the port 80 server has it
		assert!(site.contains("X-Test 1;"));

		d.keep_path = true;
		let files = group_files(&group(vec![d.clone()]), &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/s-me.ch.conf");
		assert!(
			site.contains("return 308 https://example.ch/new$request_uri;")
		);
		assert!(site.contains("acme-challenge"));

		// a row without target answers 503 instead of a made up address
		d.target = None;
		let files = group_files(&group(vec![d]), &HashSet::new());
		let site = find(&files, "/etc/nginx/genco/s-me.ch.conf");
		assert!(site.contains("return 503;") && !site.contains("localhost"));
	}

	#[test]
	fn extra_regex_locations_cant_take_the_acme_challenges() {
		let mut d = domain(1, "shop.ch", Kind::Php);
		d.www = true;
		let g = group(vec![d]);
		let certs = HashSet::from(["shop.ch".into(), "www.shop.ch".into()]);
		for f in group_files(&g, &certs)
			.iter()
			.filter(|f| f.path.starts_with("/etc/nginx"))
		{
			let acme = "location ^~ /.well-known/acme-challenge/ {";
			assert_eq!(f.content.matches(acme).count(), 1, "{}", f.content);
			assert!(!f.content.contains("location /.well-known"));
		}
		let panel = panel_file("panel.ch", "127.0.0.1:4100", true).content;
		assert!(panel.contains("location ^~ /.well-known/acme-challenge/"));
	}

	#[test]
	fn a_redirects_www_goes_to_the_target_in_one_hop() {
		let mut d = domain(1, "s-me.ch", Kind::Redirect);
		d.www = true;
		d.nginx_extra = "add_header X-Test 1;".into();
		let certs = HashSet::from(["www.s-me.ch".to_string()]);
		let files = group_files(&group(vec![d]), &certs);
		let www = find(&files, "/etc/nginx/genco/www.s-me.ch.conf");
		assert!(www.contains("server_name www.s-me.ch;"));
		assert!(www.contains("/etc/letsencrypt/live/www.s-me.ch/"));
		assert_eq!(
			www.matches("return 301 https://soerenmeier.ch$request_uri;")
				.count(),
			2
		);
		assert!(!www.contains("s-me.ch$request_uri"));
		assert!(www.contains("acme-challenge"));
		assert!(!www.contains("X-Test"));
	}

	#[test]
	fn workers_and_schedules_get_units() {
		let mut g = group(vec![domain(1, "admin.shop.ch", Kind::Php)]);
		g.workers = vec![
			Worker {
				id: 1,
				group_id: 1,
				name: "queue".into(),
				dir: "current/craft".into(),
				command: "php craft queue/listen --verbose".into(),
				port: None,
				address: String::new(),
				source: "repo".into(),
				state: None,
			},
			Worker {
				id: 2,
				group_id: 1,
				name: "packages".into(),
				dir: "current".into(),
				command: "./packages-server".into(),
				port: Some(5426),
				address: String::new(),
				source: "panel".into(),
				state: None,
			},
		];
		g.schedules = vec![Schedule {
			id: 1,
			group_id: 1,
			name: "statuses".into(),
			dir: "current/craft".into(),
			command: "php craft update-statuses".into(),
			every: "*:0/5".into(),
			timeout: 10,
			source: "repo".into(),
		}];
		let files = group_files(&g, &HashSet::new());

		let q = find(
			&files,
			"/etc/systemd/system/genco-shop-worker-queue.service",
		);
		assert!(q.contains("WorkingDirectory=/srv/genco/shop/current/craft"));
		assert!(q.contains("PATH=/usr/local/lib/genco/php8.4:/usr/local/bin"));
		assert!(q.contains("User=g-shop"));
		assert!(q.contains("SocketBindDeny=tcp:1-65535\n"));
		assert!(!q.contains("SocketBindAllow"));
		assert!(
			find(&files, "/etc/genco/workers/shop-queue.sh")
				.contains("php craft queue/listen --verbose")
		);

		let p = find(
			&files,
			"/etc/systemd/system/genco-shop-worker-packages.service",
		);
		assert!(p.contains("PORT=5426"));
		assert!(p.contains(
			"SocketBindAllow=tcp:5426\nSocketBindDeny=tcp:1-65535\n"
		));

		let s = find(
			&files,
			"/etc/systemd/system/genco-shop-cron-statuses.service",
		);
		assert!(s.contains("Type=oneshot"));
		// ImageMagick's limits with the group's PHP
		assert!(s.contains("HOME=/srv/genco/shop MAGICK_MEMORY_LIMIT=256MiB"));
		assert!(q.contains("MAGICK_THREAD_LIMIT=1\n"));
		assert!(s.contains("TimeoutStartSec=10min"));
		assert!(s.contains("SocketBindDeny=tcp:1-65535\n"));
		let t =
			find(&files, "/etc/systemd/system/genco-shop-cron-statuses.timer");
		assert!(t.contains("OnCalendar=*:0/5"));

		let sysctl = reserved_ports(std::slice::from_ref(&g), 4100);
		assert!(sysctl.starts_with(HEADER));
		assert!(sysctl.ends_with(
			"\nnet.ipv4.ip_local_reserved_ports = 3306,4100,4190,5426,5432,\
			6379,10001,10002,11332,11333,11334,20000-39999\n"
		));
		// from the constants: both slots inside the apps' range
		let range = format!("{}-{}", APP_PORTS.start(), APP_PORTS.end());
		assert!(sysctl.contains(&format!(",{range}\n")));
		assert!(APP_PORTS.contains(&SLOT_B));
		assert!(TAKEN.iter().all(|p| sysctl.contains(&format!("{p},"))));

		let fw = firewall(&[g], 4100, &[]);
		assert!(fw.contains("add element inet filter genco_public { 5426 }"));
		assert!(fw.contains("flush set inet filter genco_public"));
	}

	#[test]
	fn blocked_addresses_lose_the_web_mail_and_worker_ports_not_ssh() {
		let mut g = group(vec![]);
		g.workers = vec![Worker {
			id: 2,
			group_id: 1,
			name: "packages".into(),
			dir: "current".into(),
			command: "./packages-server".into(),
			port: Some(5426),
			address: String::new(),
			source: "panel".into(),
			state: None,
		}];
		let blocked = [
			"198.51.100.0/24".to_string(),
			"203.0.113.7".into(),
			"2001:db8::/48".into(),
		];
		let fw = firewall(&[g], 4100, &blocked);

		assert!(fw.contains(
			"set blocked4 {\n\t\ttype ipv4_addr; flags interval; auto-merge;\n\
			\t\telements = { 198.51.100.0/24, 203.0.113.7 }\n"
		));
		assert!(fw.contains("elements = { 2001:db8::/48 }"));
		let drops: Vec<&str> =
			fw.lines().filter(|l| l.ends_with(" drop")).collect();
		assert_eq!(drops.len(), 2);
		for rule in drops {
			assert!(
				rule.contains("tcp dport { 80, 443, 25, 465, 587, 993, 5426 }"),
				"{rule}"
			);
			assert!(!rule.contains(" 22,") && !rule.contains(" 22 "));
		}

		// empty sets have no elements, nft refuses `elements = { }`
		let fw = firewall(&[], 4100, &[]);
		assert!(fw.contains("set blocked6 {"));
		assert!(!fw.contains("elements"));
	}

	#[test]
	fn extra_nginx_lines_are_indented_into_the_server() {
		let mut d = domain(1, "shop.ch", Kind::Static);
		d.nginx_extra = "add_header X-Test 1;\nadd_header X-Two 2;".into();
		let site = &group_files(&group(vec![d]), &HashSet::new())[1].content;
		assert!(
			site.contains("\tadd_header X-Test 1;\n\tadd_header X-Two 2;\n}")
		);
	}
}
