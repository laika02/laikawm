//! Which terminal a new window takes the place of.
//!
//! Only process ancestry counts, never titles: the window's client must
//! descend from the client of a window with the rule `swallow #true`.

use smithay::{reexports::wayland_server::Resource, wayland::shell::xdg::ToplevelSurface};
use wm_config::RuleEffect;
use wm_core::WindowId;

use crate::state::State;

/// More than any sensible chain of shells and wrappers.
const GENERATIONS: usize = 64;

/// The parent in the contents of `/proc/PID/stat`.
fn parent_in(stat: &str) -> Option<i32> {
    // The program's name is in parentheses and may contain anything.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn ancestors(pid: i32) -> impl Iterator<Item = i32> {
    let parent = |pid: &i32| {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        parent_in(&String::from_utf8_lossy(&stat)).filter(|p| *p > 1)
    };
    std::iter::successors(parent(&pid), parent).take(GENERATIONS)
}

impl State {
    fn pid_of(&self, toplevel: &ToplevelSurface) -> Option<i32> {
        let client = toplevel.wl_surface().client()?;
        Some(client.get_credentials(&self.display_handle).ok()?.pid)
    }

    /// The terminal whose place a new tiled window takes, if any.
    pub fn host_for(&self, toplevel: &ToplevelSurface, rules: &RuleEffect) -> Option<WindowId> {
        // A terminal started from another gets a tile of its own.
        if rules.swallow.is_some() || rules.workspace.is_some() || toplevel.parent().is_some() {
            return None;
        }
        let terminals = self.windows.values().filter_map(|m| m.window.toplevel());
        if !terminals.into_iter().any(|t| self.rules_for(t).swallow == Some(true)) {
            return None;
        }
        let owners: Vec<_> = self
            .windows
            .iter()
            .filter_map(|(id, m)| m.window.toplevel().map(|t| (*id, t)))
            .filter_map(|(id, t)| Some((id, t, self.pid_of(t)?)))
            .collect();
        // Only the nearest program with a window counts: what an editor opens
        // is not the business of the terminal the editor came from.
        let nearest = ancestors(self.pid_of(toplevel)?)
            .find(|pid| owners.iter().any(|(.., owner)| owner == pid))?;
        let mut its = owners.iter().filter(|(.., owner)| *owner == nearest);
        // With several windows in one process there is no telling which.
        let (Some((id, terminal, _)), None) = (its.next(), its.next()) else { return None };
        (self.rules_for(terminal).swallow == Some(true)).then_some(*id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_are_found() {
        assert_eq!(parent_in("12 (sh) S 7 12 12 0"), Some(7));
        assert_eq!(parent_in("12 (a) R 1 (b) S 7 12"), Some(7));
        assert_eq!(parent_in("nonsense"), None);
        let own = std::process::id() as i32;
        assert_eq!(ancestors(own).next(), Some(std::os::unix::process::parent_id() as i32));
    }
}
