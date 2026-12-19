//! The bundled brain (public #1213).
//!
//! The MSI puts the client in `bin\` (on PATH) and the brain's Python one
//! folder up, in `brain\python\`. A client started by hand connected to a
//! brain nobody had started and stopped at "connection refused". Now, when
//! nothing listens at `--brain` and the bundled brain is there, the client
//! starts it, waits until it listens, and stops it when the run ends, as the
//! Linux AppImage's AppRun does. If the brain exits first, or never listens,
//! the error carries the brain's own output.
//!
//! OS-neutral: the tests stand a shell script in for the brain's Python.

use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::owner::{self, Place};

/// How long a brain may take to listen. Its first start can be slow while
/// Windows scans the files; the Start menu entry waits as long.
pub const START_WAIT: Duration = Duration::from_secs(60);
/// The most brain output lines kept for an error (the last ones).
const KEEP_LINES: usize = 200;

/// The bundled brain's Python for the client at `exe`:
/// `<install>\bin\freefall-windows.exe` -> `<install>\brain\python\python.exe`.
/// None outside an install (a cargo build, a copied binary).
pub fn bundled_python(exe: &Path) -> Option<PathBuf> {
    let python = exe.parent()?.parent()?.join("brain").join("python").join("python.exe");
    python.is_file().then_some(python)
}

/// The brain's Python for the client at `exe`: the one bundled next to it,
/// else the installed one under `program_files` (`%ProgramFiles%`), so a
/// client run from a build folder (`target\release\freefall-gui.exe`)
/// still finds Freefall's installed brain. This is the Python
/// `freefall-brain.cmd` runs; it is started directly (not through cmd.exe)
/// so the client owns the process, gives it no window and can stop it.
pub fn locate_python(exe: &Path, program_files: Option<&Path>) -> Option<PathBuf> {
    bundled_python(exe).or_else(|| {
        let python = program_files?
            .join("Freefall")
            .join("brain")
            .join("python")
            .join("python.exe");
        python.is_file().then_some(python)
    })
}

/// Where the engine's Python came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSource {
    /// `FREEFALL_ENGINE` named it.
    Override,
    /// The repo this app was built in (`<repo>\.venv`).
    Dev,
    /// Bundled beside the app.
    Bundled,
    /// `%ProgramFiles%\Freefall`.
    Installed,
}

impl EngineSource {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineSource::Override => "override",
            EngineSource::Dev => "dev",
            EngineSource::Bundled => "bundled",
            EngineSource::Installed => "installed",
        }
    }
}

/// Names the engine's `python.exe` outright (scripts\dev-windows.ps1 sets it).
pub const ENGINE_ENV: &str = "FREEFALL_ENGINE";

/// The repo an app built from source lives in: `exe` is under
/// `<repo>\clients\target\`, and `<repo>` holds `pyproject.toml` and
/// `src\freefall`.
pub fn dev_repo(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find_map(|a| {
        let clients = a.parent()?;
        let repo = clients.parent()?;
        (a.file_name()? == "target"
            && clients.file_name()? == "clients"
            && repo.join("pyproject.toml").is_file()
            && repo.join("src").join("freefall").is_dir())
        .then(|| repo.to_path_buf())
    })
}

/// The engine's Python, in this order: `FREEFALL_ENGINE`; the repo's
/// `.venv` when the app was built in a repo; bundled beside the app;
/// `%ProgramFiles%\Freefall`. Each answer says where it came from.
pub fn locate_engine(
    exe: &Path,
    program_files: Option<&Path>,
    named: Option<&Path>,
) -> Option<(PathBuf, EngineSource)> {
    if let Some(p) = named.filter(|p| p.is_file()) {
        return Some((p.to_path_buf(), EngineSource::Override));
    }
    if let Some(repo) = dev_repo(exe) {
        let python = repo.join(".venv").join("Scripts").join("python.exe");
        if python.is_file() {
            return Some((python, EngineSource::Dev));
        }
    }
    if let Some(p) = bundled_python(exe) {
        return Some((p, EngineSource::Bundled));
    }
    locate_python(exe, program_files).map(|p| (p, EngineSource::Installed))
}

/// [`locate_engine`] on this computer, logged (path and why).
pub fn find_python(exe: &Path) -> Option<PathBuf> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let named = std::env::var_os(ENGINE_ENV).map(PathBuf::from);
    if let Some(n) = &named
        && !n.is_file()
    {
        crate::diag::line(
            "engine",
            &format!("{ENGINE_ENV}={} is not a file; ignored", n.display()),
        );
    }
    if let Some(repo) = dev_repo(exe)
        && !repo.join(".venv").join("Scripts").join("python.exe").is_file()
    {
        crate::diag::line(
            "engine",
            &format!(
                "built in {} but its .venv has no python.exe: run scripts\\dev-windows.ps1",
                repo.display()
            ),
        );
    }
    let found = locate_engine(exe, pf.as_deref(), named.as_deref());
    match &found {
        Some((p, s)) => crate::diag::line("engine", &format!("python {} (source {})", p.display(), s.as_str())),
        None => crate::diag::line("engine", "no engine found"),
    }
    found.map(|(p, _)| p)
}

/// Put `child` in this app's job: Windows ends it (and anything it starts)
/// when the app's last handle to the job closes, which is when the app
/// exits for any reason, a crash or a Task Manager kill included.
#[cfg(windows)]
pub fn contain(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // One job for the app's life; its handle is never closed by hand.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        // SAFETY: creates an unnamed job and sets one limit on it.
        unsafe {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .ok()?;
            Some(job.0 as isize)
        }
    });
    let outcome = match job {
        // SAFETY: both handles are live: the job's for the app's life, the
        // child's while `child` is borrowed.
        Some(j) => {
            unsafe { AssignProcessToJobObject(HANDLE(*j as *mut core::ffi::c_void), HANDLE(child.as_raw_handle())) }
                .map_err(|e| e.message())
        }
        None => Err("no job".to_string()),
    };
    match outcome {
        Ok(()) => crate::diag::line(
            "engine",
            &format!("pid {} in the app's job (ends with the app)", child.id()),
        ),
        Err(e) => crate::diag::line("engine", &format!("pid {} not in a job: {e}", child.id())),
    }
}

#[cfg(not(windows))]
pub fn contain(_child: &std::process::Child) {}

/// The brain command `freefall-brain.cmd` runs, on `addr`.
/// `token`: the owner token the brain proves to this client.
pub fn command(python: &Path, addr: SocketAddr, token: &str) -> Command {
    let mut cmd = Command::new(python);
    // -I: isolated, so user site-packages, PYTHONPATH and PYTHONUSERBASE
    // cannot load code into the brain (as freefall-brain.cmd).
    cmd.args(["-I", "-B", "-m", "freefall.cli", "serve", "--host"])
        .arg(addr.ip().to_string())
        .arg("--port")
        .arg(addr.port().to_string())
        // The brain keeps the shell's keys (the planner's key lives there),
        // but uses a hosted safety checker or speech-to-text only when the
        // user named one (config file, FREEFALL_DECIDER / _STT): a key
        // in the environment alone never sends anything to its company.
        .arg("--only-named-hosted")
        // The brain exits when its stdin closes: when this client exits,
        // even if it crashes, so no brain outlives the run.
        .env("FREEFALL_EXIT_WITH_APP", "1")
        // A brain given an owner token serves only the app holding it.
        // The brain reads it once and removes it from its environment.
        .env(owner::TOKEN_ENV, token);
    for (name, value) in extra_env() {
        cmd.env(name, value);
    }
    no_window(&mut cmd);
    cmd
}

/// A one-off brain command (`freefall speech-model status`, ...): the
/// same isolated Python as the brain, no console window, output piped.
pub fn tool(python: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(python);
    cmd.args(["-I", "-B", "-m", "freefall.cli"]).args(args);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    no_window(&mut cmd);
    cmd
}

/// The brain runs with no console window: from the app (a windowed
/// program) a console would pop up, and closing it would kill the brain.
/// Its output is piped to the client anyway.
#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

/// Variables the brain this process starts gets on top of its environment:
/// the Freefall app sets the planner (`FREEFALL_PROVIDER`) and its key from
/// its own settings, so no one edits Windows environment variables.
static EXTRA_ENV: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Replace the extra variables for brains started from now on.
pub fn set_extra_env(vars: Vec<(String, String)>) {
    if let Ok(mut env) = EXTRA_ENV.lock() {
        *env = vars;
    }
}

pub fn extra_env() -> Vec<(String, String)> {
    EXTRA_ENV.lock().map(|env| env.clone()).unwrap_or_default()
}

/// Whether something accepts connections at `addr`.
pub fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// A brain this client started. Dropping it stops the brain.
pub struct StartedBrain {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl StartedBrain {
    /// Start `cmd` and wait up to `wait` for it to listen at `addr`. The
    /// error says why it did not, with what the brain printed.
    pub fn start(mut cmd: Command, addr: SocketAddr, wait: Duration) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "cannot start the bundled brain ({}): {e}",
                    cmd.get_program().to_string_lossy()
                )
            })?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(read_lines(out, output.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(read_lines(err, output.clone()));
        }
        contain(&child);
        let mut brain = StartedBrain { child, output, readers };
        let start = Instant::now();
        loop {
            if let Ok(Some(status)) = brain.child.try_wait() {
                brain.stop();
                return Err(format!(
                    "the brain exited ({}) before it listened on {addr}.{}",
                    describe(status),
                    brain.printed()
                ));
            }
            if listening(addr) {
                return Ok(brain);
            }
            if start.elapsed() >= wait {
                brain.stop();
                return Err(format!(
                    "the brain did not listen on {addr} within {} s, so it was stopped.{}",
                    wait.as_secs(),
                    brain.printed()
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The brain's notes so far (missing keys, the checker it fell back to).
    pub fn notes(&self) -> Vec<String> {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        lines.iter().filter(|l| l.starts_with("note:")).cloned().collect()
    }

    /// When the brain has exited during the run: why, with its output.
    pub fn exited(&mut self) -> Option<String> {
        let status = self.child.try_wait().ok().flatten()?;
        self.stop();
        Some(format!(
            "the brain exited ({}) during the run.{}",
            describe(status),
            self.printed()
        ))
    }

    /// Stop the brain and collect the rest of its output. Safe to repeat.
    fn stop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }

    /// What the brain printed, one `brain:` line each, for an error.
    fn printed(&self) -> String {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        if lines.is_empty() {
            return " It printed nothing.".into();
        }
        let mut text = String::from(" Its output:");
        for line in lines.iter() {
            text.push_str("\nbrain: ");
            text.push_str(line);
        }
        text
    }
}

impl Drop for StartedBrain {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_lines(stream: impl Read + Send + 'static, output: Arc<Mutex<Vec<String>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        while matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let line = String::from_utf8_lossy(&buf).trim_end().to_string();
            buf.clear();
            let mut lines = output.lock().unwrap_or_else(|e| e.into_inner());
            lines.push(line);
            if lines.len() > KEEP_LINES {
                lines.remove(0);
            }
        }
    })
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "stopped by a signal".into(),
    }
}

/// The brain a real run talks to.
pub struct Ensured {
    /// The brain this run started; dropping it stops the brain.
    pub started: Option<StartedBrain>,
    /// Where to connect: the asked URL, or the next free port when another
    /// program holds the asked one.
    pub url: String,
    /// The token the brain must prove (None: a brain this run did not start).
    pub owner_token: Option<String>,
}

/// How long one probe of the brain port may take.
const PROBE_WAIT: Duration = Duration::from_secs(1);

/// Before a run. A launcher (the Start menu entry) that started a brain for
/// `url` gave its token in the environment: while something listens there,
/// that brain must prove it. Otherwise,
/// in an install, start the bundled brain with a fresh owner token when
/// nothing listens at `url`, or on the next free port when another program
/// (not a Freefall brain) holds it. A Freefall brain someone else runs is
/// used as it is, unverified. Outside an install nothing is started.
pub fn ensure(url: &str, exe: &Path, wait: Duration) -> Result<Ensured, String> {
    ensure_with(url, exe, wait, owner::from_env(url))
}

/// [`ensure`] with the launcher's token for `url` (None: no launcher).
pub fn ensure_with(url: &str, exe: &Path, wait: Duration, launcher: Option<String>) -> Result<Ensured, String> {
    let unverified = || Ensured {
        started: None,
        url: url.to_string(),
        owner_token: None,
    };
    let addr = freefall_client_core::transport::loopback_addr(url)?;
    // The launcher's brain, while it still listens. If it has gone (its
    // window was closed), start our own below with a fresh token, as when no
    // launcher was involved.
    if let Some(token) = launcher
        && listening(addr)
    {
        return Ok(Ensured {
            owner_token: Some(token),
            ..unverified()
        });
    }
    let Some(python) = find_python(exe) else {
        return Ok(unverified());
    };
    match owner::place(addr, &|a| owner::listener(a, PROBE_WAIT))? {
        Place::Use(_) => Ok(unverified()),
        Place::Start { addr, moved } => {
            if let Some(note) = moved {
                eprintln!("{note}");
            }
            eprintln!("Starting the bundled brain on {addr}. It stops when this run ends.");
            let token = owner::random_hex()?;
            let started = StartedBrain::start(command(&python, addr, &token), addr, wait)?;
            Ok(Ensured {
                started: Some(started),
                url: owner::url(addr),
                owner_token: Some(token),
            })
        }
    }
}

/// How the [`Keeper`] starts a brain on `addr` proving `token`; None when
/// there is no brain to start (Freefall is not installed).
pub type Spawn = Box<dyn Fn(SocketAddr, &str) -> Option<Command> + Send>;

/// Where a task's brain is: the URL and, for a brain the app started, the
/// token it proves (None: a Freefall brain someone else runs).
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub url: String,
    pub owner_token: Option<String>,
}

struct Running {
    brain: StartedBrain,
    addr: SocketAddr,
    token: String,
    /// The settings it started with; new settings need a new brain.
    env: Vec<(String, String)>,
}

/// The app's brain (the "engine"): started on the first task when none
/// listens, kept for the next tasks so each one starts at once, started
/// again when Settings change it or it died, and stopped with the app.
/// The brain also exits by itself when the app does (its stdin closes).
pub struct Keeper {
    url: String,
    spawn: Spawn,
    wait: Duration,
    running: Option<Running>,
    /// Restarts after a crash with no good task in between.
    crashes: u32,
}

/// How many times in a row a crashed brain is started again at once.
pub const MAX_CRASH_RESTARTS: u32 = 1;

impl Keeper {
    pub fn new(url: &str, spawn: Spawn, wait: Duration) -> Keeper {
        Keeper {
            url: url.to_string(),
            spawn,
            wait,
            running: None,
            crashes: 0,
        }
    }

    /// The installed brain for the client at `exe` (see [`find_python`]).
    pub fn installed(url: &str, exe: &Path) -> Keeper {
        let python = find_python(exe);
        Keeper::new(
            url,
            Box::new(move |addr, token| python.as_deref().map(|p| command(p, addr, token))),
            START_WAIT,
        )
    }

    /// A brain ready for a task. `starting` is called before a brain is
    /// started (the app shows "Starting engine…"). The error is short; the
    /// brain's own output follows it on the next lines.
    pub fn ensure(&mut self, starting: &mut dyn FnMut()) -> Result<Ready, String> {
        let env = extra_env();
        if let Some(r) = self.running.as_mut() {
            if r.brain.exited().is_some() {
                // Died since the last task: start it again below.
                self.running = None;
                self.crashes += 1;
            } else if r.env != env || !listening(r.addr) {
                // New settings (provider, key, limits), or it stopped answering.
                self.stop();
            } else {
                return Ok(Ready {
                    url: owner::url(r.addr),
                    owner_token: Some(r.token.clone()),
                });
            }
        }
        let addr = freefall_client_core::transport::loopback_addr(&self.url)?;
        let addr = match owner::place(addr, &|a| owner::listener(a, PROBE_WAIT))? {
            // A Freefall brain someone else runs (freefall-brain.cmd): use it.
            Place::Use(_) => {
                return Ok(Ready {
                    url: self.url.clone(),
                    owner_token: None,
                });
            }
            Place::Start { addr, .. } => addr,
        };
        let token = owner::random_hex()?;
        let Some(cmd) = (self.spawn)(addr, &token) else {
            return Err(format!(
                "cannot reach the brain: nothing listens on {addr} and Freefall's engine is not installed here. {START_HINT}"
            ));
        };
        starting();
        let brain = StartedBrain::start(cmd, addr, self.wait)?;
        self.running = Some(Running {
            brain,
            addr,
            token: token.clone(),
            env,
        });
        Ok(Ready {
            url: owner::url(addr),
            owner_token: Some(token),
        })
    }

    /// After a task: whether the brain died during it, and why. A good task
    /// resets the crash count.
    pub fn after_task(&mut self) -> Option<String> {
        let why = self.running.as_mut().and_then(|r| r.brain.exited());
        if why.is_some() {
            self.running = None;
            self.crashes += 1;
        } else {
            self.crashes = 0;
        }
        why
    }

    /// Whether a brain that died should be started again right away (once
    /// in a row; after that only the next task starts one).
    pub fn should_restart(&self) -> bool {
        self.running.is_none() && (1..=MAX_CRASH_RESTARTS).contains(&self.crashes)
    }

    /// Whether this keeper runs a brain now.
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Stop the brain this keeper started (Quit). Safe to repeat.
    pub fn stop(&mut self) {
        self.running = None;
    }
}

/// The hint added to "cannot reach the brain" when this client did not
/// start one (no bundled brain next to it, or a brain that stopped).
pub const START_HINT: &str = "Start the brain first: run freefall-brain.cmd in another terminal and leave it open, \
     or start Freefall from the Start menu. If you pass --brain with another port, give the brain the same port \
     (freefall-brain.cmd --port N).";

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn the_apps_settings_reach_the_brain_command() {
        set_extra_env(vec![(
            "FREEFALL_PROVIDER".into(),
            "gemini:gemini-3.1-flash-lite".into(),
        )]);
        let cmd = command(Path::new("python.exe"), "127.0.0.1:8765".parse().unwrap(), "t");
        let envs: Vec<_> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_owned(), v.map(|v| v.to_owned())))
            .collect();
        assert!(envs.iter().any(|(k, v)| k == "FREEFALL_PROVIDER" && v.as_deref() == Some("gemini:gemini-3.1-flash-lite".as_ref())));
        set_extra_env(Vec::new());
    }

    fn free_addr() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    }

    #[test]
    fn the_bundled_python_is_one_folder_above_bin() {
        let root = std::env::temp_dir().join(format!("freefall-brain-layout-{}", std::process::id()));
        let python = root.join("brain").join("python");
        std::fs::create_dir_all(&python).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let exe = root.join("bin").join("freefall-windows.exe");
        assert_eq!(bundled_python(&exe), None, "no python.exe yet");
        std::fs::write(python.join("python.exe"), b"").unwrap();
        assert_eq!(bundled_python(&exe), Some(python.join("python.exe")));
        assert_eq!(bundled_python(Path::new("freefall-windows.exe")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_command_is_freefall_brain_cmd_on_the_clients_port() {
        let addr: SocketAddr = "127.0.0.1:8799".parse().unwrap();
        let cmd = command(Path::new("python.exe"), addr, &"a".repeat(64));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "8799",
                "--only-named-hosted"
            ]
        );
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("FREEFALL_EXIT_WITH_APP".as_ref(), Some("1".as_ref()))));
        let token = "a".repeat(64);
        assert!(envs.contains(&("FREEFALL_OWNER_TOKEN".as_ref(), Some(token.as_ref()))));
    }

    #[test]
    fn nothing_starts_outside_an_install_or_when_a_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let addr = free_addr();
        assert!(
            ensure(&format!("ws://{addr}/v1/session"), exe, START_WAIT)
                .unwrap()
                .started
                .is_none()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure(&url, exe, START_WAIT).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
        assert_eq!(ensured.url, url);
        assert!(ensure("ws://example.com:8765/v1/session", exe, START_WAIT).is_err());
    }

    #[test]
    fn a_launcher_token_is_used_only_while_its_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let token = Some("a".repeat(64));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure_with(&url, exe, START_WAIT, token.clone()).unwrap();
        assert_eq!(ensured.owner_token, token, "the launcher's brain proves its token");
        // The launcher's brain has gone: the token is not offered to whatever
        // comes next; the run goes on as if no launcher were involved (here
        // outside an install, so nothing starts and nothing is verified).
        // (Port 1: nothing listens there, and no other test can take it.)
        let gone = "ws://127.0.0.1:1/v1/session";
        let ensured = ensure_with(gone, exe, START_WAIT, token).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
    }

    #[test]
    fn a_missing_brain_program_says_so() {
        let err = StartedBrain::start(Command::new("freefall-no-such-python"), free_addr(), START_WAIT)
            .err()
            .unwrap();
        assert!(
            err.starts_with("cannot start the bundled brain (freefall-no-such-python):"),
            "{err}"
        );
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_exits_at_once_reports_its_own_output() {
        let cmd = sh("echo 'brain python: test'; echo 'ModuleNotFoundError: No module named freefall' >&2; exit 3");
        let addr = free_addr();
        let err = StartedBrain::start(cmd, addr, START_WAIT).err().unwrap();
        assert!(
            err.starts_with(&format!("the brain exited (exit code 3) before it listened on {addr}.")),
            "{err}"
        );
        assert!(
            err.contains("\nbrain: ModuleNotFoundError: No module named freefall"),
            "{err}"
        );
        assert!(err.contains("\nbrain: brain python: test"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_brain_that_never_listens_is_stopped() {
        let start = Instant::now();
        let err = StartedBrain::start(sh("exec sleep 30"), free_addr(), Duration::from_millis(500))
            .err()
            .unwrap();
        assert!(err.contains("did not listen"), "{err}");
        assert!(err.ends_with("It printed nothing."), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10), "stopped, not waited out");
    }

    #[cfg(unix)]
    #[test]
    fn a_listening_brain_is_used_and_stopped_on_drop() {
        // A stand-in brain that prints a note and then listens until killed.
        let addr = free_addr();
        let script = format!(
            "echo 'note: model x needs KEY, which is not set'; \
             exec python3 -c 'import socket, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); time.sleep(60)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        assert_eq!(brain.notes(), ["note: model x needs KEY, which is not set"]);
        assert!(brain.exited().is_none(), "still running");
        drop(brain);
        assert!(!listening(addr), "the brain stopped with the run");
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_dies_during_the_run_says_why() {
        let addr = free_addr();
        let script = format!(
            "exec python3 -c 'import socket, sys, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); \
             time.sleep(1); print(\"error: boom\", file=sys.stderr); sys.exit(4)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let why = loop {
            if let Some(why) = brain.exited() {
                break why;
            }
            assert!(Instant::now() < deadline, "the stand-in brain should exit");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(
            why,
            "the brain exited (exit code 4) during the run. Its output:\nbrain: error: boom"
        );
    }

    #[cfg(unix)]
    fn stand_in(started: Arc<Mutex<u32>>) -> Spawn {
        Box::new(move |addr, _token| {
            *started.lock().unwrap() += 1;
            Some(sh(&format!(
                "exec python3 -c 'import socket, time; s = socket.socket(); \
                 s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); time.sleep(60)'",
                addr.port()
            )))
        })
    }

    #[cfg(unix)]
    #[test]
    fn the_keeper_starts_one_brain_and_keeps_it_for_the_next_tasks() {
        let addr = free_addr();
        let started = Arc::new(Mutex::new(0));
        let mut k = Keeper::new(&owner::url(addr), stand_in(started.clone()), Duration::from_secs(20));
        let mut shown = 0;
        let first = k.ensure(&mut || shown += 1).unwrap();
        assert!(first.owner_token.is_some());
        assert_eq!(shown, 1, "the app says the engine is starting");
        let again = k.ensure(&mut || shown += 1).unwrap();
        assert_eq!(again, first, "the same brain, at once");
        assert_eq!((*started.lock().unwrap(), shown), (1, 1));
        assert_eq!(k.after_task(), None);
        k.stop();
        assert!(!listening(addr), "Quit stops it");
    }

    #[cfg(unix)]
    #[test]
    fn the_keeper_restarts_the_brain_for_new_settings() {
        let addr = free_addr();
        let started = Arc::new(Mutex::new(0));
        let mut k = Keeper::new(&owner::url(addr), stand_in(started.clone()), Duration::from_secs(20));
        let a = k.ensure(&mut || {}).unwrap();
        k.running.as_mut().unwrap().env = vec![("FREEFALL_PROVIDER".into(), "old".into())];
        let b = k.ensure(&mut || {}).unwrap();
        assert_ne!(a.owner_token, b.owner_token);
        assert_eq!(*started.lock().unwrap(), 2);
        k.stop();
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_died_is_started_again_once() {
        let addr = free_addr();
        let started = Arc::new(Mutex::new(0));
        let mut k = Keeper::new(&owner::url(addr), stand_in(started.clone()), Duration::from_secs(20));
        k.ensure(&mut || {}).unwrap();
        // It dies during a task.
        let _ = k.running.as_mut().unwrap().brain.child.kill();
        let deadline = Instant::now() + Duration::from_secs(10);
        let why = loop {
            if let Some(why) = k.after_task() {
                break why;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(why.contains("during the run"), "{why}");
        assert!(k.should_restart(), "once, right away");
        k.ensure(&mut || {}).unwrap();
        assert_eq!(*started.lock().unwrap(), 2);
        assert!(k.is_running());
        k.stop();
    }

    #[test]
    fn without_an_installed_engine_the_error_says_what_to_do() {
        let mut k = Keeper::new(&owner::url(free_addr()), Box::new(|_, _| None), START_WAIT);
        let err = k.ensure(&mut || panic!("nothing starts")).unwrap_err();
        assert!(err.starts_with("cannot reach the brain:"), "{err}");
        assert!(err.contains("freefall-brain.cmd"), "{err}");
    }

    #[test]
    fn the_engine_is_found_in_order_override_repo_bundled_installed() {
        let root = std::env::temp_dir().join(format!("freefall-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let exe = repo
            .join("clients")
            .join("target")
            .join("release")
            .join("freefall-gui.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(repo.join("src").join("freefall")).unwrap();
        let pf = root.join("pf");
        let installed = pf.join("Freefall").join("brain").join("python");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("python.exe"), b"").unwrap();
        // Not a repo yet (no pyproject.toml): the installed engine.
        assert_eq!(dev_repo(&exe), None);
        assert_eq!(
            locate_engine(&exe, Some(&pf), None),
            Some((installed.join("python.exe"), EngineSource::Installed))
        );
        std::fs::write(repo.join("pyproject.toml"), b"").unwrap();
        assert_eq!(dev_repo(&exe), Some(repo.clone()));
        // A repo without .venv still falls through (the log says why).
        assert_eq!(locate_engine(&exe, Some(&pf), None).unwrap().1, EngineSource::Installed);
        let venv = repo.join(".venv").join("Scripts");
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::write(venv.join("python.exe"), b"").unwrap();
        assert_eq!(
            locate_engine(&exe, Some(&pf), None),
            Some((venv.join("python.exe"), EngineSource::Dev)),
            "the repo's own engine, never the stale installed one"
        );
        let named = root.join("named.exe");
        assert_eq!(
            locate_engine(&exe, Some(&pf), Some(&named)).unwrap().1,
            EngineSource::Dev,
            "a missing override is ignored"
        );
        std::fs::write(&named, b"").unwrap();
        assert_eq!(
            locate_engine(&exe, Some(&pf), Some(&named)),
            Some((named.clone(), EngineSource::Override))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_installed_python_is_found_from_a_build_folder() {
        let root = std::env::temp_dir().join(format!("freefall-pf-{}", std::process::id()));
        let python = root.join("Freefall").join("brain").join("python");
        std::fs::create_dir_all(&python).unwrap();
        let exe = Path::new("target").join("release").join("freefall-gui.exe");
        assert_eq!(locate_python(&exe, Some(&root)), None);
        std::fs::write(python.join("python.exe"), b"").unwrap();
        assert_eq!(locate_python(&exe, Some(&root)), Some(python.join("python.exe")));
        assert_eq!(locate_python(&exe, None), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
