//! Talks to one language server through its standard input and output.
//!
//! The caller never waits: one thread writes, one reads and builds the typed replies, and one keeps
//! the last lines of the error output. They report what happens through a callback.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use ropey::{Rope, RopeSlice};
use serde_json::{Value, json};

use super::protocol::{
    self, Change, CodeAction, CompletionItem, Completions, Diagnostic, Encoding, Hover, Location,
    Severity, Signature, Span, Symbol, TextEdit,
};
use super::servers;
use crate::core::buffer::{Buffer, Delta};
use crate::core::platform;

/// Larger messages from a server are skipped.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;
/// Longest line that is read outside of messages.
const MAX_LINE: u64 = 4096;
/// How long a server may take to end before it is killed.
const PATIENCE: Duration = Duration::from_secs(1);
/// Progress is not reported more often than this.
const PROGRESS_PAUSE: Duration = Duration::from_millis(100);
/// Lines of error output that are kept.
const ERROR_LINES: usize = 12;

/// How to start a server, and what to tell it.
#[derive(Clone, Debug)]
pub struct Launch {
    /// For messages to the user.
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(String, String)>,
    /// Sent when the server starts, in a form of its own.
    pub options: Value,
    /// Settings that the server may ask for. Keys are nested, or dotted as in VS Code's
    /// `settings.json`; where they overlap, the later one wins.
    pub settings: Value,
}

/// Something to ask a server. Offsets are chars of the text that was synced last.
#[derive(Clone, Debug)]
pub enum Request {
    /// `trigger` is the char that was typed, if that caused the request; `again` tells that the
    /// last list was incomplete.
    Completion {
        at: usize,
        trigger: Option<char>,
        again: bool,
    },
    Resolve(Box<Value>),
    Hover(usize),
    /// `again` tells that a signature is already on the screen.
    Signature {
        at: usize,
        trigger: Option<char>,
        again: bool,
    },
    Definition(usize),
    TypeDefinition(usize),
    Implementation(usize),
    References(usize),
    Symbols,
    WorkspaceSymbols(String),
    Rename {
        at: usize,
        name: String,
    },
    Format {
        tab: usize,
        spaces: bool,
    },
    FormatRange {
        range: Range<usize>,
        tab: usize,
        spaces: bool,
    },
    /// Takes the `raw` part of the diagnostics in the range.
    Actions {
        range: Range<usize>,
        diagnostics: Vec<Value>,
    },
    ResolveAction(Box<Value>),
    Command(Value),
    Diagnostics,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Completions(Completions),
    Resolved(Box<CompletionItem>),
    Hover(Option<Hover>),
    Signature(Option<Signature>),
    Locations(Vec<Location>),
    Symbols(Vec<Symbol>),
    /// Sorted, without overlaps.
    Edits(Vec<TextEdit>),
    Changes(Vec<Change>),
    Actions(Vec<CodeAction>),
    Action(Box<CodeAction>),
    /// Everything the server has to say about the file, or `None` if nothing changed.
    Diagnostics(Option<Vec<Diagnostic>>),
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Ready,
    Reply {
        token: u64,
        reply: Result<Reply, String>,
    },
    /// Everything the server has to say about the file. Replaces what came before.
    Diagnostics {
        path: PathBuf,
        items: Vec<Diagnostic>,
    },
    /// Diagnostics that were asked for may have changed.
    RefreshDiagnostics,
    /// What the server is busy with, `None` once it is idle.
    Progress(Option<String>),
    /// The server waits for [`Client::applied`].
    ApplyEdit {
        token: Value,
        changes: Vec<Change>,
    },
    Message(Severity, String),
    Log(String),
    /// The server ended although nobody asked it to.
    Exited(String),
}

/// What a server can do. Some servers add to this after they are ready.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub completion: bool,
    /// Chars that bring up completions, besides those of words.
    pub triggers: Vec<char>,
    pub resolve: bool,
    pub hover: bool,
    pub signature: bool,
    pub signature_triggers: Vec<char>,
    pub definition: bool,
    pub type_definition: bool,
    pub implementation: bool,
    pub references: bool,
    pub symbols: bool,
    pub workspace_symbols: bool,
    pub rename: bool,
    pub format: bool,
    pub format_range: bool,
    pub actions: bool,
    pub resolve_actions: bool,
    pub commands: Vec<String>,
    /// The server waits to be asked for diagnostics.
    pub pull_diagnostics: bool,
}

/// What the protocol calls a feature in the answer to `initialize`, and as a method.
const FEATURES: [(&str, &str); 14] = [
    ("completionProvider", "textDocument/completion"),
    ("hoverProvider", "textDocument/hover"),
    ("signatureHelpProvider", "textDocument/signatureHelp"),
    ("definitionProvider", "textDocument/definition"),
    ("typeDefinitionProvider", "textDocument/typeDefinition"),
    ("implementationProvider", "textDocument/implementation"),
    ("referencesProvider", "textDocument/references"),
    ("documentSymbolProvider", "textDocument/documentSymbol"),
    ("workspaceSymbolProvider", "workspace/symbol"),
    ("renameProvider", "textDocument/rename"),
    ("documentFormattingProvider", "textDocument/formatting"),
    (
        "documentRangeFormattingProvider",
        "textDocument/rangeFormatting",
    ),
    ("codeActionProvider", "textDocument/codeAction"),
    ("diagnosticProvider", "textDocument/diagnostic"),
];
const COMMANDS: &str = "workspace/executeCommand";

impl Capabilities {
    fn read(answer: &Value) -> Self {
        let mut out = Self::default();
        for (key, method) in FEATURES {
            match answer.get(key) {
                None | Some(Value::Null | Value::Bool(false)) => {}
                Some(options) => out.set(method, options, true),
            }
        }
        if let Some(options) = answer.get("executeCommandProvider") {
            out.set(COMMANDS, options, true);
        }
        out
    }

    /// Turns a feature on or off.
    fn set(&mut self, method: &str, options: &Value, on: bool) {
        let resolve = on
            && options
                .get("resolveProvider")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let strings = |key: &str| {
            let all = options.get(key).and_then(Value::as_array);
            all.into_iter().flatten().filter_map(Value::as_str)
        };
        let chars = |key: &str| {
            strings(key)
                .filter_map(|s| s.chars().next())
                .collect::<Vec<_>>()
        };
        match method {
            "textDocument/completion" => {
                self.completion = on;
                self.triggers = chars("triggerCharacters");
                self.resolve = resolve;
            }
            "textDocument/hover" => self.hover = on,
            "textDocument/signatureHelp" => {
                self.signature = on;
                self.signature_triggers = chars("triggerCharacters");
                self.signature_triggers.extend(chars("retriggerCharacters"));
            }
            "textDocument/definition" => self.definition = on,
            "textDocument/typeDefinition" => self.type_definition = on,
            "textDocument/implementation" => self.implementation = on,
            "textDocument/references" => self.references = on,
            "textDocument/documentSymbol" => self.symbols = on,
            "workspace/symbol" => self.workspace_symbols = on,
            "textDocument/rename" => self.rename = on,
            "textDocument/formatting" => self.format = on,
            "textDocument/rangeFormatting" => self.format_range = on,
            "textDocument/codeAction" => {
                self.actions = on;
                self.resolve_actions = resolve;
            }
            "textDocument/diagnostic" => self.pull_diagnostics = on,
            COMMANDS => {
                self.commands
                    .retain(|c| !strings("commands").any(|s| s == c));
                if on {
                    self.commands.extend(strings("commands").map(str::to_owned));
                }
            }
            _ => {}
        }
    }

    fn allow(&self, request: &Request) -> bool {
        match request {
            Request::Completion { .. } => self.completion,
            Request::Resolve(_) => self.resolve,
            Request::Hover(_) => self.hover,
            Request::Signature { .. } => self.signature,
            Request::Definition(_) => self.definition,
            Request::TypeDefinition(_) => self.type_definition,
            Request::Implementation(_) => self.implementation,
            Request::References(_) => self.references,
            Request::Symbols => self.symbols,
            Request::WorkspaceSymbols(_) => self.workspace_symbols,
            Request::Rename { .. } => self.rename,
            Request::Format { .. } => self.format,
            Request::FormatRange { .. } => self.format_range,
            Request::Actions { .. } => self.actions,
            Request::ResolveAction(_) => self.resolve_actions,
            Request::Command(command) => {
                let name = command.get("command").and_then(Value::as_str);
                name.is_some_and(|name| self.commands.iter().any(|c| c == name))
            }
            Request::Diagnostics => self.pull_diagnostics,
        }
    }
}

/// How to read the answer to a request.
enum Expected {
    Initialize,
    Shutdown,
    /// With the start of the word at the cursor.
    Completions(String),
    /// With the item as it was sent.
    Resolved(Box<Value>),
    Hover,
    Signature,
    Locations,
    Symbols,
    Edits,
    Changes,
    Actions,
    Action(Box<Value>),
    Diagnostics(PathBuf),
    Done,
}

impl Expected {
    fn to(request: &Request, path: &Path, text: &Rope) -> Self {
        match request {
            Request::Completion { at, .. } => Self::Completions(word_before(text, *at)),
            Request::Resolve(item) => Self::Resolved(item.clone()),
            Request::Hover(_) => Self::Hover,
            Request::Signature { .. } => Self::Signature,
            Request::Definition(_)
            | Request::TypeDefinition(_)
            | Request::Implementation(_)
            | Request::References(_) => Self::Locations,
            Request::Symbols | Request::WorkspaceSymbols(_) => Self::Symbols,
            Request::Rename { .. } => Self::Changes,
            Request::Format { .. } | Request::FormatRange { .. } => Self::Edits,
            Request::Actions { .. } => Self::Actions,
            Request::ResolveAction(action) => Self::Action(action.clone()),
            Request::Command(_) => Self::Done,
            Request::Diagnostics => Self::Diagnostics(path.to_path_buf()),
        }
    }
}

/// How a server wants to hear about texts, which is known once it is ready.
struct Server {
    encoding: Encoding,
    updates: Updates,
    /// Whether to tell about saved files, and if so, whether to include the text.
    save: Option<bool>,
    /// Name of its diagnostics.
    identifier: Option<Value>,
}

enum Updates {
    None,
    /// The whole text after every change.
    Whole,
    Parts,
}

impl Server {
    fn read(answer: &Value) -> Self {
        let sync = answer.get("textDocumentSync").unwrap_or(&Value::Null);
        let kind = sync.get("change").unwrap_or(sync).as_u64();
        let save = match sync.get("save") {
            Some(Value::Bool(save)) => save.then_some(false),
            Some(Value::Object(save)) => Some(save.get("includeText") == Some(&Value::Bool(true))),
            // Servers with the short form expect it too.
            _ => sync.is_u64().then_some(false),
        };
        Self {
            encoding: match answer.get("positionEncoding").and_then(Value::as_str) {
                Some("utf-8") => Encoding::Utf8,
                Some("utf-32") => Encoding::Utf32,
                _ => Encoding::Utf16,
            },
            updates: match kind {
                Some(1) => Updates::Whole,
                Some(2) => Updates::Parts,
                _ => Updates::None,
            },
            save,
            identifier: answer
                .get("diagnosticProvider")
                .and_then(|d| d.get("identifier"))
                .cloned(),
        }
    }
}

/// Work for the writer thread.
enum Outgoing {
    /// Sent at once, even before the server is ready.
    Now(Value),
    /// Made and sent once the server is ready. Texts travel as ropes, which are cheap to clone, so
    /// that turning them into JSON is left to that thread as well.
    Later(Make),
    Ready(Server),
}

type Make = Box<dyn FnOnce(&Server) -> Option<Value> + Send>;

#[derive(Default)]
struct State {
    ready: bool,
    encoding: Encoding,
    capabilities: Arc<Capabilities>,
    /// Requests that wait for their answer.
    pending: HashMap<u64, Expected>,
    /// Features that the server turned on later, by the id it gave them.
    registered: HashMap<String, (String, Value)>,
    /// Servers that wait to be asked for diagnostics may still send others on their own, like
    /// rust-analyzer those of the compiler. Both kinds are kept to report them together.
    pushed: HashMap<PathBuf, Vec<Diagnostic>>,
    pulled: HashMap<PathBuf, Vec<Diagnostic>>,
    /// Names of the diagnostics that were pulled last, for servers to answer "unchanged".
    results: HashMap<PathBuf, Value>,
}

/// What the client and its threads have in common.
struct Shared {
    name: String,
    settings: Value,
    folder: Option<PathBuf>,
    state: Mutex<State>,
    emit: Box<dyn Fn(Event) + Send + Sync>,
    /// Set when the client is dropped, after which nothing is reported any more.
    stopped: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn emit(&self, event: Event) {
        if !self.stopped.load(Ordering::Relaxed) {
            (self.emit)(event);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An open file, as the server knows it.
struct Document {
    rope: Rope,
    /// The buffer's version of that text.
    version: u64,
    /// Counts the changes for the server.
    revision: u64,
}

pub struct Client {
    shared: Arc<Shared>,
    outgoing: Sender<Outgoing>,
    documents: HashMap<PathBuf, Document>,
    next_token: u64,
    child: Option<Arc<Mutex<Child>>>,
}

impl Client {
    /// Starts the server. `emit` is called from other threads.
    pub fn start(
        mut launch: Launch,
        root: Option<&Path>,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self> {
        launch.settings = nested(launch.settings);
        if let Some(root) = root {
            servers::adapt(&mut launch, root);
        }
        let mut command = Command::new(&launch.program);
        platform::without_window(&mut command)
            .args(&launch.args)
            .env("NO_COLOR", "1")
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(root) = root.filter(|r| r.is_dir()) {
            command.current_dir(root);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {}", launch.program.display()))?;
        let (Some(input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            bail!("could not talk to {}", launch.name);
        };
        let process = Process {
            child: Arc::new(Mutex::new(child)),
            errors: Errors::collect(errors)?,
        };
        Self::connect(output, input, Some(process), launch, root, emit)
    }

    /// Talks to a server at the other end of two pipes.
    fn connect(
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        process: Option<Process>,
        launch: Launch,
        root: Option<&Path>,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self> {
        let folder = root.filter(|r| is_project(r)).map(Path::to_path_buf);
        let hello = initialize(&launch, folder.as_deref());
        let shared = Arc::new(Shared {
            name: launch.name,
            settings: launch.settings,
            folder,
            state: Mutex::default(),
            emit: Box::new(emit),
            stopped: AtomicBool::new(false),
        });
        shared.state().pending.insert(0, Expected::Initialize);
        let (outgoing, jobs) = mpsc::channel();
        drop(outgoing.send(Outgoing::Now(call(0, "initialize", hello))));

        let child = process.as_ref().map(|p| p.child.clone());
        // Failing to write means that the server is gone, which the reader notices as well.
        spawn("lsp-write", move || drop(write(output, &jobs)))?;
        let reader = Reader {
            shared: shared.clone(),
            outgoing: outgoing.clone(),
            progress: Progress::default(),
            refused: None,
        };
        spawn("lsp-read", move || reader.run(input, process))?;
        Ok(Self {
            shared,
            outgoing,
            documents: HashMap::new(),
            next_token: 1,
            child,
        })
    }

    pub fn is_ready(&self) -> bool {
        self.shared.state().ready
    }

    pub fn capabilities(&self) -> Arc<Capabilities> {
        self.shared.state().capabilities.clone()
    }

    pub fn encoding(&self) -> Encoding {
        self.shared.state().encoding
    }

    /// The writer thread only ends when the server does, and then nobody needs the message.
    fn later(&self, make: impl FnOnce(&Server) -> Option<Value> + Send + 'static) {
        drop(self.outgoing.send(Outgoing::Later(Box::new(make))));
    }

    /// Shows a file to the server. If it is open already, the server forgets the old text, which
    /// is necessary when another buffer takes the place of the first.
    pub fn open(&mut self, path: &Path, language: &str, buffer: &Buffer) {
        self.close(path);
        let document = Document {
            rope: buffer.rope().clone(),
            version: buffer.version(),
            revision: 1,
        };
        let (rope, address, language) = (
            document.rope.clone(),
            protocol::uri(path),
            language.to_owned(),
        );
        self.documents.insert(path.to_path_buf(), document);
        self.later(move |_| {
            let document = json!({
                "uri": address, "languageId": language, "version": 1, "text": text(rope.slice(..)),
            });
            Some(notice(
                "textDocument/didOpen",
                json!({ "textDocument": document }),
            ))
        });
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.documents.contains_key(path)
    }

    /// Whether the server was told this version of a file last. Files that are not open have none.
    pub fn is_current(&self, path: &Path, version: u64) -> bool {
        let document = self.documents.get(path);
        document.is_none_or(|document| document.revision == version)
    }

    /// Answers [`Event::ApplyEdit`].
    pub fn applied(&self, token: Value, done: bool) {
        let answer = json!({ "jsonrpc": "2.0", "id": token, "result": { "applied": done } });
        self.later(move |_| Some(answer));
    }

    /// Tells the server what changed in an open file since the last time.
    pub fn sync(&mut self, path: &Path, buffer: &Buffer) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        if document.version == buffer.version() {
            return;
        }
        let new = buffer.rope().clone();
        let part = buffer
            .deltas_since(document.version)
            .and_then(|deltas| replaced_part(deltas, &document.rope, &new));
        let old = std::mem::replace(&mut document.rope, new.clone());
        document.version = buffer.version();
        document.revision += 1;
        let (revision, address) = (document.revision, protocol::uri(path));
        self.later(move |server| {
            let change = match (&server.updates, part) {
                (Updates::None, _) => return None,
                (Updates::Parts, Some((removed, inserted))) => json!({
                    "range": range(server.encoding.span(&old, &removed)),
                    "text": text(new.slice(inserted)),
                }),
                _ => json!({ "text": text(new.slice(..)) }),
            };
            Some(notice(
                "textDocument/didChange",
                json!({
                    "textDocument": {"uri": address, "version": revision},
                    "contentChanges": [change],
                }),
            ))
        });
    }

    /// Tells the server that an open file was written to disk.
    pub fn saved(&mut self, path: &Path, buffer: &Buffer) {
        self.sync(path, buffer);
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let (rope, address) = (document.rope.clone(), protocol::uri(path));
        self.later(move |server| {
            let mut params = json!({ "textDocument": {"uri": address} });
            if server.save? {
                params["text"] = text(rope.slice(..)).into();
            }
            Some(notice("textDocument/didSave", params))
        });
    }

    pub fn close(&mut self, path: &Path) {
        if self.documents.remove(path).is_none() {
            return;
        }
        let mut state = self.shared.state();
        state.pulled.remove(path);
        state.results.remove(path);
        drop(state);
        let address = protocol::uri(path);
        self.later(move |_| {
            let params = json!({ "textDocument": {"uri": address} });
            Some(notice("textDocument/didClose", params))
        });
    }

    /// Tells the server about files that were created, changed or deleted, open or not. Most
    /// servers do not watch the disk, and some, like Pyright, only then find a new module.
    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        const CREATED: u8 = 1;
        const DELETED: u8 = 3;
        let paths = paths.to_vec();
        self.later(move |_| {
            // Servers take "created" for "look at it again", so there is no need to know more.
            let change = |path: &PathBuf| {
                let kind = if path.exists() { CREATED } else { DELETED };
                json!({ "uri": protocol::uri(path), "type": kind })
            };
            let changes: Vec<Value> = paths.iter().map(change).collect();
            Some(notice(
                "workspace/didChangeWatchedFiles",
                json!({ "changes": changes }),
            ))
        });
    }

    /// Asks the server something. The answer comes as an [`Event::Reply`] with the same token;
    /// `None` means that the server cannot do this.
    pub fn request(&mut self, path: &Path, request: Request) -> Option<u64> {
        let text = match (&request, self.documents.get(path)) {
            (_, Some(document)) => document.rope.clone(),
            (
                Request::Resolve(_)
                | Request::ResolveAction(_)
                | Request::Command(_)
                | Request::WorkspaceSymbols(_),
                None,
            ) => Rope::new(),
            (_, None) => return None,
        };
        let token = self.next_token;
        let mut state = self.shared.state();
        if state.ready && !state.capabilities.allow(&request) {
            return None;
        }
        state
            .pending
            .insert(token, Expected::to(&request, path, &text));
        drop(state);
        self.next_token += 1;
        let (shared, path) = (self.shared.clone(), path.to_path_buf());
        self.later(move |server| {
            let state = shared.state();
            if !state.pending.contains_key(&token) {
                // Cancelled before it was sent.
                return None;
            }
            let capabilities = state.capabilities.clone();
            let previous = state.results.get(&path).cloned();
            drop(state);
            if !capabilities.allow(&request) {
                // It may have been cancelled just now.
                let waiting = shared.state().pending.remove(&token).is_some();
                if waiting {
                    let reply = Err(format!("{} cannot do this.", shared.name));
                    shared.emit(Event::Reply { token, reply });
                }
                return None;
            }
            let question = Question {
                address: protocol::uri(&path),
                text: &text,
                server,
                capabilities: &capabilities,
                previous,
            };
            let (method, params) = question.put(request);
            Some(call(token, method, params))
        });
        Some(token)
    }

    /// Gives up on a request. No reply is reported for it after this.
    pub fn cancel(&mut self, token: u64) {
        let mut state = self.shared.state();
        let sent = state.pending.remove(&token).is_some() && state.ready;
        drop(state);
        if sent {
            self.later(move |_| Some(notice("$/cancelRequest", json!({ "id": token }))));
        }
    }

    /// Ends the server in the background, like dropping the client does.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        let mut state = self.shared.state();
        state.pending.clear();
        state.pending.insert(self.next_token, Expected::Shutdown);
        drop(state);
        // Without `params`, because some servers do not even accept null here.
        let goodbye = json!({ "jsonrpc": "2.0", "id": self.next_token, "method": "shutdown" });
        drop(self.outgoing.send(Outgoing::Now(goodbye)));
        if let Some(child) = self.child.take() {
            let waiting = child.clone();
            let wait = move || {
                reap(&waiting, PATIENCE);
            };
            if spawn("lsp-stop", wait).is_err() {
                // It may have ended by itself already.
                drop(lock(&child).kill());
            }
        }
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.to_owned()).spawn(work)
}

/// Whether servers may look through all of a folder. That would take forever in the home folder,
/// which is where files are when they are opened on their own.
fn is_project(root: &Path) -> bool {
    let shared = [std::env::home_dir(), Some(std::env::temp_dir())];
    !shared
        .into_iter()
        .flatten()
        .any(|folder| folder.starts_with(root))
}

// ----- texts ------------------------------------------------------------------------------------

/// Servers also end lines at a lone carriage return, which would shift all lines below it.
fn text(slice: RopeSlice) -> String {
    let text = slice.to_string();
    if text.contains('\r') {
        text.replace('\r', " ")
    } else {
        text
    }
}

/// The start of the word at `at`.
fn word_before(rope: &Rope, at: usize) -> String {
    let mut chars = rope.chars_at(at.min(rope.len_chars()));
    let back = std::iter::from_fn(|| chars.prev());
    let word: Vec<char> = back
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .take(100)
        .collect();
    word.into_iter().rev().collect()
}

/// Sums up edits as one part of the old text that became one part of the new text.
fn replaced_part<'a>(
    deltas: impl Iterator<Item = &'a Delta>,
    old: &Rope,
    new: &Rope,
) -> Option<(Range<usize>, Range<usize>)> {
    // Everything outside of these is untouched; the text in between grows with every edit.
    let mut part: Option<(usize, usize, usize)> = None;
    for delta in deltas {
        let (start, old_end, new_end) = part.unwrap_or((delta.at, delta.at, delta.at));
        let removed_end = delta.at + delta.removed;
        // What the edit covers behind the part so far is still the old text.
        let beyond = removed_end.saturating_sub(new_end);
        part = Some((
            start.min(delta.at),
            old_end + beyond,
            new_end + beyond - delta.removed + delta.inserted,
        ));
    }
    let (start, old_end, new_end) = part?;
    // The rest must have the same length, or these are the edits of some other text.
    let same_rest =
        old.len_chars().checked_sub(old_end)? == new.len_chars().checked_sub(new_end)?;
    same_rest.then_some((start..old_end, start..new_end))
}

// ----- messages ---------------------------------------------------------------------------------

fn call(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn notice(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

fn range(span: Span) -> Value {
    let position = |p: protocol::Position| json!({ "line": p.line, "character": p.character });
    json!({ "start": position(span.start), "end": position(span.end) })
}

/// What a request is about, to write it down for the server.
struct Question<'a> {
    address: String,
    text: &'a Rope,
    server: &'a Server,
    capabilities: &'a Capabilities,
    /// Name of the last diagnostics that the server gave.
    previous: Option<Value>,
}

impl Question<'_> {
    fn put(&self, request: Request) -> (&'static str, Value) {
        let document = json!({ "uri": self.address });
        let at = |offset| {
            let position = self.server.encoding.position(self.text, offset);
            json!({
                "textDocument": document,
                "position": {"line": position.line, "character": position.character},
            })
        };
        let part = |part: &Range<usize>| range(self.server.encoding.span(self.text, part));
        let options = |tab: usize, spaces: bool| json!({ "tabSize": tab, "insertSpaces": spaces });
        match request {
            Request::Completion {
                at: offset,
                trigger,
                again,
            } => {
                let mut params = at(offset);
                params["context"] = context(trigger, &self.capabilities.triggers, again);
                ("textDocument/completion", params)
            }
            Request::Signature {
                at: offset,
                trigger,
                again,
            } => {
                let mut params = at(offset);
                params["context"] = context(trigger, &self.capabilities.signature_triggers, again);
                params["context"]["isRetrigger"] = again.into();
                ("textDocument/signatureHelp", params)
            }
            Request::Resolve(item) => ("completionItem/resolve", *item),
            Request::Hover(offset) => ("textDocument/hover", at(offset)),
            Request::Definition(offset) => ("textDocument/definition", at(offset)),
            Request::TypeDefinition(offset) => ("textDocument/typeDefinition", at(offset)),
            Request::Implementation(offset) => ("textDocument/implementation", at(offset)),
            Request::References(offset) => {
                let mut params = at(offset);
                params["context"] = json!({ "includeDeclaration": true });
                ("textDocument/references", params)
            }
            Request::Symbols => (
                "textDocument/documentSymbol",
                json!({ "textDocument": document }),
            ),
            Request::WorkspaceSymbols(query) => ("workspace/symbol", json!({ "query": query })),
            Request::Rename { at: offset, name } => {
                let mut params = at(offset);
                params["newName"] = name.into();
                ("textDocument/rename", params)
            }
            Request::Format { tab, spaces } => (
                "textDocument/formatting",
                json!({ "textDocument": document, "options": options(tab, spaces) }),
            ),
            Request::FormatRange { range, tab, spaces } => (
                "textDocument/rangeFormatting",
                json!({
                    "textDocument": document, "range": part(&range), "options": options(tab, spaces),
                }),
            ),
            Request::Actions { range, diagnostics } => (
                "textDocument/codeAction",
                json!({
                    "textDocument": document,
                    "range": part(&range),
                    "context": {"diagnostics": diagnostics, "triggerKind": 1},
                }),
            ),
            Request::ResolveAction(action) => ("codeAction/resolve", *action),
            Request::Command(command) => (
                COMMANDS,
                json!({
                    "command": command.get("command"),
                    "arguments": command.get("arguments").unwrap_or(&json!([])),
                }),
            ),
            Request::Diagnostics => {
                let mut params = json!({ "textDocument": document });
                if let Some(identifier) = &self.server.identifier {
                    params["identifier"] = identifier.clone();
                }
                if let Some(previous) = &self.previous {
                    params["previousResultId"] = previous.clone();
                }
                ("textDocument/diagnostic", params)
            }
        }
    }
}

/// Why completions or a signature are asked for. The numbers mean almost the same for both.
fn context(trigger: Option<char>, triggers: &[char], again: bool) -> Value {
    match trigger.filter(|c| triggers.contains(c)) {
        Some(c) => json!({ "triggerKind": 2, "triggerCharacter": c }),
        None => json!({ "triggerKind": if again { 3 } else { 1 } }),
    }
}

/// The first message: who we are and what we understand.
fn initialize(launch: &Launch, folder: Option<&Path>) -> Value {
    let markup = ["markdown", "plaintext"];
    json!({
        "processId": std::process::id(),
        "clientInfo": {"name": "Delta", "version": env!("CARGO_PKG_VERSION")},
        "locale": "en",
        "rootUri": folder.map(protocol::uri),
        "workspaceFolders": folders(folder),
        "initializationOptions": launch.options,
        "capabilities": {
            "general": {"positionEncodings": ["utf-32", "utf-8", "utf-16"]},
            "window": {"workDoneProgress": true, "showMessage": {}},
            "workspace": {
                "applyEdit": true,
                "configuration": true,
                "workspaceFolders": true,
                "didChangeConfiguration": {},
                "didChangeWatchedFiles": {},
                "symbol": {},
                "executeCommand": {},
                "diagnostics": {"refreshSupport": true},
                "workspaceEdit": {
                    "documentChanges": true,
                    "resourceOperations": ["create", "rename", "delete"],
                    "failureHandling": "abort",
                },
            },
            "textDocument": {
                "synchronization": {"didSave": true},
                "completion": {
                    "contextSupport": true,
                    "completionItem": {
                        "snippetSupport": true,
                        "documentationFormat": markup,
                        "deprecatedSupport": true,
                        "preselectSupport": true,
                        "tagSupport": {"valueSet": [1]},
                        "insertReplaceSupport": true,
                        "labelDetailsSupport": true,
                        "resolveSupport": {
                            "properties": ["documentation", "detail", "additionalTextEdits"],
                        },
                    },
                    "completionItemKind": {"valueSet": (1..=25).collect::<Vec<u8>>()},
                    "completionList": {
                        "itemDefaults": ["commitCharacters", "editRange", "insertTextFormat", "insertTextMode", "data"],
                    },
                },
                "hover": {"contentFormat": markup},
                "signatureHelp": {
                    "contextSupport": true,
                    "signatureInformation": {
                        "documentationFormat": markup,
                        "parameterInformation": {"labelOffsetSupport": true},
                        "activeParameterSupport": true,
                    },
                },
                "definition": {"linkSupport": true},
                "typeDefinition": {"linkSupport": true},
                "implementation": {"linkSupport": true},
                "references": {},
                "documentSymbol": {
                    "hierarchicalDocumentSymbolSupport": true,
                    "symbolKind": {"valueSet": (1..=26).collect::<Vec<u8>>()},
                },
                // Ruff and the YAML server only offer to format if they may do so later.
                "formatting": {"dynamicRegistration": true},
                "rangeFormatting": {"dynamicRegistration": true},
                "rename": {},
                "codeAction": {
                    "codeActionLiteralSupport": {
                        "codeActionKind": {"valueSet": ["", "quickfix", "refactor", "source"]},
                    },
                    "isPreferredSupport": true,
                    "disabledSupport": true,
                    "dataSupport": true,
                    "resolveSupport": {"properties": ["edit"]},
                },
                "diagnostic": {},
                "publishDiagnostics": {
                    "tagSupport": {"valueSet": [1, 2]},
                    "codeDescriptionSupport": true,
                    "dataSupport": true,
                },
            },
        },
    })
}

fn folders(folder: Option<&Path>) -> Value {
    let one = |folder: &Path| {
        let name = folder
            .file_name()
            .unwrap_or(folder.as_os_str())
            .to_string_lossy();
        json!([{ "uri": protocol::uri(folder), "name": name }])
    };
    folder.map_or(Value::Null, one)
}

// ----- settings ---------------------------------------------------------------------------------

/// Turns dotted keys such as `"a.b": 1` into objects within objects.
fn nested(settings: Value) -> Value {
    let Value::Object(settings) = settings else {
        return json!({});
    };
    let mut out = json!({});
    for (key, value) in settings {
        let value = key
            .rsplit('.')
            .fold(value, |value, part| json!({ part: value }));
        merge(&mut out, value);
    }
    out
}

/// Puts `new` over `old`, keeping what only `old` has.
pub(super) fn merge(old: &mut Value, new: Value) {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, value) in new {
                merge(old.entry(key).or_insert(Value::Null), value);
            }
        }
        (old, new) => *old = new,
    }
}

/// Adds what a server resolved to the item that was sent, as it may answer with the new parts only.
fn complete(item: &mut Value, answer: Value) {
    if answer.is_object() {
        merge(item, answer);
    }
}

/// The settings below a section such as `python.analysis`.
fn section<'a>(settings: &'a Value, name: &str) -> Option<&'a Value> {
    if name.is_empty() {
        return Some(settings);
    }
    settings.get(name).or_else(|| {
        let mut dots = name.match_indices('.');
        dots.find_map(|(i, _)| section(settings.get(&name[..i])?, &name[i + 1..]))
    })
}

// ----- threads ----------------------------------------------------------------------------------

/// Sends messages until the client and the reader are gone, or the server is.
fn write(output: impl Write, jobs: &Receiver<Outgoing>) -> io::Result<()> {
    let mut output = BufWriter::new(output);
    let mut send = |message: Value| {
        let body = serde_json::to_vec(&message)?;
        write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
        output.write_all(&body)?;
        output.flush()
    };
    let mut server = None;
    let mut waiting = Vec::new();
    for job in jobs {
        match (job, &server) {
            (Outgoing::Now(message), _) => send(message)?,
            (Outgoing::Later(make), Some(server)) => make(server).map_or(Ok(()), &mut send)?,
            (Outgoing::Later(make), None) => waiting.push(make),
            (Outgoing::Ready(known), _) => {
                for make in waiting.drain(..) {
                    make(&known).map_or(Ok(()), &mut send)?;
                }
                server = Some(known);
            }
        }
    }
    Ok(())
}

/// Reads the next message, or `None` at the end. One that is too large comes out empty.
fn read(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length: Option<u64> = None;
    loop {
        let mut line = Vec::new();
        if input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        match (line.split_once(':'), length) {
            (Some((name, value)), _) if name.eq_ignore_ascii_case("content-length") => {
                length = value.trim().parse().ok();
            }
            (None, Some(length)) if line.is_empty() => {
                let mut body = Vec::new();
                let mut rest = input.by_ref().take(length);
                let read = if length > MAX_MESSAGE {
                    io::copy(&mut rest, &mut io::sink())?
                } else {
                    rest.read_to_end(&mut body)? as u64
                };
                return Ok((read == length).then_some(body));
            }
            // Other headers, or something a careless server printed.
            _ => {}
        }
    }
}

/// Waits for a process to end, and ends it if that takes longer than `patience`.
fn reap(child: &Mutex<Child>, patience: Duration) -> Option<ExitStatus> {
    let start = Instant::now();
    loop {
        let mut child = lock(child);
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if start.elapsed() < patience => {}
            _ => {
                // Fails only if it just ended.
                drop(child.kill());
                return child.wait().ok();
            }
        }
        drop(child);
        thread::sleep(Duration::from_millis(10));
    }
}

/// The last lines that a server wrote to its error output.
struct Errors {
    lines: Arc<Mutex<VecDeque<String>>>,
    thread: JoinHandle<()>,
}

impl Errors {
    fn collect(output: impl Read + Send + 'static) -> io::Result<Self> {
        let lines: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let kept = lines.clone();
        let thread = spawn("lsp-errors", move || {
            let mut output = BufReader::new(output);
            let mut line = Vec::new();
            while output
                .by_ref()
                .take(MAX_LINE)
                .read_until(b'\n', &mut line)
                .is_ok_and(|n| n > 0)
            {
                let mut kept = lock(&kept);
                kept.push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
                if kept.len() > ERROR_LINES {
                    kept.pop_front();
                }
                line.clear();
            }
        })?;
        Ok(Self { lines, thread })
    }

    /// For use after the end of the server, when the last lines may still be on their way.
    fn last(self) -> String {
        for _ in 0..20 {
            if self.thread.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let lines = lock(&self.lines);
        lines
            .iter()
            .map(String::as_str)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

struct Process {
    child: Arc<Mutex<Child>>,
    errors: Errors,
}

/// Condenses the progress of all the work that a server reports into one line.
#[derive(Default)]
struct Progress {
    /// Token, title and current line of what is being done.
    tasks: Vec<(Value, String, String)>,
    shown: bool,
    last: Option<Instant>,
}

impl Progress {
    /// Takes in one report. Returns what to show, if it is time for that.
    fn update(&mut self, params: &Value) -> Option<Option<String>> {
        let (token, value) = (params.get("token")?, params.get("value")?);
        let string = |key| value.get(key).and_then(Value::as_str).unwrap_or_default();
        let known = self.tasks.iter().position(|(t, ..)| t == token);
        match string("kind") {
            "begin" => {
                let title = string("title").to_owned();
                self.tasks.push((token.clone(), title, String::new()));
            }
            // The one that moved last is the one to show.
            "report" => {
                let task = self.tasks.remove(known?);
                self.tasks.push(task);
            }
            _ => {
                self.tasks.remove(known?);
            }
        }
        let percentage = value.get("percentage").and_then(Value::as_f64);
        let Some((_, title, line)) = self.tasks.last_mut() else {
            // Never held back, or the last report would stay on the screen.
            return std::mem::take(&mut self.shown).then_some(None);
        };
        if string("kind") != "end" {
            *line = match (string("message"), percentage) {
                ("", Some(done)) => format!("{title} ({done:.0}%)"),
                ("", None) => title.clone(),
                (message, _) => format!("{title}: {message}"),
            };
        }
        if self
            .last
            .is_some_and(|last| last.elapsed() < PROGRESS_PAUSE)
        {
            return None;
        }
        self.last = Some(Instant::now());
        self.shown = true;
        Some(Some(line.clone()))
    }
}

/// The thread that listens to the server.
struct Reader {
    shared: Arc<Shared>,
    outgoing: Sender<Outgoing>,
    progress: Progress,
    /// Why the server does not want to work.
    refused: Option<String>,
}

impl Reader {
    fn run(mut self, input: impl Read, process: Option<Process>) {
        let mut input = BufReader::new(input);
        while self.refused.is_none()
            && let Ok(Some(message)) = read(&mut input)
        {
            match serde_json::from_slice(&message) {
                Ok(message) => self.handle(message),
                Err(e) => {
                    let text = format!("Skipped a message that is too large or broken: {e}");
                    self.shared.emit(Event::Log(text));
                }
            }
        }
        let name = &self.shared.name;
        let mut text = match (&self.refused, self.shared.state().ready) {
            (Some(reason), _) => format!("{name} refused to start: {reason}"),
            (None, true) => format!("{name} stopped"),
            (None, false) => format!("{name} could not start"),
        };
        if let Some(process) = process {
            let patience = if self.refused.is_some() {
                Duration::ZERO
            } else {
                PATIENCE
            };
            if let Some(status) = reap(&process.child, patience).filter(|_| self.refused.is_none())
            {
                text.push_str(&format!(" ({status})"));
            }
            let errors = process.errors.last();
            if !errors.is_empty() {
                text.push_str(&format!("\n{errors}"));
            }
        }
        self.shared.emit(Event::Exited(text));
    }

    /// The writer thread only ends when the server does, and then nobody needs the message.
    fn send(&self, message: Outgoing) {
        drop(self.outgoing.send(message));
    }

    fn handle(&mut self, mut message: Value) {
        let mut part = |key: &str| {
            message
                .get_mut(key)
                .map(Value::take)
                .filter(|v| !v.is_null())
        };
        let (id, method) = (part("id"), part("method"));
        match (id, method.as_ref().and_then(Value::as_str)) {
            (Some(id), Some(method)) => {
                let params = part("params").unwrap_or_default();
                if method == "workspace/applyEdit" {
                    let changes = params.get("edit").map(protocol::changes);
                    return self.shared.emit(Event::ApplyEdit {
                        token: id,
                        changes: changes.unwrap_or_default(),
                    });
                }
                let answer = match self.answer(method, &params) {
                    Some(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                    None => {
                        let error = json!({ "code": -32601, "message": format!("{method} is not supported") });
                        json!({ "jsonrpc": "2.0", "id": id, "error": error })
                    }
                };
                self.send(Outgoing::Now(answer));
            }
            (None, Some(method)) => {
                let params = part("params").unwrap_or_default();
                self.notice(method, params);
            }
            (Some(id), None) => {
                let result = match part("error") {
                    Some(error) => Err(error),
                    None => Ok(part("result").unwrap_or_default()),
                };
                self.reply(&id, result);
            }
            (None, None) => {}
        }
    }

    /// Answers a question of the server; `None` for one that we do not know.
    fn answer(&self, method: &str, params: &Value) -> Option<Value> {
        let list = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        };
        Some(match method {
            "workspace/configuration" => list("items")
                .map(|item| {
                    let name = item
                        .get("section")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    section(&self.shared.settings, name)
                        .cloned()
                        .unwrap_or_default()
                })
                .collect(),
            "workspace/workspaceFolders" => folders(self.shared.folder.as_deref()),
            "client/registerCapability" => {
                for item in list("registrations") {
                    let string = |key| {
                        item.get(key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let options = item.get("registerOptions").cloned().unwrap_or_default();
                    let (id, method) = (string("id"), string("method"));
                    let mut state = self.shared.state();
                    Arc::make_mut(&mut state.capabilities).set(&method, &options, true);
                    state.registered.insert(id, (method, options));
                }
                Value::Null
            }
            "client/unregisterCapability" => {
                // The protocol really spells it like this.
                for item in list("unregisterations") {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                    let mut state = self.shared.state();
                    if let Some((method, options)) = state.registered.remove(id) {
                        Arc::make_mut(&mut state.capabilities).set(&method, &options, false);
                    }
                }
                Value::Null
            }
            "workspace/diagnostic/refresh" => {
                self.shared.emit(Event::RefreshDiagnostics);
                Value::Null
            }
            "window/showMessageRequest" => {
                self.show(params);
                Value::Null
            }
            "window/workDoneProgress/create" => Value::Null,
            _ => return None,
        })
    }

    fn notice(&mut self, method: &str, mut params: Value) {
        match method {
            "textDocument/publishDiagnostics" => {
                let path = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(protocol::path);
                let Some(path) = path else { return };
                let items = protocol::diagnostics(params.get_mut("diagnostics").map(Value::take));
                let items = self.pushed(&path, items);
                self.shared.emit(Event::Diagnostics { path, items });
            }
            "$/progress" => {
                if let Some(line) = self.progress.update(&params) {
                    self.shared.emit(Event::Progress(line));
                }
            }
            "window/showMessage" => self.show(&params),
            "window/logMessage" => {
                let text = params
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.shared.emit(Event::Log(text.to_owned()));
            }
            _ => {}
        }
    }

    fn show(&self, params: &Value) {
        let text = params
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let severity = protocol::severity(params.get("type").and_then(Value::as_u64));
        self.shared.emit(match severity {
            Severity::Hint => Event::Log(text),
            _ => Event::Message(severity, text),
        });
    }

    /// Takes in diagnostics that the server sent on its own, and returns all of the file.
    fn pushed(&self, path: &Path, items: Vec<Diagnostic>) -> Vec<Diagnostic> {
        let mut state = self.shared.state();
        if !state.capabilities.pull_diagnostics {
            return items;
        }
        let mut all = state.pulled.get(path).cloned().unwrap_or_default();
        all.extend(items.iter().cloned());
        state.pushed.insert(path.to_path_buf(), items);
        all
    }

    /// Takes in diagnostics that the server was asked for, and returns all of the file.
    fn pulled(&self, path: PathBuf, mut report: Value) -> Option<Vec<Diagnostic>> {
        let mut state = self.shared.state();
        match report.get_mut("resultId").map(Value::take) {
            Some(id) if !id.is_null() => state.results.insert(path.clone(), id),
            _ => state.results.remove(&path),
        };
        if report.get("kind").and_then(Value::as_str) != Some("full") {
            return None;
        }
        let items = protocol::diagnostics(report.get_mut("items").map(Value::take));
        let mut all = items.clone();
        all.extend(state.pushed.get(&path).into_iter().flatten().cloned());
        state.pulled.insert(path, items);
        Some(all)
    }

    fn reply(&mut self, id: &Value, result: Result<Value, Value>) {
        let Some(token) = id.as_u64() else { return };
        // Without an entry it was cancelled.
        let Some(expected) = self.shared.state().pending.remove(&token) else {
            return;
        };
        let explain = |error: &Value| {
            let text = error.get("message").and_then(Value::as_str);
            text.unwrap_or("something went wrong").to_owned()
        };
        match (expected, result) {
            (Expected::Initialize, Ok(answer)) => self.ready(answer),
            (Expected::Initialize, Err(error)) => self.refused = Some(explain(&error)),
            (Expected::Shutdown, _) => {
                self.send(Outgoing::Now(json!({ "jsonrpc": "2.0", "method": "exit" })));
            }
            (expected, result) => {
                let reply = match result {
                    Ok(value) => self.read_reply(expected, value),
                    // Not worth a message where an empty answer says as much.
                    Err(error) if is_outdated(&error) && !is_edit(&expected) => {
                        let again = error.get("data").and_then(|d| d.get("retriggerRequest"));
                        if again == Some(&Value::Bool(true)) {
                            self.shared.emit(Event::RefreshDiagnostics);
                        }
                        self.read_reply(expected, Value::Null)
                    }
                    Err(error) => Err(explain(&error)),
                };
                self.shared.emit(Event::Reply { token, reply });
            }
        }
    }

    fn read_reply(&self, expected: Expected, value: Value) -> Result<Reply, String> {
        let capabilities = self.shared.state().capabilities.clone();
        let odd = || "the answer makes no sense".to_owned();
        Ok(match expected {
            Expected::Completions(word) => {
                Reply::Completions(protocol::completions(value, &word, capabilities.resolve))
            }
            Expected::Resolved(mut item) => {
                complete(&mut item, value);
                Reply::Resolved(Box::new(
                    protocol::completion(*item, false).ok_or_else(odd)?,
                ))
            }
            Expected::Hover => Reply::Hover(protocol::hover(&value)),
            Expected::Signature => Reply::Signature(protocol::signature(&value)),
            Expected::Locations => Reply::Locations(protocol::locations(value)),
            Expected::Symbols => Reply::Symbols(protocol::symbols(&value)),
            Expected::Edits => Reply::Edits(protocol::text_edits(&value)),
            Expected::Changes => Reply::Changes(protocol::changes(&value)),
            Expected::Actions => {
                let mut actions = protocol::code_actions(value, capabilities.resolve_actions);
                // Some commands are meant for the server's own extension, which is not running.
                actions.retain(|action| {
                    let command = |c: &Value| capabilities.allow(&Request::Command(c.clone()));
                    action.edit.is_some()
                        || action.raw.is_some()
                        || action.command.as_ref().is_some_and(command)
                });
                Reply::Actions(actions)
            }
            Expected::Action(mut action) => {
                complete(&mut action, value);
                Reply::Action(Box::new(
                    protocol::code_action(*action, false).ok_or_else(odd)?,
                ))
            }
            Expected::Diagnostics(path) => Reply::Diagnostics(self.pulled(path, value)),
            Expected::Done | Expected::Initialize | Expected::Shutdown => Reply::Done,
        })
    }

    /// Completes the introduction and lets everything go that has been waiting for it.
    fn ready(&self, answer: Value) {
        let answer = answer.get("capabilities").unwrap_or(&Value::Null);
        let server = Server::read(answer);
        let mut state = self.shared.state();
        state.ready = true;
        state.encoding = server.encoding;
        state.capabilities = Arc::new(Capabilities::read(answer));
        drop(state);
        self.send(Outgoing::Now(notice("initialized", json!({}))));
        // Not only for changes: Pyright starts to work when it gets this.
        let settings = json!({ "settings": self.shared.settings });
        self.send(Outgoing::Now(notice(
            "workspace/didChangeConfiguration",
            settings,
        )));
        // Before the waiting requests go out, as some may be answered with an error right away.
        self.shared.emit(Event::Ready);
        self.send(Outgoing::Ready(server));
    }
}

/// Whether a request only failed because it was overtaken by something newer.
fn is_outdated(error: &Value) -> bool {
    const CANCELLED: i64 = -32800;
    const CONTENT_MODIFIED: i64 = -32801;
    const SERVER_CANCELLED: i64 = -32802;
    let code = error.get("code").and_then(Value::as_i64);
    code.is_some_and(|code| [CANCELLED, CONTENT_MODIFIED, SERVER_CANCELLED].contains(&code))
}

fn is_edit(expected: &Expected) -> bool {
    matches!(
        expected,
        Expected::Edits | Expected::Changes | Expected::Action(_) | Expected::Done
    )
}

#[cfg(test)]
mod tests {
    use std::io::{PipeReader, PipeWriter, pipe};

    use super::*;
    use crate::core::buffer::{Edit, EditKind};

    const PATH: &str = "/w/a é.rs";

    /// The other end of the pipes, played by the test.
    struct Fake {
        input: BufReader<PipeReader>,
        output: PipeWriter,
        events: Receiver<Event>,
    }

    fn launch(settings: Value) -> Launch {
        Launch {
            name: "Fake".into(),
            program: "fake".into(),
            args: vec![],
            env: vec![],
            options: json!({"x": 1}),
            settings: nested(settings),
        }
    }

    fn connect(settings: Value) -> (Client, Fake) {
        let (input, server_output) = pipe().unwrap();
        let (server_input, output) = pipe().unwrap();
        let (tx, events) = mpsc::channel();
        let emit = move |event| drop(tx.send(event));
        let root = Some(Path::new("/w"));
        let client = Client::connect(input, output, None, launch(settings), root, emit).unwrap();
        let input = BufReader::new(server_input);
        (
            client,
            Fake {
                input,
                output: server_output,
                events,
            },
        )
    }

    /// A client whose server has said what it can do.
    fn ready(capabilities: Value) -> (Client, Fake) {
        let (client, mut fake) = connect(json!({}));
        fake.introduce(capabilities);
        (client, fake)
    }

    impl Fake {
        fn receive(&mut self) -> Value {
            serde_json::from_slice(&read(&mut self.input).unwrap().unwrap()).unwrap()
        }

        fn expect(&mut self, method: &str) -> Value {
            let message = self.receive();
            assert_eq!(message["method"], method, "{message}");
            message
        }

        fn send(&mut self, message: Value) {
            let body = message.to_string();
            write!(self.output, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }

        fn answer(&mut self, id: &Value, result: Value) {
            self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }

        fn ask(&mut self, method: &str, params: Value) -> Value {
            self.send(json!({"jsonrpc": "2.0", "id": "q", "method": method, "params": params}));
            let answer = self.receive();
            assert_eq!(answer["id"], "q");
            answer
        }

        fn event(&self) -> Event {
            self.events.recv_timeout(Duration::from_secs(5)).unwrap()
        }

        fn introduce(&mut self, capabilities: Value) {
            let hello = self.expect("initialize");
            assert_eq!(hello["params"]["rootUri"], "file:///w");
            assert_eq!(hello["params"]["initializationOptions"]["x"], 1);
            self.answer(&hello["id"], json!({ "capabilities": capabilities }));
            self.expect("initialized");
            self.expect("workspace/didChangeConfiguration");
            assert_eq!(self.event(), Event::Ready);
        }
    }

    fn edit(buffer: &mut Buffer, edits: &[Edit]) {
        buffer.apply(edits, &[], &[], EditKind::Other);
    }

    #[test]
    fn early_messages_wait_in_order() {
        let (mut client, mut fake) = connect(json!({}));
        let path = Path::new(PATH);
        let mut buffer = Buffer::from_text("é😀\rx\n");
        client.open(path, "rust", &buffer);
        edit(&mut buffer, &[Edit::new(2..2, "😀.")]);
        client.sync(path, &buffer);
        client.sync(path, &buffer);
        let request = Request::Completion {
            at: 4,
            trigger: Some('.'),
            again: false,
        };
        let token = client.request(path, request).unwrap();
        let hover = client.request(path, Request::Hover(0)).unwrap();
        assert!(!client.is_ready() && *client.capabilities() == Capabilities::default());
        fake.introduce(json!({
            "positionEncoding": "utf-16",
            "textDocumentSync": 2,
            "completionProvider": {"triggerCharacters": ["."], "resolveProvider": true},
        }));

        let open = fake.expect("textDocument/didOpen");
        let document = &open["params"]["textDocument"];
        assert_eq!(document["uri"], "file:///w/a%20%C3%A9.rs");
        assert_eq!(
            (&document["languageId"], &document["text"]),
            (&json!("rust"), &json!("é😀 x\n"))
        );
        let change = fake.expect("textDocument/didChange");
        let place = json!({"line": 0, "character": 3});
        assert_eq!(
            change["params"]["contentChanges"],
            json!([{"range": {"start": place, "end": place}, "text": "😀."}])
        );
        let ask = fake.expect("textDocument/completion");
        assert_eq!(
            ask["params"]["position"],
            json!({"line": 0, "character": 6})
        );
        assert_eq!(
            ask["params"]["context"],
            json!({"triggerKind": 2, "triggerCharacter": "."})
        );

        // The server turned out not to know about hovers.
        let Event::Reply {
            token: other,
            reply: Err(error),
        } = fake.event()
        else {
            panic!()
        };
        assert!(other == hover && error.contains("Fake"));
        assert_eq!(client.request(path, Request::Hover(0)), None);
        assert_eq!(client.encoding(), Encoding::Utf16);

        fake.answer(&ask["id"], json!([{"label": "len"}]));
        let Event::Reply {
            token: same,
            reply: Ok(Reply::Completions(list)),
        } = fake.event()
        else {
            panic!()
        };
        assert!(same == token && list.items[0].raw.is_some());
    }

    /// Lets the server's copy of a text follow many random edits.
    #[test]
    fn synced_texts_stay_equal() {
        for encoding in ["utf-8", "utf-16", "utf-32"] {
            let (mut client, mut fake) =
                ready(json!({"positionEncoding": encoding, "textDocumentSync": {"change": 2}}));
            let path = Path::new(PATH);
            let mut buffer = Buffer::from_text("fn é() {\n    \"😀\"\n}\n");
            client.open(path, "rust", &buffer);
            let mut copy = Rope::from_str(
                fake.expect("textDocument/didOpen")["params"]["textDocument"]["text"]
                    .as_str()
                    .unwrap(),
            );
            let mut seed = 7_usize;
            let mut random = |below: usize| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (seed >> 33) % below
            };
            for step in 0..300 {
                for _ in 0..=random(4) {
                    let len = buffer.len_chars();
                    let (a, b) = (random(len + 1), random(len + 1));
                    let (a, b) = (a.min(b), a.max(b));
                    let text = ["", "a", "😀", "é\n", "\n\n", "日本"];
                    let first = Edit::new(a..(a + random(4)).min(b), text[random(6)]);
                    let second = Edit::new(b..(b + random(4)).min(len), text[random(6)]);
                    edit(&mut buffer, &[first, second]);
                    if random(5) == 0 {
                        buffer.undo();
                    }
                }
                client.sync(path, &buffer);
                let change = fake.expect("textDocument/didChange");
                assert_eq!(change["params"]["textDocument"]["version"], step + 2);
                let change = &change["params"]["contentChanges"][0];
                let place = |key: &str| protocol::Position {
                    line: change["range"][key]["line"].as_u64().unwrap() as u32,
                    character: change["range"][key]["character"].as_u64().unwrap() as u32,
                };
                let span = Span {
                    start: place("start"),
                    end: place("end"),
                };
                let range = client.encoding().range(&copy, span);
                copy.remove(range.clone());
                copy.insert(range.start, change["text"].as_str().unwrap());
                assert_eq!(copy, *buffer.rope(), "{encoding}, step {step}");
            }
        }
    }

    #[test]
    fn whole_texts_when_parts_will_not_do() {
        let (mut client, mut fake) = ready(json!({"textDocumentSync": 1}));
        let path = Path::new(PATH);
        let mut buffer = Buffer::from_text("ab");
        client.open(path, "rust", &buffer);
        fake.expect("textDocument/didOpen");
        edit(&mut buffer, &[Edit::new(1..1, "x")]);
        client.saved(path, &buffer);
        let change = fake.expect("textDocument/didChange");
        assert_eq!(change["params"]["contentChanges"], json!([{"text": "axb"}]));
        fake.expect("textDocument/didSave");

        // The edits of another text, or none at all.
        let delta = |at, removed, inserted| Delta {
            at,
            removed,
            inserted,
            line: 0,
            lines_removed: 0,
            lines_inserted: 0,
        };
        let (old, new) = (Rope::from_str("abc"), Rope::from_str("abcd"));
        assert_eq!(replaced_part([].iter(), &old, &new), None);
        assert_eq!(replaced_part([delta(9, 1, 1)].iter(), &old, &new), None);
        assert_eq!(replaced_part([delta(0, 0, 2)].iter(), &old, &new), None);
        assert_eq!(
            replaced_part([delta(3, 0, 1)].iter(), &old, &new),
            Some((3..3, 3..4))
        );
    }

    #[test]
    fn cancelled_requests_stay_silent() {
        let (mut client, mut fake) = ready(json!({"hoverProvider": true, "renameProvider": true}));
        let path = Path::new(PATH);
        assert_eq!(client.request(path, Request::Hover(0)), None);
        client.open(path, "rust", &Buffer::from_text("a"));
        fake.expect("textDocument/didOpen");
        let first = client.request(path, Request::Hover(0)).unwrap();
        let id = fake.expect("textDocument/hover")["id"].clone();
        client.cancel(first);
        client.cancel(first);
        assert_eq!(fake.expect("$/cancelRequest")["params"]["id"], id);
        fake.answer(&id, json!({"contents": "late"}));

        // Overtaken by an edit: no answer for a hover, but a message for a rename.
        for (request, method) in [
            (Request::Hover(0), "textDocument/hover"),
            (
                Request::Rename {
                    at: 0,
                    name: "b".into(),
                },
                "textDocument/rename",
            ),
        ] {
            let sent = client.request(path, request).unwrap();
            let id = fake.expect(method)["id"].clone();
            fake.send(json!({"id": id, "error": {"code": -32801, "message": "content modified"}}));
            let Event::Reply { token, reply } = fake.event() else {
                panic!()
            };
            assert_eq!(token, sent);
            if method.ends_with("hover") {
                assert_eq!(reply, Ok(Reply::Hover(None)));
            } else {
                assert_eq!(reply, Err("content modified".into()));
            }
        }
    }

    #[test]
    fn resolved_items_keep_what_was_known() {
        let (mut client, mut fake) =
            ready(json!({"completionProvider": {"resolveProvider": true}}));
        let item = json!({"label": "a", "insertText": "a()"});
        let resolve = |client: &mut Client| {
            client
                .request(Path::new(""), Request::Resolve(Box::new(item.clone())))
                .unwrap()
        };
        for (answer, documentation) in [
            (json!({"documentation": "D"}), Some("D")),
            (Value::Null, None),
        ] {
            resolve(&mut client);
            let ask = fake.expect("completionItem/resolve");
            assert_eq!(ask["params"], item);
            fake.answer(&ask["id"], answer);
            let Event::Reply {
                reply: Ok(Reply::Resolved(found)),
                ..
            } = fake.event()
            else {
                panic!()
            };
            assert_eq!(
                (found.text.as_str(), found.documentation.as_deref()),
                ("a()", documentation)
            );
        }
        let command = |name: &str| Request::Command(json!({"title": "T", "command": name}));
        assert_eq!(
            client.request(Path::new(""), command("editor.action.triggerSuggest")),
            None
        );
    }

    #[test]
    fn actions_that_nobody_can_do_are_left_out() {
        let (mut client, mut fake) = ready(json!({
            "codeActionProvider": true,
            "executeCommandProvider": {"commands": ["known"]},
        }));
        let path = Path::new(PATH);
        client.open(path, "rust", &Buffer::from_text("a"));
        fake.expect("textDocument/didOpen");
        let request = Request::Actions {
            range: 0..1,
            diagnostics: vec![],
        };
        client.request(path, request).unwrap();
        let ask = fake.expect("textDocument/codeAction");
        let command = |name: &str| json!({"title": name, "command": name});
        let edit = json!({"title": "edit", "edit": {}, "command": command("other")});
        fake.answer(
            &ask["id"],
            json!([command("known"), command("other"), edit]),
        );
        let Event::Reply {
            reply: Ok(Reply::Actions(actions)),
            ..
        } = fake.event()
        else {
            panic!()
        };
        let titles: Vec<_> = actions.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["known", "edit"]);
    }

    #[test]
    fn questions_of_the_server_are_answered() {
        let (client, mut fake) = connect(json!({
            "a": {"b": {"c": 1}, "x.y": 2},
            "a.b.d": true,
        }));
        fake.introduce(json!({}));
        let sections = ["a.b", "a.b.d", "a.x.y", "a.no", "a.b.c.z"].map(|s| json!({"section": s}));
        let found = fake.ask("workspace/configuration", json!({"items": sections}));
        assert_eq!(
            found["result"],
            json!([{"c": 1, "d": true}, true, 2, null, null])
        );
        assert_eq!(
            fake.ask("workspace/workspaceFolders", Value::Null)["result"][0]["name"],
            "w"
        );
        assert_eq!(fake.ask("no/such", Value::Null)["error"]["code"], -32601);

        let register = json!({"registrations": [
            {"id": "1", "method": "textDocument/formatting"},
            {"id": "2", "method": "workspace/executeCommand", "registerOptions": {"commands": ["go"]}},
        ]});
        fake.ask("client/registerCapability", register);
        assert!(client.capabilities().format);
        assert_eq!(client.capabilities().commands, ["go"]);
        let unregister = json!({"unregisterations": [{"id": "1"}, {"id": "2"}, {"id": "3"}]});
        fake.ask("client/unregisterCapability", unregister);
        assert_eq!(*client.capabilities(), Capabilities::default());

        let edit = json!({"edit": {"changes": {"file:///w/a": []}}});
        fake.send(json!({"id": "e", "method": "workspace/applyEdit", "params": edit}));
        let change = Change::Edit {
            path: "/w/a".into(),
            version: None,
            edits: vec![],
        };
        let asked = Event::ApplyEdit {
            token: "e".into(),
            changes: vec![change],
        };
        assert_eq!(fake.event(), asked);
        client.applied("e".into(), false);
        let answer = fake.receive();
        assert_eq!(
            (&answer["id"], &answer["result"]["applied"]),
            (&json!("e"), &json!(false))
        );
        fake.ask("workspace/diagnostic/refresh", Value::Null);
        assert_eq!(fake.event(), Event::RefreshDiagnostics);
        fake.send(json!({"method": "window/showMessage", "params": {"type": 2, "message": "m"}}));
        assert_eq!(fake.event(), Event::Message(Severity::Warning, "m".into()));
        fake.send(json!({"method": "window/logMessage", "params": {"type": 1, "message": "l"}}));
        assert_eq!(fake.event(), Event::Log("l".into()));
    }

    #[test]
    fn both_kinds_of_diagnostics_are_reported_together() {
        let (mut client, mut fake) = ready(json!({"diagnosticProvider": {"identifier": "me"}}));
        let path = Path::new(PATH);
        client.open(path, "rust", &Buffer::from_text("a"));
        fake.expect("textDocument/didOpen");
        let item = |message: &str| {
            let place = json!({"line": 0, "character": 0});
            json!({"range": {"start": place, "end": place}, "message": message})
        };
        let messages =
            |items: Vec<Diagnostic>| items.into_iter().map(|d| d.message).collect::<Vec<_>>();
        let mut pull = |fake: &mut Fake, previous: Value, answer: Value| {
            client.request(path, Request::Diagnostics).unwrap();
            let ask = fake.expect("textDocument/diagnostic");
            assert_eq!(ask["params"]["identifier"], "me");
            assert_eq!(ask["params"]["previousResultId"], previous);
            fake.answer(&ask["id"], answer);
            let Event::Reply {
                reply: Ok(Reply::Diagnostics(items)),
                ..
            } = fake.event()
            else {
                panic!()
            };
            items.map(messages)
        };
        let full = json!({"kind": "full", "resultId": "1", "items": [item("pulled")]});
        assert_eq!(pull(&mut fake, Value::Null, full).unwrap(), ["pulled"]);
        let publish = json!({"uri": protocol::uri(path), "diagnostics": [item("pushed")]});
        fake.send(json!({"method": "textDocument/publishDiagnostics", "params": publish}));
        let Event::Diagnostics { path: of, items } = fake.event() else {
            panic!()
        };
        assert_eq!(
            (of.as_path(), messages(items)),
            (path, vec!["pulled".into(), "pushed".into()])
        );
        assert_eq!(
            pull(
                &mut fake,
                json!("1"),
                json!({"kind": "unchanged", "resultId": "2"})
            ),
            None
        );
        let full = json!({"kind": "full", "items": []});
        assert_eq!(pull(&mut fake, json!("2"), full).unwrap(), ["pushed"]);
        assert_eq!(pull(&mut fake, Value::Null, Value::Null), None);
    }

    #[test]
    fn progress_is_short_and_rare() {
        let report = |token: &str, kind: &str, message: Value| json!({"token": token, "value": {"kind": kind, "title": "Index", "message": message, "percentage": 12.4}});
        let mut progress = Progress::default();
        assert_eq!(progress.update(&report("a", "report", json!("?"))), None);
        assert_eq!(
            progress.update(&report("a", "begin", Value::Null)),
            Some(Some("Index (12%)".into()))
        );
        assert_eq!(progress.update(&report("b", "begin", json!("x"))), None);
        assert_eq!(progress.update(&report("a", "end", Value::Null)), None);
        progress.last = None;
        assert_eq!(
            progress.update(&report("b", "report", json!("y"))),
            Some(Some("Index: y".into()))
        );
        assert_eq!(
            progress.update(&report("b", "end", Value::Null)),
            Some(None)
        );
        assert_eq!(progress.update(&report("b", "end", Value::Null)), None);
    }

    #[test]
    fn broken_messages_are_skipped() {
        let next = |mut bytes: &[u8]| {
            read(&mut bytes)
                .unwrap()
                .map(|b| String::from_utf8(b).unwrap())
        };
        assert_eq!(
            next(b"Hi!\r\n\r\nX: 1\r\ncontent-length: 2\r\n\r\n{}rest").as_deref(),
            Some("{}")
        );
        assert_eq!(next(b"Content-Length: 5\r\n\r\n{}"), None);
        assert_eq!(next(b"Content-Length: -5\r\n\r\n"), None);
        assert_eq!(next(b""), None);
        let mut long = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1).into_bytes();
        long.resize(long.len() + MAX_MESSAGE as usize + 1, b' ');
        assert_eq!(next(&long).as_deref(), Some(""));

        let (_client, mut fake) = ready(json!({}));
        write!(fake.output, "Content-Length: 1\r\n\r\n{{").unwrap();
        assert!(matches!(fake.event(), Event::Log(_)));
        fake.send(json!([1]));
        fake.send(json!({"id": 99, "result": 1}));
        fake.send(json!({"method": "$/progress"}));
        assert_eq!(
            fake.ask("window/workDoneProgress/create", Value::Null)["result"],
            Value::Null
        );
    }

    #[test]
    fn goodbyes_are_polite_and_silent() {
        let (client, mut fake) = ready(json!({}));
        client.stop();
        let ask = fake.expect("shutdown");
        assert!(ask.get("params").is_none());
        fake.send(json!({"method": "window/logMessage", "params": {"message": "bye"}}));
        fake.answer(&ask["id"], Value::Null);
        fake.expect("exit");
        drop(fake.output);
        assert!(fake.events.recv().is_err());
    }

    #[test]
    fn unexpected_ends_are_reported() {
        let (_client, fake) = ready(json!({}));
        drop(fake.output);
        assert_eq!(
            fake.events.recv().unwrap(),
            Event::Exited("Fake stopped".into())
        );

        let (_client, mut fake) = connect(json!({}));
        let id = fake.expect("initialize")["id"].clone();
        fake.send(json!({"id": id, "error": {"code": 1, "message": "too old"}}));
        assert_eq!(
            fake.event(),
            Event::Exited("Fake refused to start: too old".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn processes_end_with_the_client() {
        let start = |script: &str| {
            let (tx, events) = mpsc::channel();
            let launch = Launch {
                program: "sh".into(),
                args: vec!["-c".into(), script.into()],
                ..launch(json!({}))
            };
            let client = Client::start(launch, None, move |event| drop(tx.send(event))).unwrap();
            (client, events)
        };
        let (_client, events) = start("echo first >&2; echo second >&2; exit 3");
        let Event::Exited(text) = events.recv().unwrap() else {
            panic!()
        };
        assert_eq!(text, "Fake could not start (exit status: 3)\nfirst\nsecond");

        // Does not listen to anything.
        let (client, _events) = start("exec sleep 60");
        let child = client.child.clone().unwrap();
        let start = Instant::now();
        drop(client);
        assert!(start.elapsed() < Duration::from_millis(200));
        while lock(&child).try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(20));
        }
    }
}
