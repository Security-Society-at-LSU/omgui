use omgui_account_api::CommandSpec;
use omgui_exec::exec;
use omgui_util_api::error::{Context, Result};
use tokio::process::Child;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub fn command(spec: &CommandSpec) -> tokio::process::Command {
    exec::command(&spec.program, &spec.args, &spec.env, spec.current_dir.as_deref())
}

pub async fn output(spec: &CommandSpec) -> Result<ProcessOutput> {
    let context = || format!("running {}", spec.program.display());
    let mut command = exec::track_job(command(spec), format!("{} account command", spec.program.display())).with_context(context)?;
    let out = exec::output(&mut command).await.with_context(context)?;
    Ok(ProcessOutput { code: out.status.code(), stdout: String::from_utf8_lossy_owned(out.stdout), stderr: String::from_utf8_lossy_owned(out.stderr) })
}

pub fn spawn(spec: &CommandSpec) -> Result<Child> {
    exec::track_job(command(spec), format!("{} sign-in", spec.program.display()))
        .and_then(|mut command| omgui_rpc::proc::spawn(&mut command))
        .with_context(|| format!("starting {}", spec.program.display()))
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
