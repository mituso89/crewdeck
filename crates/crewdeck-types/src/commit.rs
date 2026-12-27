use crate::ProjectId;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommitIntoTarget {
    pub project_id: ProjectId,
    pub base: String,
    pub base_head: String,
    pub head: String,
}
