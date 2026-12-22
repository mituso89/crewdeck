use crewdeck_store::Reader;
use crewdeck_types::{Project, Task};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub(crate) struct KeyedTask {
    pub(crate) task: Task,
    owner: Option<Owner>,
}

#[derive(Debug, Clone)]
struct Owner {
    key: String,
    project: String,
}

impl KeyedTask {
    pub(crate) fn new(task: Task, project: Option<&Project>) -> Self {
        let owner = project.map(|project| Owner {
            key: project.task_key(task.number),
            project: project.name.clone(),
        });
        Self { task, owner }
    }

    pub(crate) fn load(reader: &Reader, task: Task) -> crewdeck_store::Result<Self> {
        let project = reader.project(task.project_id)?;
        Ok(Self::new(task, project.as_ref()))
    }

    pub(crate) fn label(&self) -> String {
        let Task { id, title, .. } = &self.task;
        match &self.owner {
            Some(Owner { key, project }) => {
                format!("{key} \"{title}\" ({id}) in project \"{project}\"")
            }
            None => format!("\"{title}\" ({id})"),
        }
    }
}

pub(crate) fn task_json(task: &Task, project: Option<&Project>) -> Value {
    let mut value = json!(task);
    if let Some(fields) = value.as_object_mut() {
        fields.remove("number");
        if let Some(project) = project {
            fields.insert("key".to_owned(), json!(project.task_key(task.number)));
            fields.insert("projectName".to_owned(), json!(project.name));
        }
    }
    value
}
