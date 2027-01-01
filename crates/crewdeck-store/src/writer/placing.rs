use crewdeck_types::{
    AgentKind, CopiedCheck, CopiedSecondTarget, CopiedTickets, LeavingProject, Project,
    ProjectCopy, ProjectId, SecondTarget, TicketSettings, WorkerLocation,
};
use rusqlite::{Transaction, params};

use super::{Writer, checks, create_project_in_tx, remember_command_in_tx, required};
use super::{check_required, second_targets, tickets};
use crate::queries;
use crate::{Error, Reader, Result, directions};

fn apply_copy(
    tx: &Transaction<'_>,
    project_id: ProjectId,
    copy: ProjectCopy,
    now: i64,
) -> Result<()> {
    if copy.worker_location == WorkerLocation::Cloud && copy.crew_agent != AgentKind::Devin {
        return Err(Error::Invalid(format!(
            "cloud workers need Devin, but this project's crew agent is {}",
            copy.crew_agent
        )));
    }
    tx.execute(
        "UPDATE projects SET care = ?2, worker_location = ?3, reviewer_model = ?4,
             claude_builder_model = ?5, crew_agent = ?6, finish_mode = ?7, share_cards = ?8
         WHERE id = ?1",
        params![
            project_id.to_string(),
            copy.care.as_str(),
            copy.worker_location.as_str(),
            copy.reviewer_model,
            copy.claude_builder_model,
            copy.crew_agent.as_str(),
            copy.finish_mode.as_str(),
            copy.share_cards
        ],
    )?;
    second_targets::forget_project(tx, project_id)?;
    if let Some(CopiedSecondTarget {
        branch,
        first_draft,
        first_label,
        first_assignee,
    }) = copy.second_target
    {
        check_required("the branch of the second target", &branch)?;
        let target = SecondTarget {
            project_id,
            branch,
            first_draft,
            first_label,
            first_assignee,
        };
        second_targets::save(tx, &target)?;
    }
    tickets::forget_project(tx, project_id)?;
    if let Some(CopiedTickets {
        organization,
        azure_project,
        send_comments,
    }) = copy.tickets
    {
        let settings = TicketSettings {
            project_id,
            organization,
            azure_project,
            send_comments,
        };
        tickets::save_settings(tx, &settings)?;
    }
    checks::forget_project(tx, project_id)?;
    for CopiedCheck { command, minutes } in copy.checks {
        let command = command
            .parse()
            .map_err(|error: crewdeck_types::CheckCommandError| {
                Error::Invalid(error.to_string())
            })?;
        checks::insert(tx, project_id, &command, minutes)?;
    }
    tx.execute(
        "DELETE FROM remembered_commands WHERE project_id = ?1",
        [project_id.to_string()],
    )?;
    for command in &copy.remembered_commands {
        remember_command_in_tx(tx, project_id, command, now)?;
    }
    directions::replace_of_project(tx, project_id, &copy.directions, now)
}

impl Writer {
    pub async fn place_project(
        &self,
        name: String,
        repo_path: String,
        copy: Option<ProjectCopy>,
    ) -> Result<Project> {
        let name = required("project name", name)?;
        let repo_path = required("repo path", repo_path)?;
        self.write(move |tx, now| {
            let project = create_project_in_tx(tx, name, repo_path, now)?;
            let Some(copy) = copy else {
                return Ok(project);
            };
            apply_copy(tx, project.id, copy, now)?;
            queries::project(tx, project.id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project.id.to_string(),
            })
        })
        .await
    }
}

impl Reader {
    pub fn leaving_project(&self, id: ProjectId) -> Result<LeavingProject> {
        let conn = &self.conn;
        let project = queries::project(conn, id)?.ok_or_else(|| Error::NotFound {
            kind: "project",
            id: id.to_string(),
        })?;
        let count = |sql: &str| -> Result<u32> {
            Ok(conn.query_row(sql, [id.to_string()], |row| row.get(0))?)
        };
        let second_target =
            crate::second_targets::of_project(conn, id)?.map(|target| CopiedSecondTarget {
                branch: target.branch,
                first_draft: target.first_draft,
                first_label: target.first_label,
                first_assignee: target.first_assignee,
            });
        let tickets = crate::tickets::settings(conn, id)?.map(|settings| CopiedTickets {
            organization: settings.organization,
            azure_project: settings.azure_project,
            send_comments: settings.send_comments,
        });
        let checks = crate::checks::of_project(conn, id)?
            .into_iter()
            .map(|check| {
                let check = check.view();
                CopiedCheck {
                    command: check.command,
                    minutes: check.minutes,
                }
            })
            .collect();
        Ok(LeavingProject {
            open_tasks: count(
                "SELECT COUNT(*) FROM tasks WHERE project_id = ?1 AND state IN ('queued', 'running', 'waiting')",
            )?,
            hooks: count("SELECT COUNT(*) FROM hooks WHERE project_id = ?1")?,
            schedules: count("SELECT COUNT(*) FROM schedules WHERE project_id = ?1")?,
            copy: ProjectCopy {
                name: project.name,
                care: project.care,
                worker_location: project.worker_location,
                reviewer_model: project.reviewer_model,
                claude_builder_model: project.claude_builder_model,
                crew_agent: project.crew_agent,
                finish_mode: project.finish_mode,
                share_cards: project.share_cards,
                second_target,
                tickets,
                checks,
                remembered_commands: queries::collect(
                    conn,
                    "SELECT command FROM remembered_commands WHERE project_id = ?1 ORDER BY created_at_ms, command",
                    [id.to_string()],
                    |row| row.get(0),
                )?,
                directions: directions::texts_of_project(conn, id)?,
            },
        })
    }
}
