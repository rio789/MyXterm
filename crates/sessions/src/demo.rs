//! Built-in demo inventory (DES-004 §5 item 10): invented host names on RFC 5737 documentation networks, so
//! screenshots, reviews and visual regression never need real host names. Enabled with `MYXTERM_DEMO=1`; it is
//! loaded into a throw-away store in the temp directory and never touches the user's saved sessions.

use crate::{Entry, Kind, SerialOptions};

/// (name, folder, host, user, environment, jump)
type Demo = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

const HOSTS: &[Demo] = &[
    // (name, folder, host, user, environment, jump)
    (
        "fw-edge-01",
        &["DC-East", "Firewalls"],
        "192.0.2.1",
        "admin",
        Some("prod"),
        None,
    ),
    (
        "fw-edge-02",
        &["DC-East", "Firewalls"],
        "192.0.2.2",
        "admin",
        Some("prod"),
        None,
    ),
    (
        "core-sw-1",
        &["DC-East", "Switching"],
        "192.0.2.11",
        "ops",
        Some("prod"),
        None,
    ),
    (
        "core-sw-2",
        &["DC-East", "Switching"],
        "192.0.2.12",
        "ops",
        Some("staging"),
        None,
    ),
    (
        "db03",
        &["DC-East"],
        "192.0.2.30",
        "ops",
        Some("prod"),
        Some("bastion01"),
    ),
    (
        "bastion01",
        &["DC-East"],
        "192.0.2.5",
        "me",
        Some("prod"),
        None,
    ),
    (
        "api-gw-1",
        &["DC-West"],
        "198.51.100.10",
        "deploy",
        Some("staging"),
        None,
    ),
    (
        "api-gw-2",
        &["DC-West"],
        "198.51.100.11",
        "deploy",
        Some("staging"),
        None,
    ),
    (
        "k8s-node-04",
        &["DC-West"],
        "198.51.100.24",
        "core",
        Some("prod"),
        Some("bastion01"),
    ),
    (
        "lab-r1",
        &["Lab"],
        "203.0.113.1",
        "tester",
        Some("lab"),
        None,
    ),
    (
        "lab-r2",
        &["Lab"],
        "203.0.113.2",
        "tester",
        Some("lab"),
        None,
    ),
    ("lab-jump", &["Lab"], "203.0.113.5", "me", Some("lab"), None),
    ("build-07", &[], "build-07.example", "ci", None, None),
    ("nas.home", &[], "nas.example", "admin", None, None),
];

/// Non-SSH demo sessions, so screenshots show every connection kind: (name, folder, kind, host, port, user, env).
type DemoOther = (
    &'static str,
    &'static [&'static str],
    Kind,
    &'static str,
    Option<u16>,
    Option<&'static str>,
    Option<&'static str>,
);

const OTHER: &[DemoOther] = &[
    (
        "win-jump",
        &["DC-West"],
        Kind::Rdp,
        "198.51.100.40",
        None,
        Some("ops"),
        Some("staging"),
    ),
    (
        "kvm-console",
        &["Lab"],
        Kind::Vnc,
        "203.0.113.20",
        Some(5901),
        None,
        Some("lab"),
    ),
    (
        "old-sw-9",
        &["Lab"],
        Kind::Telnet,
        "203.0.113.9",
        None,
        None,
        Some("lab"),
    ),
    (
        "mosh-edge",
        &["DC-West"],
        Kind::Mosh,
        "198.51.100.12",
        None,
        Some("deploy"),
        Some("staging"),
    ),
];

/// The demo entries (saved-origin, stable `demo:` ids).
pub fn inventory() -> Vec<Entry> {
    let others = OTHER
        .iter()
        .map(|(name, folder, kind, host, port, user, env)| Entry {
            id: format!("demo:{name}"),
            name: (*name).to_string(),
            folder: folder.iter().map(|s| (*s).to_string()).collect(),
            host: (*host).to_string(),
            user: user.map(str::to_string),
            port: *port,
            environment: env.map(str::to_string),
            kind: *kind,
            ..Entry::default()
        })
        .chain(std::iter::once(Entry {
            id: "demo:console-usb0".into(),
            name: "console-usb0".into(),
            folder: vec!["Lab".into()],
            kind: Kind::Serial,
            serial: SerialOptions {
                port: "/dev/ttyUSB0".into(),
                ..SerialOptions::default()
            },
            environment: Some("lab".into()),
            ..Entry::default()
        }));
    HOSTS
        .iter()
        .map(|(name, folder, host, user, env, jump)| Entry {
            id: format!("demo:{name}"),
            name: (*name).to_string(),
            folder: folder.iter().map(|s| (*s).to_string()).collect(),
            host: (*host).to_string(),
            user: Some((*user).to_string()),
            port: None,
            jump: jump.map(str::to_string),
            identity_file: None,
            environment: env.map(str::to_string),
            notes: None,
            ..Entry::default()
        })
        .chain(others)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn demo_hosts_are_documentation_addresses_only() {
        for e in super::inventory() {
            if e.kind == crate::Kind::Serial {
                assert!(
                    e.host.is_empty(),
                    "serial demo sessions have no network address"
                );
                continue;
            }
            let doc_net = ["192.0.2.", "198.51.100.", "203.0.113."]
                .iter()
                .any(|p| e.host.starts_with(p));
            assert!(
                doc_net || e.host.ends_with(".example"),
                "{} is not a reserved address",
                e.host
            );
        }
    }

    #[test]
    fn demo_covers_every_remote_kind() {
        use crate::Kind;
        let kinds: Vec<Kind> = super::inventory().iter().map(|e| e.kind).collect();
        for k in [
            Kind::Ssh,
            Kind::Mosh,
            Kind::Telnet,
            Kind::Serial,
            Kind::Rdp,
            Kind::Vnc,
        ] {
            assert!(kinds.contains(&k), "{k:?} missing from the demo inventory");
        }
    }
}
