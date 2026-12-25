use std::path::Path;

use crate::comparable_path;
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

const HARMLESS: [&str; 51] = [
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
    "diff.colormoved",
    "diff.renames",
    "feature.manyfiles",
    "gpg.format",
    "gui.recentrepo",
    "index.sparse",
    "index.threads",
    "index.version",
    "init.defaultbranch",
    "lfs.repositoryformatversion",
    "maintenance.repo",
    "merge.conflictstyle",
    "merge.renames",
    "pull.ff",
    "pull.rebase",
    "push.default",
    "rerere.enabled",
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
    HARMLESS_SECTIONS.contains(&parts(key).0)
        || HARMLESS.contains(&key)
        || parts(key) == ("filter", "required") && key != "filter.required"
}

pub(crate) fn is_branch_note(key: &str) -> bool {
    matches!(parts(key), ("branch", "crewdeck-base" | "description"))
}

fn is_plain(name: &str) -> bool {
    name.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
}

fn is_plain_path(path: &str) -> bool {
    path.chars().all(|ch| {
        ch.is_alphanumeric()
            || matches!(ch, '.' | '-' | '_' | '/' | ' ' | ':')
            || cfg!(windows) && ch == '\\'
    })
}

pub(crate) fn shown_name(key: &str) -> String {
    if is_plain(key) {
        return key.to_owned();
    }
    let (section, last) = parts(key);
    format!("{section}.<...>.{last}")
}

pub(crate) fn remedy(setting: &Setting, folder: &Path, own_file: &Path) -> String {
    let own = own_file.display();
    let file = Path::new(&setting.file);
    if comparable_path(file) != comparable_path(own_file) {
        return if is_plain_path(&setting.file) {
            format!(
                "open {} in a text editor and remove the setting there, or remove the line in {own} that includes this file",
                file.display()
            )
        } else {
            format!(
                "open {own} in a text editor and remove the line that includes another file, because the setting comes from there"
            )
        };
    }
    let folder = folder.display().to_string();
    if is_plain(&setting.key) && is_plain_path(&folder) {
        format!(
            "remove it from the project folder with `git -C \"{folder}\" config --worktree --unset-all {}`",
            setting.key
        )
    } else {
        format!("open {own} in a text editor and remove the setting there")
    }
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
    use std::path::Path;

    use super::{HARMLESS, is_harmless, is_include, names_a_program, remedy, shown_name};
    use crate::guard::Setting;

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
            "filter.required",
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
        for key in [
            "color.diff.meta",
            "core.sparsecheckout",
            "filter.lfs.required",
            "gpg.format",
            "user.email",
        ] {
            assert!(is_harmless(key), "{key}");
        }
    }

    #[test]
    fn only_a_plain_name_becomes_part_of_a_command() {
        let own = Path::new("/project/.git/worktrees/task/config.worktree");
        let shown = |key: &str, file: &Path, folder: &str| {
            let setting = Setting {
                key: key.to_owned(),
                path: None,
                value: "x".to_owned(),
                of_task: true,
                file: file.to_string_lossy().into_owned(),
                ..Setting::default()
            };
            remedy(&setting, Path::new(folder), own)
        };
        assert!(
            shown("remote.my-own_1.url", own, "/data/task").contains(
                "`git -C \"/data/task\" config --worktree --unset-all remote.my-own_1.url`"
            )
        );
        assert_eq!(shown_name("remote.my-own_1.url"), "remote.my-own_1.url");
        for name in [
            "a b", "a$b", "a;b", "a`b", "a'b", "a\"b", "a|b", "a&b", "é", "a/b",
        ] {
            let key = format!("remote.{name}.url");
            let text = shown(&key, own, "/data/task");
            assert!(!text.contains("git -C") && !text.contains(name), "{text}");
            assert!(text.contains("config.worktree"), "{text}");
            assert_eq!(shown_name(&key), "remote.<...>.url");
        }
        assert!(!shown("remote.own.url", own, "/data$x/task").contains("git -C"));
        let included = shown("remote.own.url", Path::new("/home/me/shared"), "/data/task");
        assert!(included.contains("open /home/me/shared in") && !included.contains("git -C"));
        let included = shown("remote.own.url", Path::new("/home/`x`"), "/data/task");
        assert!(!included.contains("`x`") && included.contains("config.worktree"));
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
