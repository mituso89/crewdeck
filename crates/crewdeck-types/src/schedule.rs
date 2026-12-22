use std::fmt;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ProjectId, ScheduleId};

const SEARCH_DAYS: usize = 8;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    pub const ALL: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Monday => "Monday",
            Self::Tuesday => "Tuesday",
            Self::Wednesday => "Wednesday",
            Self::Thursday => "Thursday",
            Self::Friday => "Friday",
            Self::Saturday => "Saturday",
            Self::Sunday => "Sunday",
        }
    }

    fn parse(text: &str) -> Result<Self, ScheduleError> {
        let lower = text.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|day| {
                let name = day.name().to_ascii_lowercase();
                lower.len() >= 3 && name.starts_with(&lower)
            })
            .ok_or_else(|| ScheduleError(format!("`{}` is not a day of the week", text.trim())))
    }

    fn from_jiff(day: jiff::civil::Weekday) -> Self {
        match day {
            jiff::civil::Weekday::Monday => Self::Monday,
            jiff::civil::Weekday::Tuesday => Self::Tuesday,
            jiff::civil::Weekday::Wednesday => Self::Wednesday,
            jiff::civil::Weekday::Thursday => Self::Thursday,
            jiff::civil::Weekday::Friday => Self::Friday,
            jiff::civil::Weekday::Saturday => Self::Saturday,
            jiff::civil::Weekday::Sunday => Self::Sunday,
        }
    }

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|day| *day == self)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleError(pub String);

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScheduleError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRule {
    pub days: Vec<Weekday>,
    pub hour: u8,
    pub minute: u8,
    pub timezone: String,
}

impl ScheduleRule {
    pub fn parse(days: &str, time: &str, timezone: &str) -> Result<Self, ScheduleError> {
        let (hour, minute) = parse_time(time)?;
        Self {
            days: parse_days(days)?,
            hour,
            minute,
            timezone: timezone.trim().to_owned(),
        }
        .normalized()
    }

    pub fn normalized(mut self) -> Result<Self, ScheduleError> {
        self.days.sort();
        self.days.dedup();
        if self.days.is_empty() {
            return Err(ScheduleError(
                "a schedule needs at least one day".to_owned(),
            ));
        }
        if self.hour > 23 || self.minute > 59 {
            return Err(ScheduleError(format!(
                "{:02}:{:02} is not a time of day",
                self.hour, self.minute
            )));
        }
        self.time_zone()?;
        Ok(self)
    }

    pub fn time_zone(&self) -> Result<TimeZone, ScheduleError> {
        TimeZone::get(&self.timezone).map_err(|error| {
            ScheduleError(format!(
                "`{}` is not a known IANA time zone: {error}",
                self.timezone
            ))
        })
    }

    pub fn next_run_after(&self, after_ms: i64) -> Result<i64, ScheduleError> {
        let zone = self.time_zone()?;
        let after = Timestamp::from_millisecond(after_ms)
            .map_err(|error| ScheduleError(error.to_string()))?;
        let mut date = zone.to_datetime(after).date();
        for _ in 0..SEARCH_DAYS {
            if self.days.contains(&Weekday::from_jiff(date.weekday())) {
                let local = date.at(
                    i8::try_from(self.hour).unwrap_or_default(),
                    i8::try_from(self.minute).unwrap_or_default(),
                    0,
                    0,
                );
                let run = zone
                    .to_ambiguous_timestamp(local)
                    .compatible()
                    .map_err(|error| ScheduleError(error.to_string()))?
                    .as_millisecond();
                if run > after_ms {
                    return Ok(run);
                }
            }
            date = date
                .tomorrow()
                .map_err(|error| ScheduleError(error.to_string()))?;
        }
        Err(ScheduleError(
            "a schedule needs at least one day".to_owned(),
        ))
    }

    #[must_use]
    pub fn local_time(&self, at_ms: i64) -> Option<String> {
        let zone = self.time_zone().ok()?;
        let at = Timestamp::from_millisecond(at_ms).ok()?;
        Some(
            at.to_zoned_datetime(zone)
                .strftime("%a %Y-%m-%d %H:%M %Z")
                .to_string(),
        )
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{} at {:02}:{:02} ({})",
            describe_days(&self.days),
            self.hour,
            self.minute,
            self.timezone
        )
    }
}

fn describe_days(days: &[Weekday]) -> String {
    use Weekday::{Friday, Monday, Saturday, Sunday, Thursday, Tuesday, Wednesday};
    match days {
        [
            Monday,
            Tuesday,
            Wednesday,
            Thursday,
            Friday,
            Saturday,
            Sunday,
        ] => "Every day".to_owned(),
        [Monday, Tuesday, Wednesday, Thursday, Friday] => "Every weekday".to_owned(),
        [Saturday, Sunday] => "Every weekend day".to_owned(),
        [day] => format!("Every {}", day.name()),
        [rest @ .., last] => {
            let rest = rest
                .iter()
                .map(|day| day.name())
                .collect::<Vec<_>>()
                .join(", ");
            format!("Every {rest} and {}", last.name())
        }
        [] => "Never".to_owned(),
    }
}

pub fn parse_time(text: &str) -> Result<(u8, u8), ScheduleError> {
    let invalid = || ScheduleError(format!("`{}` is not a time like 09:00", text.trim()));
    let (hour, minute) = text.trim().split_once(':').ok_or_else(invalid)?;
    if hour.is_empty() || hour.len() > 2 || minute.len() != 2 {
        return Err(invalid());
    }
    let hour: u8 = hour.parse().ok().ok_or_else(invalid)?;
    let minute: u8 = minute.parse().ok().ok_or_else(invalid)?;
    if hour > 23 || minute > 59 {
        return Err(invalid());
    }
    Ok((hour, minute))
}

pub fn parse_days(text: &str) -> Result<Vec<Weekday>, ScheduleError> {
    let lower = text.trim().to_ascii_lowercase();
    match lower.as_str() {
        "daily" | "every day" => return Ok(Weekday::ALL.to_vec()),
        "weekdays" => return Ok(Weekday::ALL[..5].to_vec()),
        "weekends" => return Ok(Weekday::ALL[5..].to_vec()),
        _ => {}
    }
    let mut days = Vec::new();
    for part in lower.split(',').map(str::trim) {
        if part.is_empty() {
            return Err(ScheduleError(format!("`{}` has an empty day", text.trim())));
        }
        match part.split_once('-') {
            Some((first, last)) => {
                let first = Weekday::parse(first)?.index();
                let last = Weekday::parse(last)?.index();
                if first > last {
                    return Err(ScheduleError(format!(
                        "`{part}` runs backwards; write days from Monday to Sunday"
                    )));
                }
                days.extend_from_slice(&Weekday::ALL[first..=last]);
            }
            None => days.push(Weekday::parse(part)?),
        }
    }
    days.sort();
    days.dedup();
    Ok(days)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: ScheduleId,
    pub project_id: ProjectId,
    pub name: String,
    pub text: String,
    pub rule: ScheduleRule,
    pub paused: bool,
    pub created_at_ms: i64,
    pub last_run_at_ms: Option<i64>,
    pub next_run_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSchedule {
    pub project_id: ProjectId,
    pub name: String,
    pub text: String,
    pub rule: ScheduleRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetSchedulePaused {
    pub schedule_id: ScheduleId,
    pub paused: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(text: &str) -> i64 {
        text.parse::<Timestamp>().unwrap().as_millisecond()
    }

    fn rule(days: &str, time: &str, timezone: &str) -> ScheduleRule {
        ScheduleRule::parse(days, time, timezone).unwrap()
    }

    #[test]
    fn day_lists_accept_names_ranges_and_shortcuts() {
        use Weekday::{Friday, Monday, Saturday, Sunday, Tuesday, Wednesday};
        assert_eq!(parse_days("weekdays"), Ok(Weekday::ALL[..5].to_vec()));
        assert_eq!(parse_days("Daily"), Ok(Weekday::ALL.to_vec()));
        assert_eq!(parse_days("weekends"), Ok(vec![Saturday, Sunday]));
        assert_eq!(parse_days("mon-wed"), Ok(vec![Monday, Tuesday, Wednesday]));
        assert_eq!(
            parse_days("fri, Monday,wed,mon"),
            Ok(vec![Monday, Wednesday, Friday])
        );
        assert_eq!(
            parse_days("sat-sun,mon"),
            Ok(vec![Monday, Saturday, Sunday])
        );
    }

    #[test]
    fn day_lists_reject_unknown_backwards_and_empty_parts() {
        assert!(parse_days("someday").is_err());
        assert!(parse_days("mo").is_err());
        assert!(parse_days("fri-mon").is_err());
        assert!(parse_days("mon,,tue").is_err());
        assert!(parse_days("").is_err());
    }

    #[test]
    fn times_are_24_hour_with_two_digit_minutes() {
        assert_eq!(parse_time("09:00"), Ok((9, 0)));
        assert_eq!(parse_time("9:05"), Ok((9, 5)));
        assert_eq!(parse_time(" 23:59 "), Ok((23, 59)));
        for bad in ["24:00", "12:60", "9", "9:5", "nine:00", ":30", "123:00", ""] {
            assert!(parse_time(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn rules_need_a_day_and_a_known_time_zone() {
        assert!(ScheduleRule::parse("weekdays", "09:00", "Europe/Berlin").is_ok());
        assert!(ScheduleRule::parse("weekdays", "09:00", "Mars/Olympus").is_err());
        assert!(
            ScheduleRule {
                days: Vec::new(),
                hour: 9,
                minute: 0,
                timezone: "UTC".to_owned(),
            }
            .normalized()
            .is_err()
        );
        assert!(
            ScheduleRule {
                days: vec![Weekday::Monday],
                hour: 24,
                minute: 0,
                timezone: "UTC".to_owned(),
            }
            .normalized()
            .is_err()
        );
    }

    #[test]
    fn rules_read_in_plain_words() {
        assert_eq!(
            rule("weekdays", "09:00", "Europe/Berlin").describe(),
            "Every weekday at 09:00 (Europe/Berlin)"
        );
        assert_eq!(
            rule("daily", "7:30", "UTC").describe(),
            "Every day at 07:30 (UTC)"
        );
        assert_eq!(
            rule("weekends", "10:00", "UTC").describe(),
            "Every weekend day at 10:00 (UTC)"
        );
        assert_eq!(
            rule("wed", "18:15", "UTC").describe(),
            "Every Wednesday at 18:15 (UTC)"
        );
        assert_eq!(
            rule("mon,wed,fri", "08:00", "UTC").describe(),
            "Every Monday, Wednesday and Friday at 08:00 (UTC)"
        );
    }

    #[test]
    fn run_times_print_in_the_rule_time_zone() {
        let berlin = rule("weekdays", "09:00", "Europe/Berlin");
        assert_eq!(
            berlin.local_time(ms("2026-12-21T08:00:00Z")),
            Some("Mon 2026-12-21 09:00 CET".to_owned())
        );
        assert_eq!(
            berlin.local_time(ms("2026-06-22T07:00:00Z")),
            Some("Mon 2026-06-22 09:00 CEST".to_owned())
        );
    }

    #[test]
    fn the_next_weekday_run_skips_the_weekend() {
        let weekdays = rule("weekdays", "09:00", "Europe/Berlin");
        assert_eq!(
            weekdays.next_run_after(ms("2026-12-18T07:00:00Z")),
            Ok(ms("2026-12-18T08:00:00Z"))
        );
        assert_eq!(
            weekdays.next_run_after(ms("2026-12-18T08:00:00Z")),
            Ok(ms("2026-12-21T08:00:00Z"))
        );
        assert_eq!(
            weekdays.next_run_after(ms("2026-12-19T12:00:00Z")),
            Ok(ms("2026-12-21T08:00:00Z"))
        );
    }

    #[test]
    fn a_single_day_rule_waits_a_full_week_after_its_run() {
        let monday = rule("mon", "09:00", "UTC");
        assert_eq!(
            monday.next_run_after(ms("2026-12-21T09:00:00Z")),
            Ok(ms("2026-12-28T09:00:00Z"))
        );
    }

    #[test]
    fn the_time_zone_is_the_rule_not_the_machine() {
        let tokyo = rule("daily", "09:00", "Asia/Tokyo");
        let new_york = rule("daily", "09:00", "America/New_York");
        let after = ms("2026-12-22T12:00:00Z");
        assert_eq!(tokyo.next_run_after(after), Ok(ms("2026-12-23T00:00:00Z")));
        assert_eq!(
            new_york.next_run_after(after),
            Ok(ms("2026-12-22T14:00:00Z"))
        );
    }

    #[test]
    fn runs_keep_their_local_time_across_a_dst_change() {
        let daily = rule("daily", "09:00", "Europe/Berlin");
        let before = daily.next_run_after(ms("2026-03-28T09:00:00Z"));
        let after = daily.next_run_after(ms("2026-03-29T00:00:00Z"));
        assert_eq!(before, Ok(ms("2026-03-29T07:00:00Z")));
        assert_eq!(after, Ok(ms("2026-03-29T07:00:00Z")));
        assert_eq!(
            daily.next_run_after(ms("2026-03-28T07:59:59Z")),
            Ok(ms("2026-03-28T08:00:00Z"))
        );
        assert_eq!(
            daily.next_run_after(ms("2026-10-24T06:00:00Z")),
            Ok(ms("2026-10-24T07:00:00Z"))
        );
        assert_eq!(
            daily.next_run_after(ms("2026-10-24T07:00:00Z")),
            Ok(ms("2026-10-25T08:00:00Z"))
        );
    }

    #[test]
    fn a_time_skipped_by_dst_runs_once_just_after_the_gap() {
        let night = rule("daily", "02:30", "Europe/Berlin");
        assert_eq!(
            night.next_run_after(ms("2026-03-28T12:00:00Z")),
            Ok(ms("2026-03-29T01:30:00Z"))
        );
        assert_eq!(
            night.next_run_after(ms("2026-03-29T01:30:00Z")),
            Ok(ms("2026-03-30T00:30:00Z"))
        );
    }

    #[test]
    fn a_time_repeated_by_dst_runs_once() {
        let night = rule("daily", "02:30", "Europe/Berlin");
        let first = night.next_run_after(ms("2026-10-24T12:00:00Z"));
        assert_eq!(first, Ok(ms("2026-10-25T00:30:00Z")));
        assert_eq!(
            night.next_run_after(ms("2026-10-25T00:30:00Z")),
            Ok(ms("2026-10-26T01:30:00Z"))
        );
    }
}
