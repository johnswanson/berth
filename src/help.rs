//! The part of `--help` that describes the setup as loaded.

use crate::component::Component;

/// The lines `rows`, each a term and what is said of it, with what is said
/// in one column.
fn table(rows: &[(String, String)]) -> String {
    let width = rows.iter().map(|(term, _)| term.len()).max().unwrap_or(0);
    let line = |(term, said): &(String, String)| {
        format!("  {term:width$}  {said}").trim_end().to_string() + "\n"
    };
    rows.iter().map(line).collect()
}

/// The options that `components` add, and then the components, as the
/// sections of `--help` that follow the usage.
pub(crate) fn of_components(components: &[Component]) -> String {
    let mut options = Vec::new();
    for component in components {
        for spec in &component.options {
            let mut said = spec.help.clone().unwrap_or_default();
            if let Some(default) = &spec.default {
                said += &format!(" (default: {default})");
            }
            said += &format!(" [{}]", component.name);
            options.push((format!("--{} {}", spec.name, spec.value), said.trim_start().to_string()));
        }
    }
    let mut help = String::new();
    if !options.is_empty() {
        help += "\nOptions that components add to up, which the instance saves, each with its\n\
                 component in brackets:\n";
        help += &table(&options);
    }

    help += "\nComponents:\n";
    if components.is_empty() {
        help += "  none are loaded\n";
    }
    let rows: Vec<(String, String)> = components
        .iter()
        .map(|component| {
            let name = &component.name;
            let said = if component.on.is_some() {
                "on or off as its own rule decides".to_string()
            } else if component.on_by_default {
                String::new()
            } else {
                format!("off unless --with {name} turns it on")
            };
            (name.clone(), said)
        })
        .collect();
    help + &table(&rows)
}
