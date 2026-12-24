//! What the Mac is doing right now, for [`super::throttle`], the process
//! priority the indexer runs at, and how a child process ends. The embedder's
//! only FFI lives here.
//!
//! Other platforms report "plugged in and cool", which is full speed.

use super::throttle::{self, Pace, Policy, Signals};

/// `full` or `gentle`: skips the power and heat checks, for benchmarks.
pub const PACE_OVERRIDE: &str = "OVERLOOK_INDEX_PACE";

/// `1` when the user chose to pause on battery; how the app tells the indexer.
pub const PAUSE_ON_BATTERY: &str = "OVERLOOK_INDEX_PAUSE_ON_BATTERY";

pub fn read() -> Signals {
    platform::read()
}

pub fn policy_from_env() -> Policy {
    Policy {
        pause_on_battery: std::env::var(PAUSE_ON_BATTERY).as_deref() == Ok("1"),
    }
}

/// The throttle's verdict for this moment.
pub fn pace(policy: Policy) -> Pace {
    match std::env::var(PACE_OVERRIDE).as_deref() {
        Ok("full") => Pace::Full,
        Ok("gentle") => Pace::Gentle,
        _ => throttle::pace(read(), policy),
    }
}

/// macOS background QoS for this whole process: efficiency cores and throttled disk.
pub fn enter_background_priority() {
    platform::enter_background_priority();
}

/// Ends a child process without running C++ static destructors: llama.cpp's
/// Metal teardown aborts there while a model is still loaded.
pub fn exit_child(code: i32) -> ! {
    platform::exit_child(code)
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState};

    use crate::embed::throttle::{PowerSource, Signals, Thermal};

    /// `kIOPSTimeRemainingUnlimited`: on mains, or a Mac without a battery.
    const TIME_REMAINING_UNLIMITED: f64 = -2.0;

    // Three C calls taking and returning plain numbers; no pointers cross the boundary.
    #[allow(unsafe_code)]
    mod sys {
        #[link(name = "IOKit", kind = "framework")]
        extern "C" {
            fn IOPSGetTimeRemainingEstimate() -> f64;
        }

        pub fn battery_time_remaining() -> f64 {
            unsafe { IOPSGetTimeRemainingEstimate() }
        }

        pub fn set_background_priority() -> bool {
            unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG) == 0 }
        }

        pub fn exit_now(code: i32) -> ! {
            unsafe { libc::_exit(code) }
        }
    }

    pub fn read() -> Signals {
        let process = NSProcessInfo::processInfo();
        let thermal = match process.thermalState() {
            NSProcessInfoThermalState::Fair => Thermal::Fair,
            NSProcessInfoThermalState::Serious => Thermal::Serious,
            NSProcessInfoThermalState::Critical => Thermal::Critical,
            _ => Thermal::Nominal,
        };
        #[allow(clippy::float_cmp)]
        let power = if sys::battery_time_remaining() == TIME_REMAINING_UNLIMITED {
            PowerSource::Ac
        } else {
            PowerSource::Battery
        };
        Signals {
            power,
            low_power_mode: process.isLowPowerModeEnabled(),
            thermal,
        }
    }

    pub fn enter_background_priority() {
        if !sys::set_background_priority() {
            eprintln!("indexer: could not enter background priority");
        }
    }

    pub fn exit_child(code: i32) -> ! {
        sys::exit_now(code)
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use crate::embed::throttle::{PowerSource, Signals, Thermal};

    pub fn read() -> Signals {
        Signals {
            power: PowerSource::Ac,
            low_power_mode: false,
            thermal: Thermal::Nominal,
        }
    }

    pub fn enter_background_priority() {}

    pub fn exit_child(code: i32) -> ! {
        std::process::exit(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_are_readable_on_this_machine() {
        let _ = read();
    }
}
