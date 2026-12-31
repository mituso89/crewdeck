use std::fmt::Debug;
use std::path::Path;
use std::pin::Pin;

use crate::{Error, PullRequest, Result, azure, gitlab};

pub(crate) type HostCall<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) trait CodeHost: Debug + Send + Sync {
    fn words(&self) -> HostWords;

    fn merges_in_background(&self) -> bool;

    fn reports_behind(&self) -> bool;

    fn find<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        branch: &'a str,
        base: Option<&'a str>,
    ) -> HostCall<'a, Result<Option<String>>>;

    fn create<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>>;

    fn read<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<PullRequest>>;

    fn merge<'a>(&'a self, dir: &'a Path, url: &'a str, head: &'a str) -> HostCall<'a, MergeReply>;

    fn mark_ready<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>>;

    fn close<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>>;

    fn template(&self) -> TemplatePlace;

    fn branch_rule<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<BranchRule>>;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TemplatePlace {
    pub(crate) paths: &'static [&'static str],
    pub(crate) most_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchRule {
    MayBeBehind,
    MustBeCurrent,
    Hidden,
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NewPullRequest<'a> {
    pub(crate) base: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) draft: bool,
    pub(crate) label: Option<&'a str>,
    pub(crate) assignee: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) enum MergeReply {
    Accepted,
    Refused(Error),
    Unclear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostWords {
    pub host: &'static str,
    pub request: &'static str,
    pub request_title: &'static str,
    pub number_mark: char,
    pub closed_reason: &'static str,
    pub merged_reason: &'static str,
}

impl HostWords {
    #[must_use]
    pub fn of_request(url: &str) -> Self {
        if gitlab::is_request_url(url) {
            Self::GITLAB
        } else if azure::is_request_url(url) {
            Self::AZURE_DEVOPS
        } else {
            Self::GITHUB
        }
    }
}

#[cfg(test)]
mod tests;
