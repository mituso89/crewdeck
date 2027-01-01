use std::cmp::Reverse;
use std::collections::HashSet;

use crewdeck_store::{NewTicketWrite, TicketCard, TicketPlace};
use crewdeck_types::{
    CardShape, DecisionOption, ITERATION_OPTION_PREFIX, KEEP_FROM_TICKET_OPTION,
    SEND_TO_TICKET_OPTION,
};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::text::signed;
use super::{NewTicket, StateChange, refused};
use crate::Result;
use crate::azure::work_items::{Iteration, WorkItem};
use crate::card::escape_html;
use crate::text::{plural, same_name, shorten};

const SHOWN_ITERATIONS: usize = 4;
const LABEL_MAX_CHARS: usize = 60;
const CUT: &str = "...";
const PARENT_START_MAX_CHARS: usize = 27;
const DAY_CHARS: usize = 10;

fn option(id: impl Into<String>, label: impl Into<String>) -> DecisionOption {
    DecisionOption {
        id: id.into(),
        label: label.into(),
        recommended: false,
    }
}

fn decision(mut yes: Vec<DecisionOption>, no: &str) -> CardShape {
    yes.push(option(KEEP_FROM_TICKET_OPTION, no));
    CardShape::Decision {
        options: yes,
        answer: None,
        expired_at_ms: None,
    }
}

fn exact_text(text: &str) -> String {
    format!("<pre>{}</pre>", escape_html(text))
}

fn named(item: &WorkItem, place: &TicketPlace) -> String {
    format!(
        "<strong>{} {}: {}</strong> in {} ({})",
        escape_html(&item.kind),
        item.id,
        escape_html(&item.title),
        escape_html(&place.azure_project),
        escape_html(&place.organization),
    )
}

pub(super) fn comment(item: &WorkItem, new: &NewTicketWrite, is_own: bool) -> TicketCard {
    let why = if is_own {
        "crewdeck asks because comments by themselves are off for this project."
    } else {
        "crewdeck asks because this is not the task's own ticket."
    };
    TicketCard {
        title: format!("Comment on ticket {}?", item.id),
        body_html: format!(
            "<p>This text goes to {}:</p>{}<p>{why}</p>",
            named(item, &new.place),
            exact_text(&signed(&new.content, new.id)),
        ),
        shape: decision(
            vec![option(SEND_TO_TICKET_OPTION, "Send comment")],
            "Do not send",
        ),
    }
}

pub(super) fn state(item: &WorkItem, place: &TicketPlace, change: &StateChange) -> TicketCard {
    TicketCard {
        title: format!("Change ticket {} to {}?", item.id, change.to),
        body_html: format!(
            "<p>{}</p><p>State now: <strong>{}</strong><br>New state: <strong>{}</strong></p><p>Nothing else on the ticket changes. If the state changes first, crewdeck changes nothing.</p>",
            named(item, place),
            escape_html(&change.from),
            escape_html(&change.to),
        ),
        shape: decision(
            vec![option(SEND_TO_TICKET_OPTION, "Change state")],
            "Do not change",
        ),
    }
}

pub(super) fn create(
    new: &NewTicketWrite,
    ticket: &NewTicket,
    choice: &IterationChoice,
) -> TicketCard {
    TicketCard {
        title: format!(
            "Create this {} in {}?",
            ticket.kind, new.place.azure_project
        ),
        body_html: format!(
            "<p>New <strong>{}</strong> in {} ({}).</p><p>Title:</p>{}<p>This text goes into its field {}:</p>{}{}",
            escape_html(&ticket.kind),
            escape_html(&new.place.azure_project),
            escape_html(&new.place.organization),
            exact_text(&ticket.title),
            ticket.text_field.label(),
            exact_text(&signed(&ticket.description, new.id)),
            choice.explained(),
        ),
        shape: decision(choice.options(), "Do not create"),
    }
}

#[derive(Debug)]
pub(super) struct IterationChoice {
    shown: Vec<Iteration>,
    left_out: usize,
}

fn day(time: Option<&str>) -> Option<&str> {
    time.and_then(|time| time.get(..DAY_CHARS))
}

pub(super) fn day_in(now_ms: i64, time_zone: &TimeZone) -> Result<Date> {
    Timestamp::from_millisecond(now_ms)
        .map(|now| time_zone.to_datetime(now).date())
        .map_err(|error| refused(format!("the time of this computer is wrong: {error}")))
}

impl IterationChoice {
    pub(super) fn new(all: Vec<Iteration>, named: Option<&str>, today: Date) -> Result<Self> {
        let today = today.to_string();
        let today = today.as_str();
        let mut all = all.into_iter();
        let root = all
            .next()
            .ok_or_else(|| refused("Azure DevOps shows no iteration for this project"))?;
        let mut rest = all.collect::<Vec<_>>();
        rest.sort_by_cached_key(|iteration| {
            let start = day(iteration.start.as_deref()).map(str::to_owned);
            let finish = day(iteration.finish.as_deref()).map(str::to_owned);
            let has_started = start.as_deref().is_some_and(|start| start <= today);
            let rank = match &start {
                None => 2,
                Some(_) => u8::from(!has_started),
            };
            let newest_first = Reverse(start.clone().filter(|_| has_started));
            (rank, newest_first, start, finish.is_none(), finish)
        });
        let named = named.map(str::trim).filter(|named| !named.is_empty());
        let named = named
            .map(|named| place_of_named(&rest, named).map(|index| rest.remove(index)))
            .transpose()?;
        let unnamed = rest.len();
        rest.retain(|iteration| {
            day(iteration.finish.as_deref()).is_none_or(|finish| finish >= today)
        });
        let finished = unnamed - rest.len();
        rest.splice(0..0, named);
        let left_out = finished + rest.len().saturating_sub(SHOWN_ITERATIONS);
        rest.truncate(SHOWN_ITERATIONS);
        rest.push(root);
        Ok(Self {
            shown: rest,
            left_out,
        })
    }

    pub(super) fn paths(&self) -> Vec<String> {
        self.shown
            .iter()
            .map(|iteration| iteration.path.clone())
            .collect()
    }

    fn explained(&self) -> String {
        let listed = self
            .shown
            .iter()
            .filter_map(|iteration| {
                let name = escape_html(inside(iteration)?);
                let start = day(iteration.start.as_deref());
                let dates = start.zip(day(iteration.finish.as_deref()));
                Some(dates.map_or_else(
                    || name.clone(),
                    |(start, finish)| format!("{name}: {start} to {finish}"),
                ))
            })
            .collect::<Vec<_>>();
        let sprints = if listed.is_empty() {
            "<p>There is no open sprint to choose.</p>".to_owned()
        } else {
            format!(
                "<p>Each sprint button creates it in that sprint.<br>{}</p>",
                listed.join("<br>")
            )
        };
        let more = match self.left_out {
            0 => String::new(),
            left_out => format!(
                "<p>{left_out} more {} not listed. To use another sprint, press Do not create and write its name in the note.</p>",
                plural(left_out, "sprint is", "sprints are"),
            ),
        };
        format!("{sprints}{more}")
    }

    fn options(&self) -> Vec<DecisionOption> {
        self.labels()
            .into_iter()
            .enumerate()
            .map(|(index, label)| option(format!("{ITERATION_OPTION_PREFIX}{index}"), label))
            .collect()
    }

    fn labels(&self) -> Vec<String> {
        let with_parent = |most: usize| {
            let labels = self.shown.iter().map(|shown| label(shown, most, ""));
            labels.collect::<Vec<_>>()
        };
        [CUT.len(), PARENT_START_MAX_CHARS]
            .into_iter()
            .map(with_parent)
            .find(|labels| labels.iter().collect::<HashSet<_>>().len() == labels.len())
            .unwrap_or_else(|| {
                (1..)
                    .zip(&self.shown)
                    .map(|(line, shown)| {
                        label(shown, CUT.len(), &format!(" (no. {line} in the list)"))
                    })
                    .collect()
            })
    }
}

fn place_of_named(iterations: &[Iteration], named: &str) -> Result<usize> {
    let forms: [fn(&Iteration) -> Option<&str>; 3] =
        [|iteration| Some(&iteration.path), inside, last_part];
    let exactly: fn(&str, &str) -> bool = |one, other| one == other;
    let found = [exactly, same_name]
        .into_iter()
        .flat_map(|same| forms.map(|form| fitting(iterations, |text| same(text, named), form)))
        .find(|found| !found.is_empty())
        .unwrap_or_default();
    match found.as_slice() {
        [index] => Ok(*index),
        [] => Err(refused(format!(
            "there is no iteration `{named}` in this Azure DevOps project; leave iteration out, and the card lists the current and next ones"
        ))),
        several => {
            let paths = several
                .iter()
                .map(|index| format!("`{}`", path_to_pass(iterations, &iterations[*index])))
                .collect::<Vec<_>>()
                .join(", ");
            Err(refused(format!(
                "more than one iteration is called `{named}`; pass one of these paths: {paths}"
            )))
        }
    }
}

fn fitting(
    iterations: &[Iteration],
    is_named: impl Fn(&str) -> bool,
    form: fn(&Iteration) -> Option<&str>,
) -> Vec<usize> {
    (0..)
        .zip(iterations)
        .filter_map(|(index, iteration)| form(iteration).is_some_and(&is_named).then_some(index))
        .collect()
}

fn path_to_pass<'a>(iterations: &[Iteration], iteration: &'a Iteration) -> &'a str {
    inside(iteration)
        .filter(|shown| {
            iterations
                .iter()
                .all(|other| !same_name(&other.path, shown))
        })
        .unwrap_or(&iteration.path)
}

fn last_part(iteration: &Iteration) -> Option<&str> {
    iteration.path.rsplit('\\').next()
}

fn inside(iteration: &Iteration) -> Option<&str> {
    iteration.path.split_once('\\').map(|(_, inside)| inside)
}

fn label(iteration: &Iteration, parent_most: usize, ending: &str) -> String {
    let Some(inside) = inside(iteration) else {
        return "Without a sprint".to_owned();
    };
    let whole = format!("In {inside}");
    if whole.chars().count() <= LABEL_MAX_CHARS {
        return whole;
    }
    let (front, name) = match inside.rsplit_once('\\') {
        Some((parent, name)) => (format!("In {}\\", shorten(parent, parent_most)), name),
        None => ("In ".to_owned(), inside),
    };
    let room = LABEL_MAX_CHARS - front.chars().count() - ending.chars().count();
    format!("{front}{}{ending}", without_middle(name, room))
}

fn without_middle(text: &str, limit: usize) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let kept = limit - CUT.len();
    let start = chars.iter().take(kept / 2);
    let end = chars.iter().skip(chars.len() - (kept - kept / 2));
    start
        .copied()
        .chain(CUT.chars())
        .chain(end.copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW_YEARS_EVE_2026: Date = jiff::civil::date(2026, 12, 31);

    fn iteration(path: &str, dates: Option<(&str, &str)>) -> Iteration {
        let time = |day: &str| format!("{day}T00:00:00Z");
        Iteration {
            path: path.to_owned(),
            start: dates.map(|(start, _)| time(start)),
            finish: dates.map(|(_, finish)| time(finish)),
        }
    }

    fn all() -> Vec<Iteration> {
        vec![
            iteration("Shop", None),
            iteration("Shop\\Old", Some(("2026-01-01", "2026-01-14"))),
            iteration("Shop\\Someday", None),
            iteration("Shop\\Later", Some(("2027-02-01", "2027-02-14"))),
            iteration("Shop\\Next", Some(("2027-01-04", "2027-01-15"))),
            iteration("Shop\\Now", Some(("2026-12-21", "2026-12-31"))),
            iteration("Shop\\Older", Some(("2025-01-01", "2025-01-14"))),
            iteration("Shop\\Oldest", Some(("2024-01-01", "2024-01-14"))),
        ]
    }

    #[test]
    fn the_current_iteration_comes_first_and_neither_a_finished_one_is_listed_nor_any_recommended()
    {
        let choice = IterationChoice::new(all(), None, NEW_YEARS_EVE_2026).unwrap();
        let options = choice.options();
        let labels = options
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "In Now",
                "In Next",
                "In Later",
                "In Someday",
                "Without a sprint"
            ]
        );
        let explained = choice.explained();
        assert!(
            explained.contains("<br>Now: 2026-12-21 to 2026-12-31<br>Next: 2027-01-04"),
            "{explained}"
        );
        assert!(
            explained.contains("3 more sprints are not listed"),
            "{explained}"
        );
        assert!(options.iter().all(|option| !option.recommended));
        assert_eq!(choice.left_out, 3);
        assert_eq!(choice.paths().first().unwrap(), "Shop\\Now");
        assert_eq!(choice.paths().last().unwrap(), "Shop");
    }

    #[test]
    fn a_running_sprint_is_listed_before_the_longer_iterations_around_it() {
        let choice = IterationChoice::new(
            vec![
                iteration("Shop", None),
                iteration("Shop\\Year", Some(("2026-01-01", "2026-12-31"))),
                iteration("Shop\\Half", Some(("2026-07-01", "2026-12-31"))),
                iteration("Shop\\Quarter", Some(("2026-10-01", "2026-12-31"))),
                iteration("Shop\\Month", Some(("2026-12-01", "2026-12-31"))),
                iteration("Shop\\Month\\Sprint", Some(("2026-12-21", "2026-12-31"))),
            ],
            None,
            NEW_YEARS_EVE_2026,
        );
        assert_eq!(
            choice.unwrap().paths(),
            [
                "Shop\\Month\\Sprint",
                "Shop\\Month",
                "Shop\\Quarter",
                "Shop\\Half",
                "Shop"
            ]
        );
        let same_start = IterationChoice::new(
            vec![
                iteration("Shop", None),
                iteration("Shop\\Year", Some(("2027-01-01", "2027-12-31"))),
                iteration("Shop\\Sprint", Some(("2027-01-01", "2027-01-14"))),
            ],
            None,
            jiff::civil::date(2027, 1, 1),
        );
        assert_eq!(same_start.unwrap().paths()[0], "Shop\\Sprint");
    }

    #[test]
    fn the_last_day_of_a_sprint_ends_with_the_local_day() {
        let evening_in_the_west = "2027-01-01T04:00:00Z".parse::<Timestamp>().unwrap();
        let day = |hours| {
            let zone = TimeZone::fixed(jiff::tz::offset(hours));
            day_in(evening_in_the_west.as_millisecond(), &zone).unwrap()
        };
        assert_eq!(day(0), jiff::civil::date(2027, 1, 1));
        assert_eq!(day(-8), NEW_YEARS_EVE_2026);
        let listed = |today| {
            let choice = IterationChoice::new(all(), None, today).unwrap();
            choice.paths().contains(&"Shop\\Now".to_owned())
        };
        assert!(listed(day(-8)));
        assert!(!listed(day(0)));
    }

    #[test]
    fn a_long_sprint_name_is_cut_on_its_button_but_whole_in_the_text() {
        let name = "A very long name of a release ".repeat(3);
        let choice = IterationChoice::new(
            vec![
                iteration("Shop", None),
                iteration(&format!("Shop\\{name}<1>"), None),
            ],
            None,
            NEW_YEARS_EVE_2026,
        )
        .unwrap();
        assert!(choice.options()[0].label.chars().count() <= LABEL_MAX_CHARS);
        let explained = choice.explained();
        assert!(
            explained.contains(&format!("{name}&lt;1&gt;")),
            "{explained}"
        );
        let none = IterationChoice::new(vec![iteration("Shop", None)], None, NEW_YEARS_EVE_2026);
        let none = none.unwrap();
        assert!(none.explained().contains("no open sprint"));
        assert_eq!(none.options().len(), 1);
    }

    fn sprint_labels(paths: &[&str]) -> Vec<String> {
        let sprints = paths
            .iter()
            .map(|path| iteration(&format!("Shop\\{path}"), Some(("2026-12-21", "2027-01-03"))));
        let all = [iteration("Shop", None)].into_iter().chain(sprints);
        let choice = IterationChoice::new(all.collect(), None, NEW_YEARS_EVE_2026).unwrap();
        let mut labels = choice
            .options()
            .into_iter()
            .map(|option| option.label)
            .collect::<Vec<_>>();
        assert_eq!(labels.pop().unwrap(), "Without a sprint");
        let longest = labels.iter().map(|label| label.chars().count()).max();
        assert!(longest.unwrap() <= LABEL_MAX_CHARS, "{labels:?}");
        labels
    }

    #[test]
    fn a_long_path_keeps_the_name_of_its_sprint_on_the_button() {
        let release = "Mobile Applications Team Vietnam\\Release 2027 Q1 Winter";
        let labels = sprint_labels(&[
            &format!("{release}\\Sprint 14"),
            &format!("{release}\\Sprint 15"),
            "Web\\Sprint 15",
        ]);
        assert_eq!(
            labels,
            [
                "In ...\\Sprint 14",
                "In ...\\Sprint 15",
                "In Web\\Sprint 15"
            ]
        );
    }

    #[test]
    fn long_paths_that_end_with_the_same_name_get_different_buttons() {
        let release = "Applications for all customers\\Release 2027 Q1";
        assert_eq!(
            sprint_labels(&[
                &format!("Android {release}\\Sprint 14"),
                &format!("Windows {release}\\Sprint 14"),
            ]),
            [
                "In Android Applications for...\\Sprint 14",
                "In Windows Applications for...\\Sprint 14",
            ]
        );
        let team = "Mobile Applications Team Vietnam";
        assert_eq!(
            sprint_labels(&[
                &format!("{team}\\Release 2027 Q1 Winter\\Sprint 14"),
                &format!("{team}\\Release 2027 Q2 Spring\\Sprint 14"),
            ]),
            [
                "In ...\\Sprint 14 (no. 1 in the list)",
                "In ...\\Sprint 14 (no. 2 in the list)",
            ]
        );
    }

    #[test]
    fn very_long_sprint_names_get_different_buttons() {
        let words = "the sprint about the totals of every report for all of the customers";
        for paths in [
            [format!("Team\\{words} 14"), format!("Team\\{words} 15")],
            [format!("14 {words}"), format!("15 {words}")],
            [format!("{words} 14 {words}"), format!("{words} 15 {words}")],
            [format!("Android\\{words}"), format!("Windows\\{words}")],
        ] {
            let labels = sprint_labels(&[&paths[0], &paths[1]]);
            assert_ne!(labels[0], labels[1]);
        }
    }

    #[test]
    fn an_iteration_that_the_user_named_is_only_listed_first() {
        for named in ["oldest", "Shop\\Oldest"] {
            let choice = IterationChoice::new(all(), Some(named), NEW_YEARS_EVE_2026).unwrap();
            assert_eq!(choice.paths()[..2], ["Shop\\Oldest", "Shop\\Now"]);
        }
        let unknown = IterationChoice::new(all(), Some("Sprint 99"), NEW_YEARS_EVE_2026);
        let error = unknown.unwrap_err().to_string();
        assert!(error.contains("no iteration `Sprint 99`"), "{error}");
    }

    fn first_listed(all: &[Iteration], named: &str) -> String {
        let choice = IterationChoice::new(all.to_vec(), Some(named), NEW_YEARS_EVE_2026).unwrap();
        assert!(choice.options().iter().all(|option| !option.recommended));
        choice.paths().swap_remove(0)
    }

    fn refusal(all: &[Iteration], named: &str) -> String {
        IterationChoice::new(all.to_vec(), Some(named), NEW_YEARS_EVE_2026)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_sprint_that_is_not_listed_can_be_named_as_the_card_shows_paths() {
        let mut all = all();
        let finished = Some(("2023-01-01", "2023-01-14"));
        all.push(iteration("Shop\\Release 9\\Sprint 12", finished));
        let unnamed = IterationChoice::new(all.clone(), None, NEW_YEARS_EVE_2026).unwrap();
        let path = "Shop\\Release 9\\Sprint 12".to_owned();
        assert!(!unnamed.paths().contains(&path));
        for named in [
            "Release 9\\Sprint 12",
            "release 9\\sprint 12",
            "Sprint 12",
            "Shop\\Release 9\\Sprint 12",
        ] {
            assert_eq!(first_listed(&all, named), path, "{named}");
        }
    }

    #[test]
    fn a_sprint_name_that_is_used_twice_is_refused_with_paths_that_are_accepted() {
        let twice = [
            iteration("Shop", None),
            iteration("Shop\\A\\Sprint 1", None),
            iteration("Shop\\B\\Sprint 1", None),
        ];
        let error = refusal(&twice, "Sprint 1");
        assert!(
            error.contains("pass one of these paths: `A\\Sprint 1`, `B\\Sprint 1`"),
            "{error}"
        );
        for named in ["A\\Sprint 1", "B\\Sprint 1"] {
            let path = format!("Shop\\{named}");
            assert_eq!(first_listed(&twice, named), path);
            assert_eq!(first_listed(&twice, &path), path);
        }
    }

    #[test]
    fn a_sprint_name_with_an_accent_is_found_in_any_case_and_an_exact_one_wins() {
        let mut all = vec![
            iteration("Shop", None),
            iteration("Shop\\Quý 1\\Đợt 12", None),
            iteration("Shop\\Later", None),
        ];
        for named in ["đợt 12", "quý 1\\đợt 12", "shop\\QUÝ 1\\ĐỢT 12"] {
            assert_eq!(first_listed(&all, named), "Shop\\Quý 1\\Đợt 12", "{named}");
        }
        all.push(iteration("Shop\\đợt 12", None));
        assert_eq!(first_listed(&all, "đợt 12"), "Shop\\đợt 12");
        assert_eq!(first_listed(&all, "Đợt 12"), "Shop\\Quý 1\\Đợt 12");
    }

    #[test]
    fn a_whole_path_wins_over_a_shorter_form_that_looks_the_same() {
        let all = [
            iteration("Shop", None),
            iteration("Shop\\Release 9\\Sprint 1", None),
            iteration("Shop\\Sprint 1", None),
        ];
        assert_eq!(first_listed(&all, "Sprint 1"), "Shop\\Sprint 1");

        let all = [
            iteration("Shop", None),
            iteration("Shop\\Shop\\A\\Sprint 1", None),
            iteration("Shop\\A\\Sprint 1", None),
        ];
        assert_eq!(first_listed(&all, "Shop\\A\\Sprint 1"), "Shop\\A\\Sprint 1");
        let error = refusal(&all, "Sprint 1");
        assert!(
            error.contains("`Shop\\Shop\\A\\Sprint 1`, `A\\Sprint 1`"),
            "{error}"
        );
        assert_eq!(
            first_listed(&all, "Shop\\Shop\\A\\Sprint 1"),
            "Shop\\Shop\\A\\Sprint 1"
        );
        assert_eq!(first_listed(&all, "A\\Sprint 1"), "Shop\\A\\Sprint 1");
    }
}
