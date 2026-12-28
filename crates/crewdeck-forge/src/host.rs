use std::fmt::Debug;
use std::path::Path;
use std::pin::Pin;

use crate::{Error, PullRequest, Result};

pub(crate) type HostCall<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) trait CodeHost: Debug + Send + Sync {
    fn words(&self) -> HostWords;

    fn find<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        branch: &'a str,
    ) -> HostCall<'a, Result<Option<String>>>;

    fn create<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>>;

    fn read<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<PullRequest>>;

    fn merge<'a>(&'a self, dir: &'a Path, url: &'a str, head: &'a str) -> HostCall<'a, MergeReply>;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NewPullRequest<'a> {
    pub(crate) base: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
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
}

#[cfg(test)]
mod tests;
