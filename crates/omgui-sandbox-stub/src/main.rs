mod platform;

use platform::{command, exit_signal, spawn};
use omgui_sandbox::proto::{self, ExecRequest, ExitStatus, Request, Response};
use omgui_util_api::LockExt;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self as sys, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

type WaitResult = io::Result<sys::ExitStatus>;
type Killer = Arc<dyn Fn() + Send + Sync>;
type Running = Arc<Mutex<HashMap<u32, Killer>>>;

struct Spawned<W> {
    wait: W,
    killer: Killer,
    stdin: Option<sys::ChildStdin>,
    stdout: Option<sys::ChildStdout>,
    stderr: Option<sys::ChildStderr>,
}

fn send(response: Response) {
    let frame = proto::frame(&response);
    let mut out = io::stdout().lock();
    let _ = out.write_all(&frame).and_then(|()| out.flush());
}

fn exec_request(root: &Path, running: Running, id: u32, exec: ExecRequest) -> io::Result<()> {
    let ExecRequest { argv, cwd, env, stdin, timeout_ms } = exec;
    let mut cmd = command(&argv)?;
    cmd.current_dir(cwd.map_or_else(|| root.to_owned(), |cwd| root.join(cwd)))
        .envs(env).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let Spawned { wait, killer, stdin: child_stdin, stdout, stderr } = spawn(cmd)?;
    running.locked().insert(id, killer.clone());
    if let (Some(data), Some(mut pipe)) = (stdin, child_stdin) {
        thread::spawn(move || pipe.write_all(&data));
    }
    let stdout = stdout.map(|pipe| pump(pipe, id, false));
    let stderr = stderr.map(|pipe| pump(pipe, id, true));
    thread::spawn(move || {
        let (status, timed_out) = watchdog(wait, killer, timeout_ms);
        stdout.into_iter().chain(stderr).for_each(|pump| drop(pump.join()));
        running.locked().remove(&id);
        send(match status {
            Ok(s) => Response::Exit { id, status: ExitStatus { code: s.code(), signal: exit_signal(&s), timed_out } },
            Err(e) => Response::Error { id, message: format!("wait: {e}") },
        });
    });
    Ok(())
}

fn pump(mut pipe: impl Read + Send + 'static, id: u32, stderr: bool) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = vec![0; 32 * 1024];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => return,
                Ok(n) if stderr => send(Response::Stderr { id, data: buf[..n].to_vec() }),
                Ok(n) => send(Response::Stdout { id, data: buf[..n].to_vec() }),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    })
}

fn watchdog(wait: impl FnOnce() -> WaitResult, killer: Killer, timeout_ms: Option<u64>) -> (WaitResult, bool) {
    let Some(ms) = timeout_ms else { return (wait(), false) };
    let (finished, timer) = mpsc::channel::<()>();
    let watchdog = thread::spawn(move || {
        let expired = timer.recv_timeout(Duration::from_millis(ms)) == Err(mpsc::RecvTimeoutError::Timeout);
        if expired { killer(); }
        expired
    });
    let status = wait();
    drop(finished);
    (status, watchdog.join().unwrap_or(false))
}

fn main() {
    let root = std::env::args_os().nth(1).map(PathBuf::from);
    let root = root.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    if proto::write_hello(&mut io::stdout().lock()).is_err() {
        sys::exit(1);
    }
    let running = Running::default();
    let (mut stdin, mut buf) = (io::stdin().lock(), Vec::new());
    while let Ok(true) = proto::read_frame(&mut stdin, &mut buf) {
        let Ok(Request::Exec { id, exec }) = proto::decode(&buf) else { break };
        if let Err(e) = exec_request(&root, running.clone(), id, exec) {
            send(Response::Error { id, message: format!("spawn: {e}") });
        }
    }
    running.locked().values().for_each(|kill| kill());
    sys::exit(0);
}
