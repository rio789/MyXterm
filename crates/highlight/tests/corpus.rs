//! Span density on a synthetic corpus (ENV_COLOUR_R1 §4.6, acceptance 8): how much of normal output gets coloured.
use jettyterm_highlight::{Highlighter, Profile, Role, RuleSet};

const CORPUS: [(&str, &str); 3] = [
    ("cisco_show", include_str!("corpus/cisco_show.txt")),
    ("syslog", include_str!("corpus/syslog.txt")),
    ("linux_cmds", include_str!("corpus/linux_cmds.txt")),
];

fn per_100_lines(h: &Highlighter) -> (f64, Vec<(Role, usize)>) {
    let mut out = Vec::new();
    let (mut lines, mut total) = (0usize, 0usize);
    let mut by_role = std::collections::BTreeMap::new();
    for (_, text) in CORPUS {
        for line in text.lines() {
            lines += 1;
            h.spans(line, &mut out);
            total += out.len();
            for s in &out {
                *by_role.entry(s.role).or_insert(0usize) += 1;
            }
        }
    }
    (
        total as f64 * 100.0 / lines as f64,
        by_role.into_iter().collect(),
    )
}

fn app(profile: Profile) -> Highlighter {
    Highlighter::with_profile([RuleSet::network(), RuleSet::syslog()], profile)
}

/// Before ENV_COLOUR_R1 (all rules, old word lists) this corpus had 160 spans / 100 lines: Error 29, Warning 7,
/// Success 38, Address 39, Interface 20, Url 2, Muted 27. The numbers after are printed by this test.
#[test]
fn standard_colours_far_less_than_rich() {
    let (standard, s_roles) = per_100_lines(&app(Profile::Standard));
    let (rich, r_roles) = per_100_lines(&app(Profile::Rich));
    eprintln!("standard: {standard:.0} spans / 100 lines, {s_roles:?}");
    eprintln!("rich:     {rich:.0} spans / 100 lines, {r_roles:?}");
    assert!(
        standard * 2.0 < rich,
        "standard {standard:.0} vs rich {rich:.0}"
    );
    assert!(s_roles.iter().all(|(role, _)| !role.rich_only()));
}

/// The sample log of the ENV_COLOUR_R1 before-shot (terminal-highlight-dark.png): in
/// Standard the problem lines carry the alarm colours and the healthy lines carry none.
#[test]
fn problem_lines_stand_out_in_standard() {
    let log = [
        (
            "Nov 28 09:14:02 fw-edge-01 kernel: eth0: link up, 10000 Mbps, full duplex",
            None,
        ),
        (
            "Nov 28 09:14:05 fw-edge-01 bgpd[812]: neighbor 192.0.2.1 Up, session established",
            Some(Role::Success),
        ),
        (
            "Nov 28 09:15:11 fw-edge-01 sshd[2231]: error: Failed password for invalid user admin from 198.51.100.7 port 51522 ssh2",
            Some(Role::Error),
        ),
        (
            "Nov 28 09:15:40 fw-edge-01 bgpd[812]: warning: neighbor 203.0.113.9 hold timer expired",
            Some(Role::Warning),
        ),
        (
            "%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
            Some(Role::Error),
        ),
        (
            "%LINEPROTO-5-UPDOWN: Line protocol on Interface Vlan10, changed state to up",
            Some(Role::Success),
        ),
        (
            "Nov 28 09:16:02 fw-edge-01 ntpd[301]: synchronized to 192.0.2.123, stratum 2",
            None,
        ),
        (
            "Nov 28 09:16:30 fw-edge-01 nginx: upstream timed out (110: Connection timed out) while connecting to https://api.example/v1/health",
            Some(Role::Error),
        ),
        (
            "Nov 28 09:17:00 fw-edge-01 backup.sh: completed OK, 14 files, 2.1 MiB",
            None,
        ),
    ];
    let h = app(Profile::Standard);
    let mut out = Vec::new();
    for (line, loudest) in log {
        h.spans(line, &mut out);
        let alarm = out
            .iter()
            .map(|s| s.role)
            .filter(|r| *r != Role::Muted)
            .min(); // Error < Warning < Success in declaration order
        assert_eq!(alarm, loudest, "{line}");
    }
}
