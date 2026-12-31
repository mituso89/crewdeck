use std::time::Duration;

use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{API_FOLDER, List, VERSION, api};
use crate::connection::Connection;
use crate::web::{Failure, WebApi, encoded};
use crate::{Error, Result};

const COMMENTS_VERSION: (&str, &str) = ("api-version", "7.1-preview.4");
const PATCH: &str = "application/json-patch+json";
const SHOWN_COMMENTS: &str = "20";
const SEARCHED_COMMENTS: &str = "200";
const SEARCHED_ITEMS: &str = "20";
const DESCRIPTION: &str = "System.Description";
const REPRO_STEPS: &str = "Microsoft.VSTS.TCM.ReproSteps";
const ITERATION_DEPTH: &str = "10";

pub(crate) struct WorkItems {
    api: WebApi,
    project: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkItem {
    pub(crate) id: u64,
    pub(crate) revision: u64,
    pub(crate) kind: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) iteration: String,
    pub(crate) tags: String,
    pub(crate) description: String,
    pub(crate) acceptance_criteria: String,
    pub(crate) steps_to_reproduce: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkItemComment {
    pub(crate) by: String,
    pub(crate) at: String,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Iteration {
    pub(crate) path: String,
    pub(crate) start: Option<String>,
    pub(crate) finish: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TextField {
    Description,
    ReproSteps,
}

impl TextField {
    fn reference(self) -> &'static str {
        match self {
            Self::Description => DESCRIPTION,
            Self::ReproSteps => REPRO_STEPS,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Description => "Description",
            Self::ReproSteps => "Repro Steps",
        }
    }
}

pub(crate) struct NewWorkItem<'a> {
    pub(crate) kind: &'a str,
    pub(crate) title: &'a str,
    pub(crate) text: &'a str,
    pub(crate) text_field: TextField,
    pub(crate) iteration: &'a str,
}

pub(crate) fn work_item_page(organization: &str, project: &str, id: u64) -> String {
    format!(
        "https://{organization}/{}/_workitems/edit/{id}",
        encoded(project)
    )
}

impl WorkItems {
    pub(crate) fn new(connection: &Connection, project: &str, timeout: Duration) -> Result<Self> {
        let Connection { address, token } = connection;
        let name = encoded(project);
        Ok(Self {
            api: api(address, &format!("{name}/{API_FOLDER}/wit"), token, timeout)?,
            project: project.to_owned(),
        })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Failure> {
        self.api.get(path, &[query, &[VERSION]].concat()).await
    }

    async fn patch(&self, method: Method, path: &str, changes: &Value) -> Result<RawItem, Failure> {
        let answer = self
            .api
            .send_as(method, path, &[VERSION], Some(changes), PATCH)
            .await?;
        self.api.read(&answer)
    }

    pub(crate) async fn read(&self, id: u64) -> Result<WorkItem> {
        let item: RawItem = self.get(&format!("workitems/{id}"), &[]).await?;
        if !item
            .text("System.TeamProject")
            .eq_ignore_ascii_case(&self.project)
        {
            return Err(Error::TicketElsewhere {
                ticket: id,
                project: self.project.clone(),
            });
        }
        Ok(WorkItem {
            id: item.id,
            revision: item.rev,
            kind: item.text("System.WorkItemType").to_owned(),
            title: item.text("System.Title").to_owned(),
            state: item.text("System.State").to_owned(),
            iteration: item.text("System.IterationPath").to_owned(),
            tags: item.text("System.Tags").to_owned(),
            description: item.text(DESCRIPTION).to_owned(),
            acceptance_criteria: item
                .text("Microsoft.VSTS.Common.AcceptanceCriteria")
                .to_owned(),
            steps_to_reproduce: item.text(REPRO_STEPS).to_owned(),
        })
    }

    async fn newest_comments(&self, id: u64, most: &str) -> Result<Vec<WorkItemComment>> {
        let comments: RawComments = self
            .api
            .get(
                &format!("workItems/{id}/comments"),
                &[("$top", most), ("order", "desc"), COMMENTS_VERSION],
            )
            .await?;
        Ok(comments
            .comments
            .into_iter()
            .map(|comment| WorkItemComment {
                by: comment
                    .created_by
                    .and_then(|by| by.display_name)
                    .unwrap_or_default(),
                at: comment.created_date.unwrap_or_default(),
                text: comment.text.unwrap_or_default(),
            })
            .collect())
    }

    pub(crate) async fn comments(&self, id: u64) -> Result<Vec<WorkItemComment>> {
        self.newest_comments(id, SHOWN_COMMENTS).await
    }

    pub(crate) async fn has_comment_with(&self, id: u64, mark: &str) -> Result<bool> {
        let comments = self.newest_comments(id, SEARCHED_COMMENTS).await?;
        Ok(comments.iter().any(|comment| comment.text.contains(mark)))
    }

    pub(crate) async fn comment(&self, id: u64, html: &str) -> Result<(), Failure> {
        self.api
            .send(
                Method::POST,
                &format!("workItems/{id}/comments"),
                &[("format", "html"), COMMENTS_VERSION],
                Some(&json!({ "text": html })),
            )
            .await
            .map(drop)
    }

    pub(crate) async fn states(&self, kind: &str) -> Result<Vec<String>> {
        let states: List<RawNamed> = self
            .get(&format!("workitemtypes/{}/states", encoded(kind)), &[])
            .await?;
        Ok(names(states))
    }

    pub(crate) async fn kinds(&self) -> Result<Vec<String>> {
        let kinds: List<RawNamed> = self.get("workitemtypes", &[]).await?;
        Ok(names(kinds))
    }

    pub(crate) async fn text_field(&self, kind: &str) -> Result<TextField> {
        let fields: List<RawField> = self
            .get(&format!("workitemtypes/{}/fields", encoded(kind)), &[])
            .await?;
        let has_steps = fields
            .value
            .iter()
            .any(|field| field.reference_name.eq_ignore_ascii_case(REPRO_STEPS));
        Ok(if has_steps {
            TextField::ReproSteps
        } else {
            TextField::Description
        })
    }

    pub(crate) async fn change_state(
        &self,
        id: u64,
        revision: u64,
        state: &str,
    ) -> Result<(), Failure> {
        let changes = json!([
            { "op": "test", "path": "/rev", "value": revision },
            { "op": "add", "path": "/fields/System.State", "value": state },
        ]);
        self.patch(Method::PATCH, &format!("workitems/{id}"), &changes)
            .await
            .map(drop)
    }

    pub(crate) async fn iterations(&self) -> Result<Vec<Iteration>> {
        let root: RawIteration = self
            .get(
                "classificationnodes/Iterations",
                &[("$depth", ITERATION_DEPTH)],
            )
            .await?;
        let mut found = Vec::new();
        let mut open = vec![(root, None::<String>)];
        while let Some((node, parent)) = open.pop() {
            let path = match parent {
                Some(parent) => format!("{parent}\\{}", node.name),
                None => node.name,
            };
            let children = node.children.into_iter().rev();
            open.extend(children.map(|child| (child, Some(path.clone()))));
            let dates = node.attributes.unwrap_or_default();
            found.push(Iteration {
                path,
                start: dates.start_date,
                finish: dates.finish_date,
            });
        }
        Ok(found)
    }

    pub(crate) async fn create(&self, new: &NewWorkItem<'_>) -> Result<u64, Failure> {
        let field = |name: &str, value: &str| json!({ "op": "add", "path": format!("/fields/{name}"), "value": value });
        let changes = json!([
            field("System.Title", new.title),
            field(new.text_field.reference(), new.text),
            field("System.IterationPath", new.iteration),
        ]);
        let path = format!("workitems/${}", encoded(new.kind));
        Ok(self.patch(Method::POST, &path, &changes).await?.id)
    }

    pub(crate) async fn find_created(
        &self,
        title: &str,
        text_field: TextField,
        mark: &str,
    ) -> Result<Option<u64>> {
        let text_field = text_field.reference();
        let query = format!(
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project AND [System.Title] = '{}' ORDER BY [System.Id] DESC",
            title.replace('\'', "''")
        );
        let found: RawFound = self
            .api
            .ask(
                Method::POST,
                "wiql",
                &[("$top", SEARCHED_ITEMS), VERSION],
                Some(&json!({ "query": query })),
            )
            .await?;
        for RawId { id } in found.work_items {
            let item: RawItem = self
                .get(&format!("workitems/{id}"), &[("fields", text_field)])
                .await?;
            if item.text(text_field).contains(mark) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

fn names(list: List<RawNamed>) -> Vec<String> {
    list.value.into_iter().map(|named| named.name).collect()
}

#[derive(Debug, Deserialize)]
struct RawItem {
    id: u64,
    #[serde(default)]
    rev: u64,
    #[serde(default)]
    fields: Value,
}

impl RawItem {
    fn text(&self, field: &str) -> &str {
        self.fields
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
}

#[derive(Debug, Deserialize)]
struct RawNamed {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawField {
    reference_name: String,
}

#[derive(Debug, Deserialize)]
struct RawComments {
    comments: Vec<RawComment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    text: Option<String>,
    created_by: Option<RawPerson>,
    created_date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPerson {
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawIteration {
    name: String,
    attributes: Option<RawDates>,
    #[serde(default)]
    children: Vec<RawIteration>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDates {
    start_date: Option<String>,
    finish_date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFound {
    work_items: Vec<RawId>,
}

#[derive(Debug, Deserialize)]
struct RawId {
    id: u64,
}
