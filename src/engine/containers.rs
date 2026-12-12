//! The container helpers: what the hooks of a container component do.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::json;

use super::{Helpers, HookOutput};
use crate::Error;
use crate::component::{Data, RunState};
use crate::container::{Commands, Definition, Found, Ready, Wanted, fetch, name_of, no_such_image};
use crate::versions::{self, Word};

/// How long a readiness check waits for a port to accept a connection.
const CONNECT: Duration = Duration::from_secs(1);

impl Helpers<'_> {
    fn container_commands(&self) -> Commands<'_> {
        Commands { program: &self.instance.container_program, identity: &self.instance.identity }
    }

    /// Runs `command` of the container program, and returns what it printed.
    /// Fails, with what the command wrote to its errors, when the command
    /// fails.
    fn container_run(&self, command: &[String]) -> Result<String, Error> {
        let output = self.instance.containers.run(command)?;
        if output.success {
            return Ok(output.stdout);
        }
        Err(Error::new(format!("{} failed: {}", command[..2].join(" "), output.stderr.trim_end())))
    }

    /// The containers of the component `component`: those that have the
    /// labels of the instance and of the component.
    fn containers_of(&self, component: &str) -> Result<Vec<Found>, Error> {
        Ok(Found::list(&self.container_run(&self.container_commands().find(component))?))
    }

    /// What a run with `settings` wants the container of `definition` to be.
    /// Its version is the version that the run asks for, which can be the
    /// word `oldest` or `latest`. Fails when the run asks for such a word and
    /// the definition names no end-of-life data.
    fn container_wanted(&self, definition: &Definition, settings: &Data) -> Result<Wanted, Error> {
        let mut ports = std::collections::BTreeMap::new();
        for (label, inside) in &definition.ports {
            let Some(port) = self.port(&definition.name, label)? else {
                return Err(Error::new(format!(
                    "component {name}: the port \"{label}\" has no number: the \"ports\" field \
                     of the component {name} must list the label \"{label}\"",
                    name = definition.name
                )));
            };
            ports.insert(label.clone(), (port, *inside));
        }
        let requested = definition.requested(settings);
        if Word::parse(&requested).is_some() && definition.end_of_life.is_none() {
            return Err(Error::new(format!(
                "component {name}: the version {requested} stands for a version that berth \
                 looks up in end-of-life data, and the container definition of {name} names no \
                 such data (its field \"end_of_life\" would name a product of endoflife.date). \
                 Ask for a version of the image {image} in place of {requested}",
                name = definition.name,
                image = definition.image
            )));
        }
        Ok(Wanted { image: definition.image.clone(), version: requested.clone(), requested, ports })
    }

    /// `wanted` with a version of the image in place of the word `oldest` or
    /// `latest`: the oldest or the newest version that the end-of-life data
    /// of `definition` lists as supported and that has an image. Prints which
    /// version that is. Fetches the data, and asks the registry about an
    /// image that the machine lacks. `wanted` itself when it asks for a
    /// version of the image.
    fn container_resolved(&self, definition: &Definition, wanted: Wanted) -> Result<Wanted, Error> {
        let (Some(word), Some(product)) = (Word::parse(&wanted.requested), &definition.end_of_life)
        else {
            return Ok(wanted);
        };
        let name = &definition.name;
        let requested = &wanted.requested;
        let fail = |reason: String| {
            Error::new(format!(
                "component {name}: cannot find the version that {requested} stands for, which \
                 berth looks up when it creates the container: {reason}. Ask for a version of \
                 the image {} in place of {requested}",
                wanted.image
            ))
        };
        let url = versions::url(product);
        let page = self.instance.containers.run(&fetch(&url))?;
        if !page.success {
            return Err(fail(format!(
                "cannot fetch the end-of-life data of {product} from {url} ({})",
                page.stderr.trim()
            )));
        }
        let mut candidates = versions::supported(&page.stdout, &self.instance.clock.today())
            .map_err(|wrong| fail(format!("cannot read the end-of-life data at {url}: {wrong}")))?;
        if word == Word::Latest {
            candidates.reverse();
        }
        if candidates.is_empty() {
            return Err(fail(format!("the end-of-life data at {url} lists no supported version")));
        }
        let commands = self.container_commands();
        let mut without_image = Vec::new();
        for version in &candidates {
            let image = format!("{}:{version}", wanted.image);
            let mut exists = self.instance.containers.run(&commands.has_image(&image))?.success;
            if !exists {
                let asked = self.instance.containers.run(&commands.registry_has_image(&image))?;
                if !asked.success && !no_such_image(&asked.stderr) {
                    return Err(fail(format!(
                        "cannot ask the registry whether the image {image} exists ({})",
                        asked.stderr.trim()
                    )));
                }
                exists = asked.success;
            }
            if !exists {
                without_image.push(version.as_str());
                continue;
            }
            if let HookOutput::Progress(progress) = self.output {
                let passed_over = match without_image.as_slice() {
                    [] => String::new(),
                    [one] => format!(
                        " (the {} supported version {one} has no image)",
                        word.passed_over()
                    ),
                    many => format!(
                        " (the {} supported versions {} have no image)",
                        word.passed_over(),
                        many.join(", ")
                    ),
                };
                progress(&format!("{name}: {requested} is the version {version}{passed_over}\n"))?;
            }
            return Ok(Wanted { version: version.clone(), ..wanted.clone() });
        }
        Err(fail(format!(
            "no supported version of {product} has an image (the supported versions are {})",
            candidates.join(", ")
        )))
    }

    /// The labels of the container `id`, as one record.
    fn container_labels(&self, id: &str) -> Result<Data, Error> {
        let labels = self.container_run(&self.container_commands().labels(id))?;
        Ok(serde_json::from_str(labels.trim()).unwrap_or(Data::Null))
    }

    /// Fails when the container `found` differs from `wanted` in its image,
    /// its version, or a port.
    fn container_unchanged(&self, name: &str, wanted: &Wanted, found: &Found) -> Result<(), Error> {
        let labels = self.container_labels(&found.id)?;
        match wanted.difference(&labels) {
            None => Ok(()),
            Some(difference) => Err(Error::new(format!(
                "component {name}: its container was created with {difference}. berth does not \
                 change a container that exists, because the container holds its data. To keep \
                 the container, ask for what it was created with. To replace it, run berth down, \
                 which removes the instance and the data of every container, and then berth up"
            ))),
        }
    }

    /// For a configure hook: fails when the component of `definition` has a
    /// container that a run with `settings` would have to change. The
    /// container keeps the image, the version, and the ports that it was
    /// created with.
    pub(crate) fn container_check(&self, definition: &Data, settings: &Data) -> Result<(), Error> {
        let definition = Definition::check(definition)?;
        let wanted = self.container_wanted(&definition, settings)?;
        match self.containers_of(&definition.name)?.first() {
            Some(found) => self.container_unchanged(&definition.name, &wanted, found),
            None => Ok(()),
        }
    }

    /// For a start hook, with the hook's context: starts the container of
    /// `definition`, which it creates first when the component has none.
    /// As it creates the container, it finds the version that `oldest` or
    /// `latest` stands for, and prints a line that says which version that
    /// is. Before it downloads an image, it prints a line that says so. Returns
    /// the component's state: a record with `container`, the container's id,
    /// and `image`, the image with its version.
    pub(crate) fn container_start(&self, definition: &Data, context: &Data) -> Result<Data, Error> {
        let definition = Definition::check(definition)?;
        let name = &definition.name;
        let wanted = self.container_wanted(&definition, &context["settings"])?;
        let commands = self.container_commands();
        let found = self.containers_of(name)?.into_iter().next();
        let (id, image) = match found {
            Some(found) => {
                self.container_unchanged(name, &wanted, &found)?;
                (found.id, found.image)
            }
            None => {
                let wanted = self.container_resolved(&definition, wanted)?;
                let image = wanted.image_name();
                if !self.instance.containers.run(&commands.has_image(&image))?.success {
                    if let HookOutput::Progress(progress) = self.output {
                        progress(&format!("{name}: downloading the image {image}\n"))?;
                    }
                    self.container_run(&commands.pull(&image))?;
                }
                let created = self.container_run(&commands.create(&wanted, &definition))?;
                (created.trim().to_string(), image)
            }
        };
        self.container_run(&commands.start(&id))?;
        Ok(json!({ "container": id, "image": image }))
    }

    /// For a stop hook, with the hook's context: stops the container of
    /// `definition` and keeps it. When `berth down` is removing the instance,
    /// removes the container with its data. Succeeds when the component has
    /// no container. Only the definition's `name` is read.
    pub(crate) fn container_stop(&self, definition: &Data, context: &Data) -> Result<(), Error> {
        let commands = self.container_commands();
        let down = context["down"] == true;
        for found in self.containers_of(&name_of(definition)?)? {
            if down {
                self.container_run(&commands.remove(&found.id))?;
            } else if found.running {
                self.container_run(&commands.stop(&found.id))?;
            }
        }
        Ok(())
    }

    /// For a status hook: a record whose `state` is `running` or `stopped`,
    /// with `image`, the image and its version, when the component of
    /// `definition` has a container. Only the definition's `name` is read.
    pub(crate) fn container_status(&self, definition: &Data) -> Result<Data, Error> {
        Ok(match self.containers_of(&name_of(definition)?)?.first() {
            Some(found) => found.status(),
            None => json!({ "state": RunState::Stopped.name() }),
        })
    }

    /// For a ready hook: whether the container of `definition` passes its
    /// checks. The checks are those of the definition's `ready` field, or,
    /// for a definition without the field, those that the container was
    /// created with. A container without checks is ready while it runs.
    /// Fails when the container is not running. Only the definition's `name`
    /// and `ready` are read.
    pub(crate) fn container_ready(&self, definition: &Data) -> Result<bool, Error> {
        let name = &name_of(definition)?;
        let stated = Ready::of(definition)?;
        let running = self.containers_of(name)?.into_iter().find(|found| found.running);
        let Some(found) = running else {
            return Err(Error::new(format!(
                "component {name}: its container is not running (berth logs {name} prints what \
                 the container wrote)"
            )));
        };
        let ready = match stated {
            Some(ready) => ready,
            None => Ready::recorded(&self.container_labels(&found.id)?),
        };
        if let Some(command) = &ready.exec {
            let command = self.container_commands().exec(&found.id, command);
            if !self.instance.containers.run(&command)?.success {
                return Ok(false);
            }
        }
        if let Some(label) = &ready.tcp {
            let Some(port) = self.port(name, label)? else { return Ok(false) };
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            return Ok(TcpStream::connect_timeout(&address, CONNECT).is_ok());
        }
        Ok(true)
    }

    /// For a logs hook, with the hook's context: prints the end of the
    /// output of the container of `definition`, and, when the context asks
    /// for it, goes on printing what the output gains until the container
    /// stops. Only the definition's `name` is read.
    pub(crate) fn container_logs(&self, definition: &Data, context: &Data) -> Result<(), Error> {
        let name = name_of(definition)?;
        let Some(found) = self.containers_of(&name)?.into_iter().next() else {
            return Err(Error::new(format!(
                "logs {name}: the component {name} has no container, because it has not been \
                 started"
            )));
        };
        let tail = context["logs"]["tail"].as_u64().unwrap_or(0);
        let follow = context["logs"]["follow"] == true;
        let command = self.container_commands().logs(&found.id, tail, follow);
        let succeeded = self.instance.containers.stream(&command, &mut |line| self.print(line))?;
        if !succeeded {
            return Err(Error::new(format!("{} failed", command[..2].join(" "))));
        }
        Ok(())
    }
}
