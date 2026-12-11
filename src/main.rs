use std::collections::BTreeMap;
use std::process::ExitCode;


fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // A variable whose name or value is not Unicode is not passed on.
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let root = std::env::current_dir()
        .ok()
        .and_then(|dir| berth::find_worktree_root(&dir));

    let containment = berth::containment::detect(&env).containment();

    let result = berth::run(berth::Invocation {
        args: &args,
        root: root.as_deref(),
        // Every other component comes from the user directory, which `run`
        // loads.
        components: &[berth::mise::component()],
        env: &env,
        containment: containment.as_ref(),
        out: &mut std::io::stdout().lock(),
        machine: berth::Machine::default(),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("berth: {error}");
            ExitCode::FAILURE
        }
    }
}
