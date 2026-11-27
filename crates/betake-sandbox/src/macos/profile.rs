use super::LabSandbox;

const SYSTEM_READABLE: [&str; 5] = [
    "/System/Library",
    "/usr/lib",
    "/usr/share",
    "/Library/Fonts",
    "/private/var/db/timezone",
];
const SHELLS: [&str; 2] = ["/bin/sh", "/bin/bash"];

fn rule(text: &mut String, head: &str, filters: impl IntoIterator<Item = String>) {
    text.push_str(head);
    for filter in filters {
        text.push_str("\n  ");
        text.push_str(&filter);
    }
    text.push_str(")\n");
}

fn filter(kind: &str, value: &str) -> String {
    format!("({kind} \"{value}\")")
}

pub(super) fn text(sandbox: &LabSandbox) -> String {
    let engine = sandbox.engine_directory.as_str();
    let mut text = String::from("(version 1)\n(deny default)\n(allow process-fork)\n");
    rule(
        &mut text,
        "(allow process-exec",
        [
            filter("subpath", engine),
            filter("literal", sandbox.adapter.as_str()),
        ]
        .into_iter()
        .chain(SHELLS.iter().map(|shell| filter("literal", shell))),
    );
    text.push_str("(allow signal (target same-sandbox))\n");
    text.push_str("(allow file-read-metadata)\n");
    text.push_str("(allow file-read-data (literal \"/\"))\n");
    rule(
        &mut text,
        "(allow file-read*",
        SYSTEM_READABLE
            .iter()
            .copied()
            .chain([engine])
            .chain(sandbox.readable.iter().map(|path| path.as_str()))
            .map(|path| filter("subpath", path)),
    );
    text.push_str(&format!(
        "(allow file-read* file-write* {})\n",
        filter("subpath", sandbox.scratch.as_str())
    ));
    text.push_str("(allow file-read* file-write-data (literal \"/dev/null\"))\n");
    text.push_str("(allow file-read* (literal \"/dev/urandom\"))\n");
    text.push_str("(allow sysctl-read)\n");
    text.push_str(&format!(
        "(allow network-outbound (remote tcp4 \"localhost:{}\"))\n",
        sandbox.proxy.port()
    ));
    text.push_str(&format!(
        "(allow network-bind (local unix-socket {}))\n",
        filter("subpath", sandbox.scratch.as_str())
    ));
    if !sandbox.rendezvous.is_empty() {
        rule(
            &mut text,
            "(allow mach-register",
            sandbox
                .rendezvous
                .iter()
                .map(|prefix| filter("global-name-prefix", prefix.as_str())),
        );
    }
    if !sandbox.services.is_empty() || !sandbox.rendezvous.is_empty() {
        rule(
            &mut text,
            "(allow mach-lookup",
            sandbox
                .services
                .iter()
                .map(|service| filter("global-name", service.as_str()))
                .chain(
                    sandbox
                        .rendezvous
                        .iter()
                        .map(|prefix| filter("global-name-prefix", prefix.as_str())),
                ),
        );
    }
    text
}
