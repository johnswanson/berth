//! `logs NAME`: the log of one component.

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::{Helpers, Instance, print};
use crate::Error;
use crate::component::{Component, names_of};
use crate::state::State;

/// How many lines `logs` prints unless `--tail` says.
pub(super) const DEFAULT_TAIL: usize = 200;

/// How often `logs --follow` looks for more of the log.
const POLL: Duration = Duration::from_millis(100);

/// The options of `logs`.
pub(super) struct LogOptions {
    /// How many lines of the end of the log to print.
    pub tail: usize,
    /// Whether to go on printing what the log gains.
    pub follow: bool,
}

impl Instance<'_> {
    /// Prints the log of the component `name`.
    ///
    /// A component with a logs hook prints its own log: the hook is called
    /// once, with a context that holds the saved settings as `settings`, the
    /// component's saved state as `state`, and the options as `logs`, a
    /// record with `tail`, a number of lines, and `follow`, true or false.
    /// The hook prints with [`Helpers::print`], and its result is ignored.
    ///
    /// For every other component, prints the last `tail` lines of the
    /// component's log file. With `follow`, goes on printing what the file
    /// gains, until the instance has no process of the component.
    pub(super) fn logs(
        &self,
        components: &[Component],
        name: &str,
        options: &LogOptions,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let Some(component) = components.iter().find(|component| component.name == name) else {
            return Err(Error::new(if components.is_empty() {
                format!("logs {name}: no component has that name: no components are defined")
            } else {
                format!(
                    "logs {name}: no component has that name (the components are: {})",
                    names_of(components)
                )
            }));
        };
        let Some(hook) = &component.logs else {
            if component.only_configures() {
                return Err(Error::new(format!(
                    "logs {name}: the component {name} only configures, so it has no log"
                )));
            }
            return self.print_log_file(name, options, out);
        };
        self.read_saved_ports();
        let context = json!({
            "settings": self.saved_settings()?,
            "state": State::load(&self.state_file())?.of(name),
            "logs": { "tail": options.tail, "follow": options.follow },
        });
        let out = RefCell::new(out);
        let printer = |text: &str| {
            let mut out = out.borrow_mut();
            print(&mut **out, text)?;
            out.flush().map_err(|e| Error::new(format!("cannot write output: {e}")))
        };
        hook.call(&Helpers { instance: self, printer: Some(&printer), progress: None }, &context)?;
        Ok(())
    }

    /// Prints the end of the log file of the component `name`, as `options`
    /// say.
    fn print_log_file(
        &self,
        name: &str,
        options: &LogOptions,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let path = self.log_file(name);
        let fail = |e: std::io::Error| Error::new(format!("cannot read {}: {e}", path.display()));
        let write = |out: &mut dyn Write, bytes: &[u8]| {
            out.write_all(bytes)
                .and_then(|()| out.flush())
                .map_err(|e| Error::new(format!("cannot write output: {e}")))
        };
        let content = match std::fs::read(&path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::new(format!(
                    "logs {name}: the component {name} has no log: {} does not exist, because \
                     the component has started no process",
                    path.display()
                )));
            }
            Err(e) => return Err(fail(e)),
        };
        write(out, last_lines(&content, options.tail))?;
        if !options.follow {
            return Ok(());
        }
        let mut position = content.len() as u64;
        loop {
            // Whether this is the last look is decided before the look, so
            // that what the process wrote as it ended is printed.
            let ended = !self.with_processes()?.iter().any(|component| component == name);
            let (more, next) = read_from(&path, position).map_err(fail)?;
            write(out, &more)?;
            position = next;
            if ended {
                return Ok(());
            }
            self.clock.sleep(POLL);
        }
    }
}

/// The last `count` lines of `content`. A last line without a line end
/// counts as a line.
fn last_lines(content: &[u8], count: usize) -> &[u8] {
    if count == 0 {
        return &[];
    }
    let body = content.strip_suffix(b"\n").unwrap_or(content);
    let start = body
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(count - 1)
        .map_or(0, |(index, _)| index + 1);
    &content[start..]
}

/// What `file` holds from the byte `position` on, and the position after it.
/// A file that is shorter than `position` has started over, and is read from
/// its start.
fn read_from(file: &Path, position: u64) -> std::io::Result<(Vec<u8>, u64)> {
    let mut file = std::fs::File::open(file)?;
    let start = if file.metadata()?.len() < position { 0 } else { position };
    file.seek(SeekFrom::Start(start))?;
    let mut more = Vec::new();
    file.read_to_end(&mut more)?;
    let next = start + more.len() as u64;
    Ok((more, next))
}
