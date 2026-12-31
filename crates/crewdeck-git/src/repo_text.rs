use crate::process::argv;
use crate::{Git, Result, git_path};

const FILE_MODES: [&str; 2] = ["100644", "100755"];

impl Git {
    pub async fn first_text_file(
        &self,
        commit: &str,
        paths: &[&str],
        most_bytes: usize,
    ) -> Result<Option<String>> {
        for path in paths {
            let folder = path
                .rsplit_once('/')
                .map(|(folder, _)| format!("{folder}/"));
            let mut args = argv!["ls-tree", "-z", commit.to_owned()];
            args.extend(folder.map(Into::into));
            let listed = self.guarded([commit, commit]).await?.run(args).await?;
            let found = listed.stdout.split(|byte| *byte == 0).find_map(|entry| {
                let at = entry.iter().position(|byte| *byte == b'\t')?;
                let name = git_path(&entry[at + 1..]);
                let about = std::str::from_utf8(&entry[..at]).ok()?;
                let [mode, _, id] = about.split(' ').collect::<Vec<_>>()[..] else {
                    return None;
                };
                (FILE_MODES.contains(&mode) && name.to_str()?.eq_ignore_ascii_case(path))
                    .then(|| id.to_owned())
            });
            if let Some(id) = found {
                return self.short_text(&id, most_bytes).await;
            }
        }
        Ok(None)
    }

    async fn short_text(&self, id: &str, most_bytes: usize) -> Result<Option<String>> {
        let mut content = Vec::new();
        let mut is_short = true;
        self.guarded([id, id])
            .await?
            .stream(argv!["cat-file", "blob", id.to_owned()], |bytes| {
                is_short &= content.len() + bytes.len() <= most_bytes;
                if is_short {
                    content.extend_from_slice(bytes);
                }
            })
            .await?;
        Ok(String::from_utf8(content).ok().filter(|_| is_short))
    }
}
