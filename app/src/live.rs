//! Running the real window unattended, to measure it: the editor and the
//! game both take `--profile FILE`, `--ticks FROM-TO`, `--input SPEC` and
//! `--no-vsync`. The first `FROM` ticks play at once, so a battle is under
//! way when the window starts; from then on it runs as it does for a
//! player, and quits after tick `TO`. The simulation is the same every
//! time, so two builds can be compared over the same stretch of play.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use reign::assets::AssetDb;
use reign::core::InputFrame;

use crate::headless::{Hold, input_at, input_map, parse_input};
use crate::runtime::World;

/// What the command line asked for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Live {
    pub input: Option<String>,
    pub profile: Option<PathBuf>,
    pub ticks: Option<(u64, u64)>,
    pub no_vsync: bool,
}

/// Ticks after `--ticks`' first before measuring, while the window opens
/// and textures load.
const SETTLE: u64 = 240;

struct Running {
    live: Live,
    holds: Vec<Hold>,
}

static LIVE: OnceLock<Running> = OnceLock::new();

impl Live {
    /// Takes one of the flags and its value; `None` if `arg` isn't one.
    pub fn flag(
        &mut self,
        arg: &str,
        mut value: impl FnMut() -> Option<String>,
    ) -> Option<Result<(), String>> {
        Some(match arg {
            "--no-vsync" => {
                self.no_vsync = true;
                Ok(())
            }
            "--profile" => match value() {
                Some(file) => {
                    self.profile = Some(file.into());
                    Ok(())
                }
                None => Err("--profile needs a file to write".into()),
            },
            "--ticks" => match value().as_deref().and_then(parse_ticks) {
                Some(ticks) => {
                    self.ticks = Some(ticks);
                    Ok(())
                }
                None => Err("--ticks needs FROM-TO, such as 1200-3600".into()),
            },
            _ => return None,
        })
    }

    /// Starts using the options, once the project's assets are open.
    pub fn begin(self, db: Option<&AssetDb>) -> Result<(), String> {
        let holds = match (&self.input, db) {
            (Some(spec), Some(db)) => {
                parse_input(spec, &input_map(db).map_err(|e| e.to_string())?)?
            }
            _ => Vec::new(),
        };
        if self.profile.is_some() && self.ticks.is_none() {
            return Err("--profile needs --ticks FROM-TO to know what to measure".into());
        }
        let _ = LIVE.set(Running { live: self, holds });
        Ok(())
    }
}

fn parse_ticks(text: &str) -> Option<(u64, u64)> {
    let (from, to) = text.split_once('-')?;
    let (from, to) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
    (from < to).then_some((from, to))
}

/// Whether to present without waiting for the display.
pub(crate) fn no_vsync() -> bool {
    LIVE.get().is_some_and(|r| r.live.no_vsync)
}

/// Plays up to `--ticks`' first tick, on the first tick of all. `step` runs
/// one tick with an input.
pub(crate) fn catch_up(world: &mut World, mut step: impl FnMut(&mut World, InputFrame)) {
    let Some(Running { live: Live { ticks: Some((from, _)), .. }, holds }) = LIVE.get() else {
        return;
    };
    while world.now() < *from {
        let input = input_at(holds, world.now());
        step(world, input);
    }
}

/// This tick's `--input`, instead of the keyboard and mouse.
pub(crate) fn input(world: &World) -> Option<InputFrame> {
    let r = LIVE.get().filter(|r| r.live.input.is_some())?;
    Some(input_at(&r.holds, world.now()))
}

/// After each tick: starts and ends the measuring. Whether to quit.
pub(crate) fn ticked(world: &World) -> bool {
    let Some(Running { live: Live { ticks: Some((from, to)), profile, .. }, .. }) = LIVE.get()
    else {
        return false;
    };
    if let Some(file) = profile {
        if world.now() >= from + SETTLE && world.now() < *to && !reign::profile::on() {
            reign::profile::start(Duration::from_millis(200));
        }
        if world.now() >= *to
            && let Some(report) = reign::profile::finish()
        {
            match std::fs::write(file, report) {
                Ok(()) => log::info!("wrote {}", file.display()),
                Err(e) => log::error!("can't write {}: {e}", file.display()),
            }
            // What was played, to tell whether two runs were the same.
            log::info!("tick {}: scene {:016x}", world.now(), reign::core::checksum(&world.scene));
        }
    }
    world.now() >= *to
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_taken_or_left() {
        let mut live = Live::default();
        assert_eq!(live.flag("--ticks", || Some("10-20".into())), Some(Ok(())));
        assert_eq!(live.ticks, Some((10, 20)));
        assert!(live.flag("--ticks", || Some("20-10".into())).unwrap().is_err());
        assert!(live.flag("--profile", || None).unwrap().is_err());
        assert_eq!(live.flag("--no-vsync", || None), Some(Ok(())));
        assert!(live.no_vsync);
        assert_eq!(live.flag("--play", || None), None);
    }
}
