//! The order of the components of a run.

use crate::Error;
use crate::component::Component;

/// What to do when the `after` and `before` fields form a cycle.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnCycle {
    Fail,
    /// Go on, and place first the earliest component of `components` that is
    /// not yet placed.
    Break,
}

/// Returns `components` in an order in which each comes after every
/// component that its `after` field names and before every component that
/// its `before` field names. Components that neither field orders keep their
/// order in `components`. A name of a component that is not in `components`
/// is ignored.
pub(crate) fn order<'a>(
    components: &[&'a Component],
    on_cycle: OnCycle,
) -> Result<Vec<&'a Component>, Error> {
    let index = |name: &String| components.iter().position(|other| &other.name == name);
    // For each component, the components that must come before it.
    let mut earlier: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    for (i, component) in components.iter().enumerate() {
        for j in component.after.iter().filter_map(index) {
            earlier[i].push(j);
        }
        for j in component.before.iter().filter_map(index) {
            earlier[j].push(i);
        }
    }

    let mut placed = vec![false; components.len()];
    let mut ordered = Vec::new();
    while ordered.len() < components.len() {
        let free = (0..components.len())
            .find(|&i| !placed[i] && earlier[i].iter().all(|&j| placed[j]));
        let next = match free {
            Some(next) => next,
            None if on_cycle == OnCycle::Fail => {
                let names: Vec<&str> = cycle(&earlier, &placed)
                    .into_iter()
                    .map(|i| components[i].name.as_str())
                    .collect();
                return Err(Error::new(format!(
                    "the \"after\" and \"before\" fields of these components form a cycle: {}",
                    names.join(", ")
                )));
            }
            None => placed.iter().position(|&placed| !placed).expect("a component is not placed"),
        };
        placed[next] = true;
        ordered.push(components[next]);
    }
    Ok(ordered)
}

/// Returns the members of one cycle among the components that are not
/// placed, given that each of those waits for another of them.
fn cycle(earlier: &[Vec<usize>], placed: &[bool]) -> Vec<usize> {
    let mut path: Vec<usize> = Vec::new();
    let mut at = placed.iter().position(|&placed| !placed).expect("a component is not placed");
    loop {
        if let Some(start) = path.iter().position(|&seen| seen == at) {
            let mut members = path.split_off(start);
            members.sort();
            return members;
        }
        path.push(at);
        at = *earlier[at].iter().find(|&&j| !placed[j]).expect("the component waits for another");
    }
}
