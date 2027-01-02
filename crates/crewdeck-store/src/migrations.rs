use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, Result};

const MIGRATIONS: [&str; 46] = [
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_inbox.sql"),
    include_str!("../migrations/0003_ui.sql"),
    include_str!("../migrations/0004_crew_sessions.sql"),
    include_str!("../migrations/0005_decision_expiry.sql"),
    include_str!("../migrations/0006_settings.sql"),
    include_str!("../migrations/0007_first_mate.sql"),
    include_str!("../migrations/0008_first_mate_cards.sql"),
    include_str!("../migrations/0009_first_mate_reply.sql"),
    include_str!("../migrations/0010_waiting_decisions.sql"),
    include_str!("../migrations/0011_card_resume.sql"),
    include_str!("../migrations/0012_card_purpose.sql"),
    include_str!("../migrations/0013_recovery.sql"),
    include_str!("../migrations/0014_first_mate_prompt_done.sql"),
    include_str!("../migrations/0015_review.sql"),
    include_str!("../migrations/0016_session_model_identity.sql"),
    include_str!("../migrations/0017_assistant.sql"),
    include_str!("../migrations/0018_keyboard.sql"),
    include_str!("../migrations/0019_key_hints_shown.sql"),
    include_str!("../migrations/0020_schedules.sql"),
    include_str!("../migrations/0021_worker_location.sql"),
    include_str!("../migrations/0022_project_crew_agent.sql"),
    include_str!("../migrations/0023_notify_and_stay_awake.sql"),
    include_str!("../migrations/0024_directions.sql"),
    include_str!("../migrations/0025_attachments.sql"),
    include_str!("../migrations/0026_remembered_commands.sql"),
    include_str!("../migrations/0027_assistant_agent.sql"),
    include_str!("../migrations/0028_project_finish_mode.sql"),
    include_str!("../migrations/0029_claude_models.sql"),
    include_str!("../migrations/0030_merge_batches.sql"),
    include_str!("../migrations/0031_card_shares.sql"),
    include_str!("../migrations/0032_service_keys.sql"),
    include_str!("../migrations/0033_code_hosts.sql"),
    include_str!("../migrations/0034_required_checks.sql"),
    include_str!("../migrations/0035_hooks.sql"),
    include_str!("../migrations/0036_merge_batch_finish_mode.sql"),
    include_str!("../migrations/0037_computers.sql"),
    include_str!("../migrations/0038_waiting_messages.sql"),
    include_str!("../migrations/0039_copies.sql"),
    include_str!("../migrations/0040_second_target.sql"),
    include_str!("../migrations/0041_tickets.sql"),
    include_str!("../migrations/0042_phones.sql"),
    include_str!("../migrations/0043_phone_notifications.sql"),
    include_str!("../migrations/0044_limits_and_merging.sql"),
    include_str!("../migrations/0045_reports_and_comments.sql"),
    include_str!("../migrations/0046_reminders_and_ticket_watch.sql"),
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub fn apply(conn: &mut Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", false)?;
    let result = apply_all(conn);
    let enable = conn.pragma_update(None, "foreign_keys", true);
    match (result, enable) {
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn apply_all(conn: &mut Connection) -> Result<()> {
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found > SCHEMA_VERSION {
            return Err(Error::DatabaseTooNew {
                found,
                known: SCHEMA_VERSION,
            });
        }
        if found == SCHEMA_VERSION {
            return Ok(());
        }
        let index = usize::try_from(found).map_err(|e| Error::Corrupt(e.to_string()))?;
        tx.execute_batch(MIGRATIONS[index])?;
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
    }
}
