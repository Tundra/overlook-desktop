//! How hard the indexer may work right now. Process priority keeps its CPU and
//! disk use out of the way but does not throttle the GPU, so on battery or a
//! warm Mac the indexer duty-cycles: one call to the model, then a rest sized by [`Pace`].

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Share of wall time spent embedding on battery.
pub const HALF_DUTY: f64 = 0.5;
/// Share of wall time spent embedding on a warm Mac.
pub const GENTLE_DUTY: f64 = 0.2;
/// Chunks handed to the model between two looks at the signals.
pub const FULL_CHUNKS: u32 = 8;
/// One chunk keeps each GPU burst to roughly a tenth of a second.
pub const GENTLE_CHUNKS: u32 = 1;
/// A slow call must not turn into a rest so long the indexer looks stalled.
pub const MAX_REST: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signals {
    pub power: PowerSource,
    pub low_power_mode: bool,
    pub thermal: Thermal,
}

/// The user's choices about when indexing may run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    pub pause_on_battery: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Battery,
    LowPower,
    Thermal,
}

/// Why indexing is running below full speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlowReason {
    Battery,
    Warm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Full,
    /// On battery: full batches, resting as long as it worked.
    Half,
    /// The Mac is warm: short bursts with long rests.
    Gentle,
    Paused(PauseReason),
}

pub fn pace(signals: Signals, policy: Policy) -> Pace {
    if signals.thermal >= Thermal::Serious {
        return Pace::Paused(PauseReason::Thermal);
    }
    if signals.low_power_mode {
        return Pace::Paused(PauseReason::LowPower);
    }
    let on_battery = signals.power == PowerSource::Battery;
    if on_battery && policy.pause_on_battery {
        return Pace::Paused(PauseReason::Battery);
    }
    if signals.thermal == Thermal::Fair {
        return Pace::Gentle;
    }
    if on_battery {
        return Pace::Half;
    }
    Pace::Full
}

impl Pace {
    /// How many chunks to embed before looking at the signals again.
    pub fn chunks(self) -> u32 {
        match self {
            Pace::Full | Pace::Half => FULL_CHUNKS,
            Pace::Gentle => GENTLE_CHUNKS,
            Pace::Paused(_) => 0,
        }
    }

    /// How long to stay off the GPU after a call that kept it busy for `busy`.
    pub fn rest_after(self, busy: Duration) -> Duration {
        let duty = match self {
            Pace::Full | Pace::Paused(_) => return Duration::ZERO,
            Pace::Half => HALF_DUTY,
            Pace::Gentle => GENTLE_DUTY,
        };
        busy.mul_f64((1.0 - duty) / duty).min(MAX_REST)
    }

    pub fn slow_reason(self) -> Option<SlowReason> {
        match self {
            Pace::Half => Some(SlowReason::Battery),
            Pace::Gentle => Some(SlowReason::Warm),
            Pace::Full | Pace::Paused(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLUGGED_IN: Signals = Signals {
        power: PowerSource::Ac,
        low_power_mode: false,
        thermal: Thermal::Nominal,
    };

    const ON_BATTERY: Signals = Signals {
        power: PowerSource::Battery,
        ..PLUGGED_IN
    };
    const PAUSE_ON_BATTERY: Policy = Policy {
        pause_on_battery: true,
    };

    fn default_pace(signals: Signals) -> Pace {
        pace(signals, Policy::default())
    }

    #[test]
    fn full_speed_when_plugged_in_and_cool() {
        assert_eq!(default_pace(PLUGGED_IN), Pace::Full);
    }

    #[test]
    fn half_speed_on_battery() {
        assert_eq!(default_pace(ON_BATTERY), Pace::Half);
    }

    #[test]
    fn paused_on_battery_only_when_the_user_asks() {
        assert_eq!(
            pace(ON_BATTERY, PAUSE_ON_BATTERY),
            Pace::Paused(PauseReason::Battery)
        );
        assert_eq!(pace(PLUGGED_IN, PAUSE_ON_BATTERY), Pace::Full);
    }

    #[test]
    fn gentle_when_warm() {
        let warm = Signals {
            thermal: Thermal::Fair,
            ..PLUGGED_IN
        };
        assert_eq!(default_pace(warm), Pace::Gentle);
        assert_eq!(
            default_pace(Signals {
                power: PowerSource::Battery,
                ..warm
            }),
            Pace::Gentle
        );
    }

    #[test]
    fn a_slowed_pace_says_why() {
        assert_eq!(Pace::Half.slow_reason(), Some(SlowReason::Battery));
        assert_eq!(Pace::Gentle.slow_reason(), Some(SlowReason::Warm));
        assert_eq!(Pace::Full.slow_reason(), None);
        assert_eq!(Pace::Paused(PauseReason::Battery).slow_reason(), None);
        let json = |reason| serde_json::to_string(&reason).expect("json");
        assert_eq!(json(SlowReason::Battery), "\"battery\"");
        assert_eq!(json(SlowReason::Warm), "\"warm\"");
    }

    #[test]
    fn paused_in_low_power_mode_and_heat() {
        let low_power = Signals {
            low_power_mode: true,
            ..PLUGGED_IN
        };
        assert_eq!(default_pace(low_power), Pace::Paused(PauseReason::LowPower));

        for thermal in [Thermal::Serious, Thermal::Critical] {
            assert_eq!(
                default_pace(Signals {
                    thermal,
                    ..PLUGGED_IN
                }),
                Pace::Paused(PauseReason::Thermal)
            );
        }
    }

    #[test]
    fn the_most_serious_reason_wins() {
        let everything = Signals {
            power: PowerSource::Battery,
            low_power_mode: true,
            thermal: Thermal::Critical,
        };
        assert_eq!(
            pace(everything, PAUSE_ON_BATTERY),
            Pace::Paused(PauseReason::Thermal)
        );
        assert_eq!(
            pace(
                Signals {
                    thermal: Thermal::Nominal,
                    ..everything
                },
                PAUSE_ON_BATTERY
            ),
            Pace::Paused(PauseReason::LowPower)
        );
    }

    #[test]
    fn gentle_rests_four_times_as_long_as_it_worked() {
        let busy = Duration::from_millis(100);
        assert_eq!(Pace::Gentle.rest_after(busy), Duration::from_millis(400));
        assert_eq!(Pace::Half.rest_after(busy), busy);
        assert_eq!(Pace::Full.rest_after(busy), Duration::ZERO);
        assert_eq!(Pace::Gentle.rest_after(Duration::from_secs(60)), MAX_REST);
    }

    #[test]
    fn batch_size_follows_the_pace() {
        assert_eq!(Pace::Full.chunks(), FULL_CHUNKS);
        assert_eq!(Pace::Half.chunks(), FULL_CHUNKS);
        assert_eq!(Pace::Gentle.chunks(), GENTLE_CHUNKS);
        assert_eq!(Pace::Paused(PauseReason::Battery).chunks(), 0);
    }

    #[test]
    fn pause_reasons_serialize_as_the_ui_expects() {
        let json = |reason| serde_json::to_string(&reason).expect("json");
        assert_eq!(json(PauseReason::Battery), "\"battery\"");
        assert_eq!(json(PauseReason::LowPower), "\"low_power\"");
        assert_eq!(json(PauseReason::Thermal), "\"thermal\"");
    }
}
