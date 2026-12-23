use crate::guard::Setting;

const HARMLESS_SECTIONS: [&str; 8] = [
    "advice",
    "alias",
    "author",
    "color",
    "column",
    "committer",
    "crewdeck",
    "user",
];

const HARMLESS: [&str; 46] = [
    "attr.tree",
    "commit.cleanup",
    "commit.gpgsign",
    "commit.verbose",
    "core.abbrev",
    "core.attributesfile",
    "core.autocrlf",
    "core.bare",
    "core.checkstat",
    "core.commitgraph",
    "core.compression",
    "core.eol",
    "core.excludesfile",
    "core.filemode",
    "core.ignorecase",
    "core.logallrefupdates",
    "core.longpaths",
    "core.precomposeunicode",
    "core.preloadindex",
    "core.protecthfs",
    "core.protectntfs",
    "core.quotepath",
    "core.repositoryformatversion",
    "core.safecrlf",
    "core.sparsecheckout",
    "core.sparsecheckoutcone",
    "core.splitindex",
    "core.symlinks",
    "core.trustctime",
    "core.untrackedcache",
    "core.whitespace",
    "diff.algorithm",
    "diff.renames",
    "feature.manyfiles",
    "gui.recentrepo",
    "index.sparse",
    "index.threads",
    "index.version",
    "init.defaultbranch",
    "lfs.repositoryformatversion",
    "maintenance.repo",
    "merge.conflictstyle",
    "pull.rebase",
    "push.default",
    "safe.directory",
    "tag.gpgsign",
];

fn parts(key: &str) -> (&str, &str) {
    (
        key.split('.').next().unwrap_or_default(),
        key.rsplit('.').next().unwrap_or_default(),
    )
}

pub(crate) fn is_harmless(key: &str) -> bool {
    HARMLESS_SECTIONS.contains(&parts(key).0) || HARMLESS.contains(&key)
}

pub(crate) fn is_include(key: &str) -> bool {
    matches!(parts(key), ("include" | "includeif", "path"))
}

pub(crate) fn names_a_program(key: &str) -> bool {
    let has_name = key.matches('.').count() > 1;
    match parts(key) {
        ("filter", "clean" | "smudge" | "process") | ("hook", "command" | "event") => has_name,
        ("credential", "helper") => true,
        ("core", "askpass" | "sshcommand") => !has_name,
        ("lfs", last) => {
            last == "standalonetransferagent"
                || ["lfs.extension", "lfs.customtransfer"]
                    .iter()
                    .any(|section| {
                        key.strip_prefix(section)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
                    })
        }
        _ => false,
    }
}

pub(crate) fn has_partial_clone(configured: &[Setting]) -> bool {
    configured.iter().any(|setting| {
        setting.key == "extensions.partialclone"
            || matches!(parts(&setting.key), ("remote", "promisor"))
    })
}

#[cfg(test)]
mod tests {
    use super::{HARMLESS, is_harmless, is_include, names_a_program};

    #[test]
    fn a_setting_that_can_name_a_program_or_a_server_is_not_harmless() {
        assert!(HARMLESS.is_sorted());
        for key in [
            "browser.x.cmd",
            "bundle.x.uri",
            "core.alternaterefscommand",
            "core.askpass",
            "core.editor",
            "core.fsmonitor",
            "core.gitproxy",
            "core.hookspath",
            "core.pager",
            "core.sshcommand",
            "core.worktree",
            "credential.helper",
            "credential.https://example.test.helper",
            "diff.external",
            "diff.x.command",
            "diff.x.textconv",
            "difftool.x.cmd",
            "extensions.partialclone",
            "fetch.bundleuri",
            "filter.x.clean",
            "gc.recentobjectshook",
            "gpg.program",
            "gpg.ssh.defaultkeycommand",
            "gpg.ssh.program",
            "hook.x.command",
            "http.proxy",
            "http.sslverify",
            "include.path",
            "init.templatedir",
            "interactive.difffilter",
            "lfs.url",
            "man.x.cmd",
            "merge.x.driver",
            "mergetool.x.cmd",
            "pager.status",
            "protocol.ext.allow",
            "receive.procreceiverefs",
            "remote.x.promisor",
            "remote.x.receivepack",
            "remote.x.uploadpack",
            "remote.x.url",
            "remote.x.vcs",
            "sendemail.smtpserver",
            "sequence.editor",
            "ssh.variant",
            "submodule.x.update",
            "tar.x.command",
            "trailer.x.command",
            "uploadpack.packobjectshook",
            "url.x.insteadof",
        ] {
            assert!(!is_harmless(key), "{key}");
        }
        for key in ["user.email", "core.sparsecheckout", "color.diff.meta"] {
            assert!(is_harmless(key), "{key}");
        }
    }

    #[test]
    fn programs_that_a_task_folder_call_can_reach_are_recognised() {
        for key in [
            "core.askpass",
            "core.sshcommand",
            "credential.helper",
            "credential.https://example.test.helper",
            "filter.a.b.clean",
            "hook.a.command",
            "hook.a.event",
            "lfs.customtransfer.a.path",
            "lfs.extension.a.clean",
            "lfs.https://example.test.standalonetransferagent",
            "lfs.standalonetransferagent",
        ] {
            assert!(names_a_program(key), "{key}");
        }
        for key in ["filter.clean", "filter.a.required", "lfs.url", "user.name"] {
            assert!(!names_a_program(key), "{key}");
        }
        assert!(is_include("include.path"));
        assert!(is_include("includeif.onbranch:a.b.path"));
        assert!(!is_include("include.other"));
    }
}
