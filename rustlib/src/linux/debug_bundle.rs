use crate::debug_bundle::DebugBundleSide;
use crate::debug_bundle::command::DebugTaskCommand;
use crate::debug_bundle::populate_tasks::add_task;
use crate::linux::UNIT_NAME;
use camino::Utf8Path;
use futures::future::BoxFuture;

pub fn add_linux_debug_tasks<'a>(tasks: &mut Vec<BoxFuture<'a, ()>>, dir: &Utf8Path, side: DebugBundleSide) {
    let commands: &[(&str, &str, &[&str])] = match side {
        DebugBundleSide::Ui => &[
            (
                "journalctl-obscura",
                "journalctl",
                &["-u", UNIT_NAME, "-r", "-n", "100", "-o", "verbose", "--utc"],
            ),
            ("systemctl-status-obscura", "systemctl", &["status", UNIT_NAME]),
        ],
        DebugBundleSide::Service => &[
            ("resolv-conf", "cat", &["/etc/resolv.conf"]),
            ("resolv-conf-link", "ls", &["-l", "/etc/resolv.conf"]),
            ("resolvectl-status", "resolvectl", &["status"]),
            ("ip-rule-ipv4", "ip", &["-4", "rule"]),
            ("ip-rule-ipv6", "ip", &["-6", "rule"]),
            ("ip-route-all", "ip", &["route", "show", "table", "all"]),
            ("nft-ruleset", "nft", &["list", "ruleset"]),
            (
                "journalctl-resolved",
                "journalctl",
                &["-u", "systemd-resolved.service", "-r", "-n", "200", "-o", "short-iso-precise", "--utc"],
            ),
        ],
    };
    for (name, program, args) in commands {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        add_task(tasks, dir, side, name, DebugTaskCommand::run((*program).to_owned(), args));
    }
}
