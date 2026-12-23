use std::path::Path;

pub const ENV_TEMPLATE_NAMES: [&str; 3] = [".env.example", ".env.sample", ".env.template"];

pub fn is_env_file_name(path: &Path) -> bool {
    let Some(base) = file_name_without_stream(path) else {
        return false;
    };
    base == ".env" || (base.starts_with(".env.") && !ENV_TEMPLATE_NAMES.contains(&base.as_str()))
}

pub fn is_package_credential_file_name(path: &Path) -> bool {
    let Some(base) = file_name_without_stream(path) else {
        return false;
    };
    matches!(
        base.as_str(),
        ".npmrc" | ".yarnrc.yml" | ".pypirc" | ".netrc" | ".git-credentials"
    )
}

fn file_name_without_stream(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let base = name.split_once(':').map_or(name.as_str(), |(base, _)| base);
    Some(base.to_owned())
}
