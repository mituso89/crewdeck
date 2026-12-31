use super::{AwakeSystem, Power};

const REASON: &str = "A crewdeck crewmate is working";

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemAwake;

impl AwakeSystem for SystemAwake {
    type Hold = keepawake::KeepAwake;
    type Error = keepawake::Error;

    fn power(&self) -> Power {
        power::read()
    }

    fn hold(&self) -> Result<Self::Hold, Self::Error> {
        let mut builder = keepawake::Builder::default();
        builder
            .reason(REASON)
            .app_name("crewdeck")
            .app_reverse_domain(crate::APP_IDENTIFIER);
        if cfg!(any(target_os = "macos", windows)) {
            return builder.idle(true).create();
        }
        builder
            .sleep(true)
            .create()
            .or_else(|refused| builder.sleep(false).idle(true).create().or(Err(refused)))
    }
}

#[cfg(target_os = "macos")]
mod power {
    use objc2_io_kit::{IOPSGetTimeRemainingEstimate, kIOPSTimeRemainingUnlimited};

    use super::Power;

    pub(super) fn read() -> Power {
        let remaining = IOPSGetTimeRemainingEstimate();
        if remaining == kIOPSTimeRemainingUnlimited {
            Power::External
        } else if remaining >= 0.0 {
            Power::Battery
        } else {
            Power::Unknown
        }
    }
}

#[cfg(windows)]
mod power {
    use windows::System::Power::{BatteryStatus, PowerManager, PowerSupplyStatus};

    use super::Power;

    pub(super) fn read() -> Power {
        if PowerManager::BatteryStatus().is_ok_and(|status| status == BatteryStatus::NotPresent) {
            return Power::External;
        }
        match PowerManager::PowerSupplyStatus() {
            Ok(PowerSupplyStatus::NotPresent) => Power::Battery,
            Ok(_) => Power::External,
            Err(_) => Power::Unknown,
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod power {
    use std::path::Path;

    use super::Power;

    const SUPPLIES: &str = "/sys/class/power_supply";

    pub(super) fn read() -> Power {
        read_from(Path::new(SUPPLIES)).unwrap_or(Power::Unknown)
    }

    fn read_from(supplies: &Path) -> std::io::Result<Power> {
        let mut has_battery = false;
        let mut plugged_in = None;
        let mut battery_states = Vec::new();
        for supply in std::fs::read_dir(supplies)? {
            let supply = supply?.path();
            let field = |name: &str| {
                std::fs::read_to_string(supply.join(name)).map(|text| text.trim().to_owned())
            };
            if field("scope").is_ok_and(|scope| scope == "Device") {
                continue;
            }
            if field("type")? == "Battery" {
                has_battery = true;
                battery_states.push(field("status")?);
            } else if let Ok(online) = field("online") {
                plugged_in = Some(plugged_in.unwrap_or(false) || online != "0");
            }
        }
        if !has_battery {
            return Ok(Power::External);
        }
        Ok(match plugged_in {
            Some(true) => Power::External,
            Some(false) => Power::Battery,
            None if battery_states.iter().any(|state| state == "Discharging") => Power::Battery,
            None if battery_states
                .iter()
                .any(|state| matches!(state.as_str(), "Charging" | "Full" | "Not charging")) =>
            {
                Power::External
            }
            None => Power::Unknown,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn reading(supplies: &[(&str, &[(&str, &str)])]) -> Power {
            let dir = tempfile::tempdir().unwrap();
            for (name, fields) in supplies {
                let supply = dir.path().join(name);
                std::fs::create_dir(&supply).unwrap();
                for (field, value) in *fields {
                    std::fs::write(supply.join(field), format!("{value}\n")).unwrap();
                }
            }
            read_from(dir.path()).unwrap_or(Power::Unknown)
        }

        const BATTERY: (&str, &[(&str, &str)]) =
            ("BAT1", &[("type", "Battery"), ("status", "Discharging")]);

        #[test]
        fn a_laptop_follows_its_charger() {
            for (online, power) in [("1", Power::External), ("0", Power::Battery)] {
                let mains = ("AC1", &[("type", "Mains"), ("online", online)][..]);
                assert_eq!(reading(&[mains, BATTERY]), power, "{online}");
            }
        }

        #[test]
        fn one_connected_charger_of_several_is_enough() {
            let empty = ("AC", &[("type", "Mains"), ("online", "0")][..]);
            let charging = ("ucsi", &[("type", "USB"), ("online", "1")][..]);
            assert_eq!(reading(&[empty, charging, BATTERY]), Power::External);
        }

        #[test]
        fn a_computer_without_its_own_battery_counts_as_plugged_in() {
            let mouse = (
                "hidpp",
                &[
                    ("type", "Battery"),
                    ("scope", "Device"),
                    ("status", "Discharging"),
                ][..],
            );
            assert_eq!(reading(&[]), Power::External);
            assert_eq!(reading(&[mouse]), Power::External);
        }

        #[test]
        fn a_battery_without_a_listed_charger_tells_by_its_own_status() {
            assert_eq!(reading(&[BATTERY]), Power::Battery);
            for (status, power) in [
                ("Charging", Power::External),
                ("Full", Power::External),
                ("Unknown", Power::Unknown),
            ] {
                let battery = ("BAT0", &[("type", "Battery"), ("status", status)][..]);
                assert_eq!(reading(&[battery]), power, "{status}");
            }
        }

        #[test]
        fn an_unreadable_power_state_is_unknown() {
            assert!(read_from(Path::new("/nonexistent/power_supply")).is_err());
            assert_eq!(reading(&[("BAT0", &[("type", "Battery")])]), Power::Unknown);
        }
    }
}
