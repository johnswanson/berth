//! Ports: the numbers that an instance gives to the ports that its components
//! declare, the mappers that choose the numbers, the lookup that hooks read
//! them through, and the check that the ports are free.
//!
//! A port is identified by a component's name and a label.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::Path;

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::Error;
use crate::component::Data;

/// The first and the last port that the default mapper chooses from.
const FIRST: u16 = 10000;
const LAST: u16 = 32767;

/// The source of a port that the default mapper chose.
pub(crate) const ASSIGNED: &str = "assigned";

/// The setting that holds the ports marked unused for the run: a record from
/// a component's name to a list of the component's labels.
pub(crate) const UNUSED: &str = "unused_ports";

/// One port that the instance has given out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Given {
    pub port: u16,
    /// What chose the number: [`Mapper::source`] of the mapper.
    pub source: String,
    /// Whether the last `up` used the port: its component was on and
    /// declared the label, and no configure hook marked the port unused.
    pub in_use: bool,
}

/// Every port that an instance has given out, by component and label. The
/// instance keeps a port once it is given, also while the component is off
/// and while the port is marked unused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ports {
    by_component: BTreeMap<String, BTreeMap<String, Given>>,
}

impl Ports {
    pub fn get(&self, component: &str, label: &str) -> Option<&Given> {
        self.by_component.get(component)?.get(label)
    }

    fn put(&mut self, component: &str, label: &str, given: Given) {
        self.by_component
            .entry(component.to_string())
            .or_default()
            .insert(label.to_string(), given);
    }

    /// Every number that the instance has given out.
    fn numbers(&self) -> BTreeSet<u16> {
        self.by_component.values().flat_map(BTreeMap::values).map(|given| given.port).collect()
    }

    /// The ports of `component` that are in use, by label.
    fn in_use(&self, component: &str) -> BTreeMap<String, u16> {
        let labels = self.by_component.get(component).into_iter().flatten();
        labels
            .filter(|(_, given)| given.in_use)
            .map(|(label, given)| (label.clone(), given.port))
            .collect()
    }

    /// The ports as the instance saves them, for [`Ports::load`] to read.
    pub fn to_data(&self) -> Data {
        let mut components = serde_json::Map::new();
        for (component, labels) in &self.by_component {
            let mut record = serde_json::Map::new();
            for (label, given) in labels {
                record.insert(
                    label.clone(),
                    json!({ "port": given.port, "source": given.source, "in_use": given.in_use }),
                );
            }
            components.insert(component.clone(), Data::Object(record));
        }
        Data::Object(components)
    }

    fn from_data(data: &Data) -> Option<Ports> {
        let mut ports = Ports::default();
        for (component, labels) in data.as_object()? {
            for (label, given) in labels.as_object()? {
                let given = Given {
                    port: u16::try_from(given.get("port")?.as_u64()?).ok()?,
                    source: given.get("source")?.as_str()?.to_string(),
                    in_use: given.get("in_use")?.as_bool()?,
                };
                ports.put(component, label, given);
            }
        }
        Some(ports)
    }

    /// Reads the ports that the instance saved in `file`. Without the file,
    /// the instance has given out no port.
    pub fn load(file: &Path) -> Result<Ports, Error> {
        let Some(text) = crate::files::read_if_present(file)? else { return Ok(Ports::default()) };
        serde_json::from_str(&text).ok().as_ref().and_then(Ports::from_data).ok_or_else(|| {
            Error::new(format!(
                "{} does not hold saved ports: correct the file or delete it",
                file.display()
            ))
        })
    }
}

/// What a mapper is asked: which number the port `label` of the component
/// `component` gets.
pub(crate) struct Question<'a> {
    /// The settings as they are before the configure hooks.
    pub settings: &'a Data,
    pub component: &'a str,
    pub label: &'a str,
    /// Every number that the instance has given to another port.
    pub given: &'a BTreeSet<u16>,
}

/// A port mapper: it decides the number of a port, or has no opinion.
pub(crate) trait Mapper {
    /// What the saved ports record as the source of a port that this mapper
    /// chose.
    fn source(&self) -> String;

    /// What an error message calls this mapper.
    fn name(&self) -> String;

    /// The number for the port, or `None` for "no opinion".
    fn port(&self, question: &Question) -> Result<Option<u16>, Error>;
}

/// The mapper that ships with berth. It chooses a port from 10000 to 32767
/// that is free and that the instance has not given to another port, and it
/// has no opinion when there is none. The search starts at a port that
/// depends on the instance's identity, the component, and the label, so that
/// two instances seldom choose one port before either listens on it.
pub(crate) struct DefaultMapper<'a> {
    pub is_free: &'a dyn Fn(u16) -> bool,
}

impl Mapper for DefaultMapper<'_> {
    fn source(&self) -> String {
        ASSIGNED.to_string()
    }

    fn name(&self) -> String {
        "the default port mapper".to_string()
    }

    fn port(&self, question: &Question) -> Result<Option<u16>, Error> {
        let identity = question.settings.get("identity").and_then(Data::as_str).unwrap_or_default();
        let mut hasher = Sha256::new();
        for part in [identity, question.component, question.label] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        let digest = hasher.finalize();
        let span = u32::from(LAST - FIRST) + 1;
        let offset = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % span;
        let port = (0..span)
            .map(|step| FIRST + ((offset + step) % span) as u16)
            .find(|port| !question.given.contains(port) && (self.is_free)(*port));
        match port {
            Some(port) => Ok(Some(port)),
            None => Err(Error::new(format!(
                "component {}: no port from {FIRST} to {LAST} is free for the port \"{}\"",
                question.component, question.label
            ))),
        }
    }
}

/// The ports that one component declares.
pub(crate) struct Declared<'a> {
    pub component: &'a str,
    pub labels: &'a [String],
}

/// Gives a number to every port in `declared`, which holds the components
/// that are on. The number is the first of: the answer of `user`, when there
/// is such a mapper and it has an opinion; the port in `saved`; the answer of
/// `default`. Returns `saved` with those ports added, and with exactly the
/// ports in `declared` in use.
///
/// Fails when `user` gives one number to two ports, and when `user` gives a
/// port a number that another port keeps from `saved`.
pub(crate) fn assign(
    declared: &[Declared],
    saved: &Ports,
    user: Option<&dyn Mapper>,
    default: &dyn Mapper,
    settings: &Data,
) -> Result<Ports, Error> {
    let mut ports = saved.clone();
    for given in ports.by_component.values_mut().flat_map(BTreeMap::values_mut) {
        given.in_use = false;
    }
    let every = || {
        declared.iter().flat_map(|declared| {
            declared.labels.iter().map(|label| (declared.component, label.as_str()))
        })
    };

    // Every answer of the user's mapper comes first, so that a port that
    // gets a new number does not hold its old number against another port.
    let mut answers: BTreeMap<(&str, &str), u16> = BTreeMap::new();
    if let Some(user) = user {
        for (component, label) in every() {
            let mut given = saved.numbers();
            if let Some(own) = saved.get(component, label) {
                given.remove(&own.port);
            }
            let question = Question { settings, component, label, given: &given };
            let Some(port) = user.port(&question)? else { continue };
            if let Some(((earlier, first), _)) = answers.iter().find(|(_, other)| **other == port) {
                return Err(Error::new(format!(
                    "{} gave the port {port} to two ports: {} and {}",
                    user.name(),
                    titled(earlier, first),
                    titled(component, label)
                )));
            }
            answers.insert((component, label), port);
        }
        for ((component, label), port) in &answers {
            let kept = saved.by_component.iter().flat_map(|(other, labels)| {
                labels.iter().map(move |(label, given)| (other.as_str(), label.as_str(), given.port))
            });
            let holder = kept
                .filter(|(other, its, _)| !answers.contains_key(&(*other, *its)))
                .find(|(_, _, number)| number == port);
            if let Some((other, its, _)) = holder {
                return Err(Error::new(format!(
                    "{} gave the port {port} to the {}, and the instance already gave that port \
                     to the {}: change the mapper, or run berth down to give up the instance's \
                     ports",
                    user.name(),
                    titled(component, label),
                    titled(other, its)
                )));
            }
        }
        for ((component, label), port) in &answers {
            ports.put(component, label, Given { port: *port, source: user.source(), in_use: true });
        }
    }

    for (component, label) in every() {
        if answers.contains_key(&(component, label)) {
            continue;
        }
        let (port, source) = match saved.get(component, label) {
            Some(saved) => (saved.port, saved.source.clone()),
            None => {
                let question = Question { settings, component, label, given: &ports.numbers() };
                match default.port(&question)? {
                    Some(port) => (port, default.source()),
                    None => {
                        return Err(Error::new(format!(
                            "component {component}: no port mapper chose a number for the port \"{label}\""
                        )));
                    }
                }
            }
        };
        ports.put(component, label, Given { port, source, in_use: true });
    }
    Ok(ports)
}

/// Names the port `label` of the component `component`, for a message.
fn titled(component: &str, label: &str) -> String {
    format!("port \"{label}\" of the component {component}")
}

/// What a lookup of a hook reads: the instance's ports, and, during a command
/// that knows the declarations of its run, those declarations. It also says
/// which components are on.
pub(crate) struct View {
    ports: Ports,
    of: Of,
}

/// What a view is a view of, beside the ports.
enum Of {
    /// What the instance saved: the names of the components that were on in
    /// the last `up` or `restart`.
    Saved { on: Vec<String> },
    /// A run, with its declarations.
    Run(Run),
}

impl Default for View {
    /// A view of an instance that has saved nothing.
    fn default() -> View {
        View::saved(Ports::default(), Vec::new())
    }
}

struct Run {
    /// The name of every component, on or off.
    components: Vec<String>,
    /// The labels that each component that is on declares.
    on: BTreeMap<String, Vec<String>>,
}

impl View {
    /// A view for a command that does not know the declarations of a run.
    /// Its lookups never fail. `on` holds the names of the components that
    /// were on in the last `up` or `restart`.
    pub fn saved(ports: Ports, on: Vec<String>) -> View {
        View { ports, of: Of::Saved { on } }
    }

    /// A view for a run in which the components named in `components` exist,
    /// those in `declared` are on, and `ports` are the ports that [`assign`]
    /// returned for `declared`. Its lookups fail for a name or a label that
    /// the run does not have.
    pub fn of_run(ports: Ports, components: &[&str], declared: &[Declared]) -> View {
        let run = Run {
            components: components.iter().map(|name| name.to_string()).collect(),
            on: declared
                .iter()
                .map(|declared| (declared.component.to_string(), declared.labels.to_vec()))
                .collect(),
        };
        View { ports, of: Of::Run(run) }
    }

    pub fn ports(&self) -> &Ports {
        &self.ports
    }

    /// The number of the port `label` of the component `component`, or
    /// `None` when the instance has given that port no number.
    pub fn port(&self, component: &str, label: &str) -> Result<Option<u16>, Error> {
        if let Of::Run(run) = &self.of {
            run.check_name("port lookup", component)?;
            if let Some(labels) = run.on.get(component)
                && !labels.iter().any(|declared| declared == label)
            {
                return Err(Error::new(format!(
                    "port lookup: the component {component} declares no port \"{label}\" ({})",
                    its_ports(labels)
                )));
            }
        }
        Ok(self.ports.get(component, label).map(|given| given.port))
    }

    /// The ports that the component `component` uses in this run, by label:
    /// none for a component that is off.
    pub fn in_use(&self, component: &str) -> Result<BTreeMap<String, u16>, Error> {
        if let Of::Run(run) = &self.of {
            run.check_name("ports in use", component)?;
        }
        Ok(self.ports.in_use(component))
    }

    /// Whether the component `component` is on in this run, which fails
    /// when no component has the name. Without a run: whether the component
    /// was on in the last `up` or `restart`.
    pub fn is_selected(&self, component: &str) -> Result<bool, Error> {
        match &self.of {
            Of::Saved { on } => Ok(on.iter().any(|name| name == component)),
            Of::Run(run) => {
                run.check_name("is on", component)?;
                Ok(run.on.contains_key(component))
            }
        }
    }

    /// The names of the components that are on in this run, or, without a
    /// run, of those that were on in the last `up` or `restart`.
    pub fn selected(&self) -> Vec<&str> {
        match &self.of {
            Of::Saved { on } => on.iter().map(String::as_str).collect(),
            Of::Run(run) => run.on.keys().map(String::as_str).collect(),
        }
    }

    /// Takes in the marks that the configure hook of the component `by`
    /// added: `before` and `after` are the settings that the hook received
    /// and returned. Fails when the hook marked a port that is not a declared
    /// port of `by`.
    pub fn take_marks(&mut self, by: &str, before: &Data, after: &Data) -> Result<(), Error> {
        let Of::Run(run) = &self.of else { return Ok(()) };
        let earlier = marks(before).unwrap_or_default();
        let marks = marks(after).ok_or_else(|| {
            Error::new(format!(
                "component {by}: the setting \"{UNUSED}\" must be a record from a component's \
                 name to a list of labels, and the configure hook returned {}",
                after[UNUSED]
            ))
        })?;
        for (component, label) in marks.difference(&earlier) {
            if component != by {
                return Err(Error::new(format!(
                    "component {by}: the configure hook marked the port \"{label}\" of the \
                     component {component} as unused, and a component can mark only its own ports"
                )));
            }
            let labels = run.on.get(by).map(Vec::as_slice).unwrap_or_default();
            if !labels.contains(label) {
                return Err(Error::new(format!(
                    "component {by}: the configure hook marked the port \"{label}\" as unused, \
                     and the component declares no such port ({})",
                    its_ports(labels)
                )));
            }
            if let Some(given) =
                self.ports.by_component.get_mut(by).and_then(|labels| labels.get_mut(label))
            {
                given.in_use = false;
            }
        }
        Ok(())
    }

    /// Whether the component `component` uses a port in this run whose number
    /// is not the number that `saved` holds for the port.
    pub fn moved(&self, saved: &Ports, component: &str) -> bool {
        self.moved_ports(saved, component).next().is_some()
    }

    /// The ports in use of `component` whose number is not the number in
    /// `saved`, each with its label.
    fn moved_ports<'a>(
        &'a self,
        saved: &'a Ports,
        component: &'a str,
    ) -> impl Iterator<Item = (&'a String, &'a Given)> {
        let labels = self.ports.by_component.get(component).into_iter().flatten();
        labels.filter(move |(label, given)| {
            given.in_use && saved.get(component, label).map(|saved| saved.port) != Some(given.port)
        })
    }

    /// Fails when something listens on a port that a component in `starting`
    /// uses, or on a port that a component in `restarting` uses and whose
    /// number is not the number in `saved`. The one message lists every such
    /// port.
    pub fn check_free(
        &self,
        starting: &[&str],
        restarting: &[&str],
        saved: &Ports,
        is_free: &dyn Fn(u16) -> bool,
    ) -> Result<(), Error> {
        let mut taken = Vec::new();
        let mut check = |component: &str, label: &String, given: &Given| {
            if given.in_use && !is_free(given.port) {
                taken.push(format!("  port {} ({component} {label})\n", given.port));
            }
        };
        for component in starting {
            let labels = self.ports.by_component.get(*component).into_iter().flatten();
            labels.for_each(|(label, given)| check(component, label, given));
        }
        for component in restarting {
            self.moved_ports(saved, component).for_each(|(label, given)| check(component, label, given));
        }
        if taken.is_empty() {
            return Ok(());
        }
        Err(Error::new(format!(
            "cannot start: something already listens on a port that the instance needs:\n{}The \
             instance keeps its port numbers: stop what listens there, then run up again",
            taken.concat()
        )))
    }
}

impl Run {
    /// Fails when no component has the name `component`. `what` says what
    /// was asked, for the message.
    fn check_name(&self, what: &str, component: &str) -> Result<(), Error> {
        if self.components.iter().any(|name| name == component) {
            return Ok(());
        }
        Err(Error::new(format!(
            "{what}: no component has the name \"{component}\" (the components are: {})",
            self.components.join(", ")
        )))
    }
}

/// Says which ports a component declares, for a message.
fn its_ports(labels: &[String]) -> String {
    if labels.is_empty() {
        "it declares no ports".to_string()
    } else {
        format!("its ports are: {}", labels.join(", "))
    }
}

/// The ports that `settings` mark unused, each a component and a label, or
/// `None` when the setting does not have the shape of marks.
fn marks(settings: &Data) -> Option<BTreeSet<(String, String)>> {
    let mut marks = BTreeSet::new();
    let Some(unused) = settings.get(UNUSED) else { return Some(marks) };
    for (component, labels) in unused.as_object()? {
        for label in labels.as_array()? {
            marks.insert((component.clone(), label.as_str()?.to_string()));
        }
    }
    Some(marks)
}

/// `settings` with the port `label` of the component `component` marked
/// unused for the run.
pub(crate) fn mark_unused(settings: &Data, component: &str, label: &str) -> Data {
    let mut settings = settings.clone();
    let Some(record) = settings.as_object_mut() else { return settings };
    let unused = record.entry(UNUSED).or_insert_with(|| json!({}));
    let Some(unused) = unused.as_object_mut() else { return settings };
    let labels = unused.entry(component).or_insert_with(|| json!([]));
    if let Some(labels) = labels.as_array_mut()
        && !labels.iter().any(|marked| marked == label)
    {
        labels.push(json!(label));
    }
    settings
}

/// True when no socket listens on `port` on any address of this machine.
pub(crate) fn nothing_listens(port: u16) -> bool {
    let taken = |result: std::io::Result<TcpListener>| {
        matches!(result, Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
    };
    !taken(TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)))
        && !taken(TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEB: &[&str] = &["web"];

    fn labels(labels: &[&str]) -> Vec<String> {
        labels.iter().map(|label| label.to_string()).collect()
    }

    /// The ports after one assignment for `components`, each a name and its
    /// labels, with only the default mapper.
    fn assigned(
        components: &[(&str, &[&str])],
        saved: &Ports,
        is_free: &dyn Fn(u16) -> bool,
    ) -> Result<Ports, Error> {
        assigned_with(components, saved, None, is_free)
    }

    fn assigned_with(
        components: &[(&str, &[&str])],
        saved: &Ports,
        user: Option<&dyn Mapper>,
        is_free: &dyn Fn(u16) -> bool,
    ) -> Result<Ports, Error> {
        let owned: Vec<(&str, Vec<String>)> =
            components.iter().map(|(name, list)| (*name, labels(list))).collect();
        let declared: Vec<Declared> = owned
            .iter()
            .map(|(component, labels)| Declared { component, labels })
            .collect();
        let settings = json!({ "identity": "tree-0a1b2c3d" });
        assign(&declared, saved, user, &DefaultMapper { is_free }, &settings)
    }

    fn number(ports: &Ports, component: &str, label: &str) -> u16 {
        ports.get(component, label).unwrap().port
    }

    /// A mapper with an answer for some ports, as a user's mapper has.
    struct Fixed(&'static [(&'static str, &'static str, u16)]);

    impl Mapper for Fixed {
        fn source(&self) -> String {
            "mapper".to_string()
        }
        fn name(&self) -> String {
            "the port mapper".to_string()
        }
        fn port(&self, question: &Question) -> Result<Option<u16>, Error> {
            let found = self.0.iter().find(|(component, label, _)| {
                *component == question.component && *label == question.label
            });
            Ok(found.map(|(_, _, port)| *port))
        }
    }

    #[test]
    fn the_default_mapper_chooses_the_free_port_of_its_range() {
        let ports = assigned(&[("backend", WEB)], &Ports::default(), &|port| port == 23456).unwrap();

        assert_eq!(number(&ports, "backend", "web"), 23456);
        assert_eq!(ports.get("backend", "web").unwrap().source, "assigned");
    }

    #[test]
    fn the_default_mapper_reaches_both_ends_of_its_range() {
        for end in [10000, 32767] {
            let ports = assigned(&[("backend", WEB)], &Ports::default(), &|port| port == end).unwrap();
            assert_eq!(number(&ports, "backend", "web"), end);
        }
    }

    #[test]
    fn the_default_mapper_chooses_no_port_outside_10000_to_32767() {
        let outside = |port: u16| !(10000..=32767).contains(&port);

        let error = assigned(&[("backend", WEB)], &Ports::default(), &outside).unwrap_err();

        assert_eq!(
            error.to_string(),
            "component backend: no port from 10000 to 32767 is free for the port \"web\""
        );
    }

    #[test]
    fn the_default_mapper_gives_no_number_to_two_ports() {
        let two = |port: u16| port == 20000 || port == 20001;
        let components: &[(&str, &[&str])] = &[("backend", &["web", "repl"]), ("frontend", &["dev"])];

        let error = assigned(components, &Ports::default(), &two).unwrap_err();
        assert_eq!(
            error.to_string(),
            "component frontend: no port from 10000 to 32767 is free for the port \"dev\""
        );

        let ports = assigned(&components[..1], &Ports::default(), &two).unwrap();
        let mut numbers = [number(&ports, "backend", "web"), number(&ports, "backend", "repl")];
        numbers.sort();
        assert_eq!(numbers, [20000, 20001]);
    }

    #[test]
    fn the_default_mapper_avoids_a_port_saved_for_a_component_that_is_off() {
        let one = |port: u16| port == 20000;
        let first = assigned(&[("db", &["sql"])], &Ports::default(), &one).unwrap();

        // The port of db is free, because db is off and does not listen.
        let error = assigned(&[("backend", WEB)], &first, &one).unwrap_err();

        assert_eq!(
            error.to_string(),
            "component backend: no port from 10000 to 32767 is free for the port \"web\""
        );
    }

    #[test]
    fn a_saved_port_wins_over_the_default_mapper_even_when_it_is_taken() {
        let first = assigned(&[("backend", WEB)], &Ports::default(), &|port| port == 20000).unwrap();

        let second = assigned(&[("backend", WEB)], &first, &|port| port == 30000).unwrap();

        assert_eq!(number(&second, "backend", "web"), 20000);
    }

    #[test]
    fn a_mapper_with_an_opinion_wins_over_the_saved_port_and_one_without_does_not() {
        let components: &[(&str, &[&str])] = &[("backend", &["web", "repl"])];
        let first = assigned(components, &Ports::default(), &|_| true).unwrap();
        let fixed = Fixed(&[("backend", "web", 3000)]);

        let second = assigned_with(components, &first, Some(&fixed), &|_| true).unwrap();

        assert_eq!(number(&second, "backend", "web"), 3000);
        assert_eq!(second.get("backend", "web").unwrap().source, "mapper");
        assert_eq!(second.get("backend", "repl"), first.get("backend", "repl"));
    }

    #[test]
    fn a_mapper_that_gives_one_number_to_two_ports_is_an_error() {
        let components: &[(&str, &[&str])] = &[("backend", WEB), ("frontend", &["dev"])];
        let fixed = Fixed(&[("backend", "web", 3000), ("frontend", "dev", 3000)]);

        let error = assigned_with(components, &Ports::default(), Some(&fixed), &|_| true).unwrap_err();

        assert_eq!(
            error.to_string(),
            "the port mapper gave the port 3000 to two ports: port \"web\" of the component \
             backend and port \"dev\" of the component frontend"
        );
    }

    #[test]
    fn a_mapper_that_gives_a_number_that_another_port_keeps_is_an_error() {
        let components: &[(&str, &[&str])] = &[("backend", WEB), ("db", &["sql"])];
        let first = assigned(components, &Ports::default(), &|_| true).unwrap();
        let sql = number(&first, "db", "sql");
        let fixed = [("backend", "web", sql)];
        let fixed = Fixed(Box::leak(Box::new(fixed)));
        let message = format!(
            "the port mapper gave the port {sql} to the port \"web\" of the component backend, and \
             the instance already gave that port to the port \"sql\" of the component db: change \
             the mapper, or run berth down to give up the instance's ports"
        );

        // The other port keeps its number while its component is on, and
        // while it is off.
        for on in [components, &components[..1]] {
            let error = assigned_with(on, &first, Some(&fixed), &|_| true).unwrap_err();
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn a_mapper_can_give_a_port_the_number_that_another_port_gives_up() {
        let components: &[(&str, &[&str])] = &[("backend", &["web", "repl"])];
        let before = Fixed(&[("backend", "web", 3000), ("backend", "repl", 3001)]);
        let first = assigned_with(components, &Ports::default(), Some(&before), &|_| true).unwrap();
        let after = Fixed(&[("backend", "web", 3001), ("backend", "repl", 3000)]);

        let second = assigned_with(components, &first, Some(&after), &|_| true).unwrap();

        assert_eq!(number(&second, "backend", "web"), 3001);
        assert_eq!(number(&second, "backend", "repl"), 3000);
    }

    #[test]
    fn the_default_mapper_avoids_a_number_that_the_other_mapper_gives_to_a_later_port() {
        let components: &[(&str, &[&str])] = &[("backend", &["web", "repl"])];
        let fixed = Fixed(&[("backend", "repl", 20000)]);
        let two = |port: u16| port == 20000 || port == 20001;

        let ports = assigned_with(components, &Ports::default(), Some(&fixed), &two).unwrap();

        assert_eq!(number(&ports, "backend", "repl"), 20000);
        assert_eq!(number(&ports, "backend", "web"), 20001);
    }

    #[test]
    fn a_port_is_kept_while_its_component_is_off_and_is_then_not_in_use() {
        let first =
            assigned(&[("backend", WEB), ("db", &["sql"])], &Ports::default(), &|_| true).unwrap();

        let second = assigned(&[("backend", WEB)], &first, &|_| true).unwrap();

        assert_eq!(number(&second, "db", "sql"), number(&first, "db", "sql"));
        assert_eq!(second.in_use("db"), BTreeMap::new());
        assert_eq!(second.in_use("backend").keys().collect::<Vec<_>>(), ["web"]);
    }

    #[test]
    fn saved_ports_are_read_back_as_they_were_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ports.json");
        let ports =
            assigned(&[("backend", WEB), ("db", &["sql"])], &Ports::default(), &|_| true).unwrap();
        let ports = assigned(&[("backend", WEB)], &ports, &|_| true).unwrap();

        std::fs::write(&file, ports.to_data().to_string()).unwrap();

        assert_eq!(Ports::load(&file).unwrap(), ports);
        assert_eq!(Ports::load(&dir.path().join("none.json")).unwrap(), Ports::default());
    }

    #[test]
    fn a_file_that_does_not_hold_ports_is_an_error_that_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ports.json");
        std::fs::write(&file, r#"{"backend": {"web": 70000}}"#).unwrap();

        let error = Ports::load(&file).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!("{} does not hold saved ports: correct the file or delete it", file.display())
        );
    }

    /// A view of a run with backend (web, repl) and proxy (no ports) on, db
    /// (sql) off with a saved port, and cache off without one.
    fn view() -> View {
        let saved = assigned(&[("db", &["sql"])], &Ports::default(), &|_| true).unwrap();
        let (backend, none) = (labels(&["web", "repl"]), labels(&[]));
        let declared = [
            Declared { component: "backend", labels: &backend },
            Declared { component: "proxy", labels: &none },
        ];
        let settings = json!({ "identity": "tree-0a1b2c3d" });
        let ports =
            assign(&declared, &saved, None, &DefaultMapper { is_free: &|_| true }, &settings).unwrap();
        View::of_run(ports, &["backend", "proxy", "db", "cache"], &declared)
    }

    #[test]
    fn a_lookup_in_a_run_returns_the_assigned_port() {
        let view = view();

        let web = view.port("backend", "web").unwrap();

        assert_eq!(web, Some(number(view.ports(), "backend", "web")));
    }

    #[test]
    fn a_lookup_of_an_unknown_component_in_a_run_lists_the_components() {
        let error = view().port("backnd", "web").unwrap_err();

        assert_eq!(
            error.to_string(),
            "port lookup: no component has the name \"backnd\" (the components are: backend, \
             proxy, db, cache)"
        );
    }

    #[test]
    fn a_lookup_of_an_undeclared_label_of_an_on_component_lists_the_labels() {
        let error = view().port("backend", "wbe").unwrap_err();
        assert_eq!(
            error.to_string(),
            "port lookup: the component backend declares no port \"wbe\" (its ports are: web, repl)"
        );

        let error = view().port("proxy", "web").unwrap_err();
        assert_eq!(
            error.to_string(),
            "port lookup: the component proxy declares no port \"web\" (it declares no ports)"
        );
    }

    #[test]
    fn a_lookup_for_a_component_that_is_off_returns_the_saved_port_or_nothing() {
        let view = view();

        assert_eq!(view.port("db", "sql").unwrap(), Some(number(view.ports(), "db", "sql")));
        assert_eq!(view.port("db", "other").unwrap(), None);
        assert_eq!(view.port("cache", "tcp").unwrap(), None);
    }

    #[test]
    fn a_lookup_outside_a_run_returns_the_saved_port_or_nothing() {
        let run = view();
        let saved = View::saved(run.ports().clone(), Vec::new());

        assert_eq!(saved.port("backend", "web").unwrap(), run.port("backend", "web").unwrap());
        assert_eq!(saved.port("backend", "wbe").unwrap(), None);
        assert_eq!(saved.port("backnd", "web").unwrap(), None);
    }

    #[test]
    fn the_ports_in_use_are_those_of_a_component_that_is_on() {
        let view = view();

        let backend = view.in_use("backend").unwrap();
        assert_eq!(backend.keys().collect::<Vec<_>>(), ["repl", "web"]);
        assert_eq!(backend["web"], number(view.ports(), "backend", "web"));
        assert_eq!(view.in_use("db").unwrap(), BTreeMap::new());

        let error = view.in_use("backnd").unwrap_err();
        assert_eq!(
            error.to_string(),
            "ports in use: no component has the name \"backnd\" (the components are: backend, \
             proxy, db, cache)"
        );
    }

    #[test]
    fn outside_a_run_the_ports_in_use_are_those_that_the_last_up_used() {
        let saved = View::saved(view().ports().clone(), Vec::new());

        assert_eq!(saved.in_use("backend").unwrap().keys().collect::<Vec<_>>(), ["repl", "web"]);
        assert_eq!(saved.in_use("db").unwrap(), BTreeMap::new());
        assert_eq!(saved.in_use("backnd").unwrap(), BTreeMap::new());
    }

    #[test]
    fn a_port_marked_unused_keeps_its_number_and_is_not_in_use() {
        let mut view = view();
        let before = json!({ "identity": "tree-0a1b2c3d" });
        let web = view.port("backend", "web").unwrap();

        let after = mark_unused(&before, "backend", "web");
        view.take_marks("backend", &before, &after).unwrap();

        assert_eq!(view.port("backend", "web").unwrap(), web);
        assert_eq!(view.in_use("backend").unwrap().keys().collect::<Vec<_>>(), ["repl"]);
        assert_eq!(after["identity"], "tree-0a1b2c3d");
    }

    #[test]
    fn marks_of_two_ports_are_both_kept() {
        let mut view = view();
        let before = json!({});

        let after = mark_unused(&mark_unused(&before, "backend", "web"), "backend", "repl");
        view.take_marks("backend", &before, &after).unwrap();

        assert_eq!(view.in_use("backend").unwrap(), BTreeMap::new());
    }

    #[test]
    fn a_component_cannot_mark_the_port_of_another_component() {
        let mut view = view();
        let before = json!({});

        let after = mark_unused(&before, "backend", "web");
        let error = view.take_marks("proxy", &before, &after).unwrap_err();

        assert_eq!(
            error.to_string(),
            "component proxy: the configure hook marked the port \"web\" of the component backend \
             as unused, and a component can mark only its own ports"
        );
        // A mark that an earlier hook made is not the mark of a later hook.
        view.take_marks("backend", &before, &after).unwrap();
        view.take_marks("proxy", &after, &after).unwrap();
    }

    #[test]
    fn a_mark_of_an_undeclared_label_lists_the_labels() {
        let mut view = view();
        let before = json!({});

        let after = mark_unused(&before, "backend", "wbe");
        let error = view.take_marks("backend", &before, &after).unwrap_err();

        assert_eq!(
            error.to_string(),
            "component backend: the configure hook marked the port \"wbe\" as unused, and the \
             component declares no such port (its ports are: web, repl)"
        );
    }

    #[test]
    fn marks_that_are_not_lists_of_labels_by_component_are_an_error() {
        let mut view = view();

        let error = view
            .take_marks("backend", &json!({}), &json!({ "unused_ports": ["web"] }))
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "component backend: the setting \"unused_ports\" must be a record from a component's \
             name to a list of labels, and the configure hook returned [\"web\"]"
        );
    }

    #[test]
    fn every_taken_port_of_a_starting_component_is_listed_in_one_message() {
        let view = view();
        let (web, repl) = (number(view.ports(), "backend", "web"), number(view.ports(), "backend", "repl"));

        let error = view.check_free(&["backend", "proxy"], &[], &Ports::default(), &|_| false).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "cannot start: something already listens on a port that the instance needs:\n  \
                 port {repl} (backend repl)\n  port {web} (backend web)\nThe instance keeps its \
                 port numbers: stop what listens there, then run up again"
            )
        );
        view.check_free(&["backend", "proxy"], &[], &Ports::default(), &|_| true).unwrap();
    }

    #[test]
    fn the_free_check_skips_what_does_not_start_and_what_is_not_in_use() {
        let mut view = view();
        let before = json!({});
        let web = number(view.ports(), "backend", "web");

        // Not starting: backend, and db, which is off.
        view.check_free(&["proxy"], &[], &Ports::default(), &|_| false).unwrap();

        view.take_marks("backend", &before, &mark_unused(&before, "backend", "repl")).unwrap();
        view.check_free(&["backend"], &[], &Ports::default(), &|port| port != number(view.ports(), "backend", "repl"))
            .unwrap();
        let error = view.check_free(&["backend"], &[], &Ports::default(), &|port| port != web).unwrap_err();
        assert!(error.to_string().contains(&format!("port {web} (backend web)")), "{error}");
    }

    #[test]
    fn a_port_with_a_listener_is_not_free_and_is_free_again_without_it() {
        // The system chooses the port, so the test takes no fixed port.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        assert!(!nothing_listens(port));

        drop(listener);
        assert!(nothing_listens(port));
    }
}
