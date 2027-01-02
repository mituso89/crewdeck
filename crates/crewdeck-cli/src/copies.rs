use std::path::Path;

use clap::Subcommand;
use crewdeck_types::{CopiesView, CoreAnswer, CoreCommand, MissedKind, TakenOver};

use crate::{CONTROL_ANSWER_WAIT, OTHER_ANSWER, clean_line, require_running_core, send};

#[derive(Subcommand)]
pub(crate) enum CopiesCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Forget {
        copy_id: String,
    },
}

pub(crate) async fn run(data_dir: &Path, command: CopiesCommand) -> Result<(), String> {
    match command {
        CopiesCommand::List { json } => {
            let copies = ask(data_dir, CoreCommand::Copies).await?;
            if json {
                let text = serde_json::to_string_pretty(&copies);
                println!("{}", text.map_err(|error| error.to_string())?);
            } else {
                print(&copies);
            }
        }
        CopiesCommand::Forget { copy_id } => {
            let device_id = copy_id
                .parse()
                .map_err(|error| format!("copy id {copy_id} is not a valid id: {error}"))?;
            let known = ask(data_dir, CoreCommand::Copies).await?;
            if !known.holders.iter().any(|copy| copy.device_id == device_id) {
                return Err(format!("no computer with the id {device_id} keeps a copy"));
            }
            ask(data_dir, CoreCommand::ForgetCopy { device_id }).await?;
            println!("forgot the copy {device_id}");
        }
    }
    Ok(())
}

async fn ask(data_dir: &Path, command: CoreCommand) -> Result<CopiesView, String> {
    let control = require_running_core(data_dir).await?;
    match send(&control, command, CONTROL_ANSWER_WAIT).await? {
        CoreAnswer::Copies(copies) => Ok(copies),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

fn print(copies: &CopiesView) {
    if copies.holders.is_empty() {
        println!("No other computer keeps a copy of this one.");
    }
    for copy in &copies.holders {
        let state = match (copy.heard, copy.copied_at_ms) {
            (false, _) => "not heard since crewdeck started here",
            (true, None) => "no whole copy yet",
            (true, Some(_)) => "has a copy",
        };
        println!("{}  {}  {state}", copy.device_id, clean_line(&copy.name));
    }
    if let Some(why) = &copies.nothing_leaves {
        println!("{}", clean_line(why));
    }
    if let Some(report) = &copies.taken_over {
        print_report(report);
    }
    if let Some(what) = &copies.earlier_work {
        println!("{}", clean_line(what));
    }
}

fn print_report(report: &TakenOver) {
    println!(
        "{} took over the work of this computer (take over number {}).",
        clean_line(&report.by),
        report.number
    );
    if let Some(folder) = &report.folder {
        println!("The record from before is in {}", clean_line(folder));
    }
    if !report.missed.is_empty() {
        println!("What never reached it:");
    }
    for missed in &report.missed {
        let key = match (&missed.task_key, missed.kind) {
            (Some(key), _) => key,
            (None, MissedKind::Message) => "conversation",
            (None, _) => "work",
        };
        println!("  {}  {}", clean_line(key), clean_line(&missed.text));
    }
    if report.more_missed > 0 {
        println!("  and {} earlier ones", report.more_missed);
    }
}
