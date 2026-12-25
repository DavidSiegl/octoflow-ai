//! Reaching origin through a short outage of it: how long a run waits for it to answer again, and what the human is told
//! meanwhile and at the end. Which failures say so is crate::origin_failure's.

use super::{Clocks, Human};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;
use crate::interrupt::Interrupt;
use crate::origin_failure::{origin_unreachable, GITHUB_BY_SSH};

/// Seconds waited before each try after the first; one try more than there are waits. About a minute and a half in
/// all: a blip of the network or of the forge, as GitHub's refusing known keys during its incident of 2026-11-04,
/// passes in that, and a longer outage is left to the human, who resumes the run.
const WAITS: [u64; 3] = [5, 20, 60];

/// reach's result, reach being a call that reaches origin (a fetch or an `ls-remote`, alone or with local git work
/// around it, as a fast-forward to what was fetched, or gh's lookup of its repository), tried again while its error says
/// origin could not be reached: up to WAITS.len() more times, each after a wait on clocks that human is told of
/// first, as `origin unreachable, trying again in 20 s (2 of 3)`.
///
/// Errors: reach's error as it is, at once, when it says something else (origin_unreachable), or when interrupt is
/// raised by the time a try fails or during the wait after it; after the last try, its error followed by a line saying
/// how many tries were made and what to check, naming GitHub's checks when the error names github.com, which
/// origin_unreachable still says of it.
pub fn reaching_origin<T>(
    clocks: &dyn Clocks,
    human: &dyn Human,
    interrupt: &Interrupt,
    mut reach: impl FnMut() -> Result<T, OrchestratorError>,
) -> Result<T, OrchestratorError> {
    let mut waits = WAITS.iter().enumerate();
    loop {
        let e = match reach() {
            Ok(reached) => return Ok(reached),
            Err(e) if !origin_unreachable(&e) || interrupt.is_raised() => return Err(e),
            Err(e) => e,
        };
        let Some((i, wait)) = waits.next() else {
            return Err(OrchestratorError(format!("{e}\n({})", gave_up(&e))));
        };
        human.log(&format!("{REMOTE} unreachable, trying again in {wait} s ({} of {})", i + 1, WAITS.len()));
        clocks.sleep(*wait as f64);
        if interrupt.is_raised() {
            return Err(e);
        }
    }
}

/// The line reaching_origin's last error ends with, for e, the last try's error: the tries made, and what to check,
/// as far as e tells where origin is.
fn gave_up(e: &OrchestratorError) -> String {
    let mut checks = vec![];
    if e.0.contains(GITHUB_BY_SSH) {
        checks.push("`ssh -T git@github.com`");
    }
    if e.0.contains("github.com") {
        checks.push("https://www.githubstatus.com");
    }
    let tries = WAITS.len() + 1;
    match checks.as_slice() {
        [] => format!("{REMOTE} still unreachable after {tries} tries; check that it can be reached"),
        _ => {
            let checks = checks.join(", and ");
            format!("{REMOTE} still unreachable after {tries} tries; check that it can be reached: {checks}")
        }
    }
}

#[cfg(test)]
mod tests;
