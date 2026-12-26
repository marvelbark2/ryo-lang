//! Running `git`. This is the one place of the crate where a program is
//! started, tests aside, and only `ryo deps` leads here.
//!
//! What git is asked to do is written down whole in each call: nothing of what
//! this process inherited says which repository is meant, no hook, template,
//! attribute or filter of anybody has a part in it, and nothing is ever asked
//! on a terminal. What stays is the user's own configuration, for it knows
//! credentials, proxies and mirrors.
//!
//! Every call ends: after a time, or when it writes too much. Whoever listens
//! to a pipe of git is a thread that owns what it reads, and nobody waits for
//! it once git has been stopped, for a helper that git has started may keep
//! the pipe open.
//!
//! What git says of a mistake is shown, but not all of it: it can hold what
//! the user's configuration says (`said.rs`).
//!
//! Rejected: *a crate that speaks the protocol*, which would have to learn
//! about the credentials, keys and proxies that git knows already; *a
//! checkout* or *`git archive`*, which run filters and heed attributes, so
//! that the files would not be those of the commit; *asking for the names of
//! the remote*, which matches the ends of names, and is a second answer that
//! need not agree with the first; *a clone with its history*, which is large
//! and says nothing more.

use super::said::{SSH, shown};
use super::source::Reach;
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{error, fmt, fs, thread};

/// The program, and all that it is run with.
#[derive(Debug, Clone)]
pub struct Git {
    /// The program, which is found by `PATH` unless it is a path.
    pub program: OsString,
    /// The variables to start from. Those that would lead git elsewhere are
    /// left out, and some are set, whatever is here.
    pub environment: Vec<(OsString, OsString)>,
    /// The settings that it is given on each call, as `key=value`. They are
    /// stronger than any file.
    pub settings: Vec<String>,
    /// When a call is stopped.
    pub limits: Limits,
}

/// When a call of git is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// After this time.
    pub call: Duration,
    /// When its directory holds more bytes than these, while it fetches.
    pub fetched: u64,
    /// When the list of files has more bytes than these.
    pub listing: usize,
    /// When it has written more bytes than these to its errors.
    pub errors: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            call: Duration::from_secs(120),
            fetched: 256 << 20,
            listing: 16 << 20,
            errors: 64 << 10,
        }
    }
}

/// The variables of git that are kept. All others that begin with `GIT_` can
/// say which repository is meant, or change what a command does.
const KEPT: [&str; 5] = [
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
];

const SETTINGS: [&str; 10] = [
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "fetch.fsckObjects=true",
    "fetch.recurseSubmodules=false",
    "credential.interactive=false",
    "protocol.version=2",
    "http.lowSpeedLimit=1000",
    "http.lowSpeedTime=30",
];

/// The variables that are set on each call, but for those that depend on the
/// address.
const SET: [(&str, &str); 5] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ASKPASS", ""),
    ("GIT_SSH_COMMAND", SSH),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("LC_ALL", "C"),
];

/// The ref that a fetched commit gets.
const PIN: &str = "refs/ryo/pin";

/// How often the size of the directory is looked at.
const LOOK: Duration = Duration::from_millis(100);

/// How long to wait for the end of its output after git itself has ended.
const GRACE: Duration = Duration::from_secs(2);

/// How long to wait for the end of its errors, which are only shown. A
/// connection that `ssh` keeps for the next call keeps this pipe too.
const SHORT_GRACE: Duration = Duration::from_millis(200);

/// How many of the last lines of the errors are shown.
const LINES: usize = 12;

/// Is shown in place of lines that are not.
const LEFT_OUT: &str = "(lines that are not known to be of git are left out: they can hold a \
     password)";

/// Why git did not do what it was asked to.
#[derive(Debug, Clone)]
pub struct GitError {
    what: String,
    lines: Vec<String>,
    /// How it ended, if it did so by itself.
    status: Option<ExitStatus>,
}

impl GitError {
    /// The last lines that git wrote to its errors, as far as they can be
    /// shown: without lines that are not known to be its own, and without what
    /// an address holds besides its host.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub(super) fn has_answered(&self) -> bool {
        self.status.is_some()
    }

    /// The same, with something else to say than that it failed.
    pub(super) fn because(self, what: &str) -> GitError {
        GitError {
            what: what.to_owned(),
            ..self
        }
    }

    fn new(what: impl Into<String>) -> GitError {
        GitError {
            what: what.into(),
            lines: Vec::new(),
            status: None,
        }
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.what)
    }
}

impl error::Error for GitError {}

impl Git {
    /// Git as this process finds it, with the variables that this process
    /// has.
    #[must_use]
    pub fn of_this_process() -> Git {
        Git {
            program: "git".into(),
            environment: std::env::vars_os().collect(),
            settings: SETTINGS.map(str::to_owned).to_vec(),
            limits: Limits::default(),
        }
    }

    /// The program with its variables and settings, and nothing on any of its
    /// pipes. Without a `repository` it can make one, and that runs hooks too.
    fn command(&self, protocols: &str, repository: Option<&Path>) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(repository) = repository {
            let mut directory = OsString::from("--git-dir=");
            directory.push(repository);
            command.arg(directory);
        }
        for setting in &self.settings {
            command.args(["-c", setting]);
        }
        let kept = |name: &OsStr| {
            let name = name.to_string_lossy();
            let name = if cfg!(windows) {
                name.to_ascii_uppercase()
            } else {
                name.into_owned()
            };
            !name.starts_with("GIT_") || KEPT.contains(&name.as_str())
        };
        let inherited = self.environment.iter().filter(|(name, _)| kept(name));
        command
            .env_clear()
            .envs(inherited.map(|(name, value)| (name, value)))
            .envs(SET)
            .env("GIT_ALLOW_PROTOCOL", protocols)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }

    /// Makes a repository without anything in it. `directory` is the whole
    /// path of one that is not there yet, whose parent is.
    pub(super) fn init(
        &self,
        directory: PathBuf,
        reach: Reach,
    ) -> Result<Repository<'_>, GitError> {
        let protocols = match reach {
            Reach::Network => "https:ssh",
            Reach::ThisMachine => "file",
        };
        let mut command = self.command(protocols, None);
        command
            .args([
                "init",
                "--quiet",
                "--bare",
                "--template=",
                "--object-format=sha1",
            ])
            .arg(&directory);
        self.run("init", command, None, None)?;
        Ok(Repository {
            git: self,
            directory,
            protocols,
        })
    }

    /// Runs a command to its end, and gives what it wrote if `most` says how
    /// much that may be. `weighed` is a directory that must not become too
    /// large.
    fn run(
        &self,
        name: &str,
        mut command: Command,
        most: Option<usize>,
        weighed: Option<&Path>,
    ) -> Result<Vec<u8>, GitError> {
        if most.is_some() {
            command.stdout(Stdio::piped());
        }
        let mut running = Running::start(name, command, &self.limits)?;
        let output = match (running.child.stdout.take(), most) {
            (Some(pipe), Some(most)) => Some(Ear::listen(pipe, most)?),
            _ => None,
        };
        running.end(output.as_ref(), weighed)?;
        Ok(output
            .map(|ear| std::mem::take(&mut ear.heard().bytes))
            .unwrap_or_default())
    }
}

/// A repository that this process has made for one package.
pub(super) struct Repository<'a> {
    git: &'a Git,
    directory: PathBuf,
    protocols: &'static str,
}

impl Repository<'_> {
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = self.git.command(self.protocols, Some(&self.directory));
        command.args(arguments);
        command
    }

    /// Fetches one commit without its history: `what` is the whole name of a
    /// ref, or an id.
    pub(super) fn fetch(&self, address: &str, what: &str) -> Result<(), GitError> {
        let what = format!("+{what}:{PIN}");
        let command = self.command(&[
            "fetch",
            "--quiet",
            "--depth=1",
            "--no-tags",
            "--no-recurse-submodules",
            "--",
            address,
            &what,
        ]);
        self.git
            .run("fetch", command, None, Some(&self.directory))?;
        Ok(())
    }

    /// The id of the commit that was fetched; `None` if it is no commit, nor
    /// a tag of one.
    pub(super) fn revision(&self) -> Result<Option<String>, GitError> {
        let commit = format!("{PIN}^{{commit}}");
        let arguments = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ];
        let command = self.command(&arguments);
        let most = self.git.limits.errors;
        let output = match self.git.run("rev-parse", command, Some(most), None) {
            Ok(output) => output,
            // This is how it says no if it is told to be quiet. All other
            // trouble ends with 128.
            Err(error) if error.status.and_then(|one| one.code()) == Some(1) => return Ok(None),
            Err(error) => return Err(error),
        };
        let text = String::from_utf8_lossy(&output);
        let revision = text.trim_end();
        if super::source::is_revision(revision) {
            return Ok(Some(revision.to_owned()));
        }
        Err(GitError::new(
            "`git rev-parse` gave something else than the id of a commit",
        ))
    }

    /// The files of a commit, as `ls-tree` writes them.
    pub(super) fn list(&self, revision: &str) -> Result<Vec<u8>, GitError> {
        let command = self.command(&["ls-tree", "-r", "-l", "-z", "--full-tree", revision]);
        let most = self.git.limits.listing;
        self.git.run("ls-tree", command, Some(most), None)
    }

    /// Hands over the bytes of these objects, each named by its id and its
    /// length, one after the other.
    pub(super) fn blobs<E: From<GitError>>(
        &self,
        wanted: Vec<(String, u64)>,
        mut take: impl FnMut(usize, Vec<u8>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut command = self.command(&["cat-file", "--batch"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut running = Running::start("cat-file", command, &self.git.limits)?;
        let pipes = (running.child.stdin.take(), running.child.stdout.take());
        let (Some(questions), Some(answers)) = pipes else {
            return Err(GitError::new("`git cat-file` has no pipes").into());
        };
        let count = wanted.len();
        let (sender, receiver) = sync_channel(1);
        in_a_thread(move || ask(questions, answers, wanted, &sender))?;
        for nth in 0..count {
            let bytes = loop {
                running.check(None)?;
                match receiver.recv_timeout(LOOK) {
                    Ok(Ok(bytes)) => break bytes,
                    Ok(Err(why)) => {
                        // If it ended by itself, it has said more.
                        running.end(None, None)?;
                        return Err(running.failed(&why).into());
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(running.failed("it stopped answering").into());
                    }
                }
            };
            take(nth, bytes)?;
        }
        running.end(None, None)?;
        Ok(())
    }
}

/// Asks for one object after the other, each when the answer to the one
/// before it has been read to its end. So no more than one question is ever in
/// the pipe, and neither side can wait for the other.
fn ask(
    mut questions: ChildStdin,
    answers: ChildStdout,
    wanted: Vec<(String, u64)>,
    sender: &SyncSender<Result<Vec<u8>, String>>,
) {
    let mut answers = BufReader::new(answers);
    let mut one = |id: &str, size: u64| -> io::Result<Vec<u8>> {
        questions.write_all(format!("{id}\n").as_bytes())?;
        questions.flush()?;
        let expected = format!("{id} blob {size}\n");
        let mut head = Vec::new();
        answers
            .by_ref()
            .take(expected.len() as u64)
            .read_until(b'\n', &mut head)?;
        if head != expected.as_bytes() {
            return Err(io::Error::other(format!(
                "it has no file `{id}` of {size} bytes"
            )));
        }
        let length = usize::try_from(size).map_err(io::Error::other)?;
        let mut bytes = vec![0; length + 1];
        answers.read_exact(&mut bytes)?;
        match bytes.pop() {
            Some(b'\n') => Ok(bytes),
            _ => Err(io::Error::other(format!(
                "the file `{id}` is longer than it said"
            ))),
        }
    };
    for (id, size) in wanted {
        let answer = one(&id, size).map_err(|error| error.to_string());
        let is_last = answer.is_err();
        // If nobody takes the answer, the call was given up.
        if sender.send(answer).is_err() || is_last {
            return;
        }
    }
}

fn in_a_thread(work: impl FnOnce() + Send + 'static) -> Result<(), GitError> {
    let started = thread::Builder::new().spawn(work);
    started
        .map(drop)
        .map_err(|error| GitError::new(format!("no thread can be started: {error}")))
}

/// A program that runs, and is stopped when nobody needs it any more.
struct Running {
    name: String,
    child: Child,
    errors: Ear,
    started: Instant,
    limits: Limits,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Both fail only if it has ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    fn start(name: &str, mut command: Command, limits: &Limits) -> Result<Running, GitError> {
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = command.spawn().map_err(|error| {
            let what = format!("the program `{program}`, which fetches packages, does not start");
            GitError::new(format!("{what}: {error}"))
        })?;
        let pipe: Option<ChildStderr> = child.stderr.take();
        let errors = match pipe.map(|pipe| Ear::listen(pipe, limits.errors)) {
            Some(Ok(ear)) => ear,
            other => {
                let _ = child.kill();
                let _ = child.wait();
                let error = other.and_then(Result::err);
                return Err(error.unwrap_or_else(|| GitError::new("`git` has no pipe")));
            }
        };
        Ok(Running {
            name: name.to_owned(),
            child,
            errors,
            started: Instant::now(),
            limits: *limits,
        })
    }

    /// An error of this call, with the last lines that it wrote.
    fn failed(&self, why: &str) -> GitError {
        let what = format!("`git {}` failed: {why}", self.name);
        let heard = self.errors.heard();
        let text = String::from_utf8_lossy(&heard.bytes);
        // A line that is written over and over ends in a carriage return.
        let lines = text.split(['\n', '\r']);
        let mut lines: Vec<&str> = lines.map(str::trim_end).collect();
        if heard.too_much {
            // It was cut somewhere, and maybe in the middle of a password.
            lines.pop();
        }
        lines.retain(|line| !line.is_empty());
        let last = &lines[lines.len().saturating_sub(LINES)..];
        let mut lines: Vec<String> = last.iter().filter_map(|line| shown(line)).collect();
        if lines.len() < last.len() {
            lines.push(LEFT_OUT.to_owned());
        }
        GitError {
            what,
            lines,
            status: None,
        }
    }

    /// Holds it against the limits of time and of what it writes.
    fn check(&self, output: Option<&Ear>) -> Result<(), GitError> {
        self.check_what_it_writes(output)?;
        if self.started.elapsed() >= self.limits.call {
            let most = self.limits.call.as_secs_f32();
            return Err(self.failed(&format!("it was stopped after {most} seconds")));
        }
        Ok(())
    }

    fn check_what_it_writes(&self, output: Option<&Ear>) -> Result<(), GitError> {
        if self.errors.heard().too_much {
            let most = self.limits.errors;
            return Err(self.failed(&format!("it wrote more than {most} bytes of errors")));
        }
        if output.is_some_and(|ear| ear.heard().too_much) {
            return Err(self.failed("it wrote more than is taken"));
        }
        Ok(())
    }

    /// Waits until it has ended well.
    fn end(&mut self, output: Option<&Ear>, weighed: Option<&Path>) -> Result<(), GitError> {
        let mut pause = Duration::from_millis(1);
        let mut looked = Instant::now();
        let status: ExitStatus = loop {
            let ended = self.child.try_wait();
            let ended = ended.map_err(|error| self.failed(&error.to_string()))?;
            if ended.is_some() || looked.elapsed() >= LOOK {
                self.weigh(weighed)?;
                looked = Instant::now();
            }
            if let Some(status) = ended {
                break status;
            }
            self.check(output)?;
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        };
        // What it wrote before it ended is still in the pipes.
        let wait_for = |ear: &Ear, limit: Duration| {
            let limit = Instant::now() + limit;
            while !ear.heard().ended && Instant::now() < limit {
                thread::sleep(Duration::from_millis(1));
            }
            ear.heard().ended
        };
        if !status.success() {
            wait_for(&self.errors, SHORT_GRACE);
            // One that writes too much may end because nobody reads it.
            self.check_what_it_writes(output)?;
            let mut error = self.failed(&status.to_string());
            error.status = Some(status);
            return Err(error);
        }
        let is_whole = output.is_none_or(|ear| wait_for(ear, GRACE));
        self.check(output)?;
        if !is_whole {
            return Err(self.failed("its output did not end"));
        }
        Ok(())
    }

    fn weigh(&self, directory: Option<&Path>) -> Result<(), GitError> {
        let most = self.limits.fetched;
        if directory.is_some_and(|one| weight(one, most) > most) {
            return Err(self.failed(&format!("it fetched more than {most} bytes")));
        }
        Ok(())
    }
}

/// How many bytes the files below a directory hold, or a number above `most`.
/// What cannot be read by now has been taken away meanwhile.
fn weight(directory: &Path, most: u64) -> u64 {
    let mut sum = 0;
    let mut open = vec![directory.to_owned()];
    while let Some(directory) = open.pop() {
        let entries = fs::read_dir(directory).into_iter().flatten().flatten();
        for entry in entries {
            let Ok(about) = entry.metadata() else {
                continue;
            };
            if about.is_dir() {
                open.push(entry.path());
            } else {
                sum += about.len();
            }
            if sum > most {
                return sum;
            }
        }
    }
    sum
}

/// Listens to a pipe until it ends, or until it has given too much.
struct Ear(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    bytes: Vec<u8>,
    too_much: bool,
    ended: bool,
}

impl Ear {
    fn listen(mut pipe: impl Read + Send + 'static, most: usize) -> Result<Ear, GitError> {
        let ear = Ear(Arc::default());
        let ours = Ear(Arc::clone(&ear.0));
        in_a_thread(move || {
            let mut piece = vec![0; 16 << 10];
            loop {
                let length = match pipe.read(&mut piece) {
                    Ok(0) => break,
                    Ok(length) => length,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut heard = ours.heard();
                let room = most - heard.bytes.len();
                heard.bytes.extend_from_slice(&piece[..length.min(room)]);
                if length > room {
                    heard.too_much = true;
                    break;
                }
            }
            ours.heard().ended = true;
        })?;
        Ok(ear)
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        // Nothing is left half done by a thread that panicked.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
