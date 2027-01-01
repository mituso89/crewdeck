use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::process::{Place, argv, run_network};
use crate::{Error, Result};

const CLONE_LIMIT: Duration = Duration::from_mins(30);
static NEXT_CLONE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneAddress {
    address: String,
    protocol: &'static str,
    name: String,
}

impl CloneAddress {
    pub fn parse(text: &str) -> Result<Self> {
        let address = text.trim();
        let wrong = |why: &str| Err(Error::Invalid(why.to_owned()));
        if address.is_empty() {
            return wrong("write the address of the repository first");
        }
        if address.starts_with('-') || address.chars().any(char::is_control) {
            return wrong("this is not the address of a repository");
        }
        let protocol = if let Some((scheme, rest)) = address.split_once("://") {
            let server = rest.split('/').next().unwrap_or_default();
            let user = server.rsplit_once('@').map(|(user, _)| user);
            match scheme.to_ascii_lowercase().as_str() {
                "https" if user.is_some() => {
                    return wrong(
                        "leave the user name and the password out of the address; git uses the sign-in of that computer",
                    );
                }
                "https" => "https",
                "ssh" if user.is_some_and(|user| user.contains(':')) => {
                    return wrong("leave the password out of the address");
                }
                "ssh" => "ssh",
                _ => return wrong("only https and ssh addresses can be cloned"),
            }
        } else if Path::new(address).is_absolute() {
            "file"
        } else if address.contains("::") {
            return wrong("only https and ssh addresses can be cloned");
        } else if address
            .split_once(':')
            .is_some_and(|(server, path)| !server.contains(['/', '\\']) && !path.is_empty())
        {
            "ssh"
        } else {
            return wrong(
                "write the whole address, such as https://github.com/owner/repository.git or git@github.com:owner/repository.git",
            );
        };
        let name = address
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\', ':'])
            .next()
            .map(|last| last.strip_suffix(".git").unwrap_or(last))
            .filter(|name| !matches!(*name, "" | "." | ".."));
        let Some(name) = name else {
            return wrong("the address does not name a repository");
        };
        Ok(Self {
            address: address.to_owned(),
            protocol,
            name: name.to_owned(),
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub async fn clone_into(&self, folder: &Path) -> Result<()> {
        let parent = folder
            .parent()
            .filter(|_| folder.is_absolute() && folder.file_name().is_some())
            .ok_or_else(|| {
                Error::Invalid(format!(
                    "write the whole path of the new folder, not {}",
                    folder.display()
                ))
            })?;
        refuse_used(folder)?;
        fs::create_dir_all(parent)?;
        let unfinished = Unfinished(parent.join(format!(
            ".crewdeck-clone-{}-{}",
            std::process::id(),
            NEXT_CLONE.fetch_add(1, Ordering::Relaxed)
        )));
        let place = Place::trusted(parent)
            .only_with(self.protocol)
            .ended_as_a_group();
        run_network(
            &place,
            argv!["clone", "--quiet", "--", &self.address, &unfinished.0],
            Some(CLONE_LIMIT),
        )
        .await
        .map_err(|error| self.not_cloned(error))?;
        refuse_used(folder)?;
        match fs::remove_dir(folder) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        fs::rename(&unfinished.0, folder)?;
        Ok(())
    }

    fn not_cloned(&self, error: Error) -> Error {
        match error {
            Error::Git { stderr, .. } => Error::NotCloned {
                address: self.address.clone(),
                reason: stderr.trim().to_owned(),
            },
            other => other,
        }
    }
}

fn refuse_used(folder: &Path) -> Result<()> {
    let is_free = match fs::read_dir(folder) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == ErrorKind::NotFound,
    };
    if is_free {
        Ok(())
    } else {
        Err(Error::CloneFolderUsed(folder.to_path_buf()))
    }
}

struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::CloneAddress;

    #[test]
    fn the_usual_addresses_name_their_repository() {
        for (address, name, protocol) in [
            ("https://github.com/acme/demo.git", "demo", "https"),
            (
                " https://dev.azure.com/acme/Shop/_git/demo/ ",
                "demo",
                "https",
            ),
            ("git@github.com:acme/demo.git", "demo", "ssh"),
            ("work:demo", "demo", "ssh"),
            ("ssh://git@host:2222/acme/demo", "demo", "ssh"),
            ("ssh://git@[::1]/acme/demo", "demo", "ssh"),
        ] {
            let parsed = CloneAddress::parse(address).expect(address);
            assert_eq!((parsed.name(), parsed.protocol), (name, protocol));
        }
    }

    #[test]
    fn an_address_that_is_unsafe_or_holds_a_secret_is_refused() {
        for address in [
            "",
            "demo",
            "github.com/acme/demo",
            "--upload-pack=touch x",
            "ext::sh -c x",
            "http://github.com/acme/demo",
            "file:///srv/demo",
            "https://me:token@github.com/acme/demo",
            "https://token@github.com/acme/demo",
            "ssh://me:secret@host/demo",
            "https://github.com/acme/de\nmo",
            "git@host:..",
        ] {
            let error = CloneAddress::parse(address).expect_err(address).to_string();
            assert!(
                !error.contains("token@") && !error.contains("secret@"),
                "{error}"
            );
        }
    }
}
