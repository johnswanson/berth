# A process that exits before its component is ready is an error

A ready hook returns false for "not yet", and berth then asks again. Every component that starts a process wrote the same check by hand at the top of its ready hook: when the process is gone, raise an error that points at the log. We decided that berth makes the check itself. When a ready hook returns false, and the component started a process in this run and now has no process, berth fails with an error that names the component and says to run `berth logs` for it. No component can turn the rule off.

## Considered options

- **A helper that returns the path of a component's log.** The hook keeps its check, one line shorter. Rejected: every author still has to remember the check, and a hook without it waits until the timeout of `--wait`.
- **A declarative `ready` field for a process component**, like the `ready` field of a container definition. Rejected: the field is fixed when the file loads, and the address that a process listens on can come from the settings, which do not exist then.

## Consequences

- A component whose process exits by design, and which becomes ready only later, cannot say "not yet" after the exit. Its ready hook must return true, or the component must keep a process until it is ready. We knew of no such component when we decided.
- A component whose process exits by design and is ready at once still works: its ready hook returns true, as the hook of a one-time build does when the build has left its output.
- The rule does not apply to a component that started no process in the run, such as a container component or one that only writes a file.
